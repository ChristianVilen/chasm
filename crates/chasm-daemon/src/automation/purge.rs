//! Deleting for good what was deleted a while ago, and the chats of old
//! runs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;

use chasm_model::SessionId;
use chasm_protocol::AutomationRunId;
use rusqlite::params;

use super::{KEEP_CHAT_MS, PURGE_AFTER_MS, STOP_AFTER_MS, over, tree};
use crate::{Shared, now_ms};

/// How long after a chat couldn't be deleted it is tried again.
const RETRY_MS: i64 = 60 * 60_000;

/// How many are purged at once.
const MOST: usize = 8;

/// The automations and chats being purged, and until when those that
/// couldn't be are left alone.
pub(crate) type Purging = Mutex<HashMap<String, i64>>;

/// Runs `purge` for `id` on a thread of its own, unless it is being purged
/// or was tried less than `retry_ms` before `now`, or [`MOST`] are being
/// purged: a later look starts it.
fn begin(
    shared: &Arc<Shared>,
    id: String,
    now: i64,
    retry_ms: i64,
    purge: impl FnOnce(&Arc<Shared>, &str) -> Result<(), String> + Send + 'static,
) {
    {
        let mut purging = shared.purging.lock().unwrap_or_else(|e| e.into_inner());
        if purging.get(&id).is_some_and(|until| *until > now) {
            return;
        }
        if purging.values().filter(|until| **until == i64::MAX).count() >= MOST {
            return;
        }
        purging.insert(id.clone(), i64::MAX);
    }
    let shared = shared.clone();
    thread::spawn(move || {
        let done = purge(&shared, &id);
        let mut purging = shared.purging.lock().unwrap_or_else(|e| e.into_inner());
        match done {
            Ok(()) => {
                purging.remove(&id);
                drop(purging);
                // One may have waited for this.
                shared.wake_schedule();
            }
            Err(e) => {
                eprintln!("chasmd: cannot delete {id} for good yet: {e}");
                purging.insert(id, now_ms() + retry_ms);
            }
        }
    });
}

/// Stops the run of each automation deleted [`STOP_AFTER_MS`] before `now`.
pub(super) fn stop(shared: &Shared, now: i64) -> Result<(), String> {
    let runs: Vec<String> = shared
        .with_db(|db| {
            db.prepare_cached(
                "SELECT r.run_id FROM automation_runs r \
                 JOIN automations a ON a.automation_id = r.automation_id \
                 WHERE a.deleted_ms <= ?1 AND r.ended_ms IS NULL",
            )?
            .query_map([now - STOP_AFTER_MS], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()
        })
        .map_err(|e| e.to_string())?;
    for run in runs {
        if let Err(e) = over::stop(shared, &AutomationRunId(run.clone())) {
            eprintln!("chasmd: automation run {run}: cannot stop it: {e:?}");
        }
    }
    Ok(())
}

/// Starts purging each automation deleted [`PURGE_AFTER_MS`] before `now`
/// that isn't being purged, on a thread of its own: it waits for agents to
/// stop. One that can't be purged whole is tried again at a later look.
pub(super) fn due(shared: &Arc<Shared>, now: i64) -> Result<(), String> {
    let ids: Vec<String> = shared
        .with_db(|db| {
            db.prepare_cached("SELECT automation_id FROM automations WHERE deleted_ms <= ?1")?
                .query_map([now - PURGE_AFTER_MS], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(|e| e.to_string())?;
    for id in ids {
        begin(shared, id, now, 0, purge);
    }
    Ok(())
}

/// Starts deleting the chat of each run whose last message was
/// [`KEEP_CHAT_MS`] before `now`, unless its worktree is there, as it is
/// while its changes wait. The run's own row stays.
pub(super) fn old_chats(shared: &Arc<Shared>, now: i64) -> Result<(), String> {
    let before = now - KEEP_CHAT_MS;
    let ended: Vec<(String, String)> = shared
        .with_db(|db| {
            db.prepare_cached(
                "SELECT r.run_id, r.session_id FROM automation_runs r \
                 JOIN sessions s ON s.session_id = r.session_id \
                 WHERE r.ended_ms <= ?1 AND r.released_ms IS NOT NULL \
                 AND (r.worktree IS NULL OR r.gone_ms IS NOT NULL)",
            )?
            .query_map([before], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()
        })
        .map_err(|e| e.to_string())?;
    for (run, id) in ended {
        match is_old(shared, &id, before) {
            Ok(true) => begin(shared, id, now, RETRY_MS, move |shared, id| {
                // A reply meanwhile, which may bring its worktree back, keeps
                // it.
                let _hold = tree::Hold::begin(shared, &run);
                if !is_old(shared, id, before)? {
                    return Ok(());
                }
                crate::side_chat::delete_run_chat(shared, id.parse()?)
                    .map_err(|e| format!("{e:?}"))?;
                super::changed(shared);
                Ok(())
            }),
            Ok(false) => {}
            Err(e) => eprintln!("chasmd: session {id}: cannot tell how old it is: {e}"),
        }
    }
    Ok(())
}

/// Whether the last message in the chat `id` of a run that ended, and in its
/// side chats, came before `before`, and nothing goes on in them.
fn is_old(shared: &Shared, id: &str, before: i64) -> Result<bool, String> {
    let chats = shared
        .with_db(|db| crate::devices::with_side_chats(db, id))
        .map_err(|e| e.to_string())?;
    for id in &chats {
        let asked: Option<i64> = shared
            .with_db(|db| {
                db.prepare_cached("SELECT max(queued_at) FROM prompts WHERE session_id = ?1")?
                    .query_row([id], |r| r.get(0))
            })
            .map_err(|e| e.to_string())?;
        // Not when its process ended, which deleting it brings about.
        let answered = shared.engine().live(id)?.last_turn_end.map(|end| end.at_ms);
        if asked.max(answered).is_some_and(|at| at > before) {
            return Ok(false);
        }
    }
    for id in chats {
        if over::open(shared, id.parse()?)?.is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Deletes the chats of automation `id`'s runs, each with its run, then the
/// automation. A run's row goes after its chat and its worktree, so none is
/// left behind that nothing names, but a worktree with work in it.
fn purge(shared: &Arc<Shared>, id: &str) -> Result<(), String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let runs: Vec<(String, Option<String>)> = shared
        .with_db(|db| {
            db.prepare("SELECT run_id, session_id FROM automation_runs WHERE automation_id = ?1")?
                .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(sql)?;
    for (run, session) in runs {
        // A start or a restore of its worktree going on ends first.
        let _hold = tree::Hold::begin(shared, &run);
        match session {
            Some(session) => {
                let session: SessionId = session.parse()?;
                crate::side_chat::delete_run_chat(shared, session).map_err(|e| format!("{e:?}"))?;
                tree::discard(shared, &run)?;
            }
            None => tree::unmake(shared, &AutomationRunId(run.clone())),
        }
        shared
            .db()
            .execute("DELETE FROM automation_runs WHERE run_id = ?1", [&run])
            .map_err(sql)?;
    }
    let mut db = shared.db();
    let tx = db.transaction().map_err(sql)?;
    tx.execute(
        "DELETE FROM automation_notices WHERE automation_id = ?1",
        params![id],
    )
    .map_err(sql)?;
    tx.execute(
        "DELETE FROM automations WHERE automation_id = ?1",
        params![id],
    )
    .map_err(sql)?;
    tx.commit().map_err(sql)?;
    super::changed(shared);
    Ok(())
}
