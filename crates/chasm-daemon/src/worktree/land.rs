use super::*;

/// [`command::act_detached`], which keeps its receipt. It holds the
/// checkouts it works in meanwhile, so no operation, rebase, merge or
/// unlock starts there, and has the project's worktrees read again once
/// git ran.
pub(crate) fn land(
    shared: &Arc<Shared>,
    action_id: ActionId,
    action: &Action,
    conn: &Conn,
) -> Result<Option<Created>, Rejection> {
    let (Action::UnlockWorktree { worktree }
    | Action::RebaseWorktree { worktree, .. }
    | Action::MergeWorktree { worktree, .. }) = action
    else {
        unreachable!("routed by its kind")
    };
    if let Action::MergeWorktree {
        from: Some(worker), ..
    } = action
    {
        crate::report::attempted(shared, *worker);
    }
    let asker = match action {
        Action::MergeWorktree { from, .. } => *from,
        _ => None,
    };
    let mut hold = Hold {
        shared,
        action: action_id,
        target: None,
        turn: asker.and_then(|a| crate::report::turn(shared, a)),
        canceled: false,
        ended: None,
        wait: matches!(action, Action::MergeWorktree { wait: true, .. }).then_some(conn),
    };
    hold.add(Path::new(&worktree.path), CheckoutRole::Source)?;
    let result = match action {
        Action::UnlockWorktree { .. } => unlock(shared, worktree),
        Action::RebaseWorktree { onto, from, .. } => {
            rebase(shared, worktree, onto.as_deref(), *from)
        }
        Action::MergeWorktree {
            into,
            rebase,
            no_verify,
            from,
            remove,
            ..
        } => {
            let options = chasm_worktree::land::MergeOptions {
                into: into.as_deref(),
                rebase: *rebase,
                no_verify: *no_verify,
            };
            let mut head = None;
            let mut subjects = Vec::new();
            let result = merge(
                shared,
                &mut hold,
                worktree,
                &options,
                *from,
                &mut head,
                &mut subjects,
            );
            hold.ended = (!hold.canceled).then(|| board::Ended::of(&result, head.as_deref()));
            crate::report::merged(
                shared,
                crate::report::Merge {
                    action: action_id,
                    path: Path::new(&worktree.path),
                    from: *from,
                    remove: *remove,
                    head: head.as_deref(),
                    subjects,
                },
                &result,
            );
            if let (Some(conn), Some(worker)) = (hold.wait, from) {
                crate::report::landed(
                    shared,
                    conn,
                    crate::report::Landed {
                        action: action_id,
                        worker: *worker,
                        remove: *remove,
                        head: head.as_deref(),
                    },
                    &result,
                );
            }
            result
        }
        _ => unreachable!("routed by its kind"),
    };
    drop(hold);
    // Its turn may have ended before the row said the merge failed.
    if let Some(asker) = asker {
        board::settle(shared, asker);
    }
    match result {
        ActResult::Done { created, .. } => Ok(created),
        ActResult::Rejected { reason } => Err(reason),
    }
}

/// The checkouts a rebase, merge or unlock works in, let go when it is
/// dropped.
pub(super) struct Hold<'a> {
    shared: &'a Arc<Shared>,
    action: ActionId,
    /// The queue it is in.
    target: Option<MergeTarget>,
    /// The turn that asked for the merge.
    turn: Option<chasm_model::TurnId>,
    /// The merge was given up before its target moved.
    canceled: bool,
    /// How the merge ended, for its row to say.
    ended: Option<board::Ended>,
    /// The connection of a command that waits for the merge, which is
    /// canceled if it closes. None for the app's, which outlives the app.
    wait: Option<&'a Conn>,
}

impl Hold<'_> {
    /// Holds the worktree at `path` too, as `role`, unless an operation,
    /// another rebase, merge or unlock, or a rewind or undo putting files
    /// back is there.
    fn add(&mut self, path: &Path, role: CheckoutRole) -> Result<(), Rejection> {
        let path = chasm_core::os::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let ops = &self.shared.worktree_ops;
        let mine = (ops.held.lock().unwrap().get(&self.action))
            .is_some_and(|held| held.iter().any(|h| h.path == path));
        if mine {
            return Ok(());
        }
        let running = ops.runs.lock().unwrap();
        // Locked until it is held, so no rewind or undo begins between.
        let db = self.shared.db();
        let stepping = crate::rewind::stepping_in(&db, &path).map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
        if stepping || busy(self.shared, &running, &path) {
            return Err(Rejection::WorktreeBusy {});
        }
        let mut held = ops.held.lock().unwrap();
        held.entry(self.action)
            .or_default()
            .push(HeldCheckout { path, role });
        Ok(())
    }

    /// Queues the merge of `branch` in `worktree` for its turn. Returns
    /// whether we waited and must inspect both checkouts again.
    fn join(
        &mut self,
        project: &Project,
        asked: board::Asked<'_>,
        into: &str,
    ) -> Result<bool, ActResult> {
        let ops = &self.shared.worktree_ops;
        let key = (project.git_dir.clone(), into.to_owned());
        let mut queues = ops.merges.lock().unwrap();
        let queue = queues.entry(key.clone()).or_default();
        let ahead = queue.len();
        if ahead > 0 && self.wait.is_none() {
            return Err(rejected(Rejection::WorktreeBusy {}));
        }
        queue.push_back(self.action);
        self.target = Some(key.clone());
        board::asked(self.shared, &key, queue, asked);
        drop(queues);
        if ahead == 0 {
            return Ok(false);
        }

        self.release();
        let conn = self.wait.expect("only a waiting merge queues");
        conn.push_global(ServerMsg::MergeWaiting {
            action_id: self.action,
            into: into.to_owned(),
            ahead,
        });
        let mut queues = ops.merges.lock().unwrap();
        loop {
            if conn.is_closed() {
                self.canceled = true;
                return Err(check_failed("merge canceled while waiting".into(), None));
            }
            if queues[&key].front() == Some(&self.action) {
                board::started(self.shared, self.action);
                return Ok(true);
            }
            queues = ops.merge_changed.wait(queues).unwrap();
        }
    }

    fn release(&self) {
        let mut held = (self.shared.worktree_ops.held.lock()).unwrap_or_else(|e| e.into_inner());
        let released = held.remove(&self.action).is_some();
        drop(held);
        // The prompts the hold kept from starting a turn look again.
        if released {
            self.shared.engine().poke_all();
        }
    }
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.release();
        if let Some(key) = &self.target {
            let ops = &self.shared.worktree_ops;
            let mut queues = ops.merges.lock().unwrap_or_else(|e| e.into_inner());
            let queue = queues.get_mut(key).unwrap();
            queue.retain(|id| *id != self.action);
            board::ended(self.shared, key, self.action, self.ended.take(), queue);
            if queue.is_empty() {
                queues.remove(key);
            }
            ops.merge_changed.notify_all();
        }
    }
}

/// Unlocks `worktree`, if git has it locked.
pub(super) fn unlock(shared: &Shared, worktree: &chasm_protocol::WorktreeRef) -> ActResult {
    let unlocked = (|| {
        let project = project_of(shared, &worktree.project)?.ok_or("no such project")?;
        let tools = crate::profile::of_project(shared, &worktree.project)
            .and_then(|profile| tools_for(shared, &profile))?;
        let unlocked = chasm_worktree::remove::unlock(&tools, &project, Path::new(&worktree.path));
        refresh(shared, &project.root);
        unlocked
    })();
    match unlocked {
        Ok(()) => ActResult::Done {
            created: None,
            draft_rev: None,
        },
        Err(e) => check_failed(e, None),
    }
}

/// [`command::act_detached`] for `SetWorktreeBase`: records the base of
/// the worktree's branch, as `chasm worktree set-base` does, and has the
/// project's worktrees read again so the sidebar shows it.
pub(crate) fn set_base(
    shared: &Arc<Shared>,
    _: ActionId,
    action: &Action,
) -> Result<Option<Created>, Rejection> {
    let Action::SetWorktreeBase { worktree, base } = action else {
        unreachable!("routed by its kind")
    };
    let failed = |message: String| match check_failed(message, None) {
        ActResult::Rejected { reason } => reason,
        ActResult::Done { .. } => unreachable!("a rejection"),
    };
    let catalog = match catalog_of(shared, &worktree.project, None) {
        Ok(Some(catalog)) => catalog,
        Ok(None) => return Err(Rejection::NotFound {}),
        Err(e) => return Err(failed(e)),
    };
    let path = Path::new(&worktree.path);
    let Some(found) = catalog.worktrees.iter().find(|w| w.path == path) else {
        return Err(failed(format!(
            "{} isn't a worktree of the project",
            worktree.path
        )));
    };
    let Some(branch) = found.branch_name() else {
        return Err(failed(
            "HEAD is detached; there is no branch to give a base".into(),
        ));
    };
    let tools = crate::profile::of_project(shared, &worktree.project)
        .and_then(|profile| tools_for(shared, &profile))
        .map_err(failed)?;
    let root = &catalog.project.root;
    match chasm_worktree::land::base_branch(&tools, root, base).map_err(failed)? {
        None => {
            return Err(failed(format!(
                "{base} isn't a local branch, or a remote's branch with a local one of its name"
            )));
        }
        Some(target) if target == branch => {
            return Err(failed(format!("{branch} can't be its own base")));
        }
        Some(_) => {}
    }
    chasm_worktree::create::set_base(&tools, root, branch, base).map_err(failed)?;
    refresh(shared, root);
    Ok(None)
}

/// How long a rebase or a merge may run, its hooks with it.
pub(super) const REBASE_TIMEOUT: Duration = Duration::from_secs(600);

/// A rejection as `WorktreeFailed` in its check.
pub(super) fn check_failed(message: String, exit_code: Option<i32>) -> ActResult {
    rejected(Rejection::WorktreeFailed(failure(
        WorktreeStage::Check,
        message,
        exit_code,
    )))
}

pub(super) enum CheckoutRole {
    Source,
    MergeTarget,
}

/// Refuses rewriting the branch checked out at `path` while an agent
/// there but `from` runs a turn or waits on a request. A merge's target
/// checkout isn't checked: a fast-forward only moves its files forward,
/// the same under an agent waiting on a question or an approval as under
/// one running a turn.
pub(super) fn agents_busy(
    shared: &Shared,
    path: &Path,
    from: Option<SessionId>,
) -> Result<(), ActResult> {
    let agents = crate::removal::chasm_in(shared, path, None)
        .map_err(|e| check_failed(e, None))?
        .agents;
    for agent in agents.into_iter().filter(|a| Some(a.session) != from) {
        let reason = match agent.state {
            WorktreeAgentState::Working {} => BusyReason::Turn {},
            WorktreeAgentState::Waiting {} => BusyReason::Request {},
            WorktreeAgentState::Idle {} => continue,
        };
        let agent = chasm_protocol::BusyAgent {
            session: agent.session,
            checkout: path.display().to_string(),
        };
        return Err(rejected(Rejection::Busy {
            reason,
            agent: Some(agent),
        }));
    }
    Ok(())
}

/// The project of `worktree`, the worktree as git lists it, and the tools
/// to run git with, unless an agent in it but `from` is busy.
pub(super) fn rewritable(
    shared: &Shared,
    worktree: &chasm_protocol::WorktreeRef,
    from: Option<SessionId>,
) -> Result<(Catalog, chasm_catalog::Worktree, Tools), ActResult> {
    let path = Path::new(&worktree.path);
    agents_busy(shared, path, from)?;
    let catalog = match catalog_of(shared, &worktree.project, None) {
        Ok(Some(catalog)) => catalog,
        Ok(None) => return Err(rejected(Rejection::NotFound {})),
        Err(e) => return Err(check_failed(e, None)),
    };
    let Some(found) = catalog.worktrees.iter().find(|w| w.path == path).cloned() else {
        return Err(check_failed(
            format!("{} isn't a worktree of the project", worktree.path),
            None,
        ));
    };
    let tools = crate::profile::of_project(shared, &worktree.project)
        .and_then(|profile| tools_for(shared, &profile))
        .map_err(|e| check_failed(e, None))?;
    Ok((catalog, found, tools))
}

/// The latest lines of a rebase's or merge's output, bounded as an
/// operation's log is.
#[derive(Default)]
pub(super) struct Tail {
    lines: VecDeque<String>,
    bytes: usize,
    truncated: bool,
}

impl Tail {
    fn push(&mut self, line: &str) {
        self.bytes += line.len();
        self.lines.push_back(line.to_owned());
        while self.lines.len() > LOG_LINES || (self.bytes > LOG_BYTES && self.lines.len() > 1) {
            let dropped = self.lines.pop_front().expect("more than one line");
            self.bytes -= dropped.len();
            self.truncated = true;
        }
    }

    /// `e` as a rejection, with this output.
    fn failed(self, e: StepError) -> ActResult {
        let mut failure = step_failure(WorktreeStage::Check, e);
        failure.output = Vec::from(self.lines).join("\n");
        failure.truncated = self.truncated;
        rejected(Rejection::WorktreeFailed(failure))
    }
}

/// Rebases `worktree` onto `onto`, else its base, as `chasm worktree
/// rebase` does, unless an agent in it but `from` is busy.
pub(super) fn rebase(
    shared: &Shared,
    worktree: &chasm_protocol::WorktreeRef,
    onto: Option<&str>,
    from: Option<SessionId>,
) -> ActResult {
    let (catalog, found, tools) = match rewritable(shared, worktree, from) {
        Ok(found) => found,
        Err(result) => return result,
    };
    let path = Path::new(&worktree.path);
    let stopped_before = chasm_worktree::land::stopped_rebase(&tools, path).is_some();
    let stop = AtomicBool::new(false);
    let mut tail = Tail::default();
    let mut ctx = StepCtx {
        tools: &tools,
        timeout: REBASE_TIMEOUT,
        stop: &stop,
        on_line: &mut |line| tail.push(line),
        on_spawn: &mut |_| {},
    };
    let rebased = chasm_worktree::land::rebase(&catalog.project, &found, onto, &mut ctx);
    refresh(shared, &catalog.project.root);
    match rebased {
        Ok(done) => ActResult::Done {
            created: Some(Created::Rebased {
                branch: done.branch.unwrap_or_default(),
                onto: done.onto,
                moved: done.before != done.after,
                commits: done.commits,
            }),
            draft_rev: None,
        },
        Err(e) => match chasm_worktree::land::stopped_rebase(&tools, path) {
            Some(conflicts) if !stopped_before && !conflicts.is_empty() => {
                rejected(Rejection::RebaseStopped {
                    onto: match onto {
                        Some(onto) => onto.to_owned(),
                        None => chasm_worktree::land::base(&tools, &catalog.project, &found)
                            .unwrap_or_default(),
                    },
                    conflicts,
                })
            }
            _ => tail.failed(e),
        },
    }
}

/// Merges `worktree` as `options` ask, holding both checkouts and checking
/// their agents. The worktree stays. One whose waiting command goes away
/// before the target moves is canceled. A merge done sets `head` to the
/// target's commit after it and `subjects` to those of the commits it
/// gained.
pub(super) fn merge(
    shared: &Arc<Shared>,
    hold: &mut Hold<'_>,
    worktree: &chasm_protocol::WorktreeRef,
    options: &chasm_worktree::land::MergeOptions<'_>,
    from: Option<SessionId>,
    head: &mut Option<String>,
    subjects: &mut Vec<String>,
) -> ActResult {
    let inspect = || -> Result<_, ActResult> {
        let (catalog, found, tools) = rewritable(shared, worktree, from)?;
        let base = chasm_worktree::land::target(&tools, &catalog.project, &found, options.into);
        Ok((catalog, found, tools, base))
    };
    let prepare = (|| {
        let (catalog, found, tools, base) = inspect()?;
        if let Some(into) = &base
            && let Some(branch) = found.branch_name()
            && hold.join(
                &catalog.project,
                board::Asked {
                    id: hold.action,
                    worktree,
                    branch,
                    from,
                    turn: hold.turn,
                },
                into,
            )?
        {
            if let Some(reason) = shared.state().rejection() {
                hold.canceled = true;
                return Err(rejected(reason));
            }
            hold.add(Path::new(&worktree.path), CheckoutRole::Source)
                .map_err(rejected)?;
            let (fresh, source, tools, target) = inspect()?;
            if fresh.project.git_dir != catalog.project.git_dir
                || source.branch != found.branch
                || target != base
            {
                return Err(check_failed(
                    "merge source or target changed while waiting".into(),
                    None,
                ));
            }
            return Ok((fresh, source, tools, target));
        }
        Ok((catalog, found, tools, base))
    })();
    let (catalog, found, tools, base) = match prepare {
        Ok(found) => found,
        Err(result) => return result,
    };
    // The fast-forward changes the target's checkout too. Its agents,
    // working or waiting on a request, don't stop it.
    let base_dir = (catalog.worktrees.iter())
        .find(|w| base.is_some() && w.branch_name() == base.as_deref())
        .map(|w| w.path.clone());
    if let Some(dir) = base_dir.filter(|dir| *dir != found.path) {
        // Its rebase or conflict isn't the merge's to abort.
        if let Err(reason) = hold.add(&dir, CheckoutRole::MergeTarget) {
            return rejected(reason);
        }
    }
    if hold.wait.is_some_and(Conn::is_closed) {
        hold.canceled = true;
        return check_failed("merge canceled before starting".into(), None);
    }
    let never = AtomicBool::new(false);
    let stop = hold.wait.map_or(&never, Conn::gone);
    let mut tail = Tail::default();
    let row = board::Running::new(shared, hold.action);
    let mut ctx = StepCtx {
        tools: &tools,
        timeout: REBASE_TIMEOUT,
        stop,
        on_line: &mut |line| {
            tail.push(line);
            row.line(line);
        },
        on_spawn: &mut |_| {},
    };
    let merged = row.publishing(|| {
        let mut progress = |step: chasm_worktree::land::Progress<'_>| row.step(step);
        chasm_worktree::land::merge(&catalog.project, &found, options, &mut ctx, &mut progress)
    });
    refresh(shared, &catalog.project.root);
    match merged {
        Ok(merged) => ActResult::Done {
            created: Some(Created::Merged {
                // Moved out before the rest of `merged`.
                branch: {
                    *head = Some(merged.head);
                    *subjects = merged.subjects;
                    merged.branch
                },
                into: merged.into,
                moved: merged.moved,
                commits: merged.commits,
                rebased: merged.rebased,
            }),
            draft_rev: None,
        },
        Err(MergeRefused::Conflict { into, conflicts }) => {
            rejected(Rejection::MergeConflict { into, conflicts })
        }
        Err(MergeRefused::Failed(e)) if e.kind == FailKind::Stopped => {
            hold.canceled = true;
            check_failed(
                "merge canceled: the command that asked for it ended".into(),
                None,
            )
        }
        Err(MergeRefused::Failed(e)) => tail.failed(e),
    }
}
