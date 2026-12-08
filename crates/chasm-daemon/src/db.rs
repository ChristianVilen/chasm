//! `chasm.sqlite`: opening, migrations and the controller epoch.
//!
//! The schema version is `PRAGMA user_version`. Migrations are embedded and
//! applied in order, each in its own transaction. A database written by a
//! newer chasmd is refused rather than opened.

use std::path::Path;

use rusqlite::{Connection, TransactionBehavior};

pub const DB_FILE: &str = "chasm.sqlite";

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_outbox.sql"),
    include_str!("../migrations/0002_spool_gap.sql"),
    include_str!("../migrations/0003_outbox_seq.sql"),
    include_str!("../migrations/0004_sessions.sql"),
    include_str!("../migrations/0005_session_engine.sql"),
    include_str!("../migrations/0006_projects.sql"),
    include_str!("../migrations/0007_commands.sql"),
    include_str!("../migrations/0008_worktree_ops.sql"),
    include_str!("../migrations/0009_terminals.sql"),
    include_str!("../migrations/0010_resume_marker.sql"),
    include_str!("../migrations/0011_terminal_runs.sql"),
    include_str!("../migrations/0012_layouts.sql"),
    include_str!("../migrations/0013_layout_adoption.sql"),
    include_str!("../migrations/0014_terminal_commands.sql"),
    include_str!("../migrations/0015_dispositions.sql"),
    include_str!("../migrations/0016_stop_intents.sql"),
    include_str!("../migrations/0017_settled.sql"),
    include_str!("../migrations/0018_terminal_activity.sql"),
    include_str!("../migrations/0019_provider_sessions.sql"),
    include_str!("../migrations/0020_session_harness.sql"),
    include_str!("../migrations/0021_session_ask_approvals.sql"),
    include_str!("../migrations/0022_project_last_harness.sql"),
    include_str!("../migrations/0023_run_jsonl_linked.sql"),
    include_str!("../migrations/0024_session_model.sql"),
    include_str!("../migrations/0025_approvals_restart.sql"),
    include_str!("../migrations/0026_pull_requests.sql"),
    include_str!("../migrations/0027_attachments.sql"),
    include_str!("../migrations/0028_worktree_op_steps.sql"),
    include_str!("../migrations/0029_retention.sql"),
    include_str!("../migrations/0030_session_mode_effort.sql"),
    include_str!("../migrations/0031_worktree_setup_session.sql"),
    include_str!("../migrations/0032_worktree_op_path.sql"),
    include_str!("../migrations/0033_session_forks.sql"),
    include_str!("../migrations/0034_run_restarted.sql"),
    include_str!("../migrations/0035_prompt_from.sql"),
    include_str!("../migrations/0036_worktree_op_attempt.sql"),
    include_str!("../migrations/0037_turn_checkpoints.sql"),
    include_str!("../migrations/0038_session_rewinds.sql"),
    include_str!("../migrations/0039_rewind_files.sql"),
    include_str!("../migrations/0040_session_handovers.sql"),
    include_str!("../migrations/0041_turn_starts.sql"),
    include_str!("../migrations/0042_dropped_refs.sql"),
    include_str!("../migrations/0043_command_popups.sql"),
    include_str!("../migrations/0044_terminal_remain_on_exit.sql"),
    include_str!("../migrations/0045_discardable_sessions.sql"),
    include_str!("../migrations/0046_draft_stash.sql"),
    include_str!("../migrations/0047_idle_stop.sql"),
    include_str!("../migrations/0048_auto_continues.sql"),
    include_str!("../migrations/0049_prompt_source.sql"),
    include_str!("../migrations/0050_schedules.sql"),
    include_str!("../migrations/0051_session_titles.sql"),
    include_str!("../migrations/0052_stopped_jobs.sql"),
    include_str!("../migrations/0053_claude_configs.sql"),
    include_str!("../migrations/0054_merge_removals.sql"),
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
    fn rows_from_before_the_sequence_keep_their_order() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(DB_FILE);
        let mut conn = Connection::open(&path).unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        for (id, req, created_at) in [("a", 1u8, 2000), ("b", 2, 1000)] {
            conn.execute(
                "INSERT INTO outbox (intent_id, session_id, run_id, req_id, kind, payload, \
                 status, created_at) VALUES (?1, 's', 'r', ?2, 'user', x'', 'pending', ?3)",
                rusqlite::params![id, [req; 16].as_slice(), created_at],
            )
            .unwrap();
        }
        migrate(&mut conn).unwrap();
        crate::outbox::enqueue(&conn, "c", "s", "r", "user", b"", 0).unwrap();
        let order: Vec<String> = crate::outbox::pending_for_run(&conn, "s", "r")
            .unwrap()
            .into_iter()
            .map(|r| r.intent_id)
            .collect();
        assert_eq!(order, ["a", "b", "c"]);
    }

    #[test]
    fn terminal_runs_so_far_started_in_their_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let mut conn = Connection::open(tmp.path().join(DB_FILE)).unwrap();
        for (i, sql) in MIGRATIONS[..10].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", i + 1).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO terminals (terminal_id, project_id, worktree, kind, current_run, \
             created_at) VALUES ('t', 'p', '/w', 'popup', '2', 0); \
             INSERT INTO runs (session_id, run_id, end_reason, ended_at) VALUES \
             ('t', '1', 'exited', 0), ('t', '2', 'exited', 0), ('agent', '1', 'exited', 0);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT terminal_id, run_id, launch_cwd, reported_cwd FROM terminal_runs \
                 ORDER BY run_id",
            )
            .unwrap();
        let rows: Vec<(String, String, String, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let row = |run: &str| ("t".to_owned(), run.to_owned(), "/w".to_owned(), None);
        assert_eq!(rows, [row("1"), row("2")]);
    }

    #[test]
    fn prompt_history_starts_as_remembering_each_prompt_would_leave_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mut conn = Connection::open(tmp.path().join(DB_FILE)).unwrap();
        for (i, sql) in MIGRATIONS[..29].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", i + 1).unwrap();
        }
        let session = "01HZY3J9Q4K8M2N5P7R9T1V3W5";
        let mut texts: Vec<String> = (0..crate::prompts::KEEP + 5)
            .map(|n| format!("p{n}"))
            .collect();
        texts.push("p10".into());
        texts.push("\t\n\u{a0}".into());
        texts.push("x".repeat((1 << 20) + 1));
        for (n, text) in texts.iter().enumerate() {
            conn.execute(
                "INSERT INTO prompts (action_id, session_id, text, mode, status, queued_at) \
                 VALUES (?1, ?2, ?3, 'queue', 'queued', ?4)",
                rusqlite::params![format!("a{n}"), session, text, n as i64],
            )
            .unwrap();
        }
        migrate(&mut conn).unwrap();
        let all = crate::prompts::recall(&conn, &[session.parse().unwrap()], u32::MAX).unwrap();
        assert_eq!(all.len(), crate::prompts::KEEP);
        assert_eq!(all[..3], ["p10", "p204", "p203"]);
        assert_eq!(all.last().unwrap(), "p5");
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
