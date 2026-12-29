use super::*;

/// at its step and stores the result of the action that ran it. An
/// interrupted removal is forgotten instead: its token may no longer
/// match, or its worktree may be gone, so removing it starts again with
/// a new inspection; its snapshot is dropped if the worktree is still as
/// the snapshot holds it. Returns what it couldn't do.
pub fn reconcile(shared: &Shared) -> Vec<String> {
    struct Row {
        op_id: String,
        action: Option<String>,
        hash: Option<Vec<u8>>,
        step: i64,
        hook: Option<(i64, i64)>,
        attempt: Option<String>,
        started_ms: i64,
    }
    let rows: rusqlite::Result<Vec<Row>> = shared.with_db(|db| {
        db.prepare(
            "SELECT op_id, pending_action, pending_hash, step, hook_pid, hook_start_us, \
             attempt, started_at FROM worktree_ops WHERE state = 'running'",
        )?
        .query_map([], |r| {
            Ok(Row {
                op_id: r.get(0)?,
                action: r.get(1)?,
                hash: r.get(2)?,
                step: r.get(3)?,
                hook: r.get::<_, Option<i64>>(4)?.zip(r.get::<_, Option<i64>>(5)?),
                attempt: r.get(6)?,
                started_ms: r.get(7)?,
            })
        })?
        .collect()
    });
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => return vec![format!("cannot list worktree operations: {e}")],
    };
    let mut errors = Vec::new();
    for row in rows {
        let Row {
            op_id,
            action,
            hash,
            step,
            hook,
            attempt,
            started_ms,
        } = row;
        let token = attempt.and_then(|a| a.parse().ok()).map(hook_token);
        stop_orphans(
            hook.map(|(pid, start_us)| (pid as i32, start_us as u64)),
            token.as_deref(),
            started_ms,
        );
        let Ok(id) = op_id.parse::<ActionId>() else {
            errors.push(format!("worktree operation {op_id:?} has a bad ID"));
            continue;
        };
        let label = shared
            .with_db(|db| read_op(db, id))
            .ok()
            .flatten()
            .and_then(Result::ok)
            .and_then(|s| s.row().steps.get(step as usize).cloned());
        let message = match label {
            Some(label) => format!("chasmd stopped during step {}, {label}", step + 1),
            None => "chasmd stopped while it ran".to_owned(),
        };
        let result = rejected(Rejection::WorktreeFailed(failure(
            WorktreeStage::Interrupted,
            message,
            None,
        )));
        // Before the row goes, so a stop meanwhile leaves the removal to
        // drop it again.
        if let Some(Ok(stored)) = shared.with_db(|db| read_op(db, id)).ok().flatten() {
            forget_unremoved(shared, &stored);
        }
        let stored = (|| {
            let mut db = shared.db();
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Stored even for an ID retention calls expired: the action
            // is known to have run, and its sender gets this result.
            if let (Some(action), Some(hash)) = (action.and_then(|a| a.parse().ok()), &hash)
                && !command::has_receipt(&tx, action)?
            {
                command::store_receipt(&tx, action, hash, &result)?;
            }
            let before = read_op(&tx, id)?.and_then(Result::ok);
            let removal = before
                .as_ref()
                .is_some_and(|s| matches!(s.op.plan, Plan::Remove(_)));
            if removal {
                tx.execute("DELETE FROM worktree_ops WHERE op_id = ?1", [&op_id])?;
            } else {
                tx.execute(
                    "UPDATE worktree_ops SET state = 'interrupted', pending_action = NULL, \
                     pending_hash = NULL, hook_pid = NULL, hook_start_us = NULL, updated_at = ?2 \
                     WHERE op_id = ?1",
                    params![op_id, now_ms()],
                )?;
            }
            let row = read_op(&tx, id)?.and_then(Result::ok);
            tx.commit()?;
            Ok::<_, rusqlite::Error>((before, row))
        })();
        match stored {
            Ok((before, row)) => {
                if let Some(before) = &before
                    && let Err(e) = bring::settle_cut_short(shared, &before.op)
                {
                    errors.push(format!(
                        "cannot settle the changes move {op_id} brings: {e}"
                    ));
                }
                let row = row.map(|r| r.row());
                held_changed(shared, row.as_ref().and_then(|row| row.session));
                publish(shared, id, row);
                if let Some(before) = before {
                    shared.load(Load::path(before.op.root().to_string_lossy().into_owned()));
                }
            }
            Err(e) => errors.push(format!("cannot interrupt worktree operation {op_id}: {e}")),
        }
    }
    prune_train_worktrees(shared);
    errors
}

/// Removes any merge-train scratch worktrees left behind by an earlier
/// interrupted chasmd process.
fn prune_train_worktrees(shared: &Shared) {
    let projects: rusqlite::Result<Vec<(String, String, String)>> = shared.with_db(|db| {
        db.prepare(
            "SELECT project_id, root, common_git_dir FROM projects WHERE common_git_dir IS NOT NULL",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect()
    });
    let Ok(projects) = projects else { return };
    for (project_id, root, git_dir) in projects {
        let project = Project {
            root: PathBuf::from(&root),
            git_dir: PathBuf::from(&git_dir),
        };
        if let Ok(profile) = crate::profile::of_project(shared, &ProjectId(project_id))
            && let Ok(tools) = tools_for(shared, &profile)
            && let Err(e) = chasm_worktree::train::prune_stale(&tools, &project)
        {
            eprintln!("chasmd: cannot prune merge-train worktree in {root}: {e}");
        }
    }
}

/// The removals in the project at `root` running now: their plans and
/// when each started.
pub(super) fn running_removals(
    shared: &Shared,
    root: &Path,
) -> Result<Vec<(Box<RemovePlan>, i64)>, String> {
    shared
        .with_db(|db| {
            let ids: Vec<String> = db
                .prepare(
                    "SELECT op_id FROM worktree_ops WHERE kind = 'remove' AND state = 'running'",
                )?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut removals = Vec::new();
            for id in ids.iter().filter_map(|id| id.parse::<ActionId>().ok()) {
                if let Some(Ok(stored)) = read_op(db, id)?
                    && let Plan::Remove(plan) = stored.op.plan
                    && plan.main_root == root
                {
                    removals.push((plan, stored.op.started_ms));
                }
            }
            Ok(removals)
        })
        .map_err(|e: rusqlite::Error| e.to_string())
}

/// Whether `snapshot` may be one a removal of `running` took: until it
/// ends, the worktree isn't removed.
pub(super) fn taken_by(
    running: &[(Box<RemovePlan>, i64)],
    snapshot: &chasm_worktree::snapshot::Snapshot,
) -> bool {
    running
        .iter()
        .any(|(plan, since)| plan.took(snapshot, *since))
}

/// Unlocks, rebases or merges a worktree as `UnlockWorktree`,
/// Deletes, in the background, what removals left in each project's
/// trash: a stop of chasmd cuts its deleting short.
pub(crate) fn sweep_trash(shared: &Shared) {
    let dirs: Result<Vec<String>, _> = shared.with_db(|db| {
        // A folder project has no git dir, so its folder's trash, if it
        // has one, is never swept.
        db.prepare("SELECT common_git_dir FROM projects WHERE common_git_dir IS NOT NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()
    });
    match dirs {
        Ok(dirs) => {
            // One on a drive that doesn't answer keeps neither the others
            // nor chasmd's start waiting.
            let until = Instant::now() + crate::asks::LATE_WAIT;
            let asked: Vec<_> = (dirs.into_iter())
                .map(|dir| {
                    let dir = PathBuf::from(dir);
                    (shared.listing.trash).begin(dir.clone(), until, move |_| {
                        chasm_worktree::trash::sweep(&dir)
                    })
                })
                .collect();
            for asked in asked {
                shared.listing.trash.wait(asked);
            }
        }
        Err(e) => eprintln!("chasmd: cannot list projects to empty their trash: {e}"),
    }
}

/// Deletes the project's expired snapshots, but those of removals running
/// now.
pub(super) fn expire(shared: &Shared, tools: &Tools, root: &Path) -> Result<Vec<String>, String> {
    let running = running_removals(shared, root)?;
    chasm_worktree::snapshot::expire(tools, root, now_ms(), |s| taken_by(&running, s))
}

/// Deletes the snapshot an interrupted removal took, if its worktree is
/// still as the snapshot holds it, as a failed one does.
pub(super) fn forget_unremoved(shared: &Shared, stored: &Stored) {
    let Plan::Remove(plan) = &stored.op.plan else {
        return;
    };
    let forgotten = crate::profile::of_project(shared, &stored.op.project)
        .and_then(|profile| tools_for(shared, &profile))
        .and_then(|tools| plan.forget_unremoved(&tools, stored.op.started_ms));
    if let Err(e) = forgotten {
        eprintln!(
            "chasmd: cannot drop the snapshot of the removal of {}: {e}",
            plan.path.display()
        );
    }
}

/// What a run's hooks, and what they start, carry as [`RUN_TOKEN_ENV`]:
/// from its action ID, stored before its first step, so a later chasmd
/// finds them even once the hook that started them has exited.
pub(super) fn hook_token(attempt: ActionId) -> String {
    format!("worktree-{attempt}")
}

/// Stops what is left of the hooks of a run a previous chasmd started on or
/// after `started_ms`: the process group of the hook running then, if
/// `group`'s pid still names the process that started at its time, and
/// every process carrying `token`, which finds descendants of hooks that
/// have exited, but not those whose environment macOS withholds.
#[cfg(windows)]
pub(super) fn stop_orphans(group: Option<(i32, u64)>, _: Option<&str>, _: i64) {
    // The unnamed job dies with chasmd. Check the recorded identity in
    // case termination is still in progress.
    if let Some((pid, start_us)) = group {
        use chasm_run::procs::{STOP_GRACE, Stop, stop_trees};
        match stop_trees(
            &[Stop {
                pid,
                start_us,
                ask: chasm_core::os::Signal::Terminate.raw(),
            }],
            |_| false,
            STOP_GRACE,
        ) {
            Err(e) => eprintln!("chasmd: cannot stop orphan hook {pid}: {e}"),
            Ok((_, left)) if !left.is_empty() => {
                eprintln!("chasmd: orphan hook processes still running: {left:?}")
            }
            _ => {}
        }
    }
}
#[cfg(unix)]
pub(super) fn stop_orphans(group: Option<(i32, u64)>, token: Option<&str>, started_ms: i64) {
    let mut group = group
        .filter(|&(pid, start_us)| chasm_worktree::procs::start_us(pid) == Some(start_us))
        .map(|(pid, _)| pid);
    let boot = chasm_run::procs::boot_session_uuid().ok();
    let started_us = (started_ms.max(0) as u64).saturating_mul(1000);
    let not_before = chasm_run::procs::earliest_start_us(started_us);
    // Whether any is left, `sig` 0 signalling none.
    let mut signal = |sig: i32| {
        // SAFETY: plain syscalls; the group is the hook's, checked by its
        // leader's start time. Its ID isn't reused while any of it is
        // left, so it stays the hook's after the leader exits, and is
        // forgotten once it is gone.
        let in_group = group.is_some_and(|pid| unsafe { libc::killpg(pid, sig) } == 0);
        if !in_group {
            group = None;
        } else if sig == 0 {
            return true;
        }
        let tokened = match (token, &boot) {
            (Some(token), Some(boot)) => {
                chasm_run::procs::signal_leftovers(token, None, None, not_before, boot, sig)
                    .is_ok_and(|pids| !pids.is_empty())
            }
            _ => false,
        };
        in_group || tokened
    };
    if !signal(0) {
        return;
    }
    eprintln!("chasmd: stopping the worktree hooks a previous chasmd left running");
    signal(libc::SIGTERM);
    let deadline = Instant::now() + ORPHAN_GRACE;
    while signal(0) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    if signal(0) {
        signal(libc::SIGKILL);
    }
}
