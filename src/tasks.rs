//! SQLite data layer: tasks, focus sessions, settings. Functions over a `Connection`;
//! "today" is always an argument, so tests never read the clock.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, Weekday};
use rusqlite::{params, Connection, OptionalExtension};

use crate::engine::state::home;
use crate::pomodoro::Settings;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: i64,
    pub title: String,
    pub notes: String,
    /// `planned`, `active` (the focus target) or `done`.
    pub status: String,
    /// `pomodoro` (focusable) or `reminder`.
    pub kind: String,
    pub due: Option<NaiveDate>,
    pub created_at: String,
    pub completed_at: Option<String>,
    /// Reminders only: the time on the due date when it fires.
    pub remind_time: Option<NaiveTime>,
    /// Reminders only: whether it has fired since its date and time were last set.
    pub reminded: bool,
    /// Reminders only: a local timestamp for when it actually fired — `None` before
    /// the first fire and on rows from before the column existed.
    pub reminded_at: Option<String>,
    /// Focus plan, timers only: the task's own pomodoro round count; `None` follows
    /// the global setting.
    pub rounds: Option<u32>,
    /// Focus plan, timers only: the task's own per-round break length in seconds;
    /// `None` follows the global setting.
    pub break_secs: Option<u64>,
    /// Finishing it makes the next one.
    pub repeat: Option<Repeat>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    Daily,
    Weekdays,
    Weekly,
}

impl Repeat {
    pub fn as_str(self) -> &'static str {
        match self {
            Repeat::Daily => "daily",
            Repeat::Weekdays => "weekdays",
            Repeat::Weekly => "weekly",
        }
    }

    pub fn parse(s: &str) -> Option<Repeat> {
        [Repeat::Daily, Repeat::Weekdays, Repeat::Weekly].into_iter().find(|r| r.as_str() == s)
    }

    /// The next one's date: the first matching day after both its own date and today
    /// (finished early, it doesn't land on its own day; overdue, it doesn't land in the past).
    pub fn next(self, due: NaiveDate, today: NaiveDate) -> NaiveDate {
        let from = due.max(today);
        let mut d = match self {
            // weekly keeps the weekday it was set on
            Repeat::Weekly => due,
            Repeat::Daily | Repeat::Weekdays => from,
        };
        loop {
            d += chrono::Duration::days(if self == Repeat::Weekly { 7 } else { 1 });
            let workday = !matches!(d.weekday(), Weekday::Sat | Weekday::Sun);
            if d > from && (self != Repeat::Weekdays || workday) {
                return d;
            }
        }
    }
}

impl Task {
    /// When a reminder fires; None for timer tasks and incomplete reminders.
    pub fn remind_at(&self) -> Option<NaiveDateTime> {
        Some(self.due?.and_time(self.remind_time?))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub started_at: String,
    pub ended_at: String,
    pub seconds: i64,
    pub completed: bool,
    /// Title of the focus-target task; None when there was none, or it was deleted.
    pub task_title: Option<String>,
}

/// One day of the history view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Day {
    pub date: NaiveDate,
    /// Newest first.
    pub sessions: Vec<Session>,
}

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tasks(
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    notes TEXT DEFAULT '',
    status TEXT CHECK(status IN ('planned','active','done')) DEFAULT 'planned',
    kind TEXT NOT NULL DEFAULT 'pomodoro',
    due_date TEXT,
    remind_time TEXT,
    reminded INTEGER NOT NULL DEFAULT 0,
    reminded_at TEXT,
    repeat TEXT,
    rounds INTEGER,
    break_sec INTEGER,
    created_at TEXT,
    completed_at TEXT,
    sort_order INTEGER DEFAULT 0,
    spawned_from INTEGER);
CREATE TABLE IF NOT EXISTS sessions(
    id INTEGER PRIMARY KEY,
    task_id INTEGER REFERENCES tasks(id) ON DELETE SET NULL,
    started_at TEXT,
    ended_at TEXT,
    seconds INTEGER,
    completed INTEGER DEFAULT 1,
    kind TEXT DEFAULT 'focus');
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT);
";

fn init(conn: &Connection) -> rusqlite::Result<()> {
    // per connection, and a no-op inside a transaction — so it runs on its own
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    conn.execute_batch(SCHEMA)?;
    // databases created before a column existed get it added
    let columns = conn
        .prepare("PRAGMA table_info(tasks)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (name, ddl) in [
        ("kind", "kind TEXT NOT NULL DEFAULT 'pomodoro'"),
        ("remind_time", "remind_time TEXT"),
        ("reminded", "reminded INTEGER NOT NULL DEFAULT 0"),
        ("reminded_at", "reminded_at TEXT"),
        ("repeat", "repeat TEXT"),
        ("rounds", "rounds INTEGER"),
        ("break_sec", "break_sec INTEGER"),
        ("spawned_from", "spawned_from INTEGER"),
    ] {
        if !columns.iter().any(|c| c == name) {
            conn.execute_batch(&format!("ALTER TABLE tasks ADD COLUMN {ddl};"))?;
        }
    }
    ensure_index(conn);
    coalesce_history(conn)?;
    Ok(())
}

/// The heatmap's covering index, best effort: a missing index only costs speed, so a
/// failure is reported and open carries on without it.
fn ensure_index(conn: &Connection) {
    if let Err(e) = conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_tasks_done_kind_date
         ON tasks (kind, substr(completed_at, 1, 10))
         WHERE status = 'done' AND completed_at IS NOT NULL;",
    ) {
        eprintln!("desk-buddy: could not create the done-kind-date index: {e}");
    }
}

/// Open the database at `path`, creating the file and the schema when absent.
/// The error is a ready-to-show sentence: it goes straight into the app's banner.
pub fn open(path: &Path) -> Result<Connection, String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
    }
    let conn = Connection::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    init(&conn).map_err(|e| e.to_string())?;
    Ok(conn)
}

/// The fallback when the file can't be opened: everything works, nothing persists.
pub fn open_in_memory() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    init(&conn)?;
    Ok(conn)
}

pub fn db_path() -> PathBuf {
    std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/share"))
        .join("desk-buddy")
        .join("desk-buddy.db")
}

/// Local wall-clock ISO strings: sortable, and the first ten characters are the day.
pub fn now() -> String {
    Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

const TASK_COLS: &str = "id, title, notes, status, due_date, created_at, completed_at, kind, remind_time, reminded, reminded_at, repeat, rounds, break_sec";

fn task_row(r: &rusqlite::Row) -> rusqlite::Result<Task> {
    let due: Option<String> = r.get(4)?;
    Ok(Task {
        id: r.get(0)?,
        title: r.get(1)?,
        notes: r.get(2)?,
        status: r.get(3)?,
        // a date that no longer parses reads as "no due date" instead of failing the list
        due: due.and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()),
        // rows written by hand or old tools may lack it: one such row must not break every list
        created_at: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
        completed_at: r.get(6)?,
        kind: r.get(7)?,
        remind_time: r.get::<_, Option<String>>(8)?.and_then(|s| NaiveTime::parse_from_str(&s, "%H:%M").ok()),
        reminded: r.get::<_, i64>(9)? != 0,
        reminded_at: r.get(10)?,
        // a nonsensical (negative) plan reads as no plan instead of one
        rounds: r.get::<_, Option<i64>>(12)?.and_then(|v| u32::try_from(v).ok()),
        break_secs: r.get::<_, Option<i64>>(13)?.and_then(|v| u64::try_from(v).ok()),
        repeat: r.get::<_, Option<String>>(11)?.as_deref().and_then(Repeat::parse),
    })
}

#[cfg(test)]
pub fn add(conn: &Connection, title: &str, kind: &str) -> rusqlite::Result<Task> {
    add_with(conn, title, kind, "", None, None, None, None)
}

/// A whole task in one write. `time` is kept for reminders only, and a focus plan
/// (`rounds` / `break_secs`) for timers only — reminders are alerts, not focus targets.
#[expect(
    clippy::too_many_arguments,
    reason = "task creation surface; the plan options stay flat like the rest of the row"
)]
pub fn add_with(
    conn: &Connection,
    title: &str,
    kind: &str,
    notes: &str,
    due: Option<NaiveDate>,
    time: Option<NaiveTime>,
    rounds: Option<u32>,
    break_secs: Option<u64>,
) -> rusqlite::Result<Task> {
    let kind = if kind == "reminder" { "reminder" } else { "pomodoro" };
    let time = time.filter(|_| kind == "reminder").map(|t| t.format("%H:%M").to_string());
    let rounds = rounds.filter(|_| kind == "pomodoro").map(i64::from);
    let break_secs = break_secs.filter(|_| kind == "pomodoro").map(|s| s as i64);
    conn.execute(
        "INSERT INTO tasks (title, kind, notes, due_date, remind_time, created_at, rounds, break_sec) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![title.trim(), kind, notes, due.map(|d| d.to_string()), time, now(), rounds, break_secs],
    )?;
    conn.query_row(
        &format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1"),
        params![conn.last_insert_rowid()],
        task_row,
    )
}

pub fn update(
    conn: &Connection,
    id: i64,
    title: &str,
    notes: &str,
    due: Option<NaiveDate>,
    time: Option<NaiveTime>,
) -> rusqlite::Result<()> {
    // a new date or time re-arms a reminder that already fired (the right side reads the old row)
    conn.execute(
        "UPDATE tasks SET title = ?1, notes = ?2, due_date = ?3,
             remind_time = CASE WHEN kind = 'reminder' THEN ?4 END,
             reminded = CASE WHEN due_date IS ?3 AND remind_time IS ?4 THEN reminded ELSE 0 END
         WHERE id = ?5",
        params![title.trim(), notes, due.map(|d| d.to_string()), time.map(|t| t.format("%H:%M").to_string()), id],
    )?;
    Ok(())
}

/// Open reminders whose date and time have come and that haven't fired yet.
pub fn due_reminders(conn: &Connection, now: NaiveDateTime) -> rusqlite::Result<Vec<Task>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {TASK_COLS} FROM tasks WHERE kind = 'reminder' AND status != 'done' AND reminded = 0
         AND due_date || 'T' || remind_time <= ?1 ORDER BY due_date, remind_time, id"
    ))?;
    let rows = stmt.query_map(params![now.format("%Y-%m-%dT%H:%M").to_string()], task_row)?.collect();
    rows
}

/// When the next unfired reminder after `now` is due: the app sleeps until then.
pub fn next_reminder(conn: &Connection, now: NaiveDateTime) -> rusqlite::Result<Option<NaiveDateTime>> {
    let next: Option<String> = conn.query_row(
        "SELECT MIN(due_date || 'T' || remind_time) FROM tasks
         WHERE kind = 'reminder' AND status != 'done' AND reminded = 0 AND due_date || 'T' || remind_time > ?1",
        params![now.format("%Y-%m-%dT%H:%M").to_string()],
        |r| r.get(0),
    )?;
    Ok(next.and_then(|s| NaiveDateTime::parse_from_str(&s, "%Y-%m-%dT%H:%M").ok()))
}

/// Move a reminder to `at` and arm it again; a done one is left alone.
pub fn snooze(conn: &Connection, id: i64, at: NaiveDateTime) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE tasks SET due_date = ?1, remind_time = ?2, reminded = 0
         WHERE id = ?3 AND kind = 'reminder' AND status != 'done'",
        params![at.date().to_string(), at.format("%H:%M").to_string(), id],
    )?;
    Ok(())
}

/// Mark a reminder fired and stamp `reminded_at` with when it actually fired.
pub fn mark_reminded(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("UPDATE tasks SET reminded = 1, reminded_at = ?1 WHERE id = ?2", params![now(), id])?;
    Ok(())
}

/// Completing stamps `completed_at`; reopening clears it.
pub fn set_repeat(conn: &Connection, id: i64, repeat: Option<Repeat>) -> rusqlite::Result<()> {
    conn.execute("UPDATE tasks SET repeat = ?1 WHERE id = ?2", params![repeat.map(Repeat::as_str), id])?;
    Ok(())
}

pub fn set_done(conn: &Connection, id: i64, done: bool) -> rusqlite::Result<()> {
    set_done_on(conn, id, done, today())
}

/// Done or reopened, in one transaction. Finishing a repeating task also makes the next
/// one, unless the one it made before is still open (finishing, reopening and finishing
/// again). Reopening takes that next one back while it is untouched (still planned, no
/// focus logged on it), so an undo leaves no duplicate behind.
pub fn set_done_on(conn: &Connection, id: i64, done: bool, today: NaiveDate) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    if done {
        tx.execute("UPDATE tasks SET status = 'done', completed_at = ?1 WHERE id = ?2", params![now(), id])?;
        spawn_next(&tx, id, today)?;
    } else {
        tx.execute("UPDATE tasks SET status = 'planned', completed_at = NULL WHERE id = ?1", params![id])?;
        tx.execute(
            "DELETE FROM tasks WHERE spawned_from = ?1 AND status = 'planned'
             AND NOT EXISTS (SELECT 1 FROM sessions WHERE task_id = tasks.id)",
            params![id],
        )?;
    }
    tx.commit()
}

/// The next one of a repeating task `id`, linked to it by `spawned_from`.
fn spawn_next(conn: &Connection, id: i64, today: NaiveDate) -> rusqlite::Result<()> {
    let t = conn.query_row(&format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1"), params![id], task_row)?;
    let Some(repeat) = t.repeat else { return Ok(()) };
    let open_next: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks WHERE spawned_from = ?1 AND status != 'done')",
        params![id],
        |r| r.get(0),
    )?;
    if !open_next {
        let next = add_with(conn, &t.title, &t.kind, &t.notes, Some(repeat.next(t.due.unwrap_or(today), today)), t.remind_time, t.rounds, t.break_secs)?;
        conn.execute(
            "UPDATE tasks SET repeat = ?1, spawned_from = ?2 WHERE id = ?3",
            params![repeat.as_str(), id, next.id],
        )?;
    }
    Ok(())
}

fn query_tasks(
    conn: &Connection,
    sql: &str,
    today: Option<NaiveDate>,
) -> rusqlite::Result<Vec<Task>> {
    let mut stmt = conn.prepare(&format!("SELECT {TASK_COLS} FROM tasks {sql}"))?;
    let rows: rusqlite::Result<Vec<Task>> = match today {
        Some(d) => stmt.query_map(params![d.to_string()], task_row)?.collect(),
        None => stmt.query_map([], task_row)?.collect(),
    };
    rows
}

/// Today: open tasks due today or earlier.
pub fn due_until(conn: &Connection, today: NaiveDate) -> rusqlite::Result<Vec<Task>> {
    query_tasks(
        conn,
        "WHERE status != 'done' AND due_date IS NOT NULL AND due_date <= ?1 \
         ORDER BY due_date, created_at, id",
        Some(today),
    )
}

/// Upcoming: open tasks due later, or with no due date (those last).
pub fn upcoming(conn: &Connection, today: NaiveDate) -> rusqlite::Result<Vec<Task>> {
    query_tasks(
        conn,
        "WHERE status != 'done' AND (due_date IS NULL OR due_date > ?1) \
         ORDER BY due_date IS NULL, due_date, created_at, id",
        Some(today),
    )
}

/// Done, newest completion first.
pub fn done(conn: &Connection) -> rusqlite::Result<Vec<Task>> {
    query_tasks(conn, "WHERE status = 'done' ORDER BY completed_at DESC, id DESC", None)
}

/// Every open pomodoro task by title — the pomodoro's task selector.
pub fn open_tasks(conn: &Connection) -> rusqlite::Result<Vec<Task>> {
    query_tasks(conn, "WHERE status != 'done' AND kind = 'pomodoro' ORDER BY title, id", None)
}

/// The focus target, if any.
pub fn active(conn: &Connection) -> rusqlite::Result<Option<Task>> {
    conn.query_row(&format!("SELECT {TASK_COLS} FROM tasks WHERE status = 'active'"), [], task_row)
        .optional()
}

/// Make `id` the focus target (at most one exists); None clears it.
pub fn set_active(conn: &Connection, id: Option<i64>) -> rusqlite::Result<()> {
    if let Some(id) = id {
        let changed = conn.execute(
            "UPDATE tasks SET status = 'active' WHERE id = ?1 AND status != 'done' AND kind = 'pomodoro'",
            params![id],
        )?;
        if changed == 0 {
            return Ok(()); // no such open task: leave the current target alone
        }
    }
    conn.execute(
        "UPDATE tasks SET status = 'planned' WHERE status = 'active' AND id IS NOT ?1",
        params![id],
    )?;
    Ok(())
}

/// Convert a task between `pomodoro` and `reminder`; anything unknown reads as `pomodoro`,
/// like `add_with`. `time` is kept for reminders only, so converting to a timer clears it
/// and a reminder may be armed without one. A reminder that was the focus target stops
/// being one: reminders cannot host focus. Like `update`, an already-fired reminder keeps
/// its fired state only when its time is unchanged, so re-saving the editor does not make
/// it ring again; a new time re-arms it.
/// # Errors
/// `QueryReturnedNoRows` when no task with that id exists.
pub fn set_kind(
    conn: &Connection,
    id: i64,
    kind: &str,
    time: Option<NaiveTime>,
) -> rusqlite::Result<()> {
    let kind = if kind == "reminder" { "reminder" } else { "pomodoro" };
    let time = time.filter(|_| kind == "reminder").map(|t| t.format("%H:%M").to_string());
    let changed = conn.execute(
        "UPDATE tasks SET
             kind = ?1,
             remind_time = CASE WHEN ?1 = 'reminder' THEN ?2 END,
             reminded = CASE WHEN kind = 'reminder' AND remind_time IS ?2 THEN reminded ELSE 0 END,
             status = CASE WHEN status = 'active' AND ?1 = 'reminder' THEN 'planned' ELSE status END,
             rounds = CASE WHEN ?1 = 'reminder' THEN NULL ELSE rounds END,
             break_sec = CASE WHEN ?1 = 'reminder' THEN NULL ELSE break_sec END
         WHERE id = ?3",
        params![kind, time, id],
    )?;
    if changed == 0 {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    Ok(())
}

/// Store a task's own focus plan — the pomodoro rounds and per-round break length a
/// focus on it runs with instead of the global settings; `None` follows the globals
/// again. Only a `pomodoro` task keeps a plan: reminders are alerts, not focus targets.
pub fn set_focus_plan(
    conn: &Connection,
    id: i64,
    rounds: Option<u32>,
    break_secs: Option<u64>,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE tasks SET
             rounds = CASE WHEN kind = 'pomodoro' THEN ?1 END,
             break_sec = CASE WHEN kind = 'pomodoro' THEN ?2 END
         WHERE id = ?3",
        params![rounds.map(i64::from), break_secs.map(|s| s as i64), id],
    )?;
    Ok(())
}

/// Log a focus phase. `task_id` is dropped when the task no longer exists, so history
/// survives a deleted task instead of failing the insert.
pub fn add_session(
    conn: &Connection,
    task_id: Option<i64>,
    started_at: &str,
    ended_at: &str,
    seconds: i64,
    completed: bool,
) -> rusqlite::Result<()> {
    let mut task_id = task_id;
    if let Some(id) = task_id {
        if !task_exists(conn, id)? {
            task_id = None;
        }
    }
    // A task finished inside this session's window means completed work, even
    // if the phase was stopped right after the mark.
    let mut completed = completed;
    if let Some(id) = task_id {
        let done_at: Option<String> = conn
            .query_row(
                "SELECT completed_at FROM tasks WHERE id = ?1 AND status = 'done'",
                params![id],
                |r| r.get(0),
            )
            .ok();
        if work_completed_during(started_at, ended_at, done_at.as_deref()) {
            completed = true;
        }
        // consecutive rounds inside the short-break window are one work stint:
        // extend the previous entry instead of adding another row for the work
        let prev: Option<(i64, Option<String>)> = conn
            .query_row(
                "SELECT id, ended_at FROM sessions WHERE task_id = ?1 ORDER BY ended_at DESC, id DESC LIMIT 1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        if let Some((prev_id, prev_ended)) = prev {
            if prev_ended.as_deref().is_some_and(|e| continues_stint(e, started_at, stint_gap_minutes(conn, id))) {
                // completed when any round was: a stopped last round must not take back
                // the credit of the finished ones
                conn.execute(
                    "UPDATE sessions SET ended_at = ?1, seconds = seconds + ?2, completed = MAX(completed, ?3) WHERE id = ?4",
                    params![ended_at, seconds, completed, prev_id],
                )?;
                return Ok(());
            }
        }
    }
    conn.execute(
        "INSERT INTO sessions (task_id, started_at, ended_at, seconds, completed) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![task_id, started_at, ended_at, seconds, completed],
    )?;
    Ok(())
}

/// Two rounds of the same task are one work stint when the second starts within the
/// task's short break plus five minutes' grace (ten at least) of the first ending: a
/// break, not a fresh start.
fn stint_gap_minutes(conn: &Connection, task_id: i64) -> i64 {
    let own: Option<i64> = conn
        .query_row("SELECT break_sec FROM tasks WHERE id = ?1", params![task_id], |r| r.get(0))
        .ok()
        .flatten();
    let short = own.unwrap_or_else(|| get_int(conn, "pomo_short_sec", 300));
    (short / 60 + 5).max(10)
}

fn parse_stamp(stamp: &str) -> Option<chrono::NaiveDateTime> {
    chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%dT%H:%M"))
        .ok()
}

/// True when the task was finished during the session's window: the entry then
/// records completed work, not an abandoned attempt. Stamps carry minute
/// precision, so the task's completion second is compared to the minute it
/// falls in.
fn work_completed_during(started_at: &str, ended_at: &str, task_completed_at: Option<&str>) -> bool {
    let Some(done) = task_completed_at.and_then(parse_stamp) else {
        return false;
    };
    let secs = |t: chrono::NaiveDateTime| t.and_utc().timestamp();
    let minute = |t: chrono::NaiveDateTime| secs(t) - secs(t) % 60;
    // older stamps carry minute precision: compare whole minutes at the start, so a
    // task finished in the minute the session started still counts
    match (parse_stamp(started_at), parse_stamp(ended_at)) {
        (Some(start), Some(end)) => minute(start) <= minute(done) && minute(done) <= secs(end),
        _ => false,
    }
}

/// True when `started_at` continues the previous session of the same task: a
/// gap inside the short-break window, no overlap.
fn continues_stint(prev_ended_at: &str, started_at: &str, gap_minutes: i64) -> bool {
    match (parse_stamp(prev_ended_at), parse_stamp(started_at)) {
        (Some(prev), Some(start)) => {
            start >= prev && (start - prev).num_minutes() <= gap_minutes
        }
        _ => false,
    }
}

/// One-time history cleanup, run at open: consecutive same-task sessions
/// inside the short-break window become one stint row (earliest start, summed
/// time, latest round's flag), and a task finished inside a session's window
/// marks that session completed. Free-focus rows are untouched. Idempotent.
pub fn coalesce_history(conn: &Connection) -> rusqlite::Result<usize> {
    // all or nothing: a merge half-done (seconds added, row not deleted) would count twice
    let tx = conn.unchecked_transaction()?;
    let merged = coalesce_history_in(&tx)?;
    tx.commit()?;
    Ok(merged)
}

fn coalesce_history_in(conn: &Connection) -> rusqlite::Result<usize> {
    let mut merged = 0;
    let task_ids: Vec<i64> = conn
        .prepare("SELECT DISTINCT task_id FROM sessions WHERE task_id IS NOT NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in task_ids {
        let gap = stint_gap_minutes(conn, id);
        let done_at: Option<String> = conn
            .query_row(
                "SELECT completed_at FROM tasks WHERE id = ?1 AND status = 'done'",
                params![id],
                |r| r.get(0),
            )
            .ok();
        let mut rows: Vec<(i64, String, String, i64, bool)> = conn
            .prepare("SELECT id, started_at, ended_at, seconds, completed FROM sessions WHERE task_id = ?1 ORDER BY ended_at, id")?
            .query_map(params![id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for row in rows.iter_mut() {
            if !row.4 && work_completed_during(&row.1, &row.2, done_at.as_deref()) {
                row.4 = true;
                conn.execute("UPDATE sessions SET completed = 1 WHERE id = ?1", params![row.0])?;
            }
        }
        let mut acc: Option<(i64, String, String, i64, bool)> = None;
        for row in rows {
            match &mut acc {
                None => acc = Some(row),
                Some(a) if continues_stint(&a.2, &row.1, gap) => {
                    conn.execute(
                        "UPDATE sessions SET ended_at = ?1, seconds = seconds + ?2, completed = MAX(completed, ?3) WHERE id = ?4",
                        params![row.2, row.3, row.4, a.0],
                    )?;
                    conn.execute("DELETE FROM sessions WHERE id = ?1", params![row.0])?;
                    a.2 = row.2;
                    a.3 += row.3;
                    a.4 |= row.4;
                    merged += 1;
                }
                Some(_) => acc = Some(row),
            }
        }
    }
    Ok(merged)
}

fn task_exists(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM tasks WHERE id = ?1", params![id], |r| r.get(0))?;
    Ok(n > 0)
}

/// Sessions that started on or after `since`, grouped by day, newest day first.
pub fn history(conn: &Connection, since: NaiveDate) -> rusqlite::Result<Vec<Day>> {
    let mut stmt = conn.prepare(
        "SELECT s.started_at, s.ended_at, s.seconds, s.completed, t.title
         FROM sessions s LEFT JOIN tasks t ON t.id = s.task_id
         WHERE s.started_at >= ?1 ORDER BY s.started_at DESC, s.id DESC",
    )?;
    let sessions = stmt
        .query_map(params![since.to_string()], |r| {
            Ok(Session {
                started_at: r.get(0)?,
                ended_at: r.get(1)?,
                seconds: r.get(2)?,
                completed: r.get::<_, i64>(3)? == 1,
                task_title: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(group_by_day(sessions))
}

/// The Pomodoro tab's stats line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Focus minutes today, stopped-early sessions included.
    pub minutes: i64,
    /// Completed focus sessions today.
    pub sessions: i64,
    /// Consecutive days with a completed session, back from today — or from yesterday
    /// while today has none yet.
    pub streak: i64,
}

pub fn stats(conn: &Connection, today: NaiveDate) -> rusqlite::Result<Stats> {
    let (seconds, sessions): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(seconds), 0), COALESCE(SUM(completed), 0) FROM sessions
         WHERE substr(started_at, 1, 10) = ?1",
        params![today.to_string()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let days = conn
        .prepare(
            "SELECT DISTINCT substr(started_at, 1, 10) FROM sessions
             WHERE completed = 1 AND substr(started_at, 1, 10) <= ?1 ORDER BY 1 DESC",
        )?
        .query_map(params![today.to_string()], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut expect = if sessions > 0 { Some(today) } else { today.pred_opt() };
    let mut streak = 0;
    for day in days.iter().filter_map(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()) {
        if Some(day) == expect {
            streak += 1;
            expect = day.pred_opt();
        } else if Some(day) < expect {
            break;
        }
    }
    Ok(Stats { minutes: seconds / 60, sessions, streak })
}

/// Tasks finished per day, all time: the Stats grid and its streaks.
pub fn done_days(conn: &Connection) -> rusqlite::Result<std::collections::BTreeMap<NaiveDate, i64>> {
    done_days_filtered(conn, None)
}

/// Focus seconds per day, all time: the Stats grid's Focus view.
pub fn focus_days(conn: &Connection) -> rusqlite::Result<std::collections::BTreeMap<NaiveDate, i64>> {
    focus_days_filtered(conn, None)
}

/// Day-stamp/count pairs as a date grid; a stamp that doesn't parse is left off the grid
/// rather than failing it.
fn date_grid(rows: Vec<(String, i64)>) -> std::collections::BTreeMap<NaiveDate, i64> {
    rows.into_iter()
        .filter_map(|(d, n)| Some((NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok()?, n)))
        .collect()
}

/// Tasks finished per day, filtered by `kind` (`Some("pomodoro")`, `Some("reminder")`);
/// `None` is every kind. The Stats grid's per-kind heatmap.
pub fn done_days_filtered(
    conn: &Connection,
    kind: Option<&str>,
) -> rusqlite::Result<std::collections::BTreeMap<NaiveDate, i64>> {
    let mut stmt = conn.prepare(
        "SELECT substr(completed_at, 1, 10), COUNT(*) FROM tasks
         WHERE status = 'done' AND completed_at IS NOT NULL AND (?1 IS NULL OR kind = ?1)
         GROUP BY 1",
    )?;
    let rows = stmt
        .query_map(params![kind], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(date_grid(rows))
}

/// Focus seconds per day, filtered by the linked task's `kind`. `None` is every session,
/// including free focus with no task. `Some("pomodoro")` keeps those free sessions too:
/// free focus belongs to the focus grid. `Some("reminder")` is a strict join on
/// `tasks.kind = 'reminder'` — the app can never produce such a session (a reminder cannot
/// become the focus target), so it reads as an empty grid in practice; the join is kept so
/// a hand-edited database still reads truthfully.
pub fn focus_days_filtered(
    conn: &Connection,
    kind: Option<&str>,
) -> rusqlite::Result<std::collections::BTreeMap<NaiveDate, i64>> {
    let free_focus_is_pomodoro = kind == Some("pomodoro");
    let mut stmt = conn.prepare(
        "SELECT substr(s.started_at, 1, 10), SUM(s.seconds)
         FROM sessions s LEFT JOIN tasks t ON t.id = s.task_id
         WHERE ?1 IS NULL OR t.kind = ?1 OR (?2 AND t.kind IS NULL)
         GROUP BY 1",
    )?;
    let rows = stmt
        .query_map(params![kind, free_focus_is_pomodoro], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(date_grid(rows))
}

/// The tasks finished on `day`, earliest first.
pub fn done_on(conn: &Connection, day: NaiveDate) -> rusqlite::Result<Vec<Task>> {
    query_tasks(conn, "WHERE status = 'done' AND substr(completed_at, 1, 10) = ?1 ORDER BY completed_at", Some(day))
}

/// Focus seconds and completed sessions from `from` to `to`, both days included.
pub fn focus_between(conn: &Connection, from: NaiveDate, to: NaiveDate) -> rusqlite::Result<(i64, i64)> {
    conn.query_row(
        "SELECT COALESCE(SUM(seconds), 0), COALESCE(SUM(completed), 0) FROM sessions
         WHERE substr(started_at, 1, 10) BETWEEN ?1 AND ?2",
        params![from.to_string(), to.to_string()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

/// The Stats tab's status line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Not done.
    pub open: i64,
    /// Not done, due before today.
    pub overdue: i64,
    /// Not done reminders that haven't fired yet.
    pub reminders: i64,
    /// Done, all time.
    pub done: i64,
}

pub fn counts(conn: &Connection, today: NaiveDate) -> rusqlite::Result<Counts> {
    conn.query_row(
        "SELECT COALESCE(SUM(status != 'done'), 0),
                COALESCE(SUM(status != 'done' AND due_date < ?1), 0),
                COALESCE(SUM(status != 'done' AND kind = 'reminder' AND reminded = 0), 0),
                COALESCE(SUM(status = 'done'), 0)
         FROM tasks",
        params![today.to_string()],
        |r| Ok(Counts { open: r.get(0)?, overdue: r.get(1)?, reminders: r.get(2)?, done: r.get(3)? }),
    )
}

/// Split a newest-first session list into days. A session whose start doesn't parse as
/// `YYYY-MM-DD` is dropped rather than failing the view.
fn group_by_day(sessions: Vec<Session>) -> Vec<Day> {
    let mut days: Vec<Day> = Vec::new();
    for s in sessions {
        let day = s
            .started_at
            .get(..10)
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
        let Some(date) = day else { continue };
        match days.last_mut() {
            Some(last) if last.date == date => last.sessions.push(s),
            _ => days.push(Day { date, sessions: vec![s] }),
        }
    }
    days
}

/// Delete a task. Its focus sessions stay, unlinked (`ON DELETE SET NULL`): that time was
/// really focused, so stats, streaks and the heatmap don't change after the fact.
pub fn delete(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    // ids can be reused: a link to a deleted task must not attach to its successor
    conn.execute("UPDATE tasks SET spawned_from = NULL WHERE spawned_from = ?1", params![id])?;
    conn.execute("DELETE FROM tasks WHERE id = ?1", params![id])?;
    Ok(())
}

pub fn get_setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
        params![key, value],
    )?;
    Ok(())
}

/// A stored integer, or `default` when the key is missing or unparsable.
pub fn get_int(conn: &Connection, key: &str, default: i64) -> i64 {
    get_setting(conn, key)
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Total completed focus seconds logged on a task.
pub fn focus_total(conn: &Connection, id: i64) -> i64 {
    conn.query_row(
        "SELECT COALESCE(SUM(seconds), 0) FROM sessions WHERE task_id = ?1 AND completed = 1",
        [id],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

/// [`focus_total`] for every task at once: task id → completed focus seconds.
pub fn focus_totals(conn: &Connection) -> rusqlite::Result<std::collections::HashMap<i64, i64>> {
    conn.prepare(
        "SELECT task_id, SUM(seconds) FROM sessions
         WHERE task_id IS NOT NULL AND completed = 1 GROUP BY task_id",
    )?
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect()
}

/// The pomodoro timing from the settings table, defaults when keys are missing.
pub fn load_pomo_settings(conn: &Connection) -> Settings {
    let secs = |key: &str, default: i64| {
        Duration::from_secs(get_int(conn, key, default).max(1) as u64)
    };
    Settings {
        focus: secs("pomo_focus_sec", 1500),
        short: secs("pomo_short_sec", 300),
        long: secs("pomo_long_sec", 900),
        rounds: get_int(conn, "pomo_rounds", 4).max(1) as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    /// A task finished at `at`, and one still open, due `due`.
    fn seed(conn: &Connection, title: &str, done_at: Option<&str>, due: Option<&str>) {
        let t = add(conn, title, "pomodoro").unwrap();
        conn.execute(
            "UPDATE tasks SET status = CASE WHEN ?1 IS NULL THEN 'planned' ELSE 'done' END,
             completed_at = ?1, due_date = ?2 WHERE id = ?3",
            params![done_at, due, t.id],
        )
        .unwrap();
    }

    /// Like `seed`, but the task's kind is chosen: the heatmap filters by it.
    fn seed_kind(conn: &Connection, title: &str, kind: &str, done_at: Option<&str>) {
        let t = add(conn, title, kind).unwrap();
        conn.execute(
            "UPDATE tasks SET status = CASE WHEN ?1 IS NULL THEN 'planned' ELSE 'done' END,
             completed_at = ?1 WHERE id = ?2",
            params![done_at, t.id],
        )
        .unwrap();
    }

    #[test]
    fn repeats_land_on_the_next_matching_day() {
        // 2026-12-04 is a Friday, 12-05 Saturday
        assert_eq!(Repeat::Daily.next(day("2026-12-05"), day("2026-12-05")), day("2026-12-06"));
        assert_eq!(Repeat::Daily.next(day("2026-12-07"), day("2026-12-05")), day("2026-12-08"), "done early: after its date");
        assert_eq!(Repeat::Daily.next(day("2026-11-20"), day("2026-12-05")), day("2026-12-06"), "overdue: from today");
        assert_eq!(Repeat::Weekdays.next(day("2026-12-04"), day("2026-12-04")), day("2026-12-07"), "Friday → Monday");
        assert_eq!(Repeat::Weekdays.next(day("2026-12-02"), day("2026-12-02")), day("2026-12-03"));
        assert_eq!(Repeat::Weekly.next(day("2026-12-04"), day("2026-12-05")), day("2026-12-11"), "keeps its weekday");
        assert_eq!(Repeat::Weekly.next(day("2026-11-13"), day("2026-12-05")), day("2026-12-11"), "skips missed weeks");
    }

    #[test]
    fn repeat_names_round_trip() {
        for r in [Repeat::Daily, Repeat::Weekdays, Repeat::Weekly] {
            assert_eq!(Repeat::parse(r.as_str()), Some(r));
        }
        assert_eq!(Repeat::parse("nonsense"), None);
    }

    #[test]
    fn finishing_a_repeating_task_makes_the_next_one_once() {
        let conn = open_in_memory().unwrap();
        let t = add_with(&conn, "Stretch", "reminder", "neck", Some(day("2026-12-05")), NaiveTime::from_hms_opt(9, 0, 0), None, None).unwrap();
        set_repeat(&conn, t.id, Some(Repeat::Daily)).unwrap();
        set_done_on(&conn, t.id, true, day("2026-12-05")).unwrap();
        let next = upcoming(&conn, day("2026-12-05")).unwrap();
        assert_eq!(next.len(), 1);
        let n = &next[0];
        assert_eq!((n.title.as_str(), n.notes.as_str(), n.kind.as_str()), ("Stretch", "neck", "reminder"));
        assert_eq!((n.due, n.remind_time, n.repeat, n.reminded), (Some(day("2026-12-06")), t.remind_time, Some(Repeat::Daily), false));
        // reopened and finished again: still one next one
        set_done_on(&conn, t.id, false, day("2026-12-05")).unwrap();
        set_done_on(&conn, t.id, true, day("2026-12-05")).unwrap();
        assert_eq!(upcoming(&conn, day("2026-12-05")).unwrap().len(), 1);
    }

    #[test]
    fn a_one_off_task_makes_nothing_when_done() {
        let conn = open_in_memory().unwrap();
        let t = add_with(&conn, "once", "pomodoro", "", Some(day("2026-12-05")), None, None, None).unwrap();
        set_done_on(&conn, t.id, true, day("2026-12-05")).unwrap();
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }

    #[test]
    fn a_row_without_created_at_still_lists_and_fires() {
        let conn = open_in_memory().unwrap();
        conn.execute(
            "INSERT INTO tasks (title, kind, due_date, remind_time) VALUES ('bare', 'reminder', '2026-12-05', '09:00')",
            [],
        )
        .unwrap();
        let now = day("2026-12-05").and_hms_opt(9, 0, 0).unwrap();
        assert_eq!(due_reminders(&conn, now).unwrap().len(), 1);
        assert_eq!(due_until(&conn, day("2026-12-05")).unwrap().len(), 1, "and it lists under Today");
    }


    #[test]
    fn a_snoozed_reminder_fires_again_at_its_new_time() {
        let conn = open_in_memory().unwrap();
        let t = add_with(&conn, "ring", "reminder", "", Some(day("2026-12-05")), NaiveTime::from_hms_opt(9, 0, 0), None, None).unwrap();
        mark_reminded(&conn, t.id).unwrap();
        let later = day("2026-12-05").and_hms_opt(9, 10, 0).unwrap();
        snooze(&conn, t.id, later).unwrap();
        assert!(due_reminders(&conn, later - Duration::minutes(1)).unwrap().is_empty());
        let due = due_reminders(&conn, later).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].remind_at(), Some(later));
    }


    #[test]
    fn done_days_counts_finished_tasks_per_day() {
        let conn = open_in_memory().unwrap();
        seed(&conn, "a", Some("2026-12-01T09:00:00"), None);
        seed(&conn, "b", Some("2026-12-01T17:30:00"), None);
        seed(&conn, "c", Some("2026-12-03T08:00:00"), None);
        seed(&conn, "open", None, None);
        let days = done_days(&conn).unwrap();
        assert_eq!(days.into_iter().collect::<Vec<_>>(), [(day("2026-12-01"), 2), (day("2026-12-03"), 1)]);
    }

    #[test]
    fn focus_days_sums_seconds_per_day() {
        let conn = open_in_memory().unwrap();
        add_session(&conn, None, "2026-12-01T10:00:00", "", 1500, true).unwrap();
        add_session(&conn, None, "2026-12-01T14:00:00", "", 600, false).unwrap();
        add_session(&conn, None, "2026-12-03T10:00:00", "", 1500, true).unwrap();
        let days = focus_days(&conn).unwrap();
        assert_eq!(days.into_iter().collect::<Vec<_>>(), [(day("2026-12-01"), 2100), (day("2026-12-03"), 1500)]);
    }

    #[test]
    fn done_days_filtered_matches_the_manual_per_kind_counts() {
        let conn = db();
        seed_kind(&conn, "p1", "pomodoro", Some("2026-12-01T09:00:00"));
        seed_kind(&conn, "p2", "pomodoro", Some("2026-12-01T17:00:00"));
        seed_kind(&conn, "r1", "reminder", Some("2026-12-03T09:00:00"));
        seed_kind(&conn, "open", "reminder", None);
        // each filter equals the plain row count for that kind
        let mut stmt =
            conn.prepare("SELECT COUNT(*) FROM tasks WHERE status = 'done' AND kind = ?1").unwrap();
        for kind in ["pomodoro", "reminder"] {
            let manual: i64 = stmt.query_row(params![kind], |r| r.get(0)).unwrap();
            let days = done_days_filtered(&conn, Some(kind)).unwrap();
            assert_eq!(days.values().sum::<i64>(), manual, "kind = {kind}");
        }
        // and the days land where the seed put them
        assert_eq!(
            done_days_filtered(&conn, Some("pomodoro")).unwrap().into_iter().collect::<Vec<_>>(),
            [(day("2026-12-01"), 2)]
        );
        assert_eq!(
            done_days_filtered(&conn, Some("reminder")).unwrap().into_iter().collect::<Vec<_>>(),
            [(day("2026-12-03"), 1)]
        );
        // None is the unfiltered grid
        assert_eq!(done_days_filtered(&conn, None).unwrap(), done_days(&conn).unwrap());
        assert_eq!(
            done_days_filtered(&conn, None).unwrap().into_iter().collect::<Vec<_>>(),
            [(day("2026-12-01"), 2), (day("2026-12-03"), 1)]
        );
    }

    #[test]
    fn focus_days_filtered_pomodoro_matches_unfiltered_when_only_pomodoro_sessions_exist() {
        let conn = db();
        let p = add(&conn, "write", "pomodoro").unwrap().id;
        add_session(&conn, Some(p), "2026-12-01T10:00:00", "", 1500, true).unwrap();
        add_session(&conn, None, "2026-12-01T14:00:00", "", 600, false).unwrap(); // free focus
        add_session(&conn, Some(p), "2026-12-02T10:00:00", "", 900, true).unwrap();
        let all = focus_days(&conn).unwrap();
        assert_eq!(focus_days_filtered(&conn, None).unwrap(), all);
        assert_eq!(
            focus_days_filtered(&conn, Some("pomodoro")).unwrap(),
            all,
            "free focus counts toward the pomodoro grid"
        );
    }

    #[test]
    fn focus_days_filtered_by_reminder_reads_only_reminder_linked_sessions() {
        let conn = db();
        let p = add(&conn, "write", "pomodoro").unwrap().id;
        add_session(&conn, Some(p), "2026-12-01T10:00:00", "", 1500, true).unwrap();
        add_session(&conn, None, "2026-12-01T14:00:00", "", 600, true).unwrap();
        // reminders cannot host focus, so the app itself can produce no such session
        assert!(
            focus_days_filtered(&conn, Some("reminder")).unwrap().is_empty(),
            "an empty grid while nothing links to a reminder"
        );
        // a session row pointed at a reminder (only possible by hand) reads back under its kind
        let r = add(&conn, "ring", "reminder").unwrap().id;
        add_session(&conn, Some(r), "2026-12-03T09:00:00", "", 60, true).unwrap();
        assert_eq!(
            focus_days_filtered(&conn, Some("reminder")).unwrap().into_iter().collect::<Vec<_>>(),
            [(day("2026-12-03"), 60)]
        );
        // it never leaks into the pomodoro filter, but stays in the unfiltered grid
        assert!(!focus_days_filtered(&conn, Some("pomodoro")).unwrap().contains_key(&day("2026-12-03")));
        assert_eq!(focus_days_filtered(&conn, None).unwrap().get(&day("2026-12-03")), Some(&60));
    }

    #[test]
    fn done_on_lists_one_days_finished_tasks_in_order() {
        let conn = open_in_memory().unwrap();
        seed(&conn, "late", Some("2026-12-01T17:30:00"), None);
        seed(&conn, "early", Some("2026-12-01T09:00:00"), None);
        seed(&conn, "other day", Some("2026-12-02T09:00:00"), None);
        let titles: Vec<String> = done_on(&conn, day("2026-12-01")).unwrap().into_iter().map(|t| t.title).collect();
        assert_eq!(titles, ["early", "late"]);
    }

    #[test]
    fn focus_totals_match_focus_total_per_task() {
        let conn = open_in_memory().unwrap();
        let a = add(&conn, "a", "pomodoro").unwrap().id;
        let b = add(&conn, "b", "pomodoro").unwrap().id;
        add_session(&conn, Some(a), "2026-12-01T10:00:00", "", 1500, true).unwrap();
        add_session(&conn, Some(a), "2026-12-01T11:00:00", "", 300, true).unwrap();
        add_session(&conn, Some(a), "2026-12-01T12:00:00", "", 999, false).unwrap();
        add_session(&conn, Some(b), "2026-12-01T13:00:00", "", 700, false).unwrap();
        add_session(&conn, None, "2026-12-01T14:00:00", "", 1500, true).unwrap();
        let totals = focus_totals(&conn).unwrap();
        assert_eq!(totals.get(&a), Some(&1800));
        assert_eq!(totals.get(&a).copied(), Some(focus_total(&conn, a)));
        assert_eq!(
            totals.get(&b),
            None,
            "only abandoned sessions: no entry, reads as 0"
        );
        assert_eq!(totals.len(), 1);
    }

    #[test]
    fn focus_between_sums_sessions_in_the_date_range() {
        let conn = open_in_memory().unwrap();
        add_session(&conn, None, "2026-11-30T10:00:00", "", 1500, true).unwrap();
        add_session(&conn, None, "2026-12-01T10:00:00", "", 1500, true).unwrap();
        add_session(&conn, None, "2026-12-02T10:00:00", "", 600, false).unwrap();
        add_session(&conn, None, "2026-12-03T10:00:00", "", 1500, true).unwrap();
        // inclusive both ends; a stopped-early session counts its time, not as a session
        assert_eq!(focus_between(&conn, day("2026-12-01"), day("2026-12-02")).unwrap(), (2100, 1));
    }

    #[test]
    fn counts_split_tasks_by_status() {
        let conn = open_in_memory().unwrap();
        seed(&conn, "done", Some("2026-12-01T09:00:00"), None);
        seed(&conn, "overdue", None, Some("2026-12-04"));
        seed(&conn, "due today", None, Some("2026-12-05"));
        seed(&conn, "someday", None, None);
        add_with(&conn, "ring", "reminder", "", Some(day("2026-12-06")), NaiveTime::from_hms_opt(9, 0, 0), None, None).unwrap();
        let rang = add_with(&conn, "rang", "reminder", "", Some(day("2026-12-05")), NaiveTime::from_hms_opt(8, 0, 0), None, None).unwrap();
        mark_reminded(&conn, rang.id).unwrap();
        let c = counts(&conn, day("2026-12-05")).unwrap();
        assert_eq!(c, Counts { open: 5, overdue: 1, reminders: 1, done: 1 });
    }

    fn db() -> Connection {
        open_in_memory().unwrap()
    }

    fn date(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    /// Read one task back by id.
    fn get(conn: &Connection, id: i64) -> Task {
        conn.query_row(&format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1"), params![id], task_row).unwrap()
    }

    fn titles(tasks: &[Task]) -> Vec<&str> {
        tasks.iter().map(|t| t.title.as_str()).collect()
    }

    /// Five tasks around `today`: overdue, today, tomorrow, undated, and one done.
    fn sample(conn: &Connection, today: NaiveDate) {
        for (title, due) in [
            ("overdue", Some(today - Duration::days(1))),
            ("today", Some(today)),
            ("tomorrow", Some(today + Duration::days(1))),
            ("someday", None),
        ] {
            let id = add(conn, title, "pomodoro").unwrap().id;
            update(conn, id, title, "", due, None).unwrap();
        }
        set_done(conn, add(conn, "finished", "pomodoro").unwrap().id, true).unwrap();
    }

    #[test]
    fn open_in_memory_creates_the_three_tables() {
        let conn = db();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
                 AND name IN ('tasks','sessions','settings')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 3);
    }

    #[test]
    fn add_returns_a_planned_task_with_a_timestamp() {
        let conn = db();
        let t = add(&conn, "  Write the plan  ", "pomodoro").unwrap();
        assert_eq!((t.id, t.title.as_str(), t.status.as_str()), (1, "Write the plan", "planned"));
        assert!(t.due.is_none() && t.completed_at.is_none());
        assert_eq!(t.created_at.len(), 19);
    }

    #[test]
    fn update_changes_title_notes_and_due_date() {
        let conn = db();
        let id = add(&conn, "a", "pomodoro").unwrap().id;
        update(&conn, id, " A ", "notes", Some(date("2026-12-24")), None).unwrap();
        let t = get(&conn, id);
        assert_eq!((t.title.as_str(), t.notes.as_str(), t.due), ("A", "notes", Some(date("2026-12-24"))));
        update(&conn, id, "A", "", None, None).unwrap();
        assert_eq!(get(&conn, id).due, None);
    }

    #[test]
    fn reopening_returns_a_task_to_planned() {
        let conn = db();
        let id = add(&conn, "a", "pomodoro").unwrap().id;
        set_done(&conn, id, true).unwrap();
        set_done(&conn, id, false).unwrap();
        let t = get(&conn, id);
        assert_eq!((t.status.as_str(), t.completed_at), ("planned", None));
    }

    #[test]
    fn today_lists_open_tasks_due_today_or_earlier() {
        let conn = db();
        sample(&conn, date("2026-12-10"));
        assert_eq!(titles(&due_until(&conn, date("2026-12-10")).unwrap()), vec!["overdue", "today"]);
    }

    #[test]
    fn upcoming_lists_later_tasks_then_undated_ones() {
        let conn = db();
        sample(&conn, date("2026-12-10"));
        assert_eq!(
            titles(&upcoming(&conn, date("2026-12-10")).unwrap()),
            vec!["tomorrow", "someday"]
        );
    }

    #[test]
    fn done_lists_newest_completion_first() {
        let conn = db();
        let a = add(&conn, "a", "pomodoro").unwrap().id;
        let b = add(&conn, "b", "pomodoro").unwrap().id;
        set_done(&conn, a, true).unwrap();
        set_done(&conn, b, true).unwrap();
        // `now()` has one-second resolution: backdate a so the order is not a coin toss
        conn.execute(
            "UPDATE tasks SET completed_at = '2026-01-01T00:00:00' WHERE id = ?1",
            params![a],
        )
        .unwrap();
        assert_eq!(titles(&done(&conn).unwrap()), vec!["b", "a"]);
    }

    #[test]
    fn only_one_task_is_the_focus_target() {
        let conn = db();
        let a = add(&conn, "a", "pomodoro").unwrap().id;
        let b = add(&conn, "b", "pomodoro").unwrap().id;
        set_active(&conn, Some(a)).unwrap();
        assert_eq!(active(&conn).unwrap().unwrap().id, a);
        set_active(&conn, Some(b)).unwrap();
        assert_eq!(active(&conn).unwrap().unwrap().id, b);
        assert_eq!(open_tasks(&conn).unwrap()[0].status, "planned");
        set_active(&conn, None).unwrap();
        assert!(active(&conn).unwrap().is_none());
    }

    #[test]
    fn a_done_task_cannot_become_the_focus_target() {
        let conn = db();
        let a = add(&conn, "a", "pomodoro").unwrap().id;
        let b = add(&conn, "b", "pomodoro").unwrap().id;
        set_active(&conn, Some(a)).unwrap();
        set_done(&conn, b, true).unwrap();
        set_active(&conn, Some(b)).unwrap();
        // the current target is left alone
        assert_eq!(active(&conn).unwrap().unwrap().id, a);
    }

    #[test]
    fn deleting_a_task_keeps_its_focus_time_in_the_stats() {
        let conn = db();
        let id = add(&conn, "a", "pomodoro").unwrap().id;
        let other = add(&conn, "keep", "pomodoro").unwrap().id;
        add_session(&conn, Some(id), "2026-12-04T10:00:00", "2026-12-04T10:25:00", 1500, true).unwrap();
        add_session(&conn, Some(other), "2026-12-04T11:00:00", "2026-12-04T11:25:00", 1500, true).unwrap();
        delete(&conn, id).unwrap();
        assert_eq!(titles(&open_tasks(&conn).unwrap()), vec!["keep"]);
        let (left, unlinked): (i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(task_id IS NULL), 0) FROM sessions",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        assert_eq!((left, unlinked), (2, 1), "the deleted task's session stays, unlinked");
        assert_eq!(stats(&conn, day("2026-12-04")).unwrap().minutes, 50);
    }

    #[test]
    fn a_stopped_last_round_keeps_the_stints_credit() {
        let conn = db();
        let id = add(&conn, "a", "pomodoro").unwrap().id;
        add_session(&conn, Some(id), "2026-12-04T10:00:00", "2026-12-04T10:25:00", 1500, true).unwrap();
        add_session(&conn, Some(id), "2026-12-04T10:30:00", "2026-12-04T10:35:00", 300, false).unwrap();
        assert_eq!(focus_total(&conn, id), 1800);
        assert_eq!(stats(&conn, day("2026-12-04")).unwrap().sessions, 1);
    }

    #[test]
    fn coalescing_old_history_keeps_the_stints_credit() {
        let conn = db();
        let id = add(&conn, "a", "pomodoro").unwrap().id;
        for (start, end, secs, done) in [
            ("2026-12-04T10:00:00", "2026-12-04T10:25:00", 1500, 1),
            ("2026-12-04T10:30:00", "2026-12-04T10:35:00", 300, 0),
        ] {
            conn.execute(
                "INSERT INTO sessions (task_id, started_at, ended_at, seconds, completed) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, start, end, secs, done],
            ).unwrap();
        }
        assert_eq!(coalesce_history(&conn).unwrap(), 1);
        assert_eq!(focus_total(&conn, id), 1800);
    }

    #[test]
    fn undoing_a_repeating_task_takes_back_its_untouched_next_one() {
        let conn = db();
        let t = add_with(&conn, "Stretch", "pomodoro", "", Some(day("2026-12-05")), None, None, None).unwrap();
        set_repeat(&conn, t.id, Some(Repeat::Daily)).unwrap();
        set_done_on(&conn, t.id, true, day("2026-12-05")).unwrap();
        set_done_on(&conn, t.id, false, day("2026-12-05")).unwrap();
        let open: Vec<_> = due_until(&conn, day("2026-12-06")).unwrap();
        assert_eq!(open.iter().map(|t| t.id).collect::<Vec<_>>(), vec![t.id], "no duplicate left");
    }

    #[test]
    fn a_next_one_already_worked_on_survives_the_undo() {
        let conn = db();
        let t = add_with(&conn, "Stretch", "pomodoro", "", Some(day("2026-12-05")), None, None, None).unwrap();
        set_repeat(&conn, t.id, Some(Repeat::Daily)).unwrap();
        set_done_on(&conn, t.id, true, day("2026-12-05")).unwrap();
        let next = upcoming(&conn, day("2026-12-05")).unwrap()[0].id;
        add_session(&conn, Some(next), "2026-12-05T10:00:00", "2026-12-05T10:25:00", 1500, true).unwrap();
        set_done_on(&conn, t.id, false, day("2026-12-05")).unwrap();
        assert!(task_exists(&conn, next).unwrap());
    }

    #[test]
    fn two_repeating_tasks_with_one_title_each_make_their_next_one() {
        let conn = db();
        let a = add_with(&conn, "Water", "pomodoro", "", Some(day("2026-12-05")), None, None, None).unwrap();
        let b = add_with(&conn, "Water", "pomodoro", "", Some(day("2026-12-05")), None, None, None).unwrap();
        for t in [&a, &b] {
            set_repeat(&conn, t.id, Some(Repeat::Daily)).unwrap();
        }
        set_done_on(&conn, a.id, true, day("2026-12-05")).unwrap();
        set_done_on(&conn, b.id, true, day("2026-12-05")).unwrap();
        assert_eq!(upcoming(&conn, day("2026-12-05")).unwrap().len(), 2);
    }

    #[test]
    fn a_session_for_a_missing_task_is_stored_without_one() {
        let conn = db();
        add_session(&conn, Some(999), "2026-12-04T10:00:00", "2026-12-04T10:25:00", 1500, true).unwrap();
        let task_id: Option<i64> = conn.query_row("SELECT task_id FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(task_id, None);
    }

    #[test]
    fn history_groups_by_day_newest_first_and_sums_the_time() {
        let conn = db();
        let id = add(&conn, "a", "pomodoro").unwrap().id;
        add_session(&conn, Some(id), "2026-12-04T14:05:00", "2026-12-04T14:30:00", 1500, true).unwrap();
        add_session(&conn, None, "2026-12-04T10:00:00", "2026-12-04T10:12:00", 720, false).unwrap();
        add_session(&conn, Some(id), "2026-12-03T09:00:00", "2026-12-03T09:25:00", 1500, true).unwrap();
        // before `since`: not part of the view
        add_session(&conn, Some(id), "2026-11-20T09:00:00", "2026-11-20T09:25:00", 1500, true).unwrap();
        let days = history(&conn, date("2026-12-01")).unwrap();
        assert_eq!(
            days.iter().map(|d| d.date).collect::<Vec<_>>(),
            vec![date("2026-12-04"), date("2026-12-03")]
        );
        assert_eq!(
            days.iter().map(|d| d.sessions.iter().map(|s| s.seconds).sum::<i64>()).collect::<Vec<_>>(),
            vec![2220, 1500]
        );
        assert_eq!(
            (days[0].sessions[0].task_title.as_deref(), days[0].sessions[1].task_title.as_deref()),
            (Some("a"), None)
        );
    }


    #[test]
    fn tasks_come_as_pomodoro_or_reminder() {
        let conn = db();
        assert_eq!(add(&conn, "a", "pomodoro").unwrap().kind, "pomodoro");
        assert_eq!(add(&conn, "r", "reminder").unwrap().kind, "reminder");
        // anything unknown reads as a pomodoro task
        assert_eq!(add(&conn, "x", "nonsense").unwrap().kind, "pomodoro");
        // both kinds are ordinary tasks: same lists, same due dates
        assert_eq!(titles(&upcoming(&conn, date("2026-12-10")).unwrap()), vec!["a", "r", "x"]);
    }

    #[test]
    fn reminder_tasks_cannot_be_the_focus_target() {
        let conn = db();
        let r = add(&conn, "r", "reminder").unwrap().id;
        let p = add(&conn, "p", "pomodoro").unwrap().id;
        set_active(&conn, Some(r)).unwrap();
        assert!(active(&conn).unwrap().is_none());
        set_active(&conn, Some(p)).unwrap();
        assert_eq!(active(&conn).unwrap().unwrap().id, p);
        // the selector offers pomodoro tasks only
        assert_eq!(titles(&open_tasks(&conn).unwrap()), vec!["p"]);
    }

    #[test]
    fn settings_round_trip_and_fall_back() {
        let conn = db();
        assert_eq!(get_setting(&conn, "ui_tab"), None);
        set_setting(&conn, "ui_tab", "pomodoro").unwrap();
        set_setting(&conn, "ui_tab", "tasks").unwrap();
        assert_eq!(get_setting(&conn, "ui_tab").as_deref(), Some("tasks"));
        assert_eq!(get_int(&conn, "pomo_rounds", 4), 4);
        set_setting(&conn, "pomo_rounds", "6").unwrap();
        assert_eq!(get_int(&conn, "pomo_rounds", 4), 6);
        set_setting(&conn, "pomo_rounds", "six").unwrap();
        assert_eq!(get_int(&conn, "pomo_rounds", 4), 4);
    }

    #[test]
    fn a_corrupt_due_date_reads_as_undated() {
        let conn = db();
        let id = add(&conn, "a", "pomodoro").unwrap().id;
        conn.execute("UPDATE tasks SET due_date = 'soon' WHERE id = ?1", params![id]).unwrap();
        assert_eq!(upcoming(&conn, date("2026-12-10")).unwrap()[0].due, None);
    }

    fn session(conn: &Connection, started: &str, seconds: i64, completed: bool) {
        add_session(conn, None, started, started, seconds, completed).unwrap();
    }

    #[test]
    fn stats_of_an_empty_database_are_zero() {
        assert_eq!(stats(&db(), date("2026-12-05")).unwrap(), Stats { minutes: 0, sessions: 0, streak: 0 });
    }

    #[test]
    fn today_counts_every_minute_but_only_completed_sessions() {
        let conn = db();
        session(&conn, "2026-12-05T09:00:00", 1500, true);
        session(&conn, "2026-12-05T10:00:00", 600, false);
        session(&conn, "2026-12-04T10:00:00", 1500, true);
        let s = stats(&conn, date("2026-12-05")).unwrap();
        assert_eq!((s.minutes, s.sessions), (35, 1));
    }

    #[test]
    fn the_streak_runs_back_over_consecutive_days_and_a_gap_ends_it() {
        let conn = db();
        for day in ["2026-12-05", "2026-12-04", "2026-12-03", "2026-12-01"] {
            session(&conn, &format!("{day}T09:00:00"), 1500, true);
        }
        // stopped early does not keep a streak alive
        session(&conn, "2026-12-02T09:00:00", 600, false);
        assert_eq!(stats(&conn, date("2026-12-05")).unwrap().streak, 3);
    }

    #[test]
    fn with_nothing_yet_today_the_streak_counts_from_yesterday() {
        let conn = db();
        session(&conn, "2026-12-04T09:00:00", 1500, true);
        session(&conn, "2026-12-03T09:00:00", 1500, true);
        assert_eq!(stats(&conn, date("2026-12-05")).unwrap().streak, 2);
        assert_eq!(stats(&conn, date("2026-12-06")).unwrap().streak, 0);
    }

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").unwrap()
    }

    fn time(s: &str) -> Option<NaiveTime> {
        NaiveTime::parse_from_str(s, "%H:%M").ok()
    }

    #[test]
    fn a_task_is_added_whole_in_one_write() {
        let conn = db();
        let t = add_with(&conn, " Call mum ", "reminder", "about Sunday", Some(date("2026-12-09")), time("15:30"), None, None).unwrap();
        assert_eq!((t.title.as_str(), t.kind.as_str(), t.notes.as_str()), ("Call mum", "reminder", "about Sunday"));
        assert_eq!((t.due, t.remind_time, t.reminded), (Some(date("2026-12-09")), time("15:30"), false));
        assert_eq!(t.remind_at(), Some(at("2026-12-09T15:30")));
        // a timer task never carries a reminder time
        let t = add_with(&conn, "Write", "pomodoro", "", Some(date("2026-12-09")), time("15:30"), None, None).unwrap();
        assert_eq!((t.remind_time, t.remind_at()), (None, None));
    }

    #[test]
    fn only_open_unfired_reminders_whose_time_passed_are_due() {
        let conn = db();
        let due = add_with(&conn, "due", "reminder", "", Some(date("2026-12-05")), time("10:00"), None, None).unwrap();
        add_with(&conn, "later", "reminder", "", Some(date("2026-12-05")), time("10:01"), None, None).unwrap();
        let done = add_with(&conn, "done", "reminder", "", Some(date("2026-12-04")), time("09:00"), None, None).unwrap();
        set_done(&conn, done.id, true).unwrap();
        add_with(&conn, "timer", "pomodoro", "", Some(date("2026-12-04")), None, None, None).unwrap();
        let now = at("2026-12-05T10:00");
        assert_eq!(titles(&due_reminders(&conn, now).unwrap()), vec!["due"]);
        mark_reminded(&conn, due.id).unwrap();
        assert!(due_reminders(&conn, now).unwrap().is_empty(), "fires once");
        assert_eq!(next_reminder(&conn, now).unwrap(), Some(at("2026-12-05T10:01")));
    }

    #[test]
    fn rescheduling_a_reminder_lets_it_fire_again() {
        let conn = db();
        let t = add_with(&conn, "r", "reminder", "", Some(date("2026-12-05")), time("10:00"), None, None).unwrap();
        mark_reminded(&conn, t.id).unwrap();
        // saving without a change keeps it fired
        update(&conn, t.id, "r2", "", Some(date("2026-12-05")), time("10:00")).unwrap();
        assert!(get(&conn, t.id).reminded);
        update(&conn, t.id, "r2", "", Some(date("2026-12-05")), time("11:00")).unwrap();
        assert!(!get(&conn, t.id).reminded);
        assert_eq!(get(&conn, t.id).remind_time, time("11:00"));
    }

    #[test]
    fn an_old_database_gains_the_new_columns() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tasks(id INTEGER PRIMARY KEY, title TEXT NOT NULL, notes TEXT DEFAULT '',
             status TEXT DEFAULT 'planned', due_date TEXT, created_at TEXT, completed_at TEXT,
             sort_order INTEGER DEFAULT 0);
             INSERT INTO tasks (title, created_at) VALUES ('old', '2026-01-01T00:00:00');",
        )
        .unwrap();
        init(&conn).unwrap();
        let t = get(&conn, 1);
        assert_eq!((t.kind.as_str(), t.remind_time, t.reminded), ("pomodoro", None, false));
        init(&conn).unwrap(); // a second open changes nothing
    }

    #[test]
    fn an_old_database_gains_reminded_at_null_for_legacy_rows() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tasks(id INTEGER PRIMARY KEY, title TEXT NOT NULL, notes TEXT DEFAULT '',
             status TEXT DEFAULT 'planned', due_date TEXT, created_at TEXT, completed_at TEXT,
             sort_order INTEGER DEFAULT 0);
             INSERT INTO tasks (title, created_at) VALUES ('old', '2026-01-01T00:00:00');",
        )
        .unwrap();
        init(&conn).unwrap();
        let reminded_at: Option<String> = conn
            .query_row("SELECT reminded_at FROM tasks WHERE title = 'old'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(reminded_at, None, "legacy rows read back with reminded_at NULL");
    }

    #[test]
    fn reopening_the_database_adds_reminded_at_once_and_keeps_the_index() {
        let path = std::env::temp_dir().join(format!(
            "desk-buddy-migration-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let first = open(&path).unwrap();
        drop(first); // open, then close
        let reopened = open(&path).unwrap(); // a plain ALTER would fail here: duplicate column
        drop(reopened);
        let conn = Connection::open(&path).unwrap();
        let columns: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_table_info('tasks') WHERE name = 'reminded_at'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(columns, 1, "the column is added exactly once");
        let indexes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_tasks_done_kind_date'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(indexes, 1, "the covering index exists after open");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn mark_reminded_stamps_when_the_reminder_fired() {
        let conn = db();
        let t = add_with(&conn, "ring", "reminder", "", Some(day("2026-12-05")), time("09:00"), None, None).unwrap();
        let before: Option<String> = conn
            .query_row("SELECT reminded_at FROM tasks WHERE id = ?1", params![t.id], |r| r.get(0))
            .unwrap();
        assert_eq!(before, None, "nothing stamped before the fire");
        mark_reminded(&conn, t.id).unwrap();
        let (reminded_at, reminded): (Option<String>, i64) = conn
            .query_row(
                "SELECT reminded_at, reminded FROM tasks WHERE id = ?1",
                params![t.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(reminded, 1);
        let stamp = reminded_at.expect("the fire path stamps reminded_at");
        NaiveDateTime::parse_from_str(&stamp, "%Y-%m-%dT%H:%M:%S").expect("the stamp is a local timestamp");
    }

    #[test]
    fn converting_the_focus_target_to_a_reminder_clears_active() {
        let conn = db();
        let p = add(&conn, "focus me", "pomodoro").unwrap().id;
        let other = add(&conn, "other", "pomodoro").unwrap().id;
        set_active(&conn, Some(p)).unwrap();
        set_kind(&conn, p, "reminder", time("09:30")).unwrap();
        let t = get(&conn, p);
        assert_eq!(
            (t.kind.as_str(), t.remind_time, t.reminded, t.status.as_str()),
            ("reminder", time("09:30"), false, "planned"),
            "the focus target is demoted cleanly"
        );
        assert!(active(&conn).unwrap().is_none(), "no active target left");
        // a conversion that concerns nothing active leaves the target alone
        set_active(&conn, Some(other)).unwrap();
        set_kind(&conn, p, "pomodoro", None).unwrap();
        assert_eq!(active(&conn).unwrap().unwrap().id, other);
    }

    #[test]
    fn converting_to_a_timer_clears_the_reminder_bits_and_back() {
        let conn = db();
        let r = add_with(&conn, "ring", "reminder", "call back", Some(day("2026-12-05")), time("09:00"), None, None).unwrap();
        mark_reminded(&conn, r.id).unwrap();
        set_kind(&conn, r.id, "pomodoro", None).unwrap();
        let t = get(&conn, r.id);
        assert_eq!(
            (t.kind.as_str(), t.remind_time, t.reminded),
            ("pomodoro", None, false),
            "a timer never carries a reminder time"
        );
        assert_eq!(t.due, Some(day("2026-12-05")), "due date untouched");
        assert_eq!(t.notes.as_str(), "call back", "notes untouched");
        assert_eq!(due_reminders(&conn, at("2026-12-05T09:00")).unwrap().len(), 0, "it no longer fires");
        // back to a reminder: fresh arm, the time is set again
        set_kind(&conn, r.id, "reminder", time("10:00")).unwrap();
        let t = get(&conn, r.id);
        assert_eq!((t.kind.as_str(), t.remind_time, t.reminded), ("reminder", time("10:00"), false));
        // an unknown kind reads as pomodoro, like add
        set_kind(&conn, r.id, "nonsense", None).unwrap();
        assert_eq!(get(&conn, r.id).kind, "pomodoro");
    }

    #[test]
    fn resaving_a_reminder_without_changing_its_time_keeps_it_fired() {
        let conn = db();
        let r = add_with(&conn, "ring", "reminder", "", Some(day("2026-12-05")), time("09:00"), None, None).unwrap();
        mark_reminded(&conn, r.id).unwrap();
        set_kind(&conn, r.id, "reminder", time("09:00")).unwrap();
        assert!(get(&conn, r.id).reminded, "same time: stays fired");
        set_kind(&conn, r.id, "reminder", time("10:00")).unwrap();
        assert!(!get(&conn, r.id).reminded, "new time: re-arms");
    }

    #[test]
    fn set_kind_of_a_missing_task_is_an_error() {
        let conn = db();
        assert!(matches!(set_kind(&conn, 999, "reminder", None), Err(rusqlite::Error::QueryReturnedNoRows)));
    }

    #[test]
    fn the_focus_plan_columns_round_trip_and_legacy_rows_read_null() {
        let conn = db();
        // a planned task with a focus plan
        let t = add_with(&conn, "Deep work", "pomodoro", "", None, None, Some(2), Some(1200)).unwrap();
        let t = get(&conn, t.id);
        assert_eq!((t.rounds, t.break_secs), (Some(2), Some(1200)));
        // no plan: the columns are NULL and read back as None
        let plain = add(&conn, "plain", "pomodoro").unwrap();
        let plain = get(&conn, plain.id);
        assert_eq!((plain.rounds, plain.break_secs), (None, None));
        // reminders never carry a plan, whatever the caller passed
        let r = add_with(&conn, "ring", "reminder", "", Some(date("2026-12-05")), time("09:00"), Some(3), Some(600)).unwrap();
        assert_eq!((r.rounds, r.break_secs), (None, None), "a reminder has no focus plan");
        // negative junk reads as no plan instead of a nonsense plan
        conn.execute("UPDATE tasks SET rounds = -3, break_sec = -5 WHERE id = ?1", params![t.id]).unwrap();
        let junk = get(&conn, t.id);
        assert_eq!(junk.rounds, None, "a negative rounds reads as no plan");
        assert_eq!(junk.break_secs, None, "a negative break reads as no plan");
        // rows from before the columns existed read NULL, not an error
        let old = Connection::open_in_memory().unwrap();
        old.execute_batch(
            "CREATE TABLE tasks(id INTEGER PRIMARY KEY, title TEXT NOT NULL, notes TEXT DEFAULT '',
             status TEXT DEFAULT 'planned', due_date TEXT, created_at TEXT, completed_at TEXT,
             sort_order INTEGER DEFAULT 0);
             INSERT INTO tasks (title, created_at) VALUES ('old', '2026-01-01T00:00:00');",
        )
        .unwrap();
        init(&old).unwrap();
        let legacy = get(&old, 1);
        assert_eq!((legacy.rounds, legacy.break_secs), (None, None), "legacy rows read NULL");
    }

    #[test]
    fn reopening_the_database_adds_the_focus_plan_columns_exactly_once() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tasks(id INTEGER PRIMARY KEY, title TEXT NOT NULL, notes TEXT DEFAULT '',
             status TEXT DEFAULT 'planned', due_date TEXT, created_at TEXT, completed_at TEXT,
             sort_order INTEGER DEFAULT 0);
             INSERT INTO tasks (title, created_at) VALUES ('old', '2026-01-01T00:00:00');",
        )
        .unwrap();
        init(&conn).unwrap();
        let columns: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('tasks') WHERE name IN ('rounds', 'break_sec')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(columns, 2, "both plan columns exist");
        init(&conn).unwrap(); // a second open changes nothing
        let columns: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('tasks') WHERE name IN ('rounds', 'break_sec')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(columns, 2, "the columns are added exactly once");
    }

    #[test]
    fn set_focus_plan_stores_clears_and_keeps_reminders_plan_free() {
        let conn = db();
        let t = add(&conn, "deep", "pomodoro").unwrap();
        set_focus_plan(&conn, t.id, Some(3), Some(900)).unwrap();
        let t = get(&conn, t.id);
        assert_eq!((t.rounds, t.break_secs), (Some(3), Some(900)));
        // each half clears on its own
        set_focus_plan(&conn, t.id, None, Some(900)).unwrap();
        assert_eq!((get(&conn, t.id).rounds, get(&conn, t.id).break_secs), (None, Some(900)));
        set_focus_plan(&conn, t.id, Some(5), None).unwrap();
        assert_eq!((get(&conn, t.id).rounds, get(&conn, t.id).break_secs), (Some(5), None));
        // None clears both: the task follows the globals again
        set_focus_plan(&conn, t.id, None, None).unwrap();
        assert_eq!((get(&conn, t.id).rounds, get(&conn, t.id).break_secs), (None, None));
        // a reminder never keeps a plan
        let r = add(&conn, "ring", "reminder").unwrap();
        set_focus_plan(&conn, r.id, Some(3), Some(900)).unwrap();
        assert_eq!((get(&conn, r.id).rounds, get(&conn, r.id).break_secs), (None, None));
        // converting a planned timer to a reminder drops the plan
        set_focus_plan(&conn, t.id, Some(2), Some(1200)).unwrap();
        set_kind(&conn, t.id, "reminder", None).unwrap();
        let converted = get(&conn, t.id);
        assert_eq!(
            (converted.rounds, converted.break_secs),
            (None, None),
            "a reminder has no focus plan"
        );
    }

    #[test]
    fn a_repeating_task_hands_its_plan_to_the_next_one() {
        let conn = db();
        let t = add_with(&conn, "daily deep", "pomodoro", "", Some(day("2026-12-05")), None, Some(2), Some(1500)).unwrap();
        set_repeat(&conn, t.id, Some(Repeat::Daily)).unwrap();
        set_done_on(&conn, t.id, true, day("2026-12-05")).unwrap();
        let next = &upcoming(&conn, day("2026-12-05")).unwrap()[0];
        assert_eq!(
            (next.rounds, next.break_secs),
            (Some(2), Some(1500)),
            "the next one inherits the plan"
        );
    }

    #[test]
    fn task_rows_carry_when_the_reminder_fired_and_legacy_rows_read_null() {
        let conn = db();
        let t = add_with(&conn, "ring", "reminder", "", Some(day("2026-12-05")), time("09:00"), None, None).unwrap();
        assert_eq!(get(&conn, t.id).reminded_at, None, "unfired: no stamp yet");
        mark_reminded(&conn, t.id).unwrap();
        let fired = get(&conn, t.id);
        assert!(fired.reminded);
        let stamp = fired.reminded_at.expect("a fired reminder carries its fired time");
        NaiveDateTime::parse_from_str(&stamp, "%Y-%m-%dT%H:%M:%S")
            .expect("the stamp is a local timestamp");
        // rows from before the column existed read back with no stamp, not an error
        let old = Connection::open_in_memory().unwrap();
        old.execute_batch(
            "CREATE TABLE tasks(id INTEGER PRIMARY KEY, title TEXT NOT NULL, notes TEXT DEFAULT '',
             status TEXT DEFAULT 'planned', due_date TEXT, created_at TEXT, completed_at TEXT,
             sort_order INTEGER DEFAULT 0);
             INSERT INTO tasks (title, created_at) VALUES ('old', '2026-01-01T00:00:00');",
        )
        .unwrap();
        init(&old).unwrap();
        assert_eq!(get(&old, 1).reminded_at, None, "legacy rows read NULL");
    }

    #[test]
    fn work_completed_during_reads_the_task_window() {
        let f = work_completed_during;
        assert!(f("2026-12-08T13:38", "2026-12-08T13:44", Some("2026-12-08T13:44:29")),
            "done at 13:44:29 lands in the 13:44 minute of the session");
        assert!(!f("2026-12-08T13:38", "2026-12-08T13:44", Some("2026-12-08T22:07:45")),
            "done much later is not this session's work");
        assert!(!f("2026-12-08T13:38", "2026-12-08T13:44", None));
        assert!(!f("garbage", "2026-12-08T13:44", Some("2026-12-08T13:40")));
    }

    #[test]
    fn continues_stint_merges_inside_the_short_break_window() {
        let f = |a, b| continues_stint(a, b, 10);
        assert!(f("2026-12-08T00:40", "2026-12-08T00:50"), "10 min: a short break");
        assert!(f("2026-12-08T00:40", "2026-12-08T00:41"));
        assert!(!f("2026-12-08T00:40", "2026-12-08T00:52"), "12 min: a fresh start");
        assert!(!f("2026-12-08T00:40", "2026-12-08T00:39"), "overlap is not a continuation");
        assert!(!f("garbage", "2026-12-08T00:41"));
    }

    #[test]
    fn the_stint_window_follows_the_break_length() {
        let db = open_in_memory().unwrap();
        let id = add(&db, "a", "pomodoro").unwrap().id;
        assert_eq!(stint_gap_minutes(&db, id), 10, "5 min default break: the floor");
        set_setting(&db, "pomo_short_sec", "900").unwrap();
        assert_eq!(stint_gap_minutes(&db, id), 20, "a 15 min break plus grace");
        set_focus_plan(&db, id, None, Some(1800)).unwrap();
        assert_eq!(stint_gap_minutes(&db, id), 35, "the task's own break wins");
    }

    #[test]
    fn add_session_extends_the_previous_stint_of_the_same_task() {
        let db = open_in_memory().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        add_with(&db, "Stint", "pomodoro", "", Some(today), None, None, None).unwrap();
        let id = due_until(&db, today).unwrap()[0].id;
        add_session(&db, Some(id), "2026-12-08T06:26", "2026-12-08T06:51", 1500, true).unwrap();
        add_session(&db, Some(id), "2026-12-08T06:57", "2026-12-08T07:22", 1500, true).unwrap();
        let (n, secs, ended): (i64, i64, String) = db
            .query_row("SELECT COUNT(*), SUM(seconds), MAX(ended_at) FROM sessions", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(n, 1, "two rounds inside the break window are one stint");
        assert_eq!(secs, 3000);
        assert_eq!(ended, "2026-12-08T07:22");
        add_with(&db, "Other", "pomodoro", "", Some(today), None, None, None).unwrap();
        let other = due_until(&db, today)
            .unwrap()
            .into_iter()
            .find(|t| t.title == "Other")
            .unwrap();
        add_session(&db, Some(other.id), "2026-12-08T08:00", "2026-12-08T08:25", 1500, true).unwrap();
        let n: i64 = db.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2, "a different task starts its own stint");
    }

    #[test]
    fn add_session_marks_work_completed_when_the_task_was_finished_inside_it() {
        let db = open_in_memory().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        add_with(&db, "Micro tasks", "pomodoro", "", Some(today), None, None, None).unwrap();
        let id = due_until(&db, today).unwrap()[0].id;
        db.execute(
            "UPDATE tasks SET status = 'done', completed_at = '2026-12-08T13:44:29' WHERE id = ?1",
            params![id],
        )
        .unwrap();
        add_session(&db, Some(id), "2026-12-08T13:38", "2026-12-08T13:44", 368, false).unwrap();
        let c: bool = db.query_row("SELECT completed FROM sessions", [], |r| r.get(0)).unwrap();
        assert!(c, "the work was finished inside the session");
    }

    #[test]
    fn coalesce_history_merges_chains_and_is_idempotent() {
        let db = open_in_memory().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        add_with(&db, "Chain", "pomodoro", "", Some(today), None, None, None).unwrap();
        let id = due_until(&db, today).unwrap()[0].id;
        // seeded with raw inserts: this is the legacy data the pass exists for
        // (add_session already merges on the way in)
        for (start, end, secs, c) in [
            ("2026-12-08T06:26", "2026-12-08T06:51", 1500, true),
            ("2026-12-08T06:57", "2026-12-08T07:22", 1500, true),
            ("2026-12-08T11:43", "2026-12-08T11:44", 70, false),
            ("2026-12-08T20:02", "2026-12-08T20:18", 101, false),
            ("2026-12-08T20:27", "2026-12-08T20:52", 1500, true),
        ] {
            db.execute(
                "INSERT INTO sessions (task_id, started_at, ended_at, seconds, completed) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, start, end, secs, c],
            )
            .unwrap();
        }
        for (start, end) in [("2026-12-08T21:44", "2026-12-08T21:44"), ("2026-12-08T21:50", "2026-12-08T21:50")] {
            db.execute(
                "INSERT INTO sessions (task_id, started_at, ended_at, seconds, completed) \
                 VALUES (NULL, ?1, ?2, 10, 1)",
                params![start, end],
            )
            .unwrap();
        }
        assert_eq!(coalesce_history(&db).unwrap(), 2, "the 6 min pair and the 9+4 min chain");
        let n: i64 = db.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 5, "3 task stints + 2 untouched free-focus rows");
        assert_eq!(coalesce_history(&db).unwrap(), 0, "idempotent");
    }

    #[test]
    fn coalesce_history_stamps_completed_work() {
        let db = open_in_memory().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        add_with(&db, "Done inside", "pomodoro", "", Some(today), None, None, None).unwrap();
        let id = due_until(&db, today).unwrap()[0].id;
        add_session(&db, Some(id), "2026-12-08T13:38", "2026-12-08T13:44", 368, false).unwrap();
        db.execute(
            "UPDATE tasks SET status = 'done', completed_at = '2026-12-08T13:44:29' WHERE id = ?1",
            params![id],
        )
        .unwrap();
        assert_eq!(coalesce_history(&db).unwrap(), 0);
        let c: bool = db.query_row("SELECT completed FROM sessions", [], |r| r.get(0)).unwrap();
        assert!(c);
    }

}
