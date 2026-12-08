//! Discarding blank tabs: a session made as a new agent tab
//! (`PlaceResource::Agent`) that was never sent anything and holds no
//! draft leaves no trace once its pane is closed or it is settled.
//!
//! Such a session is marked `discardable` when it is made. One made any
//! other way, by `NewSession` (`chasm agent new`, a resume or fork from
//! history), a fork, a handover or a new worktree, is a session the user
//! asked for, and is kept as any other.
//!
//! A discardable session is [untouched](untouched) while it has no run
//! and no prompt, stands for no other conversation (a resume, fork,
//! handover or worktree setup), has no name the user gave it, and its
//! draft has no text but whitespace and no attachment. Closing its pane ([`crate::layout`]), settling it
//! ([`crate::command`]), removing its worktree ([`crate::removal`]) or
//! `DiscardUntouched`, which the app sends as its window closes, deletes
//! its rows in the transaction that decides the action, so a `Send` or
//! `SetDraft` that commits first keeps it, and one that commits after
//! finds no session. Once the transaction commits
//! [`forget`] removes its directory, stops its actor and drops its Index
//! row, before the action's `Ack`.
//!
//! On start, [`sweep`] discards the untouched sessions no pane shows and
//! the untouched settled ones: what a window closed while chasmd was away,
//! or a crash, left.

use std::collections::HashSet;

use chasm_model::SessionId;
use chasm_protocol::layout::Binding;
use rusqlite::{Connection, OptionalExtension};

use crate::Shared;
use crate::publish::global::GlobalMsg;

/// Marks `session`, just made as a new agent tab, as discardable.
pub(crate) fn mark(tx: &Connection, session: SessionId) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE sessions SET discardable = 1 WHERE session_id = ?1",
        [session.to_string()],
    )
    .map(drop)
}

/// Whether `session` is discardable and untouched.
pub(crate) fn untouched(tx: &Connection, session: &str) -> rusqlite::Result<bool> {
    let blank: Option<bool> = tx
        .query_row(
            "SELECT s.discardable = 1 AND s.current_run IS NULL AND s.resume_from IS NULL \
             AND s.renamed IS NULL \
             AND NOT EXISTS (SELECT 1 FROM runs WHERE session_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM draft_stash WHERE session_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM outbox WHERE session_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM provider_sessions WHERE session_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM session_forks WHERE session_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM session_handovers WHERE session_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM worktree_ops WHERE session_id = ?1) \
             FROM sessions s WHERE s.session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    if blank != Some(true) {
        return Ok(false);
    }
    let draft = crate::command::draft(tx, session)?;
    Ok(draft.is_none_or(|d| d.text.trim().is_empty() && d.attachments.is_empty()))
}

/// The tables holding rows of an untouched session, beside `sessions`.
const ROWS: &[&str] = &[
    "drafts",
    "draft_stash",
    "dispositions",
    "seen_marks",
    "stop_intents",
    "prompt_history",
];

/// Deletes `session` if it is discardable and untouched; whether it did.
/// A pane showing it stays: the caller removes it.
pub(crate) fn discard(tx: &Connection, session: SessionId) -> rusqlite::Result<bool> {
    let id = session.to_string();
    if !untouched(tx, &id)? {
        return Ok(false);
    }
    delete(tx, &id)?;
    Ok(true)
}

fn delete(tx: &Connection, session: &str) -> rusqlite::Result<()> {
    for table in ROWS {
        tx.execute(
            &format!("DELETE FROM {table} WHERE session_id = ?1"),
            [session],
        )?;
    }
    tx.execute("DELETE FROM sessions WHERE session_id = ?1", [session])
        .map(drop)
}

/// Discards each untouched session `pick` picks, with the pane showing
/// it; the sessions discarded.
fn discard_picked(
    tx: &Connection,
    mut pick: impl FnMut(SessionId) -> rusqlite::Result<bool>,
) -> rusqlite::Result<Vec<SessionId>> {
    let ids = tx
        .prepare("SELECT session_id FROM sessions WHERE discardable = 1")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut gone = Vec::new();
    for session in ids.iter().filter_map(|id| id.parse::<SessionId>().ok()) {
        let id = session.to_string();
        if pick(session)? && untouched(tx, &id)? {
            crate::layout::unbind_agent(tx, session)?;
            delete(tx, &id)?;
            gone.push(session);
        }
    }
    Ok(gone)
}

/// Discards every untouched session.
pub(crate) fn discard_all(tx: &Connection) -> rusqlite::Result<Vec<SessionId>> {
    discard_picked(tx, |_| Ok(true))
}

/// Discards the untouched sessions no pane shows, or that are settled.
pub(crate) fn sweep(tx: &Connection) -> rusqlite::Result<Vec<SessionId>> {
    let shown: HashSet<SessionId> = crate::layout::layouts(tx)?
        .iter()
        .flat_map(|l| l.bindings().into_iter().cloned().collect::<Vec<_>>())
        .filter_map(|b| match b {
            Binding::Agent { session } => Some(session),
            Binding::Terminal { .. } => None,
        })
        .collect();
    discard_picked(tx, |session| {
        Ok(!shown.contains(&session) || crate::disposition::is_settled(tx, &session.to_string())?)
    })
}

/// Once the transaction that discarded `sessions` committed: their
/// directories go, their actors stop and the global actor drops their
/// rows, ahead of anything published after. With `recheck` it drops the
/// rows of any session gone, for a replay, which knows of none.
pub(crate) fn forget(shared: &Shared, sessions: &[SessionId], recheck: bool) {
    for session in sessions {
        shared.engine().discarded(&session.to_string());
    }
    if recheck || !sessions.is_empty() {
        shared.publish(GlobalMsg::Discarded);
    }
}

/// Discards what [`sweep`] finds, on start.
pub(crate) fn sweep_on_start(shared: &Shared) -> rusqlite::Result<usize> {
    let gone = {
        let mut db = shared.db();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let gone = sweep(&tx)?;
        tx.commit()?;
        gone
    };
    forget(shared, &gone, false);
    if !gone.is_empty() {
        shared.publish(GlobalMsg::Workspace);
    }
    Ok(gone.len())
}
