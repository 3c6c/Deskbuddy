//! The Stats tab: a year of finished tasks as a grid of day squares, GitHub style.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, Months, NaiveDate, NaiveTime};
use eframe::egui;
use rusqlite::Connection;

use super::tasks::{time_input, TimeInput};
use super::{card, eyebrow, icon, right_label, segmented, Icon};
use crate::tasks::{self, Counts, Task};

/// What the grid covers: a trailing window of months up to today, or one calendar year.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    LastMonths(u32),
    Year(i32),
}

impl View {
    fn range(self, today: NaiveDate) -> Range {
        let (first, last) = match self {
            View::LastMonths(n) => (today.checked_sub_months(Months::new(n)).unwrap_or(today - Duration::days(364)), today),
            View::Year(y) => (NaiveDate::from_ymd_opt(y, 1, 1).unwrap(), NaiveDate::from_ymd_opt(y, 12, 31).unwrap()),
        };
        Range { start: first - Duration::days(i64::from(first.weekday().num_days_from_monday())), first, last }
    }

    /// ‹: a trailing window → this year → the year before …
    fn back(self, today: NaiveDate) -> View {
        match self {
            View::LastMonths(_) => View::Year(today.year()),
            View::Year(y) => View::Year(y - 1),
        }
    }

    /// ›: … → this year → the trailing 12 months.
    fn forward(self, today: NaiveDate) -> Option<View> {
        match self {
            View::LastMonths(_) => None,
            View::Year(y) if y >= today.year() => Some(View::LastMonths(12)),
            View::Year(y) => Some(View::Year(y + 1)),
        }
    }

    fn year(self, today: NaiveDate) -> i32 {
        match self {
            View::LastMonths(_) => today.year() + 1,
            View::Year(y) => y,
        }
    }

    fn label(self) -> String {
        match self {
            View::LastMonths(n) => format!("Last {n} months"),
            View::Year(y) => y.to_string(),
        }
    }
}

/// The days shown, `first` to `last`; columns are weeks from the Monday `start`, rows
/// Monday to Sunday.
#[derive(Clone, Copy, Debug)]
struct Range {
    start: NaiveDate,
    first: NaiveDate,
    last: NaiveDate,
}

impl Range {
    fn columns(&self) -> usize {
        ((self.last - self.start).num_days() / 7 + 1) as usize
    }

    fn day(&self, col: usize, row: usize) -> Option<NaiveDate> {
        let day = self.start + Duration::days((col * 7 + row) as i64);
        (self.first..=self.last).contains(&day).then_some(day)
    }
}

/// Fixed thresholds, so a colour means the same in every year: 0, 1, 2, 3–4, 5+.
fn shade(done: i64) -> usize {
    match done {
        i64::MIN..=0 => 0,
        1 => 1,
        2 => 2,
        3 | 4 => 3,
        _ => 4,
    }
}

/// The Focus view's shades: 0, under 30 min, under 1 h, under 2 h, 2 h and more.
fn focus_shade(secs: i64) -> usize {
    match secs {
        i64::MIN..=0 => 0,
        1..=1799 => 1,
        1800..=3599 => 2,
        3600..=7199 => 3,
        _ => 4,
    }
}

/// Totals per weekday, Monday first, of the days from `first` to `last`.
fn weekday_totals(values: &BTreeMap<NaiveDate, i64>, first: NaiveDate, last: NaiveDate) -> [i64; 7] {
    let mut totals = [0; 7];
    for (d, n) in values.range(first..=last) {
        totals[d.weekday().num_days_from_monday() as usize] += n;
    }
    totals
}

/// (current, longest) runs of days with a finished task. Today not done yet doesn't
/// break the current one: it counts up to yesterday.
fn streaks(days: &BTreeMap<NaiveDate, i64>, today: NaiveDate) -> (i64, i64) {
    let mut day = if days.contains_key(&today) { today } else { today - Duration::days(1) };
    let mut current = 0;
    while days.contains_key(&day) {
        current += 1;
        day -= Duration::days(1);
    }
    let (mut longest, mut run, mut prev) = (0, 0, None);
    for &d in days.keys() {
        run = if prev == Some(d - Duration::days(1)) { run + 1 } else { 1 };
        longest = longest.max(run);
        prev = Some(d);
    }
    (current, longest)
}

fn plural(n: i64, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn hours(secs: i64) -> String {
    let m = secs / 60;
    if m < 60 { format!("{m} min") } else { format!("{} h {} m", m / 60, m % 60) }
}

/// The end-of-day notification's line.
pub fn recap_text(done: i64, focus_secs: i64, streak: i64, open: i64) -> String {
    let mut parts = vec![if done == 0 { "Nothing finished today".to_string() } else { format!("{} done", plural(done, "task")) }];
    if focus_secs > 0 {
        parts.push(format!("{} focus", hours(focus_secs)));
    }
    if streak > 0 {
        parts.push(format!("{streak}-day streak"));
    }
    parts.push(if open == 0 { "all clear".into() } else { format!("{open} still open") });
    parts.join(" · ")
}

/// Today's recap, from the database.
pub fn recap(db: &Connection, today: NaiveDate) -> rusqlite::Result<String> {
    let days = tasks::done_days(db)?;
    let done = days.get(&today).copied().unwrap_or(0);
    let (focus, _) = tasks::focus_between(db, today, today)?;
    Ok(recap_text(done, focus, streaks(&days, today).0, tasks::counts(db, today)?.open))
}

/// The recap's time setting, default 9 PM.
pub fn recap_time(db: &Connection) -> NaiveTime {
    tasks::get_setting(db, "recap_time")
        .and_then(|s| NaiveTime::parse_from_str(&s, "%H:%M").ok())
        .unwrap_or(NaiveTime::from_hms_opt(21, 0, 0).unwrap())
}

/// Everything the tab shows, read once per change rather than every frame.
struct Cache {
    /// (today, the connection's total changes, selected day): any write or a new day reloads.
    key: (NaiveDate, u64, NaiveDate),
    days: BTreeMap<NaiveDate, i64>,
    /// Focus seconds per day.
    focus: BTreeMap<NaiveDate, i64>,
    counts: Counts,
    week_focus: i64,
    day_tasks: Vec<Task>,
    day_focus: (i64, i64),
}

fn load(db: &Connection, today: NaiveDate, selected: NaiveDate, key: (NaiveDate, u64, NaiveDate)) -> rusqlite::Result<Cache> {
    let monday = today - Duration::days(i64::from(today.weekday().num_days_from_monday()));
    Ok(Cache {
        key,
        days: tasks::done_days(db)?,
        focus: tasks::focus_days(db)?,
        counts: tasks::counts(db, today)?,
        week_focus: tasks::focus_between(db, monday, today)?.0,
        day_tasks: tasks::done_on(db, selected)?,
        day_focus: tasks::focus_between(db, selected, selected)?,
    })
}

pub struct StatsTab {
    view: View,
    /// The grid shows focus time instead of tasks done.
    focus: bool,
    /// The day listed under the grid; None follows today.
    selected: Option<NaiveDate>,
    cache: Option<Cache>,
    /// The recap setting as shown: on, the time fields, and the time last saved.
    recap: Option<(bool, TimeInput, NaiveTime)>,
}

impl StatsTab {
    pub fn new() -> Self {
        // the grid opens on Tasks: the contribution-graph reading is the familiar one;
        // Focus is one switch away
        StatsTab { view: View::LastMonths(12), focus: false, selected: None, cache: None, recap: None }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, db: &Connection, today: NaiveDate) {
        let selected = self.selected.unwrap_or(today);
        let key = (today, db.total_changes(), selected);
        if self.cache.as_ref().map(|c| c.key) != Some(key) {
            match load(db, today, selected, key) {
                Ok(c) => self.cache = Some(c),
                Err(e) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("Couldn't read stats: {e}"));
                    return;
                }
            }
        }
        let Some(c) = self.cache.take() else { return };
        // the whole page scrolls: nothing is cut off when the window is tiled short
        egui::ScrollArea::vertical().id_salt("scroll-stats").auto_shrink([false, false]).show(ui, |ui| {
            self.header(ui, db, today);
        ui.add_space(12.0);
        self.tiles(ui, &c, today);
        ui.add_space(12.0);
        card(ui, |ui| {
            eyebrow(ui, "Activity");
            ui.add_space(4.0);
            self.grid(ui, &c, today, selected);
        });
        ui.add_space(12.0);
        let (range, focus) = (self.view.range(today), self.focus);
        let fill = |ui: &mut egui::Ui, add: &mut dyn FnMut(&mut egui::Ui)| {
            card(ui, |ui| {
                add(ui);
                ui.set_min_height(150.0);
            });
        };
        let mut day = |ui: &mut egui::Ui| details(ui, &c, today, selected);
        let mut week = |ui: &mut egui::Ui| weekdays(ui, if focus { &c.focus } else { &c.days }, range, focus);
        if ui.available_width() < 620.0 {
            // narrow: stack the two cards instead of squeezing them side by side
            fill(ui, &mut day);
            ui.add_space(12.0);
            fill(ui, &mut week);
        } else {
            ui.columns(2, |cols| {
                fill(&mut cols[0], &mut day);
                fill(&mut cols[1], &mut week);
            });
        }
        self.cache = Some(c);
        });
    }

    /// The date at title size, the recap setting anchored at the right. The setting is
    /// laid out left-to-right: in a right-to-left tail egui mirrors compound controls,
    /// so the time fields would read minute-first.
    fn header(&mut self, ui: &mut egui::Ui, db: &Connection, today: NaiveDate) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(today.format("%A, %B %-d").to_string()).size(18.0).strong());
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::hover());
            let width = 300.0_f32.min(rect.width());
            ui.allocate_new_ui(
                egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(egui::pos2(rect.right() - width, rect.top()), rect.right_bottom())),
                |ui| self.recap_setting(ui, db),
            );
        });
    }

    /// "Daily recap at 9 : 00 PM": a notification with the day's numbers.
    fn recap_setting(&mut self, ui: &mut egui::Ui, db: &Connection) {
        let (on, time, saved) = self.recap.get_or_insert_with(|| {
            let at = recap_time(db);
            (tasks::get_setting(db, "recap").as_deref() != Some("off"), TimeInput::from(at), at)
        });
        ui.horizontal(|ui| {
            if ui.checkbox(on, "Daily recap at").on_hover_text("A notification with the day's numbers").changed() {
                let _ = tasks::set_setting(db, "recap", if *on { "on" } else { "off" });
            }
            ui.add_enabled_ui(*on, |ui| time_input(ui, time));
        });
        if let Some(t) = time.value().filter(|t| t != saved) {
            if tasks::set_setting(db, "recap_time", &t.format("%H:%M").to_string()).is_ok() {
                *saved = t;
            }
        }
    }

    fn tiles(&self, ui: &mut egui::Ui, c: &Cache, today: NaiveDate) {
        let monday = today - Duration::days(i64::from(today.weekday().num_days_from_monday()));
        let week: i64 = c.days.range(monday..=today).map(|(_, n)| n).sum();
        let (streak, longest) = streaks(&c.days, today);
        let tiles = [
            ("Done this week", week.to_string()),
            ("Focus this week", hours(c.week_focus)),
            ("Streak", plural(streak, "day")),
            ("Longest streak", plural(longest, "day")),
        ];
        let tile = |ui: &mut egui::Ui, t: &(&str, String)| {
            card(ui, |ui| {
                eyebrow(ui, t.0);
                ui.add_space(2.0);
                ui.label(egui::RichText::new(&t.1).size(28.0).strong());
            });
        };
        if ui.available_width() >= 540.0 {
            ui.columns(4, |cols| for (ui, t) in cols.iter_mut().zip(&tiles) { tile(ui, t) });
        } else {
            // narrow: two rows of two, the numbers still hero-sized
            for pair in tiles.chunks(2) {
                ui.columns(2, |cols| for (ui, t) in cols.iter_mut().zip(pair) { tile(ui, t) });
            }
        }
    }

    fn grid(&mut self, ui: &mut egui::Ui, c: &Cache, today: NaiveDate, selected: NaiveDate) {
        let r = self.view.range(today);
        let (values, level): (&BTreeMap<NaiveDate, i64>, fn(i64) -> usize) =
            if self.focus { (&c.focus, focus_shade) } else { (&c.days, shade) };
        let in_range: i64 = values.range(r.first..=r.last).map(|(_, n)| n).sum();
        let first_day = c.days.keys().next().into_iter().chain(c.focus.keys().next()).min();
        let earliest = first_day.map_or(today.year(), |d| d.year()).min(today.year());
        ui.horizontal_wrapped(|ui| {
            let back = self.view.back(today);
            if ui.add_enabled(back.year(today) >= earliest, egui::Button::new("‹")).clicked() {
                self.view = back;
            }
            ui.add_sized([112.0, 20.0], egui::Label::new(egui::RichText::new(self.view.label()).strong()));
            let forward = self.view.forward(today);
            if ui.add_enabled(forward.is_some(), egui::Button::new("›")).clicked() {
                self.view = forward.unwrap_or(self.view);
            }
            ui.add_space(6.0);
            // quick windows, then one chip per earlier year that has any data
            let preset = |ui: &mut egui::Ui, label: &str, active: bool| -> bool {
                ui.add(egui::Button::new(egui::RichText::new(label).size(11.0)).selected(active).min_size(egui::vec2(0.0, 22.0)))
                    .clicked()
            };
            for (n, tag) in [(3_u32, "3M"), (6, "6M"), (12, "12M")] {
                if preset(ui, tag, self.view == View::LastMonths(n)) {
                    self.view = View::LastMonths(n);
                }
            }
            let first_year = c.days.keys().next().map(|d| d.year()).unwrap_or(today.year());
            for y in first_year..today.year() {
                if preset(ui, &y.to_string(), self.view == View::Year(y)) {
                    self.view = View::Year(y);
                }
            }
            ui.add_space(8.0);
            if let Some(i) = segmented(ui, &["Tasks", "Focus"], usize::from(self.focus)) {
                self.focus = i == 1;
            }
            let total = if self.focus { format!("{} focus", hours(in_range)) } else { format!("{} done", plural(in_range, "task")) };
            right_label(ui, &total, 14.0, ui.visuals().weak_text_color());
        });

        let accent = ui.visuals().selection.bg_fill;
        let base = ui.visuals().widgets.inactive.bg_fill;
        // filled steps read clearly on dark themes, while empty cells stay quiet so
        // activity pops
        let shades = [0.08, 0.5, 0.72, 0.88, 1.0].map(|t| base.lerp_to_gamma(accent, t));
        let weak = ui.visuals().text_color().gamma_multiply(0.75);
        let font = egui::FontId::proportional(11.0);

        let (label_w, month_h, cols) = (30.0, 16.0, r.columns());
        let pitch = ((ui.available_width() - label_w) / cols as f32).floor().min(18.0);
        let size = pitch - 3.0;
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), month_h + pitch * 7.0), egui::Sense::click());
        let painter = ui.painter_at(rect);
        let origin = rect.min + egui::vec2(label_w, month_h);
        for (row, name) in [(0, "Mon"), (2, "Wed"), (4, "Fri")] {
            let y = origin.y + row as f32 * pitch + size / 2.0;
            painter.text(egui::pos2(rect.min.x, y), egui::Align2::LEFT_CENTER, name, font.clone(), weak);
        }
        let mut last_label = f32::MIN;
        for col in 0..cols {
            let x = origin.x + col as f32 * pitch;
            // a month is labelled over the week its 1st falls in
            if let Some(first) = (0..7).filter_map(|row| r.day(col, row)).find(|d| d.day() == 1) {
                if x - last_label > 28.0 {
                    painter.text(egui::pos2(x, rect.min.y), egui::Align2::LEFT_TOP, first.format("%b"), font.clone(), weak);
                    last_label = x;
                }
            }
            for row in 0..7 {
                let Some(day) = r.day(col, row) else { continue };
                let cell = egui::Rect::from_min_size(egui::pos2(x, origin.y + row as f32 * pitch), egui::vec2(size, size));
                painter.rect_filled(cell, 2.0, shades[level(values.get(&day).copied().unwrap_or(0))]);
                if day == selected {
                    painter.rect_stroke(cell.expand(1.0), 2.0, egui::Stroke::new(1.5_f32, ui.visuals().text_color()));
                }
            }
        }
        let hovered = response.hover_pos().and_then(|p| {
            let v = p - origin;
            if v.x < 0.0 || v.y < 0.0 {
                return None;
            }
            let (col, row) = ((v.x / pitch) as usize, (v.y / pitch) as usize);
            (col < cols && row < 7).then(|| r.day(col, row)).flatten()
        });
        if let Some(day) = hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            let n = values.get(&day).copied().unwrap_or(0);
            let what = if self.focus { format!("{} focus", hours(n)) } else { format!("{} done", plural(n, "task")) };
            let text = format!("{} · {what}", day.format("%a, %b %-d %Y"));
            if response.on_hover_text_at_pointer(text).clicked() {
                self.selected = (day != today).then_some(day);
            }
        }

        ui.horizontal(|ui| {
            let k = c.counts;
            ui.label(egui::RichText::new(format!(
                "{} open · {} overdue · {} upcoming · {} done all-time",
                k.open,
                k.overdue,
                plural(k.reminders, "reminder"),
                k.done
            ))
            .small()
            .weak());
            // the legend, painted from the right edge: bare labels can't sit in a
            // right-to-left tail (egui 0.29 misplaces them)
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 20.0), egui::Sense::hover());
            let painter = ui.painter_at(rect);
            let small = egui::FontId::proportional(12.0);
            let gap = 8.0;
            let mut x = rect.right();
            let word = |text: &str, x: f32| {
                let g = painter.layout_no_wrap(text.to_owned(), small.clone(), weak);
                painter.text(egui::pos2(x, rect.center().y), egui::Align2::RIGHT_CENTER, text, small.clone(), weak);
                g.size().x
            };
            x -= word("more", x) + gap;
            for color in shades.iter().rev() {
                painter.rect_filled(egui::Rect::from_min_size(egui::pos2(x - size, rect.center().y - size / 2.0), egui::vec2(size, size)), 2.0, *color);
                x -= size + 4.0;
            }
            word("less", x);
        });
    }
}

/// Seven bars, Monday to Sunday: tasks done (or focus) on each weekday in the range.
fn weekdays(ui: &mut egui::Ui, values: &BTreeMap<NaiveDate, i64>, r: Range, focus: bool) {
    eyebrow(ui, if focus { "Focus by weekday" } else { "Done by weekday" });
    let totals = weekday_totals(values, r.first, r.last);
    let max = totals.iter().copied().max().unwrap_or(0).max(1);
    let (accent, base, weak) = (ui.visuals().selection.bg_fill, ui.visuals().widgets.inactive.bg_fill, ui.visuals().weak_text_color());
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 100.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let slot = rect.width() / 7.0;
    let bar_w = (slot - 10.0).min(28.0);
    let (top, bottom) = (rect.top() + 16.0, rect.bottom() - 18.0);
    for (i, (name, total)) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].into_iter().zip(totals).enumerate() {
        let x = rect.left() + slot * (i as f32 + 0.5);
        let h = ((bottom - top) * total as f32 / max as f32).max(2.0);
        let bar = egui::Rect::from_min_max(egui::pos2(x - bar_w / 2.0, bottom - h), egui::pos2(x + bar_w / 2.0, bottom));
        painter.rect_filled(bar, 3.0, if total > 0 { accent } else { base });
        let value = match (focus, total) {
            (true, s) if s >= 3600 => format!("{}h", s / 3600),
            (true, s) => format!("{}m", s / 60),
            (false, n) => n.to_string(),
        };
        painter.text(egui::pos2(x, bottom - h - 2.0), egui::Align2::CENTER_BOTTOM, value, egui::FontId::proportional(11.0), weak);
        painter.text(egui::pos2(x, rect.bottom() - 8.0), egui::Align2::CENTER_CENTER, name, egui::FontId::proportional(11.0), weak);
    }
}

/// The selected day's finished tasks and focus, under the grid.
fn details(ui: &mut egui::Ui, c: &Cache, today: NaiveDate, selected: NaiveDate) {
    let title = if selected == today { format!("Today · {}", selected.format("%A, %b %-d")) } else { selected.format("%A, %b %-d %Y").to_string() };
    eyebrow(ui, "This day");
    ui.label(egui::RichText::new(title).strong());
    let (secs, sessions) = c.day_focus;
    if c.day_tasks.is_empty() && secs == 0 {
        ui.label(egui::RichText::new("Nothing finished this day.").weak());
        return;
    }
    let check = ui.visuals().selection.bg_fill;
    egui::ScrollArea::vertical().max_height(110.0).auto_shrink([false, true]).show(ui, |ui| {
        for t in &c.day_tasks {
            ui.horizontal(|ui| {
                let (spot, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                icon(ui.painter(), spot.center(), Icon::Check, check, 1.0);
                ui.label(&t.title);
                let at = t.completed_at.as_deref().and_then(|s| s.get(11..19)).and_then(|s| NaiveTime::parse_from_str(s, "%H:%M:%S").ok());
                if let Some(at) = at {
                    right_label(ui, &at.format("%-I:%M %p").to_string(), 14.0, ui.visuals().weak_text_color());
                }
            });
        }
        if secs > 0 {
            ui.horizontal(|ui| {
                let (spot, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                icon(ui.painter(), spot.center(), Icon::Clock, check, 1.0);
                ui.label(format!("{} · {}", plural(sessions, "focus session"), hours(secs)));
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn the_recap_reads_as_one_line() {
        assert_eq!(recap_text(4, 6000, 5, 2), "4 tasks done · 1 h 40 m focus · 5-day streak · 2 still open");
        assert_eq!(recap_text(1, 0, 1, 0), "1 task done · 1-day streak · all clear");
        assert_eq!(recap_text(0, 1500, 0, 3), "Nothing finished today · 25 min focus · 3 still open");
    }

    #[test]
    fn focus_shades_step_at_half_an_hour_one_and_two() {
        let shades: Vec<usize> = [0, 60, 1799, 1800, 3599, 3600, 7199, 7200, 20000].into_iter().map(focus_shade).collect();
        assert_eq!(shades, [0, 1, 1, 2, 2, 3, 3, 4, 4]);
    }

    #[test]
    fn weekday_totals_add_up_monday_to_sunday_within_the_range() {
        // 2026-11-30 is a Monday
        let days: BTreeMap<NaiveDate, i64> =
            [("2026-11-30", 2), ("2026-12-07", 3), ("2026-12-06", 1), ("2026-11-01", 9)].iter().map(|(s, n)| (d(s), *n)).collect();
        assert_eq!(weekday_totals(&days, d("2026-11-30"), d("2026-12-07")), [5, 0, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn shades_have_fixed_thresholds() {
        let shades: Vec<usize> = (0..8).map(shade).collect();
        assert_eq!(shades, [0, 1, 2, 3, 3, 4, 4, 4]);
    }

    #[test]
    fn last_twelve_months_end_today_and_start_on_a_monday() {
        // 2026-12-05 is a Saturday; twelve calendar months back lands on the Friday
        let r = View::LastMonths(12).range(d("2026-12-05"));
        assert_eq!((r.first, r.last), (d("2025-12-05"), d("2026-12-05")));
        assert_eq!(r.start, d("2025-12-01"), "the Monday of the first week");
        assert_eq!(r.columns(), 53);
    }

    #[test]
    fn preset_windows_cover_their_months_and_are_labelled() {
        let today = d("2026-12-05");
        let r = View::LastMonths(3).range(today);
        assert_eq!(r.first, d("2026-09-05"));
        assert_eq!(r.start, d("2026-08-31"), "the Monday of the first week");
        assert_eq!(View::LastMonths(6).range(today).first, d("2026-06-05"));
        assert_eq!(View::LastMonths(12).label(), "Last 12 months");
        assert_eq!(View::LastMonths(3).label(), "Last 3 months");
        assert_eq!(View::LastMonths(6).label(), "Last 6 months");
    }

    #[test]
    fn a_year_view_covers_jan_to_dec() {
        let r = View::Year(2025).range(d("2026-12-05"));
        assert_eq!((r.first, r.last, r.start), (d("2025-01-01"), d("2025-12-31"), d("2024-12-30")));
        assert_eq!(r.columns(), 53);
    }

    #[test]
    fn cells_map_to_days_and_back() {
        let r = View::LastMonths(12).range(d("2026-12-05"));
        assert_eq!(r.day(0, 5), Some(d("2025-12-06")), "first day: column 0, Saturday row");
        assert_eq!(r.day(52, 5), Some(d("2026-12-05")));
        assert_eq!(r.day(0, 0), None, "before the range");
        assert_eq!(r.day(52, 6), None, "after today");
    }

    #[test]
    fn the_switcher_steps_through_years_and_back_to_the_trailing_window() {
        let today = d("2026-12-05");
        assert_eq!(View::LastMonths(12).back(today), View::Year(2026), "‹ from the 12-month view is this year");
        assert_eq!(View::Year(2026).back(today), View::Year(2025));
        assert_eq!(View::Year(2025).forward(today), Some(View::Year(2026)));
        assert_eq!(View::Year(2026).forward(today), Some(View::LastMonths(12)));
        assert_eq!(View::LastMonths(12).forward(today), None);
    }

    #[test]
    fn streaks_count_days_in_a_row() {
        let days: BTreeMap<NaiveDate, i64> =
            ["2026-11-20", "2026-11-21", "2026-11-22", "2026-12-03", "2026-12-04"].iter().map(|s| (d(s), 1)).collect();
        // nothing today yet: the streak still counts to yesterday
        assert_eq!(streaks(&days, d("2026-12-05")), (2, 3));
        assert_eq!(streaks(&days, d("2026-12-06")), (0, 3), "a missed day breaks it");
        assert_eq!(streaks(&BTreeMap::new(), d("2026-12-05")), (0, 0));
    }

    /// Every text drawn by a full pass of the tab, at `screen`.
    fn drawn(ctx: &egui::Context, screen: egui::Rect, stats: &mut StatsTab, db: &Connection, today: NaiveDate) -> Vec<(String, egui::Rect)> {
        let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| stats.show(ui, db, today));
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
    fn the_tab_stays_inside_the_window_at_both_sizes() {
        let today = d("2026-12-05");
        for size in [egui::vec2(778.0, 568.0), egui::vec2(1258.0, 833.0)] {
            // the fixed window's central area at 960×600 and at 1440×865
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let ctx = egui::Context::default();
            crate::ui::apply_style(&ctx);
            ctx.style_mut(|s| s.animation_time = 0.0);
            let db = tasks::open_in_memory().unwrap();
            let mut stats = StatsTab::new();
            // two passes: scroll areas and columns learn their sizes in the first
            drawn(&ctx, screen, &mut stats, &db, today);
            let texts = drawn(&ctx, screen, &mut stats, &db, today);
            assert!(!texts.is_empty(), "the tab drew nothing at {size:?}");
            for (text, r) in &texts {
                // horizontal overflow is always a bug; vertical is fine below the fold —
                // the page scrolls, and clipped shapes are allowed past the bottom edge
                assert!(
                    r.left() >= screen.left() && r.right() <= screen.right(),
                    "text {text:?} at {r:?} overflows {screen:?} horizontally at {size:?}"
                );
                if r.top() < screen.bottom() {
                    assert!(screen.contains_rect(*r), "text {text:?} at {r:?} pokes out of {screen:?} at {size:?}");
                }
            }
            // the four hero numbers came out (the streaks read "0 days" on an empty db)
            let count = texts.iter().filter(|(_, r)| r.height() > 24.0).count();
            assert!(count >= 4, "the four hero numbers are missing at {size:?}: {texts:?}");
        }
    }
}
