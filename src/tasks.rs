//! SQLite data layer: tasks, focus sessions, settings. Functions over a `Connection`;
//! "today" is always an argument, so tests never read the clock.

use std::path::{Path, PathBuf};

use chrono::{Local, NaiveDate};
use rusqlite::{params, Connection, OptionalExtension};

use crate::engine::state::home;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: i64,
    pub title: String,
    pub notes: String,
    /// `planned`, `active` (the focus target) or `done`.
    pub status: String,
    pub due: Option<NaiveDate>,
    pub created_at: String,
    pub completed_at: Option<String>,
}

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tasks(
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    notes TEXT DEFAULT '',
    status TEXT CHECK(status IN ('planned','active','done')) DEFAULT 'planned',
    due_date TEXT,
    created_at TEXT,
    completed_at TEXT,
    sort_order INTEGER DEFAULT 0);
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
    conn.execute_batch(SCHEMA)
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

const TASK_COLS: &str = "id, title, notes, status, due_date, created_at, completed_at";

fn task_row(r: &rusqlite::Row) -> rusqlite::Result<Task> {
    let due: Option<String> = r.get(4)?;
    Ok(Task {
        id: r.get(0)?,
        title: r.get(1)?,
        notes: r.get(2)?,
        status: r.get(3)?,
        // a date that no longer parses reads as "no due date" instead of failing the list
        due: due.and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()),
        created_at: r.get(5)?,
        completed_at: r.get(6)?,
    })
}

pub fn add(conn: &Connection, title: &str) -> rusqlite::Result<Task> {
    conn.execute(
        "INSERT INTO tasks (title, created_at) VALUES (?1, ?2)",
        params![title.trim(), now()],
    )?;
    Ok(conn.query_row(
        &format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1"),
        params![conn.last_insert_rowid()],
        task_row,
    )?)
}

pub fn update(
    conn: &Connection,
    id: i64,
    title: &str,
    notes: &str,
    due: Option<NaiveDate>,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE tasks SET title = ?1, notes = ?2, due_date = ?3 WHERE id = ?4",
        params![title.trim(), notes, due.map(|d| d.to_string()), id],
    )?;
    Ok(())
}

/// Completing stamps `completed_at`; reopening clears it.
pub fn set_done(conn: &Connection, id: i64, done: bool) -> rusqlite::Result<()> {
    let sql = if done {
        "UPDATE tasks SET status = 'done', completed_at = ?1 WHERE id = ?2"
    } else {
        "UPDATE tasks SET status = 'planned', completed_at = NULL WHERE id = ?2"
    };
    conn.execute(sql, params![now(), id])?;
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

/// Every open task by title — the pomodoro's task selector.
pub fn open_tasks(conn: &Connection) -> rusqlite::Result<Vec<Task>> {
    query_tasks(conn, "WHERE status != 'done' ORDER BY title, id", None)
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
            "UPDATE tasks SET status = 'active' WHERE id = ?1 AND status != 'done'",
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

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
            let id = add(conn, title).unwrap().id;
            update(conn, id, title, "", due).unwrap();
        }
        set_done(conn, add(conn, "finished").unwrap().id, true).unwrap();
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
        let t = add(&conn, "  Write the plan  ").unwrap();
        assert_eq!((t.id, t.title.as_str(), t.status.as_str()), (1, "Write the plan", "planned"));
        assert!(t.due.is_none() && t.completed_at.is_none());
        assert_eq!(t.created_at.len(), 19);
    }

    #[test]
    fn update_changes_title_notes_and_due_date() {
        let conn = db();
        let id = add(&conn, "a").unwrap().id;
        update(&conn, id, " A ", "notes", Some(date("2026-12-24"))).unwrap();
        let t = get(&conn, id);
        assert_eq!((t.title.as_str(), t.notes.as_str(), t.due), ("A", "notes", Some(date("2026-12-24"))));
        update(&conn, id, "A", "", None).unwrap();
        assert_eq!(get(&conn, id).due, None);
    }

    #[test]
    fn reopening_returns_a_task_to_planned() {
        let conn = db();
        let id = add(&conn, "a").unwrap().id;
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
        let a = add(&conn, "a").unwrap().id;
        let b = add(&conn, "b").unwrap().id;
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
        let a = add(&conn, "a").unwrap().id;
        let b = add(&conn, "b").unwrap().id;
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
        let a = add(&conn, "a").unwrap().id;
        let b = add(&conn, "b").unwrap().id;
        set_active(&conn, Some(a)).unwrap();
        set_done(&conn, b, true).unwrap();
        set_active(&conn, Some(b)).unwrap();
        // the current target is left alone
        assert_eq!(active(&conn).unwrap().unwrap().id, a);
    }

}
