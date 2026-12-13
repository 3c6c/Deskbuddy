//! Flat matte Settings modal: Pomodoro timing cards and behaviour switches.

use std::time::Duration;

use chrono::NaiveTime;
use eframe::egui;
use rusqlite::Connection;

use crate::pomodoro::{Pomodoro, Settings};
use crate::tasks;
use crate::ui::buddy::{Secret, SECRETS_KEY};
use crate::ui::pomodoro::step;
use crate::ui::stats::recap_time;
use crate::ui::tasks::{time_input, TimeInput};
use crate::ui::{focus_ring, fonts, switch, Palette};

const FOCUS_GOAL_KEY: &str = "ui_focus_goal_sec";
const FOCUS_GOAL_DEFAULT: i64 = 7200;
const FOCUS_GOAL_STEP: i64 = 1800;
const FOCUS_GOAL_MIN: i64 = 1800;
const FOCUS_GOAL_MAX: i64 = 28_800;

/// Modal dialog for Pomodoro timing and behaviour preferences.
#[derive(Debug, Default)]
pub struct SettingsModal {
    recap_time: Option<(TimeInput, NaiveTime)>,
}

impl SettingsModal {
    /// Creates a new settings modal with lazily loaded recap time state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Renders the settings modal. Returns `false` when the user clicks Done or the backdrop.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        db: &Connection,
        pomo: &mut Pomodoro,
        p: &Palette,
        reduced_motion: &mut bool,
    ) -> bool {
        let screen = ctx.screen_rect();
        let mut keep_open = !render_backdrop(ctx, screen);

        let modal_w = (screen.width() - 48.0).clamp(280.0, 560.0);
        let scroll_max_h = (screen.height() - 100.0).max(240.0);
        let recap = self.recap_time.get_or_insert_with(|| {
            let at = recap_time(db);
            (TimeInput::from(at), at)
        });

        egui::Area::new(egui::Id::new("settings-modal"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .fade_in(false)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0_f32, p.border))
                    .rounding(8.0)
                    .inner_margin(16.0)
                    .show(ui, |ui| {
                        ui.set_width((modal_w - 32.0).max(240.0));
                        if !render_header(ui, p) {
                            keep_open = false;
                        }
                        ui.add_space(10.0);
                        egui::ScrollArea::vertical()
                            .id_salt("settings-scroll")
                            .max_height(scroll_max_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                render_timing_section(ui, db, pomo, p);
                                ui.add_space(14.0);
                                render_behaviour_section(ui, db, p, recap, reduced_motion);
                                render_voice_section(ui, db, p);
                                ui.add_space(14.0);
                                render_secrets_section(ui, db, p);
                            });
                    });
            });

        keep_open
    }
}

fn render_backdrop(ctx: &egui::Context, screen: egui::Rect) -> bool {
    let resp = egui::Area::new(egui::Id::new("settings-modal-backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .fade_in(false)
        .constrain(false)
        .show(ctx, |ui| {
            let (_, click_resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, egui::Color32::from_black_alpha(120));
            click_resp
        });
    resp.inner.clicked()
}

fn render_header(ui: &mut egui::Ui, p: &Palette) -> bool {
    let mut keep_open = true;
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Settings")
                .font(fonts::sans(700, 18.0))
                .color(p.fg),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let done = ui.add(
                egui::Button::new(
                    egui::RichText::new("Done")
                        .font(fonts::sans(600, 13.0))
                        .color(p.on_accent),
                )
                .fill(p.accent)
                .stroke(egui::Stroke::NONE)
                .rounding(5.0)
                .min_size(egui::vec2(72.0, 28.0)),
            );
            if done.has_focus() {
                focus_ring(ui.painter(), done.rect, 5.0, p.accent);
            }
            if done.clicked() {
                keep_open = false;
            }
        });
    });
    keep_open
}

fn render_timing_section(ui: &mut egui::Ui, db: &Connection, pomo: &mut Pomodoro, p: &Palette) {
    ui.label(fonts::kicker_job("POMODORO TIMING", p.muted));
    ui.add_space(6.0);

    // the globals, not the timer's: those may carry the active task's own rounds and break
    let current = tasks::load_pomo_settings(db);
    let plan = tasks::active(db)
        .ok()
        .flatten()
        .filter(|t| t.rounds.is_some() || t.break_secs.is_some());
    let mut focus = current.focus.as_secs();
    let mut short = current.short.as_secs();
    let mut long = current.long.as_secs();
    let mut rounds = current.rounds;

    ui.columns(3, |cols| {
        render_duration_card(&mut cols[0], p, "Focus", &mut focus);
        render_duration_card(&mut cols[1], p, "Short break", &mut short);
        render_duration_card(&mut cols[2], p, "Long break", &mut long);
    });

    ui.add_space(8.0);
    render_setting_box(ui, p, |ui| {
        render_rounds_row(ui, p, &mut rounds);
        ui.add_space(6.0);
        render_focus_goal_row(ui, db, p);
    });
    if let Some(t) = &plan {
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(format!("“{}” uses its own rounds and break; edit them on the task.", t.title))
                .font(fonts::sans(400, 11.5))
                .color(p.muted),
        );
    }

    let updated = Settings {
        focus: Duration::from_secs(focus),
        short: Duration::from_secs(short),
        long: Duration::from_secs(long),
        rounds,
    };
    if updated != current {
        save_pomo_settings(db, current, updated);
        let (r, b) = plan.map_or((None, None), |t| (t.rounds, t.break_secs));
        pomo.set_settings(crate::pomodoro::effective_settings(updated, r, b));
    }
}

fn render_duration_card(ui: &mut egui::Ui, p: &Palette, label: &str, secs: &mut u64) {
    egui::Frame::none()
        .fill(p.elevated)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .rounding(6.0)
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                egui::RichText::new(label)
                    .font(fonts::sans(600, 12.0))
                    .color(p.text_secondary),
            );
            ui.add_space(4.0);
            let value = format_duration(*secs);
            if let Some(up) = render_stepper(ui, p, &value, *secs > 10, *secs < 7200) {
                *secs = step(*secs, up);
            }
        });
}

fn render_rounds_row(ui: &mut egui::Ui, p: &Palette, rounds: &mut u32) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Rounds per cycle")
                .font(fonts::sans(500, 13.5))
                .color(p.fg),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(up) = render_stepper(ui, p, &rounds.to_string(), *rounds > 1, *rounds < 12)
            {
                *rounds = if up { *rounds + 1 } else { *rounds - 1 };
            }
        });
    });
}

fn render_focus_goal_row(ui: &mut egui::Ui, db: &Connection, p: &Palette) {
    let goal = tasks::get_int(db, FOCUS_GOAL_KEY, FOCUS_GOAL_DEFAULT)
        .clamp(FOCUS_GOAL_MIN, FOCUS_GOAL_MAX);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Daily focus goal")
                .font(fonts::sans(500, 13.5))
                .color(p.fg),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = format_goal(goal);
            if let Some(up) =
                render_stepper(ui, p, &label, goal > FOCUS_GOAL_MIN, goal < FOCUS_GOAL_MAX)
            {
                let next = step_focus_goal(goal, up);
                save_setting(db, FOCUS_GOAL_KEY, &next.to_string());
            }
        });
    });
}

pub(crate) fn render_stepper(
    ui: &mut egui::Ui,
    p: &Palette,
    value: &str,
    can_down: bool,
    can_up: bool,
) -> Option<bool> {
    let mut clicked = None;
    // in a right-to-left row the first widget lands rightmost: add `+` first there,
    // so the stepper always reads `− value +`
    let rtl = ui.layout().prefer_right_to_left();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let btn_size = egui::vec2(24.0, 24.0);
        let btn = |sym: &str| {
            egui::Button::new(
                egui::RichText::new(sym)
                    .font(fonts::mono(600, 13.0))
                    .color(p.fg),
            )
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(5.0)
            .min_size(btn_size)
        };
        let mut button = |ui: &mut egui::Ui, up: bool| {
            let (sym, enabled) = if up { ("+", can_up) } else { ("−", can_down) };
            if ui.add_enabled(enabled, btn(sym)).clicked() {
                clicked = Some(up);
            }
        };
        button(ui, rtl);
        ui.add_sized(
            [62.0, 24.0],
            egui::Label::new(
                egui::RichText::new(value)
                    .font(fonts::mono(600, 13.0))
                    .color(p.fg),
            ),
        );
        button(ui, !rtl);
    });
    clicked
}

fn render_behaviour_section(
    ui: &mut egui::Ui,
    db: &Connection,
    p: &Palette,
    recap: &mut (TimeInput, NaiveTime),
    reduced_motion: &mut bool,
) {
    ui.label(fonts::kicker_job("BEHAVIOUR", p.muted));
    ui.add_space(6.0);

    let mut sound = tasks::get_setting(db, "sound").as_deref() != Some("off");
    let mut dnd = tasks::get_setting(db, "dnd").as_deref() != Some("off");
    let mut care = tasks::get_setting(db, "care").as_deref() != Some("off");
    let mut recap_on = tasks::get_setting(db, "recap").as_deref() != Some("off");

    render_setting_box(ui, p, |ui| {
        if render_toggle_row(
            ui,
            p,
            "Phase-end chime",
            "Play a chime when a focus or break phase ends.",
            &mut sound,
        ) {
            save_bool(db, "sound", sound);
        }
        ui.add_space(6.0);
        if render_toggle_row(
            ui,
            p,
            "Do not disturb during focus",
            "Mute non-urgent notifications while focusing.",
            &mut dnd,
        ) {
            save_bool(db, "dnd", dnd);
        }
        ui.add_space(6.0);
        if render_toggle_row(
            ui,
            p,
            "Care nudges",
            "Buddy reminds you to drink water, blink, and stretch.",
            &mut care,
        ) {
            save_bool(db, "care", care);
        }
        ui.add_space(6.0);
        if render_toggle_row(
            ui,
            p,
            "Daily recap",
            "Send an end-of-day summary notification.",
            &mut recap_on,
        ) {
            save_bool(db, "recap", recap_on);
        }
        if recap_on {
            render_recap_time_row(ui, db, p, recap);
        }
        ui.add_space(6.0);
        if render_toggle_row(
            ui,
            p,
            "Reduced motion",
            "Disable smooth animations in favour of instant transitions.",
            reduced_motion,
        ) {
            save_bool(db, "ui_reduced_motion", *reduced_motion);
        }
        ui.add_space(6.0);
        render_ui_scale_row(ui, db, p);
        ui.add_space(6.0);
        render_hotkeys_section(ui, db, p);
    });
}

/// The global hotkeys section: one editable field per binding, saved as
/// "Modifier+Modifier+Key" strings, with a hint when a binding doesn't parse.
fn render_hotkeys_section(ui: &mut egui::Ui, db: &Connection, p: &Palette) {
    ui.label(fonts::kicker_job("GLOBAL HOTKEYS", p.muted));
    ui.add_space(6.0);

    render_setting_box(ui, p, |ui| {
        for (key, label, default) in [
            ("hotkey_pause", "Pause / resume focus", "Ctrl+Alt+Space"),
            ("hotkey_skip", "Skip the current phase", "Ctrl+Alt+N"),
            ("hotkey_window", "Show or hide the window", "Ctrl+Alt+W"),
        ] {
            let mut text = tasks::get_setting(db, key).unwrap_or_else(|| default.to_string());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(label).size(12.0));
                let response = ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .desired_width(150.0)
                        .font(egui::FontId::proportional(12.0)),
                );
                if response.changed() {
                    save_setting(db, key, text.trim());
                }
                // a ✓ when the text is already canonical, the parsed form
                // otherwise, and a red hint when the binding doesn't parse
                match crate::hotkeys::parse_binding(&text) {
                    Some((mods, code)) => {
                        let canonical = crate::hotkeys::format_binding(mods, code);
                        if canonical == text.trim() {
                            ui.label(egui::RichText::new("✓").size(10.0).weak());
                        } else {
                            ui.label(egui::RichText::new(canonical).size(10.0).weak());
                        }
                    }
                    None => {
                        ui.label(egui::RichText::new(format!("✗ e.g. {default}")).size(10.0).color(p.red));
                    }
                }
            });
            ui.add_space(4.0);
        }
        ui.label(
            egui::RichText::new("Format: Modifier+Key, e.g. Ctrl+Alt+Space. Takes effect immediately.")
                .size(10.0)
                .weak(),
        );
    });
}

/// The user's interface size on top of the fit-to-window zoom, in 10 % steps.
fn render_ui_scale_row(ui: &mut egui::Ui, db: &Connection, p: &Palette) {
    let pct = ui_scale_pct(db);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(
                egui::RichText::new("Interface size")
                    .font(fonts::sans(500, 13.5))
                    .color(p.fg),
            );
            ui.label(
                egui::RichText::new("Also Ctrl + / Ctrl − / Ctrl 0.")
                    .font(fonts::sans(400, 11.5))
                    .color(p.text_secondary),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = format!("{pct}%");
            let (min, max) = UI_SCALE_PCT;
            if let Some(up) = render_stepper(ui, p, &label, pct > min, pct < max) {
                save_setting(db, UI_SCALE_KEY, &step_ui_scale(pct, up).to_string());
            }
        });
    });
}

/// Settings key and bounds of the interface size, in percent.
pub const UI_SCALE_KEY: &str = "ui_scale";
pub const UI_SCALE_PCT: (i64, i64) = (80, 150);

/// The stored interface size in percent, 100 when unset.
#[must_use]
pub fn ui_scale_pct(db: &Connection) -> i64 {
    tasks::get_int(db, UI_SCALE_KEY, 100).clamp(UI_SCALE_PCT.0, UI_SCALE_PCT.1)
}

/// One 10 % step up or down, within [`UI_SCALE_PCT`].
#[must_use]
pub fn step_ui_scale(pct: i64, up: bool) -> i64 {
    (pct + if up { 10 } else { -10 }).clamp(UI_SCALE_PCT.0, UI_SCALE_PCT.1)
}

fn render_recap_time_row(
    ui: &mut egui::Ui,
    db: &Connection,
    p: &Palette,
    (input, saved): &mut (TimeInput, NaiveTime),
) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Recap time")
                .font(fonts::sans(500, 12.5))
                .color(p.text_secondary),
        );
        time_input(ui, input);
    });
    if let Some(parsed) = input.value().filter(|t| t != saved) {
        let formatted = parsed.format("%H:%M").to_string();
        if let Err(err) = tasks::set_setting(db, "recap_time", &formatted) {
            eprintln!("deskbuddy: failed to save setting recap_time: {err}");
        } else {
            *saved = parsed;
        }
    }
}

/// Buddy's easter eggs: found ones by name, the rest as `???` with a hint.
fn render_secrets_section(ui: &mut egui::Ui, db: &Connection, p: &Palette) {
    let found = tasks::get_setting(db, SECRETS_KEY).unwrap_or_default();
    let count = Secret::ALL.iter().filter(|s| s.is_in(&found)).count();
    ui.label(fonts::kicker_job(
        &format!("BUDDY'S SECRETS · {count}/{}", Secret::ALL.len()),
        p.muted,
    ));
    ui.add_space(6.0);
    render_setting_box(ui, p, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        for (i, secret) in Secret::ALL.into_iter().enumerate() {
            if i > 0 {
                ui.add_space(5.0);
            }
            let (title, title_color) = if secret.is_in(&found) {
                (secret.name(), p.fg)
            } else {
                ("???", p.muted)
            };
            ui.label(
                egui::RichText::new(title)
                    .font(fonts::sans(500, 13.0))
                    .color(title_color),
            );
            ui.label(
                egui::RichText::new(secret.hint())
                    .font(fonts::sans(400, 11.5))
                    .color(p.text_secondary),
            );
        }
    });
}

fn render_setting_box(ui: &mut egui::Ui, p: &Palette, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(p.elevated)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .rounding(6.0)
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}

fn render_toggle_row(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    desc: &str,
    on: &mut bool,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let text_w = (ui.available_width() - 48.0).max(120.0);
        ui.allocate_ui_with_layout(
            egui::vec2(text_w, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(
                    egui::RichText::new(label)
                        .font(fonts::sans(500, 13.5))
                        .color(p.fg),
                );
                ui.label(
                    egui::RichText::new(desc)
                        .font(fonts::sans(400, 11.5))
                        .color(p.text_secondary),
                );
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if switch(ui, on).changed() {
                changed = true;
            }
        });
    });
    changed
}

/// Steps the daily focus goal in 30-minute (`1800 s`) increments within `30m..=8h`.
#[must_use]
pub fn step_focus_goal(secs: i64, up: bool) -> i64 {
    let next = if up {
        ((secs / FOCUS_GOAL_STEP) + 1) * FOCUS_GOAL_STEP
    } else {
        (secs - 1).div_euclid(FOCUS_GOAL_STEP) * FOCUS_GOAL_STEP
    };
    next.clamp(FOCUS_GOAL_MIN, FOCUS_GOAL_MAX)
}

pub(crate) fn format_duration(secs: u64) -> String {
    if secs.is_multiple_of(60) {
        format!("{} min", secs / 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

fn format_goal(secs: i64) -> String {
    let mins = (secs / 60).max(0) as u64;
    if mins < 60 {
        format!("{mins} min")
    } else if mins.is_multiple_of(60) {
        format!("{} h", mins / 60)
    } else {
        format!("{} h {} m", mins / 60, mins % 60)
    }
}

/// The Voice section: master toggle, category toggles, engine picker and a test
/// line, all stored in the settings table.
fn render_voice_section(ui: &mut egui::Ui, db: &Connection, p: &Palette) {
    ui.label(fonts::kicker_job("VOICE", p.muted));
    ui.add_space(6.0);

    let mut on = tasks::get_setting(db, "voice_on").as_deref() != Some("off");
    let mut engine_custom = tasks::get_setting(db, "voice_engine").as_deref() == Some("custom");
    let mut command = tasks::get_setting(db, "voice_command").unwrap_or_default();
    let mut phases = tasks::get_setting(db, "voice_phases").as_deref() != Some("off");
    let mut care = tasks::get_setting(db, "voice_care").as_deref() != Some("off");
    let mut buddy = tasks::get_setting(db, "voice_buddy").as_deref() != Some("off");
    let mut reminders = tasks::get_setting(db, "voice_reminders").as_deref() != Some("off");
    let mut recap = tasks::get_setting(db, "voice_recap").as_deref() != Some("off");

    render_setting_box(ui, p, |ui| {
        if render_toggle_row(
            ui,
            p,
            "Speak notifications",
            "Buddy says its lines out loud through ktts.",
            &mut on,
        ) {
            save_bool(db, "voice_on", on);
        }
        if on {
            ui.add_space(6.0);
            let touched = |key: &str, value: bool| save_bool(db, key, value);
            if render_toggle_row(ui, p, "Phase transitions", "Announce focus and break changes.", &mut phases) {
                touched("voice_phases", phases);
            }
            ui.add_space(6.0);
            if render_toggle_row(ui, p, "Care nudges", "Speak the water, blink and stretch lines.", &mut care) {
                touched("voice_care", care);
            }
            ui.add_space(6.0);
            if render_toggle_row(ui, p, "Buddy chatter", "Greetings, HELP ME! and other antics.", &mut buddy) {
                touched("voice_buddy", buddy);
            }
            ui.add_space(6.0);
            if render_toggle_row(ui, p, "Reminders", "Speak a task reminder when it fires.", &mut reminders) {
                touched("voice_reminders", reminders);
            }
            ui.add_space(6.0);
            if render_toggle_row(ui, p, "Daily recap", "Speak the end-of-day summary.", &mut recap) {
                touched("voice_recap", recap);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Engine");
                if crate::ui::switch(ui, &mut engine_custom).changed() {
                    tasks::set_setting(db, "voice_engine", if engine_custom { "custom" } else { "ktts" }).ok();
                }
                ui.label(if engine_custom { "Custom" } else { "ktts" });
            });
            if engine_custom {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Command");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut command)
                                .hint_text("my-tts --voice x {text}")
                                .desired_width(260.0),
                        )
                        .changed()
                    {
                        tasks::set_setting(db, "voice_command", &command).ok();
                    }
                });
                ui.label(
                    egui::RichText::new("Use {text} where the spoken line goes.")
                        .size(10.0)
                        .weak(),
                );
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.small_button("Test voice").clicked() {
                    crate::ui::voice::speak(db, crate::ui::voice::Category::Buddy, "Hello. It's me, DeskBuddy.");
                }
                ui.label(egui::RichText::new(if engine_custom && command.trim().is_empty() {
                    "Set a command to hear anything."
                } else {
                    "Plays a sample line."
                })
                .size(10.0)
                .weak());
            });
        }
    });
}

fn save_bool(db: &Connection, key: &str, value: bool) {
    save_setting(db, key, if value { "on" } else { "off" });
}

fn save_setting(db: &Connection, key: &str, value: &str) {
    if let Err(err) = tasks::set_setting(db, key, value) {
        eprintln!("deskbuddy: failed to save setting {key}: {err}");
    }
}

/// Save only what was edited: `old` may carry the active task's own rounds and break,
/// which must not leak into the global defaults.
fn save_pomo_settings(db: &Connection, old: Settings, new: Settings) {
    for (key, was, now) in [
        ("pomo_focus_sec", old.focus.as_secs(), new.focus.as_secs()),
        ("pomo_short_sec", old.short.as_secs(), new.short.as_secs()),
        ("pomo_long_sec", old.long.as_secs(), new.long.as_secs()),
        ("pomo_rounds", old.rounds.into(), new.rounds.into()),
    ] {
        if was != now {
            save_setting(db, key, &now.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::themes::{preset, ThemeId};

    #[test]
    fn daily_focus_goal_steps_between_30m_and_8h() {
        assert_eq!(step_focus_goal(1800, false), 1800, "floor at 30 min");
        assert_eq!(step_focus_goal(1800, true), 3600);
        assert_eq!(step_focus_goal(7200, true), 9000);
        assert_eq!(step_focus_goal(7200, false), 5400);
        assert_eq!(step_focus_goal(28_800, true), 28_800, "ceiling at 8 h");
        assert_eq!(step_focus_goal(28_800, false), 27_000);
        assert_eq!(step_focus_goal(2000, true), 3600);
        assert_eq!(step_focus_goal(2000, false), 1800);

        let db = tasks::open_in_memory().unwrap();
        assert_eq!(
            tasks::get_int(&db, FOCUS_GOAL_KEY, FOCUS_GOAL_DEFAULT),
            7200
        );
        tasks::set_setting(&db, FOCUS_GOAL_KEY, "9000").unwrap();
        assert_eq!(
            tasks::get_int(&db, FOCUS_GOAL_KEY, FOCUS_GOAL_DEFAULT),
            9000
        );
    }

    #[test]
    fn timing_shows_and_edits_the_globals_not_the_active_tasks_plan() {
        let p = preset(ThemeId::SignalMatte, None);
        let db = tasks::open_in_memory().unwrap();
        let t = tasks::add(&db, "Essay", "pomodoro").unwrap();
        tasks::set_focus_plan(&db, t.id, Some(7), None).unwrap();
        tasks::set_active(&db, Some(t.id)).unwrap();
        let mut pomo = Pomodoro::new(crate::pomodoro::effective_settings(Settings::default(), Some(7), None));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| render_timing_section(ui, &db, &mut pomo, &p));
        });
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|s| s == "4"), "the global rounds show: {texts:?}");
        assert!(!texts.iter().any(|s| s == "7"), "not the task's own");
        assert!(texts.iter().any(|s| s.contains("uses its own rounds")));
        assert_eq!(tasks::get_setting(&db, "pomo_rounds"), None, "nothing saved untouched");
        assert_eq!(pomo.rounds(), 7, "the running plan is left alone");
    }

    #[test]
    fn settings_modal_renders_within_640x440_and_960x600_without_overflow() {
        let p = preset(ThemeId::SignalMatte, None);
        let db = tasks::open_in_memory().unwrap();
        let mut pomo = Pomodoro::new(Settings::default());
        let mut modal = SettingsModal::new();
        let mut reduced = false;

        for size in [egui::vec2(640.0, 440.0), egui::vec2(960.0, 600.0)] {
            let ctx = egui::Context::default();
            crate::ui::apply_style(&ctx);
            crate::ui::apply_palette(&ctx, &p);
            ctx.style_mut(|s| s.animation_time = 0.0);

            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let mut run = |events: Vec<egui::Event>, m: &mut SettingsModal, rm: &mut bool| {
                let mut open = true;
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    open = m.show(ctx, &db, &mut pomo, &p, rm);
                });
                (out, open)
            };

            drop(run(vec![], &mut modal, &mut reduced));
            let (out, open) = run(vec![], &mut modal, &mut reduced);
            assert!(open);
            assert!(!out.shapes.is_empty(), "shapes missing at {size:?}");

            let modal_rect = ctx
                .memory(|m| m.area_rect(egui::Id::new("settings-modal")))
                .expect("settings-modal area rect should exist");
            assert!(
                modal_rect.is_finite() && modal_rect.width() > 0.0 && modal_rect.height() > 0.0
            );
            assert!(
                screen.contains_rect(modal_rect),
                "modal {modal_rect:?} overflows {screen:?} at {size:?}"
            );
            for clipped in &out.shapes {
                if let egui::Shape::Text(t) = &clipped.shape {
                    let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                    assert!(r.is_finite() && r.width() > 0.0 && r.height() > 0.0);
                    assert!(
                        r.left() >= modal_rect.left() && r.right() <= modal_rect.right(),
                        "text {:?} at {r:?} overflows modal {modal_rect:?} horizontally at {size:?}",
                        t.galley.text()
                    );
                }
            }

            let done_pos = out
                .shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Done" => {
                        Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
                    }
                    _ => None,
                })
                .expect("Done button text should be rendered");
            let click = |pressed| egui::Event::PointerButton {
                pos: done_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            drop(run(
                vec![egui::Event::PointerMoved(done_pos), click(true)],
                &mut modal,
                &mut reduced,
            ));
            let (_, open_after_done) = run(vec![click(false)], &mut modal, &mut reduced);
            assert!(!open_after_done, "clicking Done should close modal");
        }
    }
}
