//! Grabbing pixels from the screen and turning them into files.

use crate::x::{Rect, X};
use anyhow::{Context, Result, bail};
use image::{ImageEncoder, RgbImage};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::*;

/// Pixels of an area of the screen, as the X server gives them: B G R X, 4 bytes each.
pub struct Frame {
    pub rect: Rect,
    data: Vec<u8>,
}

impl Frame {
    /// Grabs `rect` (clipped to the screen).
    pub fn grab(x: &X, rect: Rect) -> Result<Frame> {
        let setup = x.conn.setup();
        let depth = x.screen.root_depth;
        let bpp = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == depth)
            .map(|f| f.bits_per_pixel);
        if !(depth == 24 || depth == 32)
            || bpp != Some(32)
            || setup.image_byte_order != ImageOrder::LSB_FIRST
        {
            bail!("unsupported screen format (depth {depth}, {bpp:?} bits per pixel)");
        }
        let rect = rect
            .intersect(x.screen_rect())
            .context("the area is outside the screen")?;
        let r = x
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                x.root(),
                rect.x as i16,
                rect.y as i16,
                rect.w as u16,
                rect.h as u16,
                !0,
            )?
            .reply()
            .context("capture the screen")?;
        if r.data.len() < rect.w as usize * rect.h as usize * 4 {
            bail!("the X server returned a short image");
        }
        Ok(Frame { rect, data: r.data })
    }

    /// A part of the frame, in screen coordinates, as an RGB image.
    pub fn rgb(&self, area: Rect) -> Result<(RgbImage, Rect)> {
        let a = area.intersect(self.rect).context("empty area")?;
        let row = self.rect.w as usize * 4;
        let (ox, oy) = ((a.x - self.rect.x) as usize, (a.y - self.rect.y) as usize);
        let mut px = Vec::with_capacity(a.w as usize * a.h as usize * 3);
        for y in oy..oy + a.h as usize {
            for p in self.data[y * row + ox * 4..y * row + (ox + a.w as usize) * 4]
                .as_chunks::<4>()
                .0
            {
                px.extend_from_slice(&[p[2], p[1], p[0]]);
            }
        }
        Ok((RgbImage::from_raw(a.w, a.h, px).context("image size")?, a))
    }

    /// Copies the frame into a pixmap of the same size, darkened when `dim`.
    pub fn upload(&self, x: &X, pixmap: Pixmap, gc: Gcontext, dim: bool) -> Result<()> {
        let row = self.rect.w as usize * 4;
        let max = x.conn.maximum_request_bytes().saturating_sub(64).max(row);
        let rows_per = (max / row).max(1);
        let mut buf = Vec::new();
        let mut y = 0usize;
        while y < self.rect.h as usize {
            let n = rows_per.min(self.rect.h as usize - y);
            let chunk = &self.data[y * row..(y + n) * row];
            let bytes: &[u8] = if dim {
                buf.clear();
                buf.extend(chunk.iter().map(|b| (*b as u16 * 45 / 100) as u8));
                &buf
            } else {
                chunk
            };
            let d = x.screen.root_depth;
            x.conn.put_image(
                ImageFormat::Z_PIXMAP,
                pixmap,
                gc,
                self.rect.w as u16,
                n as u16,
                0,
                y as i16,
                0,
                d,
                bytes,
            )?;
            y += n;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Debug, clap::ValueEnum)]
pub enum Format {
    Png,
    #[value(alias = "jpeg")]
    Jpg,
}

impl Format {
    pub fn from_path(p: &Path) -> Option<Format> {
        match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => Some(Format::Png),
            "jpg" | "jpeg" => Some(Format::Jpg),
            _ => None,
        }
    }
    fn ext(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpg => "jpg",
        }
    }
}

/// Where and how to write an image.
#[derive(clap::Args, Clone, Debug, Default)]
pub struct Out {
    /// File to write ("-" = standard output). Default: a new file in ~/Pictures/Screenshots (or $SHOTX_DIR), or a temporary one with --tmp
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// Write to a temporary folder ($XDG_RUNTIME_DIR/shotx) instead of your pictures
    #[arg(long)]
    pub tmp: bool,
    /// Also copy the image to the clipboard
    #[arg(short, long)]
    pub copy: bool,
    /// Only copy to the clipboard; write no file
    #[arg(long, conflicts_with_all = ["output", "tmp"])]
    pub copy_only: bool,
    /// Shrink the image so its longest side is at most PX pixels
    #[arg(long, value_name = "PX")]
    pub max: Option<u32>,
    /// Image format (default: from the file name, else png)
    #[arg(long, value_enum)]
    pub format: Option<Format>,
    /// JPEG quality, 1-100
    #[arg(long, default_value_t = 85, value_parser = clap::value_parser!(u8).range(1..=100))]
    pub quality: u8,
    /// Wait this many seconds before capturing
    #[arg(long, value_name = "SECONDS")]
    pub delay: Option<f64>,
    /// Print a JSON line (path, size, where it is on the screen, scale) instead of the path
    #[arg(long)]
    pub json: bool,
}

/// What was written, for the caller (and for an AI mapping image pixels back to the screen:
/// screen_x = x + image_x / scale).
#[derive(Serialize, Debug)]
pub struct Saved {
    pub path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub source_width: u32,
    pub source_height: u32,
    pub scale: f64,
    pub copied: bool,
}

pub struct Encoded {
    pub bytes: Vec<u8>,
    pub format: Format,
    pub saved: Saved,
}

/// Shrinks and encodes. `area` is where the image came from on the screen.
pub fn encode(img: RgbImage, area: Rect, out: &Out) -> Result<Encoded> {
    let format = out
        .format
        .or_else(|| out.output.as_deref().and_then(Format::from_path))
        .unwrap_or(Format::Png);
    let (w0, h0) = img.dimensions();
    let img = match out.max {
        Some(m) if m > 0 && w0.max(h0) > m => {
            let s = m as f64 / w0.max(h0) as f64;
            let (w, h) = (
                ((w0 as f64 * s).round() as u32).max(1),
                ((h0 as f64 * s).round() as u32).max(1),
            );
            image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle)
        }
        _ => img,
    };
    let (w, h) = img.dimensions();
    let mut bytes = Vec::new();
    match format {
        Format::Png => image::codecs::png::PngEncoder::new_with_quality(
            &mut bytes,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Adaptive,
        )
        .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgb8)?,
        Format::Jpg => image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut bytes,
            if out.quality == 0 {
                85
            } else {
                out.quality.min(100)
            },
        )
        .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgb8)?,
    }
    let saved = Saved {
        path: None,
        width: w,
        height: h,
        x: area.x,
        y: area.y,
        source_width: w0,
        source_height: h0,
        scale: w as f64 / w0 as f64,
        copied: false,
    };
    Ok(Encoded {
        bytes,
        format,
        saved,
    })
}

/// Writes the file (unless --copy-only) and returns where.
pub fn write(enc: &mut Encoded, out: &Out) -> Result<()> {
    if out.copy_only {
        return Ok(());
    }
    match out.output.as_deref() {
        Some(p) if p == Path::new("-") => {
            let mut so = std::io::stdout().lock();
            so.write_all(&enc.bytes)?;
            so.flush()?;
            enc.saved.path = Some("-".into());
        }
        Some(p) => {
            if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("create {}", dir.display()))?;
            }
            std::fs::write(p, &enc.bytes).with_context(|| format!("write {}", p.display()))?;
            enc.saved.path = Some(absolute(p));
        }
        None => {
            let dir = if out.tmp { tmp_dir() } else { pictures_dir() };
            let p = new_file(&dir, enc.format.ext())?;
            std::fs::write(&p, &enc.bytes).with_context(|| format!("write {}", p.display()))?;
            enc.saved.path = Some(absolute(&p));
        }
    }
    Ok(())
}

/// Prints the result: the path, or JSON.
pub fn report(saved: &Saved, out: &Out) {
    if out.output.as_deref() == Some(Path::new("-")) {
        return; // stdout carries the image
    }
    if out.json {
        println!("{}", serde_json::to_string(saved).unwrap_or_default());
    } else if let Some(p) = &saved.path {
        println!("{p}");
    } else if saved.copied {
        println!("copied {}x{}", saved.width, saved.height);
    }
    let _ = std::io::stdout().flush();
}

fn absolute(p: &Path) -> String {
    std::path::absolute(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .display()
        .to_string()
}

/// ~/Pictures/Screenshots, or $SHOTX_DIR.
pub fn pictures_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("SHOTX_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    let pictures = std::process::Command::new("xdg-user-dir")
        .arg("PICTURES")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("Pictures"));
    pictures.join("Screenshots")
}

/// $XDG_RUNTIME_DIR/shotx: private to the user and emptied at logout.
pub fn tmp_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("shotx")
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// shotx_2026-12-18_17-35-20.png in `dir`, never overwriting one from the same second.
pub fn new_file(dir: &Path, ext: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    unsafe { libc::localtime_r(&now, &mut t) };
    let stem = format!(
        "shotx_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    );
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem}_{n}.{ext}"));
        n += 1;
    }
    Ok(p)
}

/// Asks where to save with the desktop's file dialog (zenity). None when cancelled.
pub fn ask_path(suggested: &Path) -> Result<Option<PathBuf>> {
    let out = std::process::Command::new("zenity")
        .args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            "--title=shotx",
        ])
        .arg(format!("--filename={}", suggested.display()))
        .output()
        .context("\"Save as\" needs zenity, the file dialog (apt install zenity)")?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || s.is_empty() {
        return Ok(None);
    }
    let mut p = PathBuf::from(s);
    if Format::from_path(&p).is_none() {
        p.set_extension("png");
    }
    Ok(Some(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinks_to_the_longest_side_and_reports_the_scale() {
        let img = RgbImage::new(400, 100);
        let out = Out {
            max: Some(200),
            format: Some(Format::Jpg),
            quality: 80,
            ..Default::default()
        };
        let e = encode(
            img,
            Rect {
                x: 10,
                y: 20,
                w: 400,
                h: 100,
            },
            &out,
        )
        .unwrap();
        assert_eq!((e.saved.width, e.saved.height), (200, 50));
        assert_eq!(e.saved.scale, 0.5);
        assert_eq!(&e.bytes[..2], &[0xff, 0xd8]); // JPEG
    }

    #[test]
    fn format_follows_the_file_name() {
        assert_eq!(Format::from_path(Path::new("a/b.JPEG")), Some(Format::Jpg));
        assert_eq!(Format::from_path(Path::new("a/b.png")), Some(Format::Png));
        assert_eq!(Format::from_path(Path::new("a/b")), None);
    }

    #[test]
    fn new_files_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("shotx-test-{}", std::process::id()));
        let a = new_file(&dir, "png").unwrap();
        std::fs::write(&a, b"x").unwrap();
        let b = new_file(&dir, "png").unwrap();
        assert_ne!(a, b);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
