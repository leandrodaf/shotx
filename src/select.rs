//! The interactive selector.
//!
//! Screenshot tools usually open their selector as a normal window: the window manager
//! gives it the focus, and a game in full screen minimizes. Here the frozen screen goes
//! into an override-redirect window, which the window manager never manages, and the
//! keyboard and pointer are grabbed only while selecting. The active window stays the
//! active window.

use crate::capture::Frame;
use crate::x::{Keymap, Rect, X};
use anyhow::{Result, bail};
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Copy,
    Save,
    SaveAs,
}

pub struct Choice {
    pub act: Act,
    pub rect: Rect,
}

const ACCENT: u32 = 0x3d_ae_e9;
const BUTTON: u32 = 0x23_26_2b;
const WHITE: u32 = 0xff_ff_ff;
const FONTS: [&[u8]; 2] = [
    b"-misc-fixed-bold-r-normal--18-120-100-100-c-90-iso10646-1",
    b"fixed",
];
const CHAR_W: i32 = 9;
const BTN_H: u32 = 34;

struct Texts {
    hint: &'static str,
    copy: &'static str,
    save: &'static str,
    save_as: &'static str,
}

/// Portuguese when the session speaks it, English otherwise.
fn texts() -> Texts {
    let lang = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.is_empty());
    if lang.is_some_and(|l| l.starts_with("pt")) {
        Texts {
            hint: " Arraste para selecionar    Ctrl+A: tela toda    Esc: cancelar ",
            copy: "\u{2713} Copiar  Ctrl+C",
            save: "Salvar  Ctrl+S",
            save_as: "Salvar como...",
        }
    } else {
        Texts {
            hint: " Drag to select    Ctrl+A: whole screen    Esc: cancel ",
            copy: "\u{2713} Copy  Ctrl+C",
            save: "Save  Ctrl+S",
            save_as: "Save as...",
        }
    }
}

struct Ui<'a> {
    x: &'a X,
    win: Window,
    back: Pixmap,
    bright: Pixmap,
    dim: Pixmap,
    gc_copy: Gcontext,
    gc_border: Gcontext,
    gc_btn: Gcontext,
    gc_text: Gcontext,
    gc_text_accent: Gcontext,
    gc_accent: Gcontext,
    w: u32,
    h: u32,
    t: Texts,
}

enum Button {
    Act(Act),
    Cancel,
}

/// Shows the frozen screen and lets the user pick an area and what to do with it.
/// None when cancelled.
pub fn select(x: &X, frame: &Frame) -> Result<Option<Choice>> {
    let c = &x.conn;
    let root = x.root();
    let depth = x.screen.root_depth;
    let (w, h) = (frame.rect.w, frame.rect.h);

    let pixmap = || -> Result<Pixmap> {
        let p = c.generate_id()?;
        c.create_pixmap(depth, p, root, w as u16, h as u16)?;
        Ok(p)
    };
    let (bright, dim, back) = (pixmap()?, pixmap()?, pixmap()?);
    let gc_copy = c.generate_id()?;
    c.create_gc(gc_copy, root, &CreateGCAux::new().graphics_exposures(0))?;
    frame.upload(x, bright, gc_copy, false)?;
    frame.upload(x, dim, gc_copy, true)?;

    let font = c.generate_id()?;
    let font_ok = FONTS.iter().any(|f| {
        c.open_font(font, f)
            .ok()
            .and_then(|ck| ck.check().ok())
            .is_some()
    });
    let gc = |fg: u32, bg: u32, lw: u32| -> Result<Gcontext> {
        let g = c.generate_id()?;
        let mut aux = CreateGCAux::new()
            .foreground(fg)
            .background(bg)
            .line_width(lw)
            .graphics_exposures(0);
        if font_ok {
            aux = aux.font(font);
        }
        c.create_gc(g, root, &aux)?;
        Ok(g)
    };
    let ui = Ui {
        x,
        win: c.generate_id()?,
        back,
        bright,
        dim,
        gc_copy,
        gc_border: gc(ACCENT, BUTTON, 2)?,
        gc_btn: gc(BUTTON, BUTTON, 1)?,
        gc_text: gc(WHITE, BUTTON, 1)?,
        gc_text_accent: gc(WHITE, ACCENT, 1)?,
        gc_accent: gc(ACCENT, ACCENT, 1)?,
        w,
        h,
        t: texts(),
    };

    // Crosshair from the cursor font (XC_crosshair = 34).
    let cursor_font = c.generate_id()?;
    c.open_font(cursor_font, b"cursor")?;
    let cursor = c.generate_id()?;
    c.create_glyph_cursor(
        cursor,
        cursor_font,
        cursor_font,
        34,
        35,
        0,
        0,
        0,
        0xffff,
        0xffff,
        0xffff,
    )?;

    let mask = EventMask::EXPOSURE
        | EventMask::KEY_PRESS
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::POINTER_MOTION;
    let aux = CreateWindowAux::new()
        .override_redirect(1)
        .background_pixmap(dim)
        .cursor(cursor)
        .event_mask(mask);
    c.create_window(
        depth,
        ui.win,
        root,
        0,
        0,
        w as u16,
        h as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        x.screen.root_visual,
        &aux,
    )?;
    c.change_property8(
        PropMode::REPLACE,
        ui.win,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        b"shotx",
    )?;
    c.map_window(ui.win)?;
    c.flush()?;

    let cleanup = |ui: &Ui| -> Result<()> {
        c.ungrab_keyboard(x11rb::CURRENT_TIME)?;
        c.ungrab_pointer(x11rb::CURRENT_TIME)?;
        c.destroy_window(ui.win)?;
        for p in [ui.bright, ui.dim, ui.back] {
            c.free_pixmap(p)?;
        }
        c.flush()?;
        Ok(())
    };
    if let Err(e) = grab(x, ui.win, cursor) {
        cleanup(&ui)?;
        return Err(e);
    }
    let keys = Keymap::load(c)?;

    let mut sel: Option<Rect> = None;
    let mut drag: Option<(i32, i32)> = None;
    let mut buttons: Vec<(Rect, Button)> = Vec::new();
    let mut last_click: Option<(Timestamp, (i32, i32))> = None;
    let mut dirty = true;
    let full = Rect { x: 0, y: 0, w, h };

    let result: Option<Act> = 'outer: loop {
        if dirty {
            buttons = ui.render(sel, drag.is_some())?;
            dirty = false;
        }
        let mut ev = Some(c.wait_for_event()?);
        while let Some(e) = ev {
            match e {
                Event::Expose(_) => dirty = true,
                Event::KeyPress(k) => {
                    let ctrl = u16::from(k.state) & u16::from(KeyButMask::CONTROL) != 0;
                    let shift = u16::from(k.state) & u16::from(KeyButMask::SHIFT) != 0;
                    match (keys.sym(k.detail), ctrl) {
                        (Some(0xff1b), _) => break 'outer None,
                        (Some(0xff0d | 0xff8d), _) | (Some(0x63 | 0x43), true) => {
                            break 'outer Some(Act::Copy);
                        }
                        (Some(0x73 | 0x53), true) => {
                            break 'outer Some(if shift { Act::SaveAs } else { Act::Save });
                        }
                        (Some(0x61 | 0x41), true) => {
                            sel = Some(full);
                            drag = None;
                            dirty = true;
                        }
                        _ => {}
                    }
                }
                Event::ButtonPress(b) if b.detail == 1 => {
                    let p = (b.event_x as i32, b.event_y as i32);
                    if let Some((_, btn)) = buttons.iter().find(|(r, _)| r.contains(p)) {
                        match btn {
                            Button::Act(a) => break 'outer Some(*a),
                            Button::Cancel => break 'outer None,
                        }
                    }
                    let double = last_click.is_some_and(|(t, q)| {
                        b.time.wrapping_sub(t) < 400
                            && (q.0 - p.0).abs() < 6
                            && (q.1 - p.1).abs() < 6
                    });
                    if double && sel.is_some_and(|r| r.contains(p)) {
                        break 'outer Some(Act::Copy);
                    }
                    last_click = Some((b.time, p));
                    drag = Some(p);
                    dirty = true;
                }
                Event::MotionNotify(m) => {
                    if let Some(s) = drag {
                        let r = Rect::from_points(s, (m.event_x as i32, m.event_y as i32));
                        if r.w >= 3 && r.h >= 3 {
                            sel = Some(r);
                            dirty = true;
                        }
                    }
                }
                Event::ButtonRelease(b) if b.detail == 1 => {
                    if let Some(s) = drag.take() {
                        let r = Rect::from_points(s, (b.event_x as i32, b.event_y as i32));
                        // A click without a drag keeps the selection (double click copies it).
                        if r.w >= 3 && r.h >= 3 {
                            sel = Some(r);
                        }
                        dirty = true;
                    }
                }
                Event::ButtonPress(b) if b.detail == 3 => break 'outer None,
                _ => {}
            }
            ev = c.poll_for_event()?;
        }
    };
    cleanup(&ui)?;

    let Some(act) = result else { return Ok(None) };
    // Nothing selected: the whole screen.
    let rect = sel.unwrap_or(full);
    let rect = Rect {
        x: rect.x + frame.rect.x,
        y: rect.y + frame.rect.y,
        ..rect
    };
    Ok(Some(Choice { act, rect }))
}

/// Keyboard and pointer grabs. They can fail for a moment while the window maps or
/// while another program holds a grab, so try for a second.
fn grab(x: &X, win: Window, cursor: Cursor) -> Result<()> {
    let c = &x.conn;
    let (mut kb, mut ptr) = (false, false);
    for _ in 0..50 {
        if !kb {
            let r = c
                .grab_keyboard(
                    false,
                    win,
                    x11rb::CURRENT_TIME,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )?
                .reply()?;
            kb = r.status == GrabStatus::SUCCESS;
        }
        if !ptr {
            let mask =
                EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
            let r = c
                .grab_pointer(
                    false,
                    win,
                    mask,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                    win,
                    cursor,
                    x11rb::CURRENT_TIME,
                )?
                .reply()?;
            ptr = r.status == GrabStatus::SUCCESS;
        }
        if kb && ptr {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    bail!(
        "could not grab the {} (another program holds it)",
        if kb { "pointer" } else { "keyboard" }
    )
}

impl Ui<'_> {
    /// Draws the frame into the back buffer and shows it. Returns the toolbar buttons.
    fn render(&self, sel: Option<Rect>, dragging: bool) -> Result<Vec<(Rect, Button)>> {
        let c = &self.x.conn;
        let (w, h) = (self.w as u16, self.h as u16);
        c.copy_area(self.dim, self.back, self.gc_copy, 0, 0, 0, 0, w, h)?;
        let mut buttons = Vec::new();
        if let Some(r) = sel {
            let (x, y, rw, rh) = (r.x as i16, r.y as i16, r.w as u16, r.h as u16);
            c.copy_area(self.bright, self.back, self.gc_copy, x, y, x, y, rw, rh)?;
            c.poly_rectangle(
                self.back,
                self.gc_border,
                &[Rectangle {
                    x: x - 1,
                    y: y - 1,
                    width: rw + 1,
                    height: rh + 1,
                }],
            )?;
            let label = format!(" {} x {} ", r.w, r.h);
            let ly = if r.y > 26 { r.y - 8 } else { r.y + 20 };
            self.text(self.gc_text_accent, r.x, ly, &label)?;
            if !dragging {
                buttons = self.toolbar(r)?;
            }
        } else {
            let x = (self.w as i32 - self.t.hint.chars().count() as i32 * CHAR_W) / 2;
            self.text(self.gc_text, x, 40, self.t.hint)?;
        }
        c.copy_area(self.back, self.win, self.gc_copy, 0, 0, 0, 0, w, h)?;
        c.flush()?;
        Ok(buttons)
    }

    fn toolbar(&self, r: Rect) -> Result<Vec<(Rect, Button)>> {
        let items: [(&str, Button, bool); 4] = [
            (self.t.copy, Button::Act(Act::Copy), true),
            (self.t.save, Button::Act(Act::Save), false),
            (self.t.save_as, Button::Act(Act::SaveAs), false),
            ("\u{2715}", Button::Cancel, false),
        ];
        let widths: Vec<u32> = items
            .iter()
            .map(|(t, ..)| (t.chars().count() as i32 * CHAR_W + 24) as u32)
            .collect();
        let total: i32 = widths.iter().map(|w| *w as i32 + 6).sum::<i32>() - 6;
        // Under the selection, right-aligned; above it, or inside, when there is no room.
        let bottom = r.y + r.h as i32;
        let y = if bottom + 8 + BTN_H as i32 <= self.h as i32 {
            bottom + 8
        } else if r.y - 8 - BTN_H as i32 >= 0 {
            r.y - 8 - BTN_H as i32
        } else {
            bottom - 8 - BTN_H as i32
        };
        let mut x = (r.x + r.w as i32 - total).clamp(4, (self.w as i32 - total - 4).max(4));
        let mut out = Vec::new();
        for ((label, btn, primary), w) in items.into_iter().zip(widths) {
            let (fill, text) = if primary {
                (self.gc_accent, self.gc_text_accent)
            } else {
                (self.gc_btn, self.gc_text)
            };
            let rect = Rectangle {
                x: x as i16,
                y: y as i16,
                width: w as u16,
                height: BTN_H as u16,
            };
            self.x.conn.poly_fill_rectangle(self.back, fill, &[rect])?;
            self.text(text, x + 12, y + 23, label)?;
            out.push((Rect { x, y, w, h: BTN_H }, btn));
            x += w as i32 + 6;
        }
        Ok(out)
    }

    fn text(&self, gc: Gcontext, x: i32, y: i32, s: &str) -> Result<()> {
        let chars: Vec<Char2b> = s
            .chars()
            .take(255)
            .map(|ch| {
                let u = (ch as u32).min(0xffff);
                Char2b {
                    byte1: (u >> 8) as u8,
                    byte2: u as u8,
                }
            })
            .collect();
        self.x
            .conn
            .image_text16(self.back, gc, x as i16, y as i16, &chars)?;
        Ok(())
    }
}
