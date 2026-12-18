//! Talking to the X server: atoms, windows, monitors, focus and keyboard.

use anyhow::{Context, Result};
use serde::Serialize;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        TIMESTAMP,
        INCR,
        UTF8_STRING,
        WM_STATE,
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST_STACKING,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_DESKTOP,
        _SHOTX_DATA,
        IMAGE_PNG: b"image/png",
        IMAGE_JPEG: b"image/jpeg",
    }
}

pub struct X {
    pub conn: RustConnection,
    pub screen: Screen,
    pub atoms: Atoms,
}

/// A rectangle in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn from_points(a: (i32, i32), b: (i32, i32)) -> Rect {
        let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
        let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
        Rect {
            x: x0,
            y: y0,
            w: (x1 - x0) as u32,
            h: (y1 - y0) as u32,
        }
    }
    pub fn contains(&self, p: (i32, i32)) -> bool {
        p.0 >= self.x
            && p.1 >= self.y
            && p.0 < self.x + self.w as i32
            && p.1 < self.y + self.h as i32
    }
    /// The part of `self` inside `other`; None when they do not overlap.
    pub fn intersect(&self, other: Rect) -> Option<Rect> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w as i32).min(other.x + other.w as i32);
        let y1 = (self.y + self.h as i32).min(other.y + other.h as i32);
        (x1 > x0 && y1 > y0).then(|| Rect {
            x: x0,
            y: y0,
            w: (x1 - x0) as u32,
            h: (y1 - y0) as u32,
        })
    }
}

#[derive(Serialize)]
pub struct WindowInfo {
    pub id: String,
    #[serde(skip)]
    pub xid: Window,
    pub title: String,
    pub class: String,
    pub pid: Option<u32>,
    #[serde(flatten)]
    pub rect: Rect,
    pub active: bool,
    pub minimized: bool,
    pub desktop: Option<u32>,
}

#[derive(Serialize)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub primary: bool,
    #[serde(flatten)]
    pub rect: Rect,
}

impl X {
    pub fn connect() -> Result<X> {
        // Under Wayland, DISPLAY reaches XWayland, which sees only X11 windows: the capture
        // would be wrong, so say it instead.
        if std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland") {
            anyhow::bail!(
                "this is a Wayland session; shotx works on X11 (choose \"GNOME on Xorg\" at login)"
            );
        }
        let (conn, n) = x11rb::connect(None)
            .context("no X display: shotx needs an X11 session (DISPLAY is not set or refused the connection)")?;
        let screen = conn.setup().roots[n].clone();
        let atoms = Atoms::new(&conn)?.reply()?;
        Ok(X {
            conn,
            screen,
            atoms,
        })
    }

    pub fn root(&self) -> Window {
        self.screen.root
    }

    pub fn screen_rect(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: self.screen.width_in_pixels as u32,
            h: self.screen.height_in_pixels as u32,
        }
    }

    fn prop32(&self, win: Window, prop: Atom, ty: impl Into<Atom>, len: u32) -> Vec<u32> {
        self.conn
            .get_property(false, win, prop, ty.into(), 0, len)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    fn text(&self, win: Window, prop: Atom, ty: impl Into<Atom>) -> Option<String> {
        let r = self
            .conn
            .get_property(false, win, prop, ty.into(), 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        (!r.value.is_empty()).then(|| String::from_utf8_lossy(&r.value).into_owned())
    }

    /// The window the user is in.
    pub fn active_window(&self) -> Option<Window> {
        self.prop32(
            self.root(),
            self.atoms._NET_ACTIVE_WINDOW,
            AtomEnum::WINDOW,
            1,
        )
        .first()
        .copied()
        .filter(|w| *w != 0)
    }

    pub fn is_minimized(&self, win: Window) -> bool {
        self.prop32(win, self.atoms.WM_STATE, self.atoms.WM_STATE, 1)
            .first()
            == Some(&3)
            || self
                .prop32(win, self.atoms._NET_WM_STATE, AtomEnum::ATOM, 32)
                .contains(&self.atoms._NET_WM_STATE_HIDDEN)
    }

    /// Where a window is on the screen (its client area, without the title bar).
    pub fn window_rect(&self, win: Window) -> Result<Rect> {
        let g = self
            .conn
            .get_geometry(win)?
            .reply()
            .context("window not found")?;
        let t = self
            .conn
            .translate_coordinates(win, self.root(), 0, 0)?
            .reply()?;
        Ok(Rect {
            x: t.dst_x as i32,
            y: t.dst_y as i32,
            w: g.width as u32,
            h: g.height as u32,
        })
    }

    /// Managed windows, front to back.
    pub fn windows(&self) -> Result<Vec<WindowInfo>> {
        let active = self.active_window();
        let mut list = self.prop32(
            self.root(),
            self.atoms._NET_CLIENT_LIST_STACKING,
            AtomEnum::WINDOW,
            4096,
        );
        list.reverse();
        let mut out = Vec::new();
        for w in list {
            let Ok(rect) = self.window_rect(w) else {
                continue;
            };
            let title = self
                .text(w, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING)
                .or_else(|| self.text(w, AtomEnum::WM_NAME.into(), AtomEnum::STRING))
                .unwrap_or_default();
            // WM_CLASS is "instance\0Class\0"; the class is the readable one.
            let class = self
                .text(w, AtomEnum::WM_CLASS.into(), AtomEnum::STRING)
                .map(|c| {
                    c.split('\0')
                        .rfind(|s| !s.is_empty())
                        .unwrap_or("")
                        .to_string()
                })
                .unwrap_or_default();
            out.push(WindowInfo {
                id: format!("0x{w:x}"),
                xid: w,
                title,
                class,
                pid: self
                    .prop32(w, self.atoms._NET_WM_PID, AtomEnum::CARDINAL, 1)
                    .first()
                    .copied(),
                rect,
                active: Some(w) == active,
                minimized: self.is_minimized(w),
                desktop: self
                    .prop32(w, self.atoms._NET_WM_DESKTOP, AtomEnum::CARDINAL, 1)
                    .first()
                    .copied(),
            });
        }
        Ok(out)
    }

    pub fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        let r = self
            .conn
            .randr_get_monitors(self.root(), true)?
            .reply()
            .context("RandR")?;
        let mut out = Vec::new();
        for (index, m) in r.monitors.iter().enumerate() {
            let name = self
                .conn
                .get_atom_name(m.name)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|n| String::from_utf8_lossy(&n.name).into_owned())
                .unwrap_or_default();
            out.push(MonitorInfo {
                index,
                name,
                primary: m.primary,
                rect: Rect {
                    x: m.x as i32,
                    y: m.y as i32,
                    w: m.width as u32,
                    h: m.height as u32,
                },
            });
        }
        if out.is_empty() {
            out.push(MonitorInfo {
                index: 0,
                name: "screen".into(),
                primary: true,
                rect: self.screen_rect(),
            });
        }
        Ok(out)
    }

    pub fn pointer(&self) -> Result<(i32, i32)> {
        let p = self.conn.query_pointer(self.root())?.reply()?;
        Ok((p.root_x as i32, p.root_y as i32))
    }

    /// Current X server time, read from the PropertyNotify of a throwaway window.
    pub fn server_time(&self) -> Result<Timestamp> {
        let c = &self.conn;
        let w = c.generate_id()?;
        let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        c.create_window(
            0,
            w,
            self.root(),
            -1,
            -1,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &aux,
        )?;
        c.change_property8(
            PropMode::APPEND,
            w,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            &[],
        )?;
        c.flush()?;
        let time = loop {
            if let Event::PropertyNotify(e) = c.wait_for_event()?
                && e.window == w
            {
                break e.time;
            }
        };
        c.destroy_window(w)?;
        Ok(time)
    }

    /// Brings `win` back to the front when it was minimized or lost its place.
    pub fn restore_focus(&self, win: Option<Window>) {
        let Some(win) = win else { return };
        let minimized = self.is_minimized(win);
        if !minimized && self.active_window() == Some(win) {
            return;
        }
        // As a pager (source 2) with a real server time, which Mutter and others honor.
        let time = self.server_time().unwrap_or(0);
        let ev =
            ClientMessageEvent::new(32, win, self.atoms._NET_ACTIVE_WINDOW, [2, time, 0, 0, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = self.conn.send_event(false, self.root(), mask, ev);
        let _ = self.conn.flush();
    }
}

/// Keycode -> first keysym, enough for Esc, Enter and a few letters.
pub struct Keymap {
    min: u8,
    per: usize,
    syms: Vec<u32>,
}

impl Keymap {
    pub fn load(conn: &RustConnection) -> Result<Keymap> {
        let s = conn.setup();
        let (min, max) = (s.min_keycode, s.max_keycode);
        let r = conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
        Ok(Keymap {
            min,
            per: r.keysyms_per_keycode as usize,
            syms: r.keysyms,
        })
    }
    pub fn sym(&self, code: u8) -> Option<u32> {
        let i = code.checked_sub(self.min)? as usize * self.per;
        self.syms.get(i).copied().filter(|s| *s != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::Rect;

    #[test]
    fn rects() {
        let r = Rect::from_points((10, 20), (4, 2));
        assert_eq!(
            r,
            Rect {
                x: 4,
                y: 2,
                w: 6,
                h: 18
            }
        );
        assert!(r.contains((4, 2)) && !r.contains((10, 2)));
        let screen = Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 50,
        };
        assert_eq!(
            Rect {
                x: -5,
                y: 40,
                w: 20,
                h: 20
            }
            .intersect(screen),
            Some(Rect {
                x: 0,
                y: 40,
                w: 15,
                h: 10
            })
        );
        assert_eq!(
            Rect {
                x: 200,
                y: 0,
                w: 5,
                h: 5
            }
            .intersect(screen),
            None
        );
    }
}
