//! Pomodoro tab: the countdown ring, the controls, inline settings and the task selector.
//! Inputs go straight into the state machine; the events come back to the caller.

use std::ops::RangeInclusive;
use std::time::Duration;

use eframe::egui;
use rusqlite::Connection;

use crate::pomodoro::{Event, Phase, Pomodoro, Settings, State};
use crate::tasks;
use crate::ui::Palette;

const ACCENT: egui::Color32 = egui::Color32::from_rgb(0x52, 0x94, 0xe2);
const GREEN: egui::Color32 = egui::Color32::from_rgb(0x4c, 0xaf, 0x50);
const BLUE: egui::Color32 = egui::Color32::from_rgb(0x52, 0x94, 0xe2);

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

pub fn show(ui: &mut egui::Ui, pomo: &mut Pomodoro, db: &Connection, palette: &Option<Palette>, events: &mut Vec<Event>) {
    // the controls live in a bottom panel: content drawn after a centered Ui lays out
    // below the panel's edge (off screen), so the ring centers itself in what remains
    egui::TopBottomPanel::bottom("pomodoro-controls")
        .resizable(false)
        .show_inside(ui, |ui| {
            let (accent, muted) = match palette {
                Some(p) => (p.accent, p.muted),
                None => (ACCENT, egui::Color32::from_gray(120)),
            };
            ui.vertical_centered(|ui| {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    // focus phases ended this cycle; during a break the round's focus just ended
                    let ended = if pomo.phase() == Phase::Focus { pomo.round() - 1 } else { pomo.round() };
                    for i in 1..=pomo.rounds() {
                        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
                        if i <= ended {
                            ui.painter().circle_filled(rect.center(), 5.0, accent);
                        } else {
                            ui.painter().circle_stroke(rect.center(), 5.0, egui::Stroke::new(1.5_f32, muted));
                        }
                    }
                    ui.label(format!("round {} of {}", pomo.round(), pomo.rounds()));
                });
                match tasks::active(db).ok().flatten() {
                    Some(task) => ui.label(format!("focusing on: {}", task.title)),
                    None => ui.colored_label(muted, "no task selected"),
                };
                ui.add_space(12.0);
                ui.horizontal(|ui| match pomo.state() {
                    State::Idle => {
                        if ui.button("Start").clicked() {
                            events.extend(pomo.start());
                        }
                    }
                    State::Running => {
                        if ui.button("Pause").clicked() {
                            pomo.pause();
                        }
                        skip_and_reset(ui, pomo, events);
                    }
                    State::Paused => {
                        if ui.button("Resume").clicked() {
                            pomo.resume();
                        }
                        skip_and_reset(ui, pomo, events);
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Focusing on:");
                let open = tasks::open_tasks(db).unwrap_or_default();
                let active = tasks::active(db).ok().flatten();
                let selected = active.as_ref().map(|t| t.title.clone()).unwrap_or_else(|| "(none)".into());
                egui::ComboBox::from_id_salt("focus-task")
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
            });
            ui.separator();
            egui::CollapsingHeader::new("Settings").show(ui, |ui| {
                let s = pomo.settings();
                // the drags are in seconds — sub-minute durations make short test cycles possible
                let (mut focus, mut short, mut long) = (
                    s.focus.as_secs() as i64,
                    s.short.as_secs() as i64,
                    s.long.as_secs() as i64,
                );
                let mut rounds = s.rounds as i64;
                let clock = |v: f64, _: RangeInclusive<usize>| {
                    let v = v as i64;
                    if v % 60 == 0 { format!("{} min", v / 60) } else { format!("{}:{:02}", v / 60, v % 60) }
                };
                egui::Grid::new("pomo-settings").num_columns(2).show(ui, |ui| {
                    ui.label("Focus");
                    ui.add(egui::DragValue::new(&mut focus).range(10..=7200).speed(30).custom_formatter(clock));
                    ui.end_row();
                    ui.label("Short break");
                    ui.add(egui::DragValue::new(&mut short).range(10..=7200).speed(30).custom_formatter(clock));
                    ui.end_row();
                    ui.label("Long break");
                    ui.add(egui::DragValue::new(&mut long).range(10..=7200).speed(30).custom_formatter(clock));
                    ui.end_row();
                    ui.label("Rounds");
                    ui.add(egui::DragValue::new(&mut rounds).range(1..=12));
                    ui.end_row();
                });
                let new = Settings {
                    focus: Duration::from_secs(u64::try_from(focus).unwrap_or(10).max(10)),
                    short: Duration::from_secs(u64::try_from(short).unwrap_or(10).max(10)),
                    long: Duration::from_secs(u64::try_from(long).unwrap_or(10).max(10)),
                    rounds: u32::try_from(rounds).unwrap_or(1).max(1),
                };
                if new != s {
                    pomo.set_settings(new);
                    save_settings(db, new);
                }
            });
        });
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.centered_and_justified(|ui| ring(ui, pomo, palette));
        });
    }

fn save_settings(db: &Connection, s: Settings) {
    for (key, value) in [("pomo_focus_sec", s.focus.as_secs()), ("pomo_short_sec", s.short.as_secs()), ("pomo_long_sec", s.long.as_secs())] {
        let _ = tasks::set_setting(db, key, &value.to_string());
    }
    let _ = tasks::set_setting(db, "pomo_rounds", &s.rounds.to_string());
}

fn skip_and_reset(ui: &mut egui::Ui, pomo: &mut Pomodoro, events: &mut Vec<Event>) {
    if ui.button("Skip").clicked() {
        events.extend(pomo.skip());
    }
    if ui.button("Reset").clicked() {
        events.extend(pomo.reset());
    }
}

/// The thick arc: time left in the phase colour over a thin track, the clock inside.
fn ring(ui: &mut egui::Ui, pomo: &Pomodoro, palette: &Option<Palette>) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(280.0), egui::Sense::hover());
    let (center, radius) = (rect.center(), 120.0);
    let (accent, muted, border, fg, green, blue) = match palette {
        Some(p) => (p.accent, p.muted, p.border, p.fg, p.green, p.blue),
        None => (ACCENT, egui::Color32::from_gray(120), egui::Color32::from_gray(50), egui::Color32::WHITE, GREEN, BLUE),
    };
    let color = match (pomo.state(), pomo.phase()) {
        (State::Paused, _) => muted,
        (_, Phase::Focus) => accent,
        (_, Phase::ShortBreak) => green,
        (_, Phase::LongBreak) => blue,
    };
    let elapsed = 1.0 - pomo.remaining().as_secs_f32() / pomo.total().as_secs_f32();
    ui.painter().add(egui::Shape::line(circle(center, radius, 0.0..=1.0), egui::Stroke::new(14.0_f32, border)));
    if elapsed < 1.0 {
        ui.painter().add(egui::Shape::line(circle(center, radius, elapsed..=1.0), egui::Stroke::new(14.0_f32, color)));
    }
    let (name, name_color) = match pomo.state() {
        State::Idle => ("Ready", muted),
        State::Paused => ("Paused", muted),
        State::Running => (match pomo.phase() { Phase::Focus => "Focus", Phase::ShortBreak => "Short break", Phase::LongBreak => "Long break" }, fg),
    };
    ui.painter().text(center - egui::Vec2::new(0.0, 20.0), egui::Align2::CENTER_CENTER, clock(pomo.remaining()), egui::FontId::proportional(48.0), fg);
    ui.painter().text(center + egui::Vec2::new(0.0, 26.0), egui::Align2::CENTER_CENTER, name, egui::FontId::proportional(20.0), name_color);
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
