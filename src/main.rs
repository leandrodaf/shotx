//! shotx: screenshots on Linux (X11), for people and for AI agents.

mod capture;
mod clipboard;
mod select;
mod x;

use anyhow::{Context, Result, bail};
use capture::{Format, Frame, Out};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use x::{Rect, X};

#[derive(Parser)]
#[command(
    name = "shotx",
    version,
    about = "Screenshots on Linux (X11): select an area over any window, games included, or capture from the command line",
    after_help = "Without a command, shotx opens the selector (bind it to a key).\n\
                  For AI agents: `shotx see` captures the screen and prints the path of a small JPEG to look at;\n\
                  `shotx windows --json` and `shotx monitors --json` describe what is on the screen."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Select an area with the mouse, then copy (Enter, Ctrl+C) or save it (Ctrl+S)
    Select {
        #[command(flatten)]
        out: Out,
    },
    /// The whole screen (every monitor)
    Full {
        #[command(flatten)]
        out: Out,
    },
    /// A rectangle of the screen, in pixels
    Region {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        #[command(flatten)]
        out: Out,
    },
    /// A window: the active one, or one picked by id or by title/class
    Window {
        /// Window id, as `shotx windows` shows it (e.g. 0x3a00007)
        #[arg(long, conflicts_with = "name")]
        id: Option<String>,
        /// Part of the title or class (case-insensitive); the frontmost match wins
        #[arg(long)]
        name: Option<String>,
        #[command(flatten)]
        out: Out,
    },
    /// One monitor, by index or output name (see `shotx monitors`); default: the one with the pointer
    Monitor {
        which: Option<String>,
        #[command(flatten)]
        out: Out,
    },
    /// For AI agents: the screen as a small JPEG in a temporary file; prints its path
    See {
        /// Longest side of the image, in pixels
        #[arg(long, default_value_t = 1568)]
        max: u32,
        /// Only this window (id or part of the title/class) instead of the whole screen
        #[arg(long)]
        window: Option<String>,
        /// Print a JSON line (path, size, scale and position, to map back to screen pixels)
        #[arg(long)]
        json: bool,
    },
    /// List the windows, front to back
    Windows {
        #[arg(long)]
        json: bool,
        /// Include minimized windows
        #[arg(long)]
        all: bool,
    },
    /// List the monitors
    Monitors {
        #[arg(long)]
        json: bool,
    },
    /// Where the mouse pointer is
    Cursor {
        #[arg(long)]
        json: bool,
    },
    /// Put an image file (PNG, JPEG) on the clipboard
    Copy { file: PathBuf },
    /// Save the image on the clipboard to a file; prints its path
    Paste {
        #[command(flatten)]
        out: Out,
    },
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli.cmd.unwrap_or(Cmd::Select {
        out: Out {
            quality: 85,
            ..Default::default()
        },
    })) {
        eprintln!("shotx: {e:#}");
        std::process::exit(1);
    }
}

fn run(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Select { out } => select(out),
        Cmd::Full { out } => {
            let x = connect_after(&out)?;
            shoot(&x, x.screen_rect(), &out)
        }
        Cmd::Region {
            x: rx,
            y,
            width,
            height,
            out,
        } => {
            let x = connect_after(&out)?;
            shoot(
                &x,
                Rect {
                    x: rx,
                    y,
                    w: width,
                    h: height,
                },
                &out,
            )
        }
        Cmd::Window { id, name, out } => {
            let x = connect_after(&out)?;
            let r = find_window(&x, id.as_deref().or(name.as_deref()))?;
            shoot(&x, r, &out)
        }
        Cmd::Monitor { which, out } => {
            let x = connect_after(&out)?;
            let mons = x.monitors()?;
            let m = match which.as_deref() {
                None => {
                    let p = x.pointer()?;
                    mons.iter().find(|m| m.rect.contains(p)).or(mons.first())
                }
                Some(w) => match w.parse::<usize>() {
                    Ok(i) => mons.iter().find(|m| m.index == i),
                    Err(_) => mons.iter().find(|m| m.name.eq_ignore_ascii_case(w)),
                },
            }
            .context("no such monitor (see `shotx monitors`)")?;
            shoot(&x, m.rect, &out)
        }
        Cmd::See { max, window, json } => {
            let x = X::connect()?;
            let area = match window.as_deref() {
                Some(w) => find_window(&x, Some(w))?,
                None => x.screen_rect(),
            };
            let out = Out {
                tmp: true,
                max: Some(max),
                format: Some(Format::Jpg),
                quality: 80,
                json,
                ..Default::default()
            };
            shoot(&x, area, &out)
        }
        Cmd::Windows { json, all } => {
            let x = X::connect()?;
            let list: Vec<_> = x
                .windows()?
                .into_iter()
                .filter(|w| all || !w.minimized)
                .collect();
            if json {
                println!("{}", serde_json::to_string(&list)?);
            } else {
                for w in list {
                    println!(
                        "{:<11} {:>4}x{:<4} {:>+5}{:>+5}  {}{}  {:?}",
                        w.id,
                        w.rect.w,
                        w.rect.h,
                        w.rect.x,
                        w.rect.y,
                        w.class,
                        if w.active {
                            " (active)"
                        } else if w.minimized {
                            " (minimized)"
                        } else {
                            ""
                        },
                        w.title
                    );
                }
            }
            Ok(())
        }
        Cmd::Monitors { json } => {
            let x = X::connect()?;
            let list = x.monitors()?;
            if json {
                println!("{}", serde_json::to_string(&list)?);
            } else {
                for m in list {
                    let primary = if m.primary { " (primary)" } else { "" };
                    println!(
                        "{}  {}  {}x{}{:+}{:+}{primary}",
                        m.index, m.name, m.rect.w, m.rect.h, m.rect.x, m.rect.y
                    );
                }
            }
            Ok(())
        }
        Cmd::Cursor { json } => {
            let x = X::connect()?;
            let (px, py) = x.pointer()?;
            if json {
                println!("{}", serde_json::json!({ "x": px, "y": py }));
            } else {
                println!("{px} {py}");
            }
            Ok(())
        }
        Cmd::Copy { file } => {
            let bytes = std::fs::read(&file).with_context(|| format!("read {}", file.display()))?;
            let x = X::connect()?;
            // PNG as is; anything else the image crate reads becomes PNG.
            let png = if bytes.starts_with(b"\x89PNG") {
                bytes
            } else {
                let img = image::load_from_memory(&bytes)
                    .context("not an image")?
                    .to_rgb8();
                let area = Rect {
                    x: 0,
                    y: 0,
                    w: img.width(),
                    h: img.height(),
                };
                capture::encode(
                    img,
                    area,
                    &Out {
                        format: Some(Format::Png),
                        ..Default::default()
                    },
                )?
                .bytes
            };
            clipboard::copy(&x, png, x.atoms.IMAGE_PNG)
        }
        Cmd::Paste { mut out } => {
            let x = X::connect()?;
            let (bytes, ext) = clipboard::paste(&x)?;
            let img = image::load_from_memory(&bytes)
                .context("the clipboard image could not be read")?
                .to_rgb8();
            let area = Rect {
                x: 0,
                y: 0,
                w: img.width(),
                h: img.height(),
            };
            if out.format.is_none() && out.output.is_none() {
                out.format = Some(if ext == "jpg" {
                    Format::Jpg
                } else {
                    Format::Png
                });
            }
            out.copy = false;
            let mut enc = capture::encode(img, area, &out)?;
            capture::write(&mut enc, &out)?;
            capture::report(&enc.saved, &out);
            Ok(())
        }
    }
}

/// Waits for --delay, then connects.
fn connect_after(out: &Out) -> Result<X> {
    if let Some(s) = out.delay.filter(|s| *s > 0.0) {
        std::thread::sleep(std::time::Duration::from_secs_f64(s));
    }
    X::connect()
}

/// Window by id or name; the active one when `query` is None.
fn find_window(x: &X, query: Option<&str>) -> Result<Rect> {
    let win = match query {
        None => x.active_window().context("no active window")?,
        Some(q) => {
            let as_id = q
                .strip_prefix("0x")
                .map(|h| u32::from_str_radix(h, 16))
                .or_else(|| Some(q.parse::<u32>()));
            match as_id {
                Some(Ok(id)) => id,
                _ => {
                    let q = q.to_lowercase();
                    x.windows()?
                        .into_iter()
                        .find(|w| {
                            !w.minimized
                                && (w.title.to_lowercase().contains(&q)
                                    || w.class.to_lowercase().contains(&q))
                        })
                        .with_context(|| {
                            format!("no visible window matches {q:?} (see `shotx windows`)")
                        })?
                        .xid
                }
            }
        }
    };
    if x.is_minimized(win) {
        bail!("the window is minimized: there is nothing of it on the screen");
    }
    x.window_rect(win)
}

/// Captures `area`, writes it as asked, copies it if asked, and prints where it went.
fn shoot(x: &X, area: Rect, out: &Out) -> Result<()> {
    let frame = Frame::grab(x, area)?;
    let (img, area) = frame.rgb(frame.rect)?;
    finish(x, img, area, out, out.copy || out.copy_only)
}

fn finish(x: &X, img: image::RgbImage, area: Rect, out: &Out, copy: bool) -> Result<()> {
    let mut enc = capture::encode(img, area, out)?;
    capture::write(&mut enc, out)?;
    enc.saved.copied = copy;
    capture::report(&enc.saved, out);
    if copy {
        let mime = if enc.format == Format::Jpg {
            x.atoms.IMAGE_JPEG
        } else {
            x.atoms.IMAGE_PNG
        };
        clipboard::copy(x, enc.bytes, mime)?;
    }
    Ok(())
}

/// The selector: Enter/Ctrl+C copies; Ctrl+S saves (to -o, or the pictures folder) and
/// copies; Ctrl+Shift+S asks where. With -o, any confirmation also writes there.
/// Exits with status 2 when cancelled.
fn select(out: Out) -> Result<()> {
    // One selector at a time: a second press while it is open does nothing.
    let lock_path = capture::tmp_dir().join("select.lock");
    std::fs::create_dir_all(capture::tmp_dir())?;
    let lock = std::fs::File::create(&lock_path).context("lock file")?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    if let Some(s) = out.delay.filter(|s| *s > 0.0) {
        std::thread::sleep(std::time::Duration::from_secs_f64(s));
    }
    let x = X::connect()?;
    let before = x.active_window();
    let frame = Frame::grab(&x, x.screen_rect())?;
    let choice = select::select(&x, &frame);
    drop(lock);
    x.restore_focus(before);
    let Some(choice) = choice? else {
        eprintln!("shotx: cancelled");
        std::process::exit(2);
    };
    let (img, area) = frame.rgb(choice.rect)?;
    let mut out = out;
    match choice.act {
        select::Act::Copy if out.output.is_none() => out.copy_only = true,
        select::Act::Copy | select::Act::Save => {}
        select::Act::SaveAs => {
            let suggested = capture::new_file(&capture::pictures_dir(), "png")?;
            let picked = capture::ask_path(&suggested)?;
            // The file dialog is a normal window and took the focus.
            x.restore_focus(before);
            match picked {
                Some(p) => out.output = Some(p),
                None => out.copy_only = true,
            }
        }
    }
    finish(&x, img, area, &out, true)
}
