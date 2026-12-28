//! Removing the worktree an agent merged and works in, once it is done
//! (`Action::RemoveMergedWorktree`). The removal is stored until then, with
//! the token of an inspection right after the merge, so what changes there
//! since keeps the worktree. A process working there at that moment, even a
//! `git status` of a shell's prompt, or another operation on it only puts
//! the removal off until it has ended.

use std::sync::Weak;

use chasm_model::TurnState;
use chasm_protocol::WorktreeProcess;
use chasm_worktree::{procs, remove};

use super::*;

/// How long a removal put off waits before it is tried again, doubled each
/// time up to [`PAUSE_MAX`]: its hooks run again with it.
fn first_pause() -> Duration {
    crate::test_time::or_env("CHASM_TEST_MERGED_PAUSE_MS", Duration::from_secs(1))
}
const PAUSE_MAX: Duration = Duration::from_secs(10 * 60);
/// How often what put a removal off is looked at.
const POLL: Duration = Duration::from_secs(1);

/// Removes the worktree now, or stores its removal for [`agent_done`] if
/// the agent that merged works in it and isn't done.
pub(super) fn act(shared: &Arc<Shared>, conn: &Reply, action_id: ActionId, action: &Action) {
    let Action::RemoveMergedWorktree {
        worktree,
        token,
        delete_branch,
        policy,
        from,
    } = action
    else {
        unreachable!("dispatched by its kind")
    };
    let removal = Action::RemoveWorktree {
        worktree: worktree.clone(),
        token: token.clone(),
        delete_branch: *delete_branch,
        policy: *policy,
    };
    if !works_in(shared, *from, Path::new(&worktree.path)) || done(shared, *from) {
        return act_now(shared, conn, action_id, &removal, None);
    }
    let result = store(shared, action_id, &command::hash(action), *from, &removal);
    ack(shared, conn, action_id, result.unwrap_or_else(|e| e));
    // Its turn may have been stopped before the removal was stored.
    agent_done(shared, *from);
}

fn store(
    shared: &Shared,
    action_id: ActionId,
    hash: &[u8],
    from: SessionId,
    removal: &Action,
) -> Result<ActResult, ActResult> {
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(internal)?;
    decided(&tx, shared, action_id, hash)?;
    tx.execute(
        "INSERT OR REPLACE INTO merged_worktrees (session_id, removal) VALUES (?1, ?2)",
        params![
            from.to_string(),
            serde_json::to_string(removal).expect("an action encodes")
        ],
    )
    .map_err(internal)?;
    let result = ActResult::Done {
        created: None,
        draft_rev: None,
    };
    command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(result)
}

fn works_in(shared: &Shared, session: SessionId, path: &Path) -> bool {
    let real = |path: &Path| chasm_core::os::canonicalize(path).unwrap_or_else(|_| path.into());
    let cwd: rusqlite::Result<String> = crate::session_row::cwd(&shared.db(), &session.to_string());
    cwd.is_ok_and(|cwd| real(Path::new(&cwd)).starts_with(real(path)))
}

/// Whether `session` runs no turn, left no work that wakes it, and has no
/// prompt queued or on its way. An automation's run also waits for its
/// wake-ups and workers, as its chat goes on after them.
fn done(shared: &Shared, session: SessionId) -> bool {
    let id = session.to_string();
    let Ok(live) = shared.engine().live(&id) else {
        return false;
    };
    if matches!(live.turn, TurnState::Running { .. }) || crate::report::left_work(&live) {
        return false;
    }
    let prompted: rusqlite::Result<bool> = shared.with_db(|db| {
        let (run, queued): (Option<String>, bool) = db.query_row(
            "SELECT current_run, EXISTS (SELECT 1 FROM prompts p \
             WHERE p.session_id = s.session_id AND p.status = 'queued') \
             FROM sessions s WHERE session_id = ?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(queued
            || match run {
                Some(run) => crate::scheduler::in_flight(db, &id, &run, live.last_turn)?,
                None => false,
            })
    });
    prompted.is_ok_and(|prompted| !prompted)
        && crate::automation::tree::goes_on(shared, session).is_ok_and(|goes_on| !goes_on)
}

/// Removes the worktree `session`'s agent merged, if it did and is done:
/// called whenever nothing more is held of its session's reports.
pub(crate) fn agent_done(shared: &Arc<Shared>, session: SessionId) {
    try_removal(shared, session, first_pause());
}

/// [`agent_done`], a removal put off being tried again after `pause` at the
/// earliest.
fn try_removal(shared: &Arc<Shared>, session: SessionId, pause: Duration) {
    let id = session.to_string();
    let stored = |db: &Connection| {
        db.query_row(
            "SELECT 1 FROM merged_worktrees WHERE session_id = ?1",
            [&id],
            |_| Ok(()),
        )
        .optional()
    };
    // Before chasmd has recovered, `resume` looks again.
    if !matches!(shared.with_db(stored), Ok(Some(())))
        || shared.state().rejection().is_some()
        || !done(shared, session)
    {
        return;
    }
    let taken: rusqlite::Result<Option<String>> = (shared.db())
        .query_row(
            "DELETE FROM merged_worktrees WHERE session_id = ?1 RETURNING removal",
            [&id],
            |r| r.get(0),
        )
        .optional();
    let json = match taken {
        Ok(Some(json)) => json,
        // Another try took it.
        Ok(None) => return,
        Err(e) => return eprintln!("chasmd: session {id}: cannot take its removal: {e}"),
    };
    let removal = match serde_json::from_str::<Action>(&json) {
        Ok(removal) => removal,
        Err(e) => return eprintln!("chasmd: session {id}: cannot read its removal: {e}"),
    };
    let shared = shared.clone();
    thread::spawn(move || {
        let (tx, rx) = mpsc::channel();
        let action_id = ActionId(chasm_core::clock::ulid());
        act_now(&shared, &Reply::Internal(tx), action_id, &removal, None);
        let Ok(ActResult::Rejected { reason }) = rx.recv() else {
            return;
        };
        let why = crate::report::refusal(&reason);
        let (Some(processes), Action::RemoveWorktree { worktree, .. }) =
            (passing(&reason), &removal)
        else {
            return eprintln!("chasmd: session {id}: its merged worktree stays: {why}");
        };
        // One stored since is of a later merge.
        let kept = shared.db().execute(
            "INSERT OR IGNORE INTO merged_worktrees (session_id, removal) VALUES (?1, ?2)",
            [&id, &json],
        );
        if let Err(e) = kept {
            return eprintln!("chasmd: session {id}: its merged worktree stays: {why}; {e}");
        }
        eprintln!("chasmd: session {id}: its merged worktree goes later: {why}");
        let path = PathBuf::from(&worktree.path);
        let weak = Arc::downgrade(&shared);
        drop(shared);
        thread::sleep(pause);
        if let Some(shared) = wait_until_free(&weak, &path, &processes) {
            try_removal(&shared, session, (pause * 2).min(PAUSE_MAX));
        }
    });
}

/// The processes to wait for if `reason` refused a removal only for what
/// ends by itself: processes working in the worktree, or another operation
/// on it, for which there are none.
fn passing(reason: &Rejection) -> Option<Vec<WorktreeProcess>> {
    match reason {
        Rejection::WorktreeBusy {} => Some(Vec::new()),
        Rejection::WorktreeChanged {
            changes,
            inspection,
            ..
        } if changes.iter().all(|c| remove::of_processes(c)) => Some(
            (inspection.as_ref())
                .map(|i| i.processes.clone())
                .unwrap_or_default(),
        ),
        _ => None,
    }
}

/// Waits until none of `processes` works in the worktree at `path` and no
/// operation runs on it; `None` once chasmd stops.
fn wait_until_free(
    shared: &Weak<Shared>,
    path: &Path,
    processes: &[WorktreeProcess],
) -> Option<Arc<Shared>> {
    let there = |p: &WorktreeProcess| {
        procs::read(p.pid).is_some_and(|now| {
            // A directory that can't be read may be this one.
            now.start_us == p.start_us
                && (now.cwd.as_os_str().is_empty() || now.cwd.starts_with(path))
        })
    };
    loop {
        let shared = shared.upgrade()?;
        let running = shared.worktree_ops.runs.lock().unwrap();
        let free = !busy(&shared, &running, path);
        drop(running);
        if free && !processes.iter().any(there) {
            return Some(shared);
        }
        drop(shared);
        thread::sleep(POLL.min(first_pause()));
    }
}

/// Removes the worktrees whose agents got done while chasmd was down.
pub(crate) fn resume(shared: &Arc<Shared>) {
    let sessions = shared.with_db(|db| {
        db.prepare("SELECT session_id FROM merged_worktrees")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()
    });
    for session in sessions.unwrap_or_default() {
        if let Ok(session) = session.parse() {
            agent_done(shared, session);
        }
    }
}
