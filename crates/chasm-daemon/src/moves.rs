//! A session's moves to other worktrees, durable in `session_moves`, and the
//! note its timeline shows for each ([`Notice::Moved`]).
//!
//! A move happens between two runs, so its note comes after everything of
//! the run before it and ahead of the next, however the session is
//! projected.

use std::path::Path;

use chasm_model::{ActionId, Harness, Item, ItemBody, ItemId, ItemStatus, Notice, RunSeq, ScopeId};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Shared, source::parse_run};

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

/// A condition on agent session `p` (`provider_sessions`) of chasm session
/// `s`: one `s` left behind as it moved. Pi goes on in a fork in another
/// directory, which has all of the one it is a fork of.
pub(crate) const LEFT_BEHIND: &str = "(s.harness = 'pi' \
     AND EXISTS (SELECT 1 FROM session_moves m WHERE m.session_id = s.session_id) \
     AND p.rowid < (SELECT max(l.rowid) FROM provider_sessions l \
       WHERE l.session_id = s.session_id) \
     AND NOT EXISTS (SELECT 1 FROM session_rewinds w \
       WHERE w.session_id = s.session_id AND w.provider = p.provider_session_id))";

/// The agent sessions `session` left behind as it moved.
pub(crate) fn left_behind(db: &Connection, session: &str) -> rusqlite::Result<Vec<String>> {
    db.prepare_cached(&format!(
        "SELECT p.provider_session_id FROM provider_sessions p JOIN sessions s USING (session_id) \
         WHERE session_id = ?1 AND {LEFT_BEHIND}"
    ))?
    .query_map([session], |r| r.get(0))?
    .collect()
}

/// Each agent session a chasm session that has moved goes on in, with the
/// directory it is in now.
pub(crate) fn places(db: &Connection) -> rusqlite::Result<Vec<(Harness, String, String)>> {
    let mut stmt = db.prepare_cached(
        "SELECT coalesce(s.harness, 'claude'), p.provider_session_id, s.cwd \
         FROM sessions s JOIN provider_sessions p ON p.rowid = \
           (SELECT max(l.rowid) FROM provider_sessions l WHERE l.session_id = s.session_id) \
         WHERE s.session_id IN (SELECT session_id FROM session_moves) \
           AND NOT EXISTS (SELECT 1 FROM session_rewinds w \
             WHERE w.session_id = s.session_id AND w.provider = p.provider_session_id)",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))?;
    let mut places = Vec::new();
    for row in rows {
        let (harness, native, cwd) = row?;
        if let Some(harness) = Harness::parse(&harness) {
            places.push((harness, native, cwd));
        }
    }
    Ok(places)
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

/// Whether `session` has ever moved.
pub(crate) fn any(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM session_moves WHERE session_id = ?1)",
        [session],
        |r| r.get(0),
    )
}

/// Whether the last run of `session` is known to have been started in `cwd`.
pub(crate) fn last_ran_in(shared: &Shared, session: &str, cwd: &Path) -> Result<bool, String> {
    let source = shared.engine().source();
    let runs = source
        .runs(session)
        .map_err(|e| format!("cannot list runs: {e}"))?;
    let Some(&run) = runs.last() else {
        return Ok(false);
    };
    let intent = source
        .intent(session, run)
        .map_err(|e| format!("cannot read run {run}: {e}"))?;
    Ok(intent.is_some_and(|i| i.cwd.as_deref() == Some(cwd)))
}

/// Whether `session` has moved since `prompt` was sent to it.
pub(crate) fn after_prompt(
    db: &Connection,
    session: &str,
    prompt: ActionId,
) -> rusqlite::Result<bool> {
    let run: Option<String> = db
        .query_row(
            "SELECT run FROM prompts WHERE session_id = ?1 AND action_id = ?2",
            params![session, prompt.to_string()],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let run = run.as_deref().and_then(parse_run);
    let moves = of_session(db, session)?;
    Ok(run.is_some_and(|run| moves.iter().any(|m| run <= m.after_run)))
}
