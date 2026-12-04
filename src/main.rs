//! DeskBuddy — wallpaper-driven themes, a pomodoro timer and a task list in one
//! resident window. See docs/superpowers/specs/.

mod engine;
mod pomodoro;
mod tasks;
mod tray;
mod ui;

use std::sync::atomic::{AtomicBool, AtomicU8};
use std::sync::Mutex;

use eframe::egui;

/// Shared between the UI thread and the tray thread.
struct Shared {
    toggle: AtomicBool,
    start_pause: AtomicBool,
    quit: AtomicBool,
    /// `tray::IDLE`, `tray::FOCUS` or `tray::BREAK`
    phase: AtomicU8,
    ctx: Mutex<Option<egui::Context>>,
}

impl Shared {
    fn repaint(&self) {
        if let Some(ctx) = self.ctx.lock().unwrap().as_ref() {
            ctx.request_repaint();
        }
    }
}

fn main() {}
