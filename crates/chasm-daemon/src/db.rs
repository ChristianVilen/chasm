//! `chasm.sqlite`: opening, migrations and the controller epoch.
//!
//! The schema version is `PRAGMA user_version`. Migrations are embedded and
//! applied in order, each in its own transaction. A database written by a
//! newer chasmd is refused rather than opened.
//!
//! The first migration stands for 54 that chasmd once applied one by one,
//! numbered 1 to 54 themselves. A database those left is told apart by the
//! `daemon.layouts_since` column they added at 13 and the first migration
//! lacks. At their version 53 or 54 it is adopted: it gets the 54th if it
//! lacks it, loses the two `daemon` columns the first migration dropped,
//! and must then have the first migration's schema, or it is refused
//! unchanged; adopted, it is at version 1. One they left older is refused,
//! naming the build that brings it to 54.

use std::path::Path;

use rusqlite::{Connection, Transaction, TransactionBehavior};

pub const DB_FILE: &str = "chasm.sqlite";

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_schema.sql"),
    include_str!("../migrations/0002_profiles.sql"),
    include_str!("../migrations/0003_profile_views.sql"),
    include_str!("../migrations/0004_session_parent.sql"),
    include_str!("../migrations/0005_folder_projects.sql"),
    include_str!("../migrations/0006_snapshot_bytes.sql"),
    include_str!("../migrations/0007_stop_cleanup.sql"),
    include_str!("../migrations/0008_display_state.sql"),
    include_str!("../migrations/0009_side_chats.sql"),
    include_str!("../migrations/0010_side_chat_context.sql"),
    include_str!("../migrations/0011_session_imports.sql"),
    include_str!("../migrations/0012_sidebar_projects.sql"),
    include_str!("../migrations/0013_reports.sql"),
    include_str!("../migrations/0014_sidebar_closed.sql"),
    include_str!("../migrations/0015_archive.sql"),
    include_str!("../migrations/0016_checkouts.sql"),
    include_str!("../migrations/0017_speed.sql"),
    include_str!("../migrations/0018_global_popups.sql"),
    include_str!("../migrations/0019_stop_prompt.sql"),
];

/// The last of the migrations the first one replaced, for databases they
/// left one short of it.
const PRE_SQUASH_LAST: &str = include_str!("../migrations/pre_squash/0054_merge_removals.sql");

/// The versions of the migrations the first one replaced that are adopted.
const PRE_SQUASH_ADOPTED: std::ops::RangeInclusive<u32> = 53..=54;

/// The last commit whose chasmd applied the migrations the first one
/// replaced, which brings an older database they left to 54.
const PRE_SQUASH_BUILD: &str = "b98d55f";

/// What a channel starting from a new database lacks: everything chasmd
/// stores. The agents' own transcripts stay where each agent keeps them.
const WHAT_A_NEW_DATABASE_LOSES: &str = "its sessions as chasm knows them (names, \
     tabs, queued prompts, drafts, prompt history, rewinds and schedules), \
     terminals, window layouts, projects, worktree records and pending worktree \
     removals";

#[derive(Debug)]
pub enum DbError {
    Sqlite(rusqlite::Error),
    /// The database's schema is newer than this build knows.
    TooNew {
        version: u32,
        known: u32,
    },
    /// The migrations the first one replaced left the database at a
    /// version this build doesn't adopt.
    TooOld {
        version: u32,
    },
    /// The migrations the first one replaced left the database at a
    /// version this build adopts, but its schema isn't theirs; `difference`
    /// says how.
    Unexpected {
        version: u32,
        difference: String,
    },
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "{e}"),
            Self::TooNew { version, known } => write!(
                f,
                "{DB_FILE} has schema version {version}, from a newer chasmd; this one \
                 knows up to {known}. It was left unchanged: run a chasm at least as new \
                 as the one that last opened it"
            ),
            Self::TooOld { version } => write!(
                f,
                "{DB_FILE} has schema version {version} of chasm's earlier migrations, \
                 older than this chasmd can upgrade. It was left unchanged: open it once \
                 with chasm built from commit {PRE_SQUASH_BUILD}, which upgrades it, then \
                 with this one. Moving it aside instead starts afresh without \
                 {WHAT_A_NEW_DATABASE_LOSES}"
            ),
            Self::Unexpected {
                version,
                difference,
            } => write!(
                f,
                "{DB_FILE} has schema version {version} of chasm's earlier migrations, \
                 but not their schema: {difference}. It was left unchanged; moving it \
                 aside would start afresh without {WHAT_A_NEW_DATABASE_LOSES}"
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
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // A committed epoch must never go backwards after a power loss.
    conn.pragma_update(None, "synchronous", "FULL")?;
    migrate(&mut conn)?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<(), DbError> {
    let known = MIGRATIONS.len() as u32;
    loop {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if pre_squash(&tx)? {
            adopt(&tx, version)?;
        } else if version > known {
            return Err(DbError::TooNew { version, known });
        } else if version == known {
            return Ok(());
        } else {
            tx.execute_batch(MIGRATIONS[version as usize])?;
            if version == 15 {
                for layout in crate::layout::layouts(&tx)? {
                    crate::layout::remember_origins(&tx, &layout)?;
                }
            }
            tx.pragma_update(None, "user_version", version + 1)?;
        }
        tx.commit()?;
    }
}

/// Whether the migrations the first one replaced left the database.
fn pre_squash(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('daemon') \
         WHERE name = 'layouts_since')",
        [],
        |r| r.get(0),
    )
}

/// Brings a database the migrations the first one replaced left at
/// `version` to version 1 without changing its rows, or refuses it.
fn adopt(tx: &Transaction, version: u32) -> Result<(), DbError> {
    let unexpected = |difference: String| DbError::Unexpected {
        version,
        difference,
    };
    if version < *PRE_SQUASH_ADOPTED.start() {
        return Err(DbError::TooOld { version });
    }
    if version > *PRE_SQUASH_ADOPTED.end() {
        return Err(unexpected(format!(
            "they ended at {}",
            PRE_SQUASH_ADOPTED.end()
        )));
    }
    let lacks_last = version < *PRE_SQUASH_ADOPTED.end();
    if lacks_last {
        tx.execute_batch(PRE_SQUASH_LAST)
            .map_err(|e| unexpected(e.to_string()))?;
    }
    tx.execute_batch(
        "ALTER TABLE daemon DROP COLUMN layouts_since; \
         ALTER TABLE daemon DROP COLUMN layouts_adopted_at;",
    )
    .map_err(|e| unexpected(e.to_string()))?;
    let expected = Connection::open_in_memory()?;
    expected.execute_batch(MIGRATIONS[0])?;
    if let Some(difference) = first_difference(&schema(&expected)?, &schema(tx)?) {
        return Err(unexpected(difference));
    }
    tx.pragma_update(None, "user_version", 1)?;
    Ok(())
}

/// A database's tables, indexes, triggers and views: each one's type, name
/// and SQL as [`normalise`] leaves it, in name order.
fn schema(conn: &Connection) -> rusqlite::Result<Vec<(String, String, String)>> {
    conn.prepare(
        "SELECT type, name, sql FROM sqlite_master \
         WHERE sql IS NOT NULL AND name NOT GLOB 'sqlite_*' ORDER BY name",
    )?
    .query_map([], |r| {
        Ok((r.get(0)?, r.get(1)?, normalise(&r.get::<_, String>(2)?)))
    })?
    .collect()
}

/// `sql` without its comments, with its keywords and identifiers in lower
/// case, plain identifiers unquoted and one space between tokens, so that
/// two ways of writing the same statement compare equal.
fn normalise(sql: &str) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {}
            '-' if chars.peek() == Some(&'-') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            '\'' => {
                // A string literal, kept as written; '' is a quote inside it.
                let mut token = String::from('\'');
                while let Some(c) = chars.next() {
                    token.push(c);
                    if c == '\'' {
                        if chars.peek() == Some(&'\'') {
                            token.push(chars.next().unwrap());
                        } else {
                            break;
                        }
                    }
                }
                tokens.push(token);
            }
            '"' | '`' | '[' => {
                let close = if c == '[' { ']' } else { c };
                let mut token = String::new();
                while let Some(c) = chars.next() {
                    if c == close {
                        if close != ']' && chars.peek() == Some(&close) {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    token.push(c);
                }
                // Quotes around a plain identifier change nothing; around
                // anything else they make it one.
                if token.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    tokens.push(token.to_lowercase());
                } else {
                    tokens.push(format!("\"{token}\""));
                }
            }
            c if c.is_alphanumeric() || c == '_' => {
                let mut token = c.to_lowercase().to_string();
                while let Some(&c) = chars.peek().filter(|c| c.is_alphanumeric() || **c == '_') {
                    token.extend(c.to_lowercase());
                    chars.next();
                }
                tokens.push(token);
            }
            c => tokens.push(c.to_string()),
        }
    }
    tokens.join(" ")
}

/// How the schema `have` differs from `want`, first by name; `None` if it
/// doesn't.
fn first_difference(
    want: &[(String, String, String)],
    have: &[(String, String, String)],
) -> Option<String> {
    let (mut w, mut h) = (want.iter().peekable(), have.iter().peekable());
    loop {
        match (w.peek(), h.peek()) {
            (None, None) => return None,
            (Some(a), Some(b)) if a.1 == b.1 => {
                if a != b {
                    return Some(format!("its {} {} differs", b.0, b.1));
                }
                w.next();
                h.next();
            }
            (Some(a), Some(b)) if a.1 < b.1 => {
                return Some(format!("it lacks the {} {}", a.0, a.1));
            }
            (Some(a), None) => return Some(format!("it lacks the {} {}", a.0, a.1)),
            (_, Some(b)) => return Some(format!("it has a {} {} besides", b.0, b.1)),
        }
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
                "active_profile",
                "auto_continues",
                "checkout_history",
                "checkout_origins",
                "claude_configs",
                "daemon",
                "display_state",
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
                "reports",
                "resume_attempts",
                "rewind_files",
                "run_jsonl",
                "runs",
                "schedules",
                "seen_marks",
                "session_forks",
                "session_handovers",
                "session_imports",
                "session_rewinds",
                "sessions",
                "sidebar_projects",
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

    /// A database as the migrations the first one replaced left it at
    /// `version`, holding a project and two sessions, and at 54 a pending
    /// worktree removal.
    fn pre_squash_db(path: &Path, version: u32) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(include_str!("../tests/fixtures/pre_squash_v53.sql"))
            .unwrap();
        if version == 54 {
            conn.execute_batch(PRE_SQUASH_LAST).unwrap();
            conn.execute(
                "INSERT INTO merge_removals (project, worktree_path, branch, checkout, \
                 pr_number, pr_url, state) VALUES ('01JPROJECT0000000000000000', \
                 '/src/app-fix', 'fix', '1:2', 7, 'https://example.com/pr/7', 'armed')",
                [],
            )
            .unwrap();
        }
        conn.pragma_update(None, "user_version", version).unwrap();
    }

    fn version(path: &Path) -> u32 {
        Connection::open(path)
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_database_the_replaced_migrations_left_is_adopted_with_its_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let fresh = open(&tmp.path().join("fresh.sqlite")).unwrap();
        for from in [53, 54] {
            let path = tmp.path().join(format!("{from}.sqlite"));
            pre_squash_db(&path, from);
            let conn = open(&path).unwrap();
            assert_eq!(version(&path), MIGRATIONS.len() as u32, "from {from}");
            assert_eq!(
                schema(&conn).unwrap(),
                schema(&fresh).unwrap(),
                "from {from}"
            );
            let sessions: Vec<(String, String, Option<String>)> = conn
                .prepare("SELECT session_id, harness, renamed FROM sessions ORDER BY session_id")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert_eq!(
                sessions,
                [
                    (
                        "01JSESSIONA000000000000000".into(),
                        "claude".into(),
                        Some("first".into())
                    ),
                    ("01JSESSIONB000000000000000".into(), "codex".into(), None),
                ],
                "from {from}"
            );
            let project: String = conn
                .query_row("SELECT name FROM projects", [], |r| r.get(0))
                .unwrap();
            assert_eq!(project, "app");
            let removals: u32 = conn
                .query_row("SELECT count(*) FROM merge_removals", [], |r| r.get(0))
                .unwrap();
            assert_eq!(removals, u32::from(from == 54));
            assert_eq!(epoch(&conn).unwrap(), 7);
            drop(conn);
            open(&path).unwrap();
            assert_eq!(version(&path), MIGRATIONS.len() as u32);
        }
    }

    #[test]
    fn archive_keeps_dispositions_undo_ids_heartbeat_ends_and_receipts() {
        use crate::{command, disposition, schedule};
        use chasm_model::ActionId;
        use chasm_protocol::{ActResult, HeartbeatEnd, Rejection};

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(DB_FILE);
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..14] {
            conn.execute_batch(migration).unwrap();
        }
        conn.pragma_update(None, "user_version", 14).unwrap();
        let snooze = ActionId(ulid::Ulid(1));
        let archive = ActionId(ulid::Ulid(2));
        let rejected = ActionId(ulid::Ulid(3));
        conn.execute(
            r#"INSERT INTO dispositions VALUES
               ('a', 2, 'awake', NULL, NULL, NULL, NULL),
               ('b', 3, 'snoozed', 10, 100, '["req:x"]', ?1),
               ('c', 5, 'settled', 20, NULL, NULL, ?2)"#,
            [snooze.to_string(), archive.to_string()],
        )
        .unwrap();
        conn.execute(
            r#"INSERT INTO schedules
               (id, kind, session_id, prompt, cadence, created_ms, anchor_ms, ended, ended_ms)
               VALUES ('h', 'heartbeat', 'c', 'settled', '{"At":{"at_ms":50}}',
                       1, 1, 'settled', 20)"#,
            [],
        )
        .unwrap();
        conn.execute(
            r#"INSERT INTO receipts VALUES
               (?1, zeroblob(32), '{"Done":{}}', 20),
               (?2, zeroblob(32), '{"Rejected":{"reason":{"Settled":{}}}}', 21)"#,
            [archive.to_string(), rejected.to_string()],
        )
        .unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let rows = disposition::all(&conn).unwrap();
        assert_eq!(
            rows["a"],
            disposition::Stored {
                generation: 2,
                ..Default::default()
            }
        );
        assert_eq!(rows["b"].generation, 3);
        assert_eq!(
            rows["b"].snooze,
            Some(disposition::Snooze {
                since_ms: 10,
                until_ms: Some(100),
                baseline: vec!["req:x".into()],
            })
        );
        assert!(disposition::undo(&conn, "b", snooze, 30).unwrap());
        assert_eq!(rows["c"].generation, 5);
        assert_eq!(rows["c"].archived_ms, Some(20));
        assert!(command::has_receipt(&conn, archive).unwrap());
        assert!(disposition::archived_by(&conn, "c", archive).unwrap());
        let beats = schedule::list(&conn, "c").unwrap();
        assert_eq!(beats[0].prompt, "settled");
        assert_eq!(beats[0].ended, Some((HeartbeatEnd::Archived {}, 20)));
        assert_eq!(
            command::receipt(&conn, rejected, &[0; 32]).unwrap(),
            Some(ActResult::Rejected {
                reason: Rejection::Archived {}
            })
        );
        for invalid in ["kind = 'settled'", "action_id = NULL", "until_ms = 30"] {
            assert!(
                conn.execute(
                    &format!("UPDATE dispositions SET {invalid} WHERE session_id = 'c'"),
                    []
                )
                .is_err()
            );
        }
        assert!(disposition::restore(&conn, "c").unwrap());
        drop(conn);
        let conn = open(&path).unwrap();
        assert_eq!(
            disposition::read(&conn, "c").unwrap(),
            disposition::Stored {
                generation: 6,
                ..Default::default()
            }
        );
    }

    /// A project's profile survives the migrations after it was set,
    /// including one the user is yet to choose.
    #[test]
    fn projects_keep_their_profiles_through_later_migrations() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(DB_FILE);
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..4] {
            conn.execute_batch(migration).unwrap();
        }
        conn.pragma_update(None, "user_version", 4).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (project_id, common_git_dir, root, name, created_at, \
             profile_id) VALUES \
             ('01JPROJECTWORK000000000000', '/src/work/.git', '/src/work', 'work', 1, 'work'), \
             ('01JPROJECTNONE000000000000', '/src/none/.git', '/src/none', 'none', 2, NULL);",
        )
        .unwrap();
        drop(conn);
        let conn = open(&path).unwrap();
        assert_eq!(version(&path), MIGRATIONS.len() as u32);
        let profile = |id: &str| -> Option<String> {
            conn.query_row(
                "SELECT profile_id FROM projects WHERE project_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(
            profile("01JPROJECTWORK000000000000").as_deref(),
            Some("work")
        );
        assert_eq!(profile("01JPROJECTNONE000000000000"), None);
    }

    /// The sizes the migration stores are those chasmd computes.
    #[test]
    fn stored_snapshot_bytes_match_the_encoding() {
        use chasm_protocol::layout::{LayoutRev, WorkspaceSelection};
        use chasm_protocol::{ProjectId, WorktreeRef};
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..5] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 5).unwrap();
        let blob = "{\"a\":\"é\\n\u{1}\t/\"}";
        let selection = WorkspaceSelection {
            rev: LayoutRev(42),
            worktree: Some(WorktreeRef {
                project: ProjectId("01J\"x".into()),
                path: "/src/ä \\b".into(),
            }),
        };
        conn.execute(
            "INSERT INTO ui_state (profile_id, blob) VALUES ('default', ?1)",
            [blob],
        )
        .unwrap();
        let worktree = selection.worktree.as_ref().unwrap();
        conn.execute(
            "INSERT INTO workspace_selection (profile_id, rev, project_id, worktree) \
             VALUES ('default', 42, ?1, ?2)",
            [&worktree.project.0, &worktree.path],
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let bytes = |table: &str| -> usize {
            conn.query_row(&format!("SELECT bytes FROM {table}"), [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap() as usize
        };
        assert_eq!(bytes("ui_state"), crate::layout::ui_state_bytes(Some(blob)));
        assert_eq!(
            bytes("workspace_selection"),
            crate::layout::selection_bytes(&selection)
        );
    }

    /// The sizes each profile kept become the one shared pair of the
    /// active profile, else the default's; the profiles' copies go.
    #[test]
    fn the_sizes_move_out_of_the_profiles_ui_state() {
        let mut conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..7] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 7).unwrap();
        let blobs = [
            ("default", r#"{"v":3,"text_size_offset":1}"#),
            (
                "work",
                r#"{"v":3,"focus":{"a":1},"text_size_offset":4,"terminal_size_offset":-2}"#,
            ),
            ("other", "not json"),
        ];
        for (profile, blob) in blobs {
            conn.execute(
                "INSERT INTO ui_state (profile_id, blob) VALUES (?1, ?2)",
                [profile, blob],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO active_profile (id, profile_id) VALUES (1, 'work')",
            [],
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let display: String = conn
            .query_row("SELECT blob FROM display_state", [], |r| r.get(0))
            .unwrap();
        let display: serde_json::Value = serde_json::from_str(&display).unwrap();
        assert_eq!(
            display,
            serde_json::json!({"text_size_offset": 4, "terminal_size_offset": -2})
        );
        let kept = |profile: &str| -> String {
            conn.query_row(
                "SELECT blob FROM ui_state WHERE profile_id = ?1",
                [profile],
                |r| r.get(0),
            )
            .unwrap()
        };
        let work: serde_json::Value = serde_json::from_str(&kept("work")).unwrap();
        assert_eq!(work, serde_json::json!({"v": 3, "focus": {"a": 1}}));
        let default: serde_json::Value = serde_json::from_str(&kept("default")).unwrap();
        assert_eq!(default, serde_json::json!({"v": 3}));
        assert_eq!(kept("other"), "not json");
        let bytes: i64 = conn
            .query_row(
                "SELECT bytes FROM ui_state WHERE profile_id = 'default'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            bytes as usize,
            crate::layout::ui_state_bytes(Some(&kept("default")))
        );
    }

    #[test]
    fn adopting_leaves_the_first_migrations_schema_at_version_one() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(DB_FILE);
        pre_squash_db(&path, 53);
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        adopt(&tx, 53).unwrap();
        let first = Connection::open_in_memory().unwrap();
        first.execute_batch(MIGRATIONS[0]).unwrap();
        assert_eq!(schema(&tx).unwrap(), schema(&first).unwrap());
        let version: u32 = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 1);
    }

    #[test]
    fn a_database_with_another_schema_is_refused_unchanged() {
        for (change, difference) in [
            (
                "ALTER TABLE sessions ADD COLUMN pinned INTEGER",
                "its table sessions differs",
            ),
            (
                "DROP INDEX schedules_live_name; CREATE UNIQUE INDEX schedules_live_name \
                 ON schedules (session_id, name) WHERE ended IS NOT NULL",
                "its index schedules_live_name differs",
            ),
            (
                "CREATE TABLE notes (id INTEGER)",
                "it has a table notes besides",
            ),
            (
                "CREATE TABLE sqliteXnotes (id INTEGER)",
                "it has a table sqliteXnotes besides",
            ),
            ("DROP TABLE drafts", "it lacks the table drafts"),
            (
                "CREATE TABLE merge_removals (id INTEGER)",
                "table merge_removals already exists",
            ),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join(DB_FILE);
            pre_squash_db(&path, 53);
            Connection::open(&path)
                .unwrap()
                .execute_batch(change)
                .unwrap();
            let err = open(&path).unwrap_err();
            assert!(
                matches!(&err, DbError::Unexpected { version: 53, difference: d }
                    if d.contains(difference)),
                "{change}: {err}"
            );
            assert_eq!(version(&path), 53);
            let conn = Connection::open(&path).unwrap();
            assert!(pre_squash(&conn).unwrap(), "{change}");
        }
    }

    #[test]
    fn a_database_past_the_replaced_migrations_is_refused_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(DB_FILE);
        pre_squash_db(&path, 55);
        let err = open(&path).unwrap_err();
        assert!(
            matches!(&err, DbError::Unexpected { version: 55, difference: d }
                if d == "they ended at 54"),
            "{err}"
        );
        assert_eq!(version(&path), 55);
    }

    #[test]
    fn an_older_database_is_refused_unchanged_naming_the_build_to_upgrade_with() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(DB_FILE);
        pre_squash_db(&path, 17);
        let err = open(&path).unwrap_err();
        assert!(matches!(err, DbError::TooOld { version: 17 }), "{err}");
        let message = err.to_string();
        assert!(message.contains(PRE_SQUASH_BUILD), "{message}");
        assert!(message.contains("its sessions"), "{message}");
        assert_eq!(version(&path), 17);
    }

    #[test]
    fn normalising_ignores_comments_case_quotes_and_spacing_only() {
        assert_eq!(
            normalise("CREATE TABLE \"t\" (\n  a TEXT NOT NULL , -- why\n  b /* x */ INT)"),
            normalise("create table t (a text not null, b int)")
        );
        assert_ne!(
            normalise("CREATE TABLE t (a TEXT NOT NULL)"),
            normalise("CREATE TABLE t (a \"TEXT NOT NULL\")")
        );
        assert_ne!(
            normalise("CREATE TABLE t (a TEXT DEFAULT 'A')"),
            normalise("CREATE TABLE t (a TEXT DEFAULT 'a')")
        );
        assert_ne!(
            normalise("CREATE TABLE t (a TEXT CHECK (a IN ('x')))"),
            normalise("CREATE TABLE t (a TEXT)")
        );
    }

    #[test]
    fn a_database_before_side_chats_opens_with_its_sessions_and_none_a_side_chat() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(DB_FILE);
        let mut conn = Connection::open(&path).unwrap();
        // Every migration before `0009_side_chats.sql`.
        for (version, migration) in MIGRATIONS.iter().enumerate().take(8) {
            let tx = conn.transaction().unwrap();
            tx.execute_batch(migration).unwrap();
            tx.pragma_update(None, "user_version", version + 1).unwrap();
            tx.commit().unwrap();
        }
        conn.execute_batch(
            "INSERT INTO sessions (session_id, profile_id, cwd, created_at, harness, \
             parent_session) \
             VALUES ('01JSESSIONA000000000000000', 'default', '/src/app', 1, 'claude', NULL), \
                    ('01JSESSIONB000000000000000', 'default', '/src/app', 2, 'codex', \
                     '01JSESSIONA000000000000000')",
        )
        .unwrap();
        drop(conn);
        let conn = open(&path).unwrap();
        assert_eq!(version(&path), MIGRATIONS.len() as u32);
        let index: u32 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' \
                 AND name = 'sessions_side_chat_of'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(index, 1);
        let sessions: Vec<(String, String, Option<String>, Option<String>)> = conn
            .prepare(
                "SELECT session_id, harness, parent_session, side_chat_of FROM sessions \
                 ORDER BY session_id",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            sessions,
            [
                (
                    "01JSESSIONA000000000000000".into(),
                    "claude".into(),
                    None,
                    None
                ),
                (
                    "01JSESSIONB000000000000000".into(),
                    "codex".into(),
                    Some("01JSESSIONA000000000000000".into()),
                    None
                ),
            ]
        );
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
