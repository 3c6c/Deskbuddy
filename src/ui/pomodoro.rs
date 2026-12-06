//! Pomodoro tab: the countdown ring, the controls, inline settings and the task selector.
//! Inputs go straight into the state machine; the events come back to the caller.

use std::ops::RangeInclusive;
use std::time::Duration;

use eframe::egui;
use rusqlite::Connection;

use crate::pomodoro::{Event, Phase, Pomodoro, Settings, State};
use crate::tasks::{self, Stats};
use crate::ui::{card, primary, right_label, Palette};

/// The tray's phase colours, so the ring and the tray square always agree.
const FOCUS: egui::Color32 = egui::Color32::from_rgb(0xe0, 0x4a, 0x3a);
const BREAK: egui::Color32 = egui::Color32::from_rgb(0x4a, 0x8f, 0xe0);
const IDLE: egui::Color32 = egui::Color32::from_rgb(0x29, 0xbf, 0x64);
const EASE_SECS: f64 = 0.3;

/// mm:ss; minutes may run past 59 (a two-hour focus is "120:00").
pub fn clock(time: Duration) -> String {
    let s = time.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

/// Points along a circle, clockwise from twelve o'clock. `range` is the fraction of the
/// full turn to cover.
fn circle(center: egui::Pos2, radius: f32, range: RangeInclusive<f32>) -> Vec<egui::Pos2> {
    const STEPS: usize = 90;
    let (from, to) = (*range.start(), *range.end());
    (0..=STEPS)
        .map(|i| {
            let turn = from + (to - from) * i as f32 / STEPS as f32;
            let angle = (turn * 360.0 - 90.0).to_radians();
            center + radius * egui::vec2(angle.cos(), angle.sin())
        })
        .collect()
}

/// The timer tab's own frame state: whether the settings card is open, remembered for
/// the session.
#[derive(Default)]
pub struct PomodoroTab {
    open: bool,
}

impl PomodoroTab {
    pub fn new() -> Self {
        PomodoroTab { open: false }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, pomo: &mut Pomodoro, db: &Connection, palette: &Option<Palette>, stats: Stats, events: &mut Vec<Event>) {
        let muted = palette.map(|p| p.muted).unwrap_or(egui::Color32::from_gray(120));
        // settings live in a bottom panel: content drawn after a centered Ui lays out
        // below the panel's edge (off screen), so the ring card takes what remains
        egui::TopBottomPanel::bottom("pomodoro-bottom")
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::none().inner_margin(egui::Margin { top: 8.0, ..Default::default() }))
            .show_inside(ui, |ui| {
                card(ui, |ui| {
                    // the whole header row toggles the form
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::click());
                    let ink = ui.visuals().text_color();
                    ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, "Settings", egui::FontId::proportional(15.0), ink);
                    // a chevron that flips as the card opens
                    let dy = if self.open { -2.5_f32 } else { 2.5 };
                    let tip = egui::pos2(rect.right() - 10.0, rect.center().y + dy);
                    let pts = vec![tip + egui::vec2(-4.0, -dy), tip, tip + egui::vec2(4.0, -dy)];
                    ui.painter().add(egui::Shape::line(pts, egui::Stroke::new(1.6_f32, ink.gamma_multiply(0.7))));
                    if response.clicked() {
                        self.open = !self.open;
                    }
                    if self.open {
                        ui.add_space(8.0);
                        settings(ui, pomo, db);
                    }
                });
            });
        egui::CentralPanel::default().frame(egui::Frame::none()).show_inside(ui, |ui| {
            // scroll only when the window is tiled too short for the ring
            egui::ScrollArea::vertical().id_salt("scroll-pomodoro").auto_shrink([false, false]).show(ui, |ui| {
                ui.set_min_height(ui.available_height());
                card(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        let size = (ui.available_height() - 150.0).clamp(160.0, 300.0);
                        ring(ui, pomo, palette, size);
                        dots(ui, pomo, palette, muted);
                        ui.add_space(4.0);
                        controls(ui, pomo, events);
                        ui.add_space(10.0);
                        // the focus picker as the ring card's footer: what the timer counts toward
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Focusing on").weak());
                            // reserve exactly what the stats line measures: a long
                            // task title elides instead of colliding with it
                            let stats_text = stats_line(stats);
                            let stats_w = ui
                                .painter()
                                .layout_no_wrap(stats_text.clone(), egui::FontId::proportional(12.0), muted)
                                .size()
                                .x
                                + 16.0;
                            focus_picker(ui, db, stats_w);
                            right_label(ui, &stats_text, 12.0, muted);
                        });
                    });
                });
            });
        });
    }
}

/// "50 min focused today · 2 sessions · 3-day streak"
pub fn stats_line(s: Stats) -> String {
    let sessions = if s.sessions == 1 { "1 session".to_string() } else { format!("{} sessions", s.sessions) };
    format!("{} min focused today · {sessions} · {}-day streak", s.minutes, s.streak)
}

fn focus_picker(ui: &mut egui::Ui, db: &Connection, stats_room: f32) {
    let open = tasks::open_tasks(db).unwrap_or_default();
    let active = tasks::active(db).ok().flatten();
    let selected = active.as_ref().map(|t| t.title.clone()).unwrap_or_else(|| "(none)".into());
    egui::ComboBox::from_id_salt("focus-task")
        .width((ui.available_width() - stats_room).max(120.0))
        .selected_text(selected)
        .show_ui(ui, |ui| {
        if ui.selectable_label(active.is_none(), "(none)").clicked() {
            let _ = tasks::set_active(db, None);
        }
        for task in &open {
            let selected = active.as_ref().map(|t| t.id) == Some(task.id);
            if ui.selectable_label(selected, &task.title).clicked() {
                let _ = tasks::set_active(db, Some(task.id));
            }
        }
    });
}

/// One dot per round: filled once that round's focus has ended.
fn dots(ui: &mut egui::Ui, pomo: &Pomodoro, palette: &Option<Palette>, muted: egui::Color32) {
    let fill = palette.map(|p| p.accent).unwrap_or(FOCUS);
    // focus phases ended this cycle; during a break the round's focus just ended
    let ended = if pomo.phase() == Phase::Focus { pomo.round() - 1 } else { pomo.round() };
    let width = 16.0 * pomo.rounds() as f32;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 16.0), egui::Sense::hover());
    for i in 1..=pomo.rounds() {
        let c = egui::pos2(rect.left() + 16.0 * (i as f32 - 0.5), rect.center().y);
        if i <= ended {
            ui.painter().circle_filled(c, 5.0, fill);
        } else {
            ui.painter().circle_stroke(c, 5.0, egui::Stroke::new(1.5_f32, muted));
        }
    }
}

/// Start / Pause / Resume as the main button, Skip and Reset beside it, centred.
fn controls(ui: &mut egui::Ui, pomo: &mut Pomodoro, events: &mut Vec<Event>) {
    let idle = pomo.state() == State::Idle;
    let width = if idle { 78.0 } else { 78.0 + 2.0 * (56.0 + 8.0) };
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
        match pomo.state() {
            State::Idle => {
                if primary(ui, "Start").clicked() {
                    events.extend(pomo.start());
                }
            }
            State::Running => {
                if primary(ui, "Pause").clicked() {
                    pomo.pause();
                }
            }
            State::Paused => {
                if primary(ui, "Resume").clicked() {
                    pomo.resume();
                }
            }
        }
        if !idle {
            if ui.add(egui::Button::new("Skip").min_size(egui::vec2(56.0, 24.0))).clicked() {
                events.extend(pomo.skip());
            }
            if ui.add(egui::Button::new("Reset").min_size(egui::vec2(56.0, 24.0))).clicked() {
                events.extend(pomo.reset());
            }
        }
    });
}

fn settings(ui: &mut egui::Ui, pomo: &mut Pomodoro, db: &Connection) {
    let s = pomo.settings();
    let (mut focus, mut short, mut long) = (s.focus.as_secs(), s.short.as_secs(), s.long.as_secs());
    let mut rounds = s.rounds;
    let mut sound = tasks::get_setting(db, "sound").as_deref() != Some("off");
    let mut dnd = tasks::get_setting(db, "dnd").as_deref() != Some("off");
    let mut care = tasks::get_setting(db, "care").as_deref() != Some("off");
    // two columns, durations | switches: one column grew tall enough to push Start off
    ui.horizontal_top(|ui| {
        egui::Grid::new("pomo-settings").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
            for (label, secs) in [("Focus", &mut focus), ("Short break", &mut short), ("Long break", &mut long)] {
                ui.label(label);
                let shown = if *secs % 60 == 0 { format!("{} min", *secs / 60) } else { format!("{}:{:02}", *secs / 60, *secs % 60) };
                if let Some(up) = stepper(ui, &shown, *secs > 10, *secs < 7200) {
                    *secs = step(*secs, up);
                }
                ui.end_row();
            }
            ui.label("Rounds");
            if let Some(up) = stepper(ui, &rounds.to_string(), rounds > 1, rounds < 12) {
                rounds = if up { rounds + 1 } else { rounds - 1 };
            }
            ui.end_row();
        });
        ui.add_space(32.0);
        egui::Grid::new("pomo-toggles").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
            for (key, on, text) in [
                ("sound", &mut sound, "Chime when a phase ends"),
                ("dnd", &mut dnd, "Do Not Disturb while focusing"),
                ("care", &mut care, "Nudge me to drink water, blink, stretch"),
            ] {
                ui.label(text);
                if crate::ui::switch(ui, on).changed() {
                    let _ = tasks::set_setting(db, key, if *on { "on" } else { "off" });
                }
                ui.end_row();
            }
        });
    });
    let new = Settings {
        focus: Duration::from_secs(focus),
        short: Duration::from_secs(short),
        long: Duration::from_secs(long),
        rounds,
    };
    if new != s {
        pomo.set_settings(new);
        save_settings(db, new);
    }
}

/// `[−] value [+]`; Some(true) when + was clicked, Some(false) for −.
fn stepper(ui: &mut egui::Ui, value: &str, down: bool, up: bool) -> Option<bool> {
    let mut clicked = None;
    ui.horizontal(|ui| {
        let size = egui::vec2(28.0, 24.0);
        if ui.add_enabled(down, egui::Button::new("−").min_size(size)).clicked() {
            clicked = Some(false);
        }
        ui.add_sized([72.0, 24.0], egui::Label::new(value));
        if ui.add_enabled(up, egui::Button::new("+").min_size(size)).clicked() {
            clicked = Some(true);
        }
    });
    clicked
}

/// One step of a duration, in seconds: whole minutes, 10 s below a minute (short test
/// cycles), between 10 s and 2 h. An odd value lands on the nearest whole minute.
pub fn step(secs: u64, up: bool) -> u64 {
    let next = if up {
        if secs < 60 { (secs + 10).min(60) } else { (secs / 60 + 1) * 60 }
    } else if secs > 60 {
        (secs - 1) / 60 * 60
    } else {
        secs.saturating_sub(10)
    };
    next.clamp(10, 7200)
}

fn save_settings(db: &Connection, s: Settings) {
    for (key, value) in [("pomo_focus_sec", s.focus.as_secs()), ("pomo_short_sec", s.short.as_secs()), ("pomo_long_sec", s.long.as_secs())] {
        let _ = tasks::set_setting(db, key, &value.to_string());
    }
    let _ = tasks::set_setting(db, "pomo_rounds", &s.rounds.to_string());
}

/// Where a progress value is drawn: big jumps (Skip, Reset, a new phase) ease over
/// `EASE_SECS`; the clock's one-second steps snap, so a running timer never forces
/// continuous repaints. `(from, to, start)` is the ease in flight.
fn eased(ease: (f32, f32, f64), target: f32, now: f64) -> ((f32, f32, f64), f32) {
    let (from, to, start) = ease;
    let t = (((now - start) / EASE_SECS) as f32).clamp(0.0, 1.0);
    let current = from + (to - from) * t * (2.0 - t);
    if target != to {
        // a jump starts a new ease from where the arc is now; a small step snaps
        let next = if (target - current).abs() > 0.02 { (current, target, now) } else { (target, target, now) };
        return (next, next.0);
    }
    (ease, current)
}

/// The thick arc: time left in the phase colour over a faint track, the clock inside.
fn ring(ui: &mut egui::Ui, pomo: &Pomodoro, palette: &Option<Palette>, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
    let (center, radius) = (rect.center(), size / 2.0 - 12.0);
    let (muted, fg) = match palette {
        Some(p) => (p.muted, p.fg),
        None => (egui::Color32::from_gray(120), egui::Color32::WHITE),
    };
    let color = match (pomo.state(), pomo.phase()) {
        (State::Paused, _) => muted,
        (State::Idle, _) => IDLE,
        (_, Phase::Focus) => FOCUS,
        _ => BREAK,
    };
    let target = 1.0 - pomo.remaining().as_secs_f32() / pomo.total().as_secs_f32();
    let ctx = ui.ctx();
    let (id, now) = (egui::Id::new("ring-ease"), ctx.input(|i| i.time));
    let ease = ctx.data(|d| d.get_temp(id)).unwrap_or((target, target, now));
    let (ease, elapsed) = eased(ease, target, now);
    ctx.data_mut(|d| d.insert_temp(id, ease));
    if elapsed != ease.1 {
        ctx.request_repaint();
    }
    ui.painter().add(egui::Shape::line(circle(center, radius, 0.0..=1.0), egui::Stroke::new(12.0_f32, fg.gamma_multiply(0.08))));
    if elapsed < 1.0 {
        ui.painter().add(egui::Shape::line(circle(center, radius, elapsed..=1.0), egui::Stroke::new(12.0_f32, color)));
    }
    let name = match (pomo.state(), pomo.phase()) {
        (State::Idle, _) => "Ready",
        (State::Paused, _) => "Paused",
        (_, Phase::Focus) => "Focus",
        (_, Phase::ShortBreak) => "Short break",
        (_, Phase::LongBreak) => "Long break",
    };
    let big = (size * 0.18).max(28.0);
    ui.painter().text(center - egui::vec2(0.0, big * 0.35), egui::Align2::CENTER_CENTER, clock(pomo.remaining()), egui::FontId::proportional(big), fg);
    ui.painter().text(center + egui::vec2(0.0, big * 0.55), egui::Align2::CENTER_CENTER, name, egui::FontId::proportional(16.0), muted);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_shows_minutes_and_zero_padded_seconds() {
        assert_eq!(clock(Duration::ZERO), "0:00");
        assert_eq!(clock(Duration::from_secs(59)), "0:59");
        assert_eq!(clock(Duration::from_secs(25 * 60)), "25:00");
        assert_eq!(clock(Duration::from_secs(120 * 60)), "120:00");
    }

    /// Where the texts "Start", "Settings" and "Focusing on" are drawn after a frame with `events`.
    fn drawn(
        ctx: &egui::Context,
        screen: egui::Rect,
        events: Vec<egui::Event>,
        tab: &mut PomodoroTab,
        pomo: &mut Pomodoro,
        db: &Connection,
    ) -> (Option<egui::Rect>, Option<egui::Rect>, Option<egui::Rect>) {
        let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| tab.show(ui, pomo, db, &None, Stats::default(), &mut Vec::new()));
        });
        let find = |text: &str| {
            out.shapes.iter().find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(egui::Rect::from_min_size(t.pos, t.galley.size())),
                _ => None,
            })
        };
        (find("Start"), find("Settings"), find("Focusing on"))
    }

    #[test]
    fn the_start_button_is_drawn_inside_the_window_with_settings_closed_or_open() {
        // the central area of the fixed 960×600 window: minus the sidebar and margins
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(778.0, 568.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let db = tasks::open_in_memory().unwrap();
        let mut pomo = Pomodoro::new(Settings::default());
        let mut tab = PomodoroTab::new();
        // two passes: the bottom panel learns its height in the first
        drawn(&ctx, screen, vec![], &mut tab, &mut pomo, &db);
        let (start, header, _) = drawn(&ctx, screen, vec![], &mut tab, &mut pomo, &db);
        let start = start.expect("a Start label is drawn");
        assert!(screen.contains_rect(start), "closed: Start at {start:?} is outside {screen:?}");

        // click "Settings" open, then let the layout settle
        let at = header.expect("a Settings header is drawn").center();
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        drawn(&ctx, screen, vec![egui::Event::PointerMoved(at), button(true)], &mut tab, &mut pomo, &db);
        drawn(&ctx, screen, vec![button(false)], &mut tab, &mut pomo, &db);
        drawn(&ctx, screen, vec![], &mut tab, &mut pomo, &db);
        let (start, _, focusing) = drawn(&ctx, screen, vec![], &mut tab, &mut pomo, &db);
        // drawn, and wholly above the "Focusing on" footer line (its text sits 8 px into it)
        let start = start.expect("open: a Start label is drawn");
        let card_top = focusing.expect("a Focusing on label").top() - 8.0;
        assert!(start.bottom() < card_top, "open: Start at {start:?} runs into the footer at {card_top}");
    }

    #[test]
    fn durations_step_by_minutes_and_by_ten_seconds_under_one() {
        assert_eq!(step(1500, true), 1560);
        assert_eq!(step(1500, false), 1440);
        assert_eq!(step(60, false), 50, "under a minute: 10 s steps");
        assert_eq!(step(50, true), 60);
        assert_eq!(step(55, true), 60, "back onto the minute");
        assert_eq!(step(90, false), 60, "an odd value lands on a whole minute");
        assert_eq!(step(90, true), 120);
        assert_eq!(step(10, false), 10, "floor");
        assert_eq!(step(7200, true), 7200, "ceiling");
    }

    #[test]
    fn the_stats_line_reads_naturally() {
        assert_eq!(stats_line(Stats { minutes: 50, sessions: 2, streak: 3 }), "50 min focused today · 2 sessions · 3-day streak");
        assert_eq!(stats_line(Stats { minutes: 25, sessions: 1, streak: 1 }), "25 min focused today · 1 session · 1-day streak");
    }

    #[test]
    fn jumps_ease_and_clock_steps_snap() {
        // a one-second step of a 25-minute focus snaps straight to the target
        let (ease, shown) = eased((0.5, 0.5, 0.0), 0.5007, 10.0);
        assert_eq!((ease, shown), ((0.5007, 0.5007, 10.0), 0.5007));
        // a skip back to zero starts an ease from where the arc was
        let (ease, shown) = eased((0.5, 0.5, 0.0), 0.0, 10.0);
        assert_eq!((ease, shown), ((0.5, 0.0, 10.0), 0.5));
        // halfway through: past halfway (ease-out); at the end: on target
        let (_, mid) = eased(ease, 0.0, 10.15);
        assert!(mid < 0.25 && mid > 0.0, "{mid}");
        assert_eq!(eased(ease, 0.0, 10.3).1, 0.0);
    }

    #[test]
    fn the_circle_starts_at_twelve_and_runs_clockwise() {
        let points = circle(egui::pos2(100.0, 100.0), 50.0, 0.0..=0.25);
        assert_eq!(points.len(), 91);
        let near = |a: egui::Pos2, b: egui::Pos2| (a - b).length() < 0.01;
        assert!(near(points[0], egui::pos2(100.0, 50.0)), "starts at twelve o'clock");
        assert!(near(points[45], egui::pos2(135.36, 64.64)), "halfway is down the right side: clockwise");
        assert!(near(points[90], egui::pos2(150.0, 100.0)), "a quarter turn ends at three o'clock");
    }
}
