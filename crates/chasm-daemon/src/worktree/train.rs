//! Batched merge trains: when `worktree.batch_merge` is enabled and multiple
//! eligible branches wait for the same target, stack and verify them once in
//! a scratch worktree, land them together on pass, and bisect on failure.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use chasm_worktree::train::{self as wt, HookOutcome, ReplayOutcome, ScratchWorktree};

use super::land::{
    Agents, CheckoutRole, Hold, Tail, agent_at_work_or_starting, agents_busy, check_failed, located,
};
use super::*;

/// How many times a branch may be requeued from a failed/aborted train before
/// it runs solo at the front of the queue, preventing starvation.
pub(super) const MAX_BATCH_ATTEMPTS: u32 = 2;
/// How many times a train rebuilds if the target branch moves externally.
const MAX_EXTERNAL_RETRIES: u32 = 3;

/// Per-target merge queue and active-train coordination state.
#[derive(Default)]
pub(super) struct TargetQueue {
    pub entries: VecDeque<Arc<QueuedMerge>>,
    /// True while a single merge or a merge train owns this target.
    pub active: bool,
    /// Shared stop flag for an active merge train's running hook; signaled by
    /// `connection_closed` when any unresolved train member disconnects.
    pub train_stop: Option<Arc<AtomicBool>>,
}

impl TargetQueue {
    pub(super) fn ids(&self) -> Vec<ActionId> {
        self.entries.iter().map(|e| e.action).collect()
    }

    pub(super) fn is_busy(&self) -> bool {
        self.active || !self.entries.is_empty()
    }

    pub(super) fn check_disconnects(&self) {
        let Some(stop) = &self.train_stop else {
            return;
        };
        if self
            .entries
            .iter()
            .any(|e| e.in_train.load(Ordering::Acquire) && e.is_canceled())
        {
            stop.store(true, Ordering::Release);
        }
    }
}

/// One queued `MergeWorktree` request.
pub(super) struct QueuedMerge {
    pub action: ActionId,
    pub worktree: chasm_protocol::WorktreeRef,
    pub branch: String,
    pub into_explicit: Option<String>,
    pub rebase: Option<bool>,
    pub no_verify: bool,
    pub rebase_busy: bool,
    pub agents: Agents,
    /// Closed flag of a waiting CLI connection (`None` for app-started merges).
    pub gone: Option<Arc<AtomicBool>>,
    /// True while an active train owns this member and hasn't resolved it yet.
    pub in_train: AtomicBool,
    /// Set when a train falls back to serial (e.g. a hook moved `HEAD` or
    /// timed out), so this entry runs solo instead of re-forming a batch.
    pub force_serial: AtomicBool,
    /// How many failed/aborted trains requeued this entry without resolving it.
    pub batch_attempts: AtomicU32,
    /// Set by a train leader to wake this follower with its outcome.
    pub outcome: Mutex<Option<TrainOutcome>>,
}

impl QueuedMerge {
    pub(super) fn is_canceled(&self) -> bool {
        self.gone
            .as_ref()
            .is_some_and(|g| g.load(Ordering::Acquire))
    }

    pub(super) fn can_batch(&self) -> bool {
        !self.no_verify
            && self.rebase != Some(false)
            && !self.force_serial.load(Ordering::Acquire)
            && self.batch_attempts.load(Ordering::Acquire) < MAX_BATCH_ATTEMPTS
    }
}

/// Outcome delivered by a train leader to a follower waiting in `Hold::join`.
pub(super) enum TrainOutcome {
    Finished {
        result: ActResult,
        head: Option<String>,
        subjects: Vec<String>,
    },
    /// Released back to the queue to wait or lead the next run.
    Requeue,
    /// The follower's waiting connection closed before landing.
    Canceled,
}

/// Result returned to the leader thread from [`run_batch`].
pub(super) enum BatchLeaderOutcome {
    /// Leader was resolved inside the train; return this directly from `merge`.
    Resolved {
        result: ActResult,
        head: Option<String>,
        subjects: Vec<String>,
        canceled: bool,
        record_board: bool,
    },
    /// Fall back to running the leader through today's single-branch path.
    FallbackSingle,
}

/// Checks whether the leader's worktree config enables batching with hooks.
pub(super) fn leader_batch_config(
    tools: &Tools,
    found: &chasm_catalog::Worktree,
    options: &chasm_worktree::land::MergeOptions<'_>,
) -> Option<chasm_worktree::config::Config> {
    if options.no_verify || options.rebase == Some(false) {
        return None;
    }
    let config = chasm_worktree::config::landing(tools, &found.path).ok()?;
    let rebase = options.rebase.unwrap_or(config.rebase);
    if !config.batch_merge || !rebase || config.pre_merge.is_empty() {
        return None;
    }
    Some(config)
}

fn configs_compatible(
    a: &chasm_worktree::config::Config,
    b: &chasm_worktree::config::Config,
) -> bool {
    b.batch_merge
        && a.rel_dir == b.rel_dir
        && a.hook_shell == b.hook_shell
        && a.pre_merge == b.pre_merge
        && a.files == b.files
}

fn is_non_code_failure(err: &StepError, tail: &Tail) -> bool {
    matches!(err.kind, FailKind::Stopped)
        || matches!(err.exit_code, Some(78 | 125) | Some(128..))
        || tail.contains("NOT CHECKED:")
}

struct Member {
    queued: Arc<QueuedMerge>,
    catalog: Catalog,
    worktree: chasm_catalog::Worktree,
    tools: Tools,
    orig_oid: String,
}

struct StackedMember {
    member: Member,
    landed_oid: String,
    rebased: bool,
}

struct LandedRecord {
    branch: String,
    after: String,
}

enum Disposition {
    Done,
    FallbackSerial(Vec<Member>),
    InfraFailed {
        err: StepError,
        tail: Tail,
        remaining: Vec<Member>,
    },
    ShuttingDown(Rejection, Vec<Member>),
}

/// Parameters for [`run_batch`].
pub(super) struct BatchRun {
    pub key: MergeTarget,
    pub project: Project,
    pub tools: Tools,
    pub target: String,
    pub base_config: chasm_worktree::config::Config,
    pub claimed: Vec<Arc<QueuedMerge>>,
    pub stop: Arc<AtomicBool>,
}

/// Runs a claimed merge train of 2+ entries (leader at index 0) and ensures
/// every follower is resolved or requeued before returning.
pub(super) fn run_batch(
    shared: &Arc<Shared>,
    hold: &mut Hold<'_>,
    run: BatchRun,
) -> BatchLeaderOutcome {
    let BatchRun {
        key,
        project,
        tools,
        target,
        base_config,
        claimed,
        stop,
    } = run;
    let leader_action = claimed[0].action;
    let mut ctx = TrainCtx {
        shared,
        hold,
        key,
        project,
        tools,
        target,
        target_dir: None,
        base_config,
        stop,
        leader_action,
        leader_result: None,
        landed_in_train: Vec::new(),
        initial_target_tip: String::new(),
        recorded_time: false,
        scratch: None,
        claimed: claimed.clone(),
    };
    ctx.execute(claimed)
}

struct TrainCtx<'a, 'h> {
    shared: &'a Arc<Shared>,
    hold: &'a mut Hold<'h>,
    key: MergeTarget,
    project: Project,
    tools: Tools,
    target: String,
    target_dir: Option<PathBuf>,
    base_config: chasm_worktree::config::Config,
    stop: Arc<AtomicBool>,
    leader_action: ActionId,
    leader_result: Option<BatchLeaderOutcome>,
    landed_in_train: Vec<LandedRecord>,
    initial_target_tip: String,
    recorded_time: bool,
    scratch: Option<ScratchWorktree>,
    claimed: Vec<Arc<QueuedMerge>>,
}

impl Drop for TrainCtx<'_, '_> {
    fn drop(&mut self) {
        // Always clean up the scratch worktree before releasing checkouts.
        if let Some(scratch) = self.scratch.take() {
            scratch.remove();
        }
        // Safety net: if anything panicked or returned early, never leave a
        // claimed follower stuck in `in_train = true`.
        let ops = &self.shared.worktree_ops;
        let queues = ops.merges.lock().unwrap_or_else(|e| e.into_inner());
        let mut woke = false;
        let mut requeued_ids = Vec::new();
        for q in &self.claimed {
            if q.action == self.leader_action {
                q.in_train.store(false, Ordering::Release);
                continue;
            }
            if q.in_train.swap(false, Ordering::AcqRel) {
                let mut outcome = q.outcome.lock().unwrap_or_else(|e| e.into_inner());
                if outcome.is_none() {
                    q.batch_attempts.fetch_add(1, Ordering::AcqRel);
                    *outcome = Some(TrainOutcome::Requeue);
                    requeued_ids.push(q.action);
                    woke = true;
                }
            }
        }
        if !requeued_ids.is_empty()
            && let Some(queue) = queues.get(&self.key)
        {
            board::requeue_members(self.shared, &requeued_ids, &queue.ids());
        }
        if woke {
            ops.merge_changed.notify_all();
        }
    }
}

impl TrainCtx<'_, '_> {
    fn execute(&mut self, claimed: Vec<Arc<QueuedMerge>>) -> BatchLeaderOutcome {
        if let Some(reason) = self.shared.state().rejection() {
            for q in claimed {
                self.finish_queued(&q, rejected(reason.clone()), None, Vec::new(), true, false);
            }
            return self.take_leader_or_fallback();
        }

        let target_tip = match wt::branch_tip(&self.tools, &self.project, &self.target) {
            Ok(tip) => tip,
            Err(e) => {
                // Target missing/unreadable: fall back so single-branch reports cleanly.
                self.requeue_all(&claimed, true, false);
                let _ = e;
                return BatchLeaderOutcome::FallbackSingle;
            }
        };
        self.initial_target_tip = target_tip.clone();

        // Validate and hold each claimed member in queue order.
        let mut members = Vec::new();
        let mut split_at_mismatch = false;
        for q in claimed {
            if split_at_mismatch {
                self.requeue_queued(&q, false, false);
                continue;
            }
            if q.is_canceled() {
                self.finish_queued(
                    &q,
                    check_failed("merge canceled while waiting".into(), None),
                    None,
                    Vec::new(),
                    true,
                    false,
                );
                continue;
            }
            if let Err(reason) = self
                .hold
                .add(Path::new(&q.worktree.path), CheckoutRole::Source)
            {
                self.finish_queued(&q, rejected(reason), None, Vec::new(), false, true);
                continue;
            }
            let validated = self.validate_member(&q, &target_tip, members.is_empty());
            match validated {
                ValidateResult::Ready(member) => members.push(*member),
                ValidateResult::AlreadyMerged => {
                    self.finish_queued(
                        &q,
                        ActResult::Done {
                            created: Some(Created::Merged {
                                branch: q.branch.clone(),
                                into: self.target.clone(),
                                moved: false,
                                commits: Some(0),
                                rebased: false,
                            }),
                            draft_rev: None,
                        },
                        Some(target_tip.clone()),
                        Vec::new(),
                        false,
                        true,
                    );
                }
                ValidateResult::Failed(result) => {
                    self.finish_queued(&q, result, None, Vec::new(), false, true);
                }
                ValidateResult::DeferPrefix => {
                    // Stop extending the batch here to preserve queue order.
                    self.requeue_queued(&q, false, false);
                    split_at_mismatch = true;
                }
            }
        }

        // If fewer than 2 members remain, don't build a scratch worktree: let
        // single-branch handle it identically to today.
        if members.len() < 2 {
            let mut leader_present = false;
            for m in members {
                if m.queued.action == self.leader_action {
                    leader_present = true;
                    m.queued.in_train.store(false, Ordering::Release);
                } else {
                    self.requeue_queued(&m.queued, false, false);
                }
            }
            if leader_present {
                return BatchLeaderOutcome::FallbackSingle;
            }
            return self.take_leader_or_fallback();
        }

        // Hold target worktree checkout if checked out anywhere.
        let target_dir = (members[0].catalog.worktrees.iter())
            .find(|w| w.branch_name() == Some(self.target.as_str()))
            .map(|w| w.path.clone());
        if let Some(dir) = &target_dir {
            if let Err(reason) = self.hold.add(dir, CheckoutRole::MergeTarget) {
                for m in members {
                    self.finish_queued(
                        &m.queued,
                        rejected(reason.clone()),
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                }
                return self.take_leader_or_fallback();
            }
            if let Err(e) = chasm_worktree::land::ensure_clean(
                &self.tools,
                dir,
                Some(&self.target),
                &format!("{}'s worktree", self.target),
            ) {
                for m in members {
                    self.finish_queued(
                        &m.queued,
                        check_failed(e.clone(), None),
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                }
                return self.take_leader_or_fallback();
            }
        }
        self.target_dir = target_dir;

        match self.resolve_slice(members, false, 0) {
            Disposition::Done => self.take_leader_or_fallback(),
            Disposition::FallbackSerial(remaining) => {
                let mut leader_remaining = false;
                for m in remaining {
                    if m.queued.action == self.leader_action {
                        leader_remaining = true;
                        m.queued.force_serial.store(true, Ordering::Release);
                        m.queued.in_train.store(false, Ordering::Release);
                    } else {
                        self.requeue_queued(&m.queued, true, false);
                    }
                }
                if leader_remaining {
                    BatchLeaderOutcome::FallbackSingle
                } else {
                    self.take_leader_or_fallback()
                }
            }
            Disposition::InfraFailed {
                err,
                tail,
                remaining,
            } => {
                let result = tail.failed(err);
                for m in remaining {
                    // Non-code failure blames nobody on the board, while still
                    // returning the worker/hook error to waiting callers.
                    self.finish_queued(&m.queued, result.clone(), None, Vec::new(), false, false);
                }
                self.take_leader_or_fallback()
            }
            Disposition::ShuttingDown(reason, remaining) => {
                for m in remaining {
                    self.finish_queued(
                        &m.queued,
                        rejected(reason.clone()),
                        None,
                        Vec::new(),
                        true,
                        false,
                    );
                }
                self.take_leader_or_fallback()
            }
        }
    }

    fn take_leader_or_fallback(&mut self) -> BatchLeaderOutcome {
        self.leader_result
            .take()
            .unwrap_or(BatchLeaderOutcome::FallbackSingle)
    }

    fn validate_member(&self, q: &QueuedMerge, target_tip: &str, is_first: bool) -> ValidateResult {
        let path = Path::new(&q.worktree.path);
        if q.agents.refuse
            && let Err(res) = agents_busy(self.shared, path, q.agents.from)
        {
            return ValidateResult::Failed(res);
        }
        let (catalog, found, tools) = match located(self.shared, &q.worktree) {
            Ok(v) => v,
            Err(res) => return ValidateResult::Failed(res),
        };
        let target = match chasm_worktree::land::merge_target(
            &tools,
            &catalog.project,
            &found,
            q.into_explicit.as_deref(),
        ) {
            Ok(t) => t,
            Err(e) => return ValidateResult::Failed(check_failed(e, None)),
        };
        if catalog.project.git_dir != self.project.git_dir
            || found.branch_name() != Some(q.branch.as_str())
            || target.as_deref() != Some(self.target.as_str())
        {
            return ValidateResult::Failed(check_failed(
                "merge source or target changed while waiting".into(),
                None,
            ));
        }
        if let Err(e) = chasm_worktree::land::ensure_clean(&tools, path, Some(&q.branch), "it") {
            return ValidateResult::Failed(check_failed(e, None));
        }
        let config = match chasm_worktree::config::landing(&tools, path) {
            Ok(c) => c,
            Err(e) => return ValidateResult::Failed(check_failed(e, None)),
        };
        let rebase = q.rebase.unwrap_or(config.rebase);
        if !rebase || !configs_compatible(&self.base_config, &config) {
            return ValidateResult::DeferPrefix;
        }
        let orig_oid = match wt::branch_tip(&tools, &catalog.project, &q.branch) {
            Ok(oid) => oid,
            Err(e) => return ValidateResult::Failed(check_failed(e, None)),
        };
        match wt::is_ancestor(&tools, &catalog.project, &orig_oid, target_tip) {
            Ok(true) => return ValidateResult::AlreadyMerged,
            Ok(false) => {}
            Err(e) => return ValidateResult::Failed(check_failed(e, None)),
        }
        let needs_rebase = !is_first
            || wt::is_ancestor(&tools, &catalog.project, target_tip, &orig_oid) != Ok(true);
        if needs_rebase && !q.rebase_busy {
            match agent_at_work_or_starting(self.shared, path, q.agents.from) {
                Ok(Some(at_work)) => {
                    if is_first {
                        return ValidateResult::Failed(super::land::busy_with(
                            path,
                            at_work,
                            (!q.agents.refuse).then(|| self.target.clone()),
                        ));
                    }
                    // For a follower, defer rather than asking to rebase under
                    // an agent before we know the earlier branch will land.
                    return ValidateResult::DeferPrefix;
                }
                Ok(None) => {}
                Err(e) => return ValidateResult::Failed(check_failed(e, None)),
            }
        }
        ValidateResult::Ready(Box::new(Member {
            queued: Arc::clone(
                self.claimed
                    .iter()
                    .find(|c| c.action == q.action)
                    .expect("claimed member"),
            ),
            catalog,
            worktree: found,
            tools,
            orig_oid,
        }))
    }

    fn resolve_slice(
        &mut self,
        mut members: Vec<Member>,
        already_failed: bool,
        external_retries: u32,
    ) -> Disposition {
        if members.is_empty() {
            return Disposition::Done;
        }
        if let Some(reason) = self.shared.state().rejection() {
            return Disposition::ShuttingDown(reason, members);
        }

        // Known-failing slice of size >= 2: split in half immediately.
        if already_failed && members.len() >= 2 {
            let mid = members.len() / 2;
            let right = members.split_off(mid);
            let left = members;
            let left_len = left.len();
            let right_ids: Vec<ActionId> = right.iter().map(|m| m.queued.action).collect();
            self.set_board_queued(&right_ids);
            let landed_before = self.landed_in_train.len();
            return match self.resolve_slice(left, false, external_retries) {
                Disposition::Done => {
                    let all_left_landed = self.landed_in_train.len() == landed_before + left_len;
                    let right_already_failed = all_left_landed && right.len() >= 2;
                    self.resolve_slice(right, right_already_failed, external_retries)
                }
                Disposition::FallbackSerial(mut rem) => {
                    rem.extend(right);
                    Disposition::FallbackSerial(rem)
                }
                Disposition::InfraFailed {
                    err,
                    tail,
                    mut remaining,
                } => {
                    remaining.extend(right);
                    Disposition::InfraFailed {
                        err,
                        tail,
                        remaining,
                    }
                }
                Disposition::ShuttingDown(r, mut rem) => {
                    rem.extend(right);
                    Disposition::ShuttingDown(r, rem)
                }
            };
        }

        let target_tip = match wt::branch_tip(&self.tools, &self.project, &self.target) {
            Ok(tip) => tip,
            Err(e) => {
                for m in members {
                    self.finish_queued(
                        &m.queued,
                        check_failed(e.clone(), None),
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                }
                return Disposition::Done;
            }
        };

        // Re-check every member's live state before stacking onto `target_tip`.
        let mut live = Vec::new();
        for m in members {
            if m.queued.is_canceled() {
                self.finish_queued(
                    &m.queued,
                    check_failed("merge canceled while waiting".into(), None),
                    None,
                    Vec::new(),
                    true,
                    false,
                );
                continue;
            }
            let path = &m.worktree.path;
            if let Err(e) = chasm_worktree::land::ensure_on(&m.tools, path, &m.queued.branch)
                .and_then(|()| {
                    chasm_worktree::land::ensure_clean(&m.tools, path, Some(&m.queued.branch), "it")
                })
            {
                self.finish_queued(
                    &m.queued,
                    check_failed(e, None),
                    None,
                    Vec::new(),
                    false,
                    true,
                );
                continue;
            }
            match wt::branch_tip(&m.tools, &m.catalog.project, &m.queued.branch) {
                Ok(tip) if tip != m.orig_oid => {
                    // Got new commits while waiting: requeue so its new commits
                    // are checked on the next turn without stalling the rest.
                    self.requeue_queued(&m.queued, false, false);
                    continue;
                }
                Ok(_) => {}
                Err(e) => {
                    self.finish_queued(
                        &m.queued,
                        check_failed(e, None),
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                    continue;
                }
            }
            if wt::is_ancestor(&m.tools, &m.catalog.project, &m.orig_oid, &target_tip) == Ok(true) {
                self.finish_queued(
                    &m.queued,
                    ActResult::Done {
                        created: Some(Created::Merged {
                            branch: m.queued.branch.clone(),
                            into: self.target.clone(),
                            moved: false,
                            commits: Some(0),
                            rebased: false,
                        }),
                        draft_rev: None,
                    },
                    Some(target_tip.clone()),
                    Vec::new(),
                    false,
                    true,
                );
                continue;
            }
            live.push(m);
        }
        if live.is_empty() {
            return Disposition::Done;
        }

        let live_ids: Vec<ActionId> = live.iter().map(|m| m.queued.action).collect();
        self.set_board_running(&live_ids);

        // Prepare or reset the shared scratch worktree to `target_tip`.
        if let Err(e) = self.ensure_scratch(&target_tip) {
            for m in live {
                self.finish_queued(
                    &m.queued,
                    check_failed(e.message.clone(), e.exit_code),
                    None,
                    Vec::new(),
                    false,
                    true,
                );
            }
            return Disposition::Done;
        }

        // Build the stack in `scratch`, handling per-member rebase conflicts.
        let mut stacked: Vec<StackedMember> = Vec::new();
        let mut cur = target_tip.clone();
        for m in live {
            let is_first = stacked.is_empty();
            let replay = self.scratch.as_ref().expect("scratch ready").replay(
                &self.tools,
                &self.project,
                &self.target,
                &target_tip,
                &cur,
                &m.orig_oid,
                is_first,
            );
            match replay {
                Ok(ReplayOutcome::Ok { oid, rebased }) => {
                    cur = oid.clone();
                    stacked.push(StackedMember {
                        member: m,
                        landed_oid: oid,
                        rebased,
                    });
                }
                Ok(ReplayOutcome::Conflict(conflicts)) => {
                    if is_first {
                        self.finish_queued(
                            &m.queued,
                            rejected(Rejection::MergeConflict {
                                into: self.target.clone(),
                                conflicts,
                            }),
                            None,
                            Vec::new(),
                            false,
                            true,
                        );
                    } else {
                        // Only refuse now if it conflicts directly with target;
                        // if it only conflicts with an unlanded earlier member,
                        // requeue it cleanly so it runs after that member settles.
                        let direct = chasm_worktree::land::rebase_conflicts(
                            &m.tools,
                            &m.catalog.project,
                            &m.worktree,
                            &self.target,
                            m.queued.rebase,
                            None,
                        );
                        match direct {
                            Ok(Some(check)) if !check.conflicts.is_empty() => {
                                self.finish_queued(
                                    &m.queued,
                                    rejected(Rejection::MergeConflict {
                                        into: self.target.clone(),
                                        conflicts: check.conflicts,
                                    }),
                                    None,
                                    Vec::new(),
                                    false,
                                    true,
                                );
                            }
                            _ => {
                                self.requeue_queued(&m.queued, false, true);
                            }
                        }
                    }
                    // Reset scratch back to `cur` before trying the next member.
                    if let Some(scratch) = &self.scratch {
                        let _ = scratch.reset(&self.tools, &cur);
                    }
                }
                Err(e) => {
                    self.finish_queued(
                        &m.queued,
                        check_failed(e.message, e.exit_code),
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                    if let Some(scratch) = &self.scratch {
                        let _ = scratch.reset(&self.tools, &cur);
                    }
                }
            }
        }
        if stacked.is_empty() {
            return Disposition::Done;
        }

        // Re-read config on the stacked tree in case a member edited `.chasm.yaml`.
        let scratch_path = self.scratch.as_ref().expect("scratch").path().to_owned();
        let fresh_config = match chasm_worktree::config::scoped(
            &scratch_path,
            &self.base_config.rel_dir,
            &self.tools.worktree,
        ) {
            Ok(selected) => selected.config(),
            Err(e) => {
                for s in stacked {
                    self.finish_queued(
                        &s.member.queued,
                        check_failed(e.clone(), None),
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                }
                return Disposition::Done;
            }
        };
        if stacked.len() >= 2 && (!fresh_config.batch_merge || fresh_config.pre_merge.is_empty()) {
            return Disposition::FallbackSerial(stacked.into_iter().map(|s| s.member).collect());
        }

        // Run `pre_merge` hooks once on the stacked tip.
        self.refresh_stop(&stacked);
        let stacked_ids: Vec<ActionId> = stacked.iter().map(|s| s.member.queued.action).collect();
        let branch_names: Vec<&str> = stacked
            .iter()
            .map(|s| s.member.queued.branch.as_str())
            .collect();
        let any_rebased = stacked.iter().any(|s| s.rebased);
        let mut tail = Tail::default();
        let row = board::Running::batch(self.shared, stacked_ids);
        if any_rebased {
            row.step(chasm_worktree::land::Progress::Rebased);
        }
        let hook_result = row.publishing(|| {
            let mut ctx = StepCtx {
                tools: &self.tools,
                timeout: self.shared.settings.config().worktree.hook_timeout,
                stop: &self.stop,
                on_line: &mut |line| {
                    tail.push(line);
                    row.line(line);
                },
                on_progress: &mut |_| {},
                on_spawn: &mut |_| {},
            };
            let mut progress = |step: chasm_worktree::land::Progress<'_>| row.step(step);
            self.scratch.as_ref().expect("scratch").run_hooks(
                &fresh_config,
                &self.project,
                &self.target,
                &branch_names,
                &mut ctx,
                &mut progress,
            )
        });

        match hook_result {
            Ok(HookOutcome::MovedHead) => {
                // Hook committed or moved HEAD: fall back to one at a time.
                Disposition::FallbackSerial(stacked.into_iter().map(|s| s.member).collect())
            }
            Ok(HookOutcome::Passed) => self.land_checked(stacked, &target_tip, external_retries),
            Err(mut err) => {
                if err.kind == FailKind::Stopped {
                    if let Some(reason) = self.shared.state().rejection() {
                        return Disposition::ShuttingDown(
                            reason,
                            stacked.into_iter().map(|s| s.member).collect(),
                        );
                    }
                    let mut survivors = Vec::new();
                    let mut dropped_canceled = false;
                    for s in stacked {
                        if s.member.queued.is_canceled() {
                            dropped_canceled = true;
                            self.finish_queued(
                                &s.member.queued,
                                check_failed(
                                    "merge canceled: the command that asked for it ended".into(),
                                    None,
                                ),
                                None,
                                Vec::new(),
                                true,
                                false,
                            );
                        } else {
                            survivors.push(s.member);
                        }
                    }
                    if dropped_canceled {
                        return self.resolve_slice(survivors, false, external_retries);
                    }
                    return Disposition::FallbackSerial(survivors);
                }
                if err.kind == FailKind::TimedOut {
                    if stacked.len() >= 2 {
                        return Disposition::FallbackSerial(
                            stacked.into_iter().map(|s| s.member).collect(),
                        );
                    }
                    let sole = stacked.pop().expect("len 1");
                    self.finish_queued(
                        &sole.member.queued,
                        tail.failed(err),
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                    return Disposition::Done;
                }
                if is_non_code_failure(&err, &tail) {
                    return Disposition::InfraFailed {
                        err,
                        tail,
                        remaining: stacked.into_iter().map(|s| s.member).collect(),
                    };
                }
                if stacked.len() >= 2 {
                    // Code failure in a batch: split and bisect.
                    let members: Vec<Member> = stacked.into_iter().map(|s| s.member).collect();
                    return self.resolve_slice(members, true, external_retries);
                }
                // Single member failed on its own check: check if it only fails
                // when combined with an earlier branch landed in this train.
                let sole = stacked.pop().expect("len 1");
                if !self.landed_in_train.is_empty()
                    && let Some(clashed) = self.find_clash(&sole.member, &fresh_config)
                {
                    err.message = format!(
                        "checks failed when combined with {clashed} (passed on its own before \
                         {clashed} landed): {}",
                        err.message
                    );
                }
                self.finish_queued(
                    &sole.member.queued,
                    tail.failed(err),
                    None,
                    Vec::new(),
                    false,
                    true,
                );
                Disposition::Done
            }
        }
    }

    /// Re-verifies every invariant after checks pass and lands the exact
    /// verified stack onto `target`, syncing each member's worktree.
    fn land_checked(
        &mut self,
        stacked: Vec<StackedMember>,
        target_tip: &str,
        external_retries: u32,
    ) -> Disposition {
        if let Some(reason) = self.shared.state().rejection() {
            return Disposition::ShuttingDown(
                reason,
                stacked.into_iter().map(|s| s.member).collect(),
            );
        }

        // Verify none of the members changed, got dirty, or were canceled.
        let mut survivors = Vec::new();
        let mut invalidated = false;
        for s in stacked {
            let m = &s.member;
            if m.queued.is_canceled() {
                invalidated = true;
                self.finish_queued(
                    &m.queued,
                    check_failed(
                        "merge canceled: the command that asked for it ended".into(),
                        None,
                    ),
                    None,
                    Vec::new(),
                    true,
                    false,
                );
                continue;
            }
            let path = &m.worktree.path;
            if let Err(e) = chasm_worktree::land::ensure_on(&m.tools, path, &m.queued.branch)
                .and_then(|()| {
                    chasm_worktree::land::ensure_clean(&m.tools, path, Some(&m.queued.branch), "it")
                })
            {
                invalidated = true;
                self.finish_queued(
                    &m.queued,
                    check_failed(e, None),
                    None,
                    Vec::new(),
                    false,
                    true,
                );
                continue;
            }
            match wt::branch_tip(&m.tools, &m.catalog.project, &m.queued.branch) {
                Ok(tip) if tip != m.orig_oid => {
                    invalidated = true;
                    // Member got new commits while checking: requeue it and
                    // rebuild the stack without it so nothing unchecked lands.
                    self.requeue_queued(&m.queued, false, false);
                    continue;
                }
                Ok(_) => {}
                Err(e) => {
                    invalidated = true;
                    self.finish_queued(
                        &m.queued,
                        check_failed(e, None),
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                    continue;
                }
            }
            survivors.push(s);
        }
        if invalidated {
            let members: Vec<Member> = survivors.into_iter().map(|s| s.member).collect();
            return self.resolve_slice(members, false, external_retries);
        }

        // Verify target didn't move while checks ran.
        let now_tip = match wt::branch_tip(&self.tools, &self.project, &self.target) {
            Ok(tip) => tip,
            Err(e) => {
                for s in survivors {
                    self.finish_queued(
                        &s.member.queued,
                        check_failed(e.clone(), None),
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                }
                return Disposition::Done;
            }
        };
        if now_tip != target_tip {
            let members: Vec<Member> = survivors.into_iter().map(|s| s.member).collect();
            if external_retries >= MAX_EXTERNAL_RETRIES {
                let msg = format!("{} moved while merging; run it again", self.target);
                for m in members {
                    self.finish_queued(
                        &m.queued,
                        check_failed(msg.clone(), None),
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                }
                return Disposition::Done;
            }
            return self.resolve_slice(members, false, external_retries + 1);
        }

        // Re-check target worktree cleanliness right before advancing.
        if let Some(dir) = &self.target_dir
            && let Err(e) = chasm_worktree::land::ensure_on(&self.tools, dir, &self.target)
                .and_then(|()| {
                    chasm_worktree::land::ensure_clean(
                        &self.tools,
                        dir,
                        Some(&self.target),
                        &format!("{}'s worktree", self.target),
                    )
                })
        {
            for s in survivors {
                self.finish_queued(
                    &s.member.queued,
                    check_failed(e.clone(), None),
                    None,
                    Vec::new(),
                    false,
                    true,
                );
            }
            return Disposition::Done;
        }

        let tip_oid = survivors.last().expect("non-empty").landed_oid.clone();
        let label = survivors
            .iter()
            .map(|s| s.member.queued.branch.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        if let Err(e) = wt::advance_target(
            &self.tools,
            &self.project,
            &self.target,
            self.target_dir.as_deref(),
            target_tip,
            &tip_oid,
            &label,
        ) {
            // If target moved concurrently right as we tried to advance, retry.
            let moved = wt::branch_tip(&self.tools, &self.project, &self.target)
                .is_ok_and(|tip| tip != target_tip);
            if moved && external_retries < MAX_EXTERNAL_RETRIES {
                let members: Vec<Member> = survivors.into_iter().map(|s| s.member).collect();
                return self.resolve_slice(members, false, external_retries + 1);
            }
            for s in survivors {
                self.finish_queued(
                    &s.member.queued,
                    check_failed(e.clone(), None),
                    None,
                    Vec::new(),
                    false,
                    true,
                );
            }
            return Disposition::Done;
        }

        // Target has advanced! Sync each member's worktree and build its
        // exact per-branch `Merged` result.
        let mut prev_tip = target_tip.to_owned();
        let mut outcomes = Vec::with_capacity(survivors.len());
        for s in survivors {
            let m = s.member;
            if let Err(e) = wt::sync_worktree(
                &m.tools,
                &m.worktree.path,
                &m.queued.branch,
                &m.orig_oid,
                &s.landed_oid,
            ) {
                eprintln!(
                    "chasmd: merged {} into {}, but could not sync {}: {e}",
                    m.queued.branch,
                    self.target,
                    m.worktree.path.display()
                );
            }
            let merged = wt::member_merged(
                &m.tools,
                &m.catalog.project,
                &m.worktree.path,
                &m.queued.branch,
                &self.target,
                &prev_tip,
                &s.landed_oid,
                s.rebased,
            );
            self.landed_in_train.push(LandedRecord {
                branch: m.queued.branch.clone(),
                after: s.landed_oid.clone(),
            });
            prev_tip = s.landed_oid;
            crate::automation::tree::merged(self.shared, &m.worktree.path);
            self.shared
                .idle_compacts
                .note(&m.worktree.path, crate::now_ms());
            outcomes.push((m.queued, merged));
        }
        refresh(self.shared, &self.project.root);
        for (q, merged) in outcomes {
            let head = Some(merged.head);
            let subjects = merged.subjects;
            let result = ActResult::Done {
                created: Some(Created::Merged {
                    branch: merged.branch,
                    into: merged.into,
                    moved: merged.moved,
                    commits: merged.commits,
                    rebased: merged.rebased,
                }),
                draft_rev: None,
            };
            self.finish_queued(&q, result, head, subjects, false, true);
        }
        Disposition::Done
    }

    /// Checks whether `member` passed on its own before `self.landed_in_train`
    /// landed, and if so binary-searches `self.landed_in_train` to return the
    /// exact earlier branch it clashes with.
    fn find_clash(
        &mut self,
        member: &Member,
        config: &chasm_worktree::config::Config,
    ) -> Option<String> {
        if self.landed_in_train.is_empty() || self.initial_target_tip.is_empty() {
            return None;
        }
        let base_tip = self.initial_target_tip.clone();
        // If it fails even on the pre-train target, it is broken on its own.
        if !self.passes_on_commit(member, config, &base_tip) {
            return None;
        }
        // Binary search over `0..landed.len()` for the smallest index `j`
        // where `member` fails on `landed[j].after`.
        let mut lo = 0usize;
        let mut hi = self.landed_in_train.len() - 1;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let commit = self.landed_in_train[mid].after.clone();
            if self.passes_on_commit(member, config, &commit) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        Some(self.landed_in_train[lo].branch.clone())
    }

    fn passes_on_commit(
        &mut self,
        member: &Member,
        config: &chasm_worktree::config::Config,
        onto: &str,
    ) -> bool {
        let Some(scratch) = self.scratch.as_ref() else {
            return false;
        };
        if scratch.reset(&self.tools, onto).is_err() {
            return false;
        }
        let replayed = scratch.replay(
            &self.tools,
            &self.project,
            &self.target,
            onto,
            onto,
            &member.orig_oid,
            true,
        );
        if !matches!(replayed, Ok(ReplayOutcome::Ok { .. })) {
            return false;
        }
        let stop = AtomicBool::new(false);
        let mut ctx = StepCtx {
            tools: &self.tools,
            timeout: self.shared.settings.config().worktree.hook_timeout,
            stop: &stop,
            on_line: &mut |_| {},
            on_progress: &mut |_| {},
            on_spawn: &mut |_| {},
        };
        let branches = [member.queued.branch.as_str()];
        matches!(
            scratch.run_hooks(
                config,
                &self.project,
                onto,
                &branches,
                &mut ctx,
                &mut |_| {},
            ),
            Ok(HookOutcome::Passed)
        )
    }

    fn ensure_scratch(&mut self, commit: &str) -> Result<(), StepError> {
        if let Some(scratch) = &self.scratch {
            return scratch.reset(&self.tools, commit);
        }
        let mut ctx = StepCtx {
            tools: &self.tools,
            timeout: self.shared.settings.config().worktree.hook_timeout,
            stop: &self.stop,
            on_line: &mut |_| {},
            on_progress: &mut |_| {},
            on_spawn: &mut |_| {},
        };
        let scratch = ScratchWorktree::create(
            &self.project,
            &self.target,
            commit,
            &self.base_config,
            &mut ctx,
        )?;
        self.scratch = Some(scratch);
        Ok(())
    }

    fn refresh_stop(&self, stacked: &[StackedMember]) {
        let ops = &self.shared.worktree_ops;
        let _queues = ops.merges.lock().unwrap();
        let should_stop = self.shared.state().rejection().is_some()
            || stacked.iter().any(|s| s.member.queued.is_canceled());
        self.stop.store(should_stop, Ordering::Release);
    }

    fn set_board_running(&self, ids: &[ActionId]) {
        let ops = &self.shared.worktree_ops;
        let queues = ops.merges.lock().unwrap();
        if let Some(queue) = queues.get(&self.key) {
            board::started_batch(self.shared, &self.key, ids, &queue.ids());
        }
    }

    fn set_board_queued(&self, ids: &[ActionId]) {
        let ops = &self.shared.worktree_ops;
        let queues = ops.merges.lock().unwrap();
        if let Some(queue) = queues.get(&self.key) {
            board::requeue_members(self.shared, ids, &queue.ids());
        }
    }

    fn requeue_all(&mut self, list: &[Arc<QueuedMerge>], force_serial: bool, bump_attempt: bool) {
        for q in list {
            if q.action == self.leader_action {
                if force_serial {
                    q.force_serial.store(true, Ordering::Release);
                }
                q.in_train.store(false, Ordering::Release);
            } else {
                self.requeue_queued(q, force_serial, bump_attempt);
            }
        }
    }

    fn requeue_queued(&mut self, q: &Arc<QueuedMerge>, force_serial: bool, bump_attempt: bool) {
        if q.action == self.leader_action {
            if force_serial {
                q.force_serial.store(true, Ordering::Release);
            }
            if bump_attempt {
                q.batch_attempts.fetch_add(1, Ordering::AcqRel);
            }
            q.in_train.store(false, Ordering::Release);
            return;
        }
        self.hold.release_path(Path::new(&q.worktree.path));
        if force_serial {
            q.force_serial.store(true, Ordering::Release);
        }
        if bump_attempt {
            q.batch_attempts.fetch_add(1, Ordering::AcqRel);
        }
        q.in_train.store(false, Ordering::Release);
        let ops = &self.shared.worktree_ops;
        let queues = ops.merges.lock().unwrap();
        *q.outcome.lock().unwrap() = Some(TrainOutcome::Requeue);
        if let Some(queue) = queues.get(&self.key) {
            board::requeue_members(self.shared, &[q.action], &queue.ids());
        }
        ops.merge_changed.notify_all();
    }

    fn finish_queued(
        &mut self,
        q: &Arc<QueuedMerge>,
        result: ActResult,
        head: Option<String>,
        subjects: Vec<String>,
        canceled: bool,
        record_board: bool,
    ) {
        q.in_train.store(false, Ordering::Release);
        if q.action == self.leader_action {
            let ended =
                (!canceled && record_board).then(|| board::Ended::of(&result, head.as_deref()));
            let ops = &self.shared.worktree_ops;
            let mut queues = ops.merges.lock().unwrap();
            if let Some(queue) = queues.get_mut(&self.key) {
                queue.entries.retain(|e| e.action != q.action);
                let record_time =
                    matches!(ended, Some(board::Ended::Landed { .. })) && !self.recorded_time;
                if record_time {
                    self.recorded_time = true;
                }
                board::ended(
                    self.shared,
                    &self.key,
                    q.action,
                    ended,
                    &queue.ids(),
                    record_time,
                );
            }
            self.hold.clear_queued_target();
            self.leader_result = Some(BatchLeaderOutcome::Resolved {
                result,
                head,
                subjects,
                canceled,
                record_board,
            });
            ops.merge_changed.notify_all();
            return;
        }
        self.hold.release_path(Path::new(&q.worktree.path));
        let ended = (!canceled && record_board).then(|| board::Ended::of(&result, head.as_deref()));
        let ops = &self.shared.worktree_ops;
        let mut queues = ops.merges.lock().unwrap();
        if let Some(queue) = queues.get_mut(&self.key) {
            queue.entries.retain(|e| e.action != q.action);
            let record_time =
                matches!(ended, Some(board::Ended::Landed { .. })) && !self.recorded_time;
            if record_time {
                self.recorded_time = true;
            }
            board::ended(
                self.shared,
                &self.key,
                q.action,
                ended,
                &queue.ids(),
                record_time,
            );
        }
        *q.outcome.lock().unwrap() = Some(if canceled {
            TrainOutcome::Canceled
        } else {
            TrainOutcome::Finished {
                result,
                head,
                subjects,
            }
        });
        ops.merge_changed.notify_all();
    }
}

enum ValidateResult {
    Ready(Box<Member>),
    AlreadyMerged,
    Failed(ActResult),
    DeferPrefix,
}
