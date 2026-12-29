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
    let asker = match action {
        Action::MergeWorktree { from, .. } => *from,
        _ => None,
    };
    let mut hold = Hold {
        shared,
        action: action_id,
        target: None,
        active_target: None,
        turn: asker.and_then(|a| crate::report::turn(shared, a)),
        canceled: false,
        ended: None,
        record_board: true,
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
            rebase_busy,
            ..
        } => {
            let options = chasm_worktree::land::MergeOptions {
                into: into.as_deref(),
                rebase: *rebase,
                no_verify: *no_verify,
                rebase_busy: *rebase_busy,
            };
            let agents = Agents {
                from: *from,
                refuse: from.is_some() || *remove,
            };
            let mut head = None;
            let mut subjects = Vec::new();
            let result = merge(
                shared,
                &mut hold,
                worktree,
                &options,
                agents,
                &mut head,
                &mut subjects,
            );
            hold.ended = (!hold.canceled && hold.record_board)
                .then(|| board::Ended::of(&result, head.as_deref()));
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
    /// The queue `self.action` is still listed in (cleared if a train already
    /// removed and published its row).
    target: Option<MergeTarget>,
    /// The queue whose `active` slot this hold owns (must be cleared on drop).
    active_target: Option<MergeTarget>,
    /// The turn that asked for the merge.
    turn: Option<chasm_model::TurnId>,
    /// The merge was given up before its target moved.
    canceled: bool,
    /// How the merge ended, for its row to say.
    ended: Option<board::Ended>,
    /// Whether to record a failure on the merge board (false for non-code
    /// batch failures that blame nobody).
    record_board: bool,
    /// The connection of a command that waits for the merge, which is
    /// canceled if it closes. None for the app's, which outlives the app.
    wait: Option<&'a Conn>,
}

/// How [`Hold::join`] ended for a merge.
enum JoinTurn {
    /// Queue was idle when we arrived: run single-branch immediately.
    ImmediateSingle,
    /// We waited and now own the front solo: re-inspect and run single-branch.
    WaitedSingle,
    /// We waited and claimed a batch of 2+ entries (ourselves at index 0).
    Batch {
        key: MergeTarget,
        base_config: Box<chasm_worktree::config::Config>,
        members: Vec<Arc<train::QueuedMerge>>,
        stop: Arc<AtomicBool>,
    },
    /// A train leader already resolved our merge.
    ResolvedByTrain {
        result: ActResult,
        head: Option<String>,
        subjects: Vec<String>,
        canceled: bool,
    },
}

impl<'a> Hold<'a> {
    /// A hold on nothing yet, for `action`, which isn't a merge.
    pub(super) fn new(shared: &'a Arc<Shared>, action: ActionId) -> Self {
        Self {
            shared,
            action,
            target: None,
            active_target: None,
            turn: None,
            canceled: false,
            ended: None,
            record_board: true,
            wait: None,
        }
    }

    pub(super) fn clear_queued_target(&mut self) {
        self.target = None;
    }

    /// Releases a single held checkout path early (e.g. after a follower
    /// finishes inside a merge train so its CLI can remove the worktree).
    pub(super) fn release_path(&self, path: &Path) {
        let path = chasm_core::os::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let mut held = (self.shared.worktree_ops.held.lock()).unwrap_or_else(|e| e.into_inner());
        let mut released = false;
        if let Some(list) = held.get_mut(&self.action) {
            let before = list.len();
            list.retain(|h| h.path != path);
            released = list.len() != before;
            if list.is_empty() {
                held.remove(&self.action);
            }
        }
        drop(held);
        if released {
            self.shared.engine().poke_all();
        }
    }

    /// Holds the worktree at `path` too, as `role`, unless an operation,
    /// another rebase, merge or unlock, or a rewind or undo putting files
    /// back is there.
    pub(super) fn add(&mut self, path: &Path, role: CheckoutRole) -> Result<(), Rejection> {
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

    /// Queues the merge of `branch` in `worktree` for its turn. When another
    /// merge already owns the target, checks for rebase conflicts before
    /// joining and again whenever the target advances while waiting. When the
    /// active merge ends and 2+ eligible branches wait with `batch_merge`
    /// enabled, the front waiter claims them as a merge train.
    #[allow(clippy::too_many_arguments)]
    fn join(
        &mut self,
        project: &Project,
        tools: &Tools,
        found: &chasm_catalog::Worktree,
        asked: board::Asked<'_>,
        into: &str,
        options: &chasm_worktree::land::MergeOptions<'_>,
        agents: Agents,
        mut check_conflicts: impl FnMut(Option<&str>) -> Result<Option<String>, Vec<String>>,
    ) -> Result<JoinTurn, ActResult> {
        let ops = &self.shared.worktree_ops;
        let key = (project.git_dir.clone(), into.to_owned());
        let mut queues = ops.merges.lock().unwrap();
        let busy = queues.get(&key).is_some_and(train::TargetQueue::is_busy);
        let mut checked_tip = None;
        if busy {
            drop(queues);
            match check_conflicts(None) {
                Ok(tip) => checked_tip = tip,
                Err(conflicts) => {
                    board::refused_conflict(self.shared, &key, asked, conflicts.clone());
                    return Err(rejected(Rejection::MergeConflict {
                        into: into.to_owned(),
                        conflicts,
                    }));
                }
            }
            if self.wait.is_some_and(Conn::is_closed) {
                self.canceled = true;
                return Err(check_failed("merge canceled before starting".into(), None));
            }
            queues = ops.merges.lock().unwrap();
        }
        let me = Arc::new(train::QueuedMerge {
            action: self.action,
            worktree: asked.worktree.clone(),
            branch: asked.branch.to_owned(),
            into_explicit: options.into.map(str::to_owned),
            rebase: options.rebase,
            no_verify: options.no_verify,
            rebase_busy: options.rebase_busy,
            agents,
            gone: self.wait.map(Conn::gone_flag),
            in_train: AtomicBool::new(false),
            force_serial: AtomicBool::new(false),
            batch_attempts: std::sync::atomic::AtomicU32::new(0),
            outcome: Mutex::new(None),
        });
        let queue = queues.entry(key.clone()).or_default();
        let ahead = queue.entries.len();
        let immediate = !queue.active && ahead == 0;
        if immediate {
            queue.active = true;
            self.active_target = Some(key.clone());
        }
        queue.entries.push_back(Arc::clone(&me));
        self.target = Some(key.clone());
        let ids = queue.ids();
        board::asked(self.shared, &key, &ids, asked);
        drop(queues);
        if immediate {
            return Ok(JoinTurn::ImmediateSingle);
        }

        self.release();
        if let Some(conn) = self.wait {
            conn.push_global(ServerMsg::MergeWaiting {
                action_id: self.action,
                into: into.to_owned(),
                ahead,
            });
        }
        let mut queues = ops.merges.lock().unwrap();
        loop {
            if let Some(outcome) = me.outcome.lock().unwrap().take() {
                match outcome {
                    train::TrainOutcome::Finished {
                        result,
                        head,
                        subjects,
                    } => {
                        self.target = None;
                        return Ok(JoinTurn::ResolvedByTrain {
                            result,
                            head,
                            subjects,
                            canceled: false,
                        });
                    }
                    train::TrainOutcome::Canceled => {
                        self.target = None;
                        self.canceled = true;
                        return Ok(JoinTurn::ResolvedByTrain {
                            result: check_failed("merge canceled while waiting".into(), None),
                            head: None,
                            subjects: Vec::new(),
                            canceled: true,
                        });
                    }
                    train::TrainOutcome::Requeue => {}
                }
            }
            if !me.in_train.load(Ordering::Acquire) {
                if self.wait.is_some_and(Conn::is_closed) {
                    self.canceled = true;
                    return Err(check_failed("merge canceled while waiting".into(), None));
                }
                let queue = queues.get_mut(&key).expect("queue exists while queued");
                if !queue.active
                    && queue
                        .entries
                        .front()
                        .is_some_and(|e| e.action == self.action)
                {
                    queue.active = true;
                    self.active_target = Some(key.clone());
                    let maybe_batch = queue.entries.len() >= 2 && me.can_batch();
                    if !maybe_batch {
                        board::started(self.shared, self.action);
                        return Ok(JoinTurn::WaitedSingle);
                    }
                    // Drop the queue lock before reading `.chasm.yaml` from disk.
                    drop(queues);
                    let base_config = train::leader_batch_config(tools, found, options);
                    queues = ops.merges.lock().unwrap();
                    let Some(base_config) = base_config else {
                        board::started(self.shared, self.action);
                        return Ok(JoinTurn::WaitedSingle);
                    };
                    let queue = queues.get_mut(&key).expect("queue exists");
                    let candidates: Vec<Arc<train::QueuedMerge>> = queue
                        .entries
                        .iter()
                        .take_while(|e| e.can_batch())
                        .cloned()
                        .collect();
                    if candidates.len() < 2 {
                        board::started(self.shared, self.action);
                        return Ok(JoinTurn::WaitedSingle);
                    }
                    let stop = Arc::new(AtomicBool::new(false));
                    let cand_ids: Vec<ActionId> = candidates.iter().map(|e| e.action).collect();
                    for c in &candidates {
                        c.in_train.store(true, Ordering::Release);
                    }
                    queue.train_stop = Some(Arc::clone(&stop));
                    let all_ids = queue.ids();
                    board::started_batch(self.shared, &key, &cand_ids, &all_ids);
                    return Ok(JoinTurn::Batch {
                        key,
                        base_config: Box::new(base_config),
                        members: candidates,
                        stop,
                    });
                }
            }
            queues = ops.merge_changed.wait(queues).unwrap();
            if me.in_train.load(Ordering::Acquire) || me.outcome.lock().unwrap().is_some() {
                continue;
            }
            if self.wait.is_some_and(Conn::is_closed) {
                self.canceled = true;
                return Err(check_failed("merge canceled while waiting".into(), None));
            }
            let is_my_turn = queues.get(&key).is_some_and(|q| {
                !q.active && q.entries.front().is_some_and(|e| e.action == self.action)
            });
            if is_my_turn {
                continue;
            }
            drop(queues);
            match check_conflicts(checked_tip.as_deref()) {
                Ok(Some(tip)) => checked_tip = Some(tip),
                Ok(None) => {}
                Err(conflicts) => {
                    return Err(rejected(Rejection::MergeConflict {
                        into: into.to_owned(),
                        conflicts,
                    }));
                }
            }
            queues = ops.merges.lock().unwrap();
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
        let target_key = self.target.take();
        let active_key = self.active_target.take();
        let Some(key) = target_key.as_ref().or(active_key.as_ref()).cloned() else {
            return;
        };
        let ops = &self.shared.worktree_ops;
        let mut queues = ops.merges.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(queue) = queues.get_mut(&key) {
            if target_key.is_some() {
                queue.entries.retain(|e| e.action != self.action);
                let ids = queue.ids();
                board::ended(
                    self.shared,
                    &key,
                    self.action,
                    self.ended.take(),
                    &ids,
                    true,
                );
            }
            if active_key.is_some() {
                queue.active = false;
                queue.train_stop = None;
            }
            if !queue.is_busy() {
                queues.remove(&key);
            }
        }
        ops.merge_changed.notify_all();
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

/// What a merge does about agents at work in its worktree.
#[derive(Clone, Copy)]
pub(super) struct Agents {
    /// The one asking for it, which doesn't count.
    pub(super) from: Option<SessionId>,
    /// Any other refuses it: an agent asks for it, or the worktree goes
    /// next. Else one refuses only a rebase the user didn't agree to.
    pub(super) refuse: bool,
}

/// The first agent at `path` but `from` that runs a turn or waits on a
/// request, and which.
fn agent_at_work(
    shared: &Shared,
    path: &Path,
    from: Option<SessionId>,
) -> Result<Option<(SessionId, BusyReason)>, String> {
    let agents = crate::removal::chasm_in(shared, path, None)?.agents;
    Ok((agents.into_iter())
        .filter(|a| Some(a.session) != from)
        .find_map(|a| match a.state {
            WorktreeAgentState::Working {} => Some((a.session, BusyReason::Turn {})),
            WorktreeAgentState::Waiting {} => Some((a.session, BusyReason::Request {})),
            WorktreeAgentState::Idle {} => None,
        }))
}

/// [`agent_at_work`], or one whose prompt went out and hasn't started its
/// turn yet. While the checkout is held no other prompt goes out there.
pub(super) fn agent_at_work_or_starting(
    shared: &Shared,
    path: &Path,
    from: Option<SessionId>,
) -> Result<Option<(SessionId, BusyReason)>, String> {
    let agents = crate::removal::chasm_in(shared, path, None)?.agents;
    for agent in agents.iter().filter(|a| Some(a.session) != from) {
        let id = agent.session.to_string();
        let last_turn = shared.engine().live(&id)?.last_turn;
        let starting = shared
            .with_db(|db| {
                let run: Option<String> = crate::session_row::current_run(db, &id)?;
                match run {
                    Some(run) => crate::scheduler::in_flight(db, &id, &run, last_turn),
                    None => Ok(false),
                }
            })
            .map_err(|e| e.to_string())?;
        if starting {
            return Ok(Some((agent.session, BusyReason::Turn {})));
        }
    }
    // Read last: a turn that started meanwhile shows here.
    agent_at_work(shared, path, from)
}

/// Refuses a merge or rebase for `at_work` in the worktree at `path`;
/// `rebase_onto` as [`BusyAgent::rebase_onto`](chasm_protocol::BusyAgent).
pub(super) fn busy_with(
    path: &Path,
    (session, reason): (SessionId, BusyReason),
    rebase_onto: Option<String>,
) -> ActResult {
    rejected(Rejection::Busy {
        reason,
        agent: Some(chasm_protocol::BusyAgent {
            session,
            checkout: path.display().to_string(),
            rebase_onto,
        }),
    })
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
    match agent_at_work(shared, path, from).map_err(|e| check_failed(e, None))? {
        Some(at_work) => Err(busy_with(path, at_work, None)),
        None => Ok(()),
    }
}

/// The project of `worktree`, the worktree as git lists it, and the tools
/// to run git with.
pub(super) fn located(
    shared: &Shared,
    worktree: &chasm_protocol::WorktreeRef,
) -> Result<(Catalog, chasm_catalog::Worktree, Tools), ActResult> {
    let path = Path::new(&worktree.path);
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
    pub(super) fn push(&mut self, line: &str) {
        self.bytes += line.len();
        self.lines.push_back(line.to_owned());
        while self.lines.len() > LOG_LINES || (self.bytes > LOG_BYTES && self.lines.len() > 1) {
            let dropped = self.lines.pop_front().expect("more than one line");
            self.bytes -= dropped.len();
            self.truncated = true;
        }
    }

    pub(super) fn contains(&self, needle: &str) -> bool {
        self.lines.iter().any(|l| l.contains(needle))
    }

    /// `e` as a rejection, with this output.
    pub(super) fn failed(self, e: StepError) -> ActResult {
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
    let path = Path::new(&worktree.path);
    let found = agents_busy(shared, path, from).and_then(|()| located(shared, worktree));
    let (catalog, found, tools) = match found {
        Ok(found) => found,
        Err(result) => return result,
    };
    let stopped_before = chasm_worktree::land::stopped_rebase(&tools, path).is_some();
    let stop = AtomicBool::new(false);
    let mut tail = Tail::default();
    let mut ctx = StepCtx {
        tools: &tools,
        timeout: shared.settings.config().worktree.hook_timeout,
        stop: &stop,
        on_line: &mut |line| tail.push(line),
        on_progress: &mut |_| {},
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
                set_aside: None,
            }),
            draft_rev: None,
        },
        Err(e) => match chasm_worktree::land::stopped_rebase(&tools, path) {
            Some(conflicts) if !stopped_before && !conflicts.is_empty() => {
                rejected(Rejection::RebaseStopped {
                    onto: match onto {
                        Some(onto) => onto.to_owned(),
                        None => chasm_worktree::land::base(&tools, &catalog.project, &found)
                            .map(|base| base.name().to_owned())
                            .unwrap_or_default(),
                    },
                    conflicts,
                    set_aside: false,
                })
            }
            _ => tail.failed(e),
        },
    }
}

/// Merges `worktree` as `options` ask, holding both checkouts. Agents at
/// work in it stop what `agents` says; whether one is there when a rebase
/// turns out to be needed is asked right before it. The worktree stays.
/// One whose waiting command goes away before the target moves is canceled.
/// A merge done sets `head` to the target's commit after it and `subjects`
/// to those of the commits it gained.
pub(super) fn merge(
    shared: &Arc<Shared>,
    hold: &mut Hold<'_>,
    worktree: &chasm_protocol::WorktreeRef,
    options: &chasm_worktree::land::MergeOptions<'_>,
    agents: Agents,
    head: &mut Option<String>,
    subjects: &mut Vec<String>,
) -> ActResult {
    let path = Path::new(&worktree.path);
    let Agents { from, refuse } = agents;
    let options = &chasm_worktree::land::MergeOptions {
        rebase_busy: options.rebase_busy && !refuse,
        ..*options
    };
    let inspect = || -> Result<_, ActResult> {
        if refuse {
            agents_busy(shared, path, from)?;
        }
        let (catalog, found, tools) = located(shared, worktree)?;
        let base =
            chasm_worktree::land::merge_target(&tools, &catalog.project, &found, options.into)
                .map_err(|e| check_failed(e, None))?;
        Ok((catalog, found, tools, base))
    };
    let mut early_result: Option<ActResult> = None;
    let prepare = (|| {
        let (catalog, found, tools, base) = inspect()?;
        if let Some(into) = &base
            && let Some(branch) = found.branch_name()
        {
            let turn = hold.join(
                &catalog.project,
                &tools,
                &found,
                board::Asked {
                    id: hold.action,
                    worktree,
                    branch,
                    from,
                    turn: hold.turn,
                },
                into,
                options,
                agents,
                |skip_tip| match chasm_worktree::land::rebase_conflicts(
                    &tools,
                    &catalog.project,
                    &found,
                    into,
                    options.rebase,
                    skip_tip,
                ) {
                    Ok(Some(check)) if !check.conflicts.is_empty() => Err(check.conflicts),
                    Ok(Some(check)) => Ok(Some(check.target_tip)),
                    Ok(None) | Err(_) => Ok(None),
                },
            )?;
            match turn {
                JoinTurn::ImmediateSingle => return Ok((catalog, found, tools, base)),
                JoinTurn::ResolvedByTrain {
                    result,
                    head: h,
                    subjects: s,
                    canceled,
                } => {
                    *head = h;
                    *subjects = s;
                    hold.canceled = canceled;
                    early_result = Some(result);
                    return Ok((catalog, found, tools, base));
                }
                JoinTurn::Batch {
                    key,
                    base_config,
                    members,
                    stop,
                } => {
                    match train::run_batch(
                        shared,
                        hold,
                        train::BatchRun {
                            key,
                            project: catalog.project.clone(),
                            tools: tools.clone(),
                            target: into.clone(),
                            base_config: *base_config,
                            claimed: members,
                            stop,
                        },
                    ) {
                        train::BatchLeaderOutcome::Resolved {
                            result,
                            head: h,
                            subjects: s,
                            canceled,
                            record_board,
                        } => {
                            *head = h;
                            *subjects = s;
                            hold.canceled = canceled;
                            hold.record_board = record_board;
                            early_result = Some(result);
                            return Ok((catalog, found, tools, base));
                        }
                        train::BatchLeaderOutcome::FallbackSingle => {
                            board::started(shared, hold.action);
                        }
                    }
                }
                JoinTurn::WaitedSingle => {}
            }
            if let Some(reason) = shared.state().rejection() {
                hold.canceled = true;
                return Err(rejected(reason));
            }
            hold.add(path, CheckoutRole::Source).map_err(rejected)?;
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
    if let Some(result) = early_result {
        return result;
    }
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
        timeout: shared.settings.config().worktree.hook_timeout,
        stop,
        on_line: &mut |line| {
            tail.push(line);
            row.line(line);
        },
        on_progress: &mut |_| {},
        on_spawn: &mut |_| {},
    };
    // The agent last found at work.
    let mut found_busy = None;
    let merged = row.publishing(|| {
        let mut progress = |step: chasm_worktree::land::Progress<'_>| row.step(step);
        let mut at_work = || {
            found_busy = agent_at_work_or_starting(shared, path, from)?;
            Ok(found_busy.is_some())
        };
        chasm_worktree::land::merge(
            &catalog.project,
            &found,
            options,
            &mut ctx,
            &mut progress,
            &mut at_work,
        )
    });
    refresh(shared, &catalog.project.root);
    if merged.is_ok() {
        crate::automation::tree::merged(shared, &found.path);
        shared.idle_compacts.note(&found.path, now_ms());
    }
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
        Err(MergeRefused::AgentAtWork { into }) => {
            let at_work = found_busy.expect("an agent at work refused it");
            busy_with(path, at_work, (!refuse).then_some(into))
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
