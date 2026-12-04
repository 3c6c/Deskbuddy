//! Tasks tab: Today / Upcoming / Done / History, the edit dialog with its month
//! calendar, and per-day focus totals.

use chrono::{Datelike, NaiveDate};
use eframe::egui;
use rusqlite::Connection;

use crate::tasks::{self, Task};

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

/// The edit dialog's draft: edits reach the database only on Save.
#[derive(Clone)]
struct Draft {
    id: i64,
    title: String,
    notes: String,
    due: Option<NaiveDate>,
    /// The month the calendar popover shows; None while it is closed.
    calendar: Option<(i32, u32)>,
    /// Where to open the calendar, taken from the Due button.
    due_pos: egui::Pos2,
    confirm_delete: bool,
}

#[derive(Default)]
pub struct TasksTab {
    pub view: View,
    add: String,
    /// The kind the add row creates: `pomodoro` (focusable) or `reminder`.
    add_kind: String,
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
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.view, View::Today, "Today");
            ui.selectable_value(&mut self.view, View::Upcoming, "Upcoming");
            ui.selectable_value(&mut self.view, View::Done, "Done");
            ui.selectable_value(&mut self.view, View::History, "History");
        });
        // drawn first so it sits above everything, however it was opened last frame
        self.calendar(ctx, today);
        let view = self.view;
        if view == View::History {
            self.history(ui, db, today, colors);
            return;
        }
        if view != View::Done {
            self.add_row(ui, db);
        }
        match rows(db, view, today) {
            Ok(list) => self.list(ui, db, &list, today, colors),
            Err(e) => {
                ui.colored_label(colors.1, format!("cannot read tasks: {e}"));
            }
        };
        self.dialog(ctx, db, today);
    }

    /// Esc: close the calendar, else the edit dialog (as Cancel). False when neither was
    /// open, so Esc can hide the window instead.
    pub fn escape(&mut self) -> bool {
        match self.draft.as_mut() {
            Some(d) if d.calendar.is_some() => d.calendar = None,
            Some(_) => self.draft = None,
            None => return false,
        }
        true
    }

    fn add_row(&mut self, ui: &mut egui::Ui, db: &Connection) {
        ui.horizontal(|ui| {
            // a finite field width: an infinite one pushes the kind toggle and the Add
            // button past the panel's edge, where they are invisible and unclickable
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.add)
                    .desired_width(ui.available_width() - 150.0)
                    .hint_text("Add a task…"),
            );
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            // reminder tasks are one-shot to-dos: they never become the pomodoro's focus
            let kind = if self.add_kind == "reminder" { "reminder" } else { "pomodoro" };
            if ui
                .small_button(kind)
                .on_hover_text("Reminder tasks cannot be the pomodoro's focus target")
                .clicked()
            {
                self.add_kind = (if kind == "reminder" { "pomodoro" } else { "reminder" }).into();
            }
            if (enter || ui.button("Add").clicked()) && !self.add.trim().is_empty() {
                self.err = None;
                match tasks::add(db, &self.add, kind) {
                    Ok(_) => self.add.clear(),
                    Err(e) => {
                        self.err = Some(format!("cannot add: {e}"));
                    }
                };
                field.request_focus();
            }
        });
    }

    fn list(&mut self, ui: &mut egui::Ui, db: &Connection, rows: &[Task], today: NaiveDate, colors: (egui::Color32, egui::Color32)) {
        if rows.is_empty() {
            ui.label("Nothing here.");
            return;
        }
        let text = ui.visuals().text_color();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for t in rows {
                ui.horizontal(|ui| {
                    let is_active = t.status == "active";
                    if t.status != "done" {
                        // the spec gives done rows only Reopen and Edit
                        let focus = ui
                            .add(egui::Button::new(if is_active { "● Focusing" } else { "Focus" }).selected(is_active))
                            .on_hover_text("Make this the pomodoro's focus task");
                        if focus.clicked() && !is_active {
                            let _ = tasks::set_active(db, Some(t.id));
                        }
                    }
                    ui.label(egui::RichText::new(&t.title).strong());
                    if let Some(due) = t.due {
                        let overdue = t.status != "done" && due < today;
                        let shown = if due == today { "today".to_string() } else { due.to_string() };
                        ui.colored_label(if overdue { colors.1 } else { text }, shown);
                    }
                    if t.status == "done" {
                        if ui.small_button("Reopen").clicked() {
                            let _ = tasks::set_done(db, t.id, false);
                        }
                    } else if ui.small_button("Done").clicked() {
                        let _ = tasks::set_done(db, t.id, true);
                    }
                    if ui.small_button("Edit").clicked() {
                        self.open(t);
                    }
                });
            }
        });
    }

    fn open(&mut self, t: &Task) {
        self.draft = Some(Draft {
            id: t.id,
            title: t.title.clone(),
            notes: t.notes.clone(),
            due: t.due,
            calendar: None,
            due_pos: egui::Pos2::ZERO,
            confirm_delete: false,
        });
    }

    fn dialog(&mut self, ctx: &egui::Context, db: &Connection, today: NaiveDate) {
        let Some(d) = self.draft.as_mut() else { return };
        let mut close = false;
        egui::Window::new("Task")
            .collapsible(false)
            .resizable(false)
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
                        ui.label("Due");
                        ui.horizontal(|ui| {
                            let shown = d.due.map(|x| x.to_string()).unwrap_or_else(|| "none".into());
                            let button = ui.button(shown);
                            if button.clicked() {
                                d.calendar = Some(d.due.map(|x| (x.year(), x.month())).unwrap_or((today.year(), today.month())));
                                d.due_pos = button.rect.left_bottom() + egui::Vec2::new(0.0, 4.0);
                            }
                            if d.due.is_some() && ui.small_button("Clear").clicked() {
                                d.due = None;
                            }
                        });
                        ui.end_row();
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.add_enabled(!d.title.trim().is_empty(), egui::Button::new("Save")).clicked() {
                        self.err = None;
                        match tasks::update(db, d.id, &d.title, &d.notes, d.due) {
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

    /// The month calendar. A click anywhere else dismisses it; it opens one frame after
    /// the Due button so that very click is not the one that dismisses it.
    fn calendar(&mut self, ctx: &egui::Context, today: NaiveDate) {
        let Some(d) = self.draft.as_mut() else { return };
        let Some((year, month)) = d.calendar else { return };
        let window = egui::Window::new("calendar")
            .title_bar(false)
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_pos(d.due_pos)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.small_button("‹").clicked() {
                        d.calendar = Some(shift_month((year, month), -1));
                    }
                    ui.label(format!("{month}/{year}"));
                    if ui.small_button("›").clicked() {
                        d.calendar = Some(shift_month((year, month), 1));
                    }
                    if ui.small_button("Today").clicked() {
                        d.due = Some(today);
                        d.calendar = None;
                    }
                    if ui.small_button("None").clicked() {
                        d.due = None;
                        d.calendar = None;
                    }
                });
                let Some((offset, days)) = month_grid(year, month) else { return };
                egui::Grid::new("calendar-days").spacing([4.0, 4.0]).show(ui, |ui| {
                    for name in ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"] {
                        ui.label(name);
                    }
                    ui.end_row();
                    for _ in 0..offset {
                        ui.label("");
                    }
                    for day in 1..=days {
                        let date = NaiveDate::from_ymd_opt(year, month, day);
                        if ui.add(egui::Button::new(day.to_string()).selected(d.due == date)).clicked() {
                            d.due = date;
                            d.calendar = None;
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
            d.calendar = None;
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
            ui.label("No focus sessions in the last 30 days.");
            return;
        }
        let weak = ui.visuals().weak_text_color();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for day in days {
                ui.add_space(10.0);
                let header = format!("{} · {} focused", day.date.format("%a %-d %b"), minutes(day.seconds()));
                ui.label(egui::RichText::new(header).strong());
                for s in &day.sessions {
                    ui.horizontal(|ui| {
                        ui.monospace(time_range(&s.started_at, &s.ended_at));
                        ui.label(s.task_title.clone().unwrap_or_else(|| "(deleted task)".into()));
                        let spent = minutes(s.seconds);
                        ui.colored_label(weak, if s.completed { spent } else { format!("{spent} · stopped early") });
                    });
                }
            }
        });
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

/// "14:05–14:30" from two `YYYY-MM-DDTHH:MM:SS` stamps.
pub fn time_range(start: &str, end: &str) -> String {
    fn clock(stamp: &str) -> &str {
        stamp.get(11..16).unwrap_or("??:??")
    }
    format!("{}–{}", clock(start), clock(end))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        };
        tab.open(&task);
        tab.draft.as_mut().unwrap().calendar = Some((2026, 12));
        assert!(tab.escape());
        assert!(tab.draft.as_ref().is_some_and(|d| d.calendar.is_none()), "calendar closed, dialog still open");
        assert!(tab.escape());
        assert!(tab.draft.is_none(), "dialog closed");
        assert!(!tab.escape(), "nothing left to close");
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
    fn minutes_read_naturally() {
        assert_eq!(minutes(59), "0 min");
        assert_eq!(minutes(1500), "25 min");
        assert_eq!(minutes(6000), "1 h 40 min");
        assert_eq!(minutes(7200), "2 h");
    }

    #[test]
    fn a_time_range_cuts_the_stamps_down_to_the_clock() {
        assert_eq!(time_range("2026-12-04T14:05:00", "2026-12-04T14:30:00"), "14:05–14:30");
    }
}
