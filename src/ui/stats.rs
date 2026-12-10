//! Overview tab: daily briefing, read-only timer pill, 3-column telemetry strip,
//! customizable schedule timeline/sequence, open queue, and filtered activity heatmap.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, Months, NaiveDate, NaiveDateTime, NaiveTime};
use eframe::egui;
use rusqlite::Connection;

use super::pomodoro::clock;
use super::{focus_ring, fonts, icon, Icon, Palette};
use crate::pomodoro::{Phase, State};
use crate::tasks::{self, Session, Task};

const SCHEDULE_MODE_KEY: &str = "ui_schedule_mode";
const SCHEDULE_INDICATOR_KEY: &str = "ui_schedule_indicator";
const HEATMAP_METRIC_KEY: &str = "ui_heatmap_metric";
const HEATMAP_KIND_KEY: &str = "ui_heatmap_kind";
const FOCUS_GOAL_KEY: &str = "ui_focus_goal_sec";
const FOCUS_GOAL_DEFAULT: i64 = 7200;

/// Navigation actions emitted by the Overview tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverviewAction {
    OpenFocus,
    OpenTasks,
    /// "+1 round" on the timer card: one more round in the cycle under way.
    ExtendRound,
}

/// Display mode for the "Your schedule" section (`ui_schedule_mode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScheduleMode {
    #[default]
    Timeline,
    Sequence,
}

impl ScheduleMode {
    const ALL: [Self; 2] = [Self::Timeline, Self::Sequence];

    fn key(self) -> &'static str {
        match self {
            Self::Timeline => "timeline",
            Self::Sequence => "sequence",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "sequence" => Self::Sequence,
            _ => Self::Timeline,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Timeline => "Timeline",
            Self::Sequence => "Sequence",
        }
    }
}

/// Visual style for the `NOW` marker on the schedule timeline (`ui_schedule_indicator`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NowIndicatorStyle {
    #[default]
    Playhead,
    TimeLabel,
    Track,
    Elapsed,
}

impl NowIndicatorStyle {
    const ALL: [Self; 4] = [Self::Playhead, Self::TimeLabel, Self::Track, Self::Elapsed];

    fn key(self) -> &'static str {
        match self {
            Self::Playhead => "playhead",
            Self::TimeLabel => "time_label",
            Self::Track => "track",
            Self::Elapsed => "elapsed",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "time_label" => Self::TimeLabel,
            "track" => Self::Track,
            "elapsed" => Self::Elapsed,
            _ => Self::Playhead,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Playhead => "Playhead",
            Self::TimeLabel => "Time label",
            Self::Track => "Track",
            Self::Elapsed => "Elapsed",
        }
    }
}

/// Primary metric shown in the activity heatmap (`ui_heatmap_metric`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeatmapMetric {
    #[default]
    Tasks,
    Focus,
}

impl HeatmapMetric {
    const ALL: [Self; 2] = [Self::Tasks, Self::Focus];

    fn key(self) -> &'static str {
        match self {
            Self::Tasks => "tasks",
            Self::Focus => "focus",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "focus" => Self::Focus,
            _ => Self::Tasks,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Tasks => "Tasks",
            Self::Focus => "Focus",
        }
    }
}

/// Task kind filter applied to the activity heatmap (`ui_heatmap_kind`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeatmapKind {
    #[default]
    All,
    Pomodoro,
    Reminder,
}

impl HeatmapKind {
    const ALL: [Self; 3] = [Self::All, Self::Pomodoro, Self::Reminder];

    fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Pomodoro => "pomodoro",
            Self::Reminder => "reminder",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "pomodoro" => Self::Pomodoro,
            "reminder" => Self::Reminder,
            _ => Self::All,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Pomodoro => "Timer",
            Self::Reminder => "Reminder",
        }
    }
}

/// Immutable per-frame context passed into [`StatsTab::show`].
pub struct OverviewContext<'a> {
    pub db: &'a Connection,
    pub today: NaiveDate,
    pub now: NaiveDateTime,
    pub pomo_state: State,
    pub pomo_phase: Phase,
    pub pomo_remaining: std::time::Duration,
    pub pomo_total: std::time::Duration,
    pub pomo_round: u32,
    pub pomo_rounds: u32,
    /// A cycle is under way and below the rounds cap: the timer card offers "+1 round".
    pub pomo_extendable: bool,
    pub active_task_title: Option<&'a str>,
    pub active_phase_started_at: Option<(Phase, NaiveDateTime)>,
    pub buddy_mood_line: Option<&'a str>,
    pub data_epoch: u64,
    pub palette: &'a Palette,
}

/// What the grid covers: a trailing window of months up to today, or one calendar year.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    LastMonths(u32),
    Year(i32),
}

impl View {
    fn range(self, today: NaiveDate) -> Range {
        let (first, last) = match self {
            View::LastMonths(n) => (
                today
                    .checked_sub_months(Months::new(n))
                    .unwrap_or(today - Duration::days(364)),
                today,
            ),
            View::Year(y) => (
                NaiveDate::from_ymd_opt(y, 1, 1).unwrap_or(today),
                NaiveDate::from_ymd_opt(y, 12, 31).unwrap_or(today),
            ),
        };
        Range {
            start: first - Duration::days(i64::from(first.weekday().num_days_from_monday())),
            first,
            last,
        }
    }

    /// ‹: a trailing window → this year → the year before …
    #[cfg(test)]
    fn back(self, today: NaiveDate) -> View {
        match self {
            View::LastMonths(_) => View::Year(today.year()),
            View::Year(y) => View::Year(y - 1),
        }
    }

    /// ›: … → this year → the trailing 12 months.
    #[cfg(test)]
    fn forward(self, today: NaiveDate) -> Option<View> {
        match self {
            View::LastMonths(_) => None,
            View::Year(y) if y >= today.year() => Some(View::LastMonths(12)),
            View::Year(y) => Some(View::Year(y + 1)),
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
#[cfg(test)]
fn weekday_totals(
    values: &BTreeMap<NaiveDate, i64>,
    first: NaiveDate,
    last: NaiveDate,
) -> [i64; 7] {
    let mut totals = [0; 7];
    for (d, n) in values.range(first..=last) {
        totals[d.weekday().num_days_from_monday() as usize] += n;
    }
    totals
}

/// (current, longest) runs of days with a finished task. Today not done yet doesn't
/// break the current one: it counts up to yesterday.
fn streaks(days: &BTreeMap<NaiveDate, i64>, today: NaiveDate) -> (i64, i64) {
    let mut day = if days.contains_key(&today) {
        today
    } else {
        today - Duration::days(1)
    };
    let mut current = 0;
    while days.contains_key(&day) {
        current += 1;
        day -= Duration::days(1);
    }
    let (mut longest, mut run, mut prev) = (0, 0, None);
    for &d in days.keys() {
        run = if prev == Some(d - Duration::days(1)) {
            run + 1
        } else {
            1
        };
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
    if m < 60 {
        format!("{m} min")
    } else {
        format!("{} h {} m", m / 60, m % 60)
    }
}

/// The end-of-day notification's line.
pub fn recap_text(done: i64, focus_secs: i64, streak: i64, open: i64) -> String {
    let mut parts = vec![if done == 0 {
        "Nothing finished today".to_string()
    } else {
        format!("{} done", plural(done, "task"))
    }];
    if focus_secs > 0 {
        parts.push(format!("{} focus", hours(focus_secs)));
    }
    if streak > 0 {
        parts.push(format!("{streak}-day task streak"));
    }
    parts.push(if open == 0 {
        "all clear".into()
    } else {
        format!("{open} still open")
    });
    parts.join(" · ")
}

/// Today's recap, from the database.
pub fn recap(db: &Connection, today: NaiveDate) -> rusqlite::Result<String> {
    let days = tasks::done_days(db)?;
    let done = days.get(&today).copied().unwrap_or(0);
    let (focus, _) = tasks::focus_between(db, today, today)?;
    Ok(recap_text(
        done,
        focus,
        streaks(&days, today).0,
        tasks::counts(db, today)?.open,
    ))
}

/// The recap's time setting, default 9 PM.
pub fn recap_time(db: &Connection) -> NaiveTime {
    tasks::get_setting(db, "recap_time")
        .and_then(|s| NaiveTime::parse_from_str(&s, "%H:%M").ok())
        .unwrap_or_else(|| NaiveTime::from_hms_opt(21, 0, 0).unwrap_or(NaiveTime::MIN))
}

/// Pure helpers for the 3-column telemetry strip and briefing header.
pub mod telemetry_math {
    use std::collections::BTreeMap;

    use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Timelike, Weekday};

    use crate::pomodoro::{Phase, State};

    /// Computes how many discrete segments (`0..=segments`) are filled for `value / total`.
    #[must_use]
    pub fn segments_filled(value: i64, total: i64, segments: usize) -> usize {
        if value <= 0 || total <= 0 || segments == 0 {
            return 0;
        }
        if value >= total {
            return segments;
        }
        let segs = segments as i64;
        let rounded = (value.saturating_mul(segs) + total / 2) / total;
        rounded.clamp(0, segs) as usize
    }

    /// Returns 7 `(weekday_initial, active)` pairs ending on `today`.
    #[must_use]
    pub fn trailing_seven_day_dots(
        days: &BTreeMap<NaiveDate, i64>,
        today: NaiveDate,
    ) -> [(char, bool); 7] {
        let mut out = [('M', false); 7];
        for (idx, slot) in out.iter_mut().enumerate() {
            let d = today - Duration::days((6 - idx) as i64);
            let ch = match d.weekday() {
                Weekday::Mon => 'M',
                Weekday::Tue => 'T',
                Weekday::Wed => 'W',
                Weekday::Thu => 'T',
                Weekday::Fri => 'F',
                Weekday::Sat => 'S',
                Weekday::Sun => 'S',
            };
            *slot = (ch, days.get(&d).copied().unwrap_or(0) > 0);
        }
        out
    }

    /// Deterministic briefing heading for the current Pomodoro state and wall-clock hour.
    #[must_use]
    pub fn heading_for_state(state: State, phase: Phase, now: NaiveDateTime) -> &'static str {
        match (state, phase) {
            (State::Running, Phase::Focus) => "Locked in.",
            (State::Paused, _) => "Paused.",
            (State::Running, Phase::ShortBreak | Phase::LongBreak) => "Take a breath.",
            (State::Idle, _) => match now.time().hour() {
                0..=11 => "Good morning.",
                12..=17 => "Ready when you are.",
                _ => "Wrapping up.",
            },
        }
    }
}

/// Pure helpers for building, laying out, and scaling "Your schedule".
pub mod schedule_math {
    use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Timelike};

    use crate::pomodoro::{Phase, State};
    use crate::tasks::{Session, Task};

    /// Visual category for a schedule timeline/sequence item.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ScheduleBlockKind {
        CompletedSession,
        ActiveFocus,
        ActiveBreak,
        PausedTail,
        Reminder,
    }

    /// One laid-out block on today's schedule in wall-clock minutes since midnight.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ScheduleBlock {
        pub kind: ScheduleBlockKind,
        pub title: String,
        pub start_min: f32,
        pub end_min: f32,
        pub exact_min: f32,
        pub completed: bool,
        pub lane: usize,
    }

    /// Snapshot of an active/paused timer block for schedule layout.
    #[derive(Clone, Copy, Debug)]
    pub struct ActiveTimer<'a> {
        pub state: State,
        pub remaining: std::time::Duration,
        pub total: std::time::Duration,
        pub task_title: Option<&'a str>,
        pub started_at: Option<(Phase, NaiveDateTime)>,
    }

    /// Converts a wall-clock time to fractional minutes since midnight (`0.0..1440.0`).
    #[must_use]
    pub fn time_to_minutes(t: NaiveTime) -> f32 {
        t.hour() as f32 * 60.0 + t.minute() as f32 + t.second() as f32 / 60.0
    }

    fn parse_stamp(stamp: &str) -> Option<NaiveDateTime> {
        NaiveDateTime::parse_from_str(stamp, "%Y-%m-%dT%H:%M:%S")
            .or_else(|_| NaiveDateTime::parse_from_str(stamp, "%Y-%m-%dT%H:%M"))
            .ok()
    }

    /// Builds today's schedule blocks from logged sessions, active timer, and due reminders.
    #[must_use]
    pub fn build_schedule_blocks(
        today: NaiveDate,
        now: NaiveDateTime,
        today_sessions: &[Session],
        due_today: &[Task],
        active: Option<&ActiveTimer<'_>>,
    ) -> Vec<ScheduleBlock> {
        let mut blocks = Vec::new();
        push_session_blocks(&mut blocks, today, today_sessions);
        if let Some(timer) = active {
            push_active_blocks(&mut blocks, today, now, timer);
        }
        push_reminder_blocks(&mut blocks, today, due_today);
        assign_lanes(&mut blocks);
        blocks
    }

    fn push_session_blocks(
        blocks: &mut Vec<ScheduleBlock>,
        today: NaiveDate,
        sessions: &[Session],
    ) {
        for s in sessions {
            let Some(start_dt) = parse_stamp(&s.started_at) else {
                continue;
            };
            if start_dt.date() != today {
                continue;
            }
            let start_min = time_to_minutes(start_dt.time());
            let fallback_end = (start_min + s.seconds.max(0) as f32 / 60.0).min(1440.0);
            let end_min = parse_stamp(&s.ended_at)
                .filter(|end| end.date() == today && *end > start_dt)
                .map_or(fallback_end, |end| time_to_minutes(end.time()));
            blocks.push(ScheduleBlock {
                kind: ScheduleBlockKind::CompletedSession,
                title: s
                    .task_title
                    .clone()
                    .unwrap_or_else(|| "Focus session".to_owned()),
                start_min,
                end_min: end_min.max(start_min + 1.0).min(1440.0),
                exact_min: start_min,
                completed: s.completed,
                lane: 0,
            });
        }
    }

    fn push_active_blocks(
        blocks: &mut Vec<ScheduleBlock>,
        today: NaiveDate,
        now: NaiveDateTime,
        timer: &ActiveTimer<'_>,
    ) {
        if timer.state == State::Idle {
            return;
        }
        let Some((phase, started_dt)) = timer.started_at else {
            return;
        };
        let start_min = if started_dt.date() == today {
            time_to_minutes(started_dt.time())
        } else {
            0.0
        };
        let now_min = if now.date() == today {
            time_to_minutes(now.time())
        } else {
            start_min
        };
        let kind = match phase {
            Phase::Focus => ScheduleBlockKind::ActiveFocus,
            Phase::ShortBreak | Phase::LongBreak => ScheduleBlockKind::ActiveBreak,
        };
        let label = match phase {
            Phase::Focus => timer.task_title.unwrap_or("Focus").to_owned(),
            Phase::ShortBreak => "Short break".to_owned(),
            Phase::LongBreak => "Long break".to_owned(),
        };
        if timer.state == State::Running {
            let total_min = timer.total.as_secs_f32() / 60.0;
            blocks.push(ScheduleBlock {
                kind,
                title: label,
                start_min,
                end_min: (start_min + total_min).max(start_min + 1.0).min(1440.0),
                exact_min: start_min,
                completed: false,
                lane: 0,
            });
        } else {
            let split = now_min.max(start_min);
            let rem_min = timer.remaining.as_secs_f32() / 60.0;
            blocks.push(ScheduleBlock {
                kind,
                title: label.clone(),
                start_min,
                end_min: split.max(start_min + 1.0).min(1440.0),
                exact_min: start_min,
                completed: false,
                lane: 0,
            });
            blocks.push(ScheduleBlock {
                kind: ScheduleBlockKind::PausedTail,
                title: format!("{label} (paused)"),
                start_min: split,
                end_min: (split + rem_min).max(split + 1.0).min(1440.0),
                exact_min: split,
                completed: false,
                lane: 0,
            });
        }
    }

    fn push_reminder_blocks(blocks: &mut Vec<ScheduleBlock>, today: NaiveDate, due_today: &[Task]) {
        for t in due_today {
            if t.kind != "reminder" || t.due != Some(today) {
                continue;
            }
            let Some(rt) = t.remind_time else { continue };
            let exact = time_to_minutes(rt);
            blocks.push(ScheduleBlock {
                kind: ScheduleBlockKind::Reminder,
                title: t.title.clone(),
                start_min: (exact - 8.0).max(0.0),
                end_min: (exact + 8.0).min(1440.0),
                exact_min: exact,
                completed: false,
                lane: 0,
            });
        }
    }

    /// Assigns non-overlapping lanes greedily and returns the total lane count (`>= 1`).
    pub fn assign_lanes(blocks: &mut [ScheduleBlock]) -> usize {
        blocks.sort_by(|a, b| {
            a.start_min
                .total_cmp(&b.start_min)
                .then_with(|| a.end_min.total_cmp(&b.end_min))
        });
        let mut lane_ends: Vec<f32> = Vec::new();
        for block in blocks.iter_mut() {
            let chosen = lane_ends
                .iter()
                .position(|&end| end <= block.start_min + 0.05);
            let lane = match chosen {
                Some(idx) => {
                    lane_ends[idx] = block.end_min;
                    idx
                }
                None => {
                    let idx = lane_ends.len();
                    lane_ends.push(block.end_min);
                    idx
                }
            };
            block.lane = lane;
        }
        lane_ends.len().max(1)
    }

    /// Computes `(start_hour, end_hour)` (`0 <= start < end <= 24`) spanning all blocks and `now_min`.
    #[must_use]
    pub fn compute_window_hours(blocks: &[ScheduleBlock], now_min: f32) -> (u32, u32) {
        let mut min_m = now_min.clamp(0.0, 1440.0);
        let mut max_m = min_m;
        for b in blocks {
            min_m = min_m.min(b.start_min);
            max_m = max_m.max(b.end_min);
        }
        let mut start_h = ((min_m - 15.0) / 60.0).floor().clamp(0.0, 23.0) as u32;
        let mut end_h = ((max_m + 15.0) / 60.0).ceil().clamp(1.0, 24.0) as u32;
        if end_h <= start_h {
            end_h = (start_h + 1).min(24);
        }
        while end_h - start_h < 4 && (start_h > 0 || end_h < 24) {
            start_h = start_h.saturating_sub(1);
            if end_h - start_h < 4 && end_h < 24 {
                end_h += 1;
            }
        }
        (start_h, end_h)
    }
}

/// Pure helpers for filtering the activity heatmap by task kind and metric.
pub mod heatmap_math {
    use std::collections::BTreeMap;

    use chrono::{Datelike, NaiveDate};

    use super::{HeatmapKind, HeatmapMetric};
    use crate::tasks::Task;

    /// Counts completed tasks per day filtered by [`HeatmapKind`].
    #[must_use]
    pub fn filter_done_tasks_by_day(
        done_tasks: &[Task],
        kind: HeatmapKind,
    ) -> BTreeMap<NaiveDate, i64> {
        let mut map = BTreeMap::new();
        for t in done_tasks {
            let matches_kind = match kind {
                HeatmapKind::All => true,
                HeatmapKind::Pomodoro => t.kind == "pomodoro",
                HeatmapKind::Reminder => t.kind == "reminder",
            };
            if !matches_kind {
                continue;
            }
            let Some(date) = t
                .completed_at
                .as_deref()
                .and_then(|s| s.get(..10))
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            else {
                continue;
            };
            *map.entry(date).or_insert(0) += 1;
        }
        map
    }

    /// Computes per-day values for the active metric + kind combination. Both grids
    /// arrive already kind-filtered from the SQL queries
    /// ([`crate::tasks::done_days_filtered`] / [`crate::tasks::focus_days_filtered`]);
    /// Focus + Reminder stays empty because reminders do not host focus sessions.
    #[must_use]
    pub fn heatmap_values(
        metric: HeatmapMetric,
        kind: HeatmapKind,
        done_days: &BTreeMap<NaiveDate, i64>,
        focus_days: &BTreeMap<NaiveDate, i64>,
    ) -> BTreeMap<NaiveDate, i64> {
        match metric {
            HeatmapMetric::Tasks => done_days.clone(),
            HeatmapMetric::Focus => match kind {
                HeatmapKind::Reminder => BTreeMap::new(),
                HeatmapKind::All | HeatmapKind::Pomodoro => focus_days.clone(),
            },
        }
    }

    /// Returns selectable calendar years in descending order from `today.year()` to the earliest data.
    #[must_use]
    pub fn available_years(
        done_tasks: &[Task],
        focus_days: &BTreeMap<NaiveDate, i64>,
        today: NaiveDate,
    ) -> Vec<i32> {
        let mut min_y = today.year();
        for t in done_tasks {
            if let Some(d) = t
                .completed_at
                .as_deref()
                .and_then(|s| s.get(..10))
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            {
                min_y = min_y.min(d.year());
            }
        }
        if let Some(&first_focus) = focus_days.keys().next() {
            min_y = min_y.min(first_focus.year());
        }
        (min_y..=today.year()).rev().collect()
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct OverviewPrefs {
    schedule_mode: ScheduleMode,
    now_indicator: NowIndicatorStyle,
    heatmap_metric: HeatmapMetric,
    heatmap_kind: HeatmapKind,
}

impl OverviewPrefs {
    fn load(db: &Connection) -> Self {
        let get = |k: &str| tasks::get_setting(db, k).unwrap_or_default();
        Self {
            schedule_mode: ScheduleMode::from_key(&get(SCHEDULE_MODE_KEY)),
            now_indicator: NowIndicatorStyle::from_key(&get(SCHEDULE_INDICATOR_KEY)),
            heatmap_metric: HeatmapMetric::from_key(&get(HEATMAP_METRIC_KEY)),
            heatmap_kind: HeatmapKind::from_key(&get(HEATMAP_KIND_KEY)),
        }
    }
}

fn save_pref(db: &Connection, key: &str, value: &str) {
    if let Err(err) = tasks::set_setting(db, key, value) {
        eprintln!("desk-buddy: failed to save {key}: {err}");
    }
}

/// Everything the Overview tab shows, read once per
/// `(today, data_epoch, selected_day, heatmap_kind)`. The heatmap grids are stored
/// per kind from the filtered queries, so a kind switch re-reads instead of
/// showing another kind's data.
struct Cache {
    key: (NaiveDate, u64, NaiveDate, HeatmapKind),
    done_tasks: Vec<Task>,
    /// The grid's finished-tasks-per-day, filtered by the selected kind.
    grid_done_days: BTreeMap<NaiveDate, i64>,
    /// The grid's focus-seconds-per-day, filtered by the selected kind.
    grid_focus_days: BTreeMap<NaiveDate, i64>,
    /// Unfiltered focus days: the year switcher lists years with any data.
    focus_days: BTreeMap<NaiveDate, i64>,
    due_today: Vec<Task>,
    today_sessions: Vec<Session>,
    today_done_tasks: Vec<Task>,
    today_focus: (i64, i64),
    day_tasks: Vec<Task>,
    day_focus: (i64, i64),
    focus_goal_sec: i64,
}

fn load_cache(
    db: &Connection,
    today: NaiveDate,
    selected: NaiveDate,
    kind: HeatmapKind,
    key: (NaiveDate, u64, NaiveDate, HeatmapKind),
) -> rusqlite::Result<Cache> {
    let today_sessions = tasks::history(db, today)?
        .into_iter()
        .find(|d| d.date == today)
        .map(|d| d.sessions)
        .unwrap_or_default();
    let kind_str = match kind {
        HeatmapKind::All => None,
        HeatmapKind::Pomodoro => Some("pomodoro"),
        HeatmapKind::Reminder => Some("reminder"),
    };
    Ok(Cache {
        key,
        done_tasks: tasks::done(db)?,
        grid_done_days: tasks::done_days_filtered(db, kind_str)?,
        grid_focus_days: tasks::focus_days_filtered(db, kind_str)?,
        focus_days: tasks::focus_days(db)?,
        due_today: tasks::due_until(db, today)?,
        today_sessions,
        today_done_tasks: tasks::done_on(db, today)?,
        today_focus: tasks::focus_between(db, today, today)?,
        day_tasks: tasks::done_on(db, selected)?,
        day_focus: tasks::focus_between(db, selected, selected)?,
        focus_goal_sec: tasks::get_int(db, FOCUS_GOAL_KEY, FOCUS_GOAL_DEFAULT).clamp(1800, 28_800),
    })
}

/// Overview tab state: lazily loads preferences once and caches DB queries by `data_epoch`.
pub struct StatsTab {
    view: View,
    selected: Option<NaiveDate>,
    prefs: Option<OverviewPrefs>,
    cache: Option<Cache>,
}

impl Default for StatsTab {
    fn default() -> Self {
        Self::new()
    }
}

impl StatsTab {
    /// Creates a new Overview tab.
    #[must_use]
    pub fn new() -> Self {
        Self {
            view: View::LastMonths(12),
            selected: None,
            prefs: None,
            cache: None,
        }
    }

    /// Renders the 5-section read-only Overview tab and returns any navigation action.
    pub fn show(&mut self, ui: &mut egui::Ui, ctx: &OverviewContext<'_>) -> Option<OverviewAction> {
        let selected = self.selected.unwrap_or(ctx.today);
        let mut prefs = *self
            .prefs
            .get_or_insert_with(|| OverviewPrefs::load(ctx.db));
        let key = (ctx.today, ctx.data_epoch, selected, prefs.heatmap_kind);
        if self.cache.as_ref().map(|c| c.key) != Some(key) {
            match load_cache(ctx.db, ctx.today, selected, prefs.heatmap_kind, key) {
                Ok(c) => self.cache = Some(c),
                Err(e) => {
                    ui.label(
                        egui::RichText::new(format!("Couldn't read stats: {e}"))
                            .font(fonts::sans(500, 12.5))
                            .color(ctx.palette.red),
                    );
                    return None;
                }
            }
        }
        let c = self.cache.take()?;

        let mut action = None;
        egui::ScrollArea::vertical()
            .id_salt("scroll-overview")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::none()
                    .inner_margin(egui::Margin {
                        left: 0.0,
                        right: 8.0,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .show(ui, |ui| {
                        action = self.render_sections(ui, ctx, &c, selected, &mut prefs);
                    });
            });
        self.prefs = Some(prefs);
        self.cache = Some(c);
        action
    }

    fn render_sections(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &OverviewContext<'_>,
        c: &Cache,
        selected: NaiveDate,
        prefs: &mut OverviewPrefs,
    ) -> Option<OverviewAction> {
        let avail_w = ui.available_width();
        let compact = avail_w < 620.0;
        let wide = avail_w >= 900.0;
        let short = ui.ctx().screen_rect().height() <= 650.0;
        let gap_sm = if !wide && short { 6.0 } else { 10.0 };
        let gap_md = if !wide && short { 8.0 } else { 12.0 };
        let prev_y = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.0;

        let mut action = render_briefing_header(ui, ctx, c, compact);
        ui.add_space(gap_sm);
        render_telemetry_strip(ui, ctx, c, compact, wide);
        ui.add_space(gap_md);
        if wide {
            if let Some(a) = render_middle_split(ui, ctx, c, prefs, compact) {
                action = action.or(Some(a));
            }
        } else {
            if let Some(a) = render_schedule_section(ui, ctx, c, prefs, compact, false) {
                action = action.or(Some(a));
            }
            ui.add_space(gap_sm);
            if let Some(a) =
                render_open_queue(ui, ctx.today, &c.due_today, compact, false, ctx.palette)
            {
                action = action.or(Some(a));
            }
        }
        ui.add_space(gap_sm);
        render_heatmap_section(
            ui,
            ctx,
            c,
            selected,
            (&mut self.view, &mut self.selected, prefs),
        );
        ui.spacing_mut().item_spacing.y = prev_y;
        action
    }
}

fn render_middle_split(
    ui: &mut egui::Ui,
    ctx: &OverviewContext<'_>,
    c: &Cache,
    prefs: &mut OverviewPrefs,
    compact: bool,
) -> Option<OverviewAction> {
    let p = ctx.palette;
    let avail_w = ui.available_width();
    let left_w = (avail_w * 0.58).floor();
    let right_w = (avail_w - left_w - 20.0).max(200.0);
    let mut action = None;
    let mut divider_x = 0.0_f32;
    let resp = ui.allocate_ui_with_layout(
        egui::vec2(avail_w, 0.0),
        egui::Layout::left_to_right(egui::Align::Min),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let left_resp = ui.allocate_ui_with_layout(
                egui::vec2(left_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(left_w);
                    if let Some(a) = render_schedule_section(ui, ctx, c, prefs, compact, true) {
                        action = action.or(Some(a));
                    }
                },
            );
            divider_x = left_resp.response.rect.right() + 10.0;
            ui.add_space(20.0);
            ui.allocate_ui_with_layout(
                egui::vec2(right_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(right_w);
                    if let Some(a) =
                        render_open_queue(ui, ctx.today, &c.due_today, compact, true, p)
                    {
                        action = action.or(Some(a));
                    }
                },
            );
        },
    );
    let row_rect = resp.response.rect;
    ui.painter().vline(
        divider_x,
        row_rect.top()..=row_rect.bottom(),
        egui::Stroke::new(1.0_f32, p.border_subtle),
    );
    action
}

fn render_briefing_header(
    ui: &mut egui::Ui,
    ctx: &OverviewContext<'_>,
    c: &Cache,
    compact: bool,
) -> Option<OverviewAction> {
    let p = ctx.palette;
    let date_text = ctx.today.format("%A, %B %-d").to_string();
    let heading = telemetry_math::heading_for_state(ctx.pomo_state, ctx.pomo_phase, ctx.now);
    let subtext = briefing_subtext(ctx, c);
    let pill_w = 186.0_f32.min(ui.available_width());

    if ui.available_width() < 430.0 {
        render_briefing_left(ui, &date_text, heading, &subtext, compact, p);
        ui.add_space(8.0);
        return render_timer_pill(ui, ctx, pill_w);
    }

    let mut action = None;
    ui.horizontal(|ui| {
        let left_w = (ui.available_width() - pill_w - 12.0).max(160.0);
        ui.allocate_ui_with_layout(
            egui::vec2(left_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| render_briefing_left(ui, &date_text, heading, &subtext, compact, p),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            action = render_timer_pill(ui, ctx, pill_w);
        });
    });
    action
}

fn briefing_subtext(ctx: &OverviewContext<'_>, c: &Cache) -> String {
    if let Some(line) = ctx.buddy_mood_line.filter(|l| !l.trim().is_empty()) {
        return line.trim().to_owned();
    }
    match (ctx.pomo_state, ctx.pomo_phase) {
        (State::Running, Phase::Focus) => match ctx.active_task_title {
            Some(title) => format!("Focusing on {title}."),
            None => "Stay locked in — session in progress.".to_owned(),
        },
        (State::Running, Phase::ShortBreak | Phase::LongBreak) => {
            "Rest up — break in progress.".to_owned()
        }
        (State::Paused, _) => match ctx.active_task_title {
            Some(title) => format!("Paused on {title} — resume when ready."),
            None => "Paused — resume when ready.".to_owned(),
        },
        (State::Idle, _) => {
            let remaining = c.due_today.len() as i64;
            let sessions_today = c.today_focus.1;
            format!(
                "{} remaining · {} logged today.",
                plural(remaining, "task"),
                plural(sessions_today, "session"),
            )
        }
    }
}

fn render_briefing_left(
    ui: &mut egui::Ui,
    date_text: &str,
    heading: &str,
    subtext: &str,
    compact: bool,
    p: &Palette,
) {
    ui.label(
        egui::RichText::new(date_text)
            .font(fonts::sans(500, 12.0))
            .color(p.muted),
    );
    ui.add_space(2.0);
    let h_size = if compact { 22.0 } else { 26.0 };
    ui.label(
        egui::RichText::new(heading)
            .font(fonts::sans(700, h_size))
            .color(p.fg),
    );
    ui.add_space(2.0);
    ui.add(
        egui::Label::new(
            egui::RichText::new(subtext)
                .font(fonts::sans(400, 13.0))
                .color(p.text_secondary),
        )
        .truncate(),
    );
}

fn render_timer_pill(
    ui: &mut egui::Ui,
    ctx: &OverviewContext<'_>,
    width: f32,
) -> Option<OverviewAction> {
    let p = ctx.palette;
    let height = 56.0_f32;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let hovered = resp.hovered();
    let fill = if hovered { p.elevated } else { p.surface };
    let border = if hovered { p.accent } else { p.border };
    ui.painter()
        .rect(rect, 6.0, fill, egui::Stroke::new(1.0_f32, border));
    if resp.has_focus() {
        focus_ring(ui.painter(), rect, 6.0, p.accent);
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let kicker = if ctx.pomo_state == State::Idle {
        "TIMER · IDLE".to_owned()
    } else {
        format!("ACTIVE TIMER · {}/{}", ctx.pomo_round, ctx.pomo_rounds)
    };
    let time_col = match (ctx.pomo_state, ctx.pomo_phase) {
        (State::Running, Phase::Focus) => p.accent,
        (State::Running, Phase::ShortBreak | Phase::LongBreak) => p.green,
        _ => p.fg,
    };
    let left_x = rect.left() + 12.0;
    let kicker_galley = ui.painter().layout_job(fonts::kicker_job(&kicker, p.muted));
    ui.painter()
        .galley(egui::pos2(left_x, rect.top() + 9.0), kicker_galley, p.muted);
    ui.painter().text(
        egui::pos2(left_x, rect.bottom() - 10.0),
        egui::Align2::LEFT_BOTTOM,
        clock(ctx.pomo_remaining),
        fonts::mono(600, 18.0),
        time_col,
    );
    let icon_color = if hovered { p.fg } else { p.text_secondary };
    icon(
        ui.painter(),
        egui::pos2(rect.right() - 16.0, rect.center().y),
        Icon::ArrowUpRight,
        icon_color,
        0.85,
    );
    // on top of the card's own click area: the later widget wins the click
    let extend = ctx.pomo_extendable.then(|| {
        // on the clock's row, clear of the kicker above it
        let btn = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 72.0, rect.bottom() - 17.0),
            egui::vec2(70.0, 24.0),
        );
        ui.put(
            btn,
            egui::Button::new(egui::RichText::new("+1 round").font(fonts::sans(600, 12.0)).color(p.fg))
                .fill(p.elevated)
                .stroke(egui::Stroke::new(1.0_f32, p.border))
                .rounding(5.0),
        )
        .on_hover_text("One more round in this cycle; nothing starts by itself")
        .clicked()
    });
    if extend == Some(true) {
        return Some(OverviewAction::ExtendRound);
    }
    resp.on_hover_text("Open Focus tab")
        .clicked()
        .then_some(OverviewAction::OpenFocus)
}

fn render_telemetry_strip(
    ui: &mut egui::Ui,
    ctx: &OverviewContext<'_>,
    c: &Cache,
    compact: bool,
    wide: bool,
) {
    let p = ctx.palette;
    let done_today = c.today_done_tasks.len() as i64;
    let total_today = done_today + c.due_today.len() as i64;
    let done_days = heatmap_math::filter_done_tasks_by_day(&c.done_tasks, HeatmapKind::All);
    let (streak, longest) = streaks(&done_days, ctx.today);
    let dots = telemetry_math::trailing_seven_day_dots(&done_days, ctx.today);
    let digit_size = if compact {
        19.0
    } else if wide {
        24.0
    } else {
        22.0
    };

    let prev_gap = ui.spacing().item_spacing.x;
    ui.spacing_mut().item_spacing.x = if compact { 10.0 } else { 18.0 };
    ui.columns(3, |cols| {
        render_telemetry_bar_col(
            &mut cols[0],
            p,
            digit_size,
            TelemetryBar {
                kicker: "TASKS COMPLETED",
                value: &format!("{done_today:02}/{total_today:02}"),
                filled: telemetry_math::segments_filled(done_today, total_today, 5),
                total_segs: 5,
                caption: &format!("{} remaining", c.due_today.len()),
            },
        );
        render_telemetry_bar_col(
            &mut cols[1],
            p,
            digit_size,
            TelemetryBar {
                kicker: "FOCUSED TODAY",
                value: &hours(c.today_focus.0),
                filled: telemetry_math::segments_filled(c.today_focus.0, c.focus_goal_sec, 8),
                total_segs: 8,
                caption: &format!("{} sessions completed", c.today_focus.1),
            },
        );
        render_telemetry_streak_col(&mut cols[2], p, digit_size, streak, longest, &dots);
    });
    ui.spacing_mut().item_spacing.x = prev_gap;
}

struct TelemetryBar<'a> {
    kicker: &'a str,
    value: &'a str,
    filled: usize,
    total_segs: usize,
    caption: &'a str,
}

fn render_telemetry_bar_col(
    ui: &mut egui::Ui,
    p: &Palette,
    digit_size: f32,
    bar: TelemetryBar<'_>,
) {
    ui.label(fonts::kicker_job(bar.kicker, p.muted));
    ui.add_space(2.0);
    ui.label(
        egui::RichText::new(bar.value)
            .font(fonts::sans(700, digit_size))
            .color(p.fg),
    );
    ui.add_space(5.0);
    let bar_w = (ui.available_width() * 0.85).clamp(72.0, 280.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(bar_w, 6.0), egui::Sense::hover());
    let gap = 3.0_f32;
    let seg_w =
        ((rect.width() - gap * (bar.total_segs as f32 - 1.0)) / bar.total_segs as f32).max(2.0);
    for i in 0..bar.total_segs {
        let seg = egui::Rect::from_min_size(
            egui::pos2(rect.left() + i as f32 * (seg_w + gap), rect.top()),
            egui::vec2(seg_w, 5.0),
        );
        let col = if i < bar.filled { p.accent } else { p.border };
        ui.painter().rect_filled(seg, 2.0, col);
    }
    ui.add_space(5.0);
    ui.add(
        egui::Label::new(
            egui::RichText::new(bar.caption)
                .font(fonts::sans(400, 11.5))
                .color(p.muted),
        )
        .truncate(),
    );
}

fn render_telemetry_streak_col(
    ui: &mut egui::Ui,
    p: &Palette,
    digit_size: f32,
    streak: i64,
    longest: i64,
    dots: &[(char, bool); 7],
) {
    ui.label(fonts::kicker_job("TASK STREAK", p.muted));
    ui.add_space(2.0);
    ui.label(
        egui::RichText::new(format!("{streak:02} {}", if streak == 1 { "day" } else { "days" }))
            .font(fonts::sans(700, digit_size))
            .color(p.fg),
    );
    ui.add_space(3.0);
    let strip_w = (ui.available_width() * 0.82).clamp(80.0, 240.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(strip_w, 20.0), egui::Sense::hover());
    let step = rect.width() / 7.0;
    for (i, &(ch, active)) in dots.iter().enumerate() {
        let cx = rect.left() + step * (i as f32 + 0.5);
        ui.painter().text(
            egui::pos2(cx, rect.top() + 5.0),
            egui::Align2::CENTER_CENTER,
            ch.to_string(),
            fonts::mono(500, 9.5),
            p.muted,
        );
        let dot_c = egui::pos2(cx, rect.bottom() - 5.0);
        if active {
            ui.painter().circle_filled(dot_c, 3.5, p.accent);
        } else {
            ui.painter()
                .circle_stroke(dot_c, 3.2, egui::Stroke::new(1.2_f32, p.border));
        }
    }
    ui.add_space(2.0);
    ui.add(
        egui::Label::new(
            egui::RichText::new(format!("Personal best: {}", plural(longest, "day")))
                .font(fonts::sans(400, 11.5))
                .color(p.muted),
        )
        .truncate(),
    );
}

fn render_schedule_section(
    ui: &mut egui::Ui,
    ctx: &OverviewContext<'_>,
    c: &Cache,
    prefs: &mut OverviewPrefs,
    compact: bool,
    wide: bool,
) -> Option<OverviewAction> {
    let p = ctx.palette;
    render_schedule_header(ui, ctx, prefs, compact);
    ui.add_space(6.0);

    let active = schedule_math::ActiveTimer {
        state: ctx.pomo_state,
        remaining: ctx.pomo_remaining,
        total: ctx.pomo_total,
        task_title: ctx.active_task_title,
        started_at: ctx.active_phase_started_at,
    };
    let blocks = schedule_math::build_schedule_blocks(
        ctx.today,
        ctx.now,
        &c.today_sessions,
        &c.due_today,
        Some(&active),
    );
    if blocks.is_empty() {
        return render_empty_schedule_link(ui, p);
    }

    let now_min = schedule_math::time_to_minutes(ctx.now.time());
    match prefs.schedule_mode {
        ScheduleMode::Timeline => {
            render_schedule_timeline(ui, &blocks, now_min, prefs.now_indicator, p);
        }
        ScheduleMode::Sequence => {
            render_schedule_sequence(ui, &blocks, now_min, wide, p);
        }
    }
    None
}

fn pill_group_width<T>(ui: &egui::Ui, items: &[(T, &str)]) -> f32 {
    if items.is_empty() {
        return 0.0;
    }
    let pad_x = ui.spacing().button_padding.x * 2.0;
    let labels_w: f32 = items
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap(
                    (*label).to_owned(),
                    fonts::sans(600, 11.5),
                    egui::Color32::WHITE,
                )
                .size()
                .x
                + pad_x
        })
        .sum();
    let inner_gaps = 2.0 * items.len().saturating_sub(1) as f32;
    labels_w + inner_gaps + 4.0
}

fn render_schedule_controls(
    ui: &mut egui::Ui,
    ctx: &OverviewContext<'_>,
    prefs: &mut OverviewPrefs,
    ind_items: &[(NowIndicatorStyle, &str)],
    mode_items: &[(ScheduleMode, &str)],
) {
    let p = ctx.palette;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if prefs.schedule_mode == ScheduleMode::Timeline {
            if let Some(next) = render_pill_group(ui, p, ind_items, prefs.now_indicator) {
                prefs.now_indicator = next;
                save_pref(ctx.db, SCHEDULE_INDICATOR_KEY, next.key());
            }
        }
        if let Some(next) = render_pill_group(ui, p, mode_items, prefs.schedule_mode) {
            prefs.schedule_mode = next;
            save_pref(ctx.db, SCHEDULE_MODE_KEY, next.key());
        }
    });
}

fn render_schedule_header(
    ui: &mut egui::Ui,
    ctx: &OverviewContext<'_>,
    prefs: &mut OverviewPrefs,
    compact: bool,
) {
    let p = ctx.palette;
    let date_badge = ctx.today.format("%a / %d").to_string().to_uppercase();
    let mode_items: Vec<(ScheduleMode, &str)> =
        ScheduleMode::ALL.iter().map(|&m| (m, m.label())).collect();
    let ind_items: Vec<(NowIndicatorStyle, &str)> = NowIndicatorStyle::ALL
        .iter()
        .map(|&s| (s, s.label()))
        .collect();
    let mode_w = pill_group_width(ui, &mode_items);
    let ind_w = pill_group_width(ui, &ind_items);
    let controls_w = if prefs.schedule_mode == ScheduleMode::Timeline {
        ind_w + 6.0 + mode_w
    } else {
        mode_w
    };

    if compact || ui.available_width() < 680.0 {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Your schedule")
                    .font(fonts::sans(600, 15.0))
                    .color(p.fg),
            );
            ui.add_space(8.0);
            ui.label(fonts::kicker_job(&date_badge, p.muted));
            let gap = (ui.available_width() - mode_w).max(8.0);
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(gap);
            if let Some(next) = render_pill_group(ui, p, &mode_items, prefs.schedule_mode) {
                prefs.schedule_mode = next;
                save_pref(ctx.db, SCHEDULE_MODE_KEY, next.key());
            }
        });
        if prefs.schedule_mode == ScheduleMode::Timeline {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if let Some(next) = render_pill_group(ui, p, &ind_items, prefs.now_indicator) {
                    prefs.now_indicator = next;
                    save_pref(ctx.db, SCHEDULE_INDICATOR_KEY, next.key());
                }
            });
        }
        return;
    }

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Your schedule")
                .font(fonts::sans(600, 15.0))
                .color(p.fg),
        );
        ui.add_space(8.0);
        ui.label(fonts::kicker_job(&date_badge, p.muted));
        let gap = (ui.available_width() - controls_w).max(8.0);
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(gap);
        render_schedule_controls(ui, ctx, prefs, &ind_items, &mode_items);
    });
}

fn render_empty_schedule_link(ui: &mut egui::Ui, p: &Palette) -> Option<OverviewAction> {
    let resp = ui.add(
        egui::Button::new(
            egui::RichText::new("No timed blocks today · Open Focus ↗")
                .font(fonts::sans(500, 12.5))
                .color(p.muted),
        )
        .fill(egui::Color32::TRANSPARENT)
        .stroke(egui::Stroke::NONE)
        .rounding(4.0),
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.has_focus() {
        focus_ring(ui.painter(), resp.rect, 4.0, p.accent);
    }
    resp.clicked().then_some(OverviewAction::OpenFocus)
}

fn render_schedule_timeline(
    ui: &mut egui::Ui,
    blocks: &[schedule_math::ScheduleBlock],
    now_min: f32,
    indicator: NowIndicatorStyle,
    p: &Palette,
) {
    let (start_h, end_h) = schedule_math::compute_window_hours(blocks, now_min);
    let win_start = start_h as f32 * 60.0;
    let win_span = ((end_h - start_h) as f32 * 60.0).max(60.0);
    let lanes = blocks.iter().map(|b| b.lane + 1).max().unwrap_or(1);
    let header_h = 18.0_f32;
    let pad_v = 5.0_f32;
    let total_h = if lanes == 1 {
        62.0
    } else {
        (header_h + pad_v * 2.0 + lanes as f32 * 24.0).max(62.0)
    };
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, total_h), egui::Sense::hover());
    ui.painter()
        .rect(rect, 6.0, p.surface, egui::Stroke::new(1.0_f32, p.border));

    let track = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 8.0, rect.top() + header_h + pad_v),
        egui::pos2(rect.right() - 8.0, rect.bottom() - pad_v),
    );
    let lane_h = track.height() / lanes as f32;
    paint_timeline_ticks(ui.painter(), rect.top() + 3.0, track, start_h, end_h, p);
    let x_for = |min: f32| -> f32 {
        let frac = ((min - win_start) / win_span).clamp(0.0, 1.0);
        track.left() + frac * track.width()
    };

    if indicator == NowIndicatorStyle::Elapsed {
        let now_x = x_for(now_min);
        let elapsed_rect = egui::Rect::from_min_max(track.min, egui::pos2(now_x, track.bottom()));
        ui.painter()
            .rect_filled(elapsed_rect, 3.0, p.accent.gamma_multiply(0.10));
    }

    for b in blocks {
        paint_timeline_block(ui, b, track, lane_h, &x_for, p);
    }
    paint_now_indicator(ui.painter(), track, x_for(now_min), now_min, indicator, p);
}

fn paint_timeline_ticks(
    painter: &egui::Painter,
    label_y: f32,
    track: egui::Rect,
    start_h: u32,
    end_h: u32,
    p: &Palette,
) {
    let total_h = (end_h - start_h).max(1);
    let px_per_h = track.width() / total_h as f32;
    let step = if px_per_h >= 46.0 {
        1
    } else if px_per_h >= 23.0 {
        2
    } else {
        4
    };
    let win_start = start_h as f32 * 60.0;
    let win_span = total_h as f32 * 60.0;
    let mut h = start_h;
    while h <= end_h {
        let frac = ((h as f32 * 60.0 - win_start) / win_span).clamp(0.0, 1.0);
        let x = track.left() + frac * track.width();
        painter.line_segment(
            [egui::pos2(x, track.top()), egui::pos2(x, track.bottom())],
            egui::Stroke::new(1.0_f32, p.border_subtle),
        );
        let text = format!("{h:02}:00");
        let galley = painter.layout_no_wrap(text, fonts::mono(400, 10.0), p.muted);
        let lx = (x - galley.size().x * 0.5)
            .max(track.left())
            .min(track.right() - galley.size().x);
        painter.galley(egui::pos2(lx, label_y), galley, p.muted);
        h += step;
    }
}

fn paint_timeline_block(
    ui: &mut egui::Ui,
    b: &schedule_math::ScheduleBlock,
    track: egui::Rect,
    lane_h: f32,
    x_for: &dyn Fn(f32) -> f32,
    p: &Palette,
) {
    use schedule_math::ScheduleBlockKind;
    let top = track.top() + b.lane as f32 * lane_h + 2.0;
    let bottom = top + lane_h - 4.0;
    let x0 = x_for(b.start_min);
    let x1 = x_for(b.end_min).max(x0 + 4.0);
    let cell = egui::Rect::from_min_max(egui::pos2(x0, top), egui::pos2(x1, bottom));
    let (fill, stroke, text_col) = match b.kind {
        ScheduleBlockKind::CompletedSession => (p.elevated, p.border, p.text_secondary),
        ScheduleBlockKind::ActiveFocus => (p.surface.lerp_to_gamma(p.accent, 0.24), p.accent, p.fg),
        ScheduleBlockKind::ActiveBreak => (p.surface.lerp_to_gamma(p.green, 0.22), p.green, p.fg),
        ScheduleBlockKind::PausedTail => {
            (p.surface.lerp_to_gamma(p.muted, 0.12), p.border, p.muted)
        }
        ScheduleBlockKind::Reminder => (p.surface.lerp_to_gamma(p.blue, 0.22), p.blue, p.fg),
    };
    ui.painter()
        .rect(cell, 4.0, fill, egui::Stroke::new(1.0_f32, stroke));
    if b.kind == ScheduleBlockKind::Reminder {
        let ex = x_for(b.exact_min);
        ui.painter().line_segment(
            [egui::pos2(ex, track.top()), egui::pos2(ex, track.bottom())],
            egui::Stroke::new(1.5_f32, p.blue),
        );
    }
    if cell.width() >= 28.0 {
        let inner = cell.shrink(3.0);
        let text_x = cell.left() + 5.0;
        let max_w = (inner.right() - text_x).max(0.0);
        if max_w >= 8.0 {
            let mut job = egui::text::LayoutJob::simple_singleline(
                b.title.clone(),
                fonts::sans(500, 11.0),
                text_col,
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
            let galley = ui.painter().layout_job(job);
            let pos = egui::pos2(text_x, cell.center().y - galley.size().y * 0.5);
            ui.painter()
                .with_clip_rect(inner)
                .galley(pos, galley, text_col);
        }
    }
    let resp = ui.interact(
        cell,
        ui.id()
            .with(("sched-blk", b.lane, b.start_min.to_bits(), &b.title)),
        egui::Sense::hover(),
    );
    let tip = format!(
        "{} · {}",
        b.title,
        format_block_time(b.kind, b.start_min, b.end_min, b.exact_min)
    );
    resp.on_hover_text(tip);
}

fn format_block_time(
    kind: schedule_math::ScheduleBlockKind,
    start_min: f32,
    end_min: f32,
    exact_min: f32,
) -> String {
    let fmt = |m: f32| {
        let mins = m.round().clamp(0.0, 1439.0) as u32;
        format!("{:02}:{:02}", mins / 60, mins % 60)
    };
    if kind == schedule_math::ScheduleBlockKind::Reminder {
        fmt(exact_min)
    } else {
        format!("{}–{}", fmt(start_min), fmt(end_min))
    }
}

fn paint_now_indicator(
    painter: &egui::Painter,
    track: egui::Rect,
    now_x: f32,
    now_min: f32,
    style: NowIndicatorStyle,
    p: &Palette,
) {
    let x = now_x.clamp(track.left(), track.right());
    let stroke = egui::Stroke::new(1.5_f32, p.accent);
    match style {
        NowIndicatorStyle::Playhead => {
            painter.line_segment(
                [egui::pos2(x, track.top()), egui::pos2(x, track.bottom())],
                stroke,
            );
            let tri = vec![
                egui::pos2(x - 4.0, track.top() - 4.0),
                egui::pos2(x + 4.0, track.top() - 4.0),
                egui::pos2(x, track.top() + 2.0),
            ];
            painter.add(egui::Shape::convex_polygon(
                tri,
                p.accent,
                egui::Stroke::NONE,
            ));
        }
        NowIndicatorStyle::TimeLabel => {
            painter.line_segment(
                [egui::pos2(x, track.top()), egui::pos2(x, track.bottom())],
                stroke,
            );
            let mins = now_min.round().clamp(0.0, 1439.0) as u32;
            let text = format!("{:02}:{:02}", mins / 60, mins % 60);
            let galley = painter.layout_no_wrap(text, fonts::mono(600, 10.0), p.on_accent);
            let badge_w = galley.size().x + 8.0;
            let badge_x = (x - badge_w * 0.5)
                .clamp(track.left(), (track.right() - badge_w).max(track.left()));
            let badge = egui::Rect::from_min_size(
                egui::pos2(badge_x, track.top() - 14.0),
                egui::vec2(badge_w, 14.0),
            );
            painter.rect_filled(badge, 3.0, p.accent);
            painter.galley(
                egui::pos2(badge.left() + 4.0, badge.top() + 1.0),
                galley,
                p.on_accent,
            );
        }
        NowIndicatorStyle::Track => {
            painter.line_segment(
                [egui::pos2(x, track.top()), egui::pos2(x, track.bottom())],
                stroke,
            );
            let bar = egui::Rect::from_min_max(
                egui::pos2(track.left(), track.bottom() - 2.5),
                egui::pos2(x, track.bottom()),
            );
            painter.rect_filled(bar, 1.0, p.accent);
            painter.circle_filled(egui::pos2(x, track.bottom() - 1.25), 3.5, p.accent);
        }
        NowIndicatorStyle::Elapsed => {
            painter.line_segment(
                [egui::pos2(x, track.top()), egui::pos2(x, track.bottom())],
                stroke,
            );
        }
    }
}

struct SequencePill<'a> {
    width: f32,
    tag: &'a str,
    title: &'a str,
    time: String,
    color: egui::Color32,
}

fn render_schedule_sequence(
    ui: &mut egui::Ui,
    blocks: &[schedule_math::ScheduleBlock],
    now_min: f32,
    wide: bool,
    p: &Palette,
) {
    let max_h = if wide { 148.0 } else { 92.0 };
    egui::ScrollArea::vertical()
        .id_salt("seq-scroll")
        .max_height(max_h)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let row_avail = (ui.available_width() - 10.0).max(100.0);
            let pill_max_w = row_avail.min(280.0);
            let gap = 6.0_f32;
            let row_items =
                build_sequence_rows(ui, blocks, now_min, (row_avail, pill_max_w, gap), p);
            for (idx, row) in row_items.into_iter().enumerate() {
                if idx > 0 {
                    ui.add_space(6.0);
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for pill in row {
                        paint_sequence_pill(ui, &pill, p);
                    }
                });
            }
        });
}

fn build_sequence_rows<'a>(
    ui: &egui::Ui,
    blocks: &'a [schedule_math::ScheduleBlock],
    now_min: f32,
    layout: (f32, f32, f32),
    p: &Palette,
) -> Vec<Vec<SequencePill<'a>>> {
    use schedule_math::ScheduleBlockKind;
    let (row_avail, pill_max_w, gap) = layout;
    let mut saw_next = false;
    let mut row_items: Vec<Vec<SequencePill<'a>>> = vec![Vec::new()];
    let mut row_w = 0.0_f32;
    for b in blocks {
        if b.kind == ScheduleBlockKind::PausedTail {
            continue;
        }
        let (tag, color) = match b.kind {
            ScheduleBlockKind::CompletedSession => ("Completed ✓", p.green),
            ScheduleBlockKind::ActiveFocus | ScheduleBlockKind::ActiveBreak => {
                ("Active NOW", p.accent)
            }
            ScheduleBlockKind::Reminder if b.exact_min >= now_min && !saw_next => {
                saw_next = true;
                ("Next", p.blue)
            }
            ScheduleBlockKind::Reminder => ("Later", p.muted),
            ScheduleBlockKind::PausedTail => ("Paused", p.muted),
        };
        let time = format_block_time(b.kind, b.start_min, b.end_min, b.exact_min);
        let width = measure_sequence_pill(ui, tag, &b.title, &time, pill_max_w);
        let need = if row_items.last().is_some_and(Vec::is_empty) {
            width
        } else {
            row_w + gap + width
        };
        if need > row_avail && row_items.last().is_some_and(|r| !r.is_empty()) {
            row_items.push(Vec::new());
            row_w = width;
        } else {
            row_w = need;
        }
        if let Some(last) = row_items.last_mut() {
            last.push(SequencePill {
                width,
                tag,
                title: b.title.as_str(),
                time,
                color,
            });
        }
    }
    row_items
}

fn measure_sequence_pill(ui: &egui::Ui, tag: &str, title: &str, time: &str, max_w: f32) -> f32 {
    let painter = ui.painter();
    let tag_w = painter
        .layout_no_wrap(tag.to_owned(), fonts::mono(600, 10.5), egui::Color32::WHITE)
        .size()
        .x;
    let title_w = painter
        .layout_no_wrap(
            title.to_owned(),
            fonts::sans(500, 12.0),
            egui::Color32::WHITE,
        )
        .size()
        .x;
    let time_w = painter
        .layout_no_wrap(
            time.to_owned(),
            fonts::mono(400, 11.0),
            egui::Color32::WHITE,
        )
        .size()
        .x;
    (16.0 + tag_w + 6.0 + title_w + 6.0 + time_w).min(max_w)
}

fn paint_sequence_pill(ui: &mut egui::Ui, pill: &SequencePill<'_>, p: &Palette) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(pill.width, 26.0), egui::Sense::hover());
    ui.painter()
        .rect(rect, 5.0, p.surface, egui::Stroke::new(1.0_f32, p.border));
    let tag_g =
        ui.painter()
            .layout_no_wrap(pill.tag.to_owned(), fonts::mono(600, 10.5), pill.color);
    let time_g = ui
        .painter()
        .layout_no_wrap(pill.time.clone(), fonts::mono(400, 11.0), p.muted);
    let tag_x = rect.left() + 8.0;
    let time_x = (rect.right() - 8.0 - time_g.size().x).max(tag_x);
    let title_left = tag_x + tag_g.size().x + 6.0;
    let title_right = (time_x - 6.0).max(title_left);
    ui.painter().galley(
        egui::pos2(tag_x, rect.center().y - tag_g.size().y * 0.5),
        tag_g,
        pill.color,
    );
    ui.painter().galley(
        egui::pos2(time_x, rect.center().y - time_g.size().y * 0.5),
        time_g,
        p.muted,
    );
    if title_right > title_left + 4.0 {
        let clip = egui::Rect::from_min_max(
            egui::pos2(title_left, rect.top()),
            egui::pos2(title_right, rect.bottom()),
        );
        let clipped = ui.painter().with_clip_rect(clip);
        let tg = clipped.layout_no_wrap(pill.title.to_owned(), fonts::sans(500, 12.0), p.fg);
        clipped.galley(
            egui::pos2(title_left, rect.center().y - tg.size().y * 0.5),
            tg,
            p.fg,
        );
    }
    resp.on_hover_text(format!("{} · {} · {}", pill.tag, pill.title, pill.time));
}

fn render_open_queue(
    ui: &mut egui::Ui,
    today: NaiveDate,
    due_today: &[Task],
    compact: bool,
    wide: bool,
    p: &Palette,
) -> Option<OverviewAction> {
    let short = ui.ctx().screen_rect().height() <= 650.0;
    let limit = if short {
        2
    } else if wide {
        5
    } else if compact {
        3
    } else {
        4
    };
    let remaining = due_today.len().saturating_sub(limit);
    let link_text = if remaining > 0 {
        format!("+ {remaining} remaining in Tasks ↗")
    } else {
        "Open tasks ↗".to_owned()
    };

    let mut action = None;
    ui.horizontal(|ui| {
        ui.label(fonts::kicker_job(
            &format!("TODAY / {:02} OPEN", due_today.len()),
            p.muted,
        ));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let link = ui.add(
                egui::Button::new(
                    egui::RichText::new(link_text)
                        .font(fonts::sans(500, 12.0))
                        .color(p.accent),
                )
                .fill(egui::Color32::TRANSPARENT)
                .stroke(egui::Stroke::NONE)
                .rounding(4.0),
            );
            if link.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if link.has_focus() {
                focus_ring(ui.painter(), link.rect, 4.0, p.accent);
            }
            if link.clicked() {
                action = Some(OverviewAction::OpenTasks);
            }
        });
    });
    ui.add_space(4.0);
    if due_today.is_empty() {
        ui.label(
            egui::RichText::new("All clear for today.")
                .font(fonts::sans(400, 12.5))
                .color(p.muted),
        );
        return action;
    }
    for (idx, t) in due_today.iter().take(limit).enumerate() {
        if idx > 0 {
            let (div, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
            ui.painter().hline(
                div.left()..=div.right(),
                div.center().y,
                egui::Stroke::new(1.0_f32, p.border_subtle),
            );
        }
        render_queue_row(ui, today, t, short, p);
    }
    action
}

fn render_queue_row(ui: &mut egui::Ui, today: NaiveDate, t: &Task, short: bool, p: &Palette) {
    let w = ui.available_width();
    let row_h = if short { 28.0 } else { 34.0 };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::hover());
    let dot_col = if t.due.is_some_and(|d| d < today) {
        p.red
    } else if t.status == "active" {
        p.accent
    } else if t.kind == "reminder" {
        p.blue
    } else {
        p.muted
    };
    ui.painter()
        .circle_filled(egui::pos2(rect.left() + 6.0, rect.center().y), 3.5, dot_col);

    let stamp = queue_timestamp(today, t);
    let stamp_galley = ui
        .painter()
        .layout_no_wrap(stamp, fonts::mono(400, 11.5), p.muted);
    let stamp_w = stamp_galley.size().x;
    ui.painter().galley(
        egui::pos2(
            rect.right() - stamp_w - 2.0,
            rect.center().y - stamp_galley.size().y * 0.5,
        ),
        stamp_galley,
        p.muted,
    );

    let title_left = rect.left() + 18.0;
    let title_right = (rect.right() - stamp_w - 12.0).max(title_left + 20.0);
    let title_clip = egui::Rect::from_min_max(
        egui::pos2(title_left, rect.top()),
        egui::pos2(title_right, rect.bottom()),
    );
    let painter = ui.painter().with_clip_rect(title_clip);
    let title_galley = painter.layout(
        t.title.clone(),
        fonts::sans(500, 13.0),
        p.fg,
        (title_right - title_left).max(20.0),
    );
    painter.galley(
        egui::pos2(title_left, rect.center().y - title_galley.size().y * 0.5),
        title_galley,
        p.fg,
    );
}

fn queue_timestamp(today: NaiveDate, t: &Task) -> String {
    match t.due {
        Some(d) if d == today - Duration::days(1) => "Yesterday".to_owned(),
        Some(d) if d < today => d.format("%b %-d").to_string(),
        _ => match t.remind_time {
            Some(rt) => rt.format("%H:%M").to_string(),
            None => "Today".to_owned(),
        },
    }
}

fn render_heatmap_section(
    ui: &mut egui::Ui,
    ctx: &OverviewContext<'_>,
    c: &Cache,
    selected: NaiveDate,
    state: (&mut View, &mut Option<NaiveDate>, &mut OverviewPrefs),
) {
    let (view, selected_state, prefs) = state;
    let p = ctx.palette;
    let range = view.range(ctx.today);
    let values = heatmap_math::heatmap_values(
        prefs.heatmap_metric,
        prefs.heatmap_kind,
        &c.grid_done_days,
        &c.grid_focus_days,
    );
    let in_range: i64 = values.range(range.first..=range.last).map(|(_, n)| n).sum();
    let total_txt = match prefs.heatmap_metric {
        HeatmapMetric::Tasks => format!("{in_range}"),
        HeatmapMetric::Focus => hours(in_range).to_uppercase(),
    };

    let short = ui.ctx().screen_rect().height() <= 650.0;
    let row_gap = if short { 3.0 } else { 5.0 };
    render_heatmap_top_bar(ui, ctx.db, &total_txt, prefs, p);
    ui.add_space(row_gap);
    let years = heatmap_math::available_years(&c.done_tasks, &c.focus_days, ctx.today);
    render_heatmap_years(ui, view, &years, p);
    ui.add_space(row_gap);

    let level = match prefs.heatmap_metric {
        HeatmapMetric::Tasks => shade,
        HeatmapMetric::Focus => focus_shade,
    };
    let shades = [
        p.elevated,
        p.elevated.lerp_to_gamma(p.accent, 0.30),
        p.elevated.lerp_to_gamma(p.accent, 0.55),
        p.elevated.lerp_to_gamma(p.accent, 0.78),
        p.accent,
    ];
    let compact = ui.available_width() < 620.0;
    let pad = if compact || short { 10.0 } else { 14.0 };
    let grid = HeatmapGridSpec {
        today: ctx.today,
        range,
        values: &values,
        level,
        shades: &shades,
        selected,
        prefs,
        p,
    };
    let mut cell_size = 8.0_f32;
    egui::Frame::none()
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .rounding(6.0)
        .inner_margin(pad)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            cell_size = render_heatmap_grid(ui, &grid, selected_state);
        });
    ui.add_space(row_gap);
    render_heatmap_legend_and_inspect(ui, c, selected, cell_size, &shades, prefs, p);
}

fn render_heatmap_top_bar(
    ui: &mut egui::Ui,
    db: &Connection,
    total_txt: &str,
    prefs: &mut OverviewPrefs,
    p: &Palette,
) {
    let metric_items: Vec<(HeatmapMetric, &str)> =
        HeatmapMetric::ALL.iter().map(|&m| (m, m.label())).collect();
    let kind_items: Vec<(HeatmapKind, &str)> =
        HeatmapKind::ALL.iter().map(|&k| (k, k.label())).collect();

    if ui.available_width() < 620.0 {
        ui.label(fonts::kicker_job(
            &format!("ACTIVITY / {total_txt}"),
            p.muted,
        ));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
            if let Some(m) = render_pill_group(ui, p, &metric_items, prefs.heatmap_metric) {
                prefs.heatmap_metric = m;
                save_pref(db, HEATMAP_METRIC_KEY, m.key());
            }
            if let Some(k) = render_pill_group(ui, p, &kind_items, prefs.heatmap_kind) {
                prefs.heatmap_kind = k;
                save_pref(db, HEATMAP_KIND_KEY, k.key());
            }
        });
        return;
    }

    let metric_w = pill_group_width(ui, &metric_items);
    let kind_w = pill_group_width(ui, &kind_items);
    let controls_w = metric_w + 6.0 + kind_w;

    ui.horizontal(|ui| {
        ui.label(fonts::kicker_job(
            &format!("ACTIVITY / {total_txt}"),
            p.muted,
        ));
        let gap = (ui.available_width() - controls_w).max(8.0);
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(gap);
        ui.spacing_mut().item_spacing.x = 6.0;
        if let Some(m) = render_pill_group(ui, p, &metric_items, prefs.heatmap_metric) {
            prefs.heatmap_metric = m;
            save_pref(db, HEATMAP_METRIC_KEY, m.key());
        }
        if let Some(k) = render_pill_group(ui, p, &kind_items, prefs.heatmap_kind) {
            prefs.heatmap_kind = k;
            save_pref(db, HEATMAP_KIND_KEY, k.key());
        }
    });
}

fn render_heatmap_years(ui: &mut egui::Ui, view: &mut View, years: &[i32], p: &Palette) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        let mut opts: Vec<(View, String)> = vec![(View::LastMonths(12), "Last yr".to_owned())];
        for &y in years {
            opts.push((View::Year(y), y.to_string()));
        }
        for (target, label) in opts {
            let active = *view == target;
            if render_pill_btn(ui, p, &label, active) {
                *view = target;
            }
        }
    });
}

struct HeatmapGridSpec<'a> {
    today: NaiveDate,
    range: Range,
    values: &'a BTreeMap<NaiveDate, i64>,
    level: fn(i64) -> usize,
    shades: &'a [egui::Color32; 5],
    selected: NaiveDate,
    prefs: &'a OverviewPrefs,
    p: &'a Palette,
}

fn render_heatmap_grid(
    ui: &mut egui::Ui,
    grid: &HeatmapGridSpec<'_>,
    selected_state: &mut Option<NaiveDate>,
) -> f32 {
    let p = grid.p;
    let range = grid.range;
    let avail_w = ui.available_width();
    let label_w = if avail_w >= 820.0 { 30.0 } else { 24.0 };
    let month_h = 15.0_f32;
    let cols = range.columns().max(1);
    let avail_grid = (avail_w - label_w).max(100.0);
    let pitch = (avail_grid / cols as f32).clamp(6.0, 21.0);
    let gap = (pitch * 0.24).clamp(1.8, 4.0);
    let size = (pitch - gap).max(2.0);
    let total_w = label_w + cols as f32 * pitch;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(total_w, month_h + pitch * 7.0),
        egui::Sense::click(),
    );
    let painter = ui.painter_at(rect);
    let origin = rect.min + egui::vec2(label_w, month_h);

    paint_heatmap_weekday_labels(&painter, rect.min.x, origin.y, (pitch, size), p);

    let mut last_label = f32::MIN;
    for col in 0..cols {
        let x = origin.x + col as f32 * pitch;
        if let Some(first) = (0..7)
            .filter_map(|row| range.day(col, row))
            .find(|d| d.day() == 1)
        {
            if x - last_label > 26.0 && x + 22.0 <= rect.right() {
                painter.text(
                    egui::pos2(x, rect.min.y),
                    egui::Align2::LEFT_TOP,
                    first.format("%b").to_string(),
                    fonts::mono(500, 10.0),
                    p.text_secondary,
                );
                last_label = x;
            }
        }
        for row in 0..7 {
            let Some(day) = range.day(col, row) else {
                continue;
            };
            let cell = egui::Rect::from_min_size(
                egui::pos2(x, origin.y + row as f32 * pitch),
                egui::vec2(size, size),
            );
            let val = grid.values.get(&day).copied().unwrap_or(0);
            painter.rect_filled(cell, 2.0, grid.shades[(grid.level)(val)]);
            if day == grid.selected {
                painter.rect_stroke(cell.expand(1.0), 2.0, egui::Stroke::new(2.0_f32, p.fg));
            }
        }
    }

    handle_heatmap_hover(ui, &response, origin, (pitch, cols), grid, selected_state);
    size
}

fn paint_heatmap_weekday_labels(
    painter: &egui::Painter,
    left_x: f32,
    origin_y: f32,
    cell_dims: (f32, f32),
    p: &Palette,
) {
    const ALL_DAYS: [(usize, &str); 7] = [
        (0, "Mon"),
        (1, "Tue"),
        (2, "Wed"),
        (3, "Thu"),
        (4, "Fri"),
        (5, "Sat"),
        (6, "Sun"),
    ];
    const COMPACT_DAYS: [(usize, &str); 3] = [(0, "Mon"), (2, "Wed"), (4, "Fri")];
    let (pitch, size) = cell_dims;
    let labels: &[(usize, &str)] = if pitch >= 14.0 {
        &ALL_DAYS
    } else {
        &COMPACT_DAYS
    };
    let font = fonts::mono(400, if pitch >= 14.0 { 10.0 } else { 9.5 });
    for &(row, name) in labels {
        let y = origin_y + row as f32 * pitch + size * 0.5;
        painter.text(
            egui::pos2(left_x, y),
            egui::Align2::LEFT_CENTER,
            name,
            font.clone(),
            p.muted,
        );
    }
}

fn handle_heatmap_hover(
    ui: &mut egui::Ui,
    response: &egui::Response,
    origin: egui::Pos2,
    grid_dims: (f32, usize),
    grid: &HeatmapGridSpec<'_>,
    selected_state: &mut Option<NaiveDate>,
) {
    let (pitch, cols) = grid_dims;
    let hovered = response.hover_pos().and_then(|pos| {
        let v = pos - origin;
        if v.x < 0.0 || v.y < 0.0 {
            return None;
        }
        let (col, row) = ((v.x / pitch) as usize, (v.y / pitch) as usize);
        (col < cols && row < 7)
            .then(|| grid.range.day(col, row))
            .flatten()
    });
    if let Some(day) = hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        let n = grid.values.get(&day).copied().unwrap_or(0);
        let tip = if grid.prefs.heatmap_metric == HeatmapMetric::Focus
            && grid.prefs.heatmap_kind == HeatmapKind::Reminder
        {
            "Reminders do not host focus sessions".to_owned()
        } else {
            let what = match grid.prefs.heatmap_metric {
                HeatmapMetric::Focus => format!("{} focus", hours(n)),
                HeatmapMetric::Tasks => format!("{} done", plural(n, "task")),
            };
            format!("{} · {what}", day.format("%a, %b %-d %Y"))
        };
        if response.clone().on_hover_text_at_pointer(tip).clicked() {
            *selected_state = (day != grid.today).then_some(day);
        }
    }
}

fn render_heatmap_legend_and_inspect(
    ui: &mut egui::Ui,
    c: &Cache,
    selected: NaiveDate,
    cell_size: f32,
    shades: &[egui::Color32; 5],
    prefs: &OverviewPrefs,
    p: &Palette,
) {
    let focus_reminder =
        prefs.heatmap_metric == HeatmapMetric::Focus && prefs.heatmap_kind == HeatmapKind::Reminder;
    let inspect = format_inspect_summary(selected, &c.day_tasks, c.day_focus);

    if ui.available_width() < 560.0 {
        paint_inspect_text(ui, &inspect, focus_reminder, p);
        ui.add_space(4.0);
        paint_legend_row(ui, cell_size, shades, p);
        return;
    }

    let legend_w = legend_row_width(ui, cell_size, p);
    ui.horizontal(|ui| {
        let left_max = (ui.available_width() - legend_w - 12.0).max(120.0);
        ui.allocate_ui_with_layout(
            egui::vec2(left_max, 16.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| paint_inspect_text(ui, &inspect, focus_reminder, p),
        );
        let gap = (ui.available_width() - legend_w).max(0.0);
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(gap);
        paint_legend_row(ui, cell_size, shades, p);
    });
}

fn paint_inspect_text(ui: &mut egui::Ui, inspect: &str, focus_reminder: bool, p: &Palette) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(inspect)
                .font(fonts::sans(400, 12.0))
                .color(p.text_secondary),
        )
        .truncate(),
    );
    if focus_reminder {
        ui.label(
            egui::RichText::new("Reminders do not host focus sessions")
                .font(fonts::sans(400, 11.5))
                .color(p.muted),
        );
    }
}

fn legend_row_width(ui: &egui::Ui, cell_size: f32, p: &Palette) -> f32 {
    let sq = cell_size.clamp(7.0, 9.0);
    let font = fonts::mono(400, 10.5);
    let less_w = ui
        .painter()
        .layout_no_wrap("Less".to_owned(), font.clone(), p.muted)
        .size()
        .x;
    let more_w = ui
        .painter()
        .layout_no_wrap("More".to_owned(), font, p.muted)
        .size()
        .x;
    less_w + more_w + 5.0 * sq + 4.0 * 3.0 + 12.0
}

fn format_inspect_summary(day: NaiveDate, day_tasks: &[Task], day_focus: (i64, i64)) -> String {
    let date_lbl = day.format("%b %-d").to_string();
    let (secs, sessions) = day_focus;
    if day_tasks.is_empty() && secs == 0 {
        return format!("{date_lbl} · 0 activities logged");
    }
    let mut parts = vec![date_lbl];
    if !day_tasks.is_empty() {
        parts.push(format!("{} done", plural(day_tasks.len() as i64, "task")));
    }
    if secs > 0 {
        parts.push(format!("{} ({})", hours(secs), plural(sessions, "session")));
    }
    parts.join(" · ")
}

fn paint_legend_row(ui: &mut egui::Ui, cell_size: f32, shades: &[egui::Color32; 5], p: &Palette) {
    let sq = cell_size.clamp(7.0, 9.0);
    let font = fonts::mono(400, 10.5);
    let less_w = ui
        .painter()
        .layout_no_wrap("Less".to_owned(), font.clone(), p.muted)
        .size()
        .x;
    let more_w = ui
        .painter()
        .layout_no_wrap("More".to_owned(), font.clone(), p.muted)
        .size()
        .x;
    let total_w = less_w + more_w + 5.0 * sq + 4.0 * 3.0 + 12.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total_w, 16.0), egui::Sense::hover());
    let mut x = rect.left();
    ui.painter().text(
        egui::pos2(x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        "Less",
        font.clone(),
        p.muted,
    );
    x += less_w + 6.0;
    for &col in shades {
        let cell = egui::Rect::from_min_size(
            egui::pos2(x, rect.center().y - sq * 0.5),
            egui::vec2(sq, sq),
        );
        ui.painter().rect_filled(cell, 2.0, col);
        x += sq + 3.0;
    }
    x += 3.0;
    ui.painter().text(
        egui::pos2(x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        "More",
        font,
        p.muted,
    );
}

fn render_pill_group<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    p: &Palette,
    items: &[(T, &str)],
    current: T,
) -> Option<T> {
    let mut clicked = None;
    egui::Frame::none()
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .rounding(5.0)
        .inner_margin(2.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for &(val, label) in items {
                    if render_pill_btn(ui, p, label, val == current) && val != current {
                        clicked = Some(val);
                    }
                }
            });
        });
    clicked
}

fn render_pill_btn(ui: &mut egui::Ui, p: &Palette, label: &str, selected: bool) -> bool {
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
            egui::RichText::new(label)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::themes::{preset, ThemeId};
    use chrono::NaiveDate;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").unwrap()
    }

    #[test]
    fn the_recap_reads_as_one_line() {
        assert_eq!(
            recap_text(4, 6000, 5, 2),
            "4 tasks done · 1 h 40 m focus · 5-day task streak · 2 still open"
        );
        assert_eq!(
            recap_text(1, 0, 1, 0),
            "1 task done · 1-day task streak · all clear"
        );
        assert_eq!(
            recap_text(0, 1500, 0, 3),
            "Nothing finished today · 25 min focus · 3 still open"
        );
    }

    #[test]
    fn focus_shades_step_at_half_an_hour_one_and_two() {
        let shades: Vec<usize> = [0, 60, 1799, 1800, 3599, 3600, 7199, 7200, 20000]
            .into_iter()
            .map(focus_shade)
            .collect();
        assert_eq!(shades, [0, 1, 1, 2, 2, 3, 3, 4, 4]);
    }

    #[test]
    fn weekday_totals_add_up_monday_to_sunday_within_the_range() {
        let days: BTreeMap<NaiveDate, i64> = [
            ("2026-11-30", 2),
            ("2026-12-07", 3),
            ("2026-12-06", 1),
            ("2026-11-01", 9),
        ]
        .iter()
        .map(|(s, n)| (d(s), *n))
        .collect();
        assert_eq!(
            weekday_totals(&days, d("2026-11-30"), d("2026-12-07")),
            [5, 0, 0, 0, 0, 0, 1]
        );
    }

    #[test]
    fn shades_have_fixed_thresholds() {
        let shades: Vec<usize> = (0..8).map(shade).collect();
        assert_eq!(shades, [0, 1, 2, 3, 3, 4, 4, 4]);
    }

    #[test]
    fn last_twelve_months_end_today_and_start_on_a_monday() {
        let r = View::LastMonths(12).range(d("2026-12-05"));
        assert_eq!((r.first, r.last), (d("2025-12-05"), d("2026-12-05")));
        assert_eq!(r.start, d("2025-12-01"), "the Monday of the first week");
        assert_eq!(r.columns(), 53);
    }

    #[test]
    fn preset_windows_cover_their_months() {
        let today = d("2026-12-05");
        let r = View::LastMonths(3).range(today);
        assert_eq!(r.first, d("2026-09-05"));
        assert_eq!(r.start, d("2026-08-31"), "the Monday of the first week");
        assert_eq!(View::LastMonths(6).range(today).first, d("2026-06-05"));
    }

    #[test]
    fn a_year_view_covers_jan_to_dec() {
        let r = View::Year(2025).range(d("2026-12-05"));
        assert_eq!(
            (r.first, r.last, r.start),
            (d("2025-01-01"), d("2025-12-31"), d("2024-12-30"))
        );
        assert_eq!(r.columns(), 53);
    }

    #[test]
    fn cells_map_to_days_and_back() {
        let r = View::LastMonths(12).range(d("2026-12-05"));
        assert_eq!(r.day(0, 5), Some(d("2025-12-06")));
        assert_eq!(r.day(52, 5), Some(d("2026-12-05")));
        assert_eq!(r.day(0, 0), None, "before the range");
        assert_eq!(r.day(52, 6), None, "after today");
    }

    #[test]
    fn the_switcher_steps_through_years_and_back_to_the_trailing_window() {
        let today = d("2026-12-05");
        assert_eq!(View::LastMonths(12).back(today), View::Year(2026));
        assert_eq!(View::Year(2026).back(today), View::Year(2025));
        assert_eq!(View::Year(2025).forward(today), Some(View::Year(2026)));
        assert_eq!(View::Year(2026).forward(today), Some(View::LastMonths(12)));
        assert_eq!(View::LastMonths(12).forward(today), None);
    }

    #[test]
    fn streaks_count_days_in_a_row() {
        let days: BTreeMap<NaiveDate, i64> = [
            "2026-11-20",
            "2026-11-21",
            "2026-11-22",
            "2026-12-03",
            "2026-12-04",
        ]
        .iter()
        .map(|s| (d(s), 1))
        .collect();
        assert_eq!(streaks(&days, d("2026-12-05")), (2, 3));
        assert_eq!(streaks(&days, d("2026-12-06")), (0, 3));
        assert_eq!(streaks(&BTreeMap::new(), d("2026-12-05")), (0, 0));
    }

    #[test]
    fn telemetry_math_is_consistent_and_safe_at_zero() {
        use telemetry_math::{heading_for_state, segments_filled, trailing_seven_day_dots};

        assert_eq!(segments_filled(0, 0, 5), 0);
        assert_eq!(segments_filled(3, 0, 5), 0);
        assert_eq!(segments_filled(0, 5, 5), 0);
        assert_eq!(segments_filled(5, 5, 5), 5);
        assert_eq!(segments_filled(9, 5, 5), 5);
        assert_eq!(segments_filled(3600, 7200, 8), 4);
        assert_eq!(segments_filled(1800, 7200, 8), 2);
        assert_eq!(segments_filled(3, 5, 0), 0);

        let mut days = BTreeMap::new();
        days.insert(d("2026-12-01"), 2);
        days.insert(d("2026-12-07"), 1);
        let dots = trailing_seven_day_dots(&days, d("2026-12-07"));
        assert_eq!(dots.len(), 7);
        assert_eq!(dots[0], ('T', true));
        assert_eq!(dots[6], ('M', true));
        assert!(!dots[3].1);

        assert_eq!(
            heading_for_state(State::Running, Phase::Focus, dt("2026-12-07T10:00")),
            "Locked in."
        );
        assert_eq!(
            heading_for_state(State::Paused, Phase::Focus, dt("2026-12-07T10:00")),
            "Paused."
        );
        assert_eq!(
            heading_for_state(State::Running, Phase::ShortBreak, dt("2026-12-07T10:00")),
            "Take a breath."
        );
        assert_eq!(
            heading_for_state(State::Idle, Phase::Focus, dt("2026-12-07T09:00")),
            "Good morning."
        );
        assert_eq!(
            heading_for_state(State::Idle, Phase::Focus, dt("2026-12-07T14:00")),
            "Ready when you are."
        );
        assert_eq!(
            heading_for_state(State::Idle, Phase::Focus, dt("2026-12-07T20:00")),
            "Wrapping up."
        );
    }

    #[test]
    fn schedule_timeline_places_25m_focus_and_1530_reminder_proportionally() {
        use schedule_math::{build_schedule_blocks, compute_window_hours, ScheduleBlockKind};
        let today = d("2026-12-07");
        let now = dt("2026-12-07T10:15");
        let sessions = vec![Session {
            started_at: "2026-12-07T09:00:00".into(),
            ended_at: "2026-12-07T09:25:00".into(),
            seconds: 1500,
            completed: true,
            task_title: Some("Deep work".into()),
        }];
        let due_today = vec![Task {
            id: 1,
            title: "Dentist".into(),
            notes: String::new(),
            status: "planned".into(),
            kind: "reminder".into(),
            due: Some(today),
            created_at: String::new(),
            completed_at: None,
            remind_time: NaiveTime::from_hms_opt(15, 30, 0),
            reminded: false,
            reminded_at: None,
            rounds: None,
            break_secs: None,
            repeat: None,
        }];
        let blocks = build_schedule_blocks(today, now, &sessions, &due_today, None);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].kind, ScheduleBlockKind::CompletedSession);
        assert!((blocks[0].start_min - 540.0).abs() < 0.01);
        assert!((blocks[0].end_min - 565.0).abs() < 0.01);
        assert_eq!(blocks[1].kind, ScheduleBlockKind::Reminder);
        assert!((blocks[1].exact_min - 930.0).abs() < 0.01);

        let (start_h, end_h) = compute_window_hours(&blocks, 615.0);
        assert_eq!((start_h, end_h), (8, 16));
        let win_start = start_h as f32 * 60.0;
        let win_span = (end_h - start_h) as f32 * 60.0;
        let focus_frac = (blocks[0].start_min - win_start) / win_span;
        let rem_frac = (blocks[1].exact_min - win_start) / win_span;
        assert!((focus_frac - 60.0 / 480.0).abs() < 0.001);
        assert!((rem_frac - 450.0 / 480.0).abs() < 0.001);
    }

    #[test]
    fn heatmap_kind_filter_separates_pomodoro_and_reminder_tasks() {
        use heatmap_math::{filter_done_tasks_by_day, heatmap_values};
        let make = |id, kind: &str, at: &str| Task {
            id,
            title: format!("T{id}"),
            notes: String::new(),
            status: "done".into(),
            kind: kind.into(),
            due: None,
            created_at: String::new(),
            completed_at: Some(at.into()),
            remind_time: None,
            reminded: false,
            reminded_at: None,
            rounds: None,
            break_secs: None,
            repeat: None,
        };
        let tasks = vec![
            make(1, "pomodoro", "2026-12-07T09:00:00"),
            make(2, "pomodoro", "2026-12-07T11:00:00"),
            make(3, "reminder", "2026-12-07T15:30:00"),
        ];
        let day = d("2026-12-07");
        assert_eq!(
            filter_done_tasks_by_day(&tasks, HeatmapKind::All).get(&day),
            Some(&3)
        );
        assert_eq!(
            filter_done_tasks_by_day(&tasks, HeatmapKind::Pomodoro).get(&day),
            Some(&2)
        );
        assert_eq!(
            filter_done_tasks_by_day(&tasks, HeatmapKind::Reminder).get(&day),
            Some(&1)
        );

        let mut focus = BTreeMap::new();
        focus.insert(day, 1500);
        // heatmap_values selects between grids the filtered SQL queries produced;
        // Focus + Reminder stays empty because reminders do not host focus sessions.
        let mut done_all: BTreeMap<NaiveDate, i64> = BTreeMap::new();
        done_all.insert(day, 3);
        let mut done_pomodoro: BTreeMap<NaiveDate, i64> = BTreeMap::new();
        done_pomodoro.insert(day, 2);
        assert_eq!(
            heatmap_values(
                HeatmapMetric::Tasks,
                HeatmapKind::Pomodoro,
                &done_pomodoro,
                &focus
            )
            .get(&day),
            Some(&2)
        );
        assert_eq!(
            heatmap_values(
                HeatmapMetric::Focus,
                HeatmapKind::Pomodoro,
                &done_pomodoro,
                &focus
            )
            .get(&day),
            Some(&1500)
        );
        assert!(heatmap_values(
            HeatmapMetric::Focus,
            HeatmapKind::Reminder,
            &done_pomodoro,
            &focus
        )
        .is_empty());
        assert_eq!(
            heatmap_values(HeatmapMetric::Tasks, HeatmapKind::All, &done_all, &focus).get(&day),
            Some(&3)
        );
    }

    /// Both kinds finished today plus a linked focus session, for per-kind grid tests.
    /// Completes a task as if on `day`: `set_done_on` stamps the real clock, which would
    /// put the completion outside the tests' fixed date on any other day.
    fn done_on_day(db: &Connection, id: i64, day: NaiveDate) {
        tasks::set_done_on(db, id, true, day).unwrap();
        db.execute(
            "UPDATE tasks SET completed_at = ?1 WHERE id = ?2",
            rusqlite::params![format!("{day}T12:00:00"), id],
        )
        .unwrap();
    }

    fn seed_both_kinds_done() -> Connection {
        let db = seed_overview_db(); // one done pomodoro already
        let today = d("2026-12-07");
        let second = tasks::add_with(
            &db,
            "Second pomodoro",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        done_on_day(&db, second.id, today);
        let ring = tasks::add_with(
            &db,
            "Ring the bell",
            "reminder",
            "",
            Some(today),
            NaiveTime::from_hms_opt(15, 30, 0),
            None,
            None,
        )
        .unwrap();
        done_on_day(&db, ring.id, today);
        db
    }

    fn overview_texts(
        ctx: &egui::Context,
        ov: &OverviewContext<'_>,
        stats: &mut StatsTab,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect)> {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(752.0, 600.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                stats.show(ui, ov);
            });
        });
        out.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_owned(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect()
    }

    fn click_at(pos: egui::Pos2) -> Vec<egui::Event> {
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

    #[test]
    fn the_heatmap_kind_filter_swaps_the_grid_onto_the_filtered_queries() {
        let db = seed_both_kinds_done();

        // The cached grids themselves come out per-kind from the SQL queries.
        let today = d("2026-12-07");
        let key = |kind| (today, 0_u64, today, kind);
        let all = load_cache(&db, today, today, HeatmapKind::All, key(HeatmapKind::All)).unwrap();
        assert_eq!(all.grid_done_days.get(&today), Some(&3), "every kind");
        assert_eq!(all.grid_focus_days.get(&today), Some(&1500), "the session");
        let timers = load_cache(
            &db,
            today,
            today,
            HeatmapKind::Pomodoro,
            key(HeatmapKind::Pomodoro),
        )
        .unwrap();
        assert_eq!(
            timers.grid_done_days.get(&today),
            Some(&2),
            "pomodoro tasks only"
        );
        assert_eq!(
            timers.grid_focus_days.get(&today),
            Some(&1500),
            "task-linked plus free focus"
        );
        let rings = load_cache(
            &db,
            today,
            today,
            HeatmapKind::Reminder,
            key(HeatmapKind::Reminder),
        )
        .unwrap();
        assert_eq!(
            rings.grid_done_days.get(&today),
            Some(&1),
            "reminder tasks only"
        );
        assert_eq!(
            rings.grid_focus_days.get(&today).copied().unwrap_or(0),
            0,
            "no session links to a reminder"
        );
    }

    #[test]
    fn clicking_the_kind_pills_refilters_the_grid_persists_and_restores() {
        let db = seed_both_kinds_done();
        let palette = preset(ThemeId::SignalMatte, None);
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        crate::ui::apply_palette(&ctx, &palette);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let ov = OverviewContext {
            db: &db,
            today: d("2026-12-07"),
            now: dt("2026-12-07T11:20"),
            pomo_state: State::Idle,
            pomo_phase: Phase::Focus,
            pomo_remaining: std::time::Duration::from_secs(1500),
            pomo_total: std::time::Duration::from_secs(1500),
            pomo_round: 1,
            pomo_rounds: 4,
            pomo_extendable: false,
            active_task_title: None,
            active_phase_started_at: None,
            buddy_mood_line: None,
            data_epoch: 0,
            palette: &palette,
        };
        let total_of = |texts: &[(String, egui::Rect)]| -> String {
            texts
                .iter()
                .find(|(s, _)| s.starts_with("ACTIVITY / "))
                .unwrap_or_else(|| panic!("activity kicker missing"))
                .0
                .clone()
        };
        let pill = |texts: &[(String, egui::Rect)], label: &str| -> egui::Pos2 {
            texts
                .iter()
                .find(|(s, _)| s == label)
                .unwrap_or_else(|| panic!("{label} pill missing"))
                .1
                .center()
        };

        let mut stats = StatsTab::new();
        let texts = overview_texts(&ctx, &ov, &mut stats, vec![]);
        assert_eq!(total_of(&texts), "ACTIVITY / 3", "All: both kinds counted");

        // Timer: the click lands in this frame, the next frame refilters and re-queries.
        let timer = pill(&texts, "Timer");
        overview_texts(&ctx, &ov, &mut stats, click_at(timer));
        let texts = overview_texts(&ctx, &ov, &mut stats, vec![]);
        assert_eq!(total_of(&texts), "ACTIVITY / 2", "pomodoro tasks only");
        assert_eq!(
            tasks::get_setting(&db, HEATMAP_KIND_KEY).as_deref(),
            Some("pomodoro"),
            "the filter persists through set_setting"
        );

        // A freshly opened tab restores the persisted filter.
        let mut reopened = StatsTab::new();
        let texts = overview_texts(&ctx, &ov, &mut reopened, vec![]);
        assert_eq!(total_of(&texts), "ACTIVITY / 2", "restored on open");

        // Reminder: only reminder tasks, and Focus switches to the empty reminder grid.
        let reminder = pill(&texts, "Reminder");
        overview_texts(&ctx, &ov, &mut reopened, click_at(reminder));
        let texts = overview_texts(&ctx, &ov, &mut reopened, vec![]);
        assert_eq!(total_of(&texts), "ACTIVITY / 1", "reminder tasks only");
        let focus = pill(&texts, "Focus");
        overview_texts(&ctx, &ov, &mut reopened, click_at(focus));
        let texts = overview_texts(&ctx, &ov, &mut reopened, vec![]);
        assert_eq!(
            total_of(&texts),
            "ACTIVITY / 0 MIN",
            "reminders do not host focus sessions"
        );
        // Back to Timer focus: the linked session shows up as its hours.
        let timer = pill(&texts, "Timer");
        overview_texts(&ctx, &ov, &mut reopened, click_at(timer));
        let texts = overview_texts(&ctx, &ov, &mut reopened, vec![]);
        assert_eq!(total_of(&texts), "ACTIVITY / 25 MIN");
        // And All focus is the same grid here (free focus would count too).
        let all = pill(&texts, "All");
        overview_texts(&ctx, &ov, &mut reopened, click_at(all));
        let texts = overview_texts(&ctx, &ov, &mut reopened, vec![]);
        assert_eq!(total_of(&texts), "ACTIVITY / 25 MIN");
    }

    fn seed_overview_db() -> Connection {
        let db = tasks::open_in_memory().unwrap();
        let today = d("2026-12-07");
        let t1 = tasks::add_with(
            &db,
            "Write architecture notes",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        tasks::set_active(&db, Some(t1.id)).unwrap();
        tasks::add_with(
            &db,
            "Doctor call",
            "reminder",
            "",
            Some(today),
            NaiveTime::from_hms_opt(15, 30, 0),
            None,
            None,
        )
        .unwrap();
        tasks::add_session(
            &db,
            Some(t1.id),
            "2026-12-07T09:00:00",
            "2026-12-07T09:25:00",
            1500,
            true,
        )
        .unwrap();
        let done_t = tasks::add_with(
            &db,
            "Morning standup",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        done_on_day(&db, done_t.id, today);
        db
    }

    fn drawn_overview(
        ctx: &egui::Context,
        screen: egui::Rect,
        stats: &mut StatsTab,
        ov: &OverviewContext<'_>,
    ) -> Vec<(String, egui::Rect)> {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                stats.show(ui, ov);
            });
        });
        out.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_owned(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn overview_fits_within_compact_default_and_wide_viewports_without_horizontal_overflow() {
        let db = seed_overview_db();
        let palette = preset(ThemeId::SignalMatte, None);
        let today = d("2026-12-07");
        let now = dt("2026-12-07T11:20");
        let viewports = [
            egui::vec2(545.0, 390.0),
            egui::vec2(720.0, 560.0),
            egui::vec2(1200.0, 860.0),
        ];
        let modes = [
            (ScheduleMode::Timeline, NowIndicatorStyle::Playhead),
            (ScheduleMode::Timeline, NowIndicatorStyle::TimeLabel),
            (ScheduleMode::Timeline, NowIndicatorStyle::Track),
            (ScheduleMode::Timeline, NowIndicatorStyle::Elapsed),
            (ScheduleMode::Sequence, NowIndicatorStyle::Playhead),
        ];

        for (idx, (sched_mode, ind)) in modes.into_iter().enumerate() {
            tasks::set_setting(&db, SCHEDULE_MODE_KEY, sched_mode.key()).unwrap();
            tasks::set_setting(&db, SCHEDULE_INDICATOR_KEY, ind.key()).unwrap();
            for size in viewports {
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                let ctx = egui::Context::default();
                crate::ui::apply_style(&ctx);
                crate::ui::apply_palette(&ctx, &palette);
                ctx.style_mut(|s| s.animation_time = 0.0);
                let mut stats = StatsTab::new();
                let ov = OverviewContext {
                    db: &db,
                    today,
                    now,
                    pomo_state: State::Running,
                    pomo_phase: Phase::Focus,
                    pomo_remaining: std::time::Duration::from_secs(900),
                    pomo_total: std::time::Duration::from_secs(1500),
                    pomo_round: 2,
                    pomo_rounds: 4,
                    pomo_extendable: false,
                    active_task_title: Some("Write architecture notes"),
                    active_phase_started_at: Some((Phase::Focus, dt("2026-12-07T11:10"))),
                    buddy_mood_line: Some("Locked in."),
                    data_epoch: idx as u64,
                    palette: &palette,
                };
                drawn_overview(&ctx, screen, &mut stats, &ov);
                let texts = drawn_overview(&ctx, screen, &mut stats, &ov);
                assert!(!texts.is_empty(), "drew nothing at {size:?}");
                for (text, r) in &texts {
                    assert!(
                        r.left() >= screen.left() - 0.5 && r.right() <= screen.right() + 0.5,
                        "text {text:?} at {r:?} overflows {screen:?} horizontally at {size:?} ({sched_mode:?}, {ind:?})"
                    );
                }
                for label in ["TASKS COMPLETED", "FOCUSED TODAY", "TASK STREAK"] {
                    assert!(
                        texts.iter().any(|(t, _)| t == label),
                        "missing telemetry label {label} at {size:?}"
                    );
                }
            }
        }
    }

    fn render_overview_at(
        screen: egui::Rect,
        db: &Connection,
        today: NaiveDate,
        now: NaiveDateTime,
        pomo_state: State,
    ) -> Vec<(String, egui::Rect)> {
        let palette = preset(ThemeId::SignalMatte, None);
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        crate::ui::apply_palette(&ctx, &palette);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut stats = StatsTab::new();
        let ov = OverviewContext {
            db,
            today,
            now,
            pomo_state,
            pomo_phase: Phase::Focus,
            pomo_remaining: std::time::Duration::from_secs(1500),
            pomo_total: std::time::Duration::from_secs(1500),
            pomo_round: 1,
            pomo_rounds: 4,
            pomo_extendable: false,
            active_task_title: None,
            active_phase_started_at: None,
            buddy_mood_line: None,
            data_epoch: 1,
            palette: &palette,
        };
        let mut run = || {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().inner_margin(16.0))
                    .show(ctx, |ui| {
                        stats.show(ui, &ov);
                    });
            })
        };
        run();
        run()
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_owned(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn overview_960x600_shows_heatmap_above_fold_ltr_controls_and_status_subline() {
        let db = seed_overview_db();
        let today = d("2026-12-07");
        let t_extra = tasks::add_with(
            &db,
            "Prepare sprint notes",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        assert!(t_extra.id > 0);
        // CentralPanel in a 960x600 window with 208px sidebar is 752x600.
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(752.0, 600.0));
        let texts = render_overview_at(screen, &db, today, dt("2026-12-07T11:20"), State::Idle);

        // 1. Non-repeating status subline when idle.
        assert!(
            texts
                .iter()
                .any(|(t, _)| t == "3 tasks remaining · 1 session logged today."),
            "missing idle status subline in {texts:?}"
        );

        // 2. TODAY queue capped at 2 rows with overflow link, and heatmap legend visible inside 600px.
        assert!(
            texts.iter().any(|(t, _)| t == "+ 1 remaining in Tasks ↗"),
            "missing queue overflow link"
        );
        let more_rect = texts.iter().find(|(t, _)| t == "More").unwrap().1;
        assert!(
            more_rect.bottom() <= 600.0 - 16.0 + 1.0,
            "heatmap bottom cut off at 960x600: {more_rect:?}"
        );

        // 3. Natural LTR order on schedule controls and >= 8px clearance from right panel margin.
        let x_of = |label: &str| texts.iter().find(|(t, _)| t == label).unwrap().1;
        let ordered = [
            "Playhead",
            "Time label",
            "Track",
            "Elapsed",
            "Timeline",
            "Sequence",
        ];
        for pair in ordered.windows(2) {
            assert!(
                x_of(pair[0]).left() < x_of(pair[1]).left(),
                "{} should be left of {}",
                pair[0],
                pair[1]
            );
        }
        assert!(
            x_of("Sequence").right() <= screen.right() - 16.0 - 8.0 + 0.5,
            "Sequence pill kisses right margin/scrollbar: {:?}",
            x_of("Sequence")
        );
        assert_ltr_order(&texts, &["Tasks", "Focus", "All", "Timer", "Reminder"]);
        assert_ltr_order(&texts, &["Less", "More"]);
    }

    fn assert_ltr_order(texts: &[(String, egui::Rect)], labels: &[&str]) {
        let x_of = |label: &str| {
            texts
                .iter()
                .find(|(t, _)| t == label)
                .unwrap_or_else(|| panic!("missing label {label:?}"))
                .1
        };
        for pair in labels.windows(2) {
            assert!(
                x_of(pair[0]).left() < x_of(pair[1]).left(),
                "{} ({:?}) should be left of {} ({:?})",
                pair[0],
                x_of(pair[0]),
                pair[1],
                x_of(pair[1])
            );
        }
    }

    fn run_heatmap_grid_at(
        width: f32,
        today: NaiveDate,
        palette: &Palette,
    ) -> (f32, Vec<(String, egui::Rect)>, f32) {
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        crate::ui::apply_palette(&ctx, palette);
        let range = View::LastMonths(12).range(today);
        let values = BTreeMap::new();
        let prefs = OverviewPrefs::default();
        let shades = [palette.elevated; 5];
        let spec = HeatmapGridSpec {
            today,
            range,
            values: &values,
            level: shade,
            shades: &shades,
            selected: today,
            prefs: &prefs,
            p: palette,
        };
        let mut cell_size = 0.0_f32;
        let mut selected = None;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 400.0),
            )),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| {
                    cell_size = render_heatmap_grid(ui, &spec, &mut selected);
                });
        });
        let mut texts = Vec::new();
        let mut max_rect_right = 0.0_f32;
        for clipped in &out.shapes {
            match &clipped.shape {
                egui::Shape::Text(t) => texts.push((
                    t.galley.text().to_owned(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                egui::Shape::Rect(r) if r.fill == palette.elevated => {
                    max_rect_right = max_rect_right.max(r.rect.right());
                }
                _ => {}
            }
        }
        (cell_size, texts, max_rect_right)
    }

    #[test]
    fn heatmap_cell_size_scales_with_available_width_filling_wide_panels() {
        let palette = preset(ThemeId::SignalMatte, None);
        let today = d("2026-12-07");
        let (size_700, texts_700, _) = run_heatmap_grid_at(700.0, today, &palette);
        let (size_1100, texts_1100, max_right_1100) = run_heatmap_grid_at(1100.0, today, &palette);

        assert!(
            size_1100 > size_700,
            "expected larger cells at 1100px ({size_1100}) than 700px ({size_700})"
        );
        assert!(
            size_1100 > 12.0,
            "expected > 12px cells at 1100px, got {size_1100}"
        );
        assert!(
            (1070.0..=1100.5).contains(&max_right_1100),
            "heatmap cells should fill 1100px panel cleanly, max right = {max_right_1100}"
        );
        assert!(
            !texts_700.iter().any(|(t, _)| t == "Tue"),
            "700px grid (pitch < 14) should show Mon/Wed/Fri only"
        );
        for day in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"] {
            assert!(
                texts_1100.iter().any(|(t, _)| t == day),
                "1100px grid (pitch >= 14) missing weekday label {day}"
            );
        }
    }

    #[test]
    fn overview_renders_side_by_side_and_bounded_sequence_at_1280x800_and_1440x900() {
        let db = seed_overview_db();
        let today = d("2026-12-07");
        tasks::set_setting(&db, SCHEDULE_MODE_KEY, ScheduleMode::Sequence.key()).unwrap();
        for idx in 1..=7 {
            let start = format!("2026-12-07T{:02}:00:00", idx + 1);
            let end = format!("2026-12-07T{:02}:25:00", idx + 1);
            tasks::add_session(&db, None, &start, &end, 1500, true).unwrap();
        }
        for idx in 1..=4 {
            tasks::add_with(
                &db,
                &format!("Wide queue item {idx} with detailed work title"),
                "pomodoro",
                "",
                Some(today),
                None,
                None,
                None,
            )
            .unwrap();
        }

        for size in [egui::vec2(1072.0, 800.0), egui::vec2(1232.0, 900.0)] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let texts = render_overview_at(screen, &db, today, dt("2026-12-07T11:20"), State::Idle);
            for (text, r) in &texts {
                assert!(
                    r.left() >= screen.left() - 0.5 && r.right() <= screen.right() + 0.5,
                    "text {text:?} at {r:?} overflows {screen:?}"
                );
            }
            let find = |prefix: &str| {
                texts
                    .iter()
                    .find(|(t, _)| t.starts_with(prefix))
                    .unwrap_or_else(|| panic!("missing {prefix:?} at {size:?}"))
                    .1
            };
            let sched = find("Your schedule");
            let queue = find("TODAY / ");
            let activity = find("ACTIVITY / ");
            let more = find("More");
            assert!(
                sched.right() < screen.width() * 0.60 && queue.left() > screen.width() * 0.55,
                "expected side-by-side split at {size:?}: sched={sched:?}, queue={queue:?}"
            );
            assert!(
                (sched.top() - queue.top()).abs() < 8.0,
                "expected top-aligned columns at {size:?}: sched={sched:?}, queue={queue:?}"
            );
            assert!(
                activity.top() < 470.0,
                "bounded Sequence should keep ACTIVITY high at {size:?}: {activity:?}"
            );
            assert!(
                more.bottom() <= screen.bottom() - 16.0 + 1.0,
                "heatmap cut off at {size:?}: {more:?}"
            );
            assert!(
                texts.iter().any(|(t, _)| t == "+ 1 remaining in Tasks ↗"),
                "expected 5 rows + 1 remaining link at {size:?}"
            );
            assert_ltr_order(&texts, &["Tasks", "Focus", "All", "Timer", "Reminder"]);
            assert_ltr_order(&texts, &["Less", "More"]);
        }
    }
}
