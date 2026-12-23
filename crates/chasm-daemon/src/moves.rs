//! A session's moves to other worktrees, durable in `session_moves`, and the
//! note its timeline shows for each ([`Notice::Moved`]).
//!
//! A move happens between two runs, so its note comes after everything of
//! the run before it and ahead of the next, however the session is
//! projected.

use chasm_model::{ActionId, Harness, Item, ItemBody, ItemId, ItemStatus, Notice, RunSeq, ScopeId};
use rusqlite::{Connection, OptionalExtension, params};

use crate::source::parse_run;

/// A move that happened.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Move {
    pub action: ActionId,
    /// The session's last run before it, 0 without one.
    pub after_run: RunSeq,
    /// The branches of the two worktrees, or their directories' names.
    pub from: String,
    pub to: String,
    pub from_path: String,
    pub to_path: String,
    /// The files whose uncommitted changes came along.
    pub changes: u32,
    pub at_ms: i64,
}

impl Move {
    /// Its note in the timeline.
    pub fn item(&self) -> Item {
        Item {
            id: ItemId::moved(self.action),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: self.at_ms,
            body: ItemBody::Notice {
                notice: self.notice(),
            },
        }
    }

    pub fn notice(&self) -> Notice {
        Notice::Moved {
            from: self.from.clone(),
            to: self.to.clone(),
            path: self.to_path.clone(),
            changes: self.changes,
        }
    }

    /// What its agent is told of it.
    pub fn told(&self, dir: &str) -> String {
        let changes = match self.changes {
            0 => "",
            _ => " The uncommitted changes came along.",
        };
        format!(
            "This session was moved from the worktree {} ({}) to the worktree {} ({}). Your \
             working directory is now {dir}.{changes} Work there from now on: paths under {} \
             seen earlier are of the old worktree. Background commands started before the move \
             were stopped.",
            self.from_path, self.from, self.to_path, self.to, self.from_path
        )
    }
}

pub(crate) fn record(tx: &Connection, session: &str, moved: &Move) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO session_moves (action_id, session_id, after_run, from_name, from_path, \
         to_name, to_path, changes, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            moved.action.to_string(),
            session,
            moved.after_run.to_string(),
            moved.from,
            moved.from_path,
            moved.to,
            moved.to_path,
            moved.changes,
            moved.at_ms
        ],
    )
    .map(drop)
}

/// The moves of the session that ran `harness`'s session `native`, oldest
/// first.
pub(crate) fn of_native(
    db: &Connection,
    harness: Harness,
    native: &str,
) -> rusqlite::Result<Vec<Move>> {
    let session: Option<String> = db
        .prepare_cached(
            "SELECT s.session_id FROM provider_sessions p JOIN sessions s USING (session_id) \
             WHERE p.provider_session_id = ?1 AND coalesce(s.harness, 'claude') = ?2",
        )?
        .query_row([native, harness.as_str()], |r| r.get(0))
        .optional()?;
    session.map_or(Ok(Vec::new()), |session| of_session(db, &session))
}

/// The moves of `session`, oldest first.
pub(crate) fn of_session(db: &Connection, session: &str) -> rusqlite::Result<Vec<Move>> {
    let mut stmt = db.prepare_cached(
        "SELECT action_id, after_run, from_name, from_path, to_name, to_path, changes, \
         created_at FROM session_moves WHERE session_id = ?1 ORDER BY seq",
    )?;
    let bad = |what: String| rusqlite::Error::InvalidColumnName(what);
    stmt.query_map([session], |r| {
        let (action, after): (String, String) = (r.get(0)?, r.get(1)?);
        Ok(Move {
            action: (action.parse()).map_err(|_| bad(format!("action_id {action:?}")))?,
            after_run: match after.as_str() {
                "0" => RunSeq(0),
                run => parse_run(run).ok_or_else(|| bad(format!("after_run {run:?}")))?,
            },
            from: r.get(2)?,
            from_path: r.get(3)?,
            to: r.get(4)?,
            to_path: r.get(5)?,
            changes: r.get(6)?,
            at_ms: r.get(7)?,
        })
    })?
    .collect()
}
