//! `chasm.sqlite`: opening, migrations and the controller epoch.
//!
//! The schema version is `PRAGMA user_version`. Migrations are embedded and
//! applied in order, each in its own transaction. A database written by a
//! newer chasmd is refused rather than opened.

use std::path::Path;

use rusqlite::{Connection, TransactionBehavior};

pub const DB_FILE: &str = "chasm.sqlite";

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_schema.sql"),
    include_str!("../migrations/0002_profiles.sql"),
];

#[derive(Debug)]
pub enum DbError {
    Sqlite(rusqlite::Error),
    /// The database's schema is newer than this build knows.
    TooNew {
        version: u32,
        known: u32,
    },
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "{e}"),
            Self::TooNew { version, known } => write!(
                f,
                "{DB_FILE} has schema version {version}; this chasmd knows up to {known}"
            ),
        }
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

/// Opens and migrates the database at `path`, creating it if missing.
pub fn open(path: &Path) -> Result<Connection, DbError> {
    let mut conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // A committed epoch must never go backwards after a power loss.
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    migrate(&mut conn)?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<(), DbError> {
    let known = MIGRATIONS.len() as u32;
    loop {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > known {
            return Err(DbError::TooNew { version, known });
        }
        if version == known {
            return Ok(());
        }
        tx.execute_batch(MIGRATIONS[version as usize])?;
        tx.pragma_update(None, "user_version", version + 1)?;
        tx.commit()?;
    }
}

/// Raises the controller epoch by one and returns the new value.
pub fn bump_epoch(conn: &Connection) -> rusqlite::Result<u64> {
    conn.query_row(
        "UPDATE daemon SET epoch = epoch + 1 WHERE id = 1 RETURNING epoch",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map(|e| e as u64)
}

/// The current controller epoch.
pub fn epoch(conn: &Connection) -> rusqlite::Result<u64> {
    conn.query_row("SELECT epoch FROM daemon WHERE id = 1", [], |r| {
        r.get::<_, i64>(0)
    })
    .map(|e| e as u64)
}

/// Commits a write to the database at `path` from a connection of its own,
/// as chasmd's other threads do, after holding the write lock for `hold`.
/// Returns once the lock is held, with the thread that commits.
#[cfg(test)]
pub(crate) fn commit_after(path: &Path, hold: std::time::Duration) -> std::thread::JoinHandle<()> {
    let conn = open(path).unwrap();
    let (held, wait) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        conn.execute_batch("BEGIN IMMEDIATE; UPDATE daemon SET epoch = epoch + 1;")
            .unwrap();
        held.send(()).unwrap();
        std::thread::sleep(hold);
        conn.execute_batch("COMMIT").unwrap();
    });
    wait.recv().unwrap();
    writer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_rises_on_every_open_and_bump() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(DB_FILE);
        let conn = open(&path).unwrap();
        assert_eq!(epoch(&conn).unwrap(), 0);
        assert_eq!(bump_epoch(&conn).unwrap(), 1);
        drop(conn);
        let conn = open(&path).unwrap();
        assert_eq!(epoch(&conn).unwrap(), 1);
        assert_eq!(bump_epoch(&conn).unwrap(), 2);
    }

    #[test]
    fn a_fresh_database_has_the_schema_and_the_epoch_row() {
        let tmp = tempfile::tempdir().unwrap();
        let conn = open(&tmp.path().join(DB_FILE)).unwrap();
        let version: u32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as u32);
        let tables: Vec<String> = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' \
                 AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            tables,
            [
                "auto_continues",
                "claude_configs",
                "daemon",
                "dispositions",
                "draft_stash",
                "drafts",
                "dropped_refs",
                "merge_removals",
                "outbox",
                "place_profiles",
                "projects",
                "prompt_history",
                "prompts",
                "provider_sessions",
                "pull_requests",
                "receipts",
                "resume_attempts",
                "rewind_files",
                "run_jsonl",
                "runs",
                "schedules",
                "seen_marks",
                "session_forks",
                "session_handovers",
                "session_rewinds",
                "sessions",
                "stop_intents",
                "stopped_jobs",
                "terminal_runs",
                "terminals",
                "turn_checkpoints",
                "ui_state",
                "workspace_selection",
                "worktree_layouts",
                "worktree_ops",
            ]
        );
        let daemon_columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('daemon') ORDER BY cid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(daemon_columns, ["id", "epoch", "receipts_pruned_before"]);
    }

    #[test]
    fn newer_schema_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(DB_FILE);
        let conn = open(&path).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        drop(conn);
        assert!(matches!(
            open(&path),
            Err(DbError::TooNew { version: 99, .. })
        ));
    }
}
