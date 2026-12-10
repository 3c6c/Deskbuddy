//! Focus (Pomodoro) tab: matte timer in four display modes (Clock, Dot matrix,
//! Segmented, Minimal), read-only phase/round telemetry, 32-bar progress meter,
//! task target picker, and timer controls.

use std::ops::RangeInclusive;
use std::time::Duration;

use eframe::egui;
use rusqlite::Connection;

use crate::pomodoro::{Event, Phase, Pomodoro, State};
use crate::tasks::{self, Stats};
use crate::ui::{focus_ring, fonts, Palette};

const FOCUS_MODE_KEY: &str = "ui_focus_mode";
const EASE_SECS: f64 = 0.3;
const PROGRESS_BAR_COUNT: usize = 32;

/// 5x7 dot-matrix glyphs for digits `'0'..='9'` (5 bits per row, MSB = leftmost dot).
const DOT_DIGITS: [[u8; 7]; 10] = [
    [
        0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110,
    ],
    [
        0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
    ],
    [
        0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
    ],
    [
        0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
    ],
];

/// 3x7 dot-matrix colon (3 bits per row, MSB = leftmost dot).
const DOT_COLON: [u8; 7] = [0b000, 0b000, 0b010, 0b000, 0b010, 0b000, 0b000];

/// 7-segment bitmasks for digits `'0'..='9'` (`bit 0..=6` = `a..=g`).
const SEG_DIGITS: [u8; 10] = [
    0b011_1111, // 0
    0b000_0110, // 1
    0b101_1011, // 2
    0b100_1111, // 3
    0b110_0110, // 4
    0b110_1101, // 5
    0b111_1101, // 6
    0b000_0111, // 7
    0b111_1111, // 8
    0b110_1111, // 9
];

/// Available visual treatments for the Focus timer hero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusDisplayMode {
    #[default]
    Clock,
    DotMatrix,
    Segmented,
    Minimal,
}

impl FocusDisplayMode {
    const ALL: [Self; 4] = [Self::Clock, Self::DotMatrix, Self::Segmented, Self::Minimal];

    /// Stable SQLite key for `ui_focus_mode`.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Clock => "clock",
            Self::DotMatrix => "dot_matrix",
            Self::Segmented => "segmented",
            Self::Minimal => "minimal",
        }
    }

    /// Parses a persisted key into a [`FocusDisplayMode`], defaulting to `Clock`.
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        match key {
            "dot_matrix" => Self::DotMatrix,
            "segmented" => Self::Segmented,
            "minimal" => Self::Minimal,
            _ => Self::Clock,
        }
    }

    /// Human-readable label shown in the mode selector pill bar.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Clock => "Clock",
            Self::DotMatrix => "Dot matrix",
            Self::Segmented => "Segmented",
            Self::Minimal => "Minimal",
        }
    }
}

/// mm:ss; minutes may run past 59 (a two-hour focus is "120:00").
pub fn clock(time: Duration) -> String {
    let s = time.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

/// "50 min focused today · 2 sessions · 3-day focus streak"
pub fn stats_line(s: Stats) -> String {
    let sessions = if s.sessions == 1 {
        "1 session".to_string()
    } else {
        format!("{} sessions", s.sessions)
    };
    format!(
        "{} min focused today · {sessions} · {}-day focus streak",
        s.minutes, s.streak
    )
}

/// One step of a duration, in seconds: whole minutes, 10 s below a minute (short test
/// cycles), between 10 s and 2 h. An odd value lands on the nearest whole minute.
pub fn step(secs: u64, up: bool) -> u64 {
    let next = if up {
        if secs < 60 {
            (secs + 10).min(60)
        } else {
            (secs / 60 + 1) * 60
        }
    } else if secs > 60 {
        (secs - 1) / 60 * 60
    } else {
        secs.saturating_sub(10)
    };
    next.clamp(10, 7200)
}

/// The answer to "is the task done?" after its planned rounds ran out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrapUp {
    Done,
    /// One more round on the task, after the break: nothing starts by itself.
    OneMore,
    /// Not now: leave the task open and stop asking.
    Dismiss,
}

/// Focus tab state: lazily loads and caches the selected display mode.
#[derive(Debug, Default)]
pub struct PomodoroTab {
    mode: Option<FocusDisplayMode>,
    /// Target picker rows: `(Connection::total_changes, open tasks, active task)`,
    /// re-read only after a DB write.
    picker: Option<(u64, Vec<tasks::Task>, Option<tasks::Task>)>,
}

impl PomodoroTab {
    /// Creates a new Focus tab whose persisted mode is loaded on first render.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Renders the Focus tab: mode bar, read-only phase/cycle indicators, hero timer,
    /// 32-bar progress meter, target picker, controls, and daily stats footer.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        pomo: &mut Pomodoro,
        db: &Connection,
        palette: &Palette,
        stats: Stats,
        events: &mut Vec<Event>,
    ) {
        let mut mode = *self.mode.get_or_insert_with(|| {
            let key = tasks::get_setting(db, FOCUS_MODE_KEY).unwrap_or_default();
            FocusDisplayMode::from_key(&key)
        });
        let rev = db.total_changes();
        if self.picker.as_ref().map(|(r, ..)| *r) != Some(rev) {
            self.picker = Some((rev, load_open_tasks(db), load_active_task(db)));
        }
        let view_h = ui.available_height();
        let compact = view_h < 430.0;
        let gap = if compact { 4.0 } else { 10.0 };

        egui::ScrollArea::vertical()
            .id_salt("scroll-pomodoro")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if let Some(next) = render_top_bar(ui, palette, mode) {
                    mode = next;
                    self.mode = Some(next);
                    save_mode(db, next);
                }
                ui.add_space(gap);
                render_phase_pills(ui, pomo, palette, events);
                ui.add_space(if compact { 4.0 } else { 6.0 });
                render_cycle_row(ui, pomo, palette);
                if pomo.state() == State::Idle && pomo.phase() == Phase::Focus {
                    ui.add_space(gap);
                    render_length_row(ui, pomo, db, palette);
                }
                ui.add_space(gap);
                render_timer_hero(ui, pomo, palette, mode, view_h, compact);
                ui.add_space(gap);
                render_progress_meter(ui, pomo, palette);
                ui.add_space(gap);
                if let Some((_, open, active)) = &self.picker {
                    render_target_picker(ui, db, open, active.as_ref(), palette);
                }
                ui.add_space(if compact { 6.0 } else { 12.0 });
                let active = self.picker.as_ref().and_then(|(_, _, a)| a.as_ref());
                render_controls(ui, pomo, db, active, palette, events);
                ui.add_space(if compact { 5.0 } else { 8.0 });
                render_stats_footer(ui, palette, stats);
            });
    }
}

/// "Rounds done for <task>. Finished?" with Mark done, One more round, and Not now.
pub fn render_wrap_up(ui: &mut egui::Ui, p: &Palette, title: &str) -> Option<WrapUp> {
    let mut pick = None;
    egui::Frame::none()
        .fill(p.surface.lerp_to_gamma(p.accent, 0.10))
        .stroke(egui::Stroke::new(1.0_f32, p.accent))
        .rounding(6.0)
        .inner_margin(egui::Margin::symmetric(12.0, 8.0))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format!("Rounds done for “{title}”. Finished?"))
                        .font(fonts::sans(500, 12.5))
                        .color(p.fg),
                );
                for (label, answer, primary) in [
                    ("Mark done", WrapUp::Done, true),
                    ("One more round", WrapUp::OneMore, false),
                    ("Not now", WrapUp::Dismiss, false),
                ] {
                    let (fill, color) = if primary {
                        (p.accent, p.on_accent)
                    } else {
                        (p.surface, p.fg)
                    };
                    let resp = ui.add(
                        egui::Button::new(
                            egui::RichText::new(label)
                                .font(fonts::sans(600, 11.5))
                                .color(color),
                        )
                        .fill(fill)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_subtle))
                        .rounding(5.0)
                        .min_size(egui::vec2(0.0, 22.0)),
                    );
                    if resp.has_focus() {
                        focus_ring(ui.painter(), resp.rect, 5.0, p.accent);
                    }
                    if resp.clicked() {
                        pick = Some(answer);
                    }
                }
            });
        });
    pick
}

fn save_mode(db: &Connection, mode: FocusDisplayMode) {
    if let Err(err) = tasks::set_setting(db, FOCUS_MODE_KEY, mode.key()) {
        eprintln!("deskbuddy: failed to save setting {FOCUS_MODE_KEY}: {err}");
    }
}

fn render_top_bar(
    ui: &mut egui::Ui,
    p: &Palette,
    current: FocusDisplayMode,
) -> Option<FocusDisplayMode> {
    let mut clicked = None;
    ui.horizontal(|ui| {
        if ui.available_width() >= 340.0 {
            ui.label(fonts::kicker_job("FOCUS", p.muted));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::Frame::none()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0_f32, p.border))
                .rounding(5.0)
                .inner_margin(2.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for item in FocusDisplayMode::ALL {
                            if render_mode_pill(ui, p, item, item == current) && item != current {
                                clicked = Some(item);
                            }
                        }
                    });
                });
        });
    });
    clicked
}

fn render_mode_pill(
    ui: &mut egui::Ui,
    p: &Palette,
    mode: FocusDisplayMode,
    selected: bool,
) -> bool {
    let fill = if selected {
        p.elevated
    } else {
        egui::Color32::TRANSPARENT
    };
    let stroke = if selected {
        egui::Stroke::new(1.0_f32, p.border)
    } else {
        egui::Stroke::NONE
    };
    let color = if selected { p.fg } else { p.muted };
    let weight = if selected { 600 } else { 500 };
    let resp = ui.add(
        egui::Button::new(
            egui::RichText::new(mode.label())
                .font(fonts::sans(weight, 11.5))
                .color(color),
        )
        .fill(fill)
        .stroke(stroke)
        .rounding(5.0)
        .min_size(egui::vec2(0.0, 22.0)),
    );
    if resp.has_focus() {
        focus_ring(ui.painter(), resp.rect, 5.0, p.accent);
    }
    resp.clicked()
}

/// A phase pill's look: the selected phase, a clickable choice, or — while a phase
/// runs and selection is a no-op — a dimmed inert one.
fn phase_pill_style(
    p: &Palette,
    active: bool,
    dim: bool,
    active_font: &egui::FontId,
    font: &egui::FontId,
) -> (egui::Color32, egui::Stroke, egui::Color32, egui::FontId) {
    match (active, dim) {
        (true, _) => (
            p.surface.lerp_to_gamma(p.accent, 0.16),
            egui::Stroke::new(1.0_f32, p.accent),
            p.fg,
            active_font.clone(),
        ),
        (_, dim) => (
            p.surface,
            egui::Stroke::new(1.0_f32, p.border_subtle),
            if dim {
                p.muted.gamma_multiply(0.6)
            } else {
                p.muted
            },
            font.clone(),
        ),
    }
}

/// The phase strip. Clicking an unselected pill arms that phase while idle (what
/// `start` will begin) or switches to it while paused; a running phase is left alone,
/// so its pills render dimmed and inert rather than inviting a no-op click.
fn render_phase_pills(
    ui: &mut egui::Ui,
    pomo: &mut Pomodoro,
    p: &Palette,
    events: &mut Vec<Event>,
) {
    let phases = [
        (Phase::Focus, "Focus"),
        (Phase::ShortBreak, "Short break"),
        (Phase::LongBreak, "Long break"),
    ];
    let font = fonts::sans(500, 11.5);
    let active_font = fonts::sans(600, 11.5);
    let pad_x = 10.0_f32;
    let pill_h = 22.0_f32;
    let gap = 6.0_f32;
    let running = pomo.state() == State::Running;
    let current = pomo.phase();
    let widths: Vec<f32> = phases
        .iter()
        .map(|(ph, label)| {
            let f = if *ph == current { &active_font } else { &font };
            let w = ui
                .painter()
                .layout_no_wrap((*label).to_owned(), f.clone(), p.fg)
                .size()
                .x;
            w + pad_x * 2.0
        })
        .collect();
    let total_w = widths.iter().sum::<f32>() + gap * (phases.len() as f32 - 1.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.add_space(((ui.available_width() - total_w) * 0.5).max(0.0));
        for ((phase, label), w) in phases.into_iter().zip(widths) {
            let active = phase == current;
            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(w, pill_h),
                if running {
                    egui::Sense::hover()
                } else {
                    egui::Sense::click()
                },
            );
            let (fill, stroke, text_col, chosen_font) =
                phase_pill_style(p, active, running && !active, &active_font, &font);
            ui.painter().rect(rect, 5.0, fill, stroke);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                label,
                chosen_font,
                text_col,
            );
            if resp.clicked() {
                events.extend(pomo.select_phase(phase));
            }
            if !active && !running {
                let tip = if pomo.state() == State::Idle {
                    format!("Arm {label} for start")
                } else {
                    format!("Switch to {label}")
                };
                resp.on_hover_text(tip);
            }
        }
    });
}

/// One-click focus lengths, in minutes, offered on the Focus tab.
const FOCUS_PRESETS: [u64; 4] = [15, 25, 45, 60];

/// The focus length picked from a preset chip (`Some(minutes)`) or the −/+ stepper
/// (`None` with `up`): the new length in seconds.
fn picked_length(current: u64, preset: Option<u64>, up: bool) -> u64 {
    preset.map_or_else(|| step(current, up), |m| m * 60)
}

/// Focus length chips and a −/+ stepper, shown only while idle on Focus. The pick is
/// saved as the global focus length: starting re-reads it from the database.
fn render_length_row(ui: &mut egui::Ui, pomo: &mut Pomodoro, db: &Connection, p: &Palette) {
    let current = pomo.settings().focus.as_secs();
    let mut items: Vec<(String, Option<u64>, bool, &str)> = FOCUS_PRESETS
        .iter()
        .map(|&m| {
            (
                format!("{m} min"),
                Some(m),
                current == m * 60,
                "Focus for this long",
            )
        })
        .collect();
    items.push(("−".to_owned(), None, false, "Shorter focus"));
    items.push(("+".to_owned(), None, true, "Longer focus"));
    let font = fonts::sans(500, 11.5);
    let (pad_x, gap) = (9.0_f32, 4.0_f32);
    let widths: Vec<f32> = items
        .iter()
        .map(|(label, ..)| {
            let galley = ui
                .painter()
                .layout_no_wrap(label.clone(), font.clone(), p.fg);
            galley.size().x + pad_x * 2.0
        })
        .collect();
    let total_w = widths.iter().sum::<f32>() + gap * (items.len() as f32 - 1.0);
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.add_space(((ui.available_width() - total_w) * 0.5).max(0.0));
        for ((label, preset, flag, tip), w) in items.into_iter().zip(widths) {
            // for a preset `flag` means selected; for the stepper it means "up"
            let selected = preset.is_some() && flag;
            let (fill, stroke, color) = if selected {
                (
                    p.surface.lerp_to_gamma(p.accent, 0.16),
                    egui::Stroke::new(1.0_f32, p.accent),
                    p.fg,
                )
            } else {
                (
                    p.surface,
                    egui::Stroke::new(1.0_f32, p.border_subtle),
                    p.muted,
                )
            };
            let resp = ui
                .add(
                    egui::Button::new(egui::RichText::new(label).font(font.clone()).color(color))
                        .fill(fill)
                        .stroke(stroke)
                        .rounding(5.0)
                        .min_size(egui::vec2(w, 22.0)),
                )
                .on_hover_text(tip);
            if resp.has_focus() {
                focus_ring(ui.painter(), resp.rect, 5.0, p.accent);
            }
            if resp.clicked() {
                picked = Some(picked_length(current, preset, flag));
            }
        }
    });
    if let Some(secs) = picked.filter(|&s| s != current) {
        pomo.set_settings(crate::pomodoro::Settings {
            focus: Duration::from_secs(secs),
            ..pomo.settings()
        });
        if let Err(err) = tasks::set_setting(db, "pomo_focus_sec", &secs.to_string()) {
            eprintln!("deskbuddy: failed to save setting pomo_focus_sec: {err}");
        }
    }
}

fn render_cycle_row(ui: &mut egui::Ui, pomo: &Pomodoro, p: &Palette) {
    let label = format!("ROUND {} OF {}", pomo.round(), pomo.rounds());
    let galley = ui.painter().layout_job(fonts::kicker_job(&label, p.muted));
    let text_w = galley.size().x;
    let rounds = pomo.rounds().max(1);
    let dot_step = 13.0_f32;
    let dots_w = dot_step * rounds as f32;
    let sep = 10.0_f32;
    let total_w = text_w + sep + dots_w;
    // a break after a skipped focus doesn't fill its round: that round is done again
    let ended = if pomo.phase() == Phase::Focus || !pomo.earned() {
        pomo.round().saturating_sub(1)
    } else {
        pomo.round()
    };

    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - total_w) * 0.5).max(0.0));
        let (rect, _) = ui.allocate_exact_size(egui::vec2(total_w, 14.0), egui::Sense::hover());
        let text_pos = egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, p.muted);
        let dots_start = rect.left() + text_w + sep;
        for i in 1..=rounds {
            let c = egui::pos2(dots_start + dot_step * (i as f32 - 0.5), rect.center().y);
            if i <= ended {
                ui.painter().circle_filled(c, 4.0, p.accent);
            } else {
                ui.painter()
                    .circle_stroke(c, 4.0, egui::Stroke::new(1.5_f32, p.border));
            }
        }
    });
}

fn phase_color(pomo: &Pomodoro, p: &Palette) -> egui::Color32 {
    match (pomo.state(), pomo.phase()) {
        (State::Paused, _) => p.muted,
        (_, Phase::Focus) => p.accent,
        (_, Phase::ShortBreak | Phase::LongBreak) => p.green,
    }
}

fn status_caption(pomo: &Pomodoro) -> &'static str {
    match (pomo.state(), pomo.phase()) {
        (State::Idle, _) => "Ready",
        (State::Paused, _) => "Paused",
        (_, Phase::Focus) => "Focus",
        (_, Phase::ShortBreak) => "Short break",
        (_, Phase::LongBreak) => "Long break",
    }
}

fn render_timer_hero(
    ui: &mut egui::Ui,
    pomo: &Pomodoro,
    p: &Palette,
    mode: FocusDisplayMode,
    view_h: f32,
    compact: bool,
) {
    match mode {
        FocusDisplayMode::Clock => render_clock_dial(ui, pomo, p, view_h),
        FocusDisplayMode::DotMatrix => render_dot_matrix(ui, pomo, p, compact),
        FocusDisplayMode::Segmented => render_segmented_display(ui, pomo, p, compact),
        FocusDisplayMode::Minimal => render_minimal_display(ui, pomo, p, view_h, compact),
    }
}

fn render_clock_dial(ui: &mut egui::Ui, pomo: &Pomodoro, p: &Palette, view_h: f32) {
    let size = (view_h - 210.0)
        .clamp(170.0, 280.0)
        .min(ui.available_width().max(120.0));
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
        let center = rect.center();
        let outer_r = size * 0.5 - 2.0;
        paint_dial_ticks(ui.painter(), center, outer_r, p);

        let track_r = outer_r - 14.0;
        let total = pomo.total().as_secs_f32().max(1.0);
        let target = (1.0 - pomo.remaining().as_secs_f32() / total).clamp(0.0, 1.0);
        let ctx = ui.ctx();
        let (id, now) = (egui::Id::new("ring-ease"), ctx.input(|i| i.time));
        let ease = ctx
            .data(|d| d.get_temp(id))
            .unwrap_or((target, target, now));
        let (ease, elapsed) = eased(ease, target, now);
        ctx.data_mut(|d| d.insert_temp(id, ease));
        if elapsed != ease.1 {
            ctx.request_repaint();
        }

        ui.painter().add(egui::Shape::line(
            circle(center, track_r, 0.0..=1.0),
            egui::Stroke::new(10.0_f32, p.elevated),
        ));
        if elapsed < 1.0 {
            ui.painter().add(egui::Shape::line(
                circle(center, track_r, elapsed..=1.0),
                egui::Stroke::new(10.0_f32, phase_color(pomo, p)),
            ));
        }

        let font_size = (size * 0.20).clamp(32.0, 52.0);
        ui.painter().text(
            center - egui::vec2(0.0, font_size * 0.24),
            egui::Align2::CENTER_CENTER,
            clock(pomo.remaining()),
            fonts::mono(600, font_size),
            p.fg,
        );
        ui.painter().text(
            center + egui::vec2(0.0, font_size * 0.56),
            egui::Align2::CENTER_CENTER,
            status_caption(pomo),
            fonts::sans(500, 12.5),
            p.muted,
        );
    });
}

fn paint_dial_ticks(painter: &egui::Painter, center: egui::Pos2, outer_r: f32, p: &Palette) {
    for i in 0..60_u16 {
        let angle = (f32::from(i) * 6.0 - 90.0).to_radians();
        let dir = egui::vec2(angle.cos(), angle.sin());
        let is_major = i % 5 == 0;
        let inner_r = outer_r - if is_major { 6.0 } else { 3.0 };
        let stroke = egui::Stroke::new(
            if is_major { 1.5_f32 } else { 1.0_f32 },
            if is_major { p.border } else { p.border_subtle },
        );
        painter.line_segment([center + dir * inner_r, center + dir * outer_r], stroke);
    }
}

fn render_dot_matrix(ui: &mut egui::Ui, pomo: &Pomodoro, p: &Palette, compact: bool) {
    let text = clock(pomo.remaining());
    let cols_total: f32 = text
        .chars()
        .map(|c| if c == ':' { 3.0 } else { 5.0 })
        .sum::<f32>()
        + (text.chars().count().saturating_sub(1)) as f32 * 1.5;
    let max_step = if compact { 10.5 } else { 13.0 };
    let dot_step = ((ui.available_width() - 48.0) / cols_total).clamp(6.0, max_step);
    let grid_w = cols_total * dot_step;
    let grid_h = 7.0 * dot_step;
    let pad_x = 18.0_f32;
    let pad_y = if compact { 12.0 } else { 16.0 };
    let box_w = grid_w + pad_x * 2.0;
    let box_h = grid_h + pad_y * 2.0;
    let lit = phase_color(pomo, p);
    let radius = dot_step * 0.36;

    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(box_w, box_h), egui::Sense::hover());
        ui.painter()
            .rect(rect, 8.0, p.surface, egui::Stroke::new(1.0_f32, p.border));

        let mut x = rect.left() + pad_x;
        let y0 = rect.top() + pad_y;
        for ch in text.chars() {
            let (cols, rows): (u8, &[u8; 7]) = match ch.to_digit(10) {
                Some(d) => (5, &DOT_DIGITS[d as usize]),
                None => (3, &DOT_COLON),
            };
            paint_dot_glyph(
                ui.painter(),
                egui::pos2(x, y0),
                dot_step,
                radius,
                cols,
                rows,
                (lit, p.elevated),
            );
            x += (f32::from(cols) + 1.5) * dot_step;
        }

        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(status_caption(pomo))
                .font(fonts::sans(500, 13.0))
                .color(p.muted),
        );
    });
}

fn paint_dot_glyph(
    painter: &egui::Painter,
    origin: egui::Pos2,
    step_px: f32,
    radius: f32,
    cols: u8,
    rows: &[u8; 7],
    colors: (egui::Color32, egui::Color32),
) {
    let (lit, unlit) = colors;
    for (row_idx, &bits) in rows.iter().enumerate() {
        let cy = origin.y + (row_idx as f32 + 0.5) * step_px;
        for col in 0..cols {
            let mask = 1_u8 << (cols - 1 - col);
            let cx = origin.x + (f32::from(col) + 0.5) * step_px;
            let color = if bits & mask != 0 { lit } else { unlit };
            painter.circle_filled(egui::pos2(cx, cy), radius, color);
        }
    }
}

fn render_segmented_display(ui: &mut egui::Ui, pomo: &Pomodoro, p: &Palette, compact: bool) {
    let text = clock(pomo.remaining());
    let digit_count = text.chars().filter(|c| *c != ':').count() as f32;
    let colon_count = text.chars().filter(|c| *c == ':').count() as f32;
    let max_h = if compact { 76.0 } else { 96.0 };
    let seg_h = ((ui.available_width() - 60.0) / (digit_count * 0.72 + colon_count * 0.35))
        .clamp(48.0, max_h);
    let digit_w = seg_h * 0.56;
    let colon_w = seg_h * 0.22;
    let glyph_gap = seg_h * 0.16;
    let content_w = digit_count * digit_w
        + colon_count * colon_w
        + (text.chars().count().saturating_sub(1)) as f32 * glyph_gap;
    let pad_x = 18.0_f32;
    let pad_y = if compact { 12.0 } else { 16.0 };
    let lit = phase_color(pomo, p);

    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(content_w + pad_x * 2.0, seg_h + pad_y * 2.0),
            egui::Sense::hover(),
        );
        ui.painter()
            .rect(rect, 8.0, p.surface, egui::Stroke::new(1.0_f32, p.border));

        let mut x = rect.left() + pad_x;
        let y0 = rect.top() + pad_y;
        for ch in text.chars() {
            if let Some(d) = ch.to_digit(10) {
                let d_rect =
                    egui::Rect::from_min_size(egui::pos2(x, y0), egui::vec2(digit_w, seg_h));
                paint_seven_seg_digit(
                    ui.painter(),
                    d_rect,
                    SEG_DIGITS[d as usize],
                    lit,
                    p.elevated,
                );
                x += digit_w + glyph_gap;
            } else {
                paint_seven_seg_colon(ui.painter(), x + colon_w * 0.5, y0, seg_h, lit);
                x += colon_w + glyph_gap;
            }
        }

        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(status_caption(pomo))
                .font(fonts::sans(500, 13.0))
                .color(p.muted),
        );
    });
}

fn paint_seven_seg_digit(
    painter: &egui::Painter,
    rect: egui::Rect,
    mask: u8,
    lit: egui::Color32,
    unlit: egui::Color32,
) {
    let t = (rect.width() * 0.105).max(2.2);
    let g = (t * 0.42).max(1.0);
    let (l, r, top, mid, bot) = (
        rect.left(),
        rect.right(),
        rect.top(),
        rect.center().y,
        rect.bottom(),
    );
    let segments = [
        horiz_hex(l + t + g, r - t - g, top + t, t), // a
        vert_hex(r - t, top + t + g, mid - g, t),    // b
        vert_hex(r - t, mid + g, bot - t - g, t),    // c
        horiz_hex(l + t + g, r - t - g, bot - t, t), // d
        vert_hex(l + t, mid + g, bot - t - g, t),    // e
        vert_hex(l + t, top + t + g, mid - g, t),    // f
        horiz_hex(l + t + g, r - t - g, mid, t),     // g
    ];
    for (idx, pts) in segments.into_iter().enumerate() {
        let color = if mask & (1_u8 << idx) != 0 {
            lit
        } else {
            unlit
        };
        painter.add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
    }
}

fn horiz_hex(x_l: f32, x_r: f32, y: f32, t: f32) -> Vec<egui::Pos2> {
    vec![
        egui::pos2(x_l, y),
        egui::pos2(x_l + t, y - t),
        egui::pos2(x_r - t, y - t),
        egui::pos2(x_r, y),
        egui::pos2(x_r - t, y + t),
        egui::pos2(x_l + t, y + t),
    ]
}

fn vert_hex(x: f32, y_t: f32, y_b: f32, t: f32) -> Vec<egui::Pos2> {
    vec![
        egui::pos2(x, y_t),
        egui::pos2(x + t, y_t + t),
        egui::pos2(x + t, y_b - t),
        egui::pos2(x, y_b),
        egui::pos2(x - t, y_b - t),
        egui::pos2(x - t, y_t + t),
    ]
}

fn paint_seven_seg_colon(
    painter: &egui::Painter,
    cx: f32,
    y0: f32,
    seg_h: f32,
    lit: egui::Color32,
) {
    let r = (seg_h * 0.055).max(2.5);
    for cy in [y0 + seg_h * 0.34, y0 + seg_h * 0.66] {
        let pts = vec![
            egui::pos2(cx, cy - r),
            egui::pos2(cx + r, cy),
            egui::pos2(cx, cy + r),
            egui::pos2(cx - r, cy),
        ];
        painter.add(egui::Shape::convex_polygon(pts, lit, egui::Stroke::NONE));
    }
}

fn render_minimal_display(
    ui: &mut egui::Ui,
    pomo: &Pomodoro,
    p: &Palette,
    view_h: f32,
    compact: bool,
) {
    let font_size = (view_h.max(400.0) * 0.11).clamp(52.0, 84.0);
    ui.vertical_centered(|ui| {
        ui.add_space(if compact { 12.0 } else { 24.0 });
        ui.label(
            egui::RichText::new(clock(pomo.remaining()))
                .font(fonts::mono(600, font_size))
                .color(p.fg),
        );
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(status_caption(pomo))
                .font(fonts::sans(500, 13.0))
                .color(p.muted),
        );
        ui.add_space(if compact { 12.0 } else { 24.0 });
    });
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ProgressMetrics {
    remaining_pct: u32,
    elapsed_ratio: f32,
    filled_bars: usize,
}

fn progress_metrics(remaining: Duration, total: Duration) -> ProgressMetrics {
    let total_secs = total.as_secs_f32().max(1.0);
    let remaining_ratio = (remaining.as_secs_f32() / total_secs).clamp(0.0, 1.0);
    let elapsed_ratio = (1.0 - remaining_ratio).clamp(0.0, 1.0);
    let remaining_pct = (remaining_ratio * 100.0).round() as u32;
    let filled_bars =
        ((elapsed_ratio * PROGRESS_BAR_COUNT as f32).round() as usize).min(PROGRESS_BAR_COUNT);
    ProgressMetrics {
        remaining_pct,
        elapsed_ratio,
        filled_bars,
    }
}

fn render_progress_meter(ui: &mut egui::Ui, pomo: &Pomodoro, p: &Palette) {
    let metrics = progress_metrics(pomo.remaining(), pomo.total());
    let avail = ui.available_width();
    let meter_w = if avail >= 760.0 {
        680.0
    } else if avail >= 360.0 {
        (avail * 0.89).clamp(320.0, 680.0).min(avail)
    } else {
        avail.max(120.0)
    };
    let left_pad = ((avail - meter_w) * 0.5).max(0.0);
    let kicker = fonts::kicker_job(
        &format!("ELAPSED · {}%", 100 - metrics.remaining_pct), // the bars fill as time passes
        p.muted,
    );

    ui.horizontal(|ui| {
        ui.add_space(left_pad);
        ui.vertical(|ui| {
            ui.set_width(meter_w);
            ui.label(kicker);
            ui.add_space(3.0);
            let bar_h = 10.0_f32;
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(meter_w, bar_h), egui::Sense::hover());
            let gap = 3.0_f32;
            let bar_w = ((meter_w - gap * (PROGRESS_BAR_COUNT as f32 - 1.0))
                / PROGRESS_BAR_COUNT as f32)
                .max(2.0);
            let active_col = phase_color(pomo, p);
            for i in 0..PROGRESS_BAR_COUNT {
                let x = rect.left() + i as f32 * (bar_w + gap);
                let bar_rect =
                    egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(bar_w, bar_h));
                let col = if i < metrics.filled_bars {
                    active_col
                } else {
                    p.elevated
                };
                ui.painter().rect_filled(bar_rect, 2.0, col);
            }
        });
    });
}

fn load_open_tasks(db: &Connection) -> Vec<tasks::Task> {
    tasks::open_tasks(db).unwrap_or_else(|err| {
        eprintln!("deskbuddy: failed to load open tasks: {err}");
        Vec::new()
    })
}

fn load_active_task(db: &Connection) -> Option<tasks::Task> {
    tasks::active(db).unwrap_or_else(|err| {
        eprintln!("deskbuddy: failed to load active task: {err}");
        None
    })
}

fn render_target_picker(
    ui: &mut egui::Ui,
    db: &Connection,
    open: &[tasks::Task],
    active: Option<&tasks::Task>,
    p: &Palette,
) {
    let selected_text = match active {
        Some(t) => format!("Working on: {}", t.title),
        None => "Free focus (no task) — pick a task".to_owned(),
    };
    let avail = ui.available_width();
    let picker_w = avail.clamp(220.0, 380.0).min(avail);

    ui.horizontal(|ui| {
        ui.add_space(((avail - picker_w) * 0.5).max(0.0));
        let combo = egui::ComboBox::from_id_salt("focus-task")
            .width(picker_w)
            .truncate()
            .selected_text(
                egui::RichText::new(selected_text)
                    .font(fonts::sans(500, 12.5))
                    .color(p.fg),
            )
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(active.is_none(), "Free focus (no task)")
                    .clicked()
                {
                    set_active_task(db, None);
                }
                for task in open {
                    let selected = active.map(|t| t.id) == Some(task.id);
                    if ui.selectable_label(selected, &task.title).clicked() {
                        set_active_task(db, Some(task.id));
                    }
                }
            });
        if combo.response.has_focus() {
            focus_ring(ui.painter(), combo.response.rect, 5.0, p.accent);
        }
    });
}

fn set_active_task(db: &Connection, id: Option<i64>) {
    if let Err(err) = tasks::set_active(db, id) {
        eprintln!("deskbuddy: failed to set active focus task: {err}");
    }
}

fn render_controls(
    ui: &mut egui::Ui,
    pomo: &mut Pomodoro,
    db: &Connection,
    active: Option<&tasks::Task>,
    p: &Palette,
    events: &mut Vec<Event>,
) {
    let idle = pomo.state() == State::Idle;
    let extendable = can_extend(pomo);
    let cta_w = 136.0_f32;
    let sec_w = 76.0_f32;
    let gap = 8.0_f32;
    let mut total_w = if idle {
        cta_w
    } else {
        cta_w + gap * 2.0 + sec_w * 2.0
    };
    if extendable {
        total_w += gap + sec_w;
    }

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.add_space(((ui.available_width() - total_w) * 0.5).max(0.0));
        match pomo.state() {
            State::Idle => {
                if render_cta_button(ui, p, "Start Focus", cta_w).clicked() {
                    events.extend(pomo.start());
                }
            }
            State::Running => {
                if render_cta_button(ui, p, "Pause", cta_w).clicked() {
                    pomo.pause();
                }
            }
            State::Paused => {
                if render_cta_button(ui, p, "Resume", cta_w).clicked() {
                    pomo.resume();
                }
            }
        }
        if !idle {
            if render_secondary_button(ui, p, "Skip", sec_w).clicked() {
                events.extend(pomo.skip());
            }
            if render_secondary_button(ui, p, "Reset", sec_w).clicked() {
                events.extend(pomo.reset());
            }
        }
        if extendable && render_secondary_button(ui, p, "+1 round", sec_w).clicked() {
            extend(pomo, db, active);
        }
    });
}

/// Extending makes sense while a cycle is under way: a fresh cycle just has a Start.
pub fn can_extend(pomo: &Pomodoro) -> bool {
    (pomo.state() != State::Idle || pomo.round() > 1) && pomo.rounds() < crate::pomodoro::ROUNDS_MAX
}

/// One more round for the cycle in progress; on a task, its plan keeps the extra round
/// so the app re-applying the plan doesn't take it back. Nothing starts by itself.
pub fn extend(pomo: &mut Pomodoro, db: &Connection, active: Option<&tasks::Task>) {
    pomo.extend();
    if let Some(t) = active {
        if let Err(err) = tasks::set_focus_plan(db, t.id, Some(pomo.rounds()), t.break_secs) {
            eprintln!("deskbuddy: failed to save the extra round: {err}");
        }
    }
}

fn render_cta_button(ui: &mut egui::Ui, p: &Palette, label: &str, width: f32) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(
            egui::RichText::new(label)
                .font(fonts::sans(600, 13.5))
                .color(p.on_accent),
        )
        .fill(p.accent)
        .stroke(egui::Stroke::NONE)
        .rounding(5.0)
        .min_size(egui::vec2(width, 36.0)),
    );
    if resp.has_focus() {
        focus_ring(ui.painter(), resp.rect, 5.0, p.accent);
    }
    resp
}

fn render_secondary_button(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    width: f32,
) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(
            egui::RichText::new(label)
                .font(fonts::sans(600, 13.0))
                .color(p.fg),
        )
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .rounding(5.0)
        .min_size(egui::vec2(width, 36.0)),
    );
    if resp.has_focus() {
        focus_ring(ui.painter(), resp.rect, 5.0, p.accent);
    }
    resp
}

fn render_stats_footer(ui: &mut egui::Ui, p: &Palette, stats: Stats) {
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(stats_line(stats))
                .font(fonts::mono(400, 11.5))
                .color(p.muted),
        );
    });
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

/// Where a progress value is drawn: big jumps (Skip, Reset, a new phase) ease over
/// `EASE_SECS`; the clock's one-second steps snap, so a running timer never forces
/// continuous repaints. `(from, to, start)` is the ease in flight.
fn eased(ease: (f32, f32, f64), target: f32, now: f64) -> ((f32, f32, f64), f32) {
    let (from, to, start) = ease;
    let t = (((now - start) / EASE_SECS) as f32).clamp(0.0, 1.0);
    let current = from + (to - from) * t * (2.0 - t);
    if target != to {
        let next = if (target - current).abs() > 0.02 {
            (current, target, now)
        } else {
            (target, target, now)
        };
        return (next, next.0);
    }
    (ease, current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pomodoro::Settings;
    use crate::ui::themes::{preset, ThemeId};

    fn test_palette() -> Palette {
        preset(ThemeId::SignalMatte, None)
    }

    fn run_tab(
        ctx: &egui::Context,
        screen: egui::Rect,
        events: Vec<egui::Event>,
        tab: &mut PomodoroTab,
        pomo: &mut Pomodoro,
        db: &Connection,
        palette: &Palette,
    ) -> egui::FullOutput {
        run_tab_collect(ctx, screen, events, tab, pomo, db, palette).0
    }

    fn run_tab_collect(
        ctx: &egui::Context,
        screen: egui::Rect,
        events: Vec<egui::Event>,
        tab: &mut PomodoroTab,
        pomo: &mut Pomodoro,
        db: &Connection,
        palette: &Palette,
    ) -> (egui::FullOutput, Vec<Event>) {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut pomo_events = Vec::new();
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                tab.show(ui, pomo, db, palette, Stats::default(), &mut pomo_events);
            });
        });
        (out, pomo_events)
    }

    fn find_text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
        out.shapes.iter().find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
    }

    /// Headless Focus tab: styled context, in-memory db, and the screen rect.
    fn pill_harness() -> (egui::Context, Palette, Connection, PomodoroTab, egui::Rect) {
        let ctx = egui::Context::default();
        let palette = test_palette();
        crate::ui::apply_style(&ctx);
        crate::ui::apply_palette(&ctx, &palette);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let db = tasks::open_in_memory().unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 560.0));
        (ctx, palette, db, PomodoroTab::new(), screen)
    }

    fn pill_click(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            },
        ]
    }

    fn pill_at(out: &egui::FullOutput, label: &str) -> egui::Pos2 {
        find_text_rect(out, label)
            .unwrap_or_else(|| panic!("{label} pill missing"))
            .center()
    }

    #[test]
    fn a_phase_pill_arms_its_phase_while_idle() {
        let (ctx, palette, db, mut tab, screen) = pill_harness();
        let mut pomo = Pomodoro::new(Settings::default());
        let out = run_tab(&ctx, screen, vec![], &mut tab, &mut pomo, &db, &palette);
        let (_, events) = run_tab_collect(
            &ctx,
            screen,
            pill_click(pill_at(&out, "Short break")),
            &mut tab,
            &mut pomo,
            &db,
            &palette,
        );
        assert_eq!(
            pomo.phase(),
            Phase::ShortBreak,
            "idle: the pill arms its phase"
        );
        assert_eq!(pomo.state(), State::Idle);
        assert_eq!(
            pomo.remaining(),
            Duration::from_secs(5 * 60),
            "armed at full length"
        );
        assert!(events.is_empty(), "arming is silent, like select_phase");
    }

    #[test]
    fn a_phase_pill_switches_a_paused_focus_through_the_events_out() {
        let (ctx, palette, db, mut tab, screen) = pill_harness();
        let mut pomo = Pomodoro::new(Settings::default());
        let out = run_tab(&ctx, screen, vec![], &mut tab, &mut pomo, &db, &palette);
        let pill = pill_at(&out, "Short break");
        // paused one minute into a focus: switching is skip-shaped, and the 60 s the
        // focus ran come back out of the tab's events parameter
        pomo.start();
        pomo.tick(Duration::from_secs(60));
        pomo.pause();
        let (_, events) = run_tab_collect(
            &ctx,
            screen,
            pill_click(pill),
            &mut tab,
            &mut pomo,
            &db,
            &palette,
        );
        assert_eq!(
            events,
            vec![
                Event::FocusEnded {
                    completed: false,
                    seconds: 60
                },
                Event::PhaseStarted(Phase::ShortBreak)
            ]
        );
        assert_eq!(pomo.state(), State::Running);
        assert_eq!(pomo.phase(), Phase::ShortBreak);
    }

    #[test]
    fn running_phase_pills_do_not_switch_the_phase() {
        let (ctx, palette, db, mut tab, screen) = pill_harness();
        let mut pomo = Pomodoro::new(Settings::default());
        pomo.start();
        pomo.tick(Duration::from_secs(60));
        let out = run_tab(&ctx, screen, vec![], &mut tab, &mut pomo, &db, &palette);
        let (_, events) = run_tab_collect(
            &ctx,
            screen,
            pill_click(pill_at(&out, "Long break")),
            &mut tab,
            &mut pomo,
            &db,
            &palette,
        );
        assert_eq!(
            (pomo.state(), pomo.phase(), pomo.remaining()),
            (State::Running, Phase::Focus, Duration::from_secs(24 * 60)),
            "a running phase is left alone"
        );
        assert!(events.is_empty(), "no mid-focus reconfiguration");
    }

    #[test]
    fn length_row_picks_presets_and_steps_by_a_minute() {
        assert_eq!(picked_length(1500, Some(45), false), 2700);
        assert_eq!(picked_length(1500, None, true), 1560);
        assert_eq!(picked_length(1500, None, false), 1440);
    }

    #[test]
    fn clock_shows_minutes_and_zero_padded_seconds() {
        assert_eq!(clock(Duration::ZERO), "0:00");
        assert_eq!(clock(Duration::from_secs(59)), "0:59");
        assert_eq!(clock(Duration::from_secs(25 * 60)), "25:00");
        assert_eq!(clock(Duration::from_secs(120 * 60)), "120:00");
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
        assert_eq!(
            stats_line(Stats {
                minutes: 50,
                sessions: 2,
                streak: 3
            }),
            "50 min focused today · 2 sessions · 3-day focus streak"
        );
        assert_eq!(
            stats_line(Stats {
                minutes: 25,
                sessions: 1,
                streak: 1
            }),
            "25 min focused today · 1 session · 1-day focus streak"
        );
    }

    #[test]
    fn jumps_ease_and_clock_steps_snap() {
        let (ease, shown) = eased((0.5, 0.5, 0.0), 0.5007, 10.0);
        assert_eq!((ease, shown), ((0.5007, 0.5007, 10.0), 0.5007));
        let (ease, shown) = eased((0.5, 0.5, 0.0), 0.0, 10.0);
        assert_eq!((ease, shown), ((0.5, 0.0, 10.0), 0.5));
        let (_, mid) = eased(ease, 0.0, 10.15);
        assert!(mid < 0.25 && mid > 0.0, "{mid}");
        assert_eq!(eased(ease, 0.0, 10.3).1, 0.0);
    }

    #[test]
    fn the_circle_starts_at_twelve_and_runs_clockwise() {
        let points = circle(egui::pos2(100.0, 100.0), 50.0, 0.0..=0.25);
        assert_eq!(points.len(), 91);
        let near = |a: egui::Pos2, b: egui::Pos2| (a - b).length() < 0.01;
        assert!(
            near(points[0], egui::pos2(100.0, 50.0)),
            "starts at twelve o'clock"
        );
        assert!(
            near(points[45], egui::pos2(135.36, 64.64)),
            "halfway is down the right side: clockwise"
        );
        assert!(
            near(points[90], egui::pos2(150.0, 100.0)),
            "a quarter turn ends at three o'clock"
        );
    }

    #[test]
    fn focus_mode_defaults_to_clock_and_persists_selection() {
        let ctx = egui::Context::default();
        let palette = test_palette();
        crate::ui::apply_style(&ctx);
        crate::ui::apply_palette(&ctx, &palette);
        ctx.style_mut(|s| s.animation_time = 0.0);

        let db = tasks::open_in_memory().unwrap();
        let mut pomo = Pomodoro::new(Settings::default());
        let mut tab = PomodoroTab::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 560.0));

        let out = run_tab(&ctx, screen, vec![], &mut tab, &mut pomo, &db, &palette);
        assert_eq!(tab.mode, Some(FocusDisplayMode::Clock));
        assert_eq!(tasks::get_setting(&db, FOCUS_MODE_KEY), None);

        for (label, expected_mode, expected_key) in [
            ("Dot matrix", FocusDisplayMode::DotMatrix, "dot_matrix"),
            ("Segmented", FocusDisplayMode::Segmented, "segmented"),
            ("Minimal", FocusDisplayMode::Minimal, "minimal"),
            ("Clock", FocusDisplayMode::Clock, "clock"),
        ] {
            let pos = find_text_rect(&out, label)
                .unwrap_or_else(|| panic!("mode pill {label} missing"))
                .center();
            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            run_tab(
                &ctx,
                screen,
                vec![egui::Event::PointerMoved(pos), click(true)],
                &mut tab,
                &mut pomo,
                &db,
                &palette,
            );
            run_tab(
                &ctx,
                screen,
                vec![click(false)],
                &mut tab,
                &mut pomo,
                &db,
                &palette,
            );
            assert_eq!(tab.mode, Some(expected_mode));
            assert_eq!(
                tasks::get_setting(&db, FOCUS_MODE_KEY).as_deref(),
                Some(expected_key)
            );
        }

        // Verify a fresh PomodoroTab lazily loads the persisted mode from SQLite.
        tasks::set_setting(&db, FOCUS_MODE_KEY, "segmented").unwrap();
        let mut reloaded = PomodoroTab::new();
        run_tab(
            &ctx,
            screen,
            vec![],
            &mut reloaded,
            &mut pomo,
            &db,
            &palette,
        );
        assert_eq!(reloaded.mode, Some(FocusDisplayMode::Segmented));
    }

    #[test]
    fn all_four_display_modes_and_controls_fit_at_compact_and_default_sizes() {
        let ctx = egui::Context::default();
        let palette = test_palette();
        crate::ui::apply_style(&ctx);
        crate::ui::apply_palette(&ctx, &palette);
        ctx.style_mut(|s| s.animation_time = 0.0);

        let db = tasks::open_in_memory().unwrap();
        let mut pomo = Pomodoro::new(Settings::default());

        for size in [egui::vec2(540.0, 390.0), egui::vec2(720.0, 560.0)] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            for mode in FocusDisplayMode::ALL {
                tasks::set_setting(&db, FOCUS_MODE_KEY, mode.key()).unwrap();
                let mut tab = PomodoroTab::new();
                // Two frames let ScrollArea and layout settle deterministically.
                run_tab(&ctx, screen, vec![], &mut tab, &mut pomo, &db, &palette);
                let out = run_tab(&ctx, screen, vec![], &mut tab, &mut pomo, &db, &palette);
                assert!(
                    !out.shapes.is_empty(),
                    "{mode:?} at {size:?} produced no shapes"
                );
                let start = find_text_rect(&out, "Start Focus")
                    .unwrap_or_else(|| panic!("Start Focus missing for {mode:?} at {size:?}"));
                assert!(
                    screen.contains_rect(start),
                    "{mode:?} at {size:?}: Start Focus at {start:?} outside {screen:?}"
                );
            }
        }
    }

    #[test]
    fn progress_bar_count_is_32_and_scales_with_remaining_ratio() {
        assert_eq!(PROGRESS_BAR_COUNT, 32);
        let full = progress_metrics(Duration::from_secs(1500), Duration::from_secs(1500));
        assert_eq!(full.remaining_pct, 100);
        assert_eq!(full.elapsed_ratio, 0.0);
        assert_eq!(full.filled_bars, 0);

        let half = progress_metrics(Duration::from_secs(750), Duration::from_secs(1500));
        assert_eq!(half.remaining_pct, 50);
        assert!((half.elapsed_ratio - 0.5).abs() < 0.001);
        assert_eq!(half.filled_bars, 16);

        let done = progress_metrics(Duration::ZERO, Duration::from_secs(1500));
        assert_eq!(done.remaining_pct, 0);
        assert_eq!(done.elapsed_ratio, 1.0);
        assert_eq!(done.filled_bars, 32);

        // Verify headless render paints 32 distinct bar rectangles with expected fill colors.
        let ctx = egui::Context::default();
        let palette = test_palette();
        crate::ui::apply_style(&ctx);
        crate::ui::apply_palette(&ctx, &palette);
        let db = tasks::open_in_memory().unwrap();
        let mut pomo = Pomodoro::new(Settings::default());
        pomo.start();
        pomo.tick(Duration::from_secs(750));
        let mut tab = PomodoroTab::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 560.0));
        let out = run_tab(&ctx, screen, vec![], &mut tab, &mut pomo, &db, &palette);

        let bar_rects: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Rect(r)
                    if (r.rect.height() - 10.0).abs() < 0.1
                        && r.rounding == egui::Rounding::same(2.0) =>
                {
                    Some(r.fill)
                }
                _ => None,
            })
            .collect();
        assert_eq!(bar_rects.len(), 32);
        assert_eq!(
            bar_rects.iter().filter(|&&c| c == palette.accent).count(),
            16
        );
        assert_eq!(
            bar_rects.iter().filter(|&&c| c == palette.elevated).count(),
            16
        );
    }
}
