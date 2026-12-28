//! The worktrees chasmd makes, brings back and removes by itself for an
//! automation's run ([`crate::automation::tree`]): operations like any
//! other, whose caller waits for the result. One that fails to make or
//! bring back a worktree is undone, and one a restart cut off waits for its
//! caller rather than for the user.

use sha2::{Digest, Sha256};

use super::*;

/// Why chasmd's own operation came to nothing.
pub(crate) enum NotRun {
    /// Something else is going on there, or chasmd takes no work: later it
    /// may run.
    Busy(String),
    Failed(String),
}

fn came_to(result: Result<ActResult, mpsc::RecvError>) -> Result<(), NotRun> {
    match result {
        Ok(ActResult::Done { .. }) => Ok(()),
        Ok(ActResult::Rejected { reason }) => Err(match reason {
            Rejection::WorktreeBusy {} => {
                NotRun::Busy("another operation is going on there".into())
            }
            Rejection::NotReady {} | Rejection::DaemonFailed {} => {
                NotRun::Busy("chasm isn't ready".into())
            }
            Rejection::WorktreeChanged { changes, .. } => NotRun::Busy(changes.join(", ")),
            Rejection::WorktreeFailed(failure) => NotRun::Failed(failure.message),
            Rejection::Internal { message } => NotRun::Failed(message),
            other => NotRun::Failed(format!("{other:?}")),
        }),
        Err(_) => Err(NotRun::Failed("its thread ended".into())),
    }
}

/// Carries out `plan`, a `kind` for automation run `run` of `project`, and
/// waits for its end.
pub(crate) fn make_own(
    shared: &Arc<Shared>,
    project: &ProjectId,
    run: &str,
    kind: WorktreeOpKind,
    plan: CreatePlan,
) -> Result<(), NotRun> {
    let profile = crate::profile::of_project(shared, project).map_err(NotRun::Failed)?;
    let id = ActionId(chasm_core::clock::ulid());
    let op = Op {
        id,
        kind,
        project: project.clone(),
        plan: Plan::Create(Box::new(plan)),
        request: Request {
            run: Some(run.to_owned()),
            ..Request::default()
        },
        action: id,
        hash: Sha256::digest(id.to_string()).to_vec(),
        from: 0,
        started_ms: now_ms(),
        session: None,
        placed: false,
        moved: false,
        undo: false,
        waits: false,
    };
    let (tx, rx) = mpsc::channel();
    let running = shared.worktree_ops.runs.lock().unwrap();
    match admit(shared, &running, op, &profile.id) {
        Ok(op) => launch(shared, running, op, vec![Reply::Internal(tx)], None),
        Err(result) => {
            drop(running);
            return came_to(Ok(result));
        }
    }
    came_to(rx.recv())
}

/// Removes `worktree`, inspected as `token`, as [`Policy::Run`] allows, and
/// waits for its end.
pub(crate) fn remove_own(
    shared: &Arc<Shared>,
    worktree: chasm_protocol::WorktreeRef,
    token: String,
    delete_branch: bool,
) -> Result<(), NotRun> {
    let (tx, rx) = mpsc::channel();
    let id = ActionId(chasm_core::clock::ulid());
    let own = Some(Policy::Run {});
    let action = Action::RemoveWorktree {
        worktree,
        token,
        delete_branch,
        // `own` goes before it.
        policy: RemovalPolicy::Cleanup {},
    };
    act_now(shared, &Reply::Internal(tx), id, &action, own);
    came_to(rx.recv())
}

/// The operations for run `run` that stopped short, each with its last
/// attempt and kind.
fn left(db: &Connection, run: &str) -> rusqlite::Result<Vec<(ActionId, ActionId, String)>> {
    let rows: Vec<(String, Option<String>, String)> = db
        .prepare_cached(
            "SELECT op_id, attempt, kind FROM worktree_ops \
             WHERE json_extract(request, '$.run') = ?1 AND state <> 'running'",
        )?
        .query_map([run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok((rows.into_iter())
        .filter_map(|(op, attempt, kind)| {
            let op = op.parse().ok()?;
            Some((op, attempt.and_then(|a| a.parse().ok()).unwrap_or(op), kind))
        })
        .collect())
}

/// Goes on with the restore for run `run` that a restart cut off, and waits
/// for its end; `None` if there is none.
pub(crate) fn finish_own(shared: &Arc<Shared>, run: &str) -> Option<Result<(), NotRun>> {
    let left = match shared.with_db(|db| left(db, run)) {
        Ok(left) => left,
        Err(e) => return Some(Err(NotRun::Failed(e.to_string()))),
    };
    let (op, attempt, _) = left.into_iter().find(|(_, _, kind)| kind == "restore")?;
    let (tx, rx) = mpsc::channel();
    let id = ActionId(chasm_core::clock::ulid());
    let action = Action::RetryWorktreeOp { op, attempt };
    act_now(shared, &Reply::Internal(tx), id, &action, None);
    Some(came_to(rx.recv()))
}

/// The runs whose worktree a restart kept from coming back.
pub(crate) fn unfinished_own(db: &Connection) -> rusqlite::Result<Vec<String>> {
    db.prepare(
        "SELECT json_extract(request, '$.run') FROM worktree_ops \
         WHERE json_extract(request, '$.run') IS NOT NULL \
         AND kind = 'restore' AND state <> 'running'",
    )?
    .query_map([], |r| r.get(0))?
    .collect()
}

/// Forgets the operations for run `run` that stopped short.
pub(crate) fn forget_own(shared: &Shared, run: &str) -> rusqlite::Result<()> {
    let left = shared.with_db(|db| {
        let left = left(db, run)?;
        for (op, ..) in &left {
            db.execute(
                "DELETE FROM worktree_ops WHERE op_id = ?1 AND state <> 'running'",
                [op.to_string()],
            )?;
        }
        Ok::<_, rusqlite::Error>(left)
    })?;
    let ids: Vec<ActionId> = left.into_iter().map(|(op, ..)| op).collect();
    withdrawn(shared, &ids);
    Ok(())
}
