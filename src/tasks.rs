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

}
