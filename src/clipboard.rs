//! The X11 clipboard. Copying means owning the CLIPBOARD selection and handing the data to
//! whoever pastes, so after a copy shotx stays in the background (a forked child) until
//! something else is copied. Large images go out in pieces (INCR), as ICCCM requires.

use crate::x::X;
use anyhow::{Context, Result, bail};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;

/// Size of each INCR piece, and the largest image sent in one go.
const CHUNK: usize = 256 * 1024;

struct Transfer {
    requestor: Window,
    property: Atom,
    offset: usize,
}

/// Takes the clipboard with `data` (of type `mime`, an atom) and serves it from a
/// background child; this process returns at once.
pub fn copy(x: &X, data: Vec<u8>, mime: Atom) -> Result<()> {
    let c = &x.conn;
    let owner = c.generate_id()?;
    let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    c.create_window(
        0,
        owner,
        x.root(),
        -10,
        -10,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &aux,
    )?;
    let time = x.server_time()?;
    c.set_selection_owner(owner, x.atoms.CLIPBOARD, time)?;
    if c.get_selection_owner(x.atoms.CLIPBOARD)?.reply()?.owner != owner {
        bail!("could not take the clipboard");
    }
    c.flush()?;
    // The parent returns to its caller; the child keeps the clipboard.
    match unsafe { libc::fork() } {
        -1 => {} // no child: serve from here
        0 => {
            unsafe { libc::setsid() };
            // Nothing more to say on the caller's terminal or pipe.
            if let Ok(null) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/null")
            {
                use std::os::fd::AsRawFd;
                for fd in 0..3 {
                    unsafe { libc::dup2(null.as_raw_fd(), fd) };
                }
            }
            let _ = serve(x, owner, &data, mime, time);
            std::process::exit(0);
        }
        _ => return Ok(()),
    }
    serve(x, owner, &data, mime, time)
}

fn serve(x: &X, owner: Window, data: &[u8], mime: Atom, time: Timestamp) -> Result<()> {
    let (c, a) = (&x.conn, &x.atoms);
    let mut transfers: Vec<Transfer> = Vec::new();
    loop {
        match c.wait_for_event()? {
            Event::SelectionClear(e) if e.selection == a.CLIPBOARD && e.owner == owner => {
                return Ok(());
            }
            Event::SelectionRequest(e) => {
                // Old clients pass no property: use the target as the property.
                let property = if e.property == x11rb::NONE {
                    e.target
                } else {
                    e.property
                };
                let answered = if e.target == a.TARGETS {
                    c.change_property32(
                        PropMode::REPLACE,
                        e.requestor,
                        property,
                        AtomEnum::ATOM,
                        &[a.TARGETS, a.TIMESTAMP, mime],
                    )?;
                    true
                } else if e.target == a.TIMESTAMP {
                    c.change_property32(
                        PropMode::REPLACE,
                        e.requestor,
                        property,
                        AtomEnum::INTEGER,
                        &[time],
                    )?;
                    true
                } else if e.target == mime {
                    if data.len() <= CHUNK {
                        c.change_property8(PropMode::REPLACE, e.requestor, property, mime, data)?;
                    } else {
                        // INCR: announce the size, then a piece each time the requestor
                        // deletes the property.
                        let aux =
                            ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
                        c.change_window_attributes(e.requestor, &aux)?;
                        c.change_property32(
                            PropMode::REPLACE,
                            e.requestor,
                            property,
                            a.INCR,
                            &[data.len() as u32],
                        )?;
                        transfers
                            .retain(|t| !(t.requestor == e.requestor && t.property == property));
                        transfers.push(Transfer {
                            requestor: e.requestor,
                            property,
                            offset: 0,
                        });
                    }
                    true
                } else {
                    false
                };
                let notify = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: e.time,
                    requestor: e.requestor,
                    selection: e.selection,
                    target: e.target,
                    property: if answered { property } else { x11rb::NONE },
                };
                c.send_event(false, e.requestor, EventMask::NO_EVENT, notify)?;
                c.flush()?;
            }
            Event::PropertyNotify(e) if e.state == Property::DELETE => {
                if let Some(i) = transfers
                    .iter()
                    .position(|t| t.requestor == e.window && t.property == e.atom)
                {
                    let t = &mut transfers[i];
                    let end = (t.offset + CHUNK).min(data.len());
                    // The last, empty piece tells the requestor it has everything.
                    c.change_property8(
                        PropMode::REPLACE,
                        t.requestor,
                        t.property,
                        mime,
                        &data[t.offset..end],
                    )?;
                    if t.offset == end {
                        let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT);
                        let _ = c.change_window_attributes(t.requestor, &aux);
                        transfers.remove(i);
                    } else {
                        t.offset = end;
                    }
                    c.flush()?;
                }
            }
            _ => {}
        }
    }
}

/// The image on the clipboard: (bytes, "png" or "jpg"). Fails when it holds no image.
pub fn paste(x: &X) -> Result<(Vec<u8>, &'static str)> {
    let (c, a) = (&x.conn, &x.atoms);
    let win = c.generate_id()?;
    let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    c.create_window(
        0,
        win,
        x.root(),
        -10,
        -10,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &aux,
    )?;
    let time = x.server_time()?;

    let targets = request(x, win, a.TARGETS, time)?.context("the clipboard is empty")?;
    let offered: Vec<Atom> = targets
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_ne_bytes(*b))
        .collect();
    let (target, ext) = if offered.contains(&a.IMAGE_PNG) {
        (a.IMAGE_PNG, "png")
    } else if offered.contains(&a.IMAGE_JPEG) {
        (a.IMAGE_JPEG, "jpg")
    } else {
        bail!("the clipboard holds no image (PNG or JPEG)");
    };
    let data =
        request(x, win, target, time)?.context("the program that copied did not send the image")?;
    let _ = c.destroy_window(win);
    Ok((data, ext))
}

/// Asks the clipboard owner for `target`; follows INCR. None when refused.
fn request(x: &X, win: Window, target: Atom, time: Timestamp) -> Result<Option<Vec<u8>>> {
    let (c, a) = (&x.conn, &x.atoms);
    c.delete_property(win, a._SHOTX_DATA)?;
    c.convert_selection(win, a.CLIPBOARD, target, a._SHOTX_DATA, time)?;
    c.flush()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let ok = loop {
        if Instant::now() > deadline {
            bail!("the clipboard owner did not answer");
        }
        match c.poll_for_event()? {
            Some(Event::SelectionNotify(e)) if e.requestor == win => {
                break e.property != x11rb::NONE;
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    if !ok {
        return Ok(None);
    }
    let r = c
        .get_property(true, win, a._SHOTX_DATA, AtomEnum::ANY, 0, u32::MAX / 4)?
        .reply()?;
    c.flush()?;
    if r.type_ != a.INCR {
        return Ok(Some(r.value));
    }
    // INCR: each new value of the property is a piece; an empty one ends it.
    let mut data = Vec::new();
    let mut deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if Instant::now() > deadline {
            bail!("the clipboard transfer stalled");
        }
        match c.poll_for_event()? {
            Some(Event::PropertyNotify(e))
                if e.window == win && e.atom == a._SHOTX_DATA && e.state == Property::NEW_VALUE =>
            {
                let r = c
                    .get_property(true, win, a._SHOTX_DATA, AtomEnum::ANY, 0, u32::MAX / 4)?
                    .reply()?;
                c.flush()?;
                if r.value.is_empty() {
                    return Ok(Some(data));
                }
                data.extend_from_slice(&r.value);
                deadline = Instant::now() + Duration::from_secs(5);
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}
