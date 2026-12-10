//! Tasks tab: underline sub-tabs, quick-capture bar with inline validation,
//! hairline Today/Upcoming sections, virtualized Done/History lists, and
//! responsive contextual task editor (300 px right drawer or centered modal).

use std::collections::{BTreeMap, HashMap};

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use eframe::egui;
use rusqlite::Connection;

use crate::pomodoro::{self, Settings};
use crate::tasks::{self, Repeat, Task};
use crate::ui::pomodoro::step;
use crate::ui::settings::{format_duration, render_stepper};
use crate::ui::{focus_ring, fonts, icon, segmented, Icon, Palette};

const EMPTY_TITLE_ERR: &str = "Title cannot be empty";
const INVALID_REMINDER_ERR: &str = "Use valid reminder date & time";
const DRAWER_MIN_SCREEN_W: f32 = 820.0;
const DRAWER_WIDTH: f32 = 300.0;

fn drawer_width(screen_w: f32) -> f32 {
    if screen_w >= DRAWER_MIN_SCREEN_W {
        (screen_w * 0.28).clamp(DRAWER_WIDTH, 380.0)
    } else {
        DRAWER_WIDTH
    }
}
const ROW_HEIGHT: f32 = 52.0;
const HISTORY_ROW_HEIGHT: f32 = 38.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Today,
    Upcoming,
    Done,
    History,
}

/// Interactive action emitted by [`TasksTab::show`] for the shell to handle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TasksAction {
    ToggleFocus(i64),
    TaskToggledDone {
        task_id: i64,
        was_done: bool,
        title: String,
    },
}

/// A date button's calendar popover.
#[derive(Clone, Copy, Default)]
struct Pick {
    /// The month shown; None while closed.
    month: Option<(i32, u32)>,
    /// Where it opens: under the date button.
    pos: egui::Pos2,
    /// Prevents the opening click from dismissing the popover on the same frame.
    just_opened: bool,
}

/// The contextual editor's draft: edits reach the database only on Save.
#[derive(Clone)]
struct Draft {
    id: i64,
    title: String,
    notes: String,
    due: Option<NaiveDate>,
    reminder: bool,
    /// The kind the task had when the editor opened; Save only calls
    /// `tasks::set_kind` when this no longer matches `reminder`.
    original_reminder: bool,
    time: TimeInput,
    repeat: usize,
    /// The stored focus plan (None = follow the global settings); the steppers show
    /// it or the globals, and a click stores the touched value.
    rounds: Option<u32>,
    break_secs: Option<u64>,
    pick: Pick,
    confirm_delete: bool,
    validation_err: Option<String>,
}

enum HistoryEntry {
    DayHeader {
        date: NaiveDate,
        focus_secs: i64,
        completed_sessions: usize,
        done_tasks: usize,
    },
    SessionRow(tasks::Session),
    DoneTaskRow(Task),
}

struct RowMeta {
    due_label: Option<(String, egui::Color32)>,
    time_label: Option<String>,
    focus_label: Option<String>,
    show_focus_btn: bool,
    is_running_focus: bool,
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
    /// Touched Rounds stepper for a new timer; None stores NULL — follow the globals.
    add_rounds: Option<u32>,
    /// Touched Break stepper (seconds) for a new timer; None stores NULL.
    add_break_secs: Option<u64>,
    add_pick: Pick,
    /// The options row stays open after `+ New task` or while `Reminder` is selected.
    expanded: bool,
    /// Where the last added task went, e.g. "Added to Upcoming · Dec 9".
    added: Option<String>,
    /// Inline quick-capture validation message.
    validation_err: Option<String>,
    draft: Option<Draft>,
    /// Database error from an action.
    err: Option<String>,
    /// Focuses the quick-capture `TextEdit` on the next frame.
    capture_focus_requested: bool,
    cache: Option<Cache>,
}

/// The tab's DB reads, kept until the database or the day changes, so frames don't query.
struct Cache {
    /// `(Connection::total_changes, today, view)`: any write on the connection
    /// (from this tab or elsewhere in the app) invalidates it.
    key: (u64, NaiveDate, View),
    today_n: usize,
    upcoming_n: usize,
    /// The rows of the Today, Upcoming or Done view.
    list: Result<Vec<Task>, String>,
    /// History view entries; empty for the other views.
    history: Result<Vec<HistoryEntry>, String>,
    /// Task id → completed focus seconds.
    focus: HashMap<i64, i64>,
    pomo: Settings,
}

impl Cache {
    fn load(db: &Connection, key: (u64, NaiveDate, View)) -> Self {
        let (_, today, view) = key;
        let history = if view == View::History {
            build_history_entries(db, today).map_err(|e| e.to_string())
        } else {
            Ok(Vec::new())
        };
        Self {
            key,
            today_n: tasks::due_until(db, today).map_or(0, |l| l.len()),
            upcoming_n: tasks::upcoming(db, today).map_or(0, |l| l.len()),
            list: rows(db, view, today).map_err(|e| e.to_string()),
            history,
            focus: tasks::focus_totals(db).unwrap_or_default(),
            pomo: tasks::load_pomo_settings(db),
        }
    }
}

impl TasksTab {
    pub fn new() -> Self {
        Self::default()
    }

    fn refresh_cache(&mut self, db: &Connection, today: NaiveDate) {
        let key = (db.total_changes(), today, self.view);
        if self.cache.as_ref().map(|c| c.key) != Some(key) {
            self.cache = Some(Cache::load(db, key));
        }
    }

    fn pomo_settings(&self, db: &Connection) -> Settings {
        self.cache
            .as_ref()
            .map_or_else(|| tasks::load_pomo_settings(db), |c| c.pomo)
    }

    /// Moves the cached rows out for a render pass that also needs `&mut self`.
    fn take_list(&mut self) -> Result<Vec<Task>, String> {
        self.cache.as_mut().map_or(Ok(Vec::new()), |c| {
            std::mem::replace(&mut c.list, Ok(Vec::new()))
        })
    }

    fn put_list(&mut self, list: Result<Vec<Task>, String>) {
        if let Some(c) = self.cache.as_mut() {
            c.list = list;
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        db: &Connection,
        today: NaiveDate,
        p: &Palette,
        active_focus: Option<(Option<i64>, bool)>,
    ) -> Option<TasksAction> {
        self.refresh_cache(db, today);
        self.render_header_bar(ui, p);
        // the header may have switched the view: reload before the body reads the cache
        self.refresh_cache(db, today);
        ui.add_space(10.0);

        if let Some(error) = &self.err {
            ui.label(
                egui::RichText::new(error)
                    .font(fonts::sans(500, 12.0))
                    .color(p.red),
            );
            ui.add_space(6.0);
        }

        let wide = ctx.screen_rect().width() >= DRAWER_MIN_SCREEN_W;
        if wide && self.draft.is_some() {
            self.render_drawer_editor(ui, db, today, p);
        }

        let action = self.render_main_body(ui, db, today, p, active_focus);

        if !wide && self.draft.is_some() {
            self.render_modal_editor(ctx, db, today, p);
        }

        calendar(
            ctx,
            "add-calendar",
            today,
            &mut self.add_pick,
            &mut self.add_due,
            p,
        );
        if let Some(d) = self.draft.as_mut() {
            calendar(ctx, "calendar", today, &mut d.pick, &mut d.due, p);
        }
        // a write this frame left the cache stale: one more frame shows the change
        if self
            .cache
            .as_ref()
            .is_some_and(|c| c.key.0 != db.total_changes())
        {
            ctx.request_repaint();
        }
        action
    }

    /// Requests keyboard focus on the quick-capture input on the next frame.
    pub fn request_capture_focus(&mut self) {
        if matches!(self.view, View::Done | View::History) {
            self.view = View::Today;
        }
        self.capture_focus_requested = true;
    }

    /// Surrenders focus from the quick-capture input if it currently has focus.
    pub fn blur_capture(&mut self, ctx: &egui::Context) -> bool {
        self.capture_focus_requested = false;
        let id = egui::Id::new("tasks-quick-capture");
        if ctx.memory(|m| m.has_focus(id)) {
            ctx.memory_mut(|m| m.surrender_focus(id));
            true
        } else {
            false
        }
    }

    /// Returns `true` when the contextual task editor is open.
    pub fn is_editor_open(&self) -> bool {
        self.draft.is_some()
    }

    #[cfg(test)]
    pub fn open_test_calendar(&mut self) {
        self.add_pick.month = Some((2026, 12));
    }

    #[cfg(test)]
    pub fn open_test_editor(&mut self) {
        self.draft = Some(Draft {
            id: 1,
            title: "Test task".into(),
            notes: String::new(),
            due: None,
            reminder: false,
            original_reminder: false,
            time: TimeInput::default(),
            repeat: 0,
            rounds: None,
            break_secs: None,
            pick: Pick::default(),
            confirm_delete: false,
            validation_err: None,
        });
    }

    /// Closes any open date-picker calendar popover, returning `true` if one closed.
    pub fn escape_calendar(&mut self) -> bool {
        if self.add_pick.month.take().is_some() {
            return true;
        }
        if let Some(d) = self.draft.as_mut() {
            if d.pick.month.take().is_some() {
                return true;
            }
        }
        false
    }

    /// Closes the contextual task editor if open, returning `true` if closed.
    pub fn escape_editor(&mut self) -> bool {
        self.draft.take().is_some()
    }

    /// Esc: close a calendar, else the editor. False when nothing was open.
    #[cfg(test)]
    pub fn escape(&mut self) -> bool {
        self.escape_calendar() || self.escape_editor()
    }

    fn render_header_bar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let (today_n, upcoming_n) = self
            .cache
            .as_ref()
            .map_or((0, 0), |c| (c.today_n, c.upcoming_n));
        let today_label = format!("Today {today_n}");
        let upcoming_label = format!("Upcoming {upcoming_n}");
        let tabs = [
            (View::Today, today_label.as_str()),
            (View::Upcoming, upcoming_label.as_str()),
            (View::Done, "Done"),
            (View::History, "History"),
        ];
        let compact = ui.available_width() < 430.0;
        ui.horizontal(|ui| {
            ui.set_min_height(36.0);
            let full_right = ui.max_rect().right();
            let bar = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = if compact { 8.0 } else { 14.0 };
                for (view, label) in tabs {
                    if render_underline_tab(ui, label, self.view == view, p) {
                        self.view = view;
                    }
                }
            });
            let r = bar.response.rect;
            ui.painter().hline(
                r.left()..=full_right,
                r.bottom() - 0.5,
                egui::Stroke::new(1.0_f32, p.border_subtle),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let btn_text = if compact { "+ New" } else { "+ New task" };
                if render_primary_btn(ui, btn_text, 36.0, 0.0, p).clicked() {
                    self.expanded = true;
                    self.request_capture_focus();
                }
            });
        });
    }

    fn render_main_body(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        today: NaiveDate,
        p: &Palette,
        active_focus: Option<(Option<i64>, bool)>,
    ) -> Option<TasksAction> {
        let view = self.view;
        if view == View::History {
            self.render_history_view(ui, p);
            return None;
        }
        if view == View::Done {
            return self.render_done_view(ui, db, today, p);
        }
        self.render_quick_capture(ui, db, today, p);
        ui.add_space(10.0);
        let mut action = None;
        let list = self.take_list();
        egui::ScrollArea::vertical()
            .id_salt("scroll-tasks")
            .auto_shrink([false, false])
            .show(ui, |ui| match &list {
                Ok(list) if view == View::Today => {
                    action = self.render_today_view(ui, db, list, today, p, active_focus);
                }
                Ok(list) => {
                    action = self.render_upcoming_view(ui, db, list, today, p, active_focus);
                }
                Err(e) => {
                    ui.label(
                        egui::RichText::new(format!("cannot read tasks: {e}"))
                            .font(fonts::sans(500, 12.5))
                            .color(p.red),
                    );
                }
            });
        self.put_list(list);
        action
    }

    fn render_quick_capture(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        today: NaiveDate,
        p: &Palette,
    ) {
        let reminder = self.add_kind == "reminder";
        let expanded = !self.add.trim().is_empty() || self.expanded || reminder;
        if !expanded {
            self.add_notes.clear();
            self.add_repeat = 0;
            self.add_due = None;
            self.add_rounds = None;
            self.add_break_secs = None;
        }

        let mut submit = false;
        let title_err = self.validation_err.as_deref() == Some(EMPTY_TITLE_ERR);
        let reminder_err = self.validation_err.as_deref() == Some(INVALID_REMINDER_ERR);

        egui::Frame::none()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(6.0)
            .inner_margin(12.0)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                submit = self.render_capture_row_one(ui, reminder, title_err, p);
                if expanded {
                    ui.add_space(8.0);
                    self.render_capture_options(ui, db, today, reminder, reminder_err, p);
                }
                if submit {
                    self.submit_quick_capture(db, today);
                }
                self.render_capture_feedback(ui, p);
            });
    }

    fn render_capture_row_one(
        &mut self,
        ui: &mut egui::Ui,
        reminder: bool,
        title_err: bool,
        p: &Palette,
    ) -> bool {
        let avail = ui.available_width();
        let single_row = avail >= 360.0;
        let input_w = if single_row {
            (avail - 212.0).max(120.0)
        } else {
            avail.max(120.0)
        };
        let mut submit = false;
        if single_row {
            ui.horizontal(|ui| {
                let (field, enter) = self.render_capture_input(ui, input_w, title_err, p);
                submit |= enter;
                submit |= self.render_capture_controls(ui, reminder, p);
                if submit {
                    field.request_focus();
                }
            });
        } else {
            let (field, enter) = self.render_capture_input(ui, input_w, title_err, p);
            submit |= enter;
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                submit |= self.render_capture_controls(ui, reminder, p);
            });
            if submit {
                field.request_focus();
            }
        }
        submit
    }

    fn render_capture_input(
        &mut self,
        ui: &mut egui::Ui,
        width: f32,
        title_err: bool,
        p: &Palette,
    ) -> (egui::Response, bool) {
        let id = egui::Id::new("tasks-quick-capture");
        let focused = ui.ctx().memory(|m| m.has_focus(id));
        let border = if title_err {
            p.red
        } else if focused {
            p.accent
        } else {
            p.border
        };
        let field = egui::Frame::none()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0_f32, border))
            .rounding(5.0)
            .inner_margin(egui::Margin::symmetric(10.0, 0.0))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2((width - 20.0).max(80.0), 40.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.add)
                                .id(id)
                                .frame(false)
                                .desired_width(ui.available_width())
                                .font(fonts::sans(400, 13.5))
                                .hint_text("Add a task…"),
                        )
                    },
                )
                .inner
            })
            .inner;
        if std::mem::take(&mut self.capture_focus_requested) {
            field.request_focus();
        }
        if field.changed()
            && !self.add.trim().is_empty()
            && self.validation_err.as_deref() == Some(EMPTY_TITLE_ERR)
        {
            self.validation_err = None;
        }
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        (field, enter)
    }

    fn render_capture_controls(&mut self, ui: &mut egui::Ui, reminder: bool, p: &Palette) -> bool {
        if let Some(i) = render_kind_switch(ui, reminder, p) {
            self.add_kind = (if i == 1 { "reminder" } else { "pomodoro" }).into();
            if i == 1 {
                self.expanded = true;
                let (date, time) = default_reminder(chrono::Local::now().naive_local());
                self.add_due = Some(date);
                self.add_time = TimeInput::from(time);
            } else if self.validation_err.as_deref() == Some(INVALID_REMINDER_ERR) {
                self.validation_err = None;
            }
        }
        render_primary_btn(ui, "Add", 36.0, 56.0, p).clicked()
    }

    fn render_capture_options(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        today: NaiveDate,
        reminder: bool,
        reminder_err: bool,
        p: &Palette,
    ) {
        let field_label = |ui: &mut egui::Ui, label: &str| {
            ui.label(
                egui::RichText::new(label)
                    .font(fonts::sans(500, 12.0))
                    .color(p.text_secondary),
            );
        };
        ui.horizontal_wrapped(|ui| {
            field_label(ui, "Date");
            let date_bad = reminder_err && self.add_due.is_none();
            date_button(
                ui,
                today,
                &mut self.add_due,
                &mut self.add_pick,
                !reminder,
                date_bad,
                p,
            );
            if reminder {
                field_label(ui, "Time");
                let time_bad = reminder_err && self.add_time.value().is_none();
                render_time_box(ui, &mut self.add_time, time_bad, p);
            }
            // the focus plan is a timer thing: reminders never get steppers, and an
            // untouched stepper stores NULL — the new task follows the global settings
            if !reminder {
                let global = self.pomo_settings(db);
                field_label(ui, "Rounds");
                let rounds = self.add_rounds.unwrap_or(global.rounds);
                if let Some(up) = render_stepper(
                    ui,
                    p,
                    &rounds.to_string(),
                    rounds > pomodoro::ROUNDS_MIN,
                    rounds < pomodoro::ROUNDS_MAX,
                ) {
                    self.add_rounds = Some(if up { rounds + 1 } else { rounds - 1 });
                }
                field_label(ui, "Break");
                let break_secs = self.add_break_secs.unwrap_or(global.short.as_secs());
                if let Some(up) = render_stepper(
                    ui,
                    p,
                    &format_duration(break_secs),
                    break_secs > pomodoro::BREAK_SECS_MIN,
                    break_secs < pomodoro::BREAK_SECS_MAX,
                ) {
                    self.add_break_secs = Some(step(break_secs, up));
                }
            }
            field_label(ui, "Repeat");
            repeat_input(ui, &mut self.add_repeat, &mut self.add_due, today);
        });
        if self.validation_err.as_deref() == Some(INVALID_REMINDER_ERR)
            && (!reminder || (self.add_due.is_some() && self.add_time.value().is_some()))
        {
            self.validation_err = None;
        }
        ui.add_space(6.0);
        egui::Frame::none()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(5.0)
            .inner_margin(egui::Margin::symmetric(8.0, 6.0))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.add_notes)
                        .frame(false)
                        .font(fonts::sans(400, 12.5))
                        .hint_text("Notes (optional)")
                        .desired_width(ui.available_width()),
                );
            });
    }

    fn render_capture_feedback(&self, ui: &mut egui::Ui, p: &Palette) {
        if let Some(err_msg) = &self.validation_err {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(err_msg)
                    .font(fonts::sans(500, 11.5))
                    .color(p.red),
            );
        } else if let Some(added) = &self.added {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(added)
                    .font(fonts::sans(400, 11.5))
                    .color(p.muted),
            );
        }
    }

    fn submit_quick_capture(&mut self, db: &Connection, today: NaiveDate) {
        self.err = None;
        self.validation_err = None;
        if self.add.trim().is_empty() {
            self.validation_err = Some(EMPTY_TITLE_ERR.into());
            return;
        }
        let reminder = self.add_kind == "reminder";
        let time = match (reminder, self.add_due, self.add_time.value()) {
            (false, _, _) => None,
            (true, Some(_), Some(t)) => Some(t),
            (true, _, _) => {
                self.validation_err = Some(INVALID_REMINDER_ERR.into());
                return;
            }
        };
        let repeat = repeat_at(self.add_repeat);
        // one transaction: a failed repeat write must not leave a one-off task behind
        let added = db.unchecked_transaction().and_then(|tx| {
            let mut t = tasks::add_with(
                &tx,
                &self.add,
                &self.add_kind,
                &self.add_notes,
                self.add_due,
                time,
                self.add_rounds,
                self.add_break_secs,
            )?;
            if repeat.is_some() {
                tasks::set_repeat(&tx, t.id, repeat)?;
                t.repeat = repeat;
            }
            tx.commit()?;
            Ok(t)
        });
        match added {
            Ok(t) => self.finish_quick_capture(&t, reminder, today),
            Err(e) => self.err = Some(format!("cannot add: {e}")),
        }
    }

    fn finish_quick_capture(&mut self, t: &Task, reminder: bool, today: NaiveDate) {
        self.view = landing(t.due, today);
        let place = if self.view == View::Today {
            "Today"
        } else {
            "Upcoming"
        };
        let when = t
            .due
            .map(|d| format!(" · {}", chip_text(d, t.remind_time, false, t.repeat, today)))
            .unwrap_or_default();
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

    fn render_today_view(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        list: &[Task],
        today: NaiveDate,
        p: &Palette,
        active_focus: Option<(Option<i64>, bool)>,
    ) -> Option<TasksAction> {
        if list.is_empty() {
            render_empty(
                ui,
                "Nothing due today. Add a task above, or check Upcoming.",
                p,
            );
            return None;
        }
        let in_progress: Vec<&Task> = list.iter().filter(|t| t.status == "active").collect();
        let overdue: Vec<&Task> = list
            .iter()
            .filter(|t| t.status != "active" && t.due.is_some_and(|d| d < today))
            .collect();
        let scheduled: Vec<&Task> = list
            .iter()
            .filter(|t| t.status != "active" && !t.due.is_some_and(|d| d < today))
            .collect();

        let mut action = None;
        for (header, items) in [
            ("IN PROGRESS /", in_progress),
            ("OVERDUE /", overdue),
            ("SCHEDULED /", scheduled),
        ] {
            if items.is_empty() {
                continue;
            }
            render_section_header(ui, p, header);
            for t in items {
                let row_action = ui
                    .push_id(t.id, |ui| {
                        self.render_task_row(ui, db, t, today, p, active_focus)
                    })
                    .inner;
                if action.is_none() {
                    action = row_action;
                }
            }
            ui.add_space(10.0);
        }
        action
    }

    fn render_upcoming_view(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        list: &[Task],
        today: NaiveDate,
        p: &Palette,
        active_focus: Option<(Option<i64>, bool)>,
    ) -> Option<TasksAction> {
        if list.is_empty() {
            render_empty(ui, "Nothing upcoming.", p);
            return None;
        }
        let mut action = None;
        for t in list {
            let row_action = ui
                .push_id(t.id, |ui| {
                    self.render_task_row(ui, db, t, today, p, active_focus)
                })
                .inner;
            if action.is_none() {
                action = row_action;
            }
        }
        action
    }

    fn render_done_view(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        today: NaiveDate,
        p: &Palette,
    ) -> Option<TasksAction> {
        let list = self.take_list();
        let mut action = None;
        match &list {
            Err(e) => {
                ui.label(
                    egui::RichText::new(format!("cannot read completed tasks: {e}"))
                        .font(fonts::sans(500, 12.5))
                        .color(p.red),
                );
            }
            Ok(list) if list.is_empty() => render_empty(ui, "Nothing done yet.", p),
            Ok(list) => {
                egui::ScrollArea::vertical()
                    .id_salt("scroll-done")
                    .auto_shrink([false, false])
                    .show_rows(ui, ROW_HEIGHT, list.len(), |ui, range| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for t in &list[range] {
                            let row_action = ui
                                .push_id(t.id, |ui| self.render_task_row(ui, db, t, today, p, None))
                                .inner;
                            if action.is_none() {
                                action = row_action;
                            }
                        }
                    });
            }
        }
        self.put_list(list);
        action
    }

    fn render_history_view(&self, ui: &mut egui::Ui, p: &Palette) {
        let Some(cache) = &self.cache else { return };
        let entries = match &cache.history {
            Ok(list) => list,
            Err(e) => {
                ui.label(
                    egui::RichText::new(format!("cannot read history: {e}"))
                        .font(fonts::sans(500, 12.5))
                        .color(p.red),
                );
                return;
            }
        };
        if entries.is_empty() {
            render_empty(ui, "No sessions or completed tasks in the last 30 days.", p);
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("scroll-history")
            .auto_shrink([false, false])
            .show_rows(ui, HISTORY_ROW_HEIGHT, entries.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for entry in &entries[range] {
                    render_history_entry(ui, entry, HISTORY_ROW_HEIGHT, p);
                }
            });
    }

    fn render_task_row(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        t: &Task,
        today: NaiveDate,
        p: &Palette,
        active_focus: Option<(Option<i64>, bool)>,
    ) -> Option<TasksAction> {
        let done = t.status == "done";
        let focus_secs = self
            .cache
            .as_ref()
            .and_then(|c| c.focus.get(&t.id).copied())
            .unwrap_or(0);
        let meta = compute_row_meta(t, focus_secs, today, p, active_focus);
        let avail_w = ui.available_width();
        let (row_rect, _) =
            ui.allocate_exact_size(egui::vec2(avail_w, ROW_HEIGHT), egui::Sense::hover());

        if ui.rect_contains_pointer(row_rect) {
            ui.painter()
                .rect_filled(row_rect, 4.0, p.elevated.gamma_multiply(0.45));
        }

        let mut action = None;
        let check_rect = egui::Rect::from_center_size(
            egui::pos2(row_rect.left() + 13.0, row_rect.center().y),
            egui::vec2(18.0, 18.0),
        );
        let check_resp = ui.interact(check_rect, ui.id().with("chk"), egui::Sense::click());
        paint_checkbox(ui.painter(), check_rect, &check_resp, done, p);
        if check_resp
            .clone()
            .on_hover_text(if done { "Reopen" } else { "Mark done" })
            .clicked()
        {
            match tasks::set_done_on(db, t.id, !done, today) {
                Ok(()) => {
                    action = Some(TasksAction::TaskToggledDone {
                        task_id: t.id,
                        was_done: done,
                        title: t.title.clone(),
                    });
                }
                Err(e) => self.err = Some(format!("cannot update task: {e}")),
            }
        }

        let right_w = measure_right_cluster(ui, &meta, p);
        let body_left = check_rect.right() + 12.0;
        let body_right = (row_rect.right() - right_w - 8.0).max(body_left + 40.0);
        let body_rect = egui::Rect::from_min_max(
            egui::pos2(body_left, row_rect.top() + 4.0),
            egui::pos2(body_right, row_rect.bottom() - 4.0),
        );
        let body_resp = ui.interact(body_rect, ui.id().with("body"), egui::Sense::click());
        paint_row_body(ui, body_rect, t, done, p);
        if body_resp.has_focus() {
            focus_ring(ui.painter(), body_rect, 4.0, p.accent);
        }
        if body_resp.clicked() {
            self.open(t);
        }

        let right_action = render_right_cluster(ui, row_rect, t, &meta, p);
        if action.is_none() {
            action = right_action;
        }
        ui.painter().hline(
            row_rect.left()..=row_rect.right(),
            row_rect.bottom() - 0.5,
            egui::Stroke::new(1.0_f32, p.border_subtle),
        );
        action
    }

    fn open(&mut self, t: &Task) {
        let reminder = t.kind == "reminder";
        self.draft = Some(Draft {
            id: t.id,
            title: t.title.clone(),
            notes: t.notes.clone(),
            due: t.due,
            reminder,
            original_reminder: reminder,
            time: TimeInput::from(t.remind_time.unwrap_or(NaiveTime::MIN + Duration::hours(9))),
            repeat: repeat_index(t.repeat),
            rounds: t.rounds,
            break_secs: t.break_secs,
            pick: Pick::default(),
            confirm_delete: false,
            validation_err: None,
        });
    }

    fn render_drawer_editor(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        today: NaiveDate,
        p: &Palette,
    ) {
        let mut close = false;
        let width = drawer_width(ui.ctx().screen_rect().width());
        let confirm_del = self.draft.as_ref().is_some_and(|d| d.confirm_delete);
        let reserved_h = if confirm_del { 184.0 } else { 148.0 };
        let panel = egui::SidePanel::right("task-editor-drawer")
            .resizable(false)
            .exact_width(width)
            .frame(egui::Frame::none().fill(p.surface).inner_margin(16.0))
            .show_inside(ui, |ui| {
                close = self.render_editor_shell(ui, db, today, ui.available_height() - reserved_h, p);
            });
        let rect = panel.response.rect;
        ui.painter().vline(
            rect.left(),
            rect.y_range(),
            egui::Stroke::new(1.0_f32, p.border),
        );
        if close {
            self.draft = None;
        }
    }

    fn render_modal_editor(
        &mut self,
        ctx: &egui::Context,
        db: &Connection,
        today: NaiveDate,
        p: &Palette,
    ) {
        let screen = ctx.screen_rect();
        let cal_open = self.draft.as_ref().is_some_and(|d| d.pick.month.is_some());
        let backdrop_clicked = egui::Area::new(egui::Id::new("task-editor-backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .fade_in(false)
            .constrain(false)
            .show(ctx, |ui| {
                let (_, click_resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter()
                    .rect_filled(screen, 0.0, egui::Color32::from_black_alpha(120));
                click_resp.clicked()
            })
            .inner;

        let modal_w = (screen.width() - 48.0).clamp(280.0, 420.0);
        let fields_max_h = (screen.height() - 180.0).max(120.0);
        let mut close = backdrop_clicked && !cal_open;

        egui::Area::new(egui::Id::new("task-editor-modal"))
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
                        ui.set_width((modal_w - 32.0).max(248.0));
                        if self.render_editor_shell(ui, db, today, fields_max_h, p) {
                            close = true;
                        }
                    });
            });

        if close {
            self.draft = None;
        }
    }

    fn render_editor_shell(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        today: NaiveDate,
        fields_max_h: f32,
        p: &Palette,
    ) -> bool {
        let global = self.pomo_settings(db);
        let Some(d) = self.draft.as_mut() else {
            return false;
        };
        render_editor_header(ui, d, today, p);
        ui.add_space(10.0);
        egui::ScrollArea::vertical()
            .id_salt("task-editor-fields-scroll")
            .max_height(fields_max_h.max(120.0))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                render_editor_fields(ui, d, today, global, p);
            });
        if let Some(msg) = &d.validation_err {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(msg)
                    .font(fonts::sans(500, 11.5))
                    .color(p.red),
            );
        }
        ui.add_space(10.0);
        render_editor_actions(ui, db, d, &mut self.err, p)
    }
}

/// The editor's header: its title and the task's kind switch. Switching only edits the
/// draft — the conversion reaches the database on Save, through `tasks::set_kind`.
fn render_editor_header(ui: &mut egui::Ui, d: &mut Draft, today: NaiveDate, p: &Palette) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Edit task")
                .font(fonts::sans(600, 15.0))
                .color(p.fg),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(i) = render_kind_switch(ui, d.reminder, p) {
                let to_reminder = i == 1;
                if to_reminder != d.reminder {
                    d.reminder = to_reminder;
                    d.validation_err = None;
                    // a reminder needs a date to fire on; an undated task gains today
                    if to_reminder && d.due.is_none() {
                        d.due = Some(today);
                    }
                }
            }
        });
    });
}

fn render_editor_fields(
    ui: &mut egui::Ui,
    d: &mut Draft,
    today: NaiveDate,
    global: Settings,
    p: &Palette,
) {
    let title_err = d.validation_err.as_deref() == Some(EMPTY_TITLE_ERR);
    let reminder_err = d.validation_err.as_deref() == Some(INVALID_REMINDER_ERR);
    render_editor_title_notes(ui, d, title_err, p);

    ui.add_space(8.0);
    ui.label(fonts::kicker_job("DATE", p.muted));
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        let date_bad = reminder_err && d.due.is_none();
        date_button(ui, today, &mut d.due, &mut d.pick, !d.reminder, date_bad, p);
    });

    if d.reminder {
        ui.add_space(8.0);
        ui.label(fonts::kicker_job("TIME", p.muted));
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            let time_bad = reminder_err && d.time.value().is_none();
            render_time_box(ui, &mut d.time, time_bad, p);
        });
    }

    if reminder_err && (!d.reminder || (d.due.is_some() && d.time.value().is_some())) {
        d.validation_err = None;
    }

    ui.add_space(8.0);
    ui.label(fonts::kicker_job("REPEAT", p.muted));
    ui.add_space(3.0);
    ui.horizontal(|ui| repeat_input(ui, &mut d.repeat, &mut d.due, today));

    // the focus plan is a timer thing; switching the kind to reminder and saving
    // drops it (set_focus_plan only writes for pomodoro rows)
    if !d.reminder {
        ui.add_space(8.0);
        ui.label(fonts::kicker_job("FOCUS", p.muted));
        ui.add_space(3.0);
        render_focus_plan_rows(ui, d, global, p);
    }
}

/// The editor's Rounds and Break rows: the stored plan, or the global values while
/// the plan is empty. A click on a stepper stores the touched value; untouched
/// drafts keep whatever was stored, NULL included.
fn render_focus_plan_rows(ui: &mut egui::Ui, d: &mut Draft, global: Settings, p: &Palette) {
    let rounds = d.rounds.unwrap_or(global.rounds);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Rounds")
                .font(fonts::sans(500, 13.5))
                .color(p.fg),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(up) = render_stepper(
                ui,
                p,
                &rounds.to_string(),
                rounds > pomodoro::ROUNDS_MIN,
                rounds < pomodoro::ROUNDS_MAX,
            ) {
                d.rounds = Some(if up { rounds + 1 } else { rounds - 1 });
            }
        });
    });
    let break_secs = d.break_secs.unwrap_or(global.short.as_secs());
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Break")
                .font(fonts::sans(500, 13.5))
                .color(p.fg),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(up) = render_stepper(
                ui,
                p,
                &format_duration(break_secs),
                break_secs > pomodoro::BREAK_SECS_MIN,
                break_secs < pomodoro::BREAK_SECS_MAX,
            ) {
                d.break_secs = Some(step(break_secs, up));
            }
        });
    });
}

fn render_editor_title_notes(ui: &mut egui::Ui, d: &mut Draft, title_err: bool, p: &Palette) {
    ui.label(fonts::kicker_job("TITLE", p.muted));
    ui.add_space(3.0);
    let title_resp = egui::Frame::none()
        .fill(p.bg)
        .stroke(egui::Stroke::new(
            1.0_f32,
            if title_err { p.red } else { p.border },
        ))
        .rounding(5.0)
        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut d.title)
                    .frame(false)
                    .font(fonts::sans(400, 13.5))
                    .desired_width(ui.available_width()),
            )
        })
        .inner;
    if title_resp.changed() && !d.title.trim().is_empty() && title_err {
        d.validation_err = None;
    }

    ui.add_space(8.0);
    ui.label(fonts::kicker_job("NOTES", p.muted));
    ui.add_space(3.0);
    egui::Frame::none()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .rounding(5.0)
        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut d.notes)
                    .frame(false)
                    .desired_rows(3)
                    .font(fonts::sans(400, 12.5))
                    .desired_width(ui.available_width()),
            );
        });
}

fn render_editor_actions(
    ui: &mut egui::Ui,
    db: &Connection,
    d: &mut Draft,
    err_out: &mut Option<String>,
    p: &Palette,
) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        if render_primary_btn(ui, "Save", 36.0, 72.0, p).clicked() {
            if d.title.trim().is_empty() {
                d.validation_err = Some(EMPTY_TITLE_ERR.into());
            } else if d.reminder && (d.due.is_none() || d.time.value().is_none()) {
                d.validation_err = Some(INVALID_REMINDER_ERR.into());
            } else {
                *err_out = None;
                let time = d.time.value().filter(|_| d.reminder);
                let kind = if d.reminder { "reminder" } else { "pomodoro" };
                // A kind change runs set_kind first: it settles the row's kind,
                // reminder time and fired state per its own doc-comment semantics,
                // so update()'s kind-conditional remind_time CASE then writes on
                // top of the settled row instead of fighting it. Same kind: only
                // update() runs, keeping its own re-arm rule authoritative.
                let original = if d.original_reminder { "reminder" } else { "pomodoro" };
                // one transaction: a failing step must not leave the row half-saved
                let saved = db.unchecked_transaction().and_then(|tx| {
                    if kind != original {
                        tasks::set_kind(&tx, d.id, kind, time)?;
                    }
                    tasks::update(&tx, d.id, &d.title, &d.notes, d.due, time)?;
                    tasks::set_repeat(&tx, d.id, repeat_at(d.repeat))?;
                    tasks::set_focus_plan(&tx, d.id, d.rounds, d.break_secs)?;
                    tx.commit()
                });
                match saved {
                    Ok(()) => close = true,
                    Err(e) => *err_out = Some(format!("cannot save: {e}")),
                }
            }
        }
        if render_secondary_btn(ui, "Cancel", 36.0, p).clicked() {
            close = true;
        }
    });
    ui.add_space(10.0);
    ui.painter().hline(
        ui.available_rect_before_wrap().left()..=ui.available_rect_before_wrap().right(),
        ui.cursor().top(),
        egui::Stroke::new(1.0_f32, p.border_subtle),
    );
    ui.add_space(10.0);
    if d.confirm_delete {
        ui.label(
            egui::RichText::new("Delete this task? Its focus time stays in your stats.")
                .font(fonts::sans(500, 12.0))
                .color(p.red),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if render_danger_btn(ui, "Confirm Delete", 32.0, p).clicked() {
                *err_out = None;
                if let Err(e) = tasks::delete(db, d.id) {
                    *err_out = Some(format!("cannot delete: {e}"));
                }
                close = true;
            }
            if render_secondary_btn(ui, "Back", 32.0, p).clicked() {
                d.confirm_delete = false;
            }
        });
    } else if render_secondary_btn(ui, "Delete", 32.0, p).clicked() {
        if tasks::focus_total(db, d.id) > 0 {
            d.confirm_delete = true;
        } else {
            *err_out = None;
            if let Err(e) = tasks::delete(db, d.id) {
                *err_out = Some(format!("cannot delete: {e}"));
            }
            close = true;
        }
    }
    close
}

fn render_underline_tab(ui: &mut egui::Ui, label: &str, active: bool, p: &Palette) -> bool {
    let font = fonts::sans(if active { 600 } else { 500 }, 13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), p.fg);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(galley.size().x + 8.0, 32.0),
        egui::Sense::click(),
    );
    let color = if active {
        p.fg
    } else if resp.hovered() {
        p.text_secondary
    } else {
        p.muted
    };
    let pos = egui::pos2(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter()
        .text(pos, egui::Align2::LEFT_TOP, label, font, color);
    if active {
        ui.painter().hline(
            rect.left()..=rect.right(),
            rect.bottom() - 1.0,
            egui::Stroke::new(2.0_f32, p.accent),
        );
    }
    if resp.has_focus() {
        focus_ring(ui.painter(), rect, 4.0, p.accent);
    }
    resp.clicked()
}

fn render_kind_switch(ui: &mut egui::Ui, reminder: bool, p: &Palette) -> Option<usize> {
    let mut clicked = None;
    egui::Frame::none()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .rounding(5.0)
        .inner_margin(2.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (idx, label) in ["Focus", "Reminder"].into_iter().enumerate() {
                    let selected = idx == usize::from(reminder);
                    let fill = if selected {
                        p.accent
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    let text_col = if selected {
                        p.on_accent
                    } else {
                        p.text_secondary
                    };
                    let resp = ui.add(
                        egui::Button::new(
                            egui::RichText::new(label)
                                .font(fonts::sans(600, 12.0))
                                .color(text_col),
                        )
                        .fill(fill)
                        .stroke(egui::Stroke::NONE)
                        .rounding(4.0)
                        .min_size(egui::vec2(0.0, 30.0)),
                    );
                    if resp.has_focus() {
                        focus_ring(ui.painter(), resp.rect, 4.0, p.accent);
                    }
                    if resp.clicked() {
                        clicked = Some(idx);
                    }
                }
            });
        })
        .response
        .on_hover_text(
            "A reminder alerts you at its date and time; it can't be the timer's focus task",
        );
    clicked
}

fn render_primary_btn(
    ui: &mut egui::Ui,
    text: &str,
    height: f32,
    min_w: f32,
    p: &Palette,
) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(
            egui::RichText::new(text)
                .font(fonts::sans(600, 13.0))
                .color(p.on_accent),
        )
        .fill(p.accent)
        .stroke(egui::Stroke::NONE)
        .rounding(5.0)
        .min_size(egui::vec2(min_w, height)),
    );
    if resp.has_focus() {
        focus_ring(ui.painter(), resp.rect, 5.0, p.accent);
    }
    resp
}

fn render_secondary_btn(ui: &mut egui::Ui, text: &str, height: f32, p: &Palette) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(
            egui::RichText::new(text)
                .font(fonts::sans(500, 12.5))
                .color(p.fg),
        )
        .fill(p.elevated)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .rounding(5.0)
        .min_size(egui::vec2(68.0, height)),
    );
    if resp.has_focus() {
        focus_ring(ui.painter(), resp.rect, 5.0, p.accent);
    }
    resp
}

fn render_danger_btn(ui: &mut egui::Ui, text: &str, height: f32, p: &Palette) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(
            egui::RichText::new(text)
                .font(fonts::sans(600, 12.5))
                .color(p.on_accent),
        )
        .fill(p.red)
        .stroke(egui::Stroke::NONE)
        .rounding(5.0)
        .min_size(egui::vec2(72.0, height)),
    );
    if resp.has_focus() {
        focus_ring(ui.painter(), resp.rect, 5.0, p.red);
    }
    resp
}

fn render_section_header(ui: &mut egui::Ui, p: &Palette, label: &str) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::hover());
    let galley = ui.painter().layout_job(fonts::kicker_job(label, p.muted));
    let text_w = galley.size().x;
    let text_pos = egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(text_pos, galley, p.muted);
    let line_left = rect.left() + text_w + 8.0;
    if line_left + 8.0 < rect.right() {
        ui.painter().hline(
            line_left..=rect.right(),
            rect.center().y,
            egui::Stroke::new(1.0_f32, p.border_subtle),
        );
    }
}

fn compute_row_meta(
    t: &Task,
    focus_secs: i64,
    today: NaiveDate,
    p: &Palette,
    active_focus: Option<(Option<i64>, bool)>,
) -> RowMeta {
    let done = t.status == "done";
    let due_label = t.due.map(|due| {
        let overdue = !done && due < today;
        let text = if (due - today).num_days() == -1 {
            "Yesterday".into()
        } else {
            due_text(due, today)
        };
        (text, if overdue { p.red } else { p.muted })
    });
    let time_label = t.remind_time.map(|tm| tm.format("%H:%M").to_string());
    let focus_label = (focus_secs > 0).then(|| spent(focus_secs));
    let show_focus_btn = !done && t.kind == "pomodoro";
    let is_running_focus = active_focus == Some((Some(t.id), true));
    RowMeta {
        due_label,
        time_label,
        focus_label,
        show_focus_btn,
        is_running_focus,
    }
}

fn paint_checkbox(
    painter: &egui::Painter,
    rect: egui::Rect,
    resp: &egui::Response,
    done: bool,
    p: &Palette,
) {
    if done {
        painter.rect_filled(rect, 5.0, p.accent);
        icon(painter, rect.center(), Icon::Check, p.on_accent, 0.8);
    } else {
        let fill = if resp.hovered() {
            p.accent.gamma_multiply(0.18)
        } else {
            p.surface
        };
        let stroke = if resp.hovered() { p.accent } else { p.border };
        painter.rect(rect, 5.0, fill, egui::Stroke::new(1.0_f32, stroke));
    }
    if resp.has_focus() {
        focus_ring(painter, rect, 5.0, p.accent);
    }
}

fn paint_row_body(ui: &mut egui::Ui, rect: egui::Rect, t: &Task, done: bool, p: &Palette) {
    let mut caption_parts = Vec::new();
    if !t.notes.is_empty() {
        caption_parts.push(t.notes.trim().to_owned());
    }
    if let Some(r) = t.repeat {
        caption_parts.push(r.as_str().to_owned());
    }
    if t.reminded && t.kind == "reminder" {
        caption_parts.push("rang".into());
    }
    let caption = caption_parts.join(" · ");

    ui.allocate_new_ui(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
        |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if caption.is_empty() {
                ui.add_space(12.0);
            } else {
                ui.add_space(4.0);
            }
            let mut title = egui::RichText::new(&t.title)
                .font(fonts::sans(500, 13.5))
                .color(if done { p.muted } else { p.fg });
            if done {
                title = title.strikethrough();
            }
            ui.add(egui::Label::new(title).truncate().selectable(false));
            if !caption.is_empty() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(caption)
                            .font(fonts::sans(400, 11.5))
                            .color(p.muted),
                    )
                    .truncate()
                    .selectable(false),
                );
            }
        },
    );
}

fn measure_right_cluster(ui: &egui::Ui, meta: &RowMeta, p: &Palette) -> f32 {
    let mut w = 8.0;
    if meta.show_focus_btn {
        w += 36.0;
    }
    if let Some(lbl) = &meta.focus_label {
        let g = ui
            .painter()
            .layout_no_wrap(lbl.clone(), fonts::mono(500, 11.0), p.fg);
        w += g.size().x + 22.0;
    }
    if let Some(tm) = &meta.time_label {
        let g = ui
            .painter()
            .layout_no_wrap(tm.clone(), fonts::mono(500, 11.5), p.blue);
        w += g.size().x + 10.0;
    }
    if let Some((due, _)) = &meta.due_label {
        let g = ui
            .painter()
            .layout_no_wrap(due.clone(), fonts::sans(500, 11.5), p.muted);
        w += g.size().x + 10.0;
    }
    w
}

fn render_right_cluster(
    ui: &mut egui::Ui,
    row_rect: egui::Rect,
    t: &Task,
    meta: &RowMeta,
    p: &Palette,
) -> Option<TasksAction> {
    let mut action = None;
    let mut cursor_x = row_rect.right() - 4.0;
    let cy = row_rect.center().y;

    if meta.show_focus_btn {
        let (next_x, clicked) = render_focus_toggle_btn(
            ui,
            cursor_x,
            cy,
            t.status == "active",
            meta.is_running_focus,
            p,
        );
        if clicked {
            action = Some(TasksAction::ToggleFocus(t.id));
        }
        cursor_x = next_x;
    }

    if let Some(lbl) = &meta.focus_label {
        cursor_x = render_focus_pill(ui, cursor_x, cy, lbl, p);
    }

    if let Some(tm) = &meta.time_label {
        let col = if t.status == "done" { p.muted } else { p.blue };
        let g = ui
            .painter()
            .layout_no_wrap(tm.clone(), fonts::mono(500, 11.5), col);
        let tw = g.size().x;
        ui.painter()
            .galley(egui::pos2(cursor_x - tw, cy - g.size().y * 0.5), g, col);
        cursor_x -= tw + 10.0;
    }

    if let Some((due, col)) = &meta.due_label {
        let g = ui
            .painter()
            .layout_no_wrap(due.clone(), fonts::sans(500, 11.5), *col);
        let dw = g.size().x;
        ui.painter()
            .galley(egui::pos2(cursor_x - dw, cy - g.size().y * 0.5), g, *col);
    }

    action
}

fn render_focus_toggle_btn(
    ui: &mut egui::Ui,
    cursor_x: f32,
    cy: f32,
    is_active_task: bool,
    is_running: bool,
    p: &Palette,
) -> (f32, bool) {
    let btn_rect =
        egui::Rect::from_center_size(egui::pos2(cursor_x - 14.0, cy), egui::vec2(28.0, 28.0));
    let resp = ui.interact(btn_rect, ui.id().with("focus"), egui::Sense::click());
    let (fill, border, icon_kind, icon_col, tip) = if is_running {
        (
            p.accent.gamma_multiply(0.18),
            p.accent,
            Icon::Pause,
            p.accent,
            "Pause focus",
        )
    } else {
        (
            if resp.hovered() {
                p.elevated
            } else {
                p.surface
            },
            if is_active_task { p.accent } else { p.border },
            Icon::Play,
            if is_active_task { p.accent } else { p.fg },
            "Start focus",
        )
    };
    ui.painter()
        .rect(btn_rect, 5.0, fill, egui::Stroke::new(1.0_f32, border));
    icon(ui.painter(), btn_rect.center(), icon_kind, icon_col, 0.85);
    if resp.has_focus() {
        focus_ring(ui.painter(), btn_rect, 5.0, p.accent);
    }
    (btn_rect.left() - 10.0, resp.on_hover_text(tip).clicked())
}

fn render_focus_pill(ui: &mut egui::Ui, cursor_x: f32, cy: f32, lbl: &str, p: &Palette) -> f32 {
    let g = ui
        .painter()
        .layout_no_wrap(lbl.to_owned(), fonts::mono(500, 11.0), p.text_secondary);
    let pw = g.size().x + 14.0;
    let pill =
        egui::Rect::from_center_size(egui::pos2(cursor_x - pw * 0.5, cy), egui::vec2(pw, 22.0));
    ui.painter().rect(
        pill,
        4.0,
        p.elevated,
        egui::Stroke::new(1.0_f32, p.border_subtle),
    );
    ui.painter().galley(
        egui::pos2(pill.left() + 7.0, cy - g.size().y * 0.5),
        g,
        p.text_secondary,
    );
    pill.left() - 10.0
}

fn build_history_entries(db: &Connection, today: NaiveDate) -> rusqlite::Result<Vec<HistoryEntry>> {
    let since = today - Duration::days(30);
    let days = tasks::history(db, since)?;
    let done_tasks = tasks::done(db)?;

    let mut grouped: BTreeMap<NaiveDate, (Vec<tasks::Session>, Vec<Task>)> = BTreeMap::new();
    for day in days {
        grouped.entry(day.date).or_default().0.extend(day.sessions);
    }
    for task in done_tasks {
        let completed_date = task
            .completed_at
            .as_deref()
            .and_then(|s| s.get(..10))
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
        if let Some(date) = completed_date {
            if date >= since {
                grouped.entry(date).or_default().1.push(task);
            }
        }
    }

    let mut entries = Vec::new();
    for (date, (sessions, done)) in grouped.into_iter().rev() {
        let focus_secs: i64 = sessions.iter().map(|s| s.seconds).sum();
        let completed_sessions = sessions.iter().filter(|s| s.completed).count();
        entries.push(HistoryEntry::DayHeader {
            date,
            focus_secs,
            completed_sessions,
            done_tasks: done.len(),
        });
        for s in sessions {
            entries.push(HistoryEntry::SessionRow(s));
        }
        for t in done {
            entries.push(HistoryEntry::DoneTaskRow(t));
        }
    }
    Ok(entries)
}

fn render_history_entry(ui: &mut egui::Ui, entry: &HistoryEntry, row_h: f32, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::hover(),
    );
    match entry {
        HistoryEntry::DayHeader {
            date,
            focus_secs,
            completed_sessions,
            done_tasks,
        } => {
            let mut parts = vec![date.format("%a %b %-d").to_string().to_uppercase()];
            if *focus_secs > 0 {
                parts.push(minutes(*focus_secs).to_uppercase());
            }
            if *completed_sessions > 0 {
                parts.push(if *completed_sessions == 1 {
                    "1 SESSION".into()
                } else {
                    format!("{completed_sessions} SESSIONS")
                });
            }
            if *done_tasks > 0 {
                parts.push(format!("{done_tasks} DONE"));
            }
            let label = parts.join(" · ");
            let galley = ui.painter().layout_job(fonts::kicker_job(&label, p.muted));
            let gw = galley.size().x;
            ui.painter().galley(
                egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5),
                galley,
                p.muted,
            );
            let line_x = rect.left() + gw + 8.0;
            if line_x + 8.0 < rect.right() {
                ui.painter().hline(
                    line_x..=rect.right(),
                    rect.center().y,
                    egui::Stroke::new(1.0_f32, p.border_subtle),
                );
            }
        }
        HistoryEntry::SessionRow(s) => {
            render_history_session_row(ui, rect, s, p);
        }
        HistoryEntry::DoneTaskRow(t) => {
            render_history_done_row(ui, rect, t, p);
        }
    }
}

fn render_history_session_row(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    s: &tasks::Session,
    p: &Palette,
) {
    let task = s.task_title.clone().unwrap_or_else(|| "(no task)".into());
    ui.allocate_new_ui(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(start_clock(&s.started_at))
                    .font(fonts::mono(400, 12.0))
                    .color(p.muted),
            );
            ui.label(
                egui::RichText::new(spent(s.seconds))
                    .font(fonts::mono(500, 12.0))
                    .color(p.text_secondary),
            );
            ui.add(
                egui::Label::new(
                    egui::RichText::new(task)
                        .font(fonts::sans(500, 13.0))
                        .color(p.fg),
                )
                .truncate(),
            );
            if !s.completed {
                ui.label(
                    egui::RichText::new("stopped early")
                        .font(fonts::sans(400, 11.0))
                        .color(p.muted),
                );
            }
        },
    );
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        egui::Stroke::new(1.0_f32, p.border_subtle),
    );
}

fn render_history_done_row(ui: &mut egui::Ui, rect: egui::Rect, t: &Task, p: &Palette) {
    ui.allocate_new_ui(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.add_space(4.0);
            let (badge, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(badge, 4.0, p.green.gamma_multiply(0.2));
            icon(ui.painter(), badge.center(), Icon::Check, p.green, 0.7);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&t.title)
                        .font(fonts::sans(500, 13.0))
                        .color(p.fg),
                )
                .truncate(),
            );
            // a fired reminder records when it actually rang, not just its planned time
            if let Some(stamp) = &t.reminded_at {
                ui.label(
                    egui::RichText::new(format!("· fired {}", start_clock(stamp)))
                        .font(fonts::sans(400, 11.0))
                        .color(p.muted),
                );
            }
        },
    );
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        egui::Stroke::new(1.0_f32, p.border_subtle),
    );
}

fn render_empty(ui: &mut egui::Ui, text: &str, p: &Palette) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(text)
                .font(fonts::sans(400, 13.0))
                .color(p.muted),
        );
    });
}

fn render_time_box(ui: &mut egui::Ui, t: &mut TimeInput, invalid: bool, p: &Palette) {
    if invalid {
        egui::Frame::none()
            .stroke(egui::Stroke::new(1.0_f32, p.red))
            .rounding(5.0)
            .inner_margin(3.0)
            .show(ui, |ui| time_input(ui, t));
    } else {
        time_input(ui, t);
    }
}

/// "today", "tomorrow", else "Dec 9".
pub fn due_text(due: NaiveDate, today: NaiveDate) -> String {
    match (due - today).num_days() {
        0 => "today".into(),
        1 => "tomorrow".into(),
        _ => due.format("%b %-d").to_string(),
    }
}

/// The month calendar popover rendered on `Order::Foreground`.
fn calendar(
    ctx: &egui::Context,
    id: &str,
    today: NaiveDate,
    pick: &mut Pick,
    due: &mut Option<NaiveDate>,
    p: &Palette,
) {
    let Some((year, month)) = pick.month else {
        return;
    };
    let window = egui::Window::new(id)
        .title_bar(false)
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::LEFT_TOP)
        .fixed_pos(pick.pos)
        .collapsible(false)
        .resizable(false)
        .frame(
            egui::Frame::none()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0_f32, p.border))
                .rounding(6.0)
                .inner_margin(10.0),
        )
        .show(ctx, |ui| {
            render_calendar_header(ui, pick, due, today, year, month);
            render_calendar_grid(ui, id, pick, due, year, month);
        });
    if std::mem::take(&mut pick.just_opened) {
        return;
    }
    let (any_pressed, pos) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.interact_pos()));
    let wrect = window
        .as_ref()
        .map(|w| w.response.rect)
        .unwrap_or(egui::Rect::NOTHING);
    let inside = pos.map(|pt| wrect.contains(pt)).unwrap_or(false);
    if any_pressed && !inside {
        pick.month = None;
    }
}

fn render_calendar_header(
    ui: &mut egui::Ui,
    pick: &mut Pick,
    due: &mut Option<NaiveDate>,
    today: NaiveDate,
    year: i32,
    month: u32,
) {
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
}

fn render_calendar_grid(
    ui: &mut egui::Ui,
    id: &str,
    pick: &mut Pick,
    due: &mut Option<NaiveDate>,
    year: i32,
    month: u32,
) {
    let Some((offset, days)) = month_grid(year, month) else {
        return;
    };
    egui::Grid::new((id, "days"))
        .spacing([4.0, 4.0])
        .show(ui, |ui| {
            for name in ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"] {
                ui.label(name);
            }
            ui.end_row();
            for _ in 0..offset {
                ui.label("");
            }
            for day in 1..=days {
                let date = NaiveDate::from_ymd_opt(year, month, day);
                if ui
                    .add(egui::Button::new(day.to_string()).selected(*due == date))
                    .clicked()
                {
                    *due = date;
                    pick.month = None;
                }
                if (offset + day) % 7 == 0 {
                    ui.end_row();
                }
            }
        });
}

/// A date button that toggles the calendar under it; Clear when the date is optional.
fn date_button(
    ui: &mut egui::Ui,
    today: NaiveDate,
    due: &mut Option<NaiveDate>,
    pick: &mut Pick,
    clearable: bool,
    invalid: bool,
    p: &Palette,
) {
    let shown = due
        .map(|d| due_text(d, today))
        .unwrap_or_else(|| "No date".into());
    let stroke = egui::Stroke::new(1.0_f32, if invalid { p.red } else { p.border });
    let button = ui.add(
        egui::Button::new(
            egui::RichText::new(shown)
                .font(fonts::sans(500, 12.0))
                .color(p.fg),
        )
        .fill(p.bg)
        .stroke(stroke)
        .rounding(5.0)
        .min_size(egui::vec2(64.0, 26.0)),
    );
    if button.clicked() {
        // the button owns this popover: a click while it is open toggles it closed,
        // a click while closed opens it (just_opened keeps that click from
        // immediately dismissing it as an outside click)
        if pick.month.is_some() {
            pick.month = None;
        } else {
            pick.month = Some(
                due.map(|d| (d.year(), d.month()))
                    .unwrap_or((today.year(), today.month())),
            );
            pick.pos = button.rect.left_bottom() + egui::vec2(0.0, 4.0);
            pick.just_opened = true;
        }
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
        TimeInput::from(NaiveTime::MIN + Duration::hours(9))
    }
}

impl From<NaiveTime> for TimeInput {
    fn from(t: NaiveTime) -> Self {
        let hour = match t.hour() % 12 {
            0 => 12,
            h => h,
        };
        TimeInput {
            hour: hour.to_string(),
            minute: format!("{:02}", t.minute()),
            pm: t.hour() >= 12,
        }
    }
}

impl TimeInput {
    /// None until the fields hold a real time; an empty minute means :00.
    pub fn value(&self) -> Option<NaiveTime> {
        let hour: u32 = self
            .hour
            .trim()
            .parse()
            .ok()
            .filter(|h| (1..=12).contains(h))?;
        let minute: u32 = match self.minute.trim() {
            "" => 0,
            m => m.parse().ok()?,
        };
        NaiveTime::from_hms_opt(hour % 12 + if self.pm { 12 } else { 0 }, minute, 0)
    }
}

/// Hour : minute and AM | PM. Digits only; a hint shows while the fields aren't a time.
pub fn time_input(ui: &mut egui::Ui, t: &mut TimeInput) {
    for (i, (text, hint)) in [(&mut t.hour, "h"), (&mut t.minute, "mm")]
        .into_iter()
        .enumerate()
    {
        if i == 1 {
            ui.label(":");
        }
        ui.add(
            egui::TextEdit::singleline(text)
                .desired_width(26.0)
                .char_limit(2)
                .hint_text(hint),
        );
        text.retain(|c| c.is_ascii_digit());
    }
    if let Some(i) = segmented(ui, &["AM", "PM"], usize::from(t.pm)) {
        t.pm = i == 1;
    }
    if t.value().is_none() {
        ui.label(
            egui::RichText::new("not a time")
                .small()
                .color(ui.visuals().error_fg_color),
        );
    }
}

/// A new reminder's default: an hour from now, rounded up to five minutes.
pub fn default_reminder(now: NaiveDateTime) -> (NaiveDate, NaiveTime) {
    let later = now + Duration::hours(1);
    let up = (5 - later.minute() % 5) % 5;
    let at = later + Duration::minutes(i64::from(up));
    (at.date(), at.time())
}

/// The list a task with this date shows up in.
pub fn landing(due: Option<NaiveDate>, today: NaiveDate) -> View {
    match due {
        Some(d) if d <= today => View::Today,
        _ => View::Upcoming,
    }
}

/// The row's date chip: "today", "Dec 9"; reminders add 24h time ("15:30") and "· rang".
pub fn chip_text(
    due: NaiveDate,
    time: Option<NaiveTime>,
    rang: bool,
    repeat: Option<Repeat>,
    today: NaiveDate,
) -> String {
    let mut text = due_text(due, today);
    if let Some(t) = time {
        text += &t.format(" %H:%M").to_string();
    }
    if let Some(r) = repeat {
        text = format!("{text} · {}", r.as_str());
    }
    if rang {
        text += " · rang";
    }
    text
}

/// The Repeat switch's choices, None first; its index in and out.
const REPEATS: [&str; 4] = ["None", "Daily", "Weekdays", "Weekly"];

fn repeat_at(i: usize) -> Option<Repeat> {
    [
        None,
        Some(Repeat::Daily),
        Some(Repeat::Weekdays),
        Some(Repeat::Weekly),
    ][i.min(3)]
}

fn repeat_index(r: Option<Repeat>) -> usize {
    (0..4).find(|&i| repeat_at(i) == r).unwrap_or(0)
}

fn repeat_input(
    ui: &mut egui::Ui,
    repeat: &mut usize,
    due: &mut Option<NaiveDate>,
    today: NaiveDate,
) {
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
    Some((
        first.weekday().num_days_from_sunday(),
        (next - first).num_days() as u32,
    ))
}

/// Step a (year, month) pair; the months wrap.
pub fn shift_month((year, month): (i32, u32), step: i32) -> (i32, u32) {
    let index = year * 12 + (month as i32 - 1) + step;
    (index.div_euclid(12), index.rem_euclid(12) as u32 + 1)
}

/// A session's length: whole minutes, or seconds when under a minute.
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
    use crate::ui::themes::{self, ThemeId};

    #[test]
    fn the_cache_rereads_only_after_a_write_or_a_view_change() {
        let db = tasks::open_in_memory().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let mut tab = TasksTab::new();
        tab.refresh_cache(&db, today);
        let first = tab.cache.as_ref().unwrap().key;
        tab.refresh_cache(&db, today);
        assert_eq!(tab.cache.as_ref().unwrap().key, first, "no write: same cache");
        assert_eq!(tab.cache.as_ref().unwrap().today_n, 0);

        let t = tasks::add_with(&db, "write", "pomodoro", "", Some(today), None, None, None)
            .unwrap();
        tasks::add_session(&db, Some(t.id), "2026-12-08T09:00:00", "", 900, true).unwrap();
        tab.refresh_cache(&db, today);
        let c = tab.cache.as_ref().unwrap();
        assert_eq!(c.today_n, 1, "a write invalidates the counts");
        assert_eq!(c.list.as_ref().map(Vec::len), Ok(1), "and the rows");
        assert_eq!(c.focus.get(&t.id), Some(&900), "and the focus totals");

        tab.view = View::History;
        tab.refresh_cache(&db, today);
        let c = tab.cache.as_ref().unwrap();
        assert!(c.history.as_ref().is_ok_and(|h| !h.is_empty()), "view switch loads history");
    }

    fn test_palette() -> Palette {
        themes::preset(ThemeId::SignalMatte, None)
    }

    fn run_tab(
        ctx: &egui::Context,
        screen: egui::Rect,
        tab: &mut TasksTab,
        db: &Connection,
        today: NaiveDate,
        active_focus: Option<(Option<i64>, bool)>,
        events: Vec<egui::Event>,
    ) -> (Vec<(String, egui::Rect)>, Option<TasksAction>) {
        let p = test_palette();
        crate::ui::apply_palette(ctx, &p);
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut action = None;
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = tab.show(ctx, ui, db, today, &p, active_focus);
            });
        });
        let texts = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_owned(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect();
        (texts, action)
    }

    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn the_composer_and_rows_stay_inside_the_window_at_both_sizes() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        tasks::add_with(
            &db,
            "Ship the release",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        for size in [egui::vec2(550.0, 390.0), egui::vec2(720.0, 560.0)] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let ctx = egui::Context::default();
            crate::ui::apply_style(&ctx);
            ctx.style_mut(|s| s.animation_time = 0.0);
            let mut tab = TasksTab::new();
            let (texts, _) = run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]);
            let find = |text: &str| texts.iter().find(|(s, _)| s == text).map(|(_, r)| *r);
            for what in ["+ New task", "Add a task…", "Add", "Ship the release"] {
                let r = find(what).unwrap_or_else(|| panic!("{what} is not drawn at {size:?}"));
                assert!(
                    screen.contains_rect(r),
                    "{what:?} at {r:?} is outside {screen:?} at {size:?}"
                );
            }
        }
    }

    /// The editor drawer's own kind switch: the quick capture carries the same labels,
    /// so the pill must be picked by its place in the right-hand drawer.
    fn drawer_pill(texts: &[(String, egui::Rect)], label: &str, wide: egui::Rect) -> egui::Rect {
        texts
            .iter()
            .find(|(s, r)| s == label && r.left() >= wide.width() - DRAWER_WIDTH)
            .unwrap_or_else(|| panic!("{label} switch missing in the drawer"))
            .1
    }

    #[test]
    fn the_editor_kind_toggle_converts_a_timer_to_a_reminder_via_set_kind() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let t = tasks::add_with(
            &db,
            "Ship the release",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        let wide = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();

        // open the row's editor
        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]));
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let title_r = texts
            .iter()
            .find(|(s, _)| s == "Ship the release")
            .unwrap()
            .1;
        drop(run_tab(
            &ctx,
            wide,
            &mut tab,
            &db,
            today,
            None,
            click_events(title_r.center()),
        ));

        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let reminder_r = drawer_pill(&texts, "Reminder", wide);
        drop(run_tab(
            &ctx,
            wide,
            &mut tab,
            &db,
            today,
            None,
            click_events(reminder_r.center()),
        ));
        // switched to Reminder: the TIME field shows for the new kind
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        assert!(
            texts.iter().any(|(s, _)| s == "TIME"),
            "reminder time field appears"
        );

        let save_r = texts.iter().find(|(s, _)| s == "Save").unwrap().1;
        drop(run_tab(
            &ctx,
            wide,
            &mut tab,
            &db,
            today,
            None,
            click_events(save_r.center()),
        ));
        assert!(!tab.is_editor_open(), "save closes the editor");
        let saved = tasks::due_until(&db, today)
            .unwrap()
            .into_iter()
            .find(|row| row.id == t.id)
            .unwrap();
        assert_eq!(saved.kind, "reminder", "the kind change persists");
        assert_eq!(
            saved.remind_time,
            Some(NaiveTime::from_hms_opt(9, 0, 0).unwrap())
        );
        assert_eq!(saved.due, Some(today), "due date untouched by set_kind");
    }

    #[test]
    fn the_editor_kind_toggle_converts_a_reminder_to_a_timer_via_set_kind() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let t = tasks::add_with(
            &db,
            "Ship the release",
            "reminder",
            "",
            Some(today),
            Some(NaiveTime::from_hms_opt(9, 0, 0).unwrap()),
            None,
            None,
        )
        .unwrap();
        let wide = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();

        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]));
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let title_r = texts
            .iter()
            .find(|(s, _)| s == "Ship the release")
            .unwrap()
            .1;
        drop(run_tab(
            &ctx,
            wide,
            &mut tab,
            &db,
            today,
            None,
            click_events(title_r.center()),
        ));

        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let focus_r = drawer_pill(&texts, "Focus", wide);
        drop(run_tab(
            &ctx,
            wide,
            &mut tab,
            &db,
            today,
            None,
            click_events(focus_r.center()),
        ));
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let save_r = texts.iter().find(|(s, _)| s == "Save").unwrap().1;
        drop(run_tab(
            &ctx,
            wide,
            &mut tab,
            &db,
            today,
            None,
            click_events(save_r.center()),
        ));
        assert!(!tab.is_editor_open());
        let saved = tasks::due_until(&db, today)
            .unwrap()
            .into_iter()
            .find(|row| row.id == t.id)
            .unwrap();
        assert_eq!(saved.kind, "pomodoro");
        assert_eq!(
            saved.remind_time, None,
            "a timer never carries a reminder time"
        );
    }

    #[test]
    fn saving_after_the_row_vanished_surfaces_the_error() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let t = tasks::add_with(
            &db,
            "Doomed edit",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        let wide = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        tab.open(&t);
        // the task is deleted out from under the open editor
        tasks::delete(&db, t.id).unwrap();
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let reminder_r = texts
            .iter()
            .find(|(s, r)| s == "Reminder" && r.left() >= wide.width() - DRAWER_WIDTH)
            .unwrap()
            .1;
        drop(run_tab(
            &ctx,
            wide,
            &mut tab,
            &db,
            today,
            None,
            click_events(reminder_r.center()),
        ));
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let save_r = texts.iter().find(|(s, _)| s == "Save").unwrap().1;
        drop(run_tab(
            &ctx,
            wide,
            &mut tab,
            &db,
            today,
            None,
            click_events(save_r.center()),
        ));
        assert!(
            tab.err
                .as_deref()
                .is_some_and(|e| e.starts_with("cannot save")),
            "the failure is surfaced through the err convention: {:?}",
            tab.err
        );
        assert!(tab.is_editor_open(), "a failed save keeps the editor open");
    }

    #[test]
    fn clicking_row_opens_drawer_when_wide_and_modal_when_compact() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        tasks::add_with(
            &db,
            "Ship the release",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();

        // Wide (>= 820 px): clicking row opens right-side drawer.
        let wide = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let title_r = texts
            .iter()
            .find(|(s, _)| s == "Ship the release")
            .unwrap()
            .1;
        let (_, _) = run_tab(
            &ctx,
            wide,
            &mut tab,
            &db,
            today,
            None,
            click_events(title_r.center()),
        );
        assert!(tab.is_editor_open());
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let edit_hdr = texts.iter().find(|(s, _)| s == "Edit task").unwrap().1;
        assert!(
            edit_hdr.left() >= wide.width() - DRAWER_WIDTH - 10.0,
            "drawer header {edit_hdr:?} should sit inside right 300px drawer"
        );
        assert!(
            texts
                .iter()
                .any(|(s, r)| s == "Focus" && r.left() >= wide.width() - DRAWER_WIDTH),
            "the editor drawer carries its own kind switch"
        );

        // Compact (< 820 px): renders centered modal overlay.
        let compact = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 440.0));
        drop(run_tab(&ctx, compact, &mut tab, &db, today, None, vec![]));
        let (texts, _) = run_tab(&ctx, compact, &mut tab, &db, today, None, vec![]);
        let edit_hdr = texts.iter().find(|(s, _)| s == "Edit task").unwrap().1;
        assert!(
            edit_hdr.left() < compact.width() * 0.5,
            "modal header {edit_hdr:?} should sit inside centered modal"
        );
        assert!(texts.iter().any(|(s, _)| s == "Save"));
    }

    #[test]
    fn active_focus_pause_play_and_checkbox_emit_actions() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let t1 = tasks::add_with(
            &db,
            "Write docs",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        tasks::set_active(&db, Some(t1.id)).unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 560.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();

        let (texts, _) = run_tab(
            &ctx,
            screen,
            &mut tab,
            &db,
            today,
            Some((Some(t1.id), true)),
            vec![],
        );
        assert!(texts.iter().any(|(s, _)| s == "IN PROGRESS /"));
        let title_r = texts.iter().find(|(s, _)| s == "Write docs").unwrap().1;
        // Click right-side Pause button (row right - 18 px, row center y).
        let pause_pos = egui::pos2(screen.right() - 28.0, title_r.center().y);
        let (_, action) = run_tab(
            &ctx,
            screen,
            &mut tab,
            &db,
            today,
            Some((Some(t1.id), true)),
            click_events(pause_pos),
        );
        assert_eq!(action, Some(TasksAction::ToggleFocus(t1.id)));

        // Click left-side checkbox to mark task done.
        let check_pos = egui::pos2(24.0, title_r.center().y);
        let (_, action) = run_tab(
            &ctx,
            screen,
            &mut tab,
            &db,
            today,
            Some((Some(t1.id), true)),
            click_events(check_pos),
        );
        assert_eq!(
            action,
            Some(TasksAction::TaskToggledDone {
                task_id: t1.id,
                was_done: false,
                title: "Write docs".into(),
            })
        );
    }

    #[test]
    fn empty_submit_shows_inline_validation_error() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 560.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();

        let (texts, _) = run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]);
        let add_r = texts.iter().find(|(s, _)| s == "Add").unwrap().1;
        let (texts, _) = run_tab(
            &ctx,
            screen,
            &mut tab,
            &db,
            today,
            None,
            click_events(add_r.center()),
        );
        assert!(texts.iter().any(|(s, _)| s == EMPTY_TITLE_ERR));
        assert!(tasks::due_until(&db, today).unwrap().is_empty());
    }

    #[test]
    fn virtualized_history_displays_sessions_and_completed_tasks() {
        let today = tasks::today();
        let db = tasks::open_in_memory().unwrap();
        let t = tasks::add_with(
            &db,
            "Finish audit",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        let stamp = format!("{}T14:05:00", today);
        tasks::add_session(&db, Some(t.id), &stamp, &stamp, 1500, true).unwrap();
        tasks::set_done_on(&db, t.id, true, today).unwrap();

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 560.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        tab.view = View::History;

        let (texts, _) = run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]);
        assert!(texts.iter().any(|(s, _)| s == "14:05"));
        assert!(texts.iter().any(|(s, _)| s == "25 min"));
        assert!(texts.iter().any(|(s, _)| s == "Finish audit"));
    }

    #[test]
    fn a_fired_reminder_shows_its_fired_time_in_the_history_rows() {
        let today = tasks::today();
        let db = tasks::open_in_memory().unwrap();
        let t = tasks::add_with(
            &db,
            "Call back",
            "reminder",
            "",
            Some(today),
            Some(NaiveTime::from_hms_opt(9, 0, 0).unwrap()),
            None,
            None,
        )
        .unwrap();
        // it fired at 15:32, then was marked done
        db.execute(
            "UPDATE tasks SET reminded = 1, reminded_at = ?1 WHERE id = ?2",
            rusqlite::params![format!("{today}T15:32:00"), t.id],
        )
        .unwrap();
        tasks::set_done_on(&db, t.id, true, today).unwrap();

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 560.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        tab.view = View::History;

        let (texts, _) = run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]);
        assert!(
            texts.iter().any(|(s, _)| s == "· fired 15:32"),
            "the fired time shows next to the title: {texts:?}"
        );
    }

    /// Two tasks for the delete-confirmation tests: one with a logged session, one clean.
    fn seed_delete_fixture(db: &Connection, today: NaiveDate) -> (tasks::Task, tasks::Task) {
        let t_with = tasks::add_with(
            db, "With session", "pomodoro", "", Some(today), None, None, None,
        )
        .unwrap();
        tasks::add_session(
            db,
            Some(t_with.id),
            "2026-12-05T10:00:00",
            "2026-12-05T10:25:00",
            1500,
            true,
        )
        .unwrap();
        let t_clean = tasks::add_with(
            db, "No session", "pomodoro", "", Some(today), None, None, None,
        )
        .unwrap();
        (t_with, t_clean)
    }

    #[test]
    fn deleting_a_task_with_logged_sessions_asks_first() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let (t_with, _t_clean) = seed_delete_fixture(&db, today);

        let wide = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();

        tab.open(&t_with);
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let del_r = texts.iter().find(|(s, _)| s == "Delete").unwrap().1;
        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, click_events(del_r.center())));
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        assert!(tab.is_editor_open());
        assert!(texts.iter().any(|(s, _)| s == "Delete this task? Its focus time stays in your stats."));
        let confirm_r = texts.iter().find(|(s, _)| s == "Confirm Delete").unwrap().1;
        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, click_events(confirm_r.center())));
        assert!(!tab.is_editor_open());
        assert!(tasks::due_until(&db, today).unwrap().iter().all(|t| t.id != t_with.id));
    }

    #[test]
    fn deleting_a_sessionless_task_deletes_without_asking() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let (_t_with, t_clean) = seed_delete_fixture(&db, today);

        let wide = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();

        tab.open(&t_clean);
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let del_r = texts.iter().find(|(s, _)| s == "Delete").unwrap().1;
        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, click_events(del_r.center())));
        assert!(!tab.is_editor_open());
        assert!(tasks::due_until(&db, today).unwrap().iter().all(|t| t.id != t_clean.id));
    }

    #[test]
    fn virtualized_done_tab_renders_completed_tasks_and_reopens_on_check() {
        let today = tasks::today();
        let db = tasks::open_in_memory().unwrap();
        let t = tasks::add_with(
            &db,
            "Reviewed PR",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        tasks::set_done_on(&db, t.id, true, today).unwrap();

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 560.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        tab.view = View::Done;

        let (texts, _) = run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]);
        let title_r = texts.iter().find(|(s, _)| s == "Reviewed PR").unwrap().1;
        let check_pos = egui::pos2(24.0, title_r.center().y);
        let (_, action) = run_tab(
            &ctx,
            screen,
            &mut tab,
            &db,
            today,
            None,
            click_events(check_pos),
        );
        assert_eq!(
            action,
            Some(TasksAction::TaskToggledDone {
                task_id: t.id,
                was_done: true,
                title: "Reviewed PR".into(),
            })
        );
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
            reminded_at: None,
            rounds: None,
            break_secs: None,
            repeat: None,
        };
        tab.add_pick.month = Some((2026, 12));
        assert!(tab.escape());
        assert!(
            tab.add_pick.month.is_none(),
            "the add row's calendar closes first"
        );
        tab.open(&task);
        tab.draft.as_mut().unwrap().pick.month = Some((2026, 12));
        assert!(tab.escape());
        assert!(
            tab.draft.as_ref().is_some_and(|d| d.pick.month.is_none()),
            "calendar closed, dialog still open"
        );
        assert!(tab.escape());
        assert!(tab.draft.is_none(), "dialog closed");
        assert!(!tab.escape(), "nothing left to close");
    }

    #[test]
    fn the_composer_offers_rounds_and_break_steppers_for_timers_only() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(778.0, 568.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        tab.expanded = true;

        let (texts, _) = run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]);
        assert!(
            texts.iter().any(|(s, _)| s == "Rounds"),
            "timer composer shows Rounds"
        );
        assert!(
            texts.iter().any(|(s, _)| s == "Break"),
            "timer composer shows Break"
        );

        // reminders are alerts, not focus targets: no plan steppers
        tab.add_kind = "reminder".into();
        let (texts, _) = run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]);
        assert!(
            !texts.iter().any(|(s, _)| s == "Rounds"),
            "reminder composer hides Rounds"
        );
        assert!(
            !texts.iter().any(|(s, _)| s == "Break"),
            "reminder composer hides Break"
        );
    }

    #[test]
    fn the_composer_stores_touched_steppers_and_null_when_untouched() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(778.0, 568.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        tab.expanded = true;
        let find = |texts: &[(String, egui::Rect)], s: &str| {
            texts.iter().find(|(t, _)| t == s).map(|(_, r)| *r)
        };
        let row = |title: &str| {
            tasks::open_tasks(&db)
                .unwrap()
                .into_iter()
                .find(|r| r.title == title)
                .unwrap()
        };
        let click_add = |tab: &mut TasksTab, title: &str| {
            tab.add = title.into();
            let (texts, _) = run_tab(&ctx, screen, tab, &db, today, None, vec![]);
            let add_r = find(&texts, "Add").unwrap();
            drop(run_tab(
                &ctx,
                screen,
                tab,
                &db,
                today,
                None,
                click_events(add_r.center()),
            ));
        };

        // untouched steppers store NULL: the new task follows the global settings
        click_add(&mut tab, "Untouched");
        let added = row("Untouched");
        assert_eq!(
            (added.rounds, added.break_secs),
            (None, None),
            "untouched steppers store NULL"
        );

        // touching the Rounds stepper stores the explicit value
        tab.add = "Planned".into();
        let (texts, _) = run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]);
        let rounds_r = find(&texts, "Rounds").unwrap();
        let plus = texts
            .iter()
            .filter(|(s, r)| s == "+" && (r.center().y - rounds_r.center().y).abs() < 12.0)
            .map(|(_, r)| *r)
            .min_by(|a, b| a.left().total_cmp(&b.left()))
            .unwrap_or_else(|| panic!("Rounds stepper + not drawn"));
        drop(run_tab(
            &ctx,
            screen,
            &mut tab,
            &db,
            today,
            None,
            click_events(plus.center()),
        ));
        click_add(&mut tab, "Planned");
        let planned = row("Planned");
        assert_eq!(planned.rounds, Some(5), "global rounds 4, one click up");
        assert_eq!(
            planned.break_secs, None,
            "the break stepper stayed untouched"
        );
    }

    #[test]
    fn the_editor_saves_a_focus_plan() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let t = tasks::add_with(&db, "Ship the release", "pomodoro", "", Some(today), None, None, None)
            .unwrap();
        let wide = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        let row = |id: i64| {
            tasks::due_until(&db, today).unwrap().into_iter().find(|r| r.id == id).unwrap()
        };
        let open_editor = |tab: &mut TasksTab| {
            drop(run_tab(&ctx, wide, tab, &db, today, None, vec![]));
            let (texts, _) = run_tab(&ctx, wide, tab, &db, today, None, vec![]);
            let title_r = texts.iter().find(|(s, _)| s == "Ship the release").unwrap().1;
            drop(run_tab(&ctx, wide, tab, &db, today, None, click_events(title_r.center())));
        };

        // open the editor, click the Rounds stepper's +, save
        open_editor(&mut tab);
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let rounds_r = texts.iter().find(|(s, _)| s == "Rounds").unwrap().1;
        let plus = texts
            .iter()
            .filter(|(s, r)| s == "+" && (r.center().y - rounds_r.center().y).abs() < 12.0)
            .map(|(_, r)| *r)
            .max_by(|a, b| a.left().total_cmp(&b.left()))
            .unwrap_or_else(|| panic!("editor Rounds stepper + not drawn"));
        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, click_events(plus.center())));
        let save_r = texts.iter().find(|(s, _)| s == "Save").unwrap().1;
        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, click_events(save_r.center())));
        assert!(!tab.is_editor_open(), "save closes the editor");
        let saved = row(t.id);
        assert_eq!(saved.rounds, Some(5), "global rounds 4, one click up");
        assert_eq!(saved.break_secs, None, "untouched break stays NULL");
    }

    #[test]
    fn reopening_the_editor_keeps_an_untouched_focus_plan() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let t = tasks::add_with(&db, "Ship the release", "pomodoro", "", Some(today), None, None, None)
            .unwrap();
        let wide = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        let row = |id: i64| {
            tasks::due_until(&db, today).unwrap().into_iter().find(|r| r.id == id).unwrap()
        };
        let open_editor = |tab: &mut TasksTab| {
            drop(run_tab(&ctx, wide, tab, &db, today, None, vec![]));
            let (texts, _) = run_tab(&ctx, wide, tab, &db, today, None, vec![]);
            let title_r = texts.iter().find(|(s, _)| s == "Ship the release").unwrap().1;
            drop(run_tab(&ctx, wide, tab, &db, today, None, click_events(title_r.center())));
        };

        // first store an override: open, click the Rounds stepper's +, save
        open_editor(&mut tab);
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let rounds_r = texts.iter().find(|(s, _)| s == "Rounds").unwrap().1;
        let plus = texts
            .iter()
            .filter(|(s, r)| s == "+" && (r.center().y - rounds_r.center().y).abs() < 12.0)
            .map(|(_, r)| *r)
            .max_by(|a, b| a.left().total_cmp(&b.left()))
            .unwrap_or_else(|| panic!("editor Rounds stepper + not drawn"));
        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, click_events(plus.center())));
        let save_r = texts.iter().find(|(s, _)| s == "Save").unwrap().1;
        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, click_events(save_r.center())));

        // reopening shows the stored override, and saving without touching keeps it
        open_editor(&mut tab);
        assert_eq!(
            tab.draft.as_ref().unwrap().rounds,
            Some(5),
            "prefilled with the stored override"
        );
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let save_r = texts.iter().find(|(s, _)| s == "Save").unwrap().1;
        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, click_events(save_r.center())));
        let saved = row(t.id);
        assert_eq!(
            (saved.rounds, saved.break_secs),
            (Some(5), None),
            "untouched keeps the stored plan"
        );
    }

    #[test]
    fn the_date_button_toggles_its_own_calendar_open_and_closed() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        tasks::add_with(
            &db,
            "Ship the release",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        let wide = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        tab.expanded = true;

        // the undated add button reads "No date", the editor's (due today) reads
        // "today"; the drawer's own widgets sit right of the drawer's left edge
        let button_in = |texts: &[(String, egui::Rect)], label: &str| {
            texts
                .iter()
                .find(|(s, r)| {
                    s == label && (r.left() >= wide.width() - DRAWER_WIDTH) == (label == "today")
                })
                .unwrap_or_else(|| panic!("{label} date button not drawn"))
                .1
        };
        let click = |tab: &mut TasksTab, at: egui::Pos2| {
            drop(run_tab(&ctx, wide, tab, &db, today, None, click_events(at)));
        };

        drop(run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]));
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let title_r = texts
            .iter()
            .find(|(s, _)| s == "Ship the release")
            .unwrap()
            .1;
        click(&mut tab, title_r.center());
        let (texts, _) = run_tab(&ctx, wide, &mut tab, &db, today, None, vec![]);
        let add = button_in(&texts, "No date").center();
        let editor = button_in(&texts, "today").center();

        click(&mut tab, add);
        assert!(tab.add_pick.month.is_some(), "the click opens the calendar");

        // clicking the button that owns the open calendar closes it again
        click(&mut tab, add);
        assert!(tab.add_pick.month.is_none(), "a second click closes it");

        // opening again keeps it open past its own frame, then clicking the editor's
        // date button moves the popover: that click is an outside click for the add
        // row's calendar, and the editor's opens under its own button
        click(&mut tab, add);
        assert!(tab.add_pick.month.is_some());
        click(&mut tab, editor);
        assert!(
            tab.draft.as_ref().is_some_and(|d| d.pick.month.is_some()),
            "the editor's calendar opens"
        );
        assert!(
            tab.add_pick.month.is_none(),
            "the add row's was an outside click"
        );

        // a second click on the same button closes only the calendar it owns
        click(&mut tab, editor);
        assert!(
            tab.draft.as_ref().is_some_and(|d| d.pick.month.is_none()),
            "a second click closes the editor's calendar"
        );
    }

    #[test]
    fn zz_probe_texts() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(778.0, 568.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut tab = TasksTab::new();
        tab.expanded = true;
        tab.add = "Untouched".into();
        let (texts, _) = run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]);
        println!(
            "COMPOSER TEXTS: {:?}",
            texts.iter().map(|(s, _)| s.clone()).collect::<Vec<_>>()
        );

        let t =
            tasks::add_with(&db, "Ship", "pomodoro", "", Some(today), None, None, None).unwrap();
        let wide = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let ctx2 = egui::Context::default();
        crate::ui::apply_style(&ctx2);
        ctx2.style_mut(|s| s.animation_time = 0.0);
        let mut tab2 = TasksTab::new();
        tab2.open(&t);
        let (texts2, _) = run_tab(&ctx2, wide, &mut tab2, &db, today, None, vec![]);
        println!(
            "EDITOR TEXTS: {:?}",
            texts2.iter().map(|(s, _)| s.clone()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn capture_focus_and_blur_work_with_quick_capture_id() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let db = tasks::open_in_memory().unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(778.0, 568.0));
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);

        let mut tab = TasksTab::new();
        tab.view = View::Done;
        tab.request_capture_focus();
        assert_eq!(tab.view, View::Today);

        drop(run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]));
        drop(run_tab(&ctx, screen, &mut tab, &db, today, None, vec![]));
        assert!(ctx.memory(|m| m.has_focus(egui::Id::new("tasks-quick-capture"))));
        assert!(tab.blur_capture(&ctx));
        assert!(!ctx.memory(|m| m.has_focus(egui::Id::new("tasks-quick-capture"))));
        assert!(!tab.blur_capture(&ctx));
    }

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").unwrap()
    }

    #[test]
    fn a_new_reminder_defaults_to_an_hour_from_now_on_a_five_minute_mark() {
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let hm = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
        assert_eq!(
            default_reminder(dt("2026-12-05T14:37")),
            (d("2026-12-05"), hm(15, 40))
        );
        assert_eq!(
            default_reminder(dt("2026-12-05T14:35")),
            (d("2026-12-05"), hm(15, 35))
        );
        assert_eq!(
            default_reminder(dt("2026-12-05T23:58")),
            (d("2026-12-06"), hm(1, 0))
        );
    }

    #[test]
    fn hour_minute_and_am_pm_read_as_a_time() {
        let t = |h: &str, m: &str, pm: bool| {
            TimeInput {
                hour: h.into(),
                minute: m.into(),
                pm,
            }
            .value()
        };
        let hm = |h, m| NaiveTime::from_hms_opt(h, m, 0);
        assert_eq!(t("3", "30", true), hm(15, 30));
        assert_eq!(t("03", "05", false), hm(3, 5));
        assert_eq!(t("12", "00", false), hm(0, 0), "12 AM is midnight");
        assert_eq!(t("12", "15", true), hm(12, 15), "12 PM is noon");
        assert_eq!(t("9", "", false), hm(9, 0), "an empty minute is :00");
        assert_eq!(t(" 9 ", " 5 ", true), hm(21, 5));
        for (h, m) in [
            ("13", "00"),
            ("0", "00"),
            ("", "30"),
            ("9", "60"),
            ("x", "1"),
        ] {
            assert_eq!(t(h, m, false), None, "{h}:{m}");
        }
    }

    #[test]
    fn a_time_fills_the_three_fields() {
        let at = |h, m| TimeInput::from(NaiveTime::from_hms_opt(h, m, 0).unwrap());
        assert_eq!(
            at(15, 30),
            TimeInput {
                hour: "3".into(),
                minute: "30".into(),
                pm: true
            }
        );
        assert_eq!(
            at(0, 5),
            TimeInput {
                hour: "12".into(),
                minute: "05".into(),
                pm: false
            }
        );
        assert_eq!(
            at(12, 0),
            TimeInput {
                hour: "12".into(),
                minute: "00".into(),
                pm: true
            }
        );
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
        let t = NaiveTime::from_hms_opt(15, 30, 0);
        assert_eq!(
            chip_text(d("2026-12-05"), t, false, None, d("2026-12-05")),
            "today 15:30"
        );
        assert_eq!(
            chip_text(d("2026-12-09"), t, true, None, d("2026-12-05")),
            "Dec 9 15:30 · rang"
        );
        assert_eq!(
            chip_text(d("2026-12-09"), None, false, None, d("2026-12-05")),
            "Dec 9"
        );
        assert_eq!(
            chip_text(
                d("2026-12-09"),
                None,
                false,
                Some(Repeat::Weekly),
                d("2026-12-05")
            ),
            "Dec 9 · weekly"
        );
    }

    #[test]
    fn a_month_grid_counts_from_sunday() {
        assert_eq!(month_grid(2026, 12), Some((2, 31)));
        assert_eq!(month_grid(2027, 2), Some((1, 28)));
        assert_eq!(month_grid(2028, 2), Some((2, 29)));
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
