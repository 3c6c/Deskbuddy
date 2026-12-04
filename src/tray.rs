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

fn serve(shared: Arc<Shared>) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::*;
    use x11rb::wrapper::ConnectionExt as _;

    let (conn, screen_num) = match x11rb::connect(None) {
        Ok(c) => c,
        Err(e) => return eprintln!("desk-buddy: X11 connect failed, tray skipped: {e}"),
    };
    let screen = &conn.setup().roots[screen_num as usize];
    let atom = |name: &str| conn.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
    let sel = atom(&format!("_NET_SYSTEM_TRAY_S{screen_num}"));
    let opcode = atom("_NET_SYSTEM_TRAY_OPCODE");
    let xembed_info = atom("_XEMBED_INFO");

    // wait for a tray bar (launch.sh may start after us at login)
    let mut owner = 0u32;
    for _ in 0..60 {
        owner = conn.get_selection_owner(sel).unwrap().reply().unwrap().owner;
        if owner != x11rb::NONE {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if owner == x11rb::NONE {
        return eprintln!("desk-buddy: no XEmbed tray found, tray skipped");
    }

    // one cycle per tray (bar) lifetime; bars restart on every theme apply. A dock that
    // arrives before the bar's tray is ready is destroyed by the bar, so each retry
    // waits a little longer than the last; embedding resets the wait.
    let mut wait = Duration::from_secs(1);
    loop {
        eprintln!("desk-buddy: waiting for tray selection owner…");
        let owner = loop {
            let o = conn.get_selection_owner(sel).unwrap().reply().unwrap().owner;
            if o != x11rb::NONE {
                break o;
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        std::thread::sleep(wait);

        let wid = conn.generate_id().unwrap();
        let mut shown = phase_pixel(shared.phase.load(Ordering::Relaxed));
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
        .unwrap();
        // XEMBED: version 0, flags XEMBED_MAPPED
        conn.change_property32(PropMode::REPLACE, wid, xembed_info, xembed_info, &[0u32, 1u32]).unwrap();
        // SYSTEM_TRAY_REQUEST_DOCK = 0
        conn.send_event(
            false,
            owner,
            EventMask::NO_EVENT,
            {
                let mut bytes = [0u8; 20];
                for (i, v) in [0u32, 0, wid, 0, 0].iter().enumerate() {
                    bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
                }
                ClientMessageEvent::new(32, wid, opcode, bytes)
            },
        )
        .unwrap();
        conn.flush().ok();
        eprintln!("desk-buddy: icon 0x{wid:x} docked into tray 0x{owner:x}");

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
                        *shared.menu_at.lock().unwrap() = Some((ev.root_x, ev.root_y));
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
                    wait = Duration::from_secs(1);
                }
                Ok(Some(x11rb::protocol::Event::DestroyNotify(ev))) if ev.event == wid => {
                    eprintln!("desk-buddy: icon 0x{wid:x} destroyed externally");
                    wait = (wait * 2).min(Duration::from_secs(30));
                    break;
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    // poll and sleep rather than wait_for_event: a blocking wait would never
                    // notice that the phase, and so the colour, changed
                    let want = phase_pixel(shared.phase.load(Ordering::Relaxed));
                    if want != shown {
                        shown = want;
                        conn.change_window_attributes(wid, &ChangeWindowAttributesAux::new().background_pixel(want)).unwrap();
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
        let _ = conn.destroy_window(wid);
        conn.flush().ok();
        std::thread::sleep(Duration::from_millis(300));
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
