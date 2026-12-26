//! Removing the worktree an agent merged and works in, once it is done
//! (`Action::RemoveMergedWorktree`). The removal is stored until then, with
//! the token of an inspection right after the merge, so what changes there
//! since keeps the worktree.

use chasm_model::TurnState;

use super::*;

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
    let cwd: rusqlite::Result<String> = shared.db().query_row(
        "SELECT cwd FROM sessions WHERE session_id = ?1",
        [session.to_string()],
        |r| r.get(0),
    );
    cwd.is_ok_and(|cwd| real(Path::new(&cwd)).starts_with(real(path)))
}

/// Whether `session` runs no turn, left no work that wakes it, and has no
/// prompt queued or on its way.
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
}

/// Removes the worktree `session`'s agent merged, if it did and is done:
/// called whenever nothing more is held of its session's reports.
pub(crate) fn agent_done(shared: &Arc<Shared>, session: SessionId) {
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
    let taken: rusqlite::Result<String> = shared.db().query_row(
        "DELETE FROM merged_worktrees WHERE session_id = ?1 RETURNING removal",
        [&id],
        |r| r.get(0),
    );
    let removal = match taken.map(|json| serde_json::from_str::<Action>(&json)) {
        Ok(Ok(removal)) => removal,
        other => return eprintln!("chasmd: session {id}: cannot read its removal: {other:?}"),
    };
    let shared = shared.clone();
    thread::spawn(move || {
        let (tx, rx) = mpsc::channel();
        let action_id = ActionId(ulid::Ulid::generate());
        act_now(&shared, &Reply::Internal(tx), action_id, &removal, None);
        if let Ok(ActResult::Rejected { reason }) = rx.recv() {
            let why = crate::report::refusal(&reason);
            eprintln!("chasmd: session {id}: its merged worktree stays: {why}");
        }
    });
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
