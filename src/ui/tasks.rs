//! Tasks tab: the add composer (title, kind, date, reminder time, notes), Today /
//! Upcoming / Done / History, the edit dialog, the month calendar, per-day focus totals.

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use eframe::egui;
use rusqlite::Connection;

use crate::tasks::{self, Repeat, Task};
use crate::ui::{card, icon, primary, segmented, surface, Icon};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Today,
    Upcoming,
    Done,
    History,
}

impl Default for View {
    fn default() -> Self {
        View::Today
    }
}

/// A date button's calendar popover.
#[derive(Clone, Copy, Default)]
struct Pick {
    /// The month shown; None while closed.
    month: Option<(i32, u32)>,
    /// Where it opens: under the date button.
    pos: egui::Pos2,
}

/// The edit dialog's draft: edits reach the database only on Save.
#[derive(Clone)]
struct Draft {
    id: i64,
    title: String,
    notes: String,
    due: Option<NaiveDate>,
    reminder: bool,
    /// Used for reminders only.
    time: TimeInput,
    /// Index into REPEATS.
    repeat: usize,
    pick: Pick,
    confirm_delete: bool,
}

#[derive(Default)]
pub struct TasksTab {
    pub view: View,
    add: String,
    /// The kind the add row creates: `pomodoro` (focusable) or `reminder`.
    add_kind: String,
    add_notes: String,
    add_due: Option<NaiveDate>,
    /// The time of a new reminder.
    add_time: TimeInput,
    /// Index into REPEATS.
    add_repeat: usize,
    add_pick: Pick,
    /// The options row stays open after the input is cleared (a reminder keeps its date).
    expanded: bool,
    /// Where the last added task went, e.g. "Added to Upcoming · Dec 9".
    added: Option<String>,
    draft: Option<Draft>,
    /// The last add/save/delete failure, shown until the next attempt.
    err: Option<String>,
}

impl TasksTab {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        db: &Connection,
        today: NaiveDate,
        colors: (egui::Color32, egui::Color32),
        db_error: Option<&str>,
    ) {
        if let Some(error) = db_error {
            ui.colored_label(colors.1, error);
        }
        if let Some(error) = &self.err {
            ui.colored_label(colors.1, error);
        }
        let count = |list: rusqlite::Result<Vec<Task>>| list.map(|l| l.len()).unwrap_or(0);
        let today_label = format!("Today {}", count(tasks::due_until(db, today)));
        let upcoming_label = format!("Upcoming {}", count(tasks::upcoming(db, today)));
        let views = [View::Today, View::Upcoming, View::Done, View::History];
        let selected = views.iter().position(|v| *v == self.view).unwrap_or(0);
        if let Some(i) = segmented(ui, &[&today_label, &upcoming_label, "Done", "History"], selected) {
            self.view = views[i];
        }
        ui.add_space(4.0);
        // drawn first so they sit above everything, however they were opened last frame
        calendar(ctx, "add-calendar", today, &mut self.add_pick, &mut self.add_due);
        if let Some(d) = self.draft.as_mut() {
            calendar(ctx, "calendar", today, &mut d.pick, &mut d.due);
        }
        let view = self.view;
        // the whole page scrolls: nothing is cut off when the window is tiled short
        egui::ScrollArea::vertical().id_salt("scroll-tasks").auto_shrink([false, false]).show(ui, |ui| {
            if view == View::History {
                self.history(ui, db, today, colors);
            } else {
                if view != View::Done {
                    self.add_row(ui, db, today);
                }
                match rows(db, view, today) {
                    Ok(list) => self.list(ui, db, &list, today, colors),
                    Err(e) => {
                        ui.colored_label(colors.1, format!("cannot read tasks: {e}"));
                    }
                };
            }
        });
        self.dialog(ctx, db, today);
    }

    /// Esc: close a calendar, else the edit dialog (as Cancel). False when nothing was
    /// open, so Esc can hide the window instead.
    pub fn escape(&mut self) -> bool {
        if self.add_pick.month.take().is_some() {
            return true;
        }
        match self.draft.as_mut() {
            Some(d) if d.pick.month.is_some() => d.pick.month = None,
            Some(_) => self.draft = None,
            None => return false,
        }
        true
    }

    /// The composer: row one is the input, the kind and Add; the options — date, repeat,
    /// notes, and the reminder's time — appear in a second row once there is something
    /// to attach them to.
    fn add_row(&mut self, ui: &mut egui::Ui, db: &Connection, today: NaiveDate) {
        let reminder = self.add_kind == "reminder";
        let expanded = !self.add.trim().is_empty() || self.expanded;
        if self.add.trim().is_empty() && !self.expanded {
            // collapsed: drop whatever a cleared draft left behind
            self.add_notes.clear();
            self.add_repeat = 0;
            if !reminder {
                self.add_due = None;
            }
        }
        card(ui, |ui| {
            let mut submit = false;
            ui.horizontal(|ui| {
                // a finite field width: an infinite one pushes the kind switch and the Add
                // button past the panel's edge, where they are invisible and unclickable
                let width = (ui.available_width() * 0.6).max(180.0);
                let field = ui.add(egui::TextEdit::singleline(&mut self.add).desired_width(width).hint_text("Add a task…"));
                submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                // reminder tasks are one-shot alerts: they never become the timer's focus
                let picked = ui.scope(|ui| segmented(ui, &["Timer", "Reminder"], usize::from(reminder)));
                picked.response.on_hover_text("A reminder alerts you at its date and time; it can't be the timer's focus task");
                if let Some(i) = picked.inner {
                    self.add_kind = (if i == 1 { "reminder" } else { "pomodoro" }).into();
                    if i == 1 {
                        self.expanded = true;
                        let (date, time) = default_reminder(chrono::Local::now().naive_local());
                        self.add_due = Some(date);
                        self.add_time = TimeInput::from(time);
                    }
                }
                submit |= primary(ui, "Add").clicked();
                if submit {
                    field.request_focus();
                }
            });
            if expanded {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Date");
                    date_button(ui, today, &mut self.add_due, &mut self.add_pick, !reminder);
                    if reminder {
                        ui.label("Time");
                        time_input(ui, &mut self.add_time);
                    }
                    ui.label("Repeat");
                    repeat_input(ui, &mut self.add_repeat, &mut self.add_due, today);
                    ui.add(egui::TextEdit::singleline(&mut self.add_notes).hint_text("Notes (optional)").desired_width(ui.available_width()));
                });
            }
            if let Some(added) = &self.added {
                ui.label(egui::RichText::new(added).small().weak());
            }
            if submit && !self.add.trim().is_empty() {
                self.submit(db, today);
            }
        });
        ui.add_space(4.0);
    }

    fn submit(&mut self, db: &Connection, today: NaiveDate) {
        self.err = None;
        let reminder = self.add_kind == "reminder";
        if reminder && self.add_due.is_none() {
            self.err = Some("Pick a date for the reminder".into());
            return;
        }
        let time = match (reminder, self.add_time.value()) {
            (false, _) => None,
            (true, Some(t)) => Some(t),
            (true, None) => {
                self.err = Some("Enter the time: hour 1–12, minute 0–59".into());
                return;
            }
        };
        let repeat = repeat_at(self.add_repeat);
        let added = tasks::add_with(db, &self.add, &self.add_kind, &self.add_notes, self.add_due, time).and_then(|mut t| {
            if repeat.is_some() {
                tasks::set_repeat(db, t.id, repeat)?;
                t.repeat = repeat;
            }
            Ok(t)
        });
        match added {
            Ok(t) => {
                self.view = landing(t.due, today);
                let place = if self.view == View::Today { "Today" } else { "Upcoming" };
                let when = t.due.map(|d| format!(" · {}", chip_text(d, t.remind_time, false, t.repeat, today))).unwrap_or_default();
                self.added = Some(format!("Added to {place}{when}"));
                self.add.clear();
                self.add_notes.clear();
                self.add_repeat = 0;
                self.expanded = false;
                if reminder {
                    let (date, time) = default_reminder(chrono::Local::now().naive_local());
                    self.add_due = Some(date);
                    self.add_time = TimeInput::from(time);
                } else {
                    self.add_due = None;
                }
            }
            Err(e) => self.err = Some(format!("cannot add: {e}")),
        }
    }

    fn list(&mut self, ui: &mut egui::Ui, db: &Connection, rows: &[Task], today: NaiveDate, colors: (egui::Color32, egui::Color32)) {
        if rows.is_empty() {
            empty(ui, match self.view {
                View::Today => "Nothing due today. Add a task above, or check Upcoming.",
                View::Upcoming => "Nothing upcoming.",
                _ => "Nothing done yet.",
            });
            return;
        }
        for t in rows {
            self.row(ui, db, t, today, colors.1);
            ui.add_space(2.0);
        }
    }

    /// One task, laid out like a proper task card: a small when-line, the title and
    /// the notes stacked at the left; the focus duration, the due chip and a circular
    /// focus button at the right (the actions reveal on hover). Done rows are compact.
    /// Hover is pointer-in-rect, not `response.hovered()`: the appearing buttons steal
    /// hover from the row and the row would flicker them away again.
    fn row(&mut self, ui: &mut egui::Ui, db: &Connection, t: &Task, today: NaiveDate, red: egui::Color32) {
        let v = ui.visuals().clone();
        let (done, is_active) = (t.status == "done", t.status == "active");
        let height = if done { 36.0 } else { 60.0 };
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
        let hovered = ui.input(|i| i.pointer.latest_pos()).map(|p| rect.contains(p)).unwrap_or(false);
        let (fill, edge) = surface(&v);
        let fill = if hovered && !done { v.text_color().gamma_multiply(0.06) } else { fill };
        ui.painter().rect(rect, 12.0, fill, egui::Stroke::new(1.0_f32, edge));
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.set_min_height(height);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add_space(14.0);
                let (spot, check) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
                let c = spot.center();
                if done {
                    ui.painter().circle_filled(c, 9.0, v.selection.bg_fill);
                    icon(ui.painter(), c, Icon::Check, v.selection.stroke.color, 1.0);
                } else {
                    let fill = if check.hovered() { v.selection.bg_fill.gamma_multiply(0.3) } else { egui::Color32::TRANSPARENT };
                    ui.painter().circle(c, 9.0, fill, egui::Stroke::new(1.5_f32, v.text_color().gamma_multiply(0.6)));
                }
                if check.on_hover_text(if done { "Reopen" } else { "Mark done" }).clicked() {
                    let _ = tasks::set_done(db, t.id, !done);
                }
                ui.add_space(8.0);
                // the text stack: when-line over the title, notes under it
                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .layout(egui::Layout::top_down(egui::Align::LEFT))
                        .max_rect(egui::Rect::from_min_max(
                            ui.cursor().left_top(),
                            egui::pos2(ui.max_rect().right() - 150.0, ui.cursor().bottom()),
                        )),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        if !done {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                if t.kind == "reminder" {
                                    let (b, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                                    icon(ui.painter(), b.center(), Icon::Bell, v.weak_text_color(), 1.0);
                                }
                                let mut when = String::new();
                                if let Some(due) = t.due {
                                    when.push_str(&due_text(due, today));
                                }
                                if let Some(time) = t.remind_time {
                                    if !when.is_empty() {
                                        when.push_str(" · ");
                                    }
                                    when.push_str(&time.format("%-I:%M %p").to_string());
                                }
                                if let Some(r) = t.repeat {
                                    when.push_str(&format!(" · {}", r.as_str()));
                                }
                                if !when.is_empty() {
                                    ui.label(egui::RichText::new(when.to_uppercase()).size(10.0).weak());
                                }
                            });
                        }
                        let mut title = egui::RichText::new(&t.title).size(15.0);
                        if done {
                            title = title.strikethrough().weak();
                        } else {
                            title = title.strong();
                        }
                        ui.add(egui::Label::new(title).truncate());
                        if !t.notes.is_empty() && !done {
                            ui.add(egui::Label::new(egui::RichText::new(&t.notes).size(11.0).weak()).truncate());
                        }
                    },
                );
                // the right cluster: the focus duration, the due chip, then the
                // hover-revealed actions with the circular focus button rightmost
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(12.0);
                    let show = (hovered && !done) || is_active;
                    if show && ui.button("Edit").clicked() {
                        self.open(t);
                    }
                    let focus_secs = tasks::focus_total(db, t.id);
                    if focus_secs > 0 {
                        let chip = egui::RichText::new(spent(focus_secs)).small().weak();
                        egui::Frame::none()
                            .fill(v.extreme_bg_color)
                            .rounding(10.0)
                            .inner_margin(egui::Margin::symmetric(8.0, 2.0))
                            .show(ui, |ui| ui.label(chip));
                    }
                    // done rows and reminders can't be the focus target
                    if !done && t.kind == "pomodoro" {
                        let (circle, circle_resp) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::click());
                        let cc = circle.center();
                        let painter = ui.painter();
                        if is_active {
                            painter.circle_filled(cc, 13.0, v.selection.bg_fill);
                            icon(painter, cc, Icon::Check, v.selection.stroke.color, 1.0);
                        } else {
                            painter.circle_filled(cc, 12.5, v.extreme_bg_color);
                            painter.circle_stroke(cc, 12.5, egui::Stroke::new(1.0_f32, v.text_color().gamma_multiply(0.35)));
                            // a small play arrow: focus on this
                            let a = egui::pos2(cc.x - 3.0, cc.y - 5.0);
                            let b = egui::pos2(cc.x - 3.0, cc.y + 5.0);
                            let tip = egui::pos2(cc.x + 5.0, cc.y);
                            painter.add(egui::Shape::convex_polygon(vec![a, tip, b], v.text_color().gamma_multiply(0.8), egui::Stroke::NONE));
                        }
                        if circle_resp
                            .on_hover_text(if is_active { "Focusing" } else { "Focus on this" })
                            .clicked()
                            && !is_active
                        {
                            let _ = tasks::set_active(db, Some(t.id));
                        }
                    }
                    if let Some(due) = t.due {
                        let overdue = !done && due < today;
                        let chip = egui::RichText::new(chip_text(due, t.remind_time, t.reminded, t.repeat, today))
                            .small()
                            .color(if overdue { red } else { v.weak_text_color() });
                        egui::Frame::none()
                            .fill(v.extreme_bg_color)
                            .rounding(10.0)
                            .inner_margin(egui::Margin::symmetric(8.0, 2.0))
                            .show(ui, |ui| ui.label(chip));
                    }
                });
            });
        });
    }

    fn open(&mut self, t: &Task) {
        self.draft = Some(Draft {
            id: t.id,
            title: t.title.clone(),
            notes: t.notes.clone(),
            due: t.due,
            reminder: t.kind == "reminder",
            time: TimeInput::from(t.remind_time.unwrap_or(NaiveTime::MIN + chrono::Duration::hours(9))),
            repeat: repeat_index(t.repeat),
            pick: Pick::default(),
            confirm_delete: false,
        });
    }

    fn dialog(&mut self, ctx: &egui::Context, db: &Connection, today: NaiveDate) {
        let Some(d) = self.draft.as_mut() else { return };
        let mut close = false;
        // dim the window behind the dialog: above the panels, below every window
        let dim = egui::LayerId::new(egui::Order::PanelResizeLine, egui::Id::new("dialog-dim"));
        ctx.layer_painter(dim).rect_filled(ctx.screen_rect(), 0.0, egui::Color32::from_black_alpha(110));
        egui::Window::new("Task")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Grid::new("task-fields")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Title");
                        ui.text_edit_singleline(&mut d.title);
                        ui.end_row();
                        ui.label("Notes");
                        ui.add(egui::TextEdit::multiline(&mut d.notes).desired_rows(3).desired_width(320.0));
                        ui.end_row();
                        ui.label("Date");
                        ui.horizontal(|ui| date_button(ui, today, &mut d.due, &mut d.pick, !d.reminder));
                        ui.end_row();
                        if d.reminder {
                            ui.label("Time");
                            ui.horizontal(|ui| time_input(ui, &mut d.time));
                            ui.end_row();
                        }
                        ui.label("Repeat");
                        ui.horizontal(|ui| repeat_input(ui, &mut d.repeat, &mut d.due, today));
                        ui.end_row();
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    // a reminder needs its date: without one it could never fire
                    let ready = !d.title.trim().is_empty() && (!d.reminder || (d.due.is_some() && d.time.value().is_some()));
                    if ui.add_enabled_ui(ready, |ui| primary(ui, "Save")).inner.clicked() {
                        self.err = None;
                        let time = d.time.value().filter(|_| d.reminder);
                        let saved = tasks::update(db, d.id, &d.title, &d.notes, d.due, time)
                            .and_then(|()| tasks::set_repeat(db, d.id, repeat_at(d.repeat)));
                        match saved {
                            Ok(()) => close = true,
                            Err(e) => {
                                self.err = Some(format!("cannot save: {e}"));
                            }
                        };
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                    ui.separator();
                    if d.confirm_delete {
                        ui.label("Delete this task? Its sessions stay in the history.");
                        if ui.button("Yes, delete").clicked() {
                            self.err = None;
                            if let Err(e) = tasks::delete(db, d.id) {
                                self.err = Some(format!("cannot delete: {e}"));
                            }
                            close = true;
                        }
                        if ui.button("No").clicked() {
                            d.confirm_delete = false;
                        }
                    } else if ui.button("Delete").clicked() {
                        d.confirm_delete = true;
                    }
                });
            });
        if close {
            self.draft = None;
        }
    }

    fn history(&mut self, ui: &mut egui::Ui, db: &Connection, today: NaiveDate, colors: (egui::Color32, egui::Color32)) {
        let days = match tasks::history(db, today - chrono::Duration::days(29)) {
            Ok(days) => days,
            Err(e) => {
                ui.colored_label(colors.1, format!("cannot read history: {e}"));
                return;
            }
        };
        if days.is_empty() {
            empty(ui, "No sessions yet. Start a focus on the Timer tab.");
            return;
        }
        let weak = ui.visuals().weak_text_color();
        for day in days {
            let done = day.sessions.iter().filter(|s| s.completed).count();
            let sessions = if done == 1 { "1 session".to_string() } else { format!("{done} sessions") };
            card(ui, |ui| {
                ui.label(egui::RichText::new(format!("{} · {} · {sessions}", day.date.format("%a %b %-d"), minutes(day.seconds()))).strong());
                for s in &day.sessions {
                    ui.horizontal(|ui| {
                        let task = s.task_title.clone().unwrap_or_else(|| "(no task)".into());
                        ui.label(format!("{} · {} · {task}", start_clock(&s.started_at), spent(s.seconds)));
                        if !s.completed {
                            ui.label(egui::RichText::new("stopped early").small().color(weak));
                        }
                    });
                }
            });
            ui.add_space(4.0);
        }
    }
}

/// A tab's empty state: one dimmed line, centred.
fn empty(ui: &mut egui::Ui, text: &str) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| ui.label(egui::RichText::new(text).weak()));
}

/// "today", "tomorrow", else "Dec 9".
pub fn due_text(due: NaiveDate, today: NaiveDate) -> String {
    match (due - today).num_days() {
        0 => "today".into(),
        1 => "tomorrow".into(),
        _ => due.format("%b %-d").to_string(),
    }
}

/// The month calendar. A click anywhere else dismisses it; it opens one frame after
/// the Due button so that very click is not the one that dismisses it.
fn calendar(ctx: &egui::Context, id: &str, today: NaiveDate, pick: &mut Pick, due: &mut Option<NaiveDate>) {
    let Some((year, month)) = pick.month else { return };
    let window = egui::Window::new(id)
        .title_bar(false)
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::LEFT_TOP)
        .fixed_pos(pick.pos)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.small_button("‹").clicked() {
                    pick.month = Some(shift_month((year, month), -1));
                }
                ui.label(format!("{month}/{year}"));
                if ui.small_button("›").clicked() {
                    pick.month = Some(shift_month((year, month), 1));
                }
                if ui.small_button("Today").clicked() {
                    *due = Some(today);
                    pick.month = None;
                }
                if ui.small_button("None").clicked() {
                    *due = None;
                    pick.month = None;
                }
            });
            let Some((offset, days)) = month_grid(year, month) else { return };
            egui::Grid::new((id, "days")).spacing([4.0, 4.0]).show(ui, |ui| {
                for name in ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"] {
                    ui.label(name);
                }
                ui.end_row();
                for _ in 0..offset {
                    ui.label("");
                }
                for day in 1..=days {
                    let date = NaiveDate::from_ymd_opt(year, month, day);
                    if ui.add(egui::Button::new(day.to_string()).selected(*due == date)).clicked() {
                        *due = date;
                        pick.month = None;
                    }
                    if (offset + day) % 7 == 0 {
                        ui.end_row();
                    }
                }
            });
        });
    // dismiss only on a press OUTSIDE the calendar: `hovered()` is unreliable when
    // another window drawn later overlaps us (it takes the hover)
    let (any_pressed, pos) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.interact_pos()));
    let wrect = window.as_ref().map(|w| w.response.rect).unwrap_or(egui::Rect::NOTHING);
    let inside = pos.map(|p| wrect.contains(p)).unwrap_or(false);
    if any_pressed && !inside {
        pick.month = None;
    }
}

/// A date button that opens the calendar under it; Clear when the date is optional.
fn date_button(ui: &mut egui::Ui, today: NaiveDate, due: &mut Option<NaiveDate>, pick: &mut Pick, clearable: bool) {
    let shown = due.map(|d| due_text(d, today)).unwrap_or_else(|| "No date".into());
    let button = ui.button(shown);
    if button.clicked() {
        pick.month = Some(due.map(|d| (d.year(), d.month())).unwrap_or((today.year(), today.month())));
        pick.pos = button.rect.left_bottom() + egui::vec2(0.0, 4.0);
    }
    if clearable && due.is_some() && ui.small_button("Clear").clicked() {
        *due = None;
    }
}

/// A time as typed: hour (1–12) and minute (0–59) fields and an AM/PM switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeInput {
    pub hour: String,
    pub minute: String,
    pub pm: bool,
}

impl Default for TimeInput {
    fn default() -> Self {
        TimeInput::from(NaiveTime::MIN + chrono::Duration::hours(9))
    }
}

impl From<NaiveTime> for TimeInput {
    fn from(t: NaiveTime) -> Self {
        let hour = match t.hour() % 12 {
            0 => 12,
            h => h,
        };
        TimeInput { hour: hour.to_string(), minute: format!("{:02}", t.minute()), pm: t.hour() >= 12 }
    }
}

impl TimeInput {
    /// None until the fields hold a real time; an empty minute means :00.
    pub fn value(&self) -> Option<NaiveTime> {
        let hour: u32 = self.hour.trim().parse().ok().filter(|h| (1..=12).contains(h))?;
        let minute: u32 = match self.minute.trim() {
            "" => 0,
            m => m.parse().ok()?,
        };
        // 12 AM is midnight, 12 PM noon
        NaiveTime::from_hms_opt(hour % 12 + if self.pm { 12 } else { 0 }, minute, 0)
    }
}

/// Hour : minute and AM | PM. Digits only; a hint shows while the fields aren't a time.
pub fn time_input(ui: &mut egui::Ui, t: &mut TimeInput) {
    for (i, (text, hint)) in [(&mut t.hour, "h"), (&mut t.minute, "mm")].into_iter().enumerate() {
        if i == 1 {
            ui.label(":");
        }
        ui.add(egui::TextEdit::singleline(text).desired_width(26.0).char_limit(2).hint_text(hint));
        text.retain(|c| c.is_ascii_digit());
    }
    if let Some(i) = segmented(ui, &["AM", "PM"], usize::from(t.pm)) {
        t.pm = i == 1;
    }
    if t.value().is_none() {
        ui.label(egui::RichText::new("not a time").small().color(ui.visuals().error_fg_color));
    }
}

/// A new reminder's default: an hour from now, rounded up to five minutes. The date moves
/// on with it past midnight.
pub fn default_reminder(now: NaiveDateTime) -> (NaiveDate, NaiveTime) {
    let later = now + chrono::Duration::hours(1);
    let up = (5 - later.minute() % 5) % 5;
    let at = later + chrono::Duration::minutes(i64::from(up));
    (at.date(), at.time())
}

/// The list a task with this date shows up in.
pub fn landing(due: Option<NaiveDate>, today: NaiveDate) -> View {
    match due {
        Some(d) if d <= today => View::Today,
        _ => View::Upcoming,
    }
}

/// The row's date chip: "today", "Dec 9"; reminders add their time ("3:30 PM", as it was
/// entered), and "· rang" once fired.
pub fn chip_text(due: NaiveDate, time: Option<NaiveTime>, rang: bool, repeat: Option<Repeat>, today: NaiveDate) -> String {
    let mut text = due_text(due, today);
    if let Some(t) = time {
        text += &t.format(" %-I:%M %p").to_string();
    }
    if let Some(r) = repeat {
        text = format!("{text} · {}", r.as_str());
    }
    if rang {
        text += " · rang";
    }
    text
}

/// The Repeat switch's choices, Never first; its index in and out.
const REPEATS: [&str; 4] = ["Never", "Daily", "Weekdays", "Weekly"];

fn repeat_at(i: usize) -> Option<Repeat> {
    [None, Some(Repeat::Daily), Some(Repeat::Weekdays), Some(Repeat::Weekly)][i.min(3)]
}

fn repeat_index(r: Option<Repeat>) -> usize {
    (0..4).find(|&i| repeat_at(i) == r).unwrap_or(0)
}

/// Repeat: Never | Daily | Weekdays | Weekly. A repeating task needs a date to count
/// from: picking one sets today when there's none.
fn repeat_input(ui: &mut egui::Ui, repeat: &mut usize, due: &mut Option<NaiveDate>, today: NaiveDate) {
    if let Some(i) = segmented(ui, &REPEATS, *repeat) {
        *repeat = i;
        if i > 0 && due.is_none() {
            *due = Some(today);
        }
    }
}

fn rows(db: &Connection, view: View, today: NaiveDate) -> rusqlite::Result<Vec<Task>> {
    match view {
        View::Today => tasks::due_until(db, today),
        View::Upcoming => tasks::upcoming(db, today),
        _ => tasks::done(db),
    }
}

/// A month's day grid: (offset of the 1st from Sunday, days in the month).
pub fn month_grid(year: i32, month: u32) -> Option<(u32, u32)> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let next = NaiveDate::from_ymd_opt(year + i32::from(month == 12), month % 12 + 1, 1)?;
    Some((first.weekday().num_days_from_sunday(), (next - first).num_days() as u32))
}

/// Step a (year, month) pair; the months wrap.
pub fn shift_month((year, month): (i32, u32), step: i32) -> (i32, u32) {
    let index = year * 12 + (month as i32 - 1) + step;
    (index.div_euclid(12), index.rem_euclid(12) as u32 + 1)
}

/// A session's length: whole minutes, but a short one shows its seconds — a "0 min"
/// stamp reads as broken.
pub fn spent(seconds: i64) -> String {
    if (0..60).contains(&seconds) {
        format!("{seconds} s")
    } else {
        minutes(seconds)
    }
}

/// "25 min", "1 h 40 min", "2 h": whole minutes, seconds rounded down.
pub fn minutes(seconds: i64) -> String {
    let m = seconds / 60;
    if m < 60 {
        format!("{m} min")
    } else if m % 60 == 0 {
        format!("{} h", m / 60)
    } else {
        format!("{} h {} min", m / 60, m % 60)
    }
}

/// "14:05" from a `YYYY-MM-DDTHH:MM:SS` stamp.
pub fn start_clock(stamp: &str) -> &str {
    stamp.get(11..16).unwrap_or("??:??")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text rects a pass of the tab draws, with one task in the list.
    fn drawn(
        ctx: &egui::Context,
        screen: egui::Rect,
        tab: &mut TasksTab,
        db: &Connection,
        today: NaiveDate,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect)> {
        let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| tab.show(ctx, ui, db, today, (egui::Color32::WHITE, egui::Color32::RED), None));
        });
        out.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), egui::Rect::from_min_size(t.pos, t.galley.size()))),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_composer_and_rows_stay_inside_the_window_at_both_sizes() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        tasks::add_with(&db, "Ship the release", "pomodoro", "", Some(today), None).unwrap();
        for size in [egui::vec2(778.0, 568.0), egui::vec2(1258.0, 833.0)] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let ctx = egui::Context::default();
            crate::ui::apply_style(&ctx);
            ctx.style_mut(|s| s.animation_time = 0.0);
            let mut tab = TasksTab::new();
            let texts = drawn(&ctx, screen, &mut tab, &db, today, vec![]);
            let find = |text: &str| texts.iter().find(|(s, _)| s == text).map(|(_, r)| *r);
            for what in ["Add a task…", "Add", "Ship the release"] {
                let r = find(what).unwrap_or_else(|| panic!("{what} is not drawn at {size:?}"));
                assert!(screen.contains_rect(r), "{what:?} at {r:?} is outside {screen:?} at {size:?}");
            }
        }
    }

    #[test]
    fn hovering_the_edit_button_keeps_the_row_revealed() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        tasks::add_with(&db, "Ship the release", "pomodoro", "", Some(today), None).unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(778.0, 568.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        // the pointer over the row's title reveals Edit
        let texts = drawn(&ctx, screen, &mut tab, &db, today, vec![]);
        let title = texts.iter().find(|(s, _)| s == "Ship the release").expect("the task row is drawn").1;
        let over_row = egui::pos2(title.left() + 40.0, title.center().y);
        let texts = drawn(&ctx, screen, &mut tab, &db, today, vec![egui::Event::PointerMoved(over_row)]);
        let edit = texts.iter().find(|(s, _)| s == "Edit").expect("hover over the row reveals Edit").1;
        // the pointer on Edit itself: the row must not lose hover to its own button and
        // flicker the actions away — that was the glitch
        let texts = drawn(&ctx, screen, &mut tab, &db, today, vec![egui::Event::PointerMoved(edit.center())]);
        assert!(texts.iter().any(|(s, _)| s == "Edit"), "Edit vanished when the pointer reached it");
    }

    #[test]
    fn escape_closes_the_calendar_then_the_dialog_then_nothing() {
        let mut tab = TasksTab::new();
        let task = Task {
            id: 1,
            title: "t".into(),
            notes: String::new(),
            status: "planned".into(),
            kind: "pomodoro".into(),
            due: None,
            created_at: String::new(),
            completed_at: None,
            remind_time: None,
            reminded: false,
            repeat: None,
        };
        tab.add_pick.month = Some((2026, 12));
        assert!(tab.escape());
        assert!(tab.add_pick.month.is_none(), "the add row's calendar closes first");
        tab.open(&task);
        tab.draft.as_mut().unwrap().pick.month = Some((2026, 12));
        assert!(tab.escape());
        assert!(tab.draft.as_ref().is_some_and(|d| d.pick.month.is_none()), "calendar closed, dialog still open");
        assert!(tab.escape());
        assert!(tab.draft.is_none(), "dialog closed");
        assert!(!tab.escape(), "nothing left to close");
    }

    fn dt(s: &str) -> chrono::NaiveDateTime {
        chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").unwrap()
    }

    #[test]
    fn a_new_reminder_defaults_to_an_hour_from_now_on_a_five_minute_mark() {
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let hm = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
        assert_eq!(default_reminder(dt("2026-12-05T14:37")), (d("2026-12-05"), hm(15, 40)));
        assert_eq!(default_reminder(dt("2026-12-05T14:35")), (d("2026-12-05"), hm(15, 35)));
        // past midnight the date moves on with it
        assert_eq!(default_reminder(dt("2026-12-05T23:58")), (d("2026-12-06"), hm(1, 0)));
    }

    #[test]
    fn hour_minute_and_am_pm_read_as_a_time() {
        let t = |h: &str, m: &str, pm: bool| TimeInput { hour: h.into(), minute: m.into(), pm }.value();
        let hm = |h, m| NaiveTime::from_hms_opt(h, m, 0);
        assert_eq!(t("3", "30", true), hm(15, 30));
        assert_eq!(t("03", "05", false), hm(3, 5));
        assert_eq!(t("12", "00", false), hm(0, 0), "12 AM is midnight");
        assert_eq!(t("12", "15", true), hm(12, 15), "12 PM is noon");
        assert_eq!(t("9", "", false), hm(9, 0), "an empty minute is :00");
        assert_eq!(t(" 9 ", " 5 ", true), hm(21, 5));
        for (h, m) in [("13", "00"), ("0", "00"), ("", "30"), ("9", "60"), ("x", "1")] {
            assert_eq!(t(h, m, false), None, "{h}:{m}");
        }
    }

    #[test]
    fn a_time_fills_the_three_fields() {
        let at = |h, m| TimeInput::from(NaiveTime::from_hms_opt(h, m, 0).unwrap());
        assert_eq!(at(15, 30), TimeInput { hour: "3".into(), minute: "30".into(), pm: true });
        assert_eq!(at(0, 5), TimeInput { hour: "12".into(), minute: "05".into(), pm: false });
        assert_eq!(at(12, 0), TimeInput { hour: "12".into(), minute: "00".into(), pm: true });
    }

    #[test]
    fn a_new_task_lands_in_the_view_its_date_puts_it() {
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let today = d("2026-12-05");
        assert_eq!(landing(Some(today), today), View::Today);
        assert_eq!(landing(Some(d("2026-12-01")), today), View::Today);
        assert_eq!(landing(Some(d("2026-12-06")), today), View::Upcoming);
        assert_eq!(landing(None, today), View::Upcoming);
    }

    #[test]
    fn a_reminder_chip_shows_its_time_and_whether_it_rang() {
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let t = chrono::NaiveTime::from_hms_opt(15, 30, 0);
        assert_eq!(chip_text(d("2026-12-05"), t, false, None, d("2026-12-05")), "today 3:30 PM");
        assert_eq!(chip_text(d("2026-12-09"), t, true, None, d("2026-12-05")), "Dec 9 3:30 PM · rang");
        assert_eq!(chip_text(d("2026-12-09"), None, false, None, d("2026-12-05")), "Dec 9");
        assert_eq!(chip_text(d("2026-12-09"), None, false, Some(Repeat::Weekly), d("2026-12-05")), "Dec 9 · weekly");
    }

    #[test]
    fn a_month_grid_counts_from_sunday() {
        assert_eq!(month_grid(2026, 12), Some((2, 31))); // 1 Dec 2026 is a Tuesday
        assert_eq!(month_grid(2027, 2), Some((1, 28))); // a Monday
        assert_eq!(month_grid(2028, 2), Some((2, 29))); // a leap-year Tuesday
        assert_eq!(month_grid(2026, 13), None);
    }

    #[test]
    fn stepping_a_month_wraps_at_the_year() {
        assert_eq!(shift_month((2026, 12), 1), (2027, 1));
        assert_eq!(shift_month((2026, 1), -1), (2025, 12));
        assert_eq!(shift_month((2026, 6), 1), (2026, 7));
    }

    #[test]
    fn short_sessions_show_seconds_not_zero_minutes() {
        assert_eq!(spent(0), "0 s");
        assert_eq!(spent(45), "45 s");
        assert_eq!(spent(60), "1 min");
        assert_eq!(spent(6000), "1 h 40 min");
    }

    #[test]
    fn minutes_read_naturally() {
        assert_eq!(minutes(59), "0 min");
        assert_eq!(minutes(1500), "25 min");
        assert_eq!(minutes(6000), "1 h 40 min");
        assert_eq!(minutes(7200), "2 h");
    }

    #[test]
    fn a_stamp_cuts_down_to_its_clock() {
        assert_eq!(start_clock("2026-12-04T14:05:00"), "14:05");
        assert_eq!(start_clock("garbage"), "??:??");
    }

    #[test]
    fn due_dates_read_relative_to_today() {
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        assert_eq!(due_text(d("2026-12-05"), d("2026-12-05")), "today");
        assert_eq!(due_text(d("2026-12-06"), d("2026-12-05")), "tomorrow");
        assert_eq!(due_text(d("2026-12-09"), d("2026-12-05")), "Dec 9");
        assert_eq!(due_text(d("2026-12-01"), d("2026-12-05")), "Dec 1");
    }
}
