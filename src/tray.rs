//! XEmbed tray icon. polybar's tray module speaks XEmbed, not StatusNotifier (it owns the
//! _NET_SYSTEM_TRAY_S<n> selection and docks client windows), so this is a small window
//! docked into that selection. Left-click toggles the window, right-click starts or pauses
//! the timer, and the colour shows the timer's phase.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use crate::Shared;

/// Values for `Shared::phase`.
pub const IDLE: u8 = 0;
pub const FOCUS: u8 = 1;
pub const BREAK: u8 = 2;

/// Fixed colours, deliberately not from the palette: "red = focus" has to stay red on a
/// red-accented wallpaper.
fn phase_pixel(phase: u8) -> u32 {
    match phase {
        FOCUS => 0xe04a3a,
        BREAK => 0x4a8fe0,
        _ => 0x29bf64,
    }
}

pub fn start(shared: Arc<Shared>) {
    std::thread::spawn(move || serve(shared));
}

fn intern_atom(conn: &impl x11rb::connection::Connection, name: &str) -> Result<u32, String> {
    use x11rb::protocol::xproto::ConnectionExt as _;
    conn.intern_atom(false, name.as_bytes())
        .map_err(|e| format!("intern {name}: {e}"))?
        .reply()
        .map(|r| r.atom)
        .map_err(|e| format!("intern {name} reply: {e}"))
}

fn wait_for_owner(
    conn: &impl x11rb::connection::Connection,
    sel: u32,
    max_polls: Option<usize>,
) -> Result<Option<u32>, String> {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let mut polls = 0usize;
    loop {
        let owner = conn
            .get_selection_owner(sel)
            .map_err(|e| format!("get_selection_owner: {e}"))?
            .reply()
            .map_err(|e| format!("get_selection_owner reply: {e}"))?
            .owner;
        if owner != x11rb::NONE {
            return Ok(Some(owner));
        }
        polls += 1;
        if max_polls.is_some_and(|limit| polls >= limit) {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn dock_icon(
    conn: &impl x11rb::connection::Connection,
    screen: &x11rb::protocol::xproto::Screen,
    owner: u32,
    xembed_info: u32,
    opcode: u32,
    shown: u32,
) -> Result<u32, String> {
    use x11rb::protocol::xproto::*;
    use x11rb::wrapper::ConnectionExt as _;

    let wid = conn.generate_id().map_err(|e| format!("generate_id: {e}"))?;
    conn.create_window(
        0, // COPY_DEPTH_FROM_PARENT
        wid,
        screen.root,
        -40,
        -40,
        22,
        22,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(shown)
            .event_mask(EventMask::BUTTON_PRESS | EventMask::STRUCTURE_NOTIFY),
    )
    .map_err(|e| format!("create_window: {e}"))?;
    // XEMBED: version 0, flags XEMBED_MAPPED
    conn.change_property32(PropMode::REPLACE, wid, xembed_info, xembed_info, &[0u32, 1u32])
        .map_err(|e| format!("change_property32: {e}"))?;
    // SYSTEM_TRAY_REQUEST_DOCK = 0
    let mut bytes = [0u8; 20];
    for (i, v) in [0u32, 0, wid, 0, 0].iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
    }
    conn.send_event(false, owner, EventMask::NO_EVENT, ClientMessageEvent::new(32, wid, opcode, bytes))
        .map_err(|e| format!("send_event: {e}"))?;
    conn.flush().ok();
    eprintln!("desk-buddy: icon 0x{wid:x} docked into tray 0x{owner:x}");
    Ok(wid)
}

fn run_icon_loop(
    conn: &impl x11rb::connection::Connection,
    screen: &x11rb::protocol::xproto::Screen,
    shared: &Shared,
    wid: u32,
    mut shown: u32,
    wait: &mut Duration,
) {
    use x11rb::protocol::xproto::*;
    // serve until the bar dies: X reparents our icon back to root then
    // (ReparentNotify with parent = root) — destroy and dock a fresh one. Every
    // event is matched against our window id: our own cleanup (destroying the old
    // icon) queues DestroyNotify for a past icon, and reacting to that instead of
    // the current one destroys the just-docked icon and storms forever.
    loop {
        match conn.poll_for_event() {
            Ok(Some(x11rb::protocol::Event::ButtonPress(ev))) if ev.event == wid => {
                // 1 is the left button, 3 the right (the menu); wheel and middle are ignored
                if ev.detail == 3 {
                    match shared.menu_at.lock() {
                        Ok(mut guard) => *guard = Some((ev.root_x, ev.root_y)),
                        Err(e) => eprintln!("desk-buddy: menu_at lock poisoned: {e}"),
                    }
                } else if ev.detail == 1 {
                    shared.toggle.store(true, Ordering::Relaxed);
                }
                shared.repaint();
            }
            Ok(Some(x11rb::protocol::Event::ReparentNotify(ev))) if ev.event == wid => {
                eprintln!("desk-buddy: reparent of 0x{wid:x} to 0x{:x}", ev.parent);
                if ev.parent == screen.root {
                    break;
                }
                // the bar embedded us: the next re-dock can start patient again
                *wait = Duration::from_secs(1);
            }
            Ok(Some(x11rb::protocol::Event::DestroyNotify(ev))) if ev.event == wid => {
                eprintln!("desk-buddy: icon 0x{wid:x} destroyed externally");
                *wait = (*wait * 2).min(Duration::from_secs(30));
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => {
                // poll and sleep rather than wait_for_event: a blocking wait would never
                // notice that the phase, and so the colour, changed
                let want = phase_pixel(shared.phase.load(Ordering::Relaxed));
                if want != shown {
                    shown = want;
                    if let Err(e) = conn.change_window_attributes(wid, &ChangeWindowAttributesAux::new().background_pixel(want)) {
                        eprintln!("desk-buddy: update icon colour failed: {e}");
                        break;
                    }
                    // a new background only shows on the next exposure: repaint it now
                    conn.clear_area(false, wid, 0, 0, 0, 0).ok();
                    conn.flush().ok();
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                eprintln!("desk-buddy: tray event loop error: {e}");
                break;
            }
        }
    }
}

fn serve_inner(shared: &Shared) -> Result<(), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt as _;

    let (conn, screen_num) = match x11rb::connect(None) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("desk-buddy: X11 connect failed, tray skipped: {e}");
            return Ok(());
        }
    };
    let screen = &conn.setup().roots[screen_num];
    let sel = intern_atom(&conn, &format!("_NET_SYSTEM_TRAY_S{screen_num}"))?;
    let opcode = intern_atom(&conn, "_NET_SYSTEM_TRAY_OPCODE")?;
    let xembed_info = intern_atom(&conn, "_XEMBED_INFO")?;

    // wait for a tray bar (launch.sh may start after us at login)
    if wait_for_owner(&conn, sel, Some(60))?.is_none() {
        eprintln!("desk-buddy: no XEmbed tray found, tray skipped");
        return Ok(());
    }

    // one cycle per tray (bar) lifetime; bars restart on every theme apply. A dock that
    // arrives before the bar's tray is ready is destroyed by the bar, so each retry
    // waits a little longer than the last; embedding resets the wait.
    let mut wait = Duration::from_secs(1);
    loop {
        eprintln!("desk-buddy: waiting for tray selection owner…");
        let Some(owner) = wait_for_owner(&conn, sel, None)? else {
            continue;
        };
        std::thread::sleep(wait);

        let shown = phase_pixel(shared.phase.load(Ordering::Relaxed));
        let wid = dock_icon(&conn, screen, owner, xembed_info, opcode, shown)?;

        run_icon_loop(&conn, screen, shared, wid, shown, &mut wait);

        if let Err(e) = conn.destroy_window(wid) {
            eprintln!("desk-buddy: destroy tray icon failed: {e}");
        }
        conn.flush().ok();
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn serve(shared: Arc<Shared>) {
    if let Err(e) = serve_inner(&shared) {
        eprintln!("desk-buddy: tray error: {e}");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn each_phase_has_its_own_fixed_colour() {
        assert_eq!(super::phase_pixel(super::IDLE), 0x29bf64);
        assert_eq!(super::phase_pixel(super::FOCUS), 0xe04a3a);
        assert_eq!(super::phase_pixel(super::BREAK), 0x4a8fe0);
    }
}
