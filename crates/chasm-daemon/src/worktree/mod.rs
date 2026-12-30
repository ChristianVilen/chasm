//! Worktree operations: `CreateWorktree`, `RestoreWorktree`,
//! `RemoveWorktree` and `MoveSession` ([`moving`]), run by
//! [`chasm_worktree`] as plans of steps on a thread each, so neither the
//! actors nor the connection's later actions wait for their hooks.
//!
//! An admitted operation is a `worktree_ops` row, keyed by the action that
//! started it and committed before its first step, and an in-memory entry
//! naming the connections waiting for the `Ack` of the action that runs it
//! now (`pending_action`): the starting action, or a `RetryWorktreeOp` or
//! `ContinueWorktreeOp`. The same action ID sent again while it runs joins
//! the waiters; sent after, it gets the stored receipt. Other actions
//! check the table in their own transaction, so no action takes the ID of
//! a run that has no receipt yet.
//!
//! The row is published on the Index topic as a
//! [`WorktreeOpRow`]: at once when a step starts or ends, and with new
//! output lines at most every [`PUBLISH_INTERVAL`].
//!
//! A create first [places](chasm_worktree::CreatePlan::place) its worktree,
//! empty, so that it is listed while its branch is fetched and its files
//! are written; the row is `placed` until they are. With an agent it makes
//! its session then: one transaction writes the session, its tab laid out
//! as the config's `panes` say, its first prompt and the row's
//! `session_id`. While the row is there the session [`holds`]: the
//! scheduler starts no run for its prompts. No other session starts in the
//! worktree while it is placed, and the terminals made in it wait
//! ([`crate::terminal::hold`]): shells until it has its files, the panes'
//! commands until setup ends. A placed create that is stopped or
//! dismissed, or whose branch the remote doesn't have, is undone: its
//! worktree goes, and its session is archived with what was queued for it
//! stashed, or leaves no trace if nothing was typed.
//! A removal of the worktree ends a setup that stopped short: the
//! row goes and the session's queued prompts are stashed as drafts in the
//! transaction that admits the removal, so none is sent. A create without a branch name has its branch named by
//! `claude` from the prompt before it is planned, for at most
//! [`NAMING_WAIT`]: the name is its branch's and its directory's. Without
//! an answer by then it takes a temporary name, and the answer, when it
//! comes while the other steps run, renames the branch in its last step,
//! before the agent can start; the directory keeps the temporary name.
//!
//! When the run ends, the project's worktrees are read again and queued
//! for the global actor, then one transaction stores the receipt and
//! either deletes the row (success, or a removal stopped by a change) or
//! keeps it as failed, at the step that failed, with what a create was
//! asked to start in the worktree once it is made. Once a create succeeds,
//! the commands its panes run start and its session's prompts go.
//!
//! A running row found when chasmd starts belongs to an operation it
//! stopped during: what its hooks left running is stopped, and the row is
//! interrupted at its step, for `RetryWorktreeOp`; a removal starts again
//! with its check against the inspection the user saw.
//!
//! A move of a session whose turn runs is a row that waits, with nothing in
//! memory: the scheduler, which looks at the session when the turn ends and
//! when chasmd starts, has it planned again and run
//! ([`moving::start_waiting`]).
//!
//! `UnlockWorktree`, `RebaseWorktree` and `MergeWorktree` keep no stored row:
//! [`land`] runs them, with their receipts kept as any detached action's,
//! and while one runs it holds the checkouts it works in, a merge its
//! base's too, so no operation, rebase, merge or unlock starts there.
//! Merges into one branch take turns. A waiting one releases its source
//! until its turn. If a CLI waiter's connection closes, its merge leaves
//! the queue, or is stopped where it is unless the target is about to move:
//! from there it completes, and the agent that asked is told ahead of its
//! next prompt ([`crate::report::landed`]). A merge the app asked for isn't
//! tied to its connection. The [`board`] publishes where each merge is on the Index, waiting ones
//! included, and how it ended.
//!
//! The git tool's writes, `Action::Git` and a rebase that sets changes
//! aside, are detached and hold their worktree too ([`git`]).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use chasm_catalog::{Catalog, Project, Tools};
use chasm_model::{ActionId, Attachment, Harness, SessionId};
use chasm_protocol::{
    ActResult, Action, BusyReason, Created, FetchBody, FetchError, FetchReq, OpenPullRequest,
    ProjectId, Rejection, RemovalPolicy, RemovalReason, RemovedBranch, RemovedWorktree, SendMode,
    ServerMsg, SetupStage, StepProgress, WorktreeAgentState, WorktreeFailure, WorktreeInspection,
    WorktreeOpKind, WorktreeOpRow, WorktreeOpState, WorktreeStage,
};
use chasm_run::session_dir::RUN_TOKEN_ENV;
use chasm_shim_protocol::MAX_WRITE;
use chasm_worktree::inspect;
use chasm_worktree::land::MergeRefused;
use chasm_worktree::pr::PrPlan;
use chasm_worktree::remove::{self, BranchOutcome, RemoveError, RemovePlan, RemoveStep};
use chasm_worktree::{CreatePlan, CreateRequest, FailKind, StepCtx, StepError, create};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::command::{self, allocate, internal, rejected};
use crate::launch::{child_env, shell_inherits};
use crate::profile::Profile;
use crate::publish::catalog::{Load, Loaded};
use crate::publish::global::{Ack, GlobalMsg};
use crate::publish::out::Conn;
use crate::removal::RemoveToken;
use crate::{Shared, now_ms};

/// How long to wait for the project's worktrees to be read again before
/// acknowledging without them.
mod board;
mod bring;
mod exec;
mod fetch;
pub(crate) mod git;
mod land;
mod merged;
mod moving;
mod naming;
mod own;
mod plan;
mod reconcile;
mod store;
#[cfg(test)]
mod tests;
mod train;

pub(crate) use board::settle as settle_merges;
use exec::*;
pub(crate) use fetch::fetch;
pub(crate) use fetch::removed_snapshots;
pub(crate) use git::files_set_aside;
use land::CheckoutRole;
pub(crate) use land::{land, set_base};
pub(crate) use merged::{agent_done, resume as resume_merged};
pub(crate) use moving::{going_on, options as move_options, start_waiting, waits_to_move};
use naming::*;
pub(crate) use own::{NotRun, finish_own, forget_own, make_own, remove_own, unfinished_own};
pub(crate) use plan::still_in;
use plan::*;
pub use reconcile::reconcile;
pub(crate) use reconcile::sweep_trash;
use reconcile::{expire, hook_token, running_removals, taken_by};
use store::*;
pub(crate) use store::{
    LoadError, catalog_of, holds, op_holds, pending, project_of, repository, rows, running_in,
    sets_up, withdraw,
};

const REFRESH_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a running operation's new output is published.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(250);
/// How often how far its step is is published.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// The most lines, and bytes of them, an operation's row keeps.
const LOG_LINES: usize = 200;
const LOG_BYTES: usize = 32 * 1024;
/// How long a hook left by a previous chasmd has to stop after `TERM`.
#[cfg(unix)]
const ORPHAN_GRACE: Duration = Duration::from_secs(3);
/// Runs in place of `claude` to name a branch, with `claude`'s arguments.
/// Without it, the `claude` agents run as names branches.
pub const NAMING_BIN_ENV: &str = "CHASM_NAMING_BIN";
/// How long naming a branch may take.
const NAMING_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a create without a branch name waits for its name before it
/// takes a temporary one. Naming usually takes about two seconds.
const NAMING_WAIT: Duration = Duration::from_secs(3);

/// A removal's first step, before [`RemovePlan`]'s.
const SETTLE_LABEL: &str = "Stop agents and terminals";
/// The one step of a move to a worktree that is there.
const MOVE_LABEL: &str = "Move the session";

/// Where an operation's result goes: a client's `Ack`, or chasmd itself.
#[derive(Clone)]
pub(crate) enum Reply {
    Conn(Arc<Conn>),
    Internal(mpsc::Sender<ActResult>),
}

impl Reply {
    fn gone(&self, other: &Reply) -> bool {
        match (self, other) {
            (Reply::Conn(c), Reply::Conn(o)) => c.is_closed() || c.id == o.id,
            (Reply::Conn(c), _) => c.is_closed(),
            (Reply::Internal(_), _) => false,
        }
    }
}

/// Operations running now, and the checkouts rebases, merges and unlocks
/// work in. Locked in this order: `runs`, then the database, then `held`.
#[derive(Default)]
pub struct Running {
    /// By operation ID.
    runs: Mutex<HashMap<ActionId, Waiters>>,
    /// The checkouts each rebase, merge or unlock works in, by its action.
    held: Mutex<HashMap<ActionId, Vec<HeldCheckout>>>,
    /// Per-target merge queue and active train state.
    merges: Mutex<HashMap<MergeTarget, train::TargetQueue>>,
    merge_changed: Condvar,
    /// The merges the Index shows. Locked last.
    board: Mutex<board::Board>,
    /// The stop signal of each create waiting for its name to be planned,
    /// by its action.
    naming: Mutex<HashMap<ActionId, Arc<Stop>>>,
}

/// The repository and branch, including branches checked out nowhere.
type MergeTarget = (PathBuf, String);

/// A checkout a rebase, merge or unlock holds.
struct HeldCheckout {
    path: PathBuf,
    role: CheckoutRole,
}

impl Running {
    pub(crate) fn connection_closed(&self) {
        // Pair with the check of is_closed under this lock so a waiter
        // can't miss its disconnect just before going to sleep, and stop an
        // active merge train immediately if one of its members disconnected.
        let queues = self.merges.lock().unwrap();
        for queue in queues.values() {
            queue.check_disconnects();
        }
        self.merge_changed.notify_all();
    }
}

struct Waiters {
    /// The action whose `Ack` the run gives.
    action: ActionId,
    hash: Vec<u8>,
    conns: Vec<Reply>,
    stop: Arc<Stop>,
    progress: Arc<Progress>,
}

/// A cancellation signal polled by [`StepCtx`] via [`AtomicBool`] and able to
/// wake a [`Namer`] waiting on its condition variable without polling.
struct Stop {
    flag: AtomicBool,
    /// The flag ends the running step alone, for the next to run.
    skip: AtomicBool,
    namer: Mutex<Option<Arc<NamingState>>>,
}

impl Stop {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            flag: AtomicBool::new(false),
            skip: AtomicBool::new(false),
            namer: Mutex::new(None),
        })
    }

    fn flag(&self) -> &AtomicBool {
        &self.flag
    }

    fn is_stopped(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    fn trigger(&self) {
        self.set(false);
    }

    /// Ends the running step, which [`Self::skipped`] tells.
    fn skip(&self) {
        self.set(true);
    }

    /// Whether the running step is to be skipped, once: the next is not.
    fn skipped(&self) -> bool {
        let _namer = self.namer.lock().unwrap_or_else(|e| e.into_inner());
        let skip = self.skip.swap(false, Ordering::AcqRel);
        if skip {
            self.flag.store(false, Ordering::Release);
        }
        skip
    }

    fn set(&self, skip: bool) {
        let state = {
            let namer = self.namer.lock().unwrap_or_else(|e| e.into_inner());
            // A stop asked for stays one.
            let stopped = self.is_stopped() && !self.skip.load(Ordering::Acquire);
            self.skip.store(skip && !stopped, Ordering::Release);
            self.flag.store(true, Ordering::Release);
            namer.clone()
        };
        if let Some(state) = state {
            state.wake();
        }
    }

    fn attach(&self, state: Arc<NamingState>) -> StopAttachment<'_> {
        let mut slot = self.namer.lock().unwrap_or_else(|e| e.into_inner());
        debug_assert!(slot.is_none());
        *slot = Some(state);
        StopAttachment { stop: self }
    }
}

struct StopAttachment<'a> {
    stop: &'a Stop,
}

impl Drop for StopAttachment<'_> {
    fn drop(&mut self) {
        *self.stop.namer.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Plan {
    Create(Box<CreatePlan>),
    Remove(Box<RemovePlan>),
    /// Moves a session to a worktree that is there.
    Move(moving::MovePlan),
}

/// What the operation was asked beside its plan.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Request {
    /// Queued as the new session's first prompt, which the branch is
    /// named from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    /// Sent with `prompt` in the first prompt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<Attachment>,
    /// The agent that sent the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<SessionId>,
    /// A session is allocated in the new worktree.
    #[serde(default)]
    agent: bool,
    /// The agent the session runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    harness: Option<Harness>,
    /// What the session's first turn takes, as `SetModel` and `SetEffort`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    /// The mode the session starts in, if not the configured one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<chasm_model::AgentMode>,
    /// The session starts with the user's last picks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    last_picked: bool,
    /// The issue the new worktree is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issue: Option<chasm_worktree::snapshot::IssueRef>,
    /// The session's move to the worktree, in place of a new session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    moving: Option<moving::Moving>,
    /// The inspection a removal is checked against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<RemoveToken>,
    /// What a removal may remove.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    policy: Option<Policy>,
    /// The automation's run chasmd makes or restores the worktree for
    /// ([`own`]): one that fails is undone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run: Option<String>,
}

impl Request {
    /// The new session's first prompt, its text and attachments, if it
    /// gets one.
    fn first(&self) -> Option<(&str, &[Attachment])> {
        (self.prompt.is_some() || !self.attachments.is_empty()).then(|| {
            (
                self.prompt.as_deref().unwrap_or_default(),
                self.attachments.as_slice(),
            )
        })
    }
}

/// What a removal may remove: a client's [`RemovalPolicy`], or chasmd's own
/// removal on merge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Policy {
    Manual {},
    Cleanup {},
    /// When the pull request of the merge-removal intent `intent` merged:
    /// any hold refuses it, as do an open terminal and an app showing the
    /// worktree ([`crate::merge_removal::admit`]).
    OnMerge {
        intent: i64,
    },
    /// Of an automation's run that left nothing in it: anyone at work or
    /// looking there refuses it ([`crate::automation::tree::in_use`]).
    Run {},
}

impl Policy {
    /// Whether it is chasmd's own removal, which leaves nothing to retry if
    /// it fails before changing anything.
    fn is_own(self) -> bool {
        matches!(self, Policy::OnMerge { .. } | Policy::Run {})
    }

    /// Why a removal by this policy happens, as its snapshot records it.
    fn reason(self) -> &'static str {
        match self {
            Policy::Manual { .. } => "manual",
            Policy::Cleanup {} | Policy::Run {} => "cleanup",
            Policy::OnMerge { .. } => "merged",
        }
    }
}

impl From<RemovalPolicy> for Policy {
    fn from(policy: RemovalPolicy) -> Self {
        match policy {
            RemovalPolicy::Manual {} => Policy::Manual {},
            RemovalPolicy::Cleanup {} => Policy::Cleanup {},
        }
    }
}

/// An operation as a run of it sees it.
struct Op {
    id: ActionId,
    kind: WorktreeOpKind,
    project: ProjectId,
    plan: Plan,
    request: Request,
    /// The action this run answers, which started it: the attempt that
    /// Retry, Continue, Stop and Dismiss name. For a run that ended, the
    /// last one's.
    action: ActionId,
    hash: Vec<u8>,
    /// The step to start at.
    from: usize,
    /// When this run started, or for a run that ended, the last one.
    started_ms: i64,
    /// The session a create made in its worktree.
    session: Option<SessionId>,
    /// A create's worktree is listed and doesn't have its files yet.
    placed: bool,
    /// The session of a move has moved.
    moved: bool,
    /// This run undoes it.
    undo: bool,
    /// It is a move whose session's turn hasn't ended.
    waits: bool,
}

impl Op {
    fn root(&self) -> &Path {
        match &self.plan {
            Plan::Create(p) => &p.main_root,
            Plan::Remove(p) => &p.main_root,
            Plan::Move(p) => &p.main_root,
        }
    }

    /// The worktree it creates or removes, or moves a session to.
    fn path(&self) -> &Path {
        match &self.plan {
            Plan::Create(p) => &p.path,
            Plan::Remove(p) => &p.path,
            Plan::Move(p) => &p.path,
        }
    }

    /// The move of a session that is still where it was, if this is one.
    fn unmoved(&self) -> Option<&moving::Moving> {
        self.request.moving.as_ref().filter(|_| !self.moved)
    }

    /// What a create's step `step` does.
    fn stage(&self, step: usize) -> Option<SetupStage> {
        use chasm_worktree::{Source, Step};
        let plan = match &self.plan {
            Plan::Create(plan) => plan,
            Plan::Remove(_) => return None,
            Plan::Move(_) => return (step == 0).then_some(SetupStage::Move {}),
        };
        Some(match plan.steps.get(step)? {
            Step::Fetch { .. } | Step::FetchBranch { .. } => SetupStage::Fetch {
                remote: match &plan.source {
                    Source::RemoteBranch { remote, .. } | Source::PullRequest { remote, .. } => {
                        remote.clone()
                    }
                    Source::NewBranch {
                        remote: Some(of), ..
                    } => of.remote.clone(),
                    _ => String::new(),
                },
            },
            Step::Worktree | Step::Restore => SetupStage::Checkout {},
            Step::Hook { .. } => SetupStage::Hook {},
            Step::Files | Step::Name => SetupStage::Setup {},
        })
    }

    /// The command of the hook a removal's step `step` runs.
    fn remove_hook(&self, step: usize) -> Option<String> {
        let Plan::Remove(plan) = &self.plan else {
            return None;
        };
        // The first step, settling, isn't of the plan.
        match plan.steps.get(step.checked_sub(1)?)? {
            RemoveStep::Hook { command, .. } => Some(command.clone()),
            _ => None,
        }
    }

    fn row(&self, step: usize, state: WorktreeOpState) -> WorktreeOpRow {
        let (path, branch, steps) = match &self.plan {
            Plan::Create(p) => (
                &p.path,
                Some(p.branch.clone()),
                p.steps.iter().map(|s| s.label()).collect(),
            ),
            Plan::Remove(p) => (
                &p.path,
                self.request
                    .token
                    .as_ref()
                    .and_then(|t| t.git.branch.clone()),
                std::iter::once(SETTLE_LABEL.to_owned())
                    .chain(p.steps.iter().map(RemoveStep::label))
                    .collect(),
            ),
            Plan::Move(p) => (&p.path, p.branch.clone(), vec![MOVE_LABEL.to_owned()]),
        };
        let can_continue = matches!(
            state,
            WorktreeOpState::Failed { .. } | WorktreeOpState::Interrupted {}
        ) && skippable(&self.plan, step);
        WorktreeOpRow {
            id: self.id,
            kind: self.kind,
            project: self.project.clone(),
            path: path.to_string_lossy().into_owned(),
            branch,
            steps,
            step: step as u32,
            state,
            attempt: self.action,
            stage: self.stage(step),
            hook: self.remove_hook(step),
            progress: None,
            step_started_ms: self.started_ms,
            placed: self.placed,
            session: self.session,
            lead: (self.request.from).filter(|_| {
                let makes = self.kind == WorktreeOpKind::Create && self.request.agent;
                makes && self.session.is_none()
            }),
            moves: (self.request.moving.as_ref()).map(|m| m.row(self.moved)),
            can_continue,
            log: Vec::new(),
            log_truncated: false,
            warning: None,
            started_ms: self.started_ms,
        }
    }
}

/// A running operation's row as last changed, published by its own thread
/// at most every [`PUBLISH_INTERVAL`].
struct Progress {
    state: Mutex<ProgressState>,
    wake: Condvar,
}

struct ProgressState {
    row: WorktreeOpRow,
    log: VecDeque<String>,
    log_bytes: usize,
    dirty: bool,
    /// How far the step is changed since the row was published.
    moved: bool,
    published: Instant,
    done: bool,
}

impl Progress {
    fn new(row: WorktreeOpRow) -> Arc<Self> {
        let log = row.log.iter().cloned().collect::<VecDeque<_>>();
        Arc::new(Self {
            state: Mutex::new(ProgressState {
                log_bytes: log.iter().map(String::len).sum(),
                log,
                row,
                dirty: false,
                moved: false,
                published: Instant::now(),
                done: false,
            }),
            wake: Condvar::new(),
        })
    }

    fn line(&self, line: &str) {
        let mut st = self.state.lock().unwrap();
        st.log_bytes += line.len();
        st.log.push_back(line.to_owned());
        while st.log.len() > LOG_LINES || (st.log_bytes > LOG_BYTES && st.log.len() > 1) {
            let dropped = st.log.pop_front().expect("not empty");
            st.log_bytes -= dropped.len();
            st.row.log_truncated = true;
        }
        st.dirty = true;
    }

    /// Notes how far the running step is.
    fn moved(&self, progress: StepProgress) {
        let mut st = self.state.lock().unwrap();
        st.row.progress = Some(progress);
        st.moved = true;
    }

    /// The row now.
    fn row(&self) -> WorktreeOpRow {
        let st = self.state.lock().unwrap();
        let mut row = st.row.clone();
        row.log = st.log.iter().cloned().collect();
        row
    }

    /// Changes the row and publishes it at once. Published with the lock
    /// held, as every row is, so rows go out in the order they changed.
    fn update(&self, shared: &Shared, change: impl FnOnce(&mut WorktreeOpRow)) {
        let mut st = self.state.lock().unwrap();
        if st.done {
            return;
        }
        change(&mut st.row);
        st.dirty = false;
        st.moved = false;
        st.published = Instant::now();
        let mut row = st.row.clone();
        row.log = st.log.iter().cloned().collect();
        publish(shared, row.id, Some(row));
    }

    /// Publishes the row whenever the step moved on, at most every
    /// [`PROGRESS_INTERVAL`], or lines arrived, at most every
    /// [`PUBLISH_INTERVAL`], until [`Self::finish`].
    fn publish_until_done(&self, shared: &Shared) {
        let mut st = self.state.lock().unwrap();
        while !st.done {
            if st.moved || st.dirty && st.published.elapsed() >= PUBLISH_INTERVAL {
                st.dirty = false;
                st.moved = false;
                st.published = Instant::now();
                let mut row = st.row.clone();
                row.log = st.log.iter().cloned().collect();
                publish(shared, row.id, Some(row));
            }
            st = self.wake.wait_timeout(st, PROGRESS_INTERVAL).unwrap().0;
        }
    }

    /// Ends publishing: whatever is published after is the run's last row.
    fn finish(&self) {
        self.state.lock().unwrap().done = true;
        self.wake.notify_all();
    }

    fn log_text(&self) -> (String, bool) {
        let st = self.state.lock().unwrap();
        let text = st.log.iter().cloned().collect::<Vec<_>>().join("\n");
        (text, st.row.log_truncated)
    }
}

fn publish(shared: &Shared, id: ActionId, row: Option<WorktreeOpRow>) {
    shared.publish(GlobalMsg::WorktreeOp {
        id,
        row: row.map(Box::new),
    });
}

/// Publishes that the operations `gone` are no more.
pub(crate) fn withdrawn(shared: &Shared, gone: &[ActionId]) {
    for id in gone {
        publish(shared, *id, None);
    }
}

/// Has the index row of the session a setup holds follow the setup
/// stopping short or running again: a stopped one waits on the user.
fn held_changed(shared: &Shared, session: Option<SessionId>) {
    if let Some(session) = session {
        shared.engine().control_changed(&session.to_string());
    }
}

/// Handles a worktree action from `conn`: answers it now when it is
/// decided or rejected, or starts a run, or joins it to the same run
/// already going. Returns without waiting for the run, for GitHub, for a
/// git remote or for a branch's name: a create that may ask one of them
/// is planned on a thread of its own.
pub fn act(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, action: &Action) {
    let conn = &Reply::Conn(conn.clone());
    if let Action::RemoveMergedWorktree { .. } = action {
        return merged::act(shared, conn, action_id, action);
    }
    let asks_remote = match action {
        // `<remote>/<branch>` perhaps.
        Action::CreateWorktree { pr, name, .. } => pr.is_some() || name.contains('/'),
        _ => false,
    };
    if asks_remote || named_on_plan(action) {
        let (thread_shared, thread_conn, thread_action) =
            (shared.clone(), conn.clone(), action.clone());
        let spawned = thread::Builder::new()
            .name("chasmd-worktree-pr".into())
            .spawn(move || {
                act_now(
                    &thread_shared,
                    &thread_conn,
                    action_id,
                    &thread_action,
                    None,
                )
            });
        if let Err(e) = spawned {
            ack(
                shared,
                conn,
                action_id,
                internal(format!("cannot start planning the worktree: {e}")),
            );
        }
        return;
    }
    act_now(shared, conn, action_id, action, None)
}

/// Runs `action`, a [`Action::RemoveWorktree`], as chasmd's own removal on
/// merge of the merge-removal intent `intent`: its result comes on the
/// receiver.
pub(crate) fn remove_on_merge(
    shared: &Arc<Shared>,
    action_id: ActionId,
    action: &Action,
    intent: i64,
) -> mpsc::Receiver<ActResult> {
    let (tx, rx) = mpsc::channel();
    act_now(
        shared,
        &Reply::Internal(tx),
        action_id,
        action,
        Some(Policy::OnMerge { intent }),
    );
    rx
}

/// Runs `action`; a removal with `own` is chasmd's own, by that policy.
fn act_now(
    shared: &Arc<Shared>,
    conn: &Reply,
    action_id: ActionId,
    action: &Action,
    own: Option<Policy>,
) {
    let hash = command::hash(action);
    let mut running = shared.worktree_ops.runs.lock().unwrap();
    match join(&mut running, conn, action_id, &hash) {
        Joined::Yes => return,
        Joined::Mismatch => {
            drop(running);
            return ack(
                shared,
                conn,
                action_id,
                rejected(Rejection::PayloadMismatch {}),
            );
        }
        Joined::No => {}
    }
    // The branch's name asked for while planning, unanswered or failed.
    let mut namer_asked = None;
    let started = match action {
        // Nothing of a move that waits has begun.
        Action::StopWorktreeOp { op, attempt } if waits(shared, *op) => {
            let result = dismiss(shared, &running, action_id, &hash, *op, *attempt);
            drop(running);
            return ack(shared, conn, action_id, result);
        }
        Action::StopWorktreeOp { op, attempt } => {
            let result = stop(shared, &running, action_id, &hash, *op, *attempt);
            drop(running);
            return ack(shared, conn, action_id, result);
        }
        Action::SkipWorktreeStep { op, attempt } => {
            let result = skip(shared, &running, action_id, &hash, *op, *attempt);
            drop(running);
            return ack(shared, conn, action_id, result);
        }
        Action::DismissWorktreeOp { op, attempt } if undoes(shared, *op) => resume(
            shared,
            &running,
            action_id,
            &hash,
            *op,
            *attempt,
            store::Resume::Undo,
        ),
        Action::DismissWorktreeOp { op, attempt } => {
            let result = dismiss(shared, &running, action_id, &hash, *op, *attempt);
            drop(running);
            return ack(shared, conn, action_id, result);
        }
        Action::RemoveAnyway { op, attempt } => resume(
            shared,
            &running,
            action_id,
            &hash,
            *op,
            *attempt,
            store::Resume::RemoveAnyway,
        ),
        Action::RetryWorktreeOp { op, attempt } => resume(
            shared,
            &running,
            action_id,
            &hash,
            *op,
            *attempt,
            store::Resume::Retry,
        ),
        Action::ContinueWorktreeOp { op, attempt } => resume(
            shared,
            &running,
            action_id,
            &hash,
            *op,
            *attempt,
            store::Resume::Continue,
        ),
        _ => {
            // Planning runs git, so it runs without the map locked.
            drop(running);
            let planned = plan(shared, action_id, &hash, action, own);
            running = shared.worktree_ops.runs.lock().unwrap();
            // The same action, sent again meanwhile, may have started.
            match join(&mut running, conn, action_id, &hash) {
                Joined::Yes => return,
                Joined::Mismatch => {
                    drop(running);
                    return ack(
                        shared,
                        conn,
                        action_id,
                        rejected(Rejection::PayloadMismatch {}),
                    );
                }
                Joined::No => {}
            }
            match planned {
                Ok(Planned::Op(profile, op, asked)) => {
                    namer_asked = asked;
                    admit(shared, &running, *op, &profile)
                }
                Ok(Planned::Reopen {
                    path,
                    working_dir,
                    owner,
                    request,
                    harness,
                }) => Err(reopen_admitted(
                    shared,
                    &running,
                    action_id,
                    &hash,
                    Reopened {
                        path: &path,
                        working_dir: &working_dir,
                        planned: &owner,
                        prompt: request
                            .first()
                            .map(|(text, attachments)| (text, attachments, request.from)),
                        harness,
                        model: request.model.as_deref(),
                        effort: request.effort.as_deref(),
                        mode: request.mode,
                    },
                )),
                // An operation the same action started may have ended
                // since, its receipt stored before it left the map.
                Err(result) => Err(command::receipt(&shared.db(), action_id, &hash)
                    .ok()
                    .flatten()
                    .unwrap_or(result)),
            }
        }
    };
    let op = match started {
        Ok(op) => op,
        Err(result) => {
            drop(running);
            return ack(shared, conn, action_id, result);
        }
    };
    launch(shared, running, op, vec![conn.clone()], namer_asked);
}

/// Runs `op`, recorded as running, on threads of its own, answering
/// `conns` when it ends. `running` is the map its admission locked.
fn launch(
    shared: &Arc<Shared>,
    mut running: MutexGuard<'_, HashMap<ActionId, Waiters>>,
    op: Op,
    conns: Vec<Reply>,
    namer_asked: Option<Namer>,
) {
    let progress = Progress::new(op.row(op.from, WorktreeOpState::Running {}));
    let stop = Stop::new();
    running.insert(
        op.id,
        Waiters {
            action: op.action,
            hash: op.hash.clone(),
            conns,
            stop: stop.clone(),
            progress: progress.clone(),
        },
    );
    drop(running);
    publish(shared, op.id, Some(progress.row()));
    held_changed(shared, op.session);
    let namer = namer_asked.or_else(|| namer(shared, &op));
    let op = Arc::new(op);
    let (thread_shared, thread_op, thread_stop, thread_progress, thread_namer) = (
        shared.clone(),
        op.clone(),
        stop.clone(),
        progress.clone(),
        namer.clone(),
    );
    let spawned = thread::Builder::new()
        .name("chasmd-worktree".into())
        .spawn(move || {
            run(
                &thread_shared,
                &thread_op,
                &thread_stop,
                &thread_progress,
                thread_namer,
            )
        });
    if let Err(e) = spawned {
        // Run here rather than leave it admitted with nothing running it.
        eprintln!("chasmd: cannot start a worktree operation's thread: {e}");
        return run(shared, &op, &stop, &progress, namer);
    }
    let thread_shared = shared.clone();
    let _ = thread::Builder::new()
        .name("chasmd-worktree-log".into())
        .spawn(move || progress.publish_until_done(&thread_shared));
}

enum Joined {
    No,
    Yes,
    Mismatch,
}

/// Adds `conn` to the waiters of the run `action_id` started, if one is
/// going.
fn join(
    running: &mut HashMap<ActionId, Waiters>,
    conn: &Reply,
    action_id: ActionId,
    hash: &[u8],
) -> Joined {
    let Some(waiters) = running.values_mut().find(|w| w.action == action_id) else {
        return Joined::No;
    };
    if waiters.hash != hash {
        return Joined::Mismatch;
    }
    // A client sends a pending action again on each connection.
    waiters.conns.retain(|c| !c.gone(conn));
    waiters.conns.push(conn.clone());
    Joined::Yes
}

/// Whether a run, rebase, merge or unlock holds the worktree at `path`.
fn busy(shared: &Shared, running: &HashMap<ActionId, Waiters>, path: &Path) -> bool {
    let held = shared.worktree_ops.held.lock().unwrap();
    running
        .values()
        .any(|w| Path::new(&w.progress.row().path) == path)
        || held.values().flatten().any(|held| held.path == path)
}

/// Whether a rebase, merge or unlock works on, in or above the worktree
/// at `dir`.
fn held_over(ops: &Running, dir: &Path) -> bool {
    let held = ops.held.lock().unwrap();
    held.values()
        .flatten()
        .any(|held| held.path.starts_with(dir) || dir.starts_with(&held.path))
}

/// Whether a rebase, merge or unlock rewrites the branch of the worktree
/// that `dir`, where a session's turn would start, is in. These are the
/// sessions whose running turns count as at work in it (`agent_at_work`): a
/// session in a directory that holds the worktree, such as home, doesn't
/// count. A merge's target checkout doesn't count either: a turn running
/// there doesn't stop the merge, and its files change only as the merge
/// fast-forwards it.
pub(crate) fn landing_in(shared: &Shared, dir: &Path) -> bool {
    let dir = chasm_core::os::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
    let held = shared.worktree_ops.held.lock().unwrap();
    held.values()
        .flatten()
        .any(|held| matches!(held.role, CheckoutRole::Source) && dir.starts_with(&held.path))
}

/// Queues `result` as `conn`'s `Ack` and waits until it is queued.
fn ack(shared: &Shared, conn: &Reply, action_id: ActionId, result: ActResult) {
    let conn = match conn {
        Reply::Conn(conn) => conn,
        Reply::Internal(tx) => {
            let _ = tx.send(result);
            return;
        }
    };
    let (done, queued) = mpsc::channel();
    shared.publish(GlobalMsg::Ack(Ack {
        conn: conn.clone(),
        msg: ServerMsg::Ack { action_id, result },
        done,
        disposition: None,
    }));
    let _ = queued.recv();
}

/// In a transaction: the receipt `action_id` already has, or a
/// `PayloadMismatch` if a run holds its ID, or the rejection while chasmd
/// takes no actions.
fn decided(
    tx: &Connection,
    shared: &Shared,
    action_id: ActionId,
    hash: &[u8],
) -> Result<(), ActResult> {
    if let Some(result) = command::receipt(tx, action_id, hash).map_err(internal)? {
        return Err(result);
    }
    if let Some(stored) = pending(tx, action_id).map_err(internal)? {
        // Its run ended but its result couldn't be stored; a restart
        // concludes it.
        return Err(if stored == hash {
            internal("the operation's result isn't stored yet")
        } else {
            rejected(Rejection::PayloadMismatch {})
        });
    }
    if let Some(reason) = shared.state().rejection() {
        return Err(rejected(reason));
    }
    Ok(())
}

/// Stores `result` as `action_id`'s receipt and returns it.
fn store_rejection(
    shared: &Shared,
    action_id: ActionId,
    hash: &[u8],
    result: ActResult,
) -> ActResult {
    let stored = (|| {
        let mut db = shared.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored = store_unless_decided(&tx, action_id, hash, result)?;
        tx.commit()?;
        Ok(stored)
    })();
    stored.unwrap_or_else(|e: rusqlite::Error| internal(e))
}

/// Stores `result` as `action_id`'s receipt in `tx` and returns it, unless
/// the action has one, or started an operation that runs or waits to store
/// its own: a client sending the action again plans it while that runs,
/// and may fail to because of what it did.
fn store_unless_decided(
    tx: &Connection,
    action_id: ActionId,
    hash: &[u8],
    result: ActResult,
) -> rusqlite::Result<ActResult> {
    if let Some(earlier) = command::receipt(tx, action_id, hash)? {
        return Ok(earlier);
    }
    if pending(tx, action_id)?.is_none() {
        command::store_receipt(tx, action_id, hash, &result)?;
    }
    Ok(result)
}

fn plan_failure(message: impl Into<String>) -> ActResult {
    rejected(Rejection::WorktreeFailed(WorktreeFailure {
        stage: WorktreeStage::Plan,
        message: message.into(),
        exit_code: None,
        output: String::new(),
        truncated: false,
    }))
}

/// git as chasmd runs it for itself: [`tools_for`] the implicit profile,
/// or, once profiles are configured, with no profile's accounts or
/// credentials, as git needs none.
pub(crate) fn tools(shared: &Shared) -> Result<Tools, String> {
    let bare = shared.settings.config().profiles.is_some();
    tools_with(&Profile::implicit(), bare).map(|tools| shared.leased(tools))
}

/// git, `gh` and worktree hooks as chasmd runs them for a project of
/// `profile`, with its child's environment and `XDG_CONFIG_HOME`.
/// Its git that writes worktrees' files holds `shared`'s lease.
pub(crate) fn tools_for(shared: &Shared, profile: &Profile) -> Result<Tools, String> {
    profile_tools(profile).map(|tools| shared.leased(tools))
}

/// [`tools_for`] without the lease, for reading only.
pub(crate) fn profile_tools(profile: &Profile) -> Result<Tools, String> {
    tools_with(profile, false)
}

fn tools_with(profile: &Profile, bare: bool) -> Result<Tools, String> {
    let env = child_env(profile, None, std::env::vars_os(), |key| {
        !bare && shell_inherits(key)
    })?;
    let own = env.contains_key(XDG_CONFIG_HOME);
    let mut env: Vec<_> = env.into_iter().map(|(k, v)| (k.into(), v.into())).collect();
    if let Some(dir) = std::env::var_os(XDG_CONFIG_HOME).filter(|_| !own) {
        env.push((XDG_CONFIG_HOME.into(), dir));
    }
    Ok(Tools {
        git: "git".into(),
        env,
        lease: None,
        worktree: Default::default(),
    })
}

const XDG_CONFIG_HOME: &str = "XDG_CONFIG_HOME";

/// Has the catalog read the project's worktrees again and waits until
/// their rows are queued for the global actor. `None` if the catalog
/// didn't answer in time.
pub(crate) fn refresh(shared: &Shared, root: &Path) -> Option<Loaded> {
    let (done, loaded) = mpsc::channel();
    reload(shared, root, Load::waited(root, done), loaded)
}

/// [`refresh`], for an explicit open: a directory in no repository is
/// registered as a folder project, the home directory as Home.
pub(crate) fn open(shared: &Shared, path: &Path) -> Option<Loaded> {
    let (done, loaded) = mpsc::channel();
    reload(shared, path, Load::opened(path, done), loaded)
}

fn reload(
    shared: &Shared,
    root: &Path,
    load: Load,
    loaded: mpsc::Receiver<Loaded>,
) -> Option<Loaded> {
    // What was measured of them may have changed too.
    crate::cleanup::forget_sizes(shared, root);
    shared.load(load);
    let loaded = loaded.recv_timeout(REFRESH_TIMEOUT).ok();
    if let Some(Ok((row, _))) = &loaded {
        crate::cleanup::forget_sizes(shared, Path::new(&row.root));
    }
    loaded
}

/// The branches of the project at `root` a removal never deletes, each
/// with why: its remote's default branch and the bases of its worktrees'
/// open pull requests.
fn protected(
    shared: &Shared,
    tools: &Tools,
    project: &ProjectId,
    root: &Path,
) -> Vec<(String, String)> {
    let unknown = |why: &str| vec![(remove::ANY_BRANCH.to_owned(), why.to_owned())];
    let Ok(refs) = chasm_catalog::github::Refs::read(
        tools,
        shared.settings.hosts(),
        root,
        Duration::from_secs(5),
    ) else {
        return unknown("the repository's default branch couldn't be read");
    };
    let mut protected: Vec<(String, String)> = (refs.remote_defaults())
        .chain(["main", "master"])
        .map(|b| (b.to_owned(), "it is a default branch".to_owned()))
        .collect();
    let bases =
        shared.with_db(|db| Ok::<_, rusqlite::Error>(crate::publish::pr::open_bases(db, project)));
    let Ok(bases) = bases else {
        return unknown("the open pull requests' bases couldn't be read");
    };
    for (branch, number) in bases {
        protected.push((branch, format!("it is the base of open PR #{number}")));
    }
    protected
}
