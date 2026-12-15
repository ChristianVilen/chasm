//! Worktree operations: `CreateWorktree`, `RestoreWorktree` and
//! `RemoveWorktree`, run by [`chasm_worktree`] as plans of steps on a
//! thread each, so neither the actors nor the connection's later actions
//! wait for their hooks.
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
//! A create with an agent makes its session as soon as the checkout
//! exists, before files and hooks: one transaction writes the session, its
//! tab, its first prompt and the row's `session_id`. While the row is
//! there the session [`holds`]: the scheduler starts no run for its
//! prompts. A create without a branch name has its branch named by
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
//! asked to start in the worktree once it is made. A create that succeeds
//! lays out its session's tab as the config's `panes` say, in the same
//! transaction, and its session's prompts go.
//!
//! A running row found when chasmd starts belongs to an operation it
//! stopped during: what its hooks left running is stopped, and the row is
//! interrupted at its step, for `RetryWorktreeOp`; a removal starts again
//! with its check against the inspection the user saw.
//!
//! `UnlockWorktree`, `RebaseWorktree` and `MergeWorktree` keep no stored row:
//! [`land`] runs them, with their receipts kept as any detached action's,
//! and while one runs it holds the checkouts it works in, a merge its
//! base's too, so no operation, rebase, merge or unlock starts there.
//! Merges into one branch take turns. A CLI waiter releases its source
//! until its turn and leaves the queue if its connection closes. Only
//! the running merge publishes its source and target on the Index.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chasm_catalog::{Catalog, Project, Tools};
use chasm_model::{ActionId, Attachment, Harness, SessionId, TerminalId};
use chasm_protocol::{
    ActResult, Action, BusyReason, Created, FetchBody, FetchError, FetchReq, OpenPullRequest,
    ProjectId, Rejection, RemovalPolicy, RemovalReason, RemovedBranch, RemovedWorktree, SendMode,
    ServerMsg, WorktreeAgentState, WorktreeFailure, WorktreeInspection, WorktreeOpKind,
    WorktreeOpRow, WorktreeOpState, WorktreeStage,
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
const REFRESH_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a running operation's new output is published.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(250);
/// The most lines, and bytes of them, an operation's row keeps.
const LOG_LINES: usize = 200;
const LOG_BYTES: usize = 32 * 1024;
/// How long a hook left by a previous chasmd has to stop after `TERM`.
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
    /// The front of each queue owns the target, even between releasing
    /// the previous merge's checkouts and acquiring the next pair.
    merges: Mutex<HashMap<MergeTarget, VecDeque<ActionId>>>,
    merge_changed: Condvar,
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
        // can't miss its disconnect just before going to sleep.
        let _queues = self.merges.lock().unwrap();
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
    namer: Mutex<Option<Arc<NamingState>>>,
}

impl Stop {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            flag: AtomicBool::new(false),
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
        let state = {
            let namer = self.namer.lock().unwrap_or_else(|e| e.into_inner());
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
    /// The inspection a removal is checked against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<RemoveToken>,
    /// What a removal may remove.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    policy: Option<Policy>,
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
    Manual {
        allow_processes: bool,
    },
    Cleanup {},
    /// When the pull request of the merge-removal intent `intent` merged:
    /// any hold refuses it, as do an open terminal and an app showing the
    /// worktree ([`crate::merge_removal::admit`]).
    OnMerge {
        intent: i64,
    },
}

impl Policy {
    /// Why a removal by this policy happens, as its snapshot records it.
    fn reason(self) -> &'static str {
        match self {
            Policy::Manual { .. } => "manual",
            Policy::Cleanup {} => "cleanup",
            Policy::OnMerge { .. } => "merged",
        }
    }
}

impl From<RemovalPolicy> for Policy {
    fn from(policy: RemovalPolicy) -> Self {
        match policy {
            RemovalPolicy::Manual { allow_processes } => Policy::Manual { allow_processes },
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
}

impl Op {
    fn root(&self) -> &Path {
        match &self.plan {
            Plan::Create(p) => &p.main_root,
            Plan::Remove(p) => &p.main_root,
        }
    }

    /// The worktree it creates or removes.
    fn path(&self) -> &Path {
        match &self.plan {
            Plan::Create(p) => &p.path,
            Plan::Remove(p) => &p.path,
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
            session: self.session,
            can_continue,
            log: Vec::new(),
            log_truncated: false,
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
        let mut row = st.row.clone();
        row.log = st.log.iter().cloned().collect();
        publish(shared, row.id, Some(row));
    }

    /// Publishes the row whenever lines arrived, at most every
    /// [`PUBLISH_INTERVAL`], until [`Self::finish`].
    fn publish_until_done(&self, shared: &Shared) {
        let mut st = self.state.lock().unwrap();
        while !st.done {
            if st.dirty {
                st.dirty = false;
                let mut row = st.row.clone();
                row.log = st.log.iter().cloned().collect();
                publish(shared, row.id, Some(row));
            }
            st = self.wake.wait_timeout(st, PUBLISH_INTERVAL).unwrap().0;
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

/// Handles a worktree action from `conn`: answers it now when it is
/// decided or rejected, or starts a run, or joins it to the same run
/// already going. Returns without waiting for the run, for GitHub or for
/// a branch's name: a pull request is looked up, and a create without a
/// name planned, on a thread of its own.
pub fn act(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, action: &Action) {
    let conn = &Reply::Conn(conn.clone());
    if matches!(action, Action::CreateWorktree { pr: Some(_), .. }) || named_on_plan(action) {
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
        Some(intent),
    );
    rx
}

/// Runs `action`; a removal with `on_merge` is chasmd's own removal on merge
/// of that merge-removal intent.
fn act_now(
    shared: &Arc<Shared>,
    conn: &Reply,
    action_id: ActionId,
    action: &Action,
    on_merge: Option<i64>,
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
        Action::StopWorktreeOp { op, attempt } => {
            let result = stop(shared, &running, action_id, &hash, *op, *attempt);
            drop(running);
            return ack(shared, conn, action_id, result);
        }
        Action::DismissWorktreeOp { op, attempt } => {
            let result = dismiss(shared, &running, action_id, &hash, *op, *attempt);
            drop(running);
            return ack(shared, conn, action_id, result);
        }
        Action::RetryWorktreeOp { op, attempt } => {
            resume(shared, &running, action_id, &hash, *op, *attempt, false)
        }
        Action::ContinueWorktreeOp { op, attempt } => {
            resume(shared, &running, action_id, &hash, *op, *attempt, true)
        }
        _ => {
            // Planning runs git, so it runs without the map locked.
            drop(running);
            let planned = plan(shared, action_id, &hash, action, on_merge);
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
    let progress = Progress::new(op.row(op.from, WorktreeOpState::Running {}));
    let stop = Stop::new();
    running.insert(
        op.id,
        Waiters {
            action: op.action,
            hash: op.hash.clone(),
            conns: vec![conn.clone()],
            stop: stop.clone(),
            progress: progress.clone(),
        },
    );
    drop(running);
    publish(shared, op.id, Some(progress.row()));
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
/// sessions whose running turns the operation refuses (`agents_busy`): a
/// session in a directory that holds the worktree, such as home, doesn't
/// count. A merge's target checkout doesn't count either: a turn running
/// there doesn't stop the merge, and its files change only as the merge
/// fast-forwards it.
pub(crate) fn landing_in(shared: &Shared, dir: &Path) -> bool {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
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

/// What an action that starts comes to.
enum Planned {
    /// An operation planned in a profile, by ID, and the branch's name
    /// asked for if a temporary branch waits for it.
    Op(String, Box<Op>, Option<Namer>),
    /// A pull request's worktree is there already; an agent for the
    /// request's first prompt starts in `working_dir`.
    Reopen {
        path: PathBuf,
        working_dir: PathBuf,
        owner: Box<Owner>,
        request: Box<Request>,
        harness: Harness,
    },
}

/// The project a reopened worktree is of, and the profile its plan was
/// made in.
struct Owner {
    project: ProjectId,
    profile: crate::profile::Profile,
}

/// Whether `project` is in profile `profile`.
fn still_in(db: &Connection, project: &ProjectId, profile: &str) -> rusqlite::Result<bool> {
    let id: Option<Option<String>> = db
        .query_row(
            "SELECT profile_id FROM projects WHERE project_id = ?1",
            [&project.0],
            |r| r.get(0),
        )
        .optional()?;
    Ok(id.flatten().as_deref() == Some(profile))
}

/// Plans a new operation, or returns the action's result.
fn plan(
    shared: &Shared,
    action_id: ActionId,
    hash: &[u8],
    action: &Action,
    on_merge: Option<i64>,
) -> Result<Planned, ActResult> {
    let (project_id, kind) = match action {
        Action::CreateWorktree { project, .. } => (project, WorktreeOpKind::Create),
        Action::RecreateWorktree { worktree, .. } => (&worktree.project, WorktreeOpKind::Create),
        Action::RestoreWorktree { project, .. } => (project, WorktreeOpKind::Restore),
        Action::RemoveWorktree { worktree, .. } => (&worktree.project, WorktreeOpKind::Remove),
        _ => unreachable!("only operations that start are admitted"),
    };
    {
        let db = shared.db();
        decided(&db, shared, action_id, hash)?;
    }
    let fail = |message: String| store_rejection(shared, action_id, hash, plan_failure(message));
    // A folder project's says worktrees need git.
    let Some(project) = project_of(shared, project_id).map_err(fail)? else {
        return Err(store_rejection(
            shared,
            action_id,
            hash,
            rejected(Rejection::NotFound {}),
        ));
    };
    // One profile for the whole plan; admission checks the project is
    // still in it.
    let profile = crate::profile::of_project(shared, project_id).map_err(fail)?;
    let tools = tools_for(shared, &profile).map_err(fail)?;
    let mut request = Request::default();
    let mut namer_asked = None;
    let plan = match action {
        Action::CreateWorktree {
            name,
            base,
            pr,
            prompt,
            attachments,
            agent,
            harness,
            from,
            model,
            effort,
            ..
        } => {
            if let Some(model) = model {
                harness.check_model(model).map_err(&fail)?;
            }
            if let Some(effort) = effort {
                harness.check_effort(effort).map_err(&fail)?;
            }
            // By the models its agent listed in the project, if it did:
            // `chasm agent new` asks for them first.
            if (model.is_some() || effort.is_some()) && harness.caps().reported_models {
                let listed = (shared.engine().slash()).models(*harness, &project.root, &profile);
                let default = (model.is_none() && effort.is_some())
                    .then(|| {
                        crate::harness::defaults::of_session(
                            &profile,
                            *harness,
                            &project.root,
                            None,
                            None,
                        )
                        .model
                    })
                    .flatten();
                let default = default.as_ref().map(|d| d.value());
                harness
                    .check_listed(&listed, model.as_deref(), effort.as_deref(), default)
                    .map_err(&fail)?;
            }
            let prompt = prompt.clone().filter(|p| !p.trim().is_empty());
            let first = prompt.is_some() || !attachments.is_empty();
            if (model.is_some() || effort.is_some()) && !*agent && !first {
                return Err(fail("a model or effort needs an agent".into()));
            }
            request.model = model.clone();
            request.effort = effort.clone();
            // Only a worktree with an agent needs its harness to start.
            if *agent || first {
                let driver = crate::harness::startable(*harness, &profile).map_err(|reason| {
                    store_rejection(shared, action_id, hash, rejected(Rejection::from(reason)))
                })?;
                crate::attach::check(&shared.paths, attachments).map_err(|reason| {
                    store_rejection(
                        shared,
                        action_id,
                        hash,
                        rejected(Rejection::BadAttachment { reason }),
                    )
                })?;
                if first
                    && !crate::harness::prompt_fits(
                        driver,
                        action_id,
                        &crate::attach::content(
                            &shared.paths,
                            prompt.as_deref().unwrap_or_default(),
                            attachments,
                        ),
                        MAX_WRITE,
                        &profile.harness_env(),
                    )
                {
                    return Err(internal(format!(
                        "the prompt is over the {MAX_WRITE}-byte limit"
                    )));
                }
            }
            request.harness = Some(*harness);
            if let Some(selector) = pr {
                if !name.trim().is_empty() || base.is_some() {
                    return Err(fail(
                        "a pull request's worktree takes no branch name or base".into(),
                    ));
                }
                request.agent = *agent || first;
                request.prompt = prompt;
                request.attachments = attachments.clone();
                request.from = *from;
                let pull = pull_request(&tools, shared.settings.hosts(), &project, selector)
                    .map_err(fail)?;
                match chasm_worktree::pr::plan(&tools, shared.settings.hosts(), &project, &pull)
                    .map_err(fail)?
                {
                    PrPlan::Create(plan) => Plan::Create(plan),
                    PrPlan::Existing {
                        path, working_dir, ..
                    } => {
                        // The Index lists it, so an agent there gets a tab.
                        refresh(shared, &project.root);
                        return Ok(Planned::Reopen {
                            path,
                            working_dir,
                            owner: Box::new(Owner {
                                project: project_id.clone(),
                                profile,
                            }),
                            request: Box::new(request),
                            harness: *harness,
                        });
                    }
                }
            } else {
                let name = name.trim();
                if name.is_empty() && !first {
                    return Err(fail(
                        "name the branch, or give a first prompt to name it from".into(),
                    ));
                }
                request.agent = *agent || first;
                request.prompt = prompt;
                request.attachments = attachments.clone();
                request.from = *from;
                let mut generated = None;
                if name.is_empty()
                    && let Some(prompt) = &request.prompt
                {
                    match name_first(shared, action_id, &profile, prompt) {
                        Named::Stopped => {
                            return Err(store_rejection(
                                shared,
                                action_id,
                                hash,
                                rejected(Rejection::WorktreeFailed(WorktreeFailure {
                                    stage: WorktreeStage::Stopped,
                                    message: "naming the worktree was stopped".into(),
                                    exit_code: None,
                                    output: String::new(),
                                    truncated: false,
                                })),
                            ));
                        }
                        Named::Name(name) => {
                            // Keep the answered name in case planning rejects it (for example
                            // if it looks temporary) and keeps Step::Name, so the model is
                            // never asked twice for the same attempt.
                            namer_asked = Some(Namer::Ready(Ok(name.clone())));
                            generated = Some(name);
                        }
                        Named::Later(asked) => namer_asked = Some(asked),
                    }
                }
                let req = CreateRequest {
                    branch: (!name.is_empty()).then_some(name),
                    generated: generated.as_deref(),
                    base: base.as_deref().map(str::trim).filter(|b| !b.is_empty()),
                    start: None,
                };
                Plan::Create(Box::new(
                    create::plan(&tools, &project, &req).map_err(fail)?,
                ))
            }
        }
        Action::RecreateWorktree { worktree, branch } => {
            let known: bool = shared.db().query_row(
                "SELECT EXISTS(SELECT 1 FROM checkout_history WHERE project_id=?1 AND path=?2 AND branch=?3)",
                params![project_id.0, worktree.path, branch], |r| r.get(0)
            ).map_err(|e| fail(e.to_string()))?;
            if !known {
                return Err(fail("the recorded checkout has changed".into()));
            }
            Plan::Create(Box::new(
                create::recreate(&tools, &project, Path::new(&worktree.path), branch)
                    .map_err(fail)?,
            ))
        }
        Action::RestoreWorktree { snapshot, .. } => {
            let found =
                chasm_worktree::snapshot::find(&tools, &project.root, snapshot).map_err(fail)?;
            Plan::Create(Box::new(
                chasm_worktree::snapshot::restore_plan(&tools, &project, &found).map_err(fail)?,
            ))
        }
        Action::RemoveWorktree {
            worktree,
            token,
            delete_branch,
            policy,
        } => {
            let token = RemoveToken::decode(token).map_err(fail)?;
            let mut plan =
                remove::plan(&tools, &project, Path::new(&worktree.path), *delete_branch)
                    .map_err(fail)?;
            let policy = match on_merge {
                Some(intent) => Policy::OnMerge { intent },
                None => Policy::from(*policy),
            };
            // No one looks at it again before it goes.
            plan.complete_scan = matches!(policy, Policy::Cleanup {} | Policy::OnMerge { .. });
            if plan.path != token.git.path {
                return Err(fail(format!(
                    "the token is of {}, not {}",
                    token.git.path.display(),
                    plan.path.display()
                )));
            }
            request.token = Some(token);
            request.policy = Some(policy);
            Plan::Remove(Box::new(plan))
        }
        _ => unreachable!(),
    };
    // A plan that kept its temporary name renames it with the answer.
    let renames = matches!(&plan, Plan::Create(p) if p.steps.contains(&chasm_worktree::Step::Name));
    Ok(Planned::Op(
        profile.id,
        Box::new(Op {
            id: action_id,
            kind,
            project: project_id.clone(),
            plan,
            request,
            action: action_id,
            hash: hash.to_vec(),
            from: 0,
            started_ms: now_ms(),
            session: None,
        }),
        namer_asked.filter(|_| renames),
    ))
}

/// Whether `action` is a create whose branch is named from its prompt
/// while it is planned.
fn named_on_plan(action: &Action) -> bool {
    matches!(
        action,
        Action::CreateWorktree { name, pr: None, prompt: Some(prompt), .. }
            if name.trim().is_empty() && !prompt.trim().is_empty()
    )
}

/// What naming a branch before planning it came to.
enum Named {
    /// `StopWorktreeOp` stopped it.
    Stopped,
    Name(String),
    /// No name in [`NAMING_WAIT`], or none could be found: the asking,
    /// still going or failed, for the naming step.
    Later(Namer),
}

/// Asks for a name for the branch of the create `action_id` from
/// `prompt`, and waits for it for at most [`NAMING_WAIT`] or until a
/// `StopWorktreeOp` for the action.
fn name_first(shared: &Shared, action_id: ActionId, profile: &Profile, prompt: &str) -> Named {
    let (prompt, dir, profile) = (
        prompt.to_owned(),
        shared.paths.data_dir.join("naming"),
        profile.clone(),
    );
    let titles = shared.settings.config().titles.clone();
    let namer = Namer::spawn(move || ask_name(profile, &titles, &prompt, &dir));
    wait_first(&shared.worktree_ops.naming, action_id, namer, NAMING_WAIT)
}

/// Waits up to `wait` for `namer`, registering a stop handle under `action_id`
/// in `naming` while waiting.
fn wait_first(
    naming: &Mutex<HashMap<ActionId, Arc<Stop>>>,
    action_id: ActionId,
    namer: Namer,
    wait: Duration,
) -> Named {
    if let Namer::Ready(res) = namer {
        return match res {
            Ok(name) => Named::Name(name),
            Err(e) => Named::Later(Namer::Ready(Err(e))),
        };
    }
    let stop = Stop::new();
    naming.lock().unwrap().insert(action_id, Arc::clone(&stop));
    let outcome = namer.wait_until(&stop, Instant::now() + wait);
    // Under the lock, so a stop that found the entry is seen here.
    let stopped = {
        let mut naming = naming.lock().unwrap();
        if naming
            .get(&action_id)
            .is_some_and(|s| Arc::ptr_eq(s, &stop))
        {
            naming.remove(&action_id);
        }
        stop.is_stopped()
    };
    if stopped {
        return Named::Stopped;
    }
    match outcome {
        WaitOutcome::Stopped => Named::Stopped,
        WaitOutcome::TimedOut => Named::Later(namer),
        WaitOutcome::Ready(Ok(name)) => Named::Name(name),
        WaitOutcome::Ready(Err(e)) => Named::Later(Namer::Ready(Err(e))),
    }
}

/// Whether an operation, rebase, merge or unlock runs on the worktree at
/// `dir`, one in it, or one above it: a rewind or undo doesn't put files
/// back there meanwhile.
pub(crate) fn running_in(ops: &Running, db: &Connection, dir: &Path) -> rusqlite::Result<bool> {
    if held_over(ops, dir) {
        return Ok(true);
    }
    let mut stmt = db.prepare_cached(
        "SELECT path FROM worktree_ops WHERE state = 'running' AND path IS NOT NULL",
    )?;
    let paths = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(paths
        .iter()
        .map(Path::new)
        .any(|path| path.starts_with(dir) || dir.starts_with(path)))
}

/// Whether a running operation other than `except`, or a rebase, merge
/// or unlock, is on, in or above the worktree at `path`, a setup holding
/// a session keeps it, or a rewind or undo puts files back there.
pub(crate) fn op_holds(
    ops: &Running,
    db: &Connection,
    path: &Path,
    except: Option<ActionId>,
) -> rusqlite::Result<bool> {
    if held_over(ops, path) {
        return Ok(true);
    }
    let mut stmt = db.prepare_cached(
        "SELECT op_id, path FROM worktree_ops WHERE state = 'running' AND path IS NOT NULL",
    )?;
    let running = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let except = except.map(|id| id.to_string());
    let overlaps = running.iter().any(|(id, p)| {
        let p = Path::new(p);
        except.as_ref() != Some(id) && (p.starts_with(path) || path.starts_with(p))
    });
    Ok(overlaps || held(db, path)? || crate::rewind::stepping_in(db, path)?)
}

/// Whether a setup that holds a session, unfinished, keeps the worktree
/// at `path` until it ends.
fn held(db: &Connection, path: &Path) -> rusqlite::Result<bool> {
    let mut stmt = db.prepare("SELECT op_id FROM worktree_ops WHERE session_id IS NOT NULL")?;
    let ids: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids.iter().filter_map(|id| id.parse::<ActionId>().ok()) {
        if let Some(Ok(stored)) = read_op(db, id)?
            && stored.op.path() == path
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Records a planned operation as running, unless another run holds its
/// worktree.
fn admit(
    shared: &Shared,
    running: &HashMap<ActionId, Waiters>,
    op: Op,
    profile: &str,
) -> Result<Op, ActResult> {
    let (action_id, hash, kind) = (op.id, op.hash.clone(), op.kind);
    let hash = hash.as_slice();
    let held =
        op.kind == WorktreeOpKind::Remove && held(&shared.db(), op.path()).map_err(internal)?;
    if held || busy(shared, running, op.path()) {
        return Err(store_rejection(
            shared,
            action_id,
            hash,
            rejected(Rejection::WorktreeBusy {}),
        ));
    }
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(internal)?;
    decided(&tx, shared, action_id, hash)?;
    // A rewind or undo putting files back there: a setup hook would
    // write between its copy of the files and its restore.
    if crate::rewind::stepping_in(&tx, op.path()).map_err(internal)? {
        let result = rejected(Rejection::WorktreeBusy {});
        command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
        tx.commit().map_err(internal)?;
        return Err(result);
    }
    // Planned in a profile the project moved out of since: its steps
    // would run in another.
    if !still_in(&tx, &op.project, profile).map_err(internal)? {
        let result = plan_failure("the project moved to another profile; try again");
        command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
        tx.commit().map_err(internal)?;
        return Err(result);
    }
    tx.execute(
        "INSERT INTO worktree_ops (op_id, kind, project_id, state, plan, request, step, \
         pending_action, pending_hash, started_at, updated_at, path, attempt) \
         VALUES (?1, ?2, ?3, 'running', ?4, ?5, 0, ?1, ?6, ?7, ?7, ?8, ?1)",
        params![
            action_id.to_string(),
            kind_name(kind),
            op.project.0,
            serde_json::to_string(&op.plan).expect("a plan encodes"),
            serde_json::to_string(&op.request).expect("a request encodes"),
            hash,
            op.started_ms,
            op.path().to_string_lossy()
        ],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(op)
}

fn kind_name(kind: WorktreeOpKind) -> &'static str {
    match kind {
        WorktreeOpKind::Create => "create",
        WorktreeOpKind::Restore => "restore",
        WorktreeOpKind::Remove => "remove",
    }
}

fn kind_of(name: &str) -> Option<WorktreeOpKind> {
    Some(match name {
        "create" => WorktreeOpKind::Create,
        "restore" => WorktreeOpKind::Restore,
        "remove" => WorktreeOpKind::Remove,
        _ => return None,
    })
}

/// The project `id` names, as git finds it at its root now.
pub(crate) fn project_of(shared: &Shared, id: &ProjectId) -> Result<Option<Project>, String> {
    Ok(catalog_of(shared, id, None)?.map(|c| c.project))
}

/// The catalog of project `id`, checked to be still the repository it was
/// registered as, its git stopped at `deadline` if given. A folder
/// project has none: that is an error saying worktrees need git.
pub(crate) fn catalog_of(
    shared: &Shared,
    id: &ProjectId,
    deadline: Option<std::time::Instant>,
) -> Result<Option<Catalog>, String> {
    let row: Option<(String, Option<String>, String, String)> = shared
        .with_db(|db| {
            db.query_row(
                "SELECT root, common_git_dir, name, kind FROM projects WHERE project_id = ?1",
                [&id.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
        })
        .map_err(|e| e.to_string())?;
    let Some((root, git_dir, name, kind)) = row else {
        return Ok(None);
    };
    let Some(git_dir) = git_dir else {
        return Err(crate::folder::no_git(&name, crate::folder::kind_of(&kind)));
    };
    let tools = tools(shared)?;
    let catalog =
        Catalog::load_by(&tools, Path::new(&root), deadline).map_err(|e| e.to_string())?;
    if catalog.project.git_dir != Path::new(&git_dir) {
        return Err(format!(
            "{root} is no longer in the project's repository {git_dir}"
        ));
    }
    Ok(Some(catalog))
}

/// A stored operation.
struct Stored {
    op: Op,
    state: String,
    step: usize,
    log: Vec<String>,
    log_truncated: bool,
    failure: Option<WorktreeFailure>,
}

fn read_op(db: &Connection, id: ActionId) -> rusqlite::Result<Option<Result<Stored, String>>> {
    db.query_row(
        "SELECT kind, project_id, state, plan, request, step, log, log_truncated, failure, \
         started_at, pending_action, pending_hash, session_id, attempt FROM worktree_ops \
         WHERE op_id = ?1",
        [id.to_string()],
        |r| {
            let kind: String = r.get(0)?;
            let plan: String = r.get(3)?;
            let request: String = r.get(4)?;
            let log: String = r.get(6)?;
            let failure: Option<String> = r.get(8)?;
            let pending: Option<String> = r.get(10)?;
            let hash: Option<Vec<u8>> = r.get(11)?;
            let session: Option<String> = r.get(12)?;
            let attempt: Option<String> = r.get(13)?;
            let parsed = (|| -> Result<Stored, String> {
                Ok(Stored {
                    op: Op {
                        id,
                        kind: kind_of(&kind).ok_or_else(|| format!("unknown kind {kind}"))?,
                        project: ProjectId(r.get(1).map_err(|e| e.to_string())?),
                        plan: serde_json::from_str(&plan).map_err(|e| e.to_string())?,
                        request: serde_json::from_str(&request).map_err(|e| e.to_string())?,
                        action: attempt
                            .or(pending)
                            .and_then(|p| p.parse().ok())
                            .unwrap_or(id),
                        hash: hash.unwrap_or_default(),
                        from: 0,
                        started_ms: r.get(9).map_err(|e| e.to_string())?,
                        session: session
                            .map(|s| s.parse().map_err(|_| format!("bad session {s}")))
                            .transpose()?,
                    },
                    state: r.get(2).map_err(|e| e.to_string())?,
                    step: r.get::<_, i64>(5).map_err(|e| e.to_string())? as usize,
                    log: serde_json::from_str(&log).unwrap_or_default(),
                    log_truncated: r.get(7).map_err(|e| e.to_string())?,
                    failure: failure.and_then(|f| serde_json::from_str(&f).ok()),
                })
            })();
            Ok(parsed)
        },
    )
    .optional()
}

impl Stored {
    fn row(&self) -> WorktreeOpRow {
        let state = match (self.state.as_str(), &self.failure) {
            ("failed", Some(failure)) => WorktreeOpState::Failed {
                failure: failure.clone(),
            },
            ("running", _) => WorktreeOpState::Running {},
            _ => WorktreeOpState::Interrupted {},
        };
        let mut row = self.op.row(self.step, state);
        row.log = self.log.clone();
        row.log_truncated = self.log_truncated;
        row
    }
}

/// The rows of every stored operation, for the Index topic.
pub(crate) fn rows(db: &Connection) -> rusqlite::Result<Vec<WorktreeOpRow>> {
    let ids: Vec<String> = db
        .prepare("SELECT op_id FROM worktree_ops ORDER BY started_at")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut rows = Vec::new();
    for id in ids {
        let Ok(id) = id.parse::<ActionId>() else {
            continue;
        };
        if let Some(Ok(stored)) = read_op(db, id)? {
            rows.push(stored.row());
        }
    }
    Ok(rows)
}

/// Whether a create may skip step `step`: copying files or a hook, not
/// making the worktree or restoring its files.
fn skippable(plan: &Plan, step: usize) -> bool {
    match plan {
        Plan::Create(p) => matches!(
            p.steps.get(step),
            Some(
                chasm_worktree::Step::Files
                    | chasm_worktree::Step::Hook { .. }
                    | chasm_worktree::Step::Name
            )
        ),
        Plan::Remove(_) => false,
    }
}

/// Starts a failed or interrupted operation again: from the step it
/// stopped at, or with `skip`, the one after. `attempt` is the run it
/// was shown.
fn resume(
    shared: &Shared,
    running: &HashMap<ActionId, Waiters>,
    action_id: ActionId,
    hash: &[u8],
    id: ActionId,
    attempt: ActionId,
    skip: bool,
) -> Result<Op, ActResult> {
    if let Some(waiters) = running.get(&id) {
        let reason = match waiters.action == attempt {
            true => Rejection::WorktreeBusy {},
            false => Rejection::AlreadyResolved {},
        };
        return Err(store_rejection(shared, action_id, hash, rejected(reason)));
    }
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(internal)?;
    decided(&tx, shared, action_id, hash)?;
    let stored = match read_op(&tx, id).map_err(internal)? {
        None => Err(rejected(Rejection::NotFound {})),
        Some(Err(e)) => Err(internal(format!(
            "worktree operation {id} is unreadable: {e}"
        ))),
        // Another run took the place of the one shown.
        Some(Ok(stored)) if stored.op.action != attempt => {
            Err(rejected(Rejection::AlreadyResolved {}))
        }
        Some(Ok(stored)) if stored.state == "running" => Err(rejected(Rejection::WorktreeBusy {})),
        Some(Ok(stored)) if busy(shared, running, stored.op.path()) => {
            Err(rejected(Rejection::WorktreeBusy {}))
        }
        // A rewind or undo putting files back there.
        Some(Ok(stored))
            if crate::rewind::stepping_in(&tx, stored.op.path()).map_err(internal)? =>
        {
            Err(rejected(Rejection::WorktreeBusy {}))
        }
        // Only a step after the worktree has its files may be skipped.
        Some(Ok(stored)) if skip && !skippable(&stored.op.plan, stored.step) => {
            Err(rejected(Rejection::Unsupported {}))
        }
        Some(Ok(stored)) => Ok(stored),
    };
    let stored = match stored {
        Ok(stored) => stored,
        Err(result) => {
            command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
            tx.commit().map_err(internal)?;
            return Err(result);
        }
    };
    let mut op = stored.op;
    // A user retrying a removal on merge asks for it: it is checked as
    // cleanup's.
    if let Some(Policy::OnMerge { .. }) = op.request.policy {
        op.request.policy = Some(Policy::Cleanup {});
    }
    op.action = action_id;
    op.hash = hash.to_vec();
    // What a removal's run took is told apart by when the run started.
    op.started_ms = now_ms();
    op.from = match &op.plan {
        // A removal checks the worktree against the token first.
        Plan::Remove(_) => 0,
        Plan::Create(p) => (stored.step + usize::from(skip)).min(p.steps.len()),
    };
    tx.execute(
        "UPDATE worktree_ops SET state = 'running', step = ?2, failure = NULL, \
         pending_action = ?3, pending_hash = ?4, attempt = ?3, started_at = ?5, updated_at = ?5 \
         WHERE op_id = ?1",
        params![
            id.to_string(),
            op.from as i64,
            action_id.to_string(),
            hash,
            op.started_ms
        ],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(op)
}

/// Stops run `attempt` of operation `id`, if it still runs.
fn stop(
    shared: &Shared,
    running: &HashMap<ActionId, Waiters>,
    action_id: ActionId,
    hash: &[u8],
    id: ActionId,
    attempt: ActionId,
) -> ActResult {
    if let Err(result) = decided(&shared.db(), shared, action_id, hash) {
        return result;
    }
    // A create waiting for its branch's name, before it has a row.
    if id == attempt
        && let Some(naming) = shared.worktree_ops.naming.lock().unwrap().get(&id).cloned()
    {
        naming.trigger();
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        return store_rejection(shared, action_id, hash, done);
    }
    // A run stays in the map a moment after its end is stored: the row
    // says whether it still runs.
    let runs = shared.with_db(|db| {
        db.query_row(
            "SELECT EXISTS (SELECT 1 FROM worktree_ops WHERE op_id = ?1 \
             AND state = 'running' AND attempt = ?2)",
            [id.to_string(), attempt.to_string()],
            |r| r.get::<_, bool>(0),
        )
    });
    let runs = match runs {
        Ok(runs) => runs,
        Err(e) => return internal(e),
    };
    let result = if let Some(waiters) = running.get(&id).filter(|w| runs && w.action == attempt) {
        waiters.stop.trigger();
        waiters
            .progress
            .update(shared, |row| row.state = WorktreeOpState::Stopping {});
        ActResult::Done {
            created: None,
            draft_rev: None,
        }
    } else {
        match shared.with_db(|db| read_op(db, id)) {
            Ok(Some(_)) => rejected(Rejection::AlreadyResolved {}),
            Ok(None) => rejected(Rejection::NotFound {}),
            Err(e) => return internal(e),
        }
    };
    store_rejection(shared, action_id, hash, result)
}

/// Forgets operation `id`, failed or interrupted in run `attempt`.
fn dismiss(
    shared: &Shared,
    running: &HashMap<ActionId, Waiters>,
    action_id: ActionId,
    hash: &[u8],
    id: ActionId,
    attempt: ActionId,
) -> ActResult {
    if let Some(waiters) = running.get(&id) {
        let reason = match waiters.action == attempt {
            true => Rejection::WorktreeBusy {},
            false => Rejection::AlreadyResolved {},
        };
        return store_rejection(shared, action_id, hash, rejected(reason));
    }
    let decided = (|| -> Result<ActResult, ActResult> {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(internal)?;
        decided(&tx, shared, action_id, hash)?;
        let state: Option<(String, bool, bool)> = tx
            .query_row(
                "SELECT state, session_id IS NOT NULL, attempt IS ?2 FROM worktree_ops \
                 WHERE op_id = ?1",
                [id.to_string(), attempt.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        let result = match state
            .as_ref()
            .map(|(s, held, shown)| (s.as_str(), *held, *shown))
        {
            None => rejected(Rejection::NotFound {}),
            // Another run took the place of the one shown.
            Some((_, _, false)) => rejected(Rejection::AlreadyResolved {}),
            Some(("running", _, _)) => rejected(Rejection::WorktreeBusy {}),
            // Its session's prompts wait on it: continuing past the failed
            // step lets them go, deliberately.
            Some((_, true, _)) => rejected(Rejection::Unsupported {}),
            Some(_) => {
                tx.execute(
                    "DELETE FROM worktree_ops WHERE op_id = ?1",
                    [id.to_string()],
                )
                .map_err(internal)?;
                ActResult::Done {
                    created: None,
                    draft_rev: None,
                }
            }
        };
        command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
        tx.commit().map_err(internal)?;
        Ok(result)
    })();
    let result = decided.unwrap_or_else(|r| r);
    if matches!(result, ActResult::Done { .. }) {
        publish(shared, id, None);
    }
    result
}

/// The payload hash of the action a run of an operation holds `action_id`
/// for, if one does.
pub(crate) fn pending(db: &Connection, action_id: ActionId) -> rusqlite::Result<Option<Vec<u8>>> {
    db.query_row(
        "SELECT pending_hash FROM worktree_ops WHERE pending_action = ?1",
        [action_id.to_string()],
        |r| r.get(0),
    )
    .optional()
}

/// git as chasmd runs it for itself: [`tools_for`] the implicit profile,
/// or, once profiles are configured, with no profile's accounts or
/// credentials, as git needs none.
pub(crate) fn tools(shared: &Shared) -> Result<Tools, String> {
    let bare = shared.settings.config().profiles.is_some();
    tools_with(&Profile::implicit(), bare).map(|tools| shared.leased(tools))
}

/// git, `gh` and worktree hooks as chasmd runs them for a project of
/// `profile`, with its child's environment and `XDG_CONFIG_HOME`, where
/// the global workmux configuration may be.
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
    })
}

const XDG_CONFIG_HOME: &str = "XDG_CONFIG_HOME";

/// How an operation's run ended.
enum Outcome {
    Created {
        path: PathBuf,
        /// The session made in it once it existed.
        session: Option<SessionId>,
    },
    Removed(Box<remove::Removed>),
    /// A removal found the worktree changed: nothing was deleted.
    Changed {
        changes: Vec<String>,
        inspection: Option<Box<WorktreeInspection>>,
        snapshot: Option<String>,
    },
    Failed {
        step: usize,
        failure: WorktreeFailure,
    },
}

/// Runs `op`'s steps from `op.from`, then concludes it. `namer` is naming
/// its branch, if it has that step still to run.
fn run(shared: &Arc<Shared>, op: &Op, stop: &Stop, progress: &Arc<Progress>, namer: Option<Namer>) {
    let outcome =
        match crate::profile::of_project(shared, &op.project).and_then(|p| tools_for(shared, &p)) {
            Ok(mut tools) => {
                tools.env.retain(|(key, _)| key != RUN_TOKEN_ENV);
                tools
                    .env
                    .push((RUN_TOKEN_ENV.into(), hook_token(op.action).into()));
                steps(shared, op, &tools, stop, progress, namer)
            }
            Err(e) => Outcome::Failed {
                step: op.from,
                failure: failure(WorktreeStage::Plan, e, None),
            },
        };
    // Whatever happened, the worktrees changed or may have.
    refresh(shared, op.root());
    let concluded = conclude(shared, op, outcome, progress);
    progress.finish();
    if let (Plan::Remove(plan), Ok(concluded)) = (&op.plan, &concluded) {
        crate::report::removed(shared, &plan.path, &concluded.result);
    }
    let Concluded {
        result,
        released: session,
        row,
        terminals,
    } = match concluded {
        Ok(concluded) => concluded,
        Err(e) => {
            // The row stays running, so a restart concludes it.
            eprintln!("chasmd: cannot store worktree operation {}: {e}", op.id);
            Concluded {
                result: internal(e),
                released: None,
                row: Some(progress.row()),
                terminals: Vec::new(),
            }
        }
    };
    // What a retry of this operation's action must find ordered before its
    // Ack is queued with the map locked: a retry that finds no entry reads
    // the receipt and queues its Ack after these, so the row, the terminals
    // and the workspace are published, and the waiters acknowledged, first.
    // What only starts work, spawning shims and waking the scheduler, runs
    // after the lock is released, as nothing a retry reads depends on it.
    let mut running = shared.worktree_ops.runs.lock().unwrap();
    let waiters = running.remove(&op.id);
    publish(shared, op.id, row);
    let mut launches = Vec::with_capacity(terminals.len());
    for (terminal, effect) in terminals {
        shared.publish(GlobalMsg::Terminal(terminal));
        launches.push(effect);
    }
    if session.is_some() {
        shared.publish(GlobalMsg::Workspace);
    }
    for conn in waiters.map(|w| w.conns).unwrap_or_default() {
        let conn = match conn {
            Reply::Conn(conn) => conn,
            Reply::Internal(tx) => {
                let _ = tx.send(result.clone());
                continue;
            }
        };
        let (done, _) = mpsc::channel();
        shared.publish(GlobalMsg::Ack(Ack {
            conn,
            msg: ServerMsg::Ack {
                action_id: op.action,
                result: result.clone(),
            },
            done,
            disposition: None,
        }));
    }
    drop(running);
    for effect in launches {
        crate::terminal::apply(shared, effect);
    }
    if let Some(session) = session {
        // Its prompts, held during setup, may go now.
        shared.poke(&session.to_string());
    }
    if matches!(op.plan, Plan::Remove(_)) {
        // Its fence is down: what waited on it in the worktree, if the
        // removal left it, may go now.
        shared.engine().poke_all();
    }
}

fn failure(
    stage: WorktreeStage,
    message: impl Into<String>,
    exit_code: Option<i32>,
) -> WorktreeFailure {
    WorktreeFailure {
        stage,
        message: message.into(),
        exit_code,
        output: String::new(),
        truncated: false,
    }
}

/// The failure of a step at `stage`, unless it timed out or was stopped.
fn step_failure(stage: WorktreeStage, e: StepError) -> WorktreeFailure {
    let stage = match e.kind {
        FailKind::Failed => stage,
        FailKind::TimedOut => WorktreeStage::Timeout,
        FailKind::Stopped => WorktreeStage::Stopped,
    };
    failure(stage, e.message, e.exit_code)
}

fn steps(
    shared: &Arc<Shared>,
    op: &Op,
    tools: &Tools,
    stop: &Stop,
    progress: &Arc<Progress>,
    mut namer: Option<Namer>,
) -> Outcome {
    let id = op.id.to_string();
    let on_step = |index: usize| {
        progress.update(shared, |row| row.step = index as u32);
        let row = progress.row();
        let log = serde_json::to_string(&row.log).expect("lines encode");
        let saved = shared.with_db(|db| {
            db.execute(
                "UPDATE worktree_ops SET step = ?2, log = ?3, log_truncated = ?4, updated_at = ?5 \
                 WHERE op_id = ?1",
                params![id, index as i64, log, row.log_truncated, now_ms()],
            )
        });
        if let Err(e) = saved {
            eprintln!("chasmd: cannot record worktree operation {id}'s step: {e}");
        }
    };
    let mut on_line = |line: &str| progress.line(line);
    let mut on_spawn = |pid: Option<u32>| {
        let started = pid.and_then(|p| chasm_worktree::procs::start_us(p as i32));
        let saved = shared.with_db(|db| {
            db.execute(
                "UPDATE worktree_ops SET hook_pid = ?2, hook_start_us = ?3 WHERE op_id = ?1",
                params![id, pid, started.map(|s| s as i64)],
            )
        });
        if let Err(e) = saved {
            eprintln!("chasmd: cannot record worktree operation {id}'s hook: {e}");
        }
    };
    let mut ctx = StepCtx {
        tools,
        timeout: shared.settings.config().worktree.hook_timeout,
        stop: stop.flag(),
        on_line: &mut on_line,
        on_spawn: &mut on_spawn,
    };
    match &op.plan {
        Plan::Create(plan) => {
            let mut session = op.session;
            for index in op.from..plan.steps.len() {
                on_step(index);
                let step = &plan.steps[index];
                let ran = match step {
                    // A stop between steps ends setup there.
                    _ if stop.is_stopped() => Err(StepError {
                        kind: FailKind::Stopped,
                        message: format!("stopped before {}", step.label()),
                        exit_code: None,
                    }),
                    chasm_worktree::Step::Name => {
                        name_branch(shared, op, plan, tools, namer.take(), stop, progress)
                    }
                    _ => plan.run(index, &mut ctx),
                };
                if let Err(e) = ran {
                    let stage = match step {
                        chasm_worktree::Step::Fetch { .. } => WorktreeStage::Fetch,
                        chasm_worktree::Step::Worktree
                        | chasm_worktree::Step::Restore
                        | chasm_worktree::Step::Name => WorktreeStage::Create,
                        chasm_worktree::Step::Files => WorktreeStage::Files,
                        chasm_worktree::Step::Hook { .. } => WorktreeStage::Hook,
                    };
                    return Outcome::Failed {
                        step: index,
                        failure: step_failure(stage, e),
                    };
                }
                if *step == chasm_worktree::Step::Worktree && op.request.agent && session.is_none() {
                    match attach(shared, op, plan, progress) {
                        Ok(made) => session = Some(made),
                        Err(message) => {
                            return Outcome::Failed {
                                step: index,
                                failure: failure(
                                    WorktreeStage::Session,
                                    format!(
                                        "created {} but cannot start a session in it: {message}",
                                        plan.path.display()
                                    ),
                                    None,
                                ),
                            };
                        }
                    }
                }
            }
            on_step(plan.steps.len());
            Outcome::Created {
                path: plan.path.clone(),
                session,
            }
        }
        Plan::Remove(plan) => {
            let token = op.request.token.as_ref().expect("a removal has its token");
            let project = Project {
                git_dir: plan.git_dir.clone(),
                root: plan.main_root.clone(),
            };
            // Before stopping anything: what runs there is what was shown.
            on_step(0);
            let now = inspect::inspect(tools, &project, &plan.path).and_then(|found| {
                crate::removal::inspection(shared, &op.project, found, Some(op.id))
            });
            let now = match now {
                Ok(now) => now,
                Err(e) => {
                    return Outcome::Failed {
                        step: 0,
                        failure: failure(WorktreeStage::Check, e, None),
                    };
                }
            };
            let policy = op.request.policy.unwrap_or(Policy::Manual {
                allow_processes: false,
            });
            // Decided by what this attempt accepted, not stored with the op.
            let mut plan = plan.clone();
            plan.why = chasm_worktree::snapshot::Provenance {
                reason: Some(policy.reason().into()),
                pr: now
                    .merge
                    .as_ref()
                    .and_then(|m| m.pr.as_ref())
                    .map(|pr| pr.url.clone()),
            };
            plan.protected = protected(shared, tools, &op.project, &plan.main_root);
            if let Policy::OnMerge { intent } = policy {
                match crate::merge_removal::admit(shared, intent, op.action, &plan.path, &now) {
                    // Recorded as the pull request that merged, whatever its
                    // branch's lookup answers now.
                    Ok(pr) => plan.why.pr = Some(pr),
                    Err(refused) => {
                        return Outcome::Changed {
                            changes: refused,
                            inspection: Some(Box::new(now)),
                            snapshot: None,
                        };
                    }
                }
            }
            match crate::removal::changes_before_stop(token, &now, policy) {
                Ok(changes) if changes.is_empty() => {}
                Ok(changes) => {
                    return Outcome::Changed {
                        changes,
                        inspection: Some(Box::new(now)),
                        snapshot: None,
                    };
                }
                Err(e) => {
                    return Outcome::Failed {
                        step: 0,
                        failure: failure(WorktreeStage::Check, e, None),
                    };
                }
            }
            if let Err(e) = crate::removal::archive_and_close(
                shared,
                op.id,
                &plan.path,
                stop.flag(),
                ctx.on_line,
            ) {
                return Outcome::Failed {
                    step: 0,
                    // Their not stopping in time is this stage's failure.
                    failure: match e.kind {
                        FailKind::Stopped => step_failure(WorktreeStage::Settle, e),
                        _ => failure(WorktreeStage::Settle, e.message, e.exit_code),
                    },
                };
            }
            let mut on_step = |index: usize| on_step(index + 1);
            // Processes the user saw were let stay only if allowed: one that
            // left and came back is a change.
            let mut git = token.git.clone();
            if policy
                != (Policy::Manual {
                    allow_processes: true,
                })
            {
                git.processes.clear();
            }
            match plan.run(&git, now_ms(), &mut ctx, &mut on_step) {
                Ok(removed) => {
                    if let Err(e) = shared.db().execute(
                        "INSERT INTO checkout_history(project_id,path,branch,removed) VALUES (?1,?2,?3,1)
                         ON CONFLICT(project_id,path) DO UPDATE SET branch=excluded.branch, removed=1",
                        params![op.project.0, plan.path.to_string_lossy(),token.git.branch],
                    ) {
                        eprintln!("chasmd: recording worktree removal: {e}");
                    }
                    crate::checkpoints::forget_worktree(shared, &plan.main_root, &plan.path);
                    on_step(plan.steps.len());
                    if let Err(e) = expire(shared, tools, &plan.main_root) {
                        (ctx.on_line)(&format!("expiring old snapshots failed: {e}"));
                    }
                    Outcome::Removed(Box::new(removed))
                }
                Err(RemoveError::Changed {
                    changes,
                    inspection,
                    snapshot,
                }) => Outcome::Changed {
                    changes,
                    inspection: crate::removal::inspection(
                        shared,
                        &op.project,
                        *inspection,
                        Some(op.id),
                    )
                    .inspect_err(|e| {
                        eprintln!("chasmd: cannot inspect {}: {e}", plan.path.display())
                    })
                    .ok()
                    .map(Box::new),
                    snapshot: snapshot.map(|s| s.reference),
                },
                Err(RemoveError::Failed { step, error, .. }) => {
                    let step_index = step + 1;
                    let stage = match plan.steps[step] {
                        RemoveStep::Check | RemoveStep::Recheck => WorktreeStage::Check,
                        RemoveStep::Snapshot => WorktreeStage::Snapshot,
                        RemoveStep::Hook { .. } => WorktreeStage::Hook,
                        RemoveStep::Checkout | RemoveStep::Branch => WorktreeStage::Remove,
                    };
                    Outcome::Failed {
                        step: step_index,
                        failure: step_failure(stage, error),
                    }
                }
            }
        }
    }
}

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

/// What concluding a run stored, for publishing.
struct Concluded {
    result: ActResult,
    /// The session whose setup ended, whose prompts may go now.
    released: Option<SessionId>,
    /// The row to publish; `None` once it is deleted.
    row: Option<WorktreeOpRow>,
    /// Terminals its panes made, to start.
    terminals: Vec<(TerminalId, crate::terminal::Effect)>,
}

/// Stores the run's result: the receipt, and the row deleted or failed.
fn conclude(
    shared: &Shared,
    op: &Op,
    outcome: Outcome,
    progress: &Progress,
) -> Result<Concluded, String> {
    let (output, truncated) = progress.log_text();
    let log = progress.row().log;
    let fail = |step: usize, mut failure: WorktreeFailure| {
        failure.output = output.clone();
        failure.truncated = truncated;
        (step, failure)
    };
    let (result, session) = match outcome {
        Outcome::Created { path, session } => {
            let result = ActResult::Done {
                created: Some(Created::Worktree {
                    path: path.to_string_lossy().into_owned(),
                    session,
                    existing: false,
                }),
                draft_rev: None,
            };
            (result, session)
        }
        Outcome::Removed(removed) => {
            let branch = match removed.branch {
                BranchOutcome::Kept => RemovedBranch::Kept {},
                BranchOutcome::Deleted { name } => RemovedBranch::Deleted { name },
                BranchOutcome::NotDeleted { name, reason } => {
                    RemovedBranch::NotDeleted { name, reason }
                }
            };
            let result = ActResult::Done {
                created: Some(Created::Removed {
                    snapshot: removed.snapshot.reference,
                    branch,
                    config_error: removed.config_error,
                }),
                draft_rev: None,
            };
            (result, None)
        }
        Outcome::Changed {
            changes,
            inspection,
            snapshot,
        } => (
            rejected(Rejection::WorktreeChanged {
                changes,
                inspection,
                snapshot,
            }),
            None,
        ),
        Outcome::Failed { step, failure } => {
            return store(shared, op, &log, Err(fail(step, failure)), None);
        }
    };
    store(shared, op, &log, Ok(result), session)
}

/// In one transaction: the receipt; the row deleted on `Ok`, with
/// `session`'s tab laid out as the config's panes say, or failed at the
/// step of an `Err`, with `log`.
fn store(
    shared: &Shared,
    op: &Op,
    log: &[String],
    result: Result<ActResult, (usize, WorktreeFailure)>,
    session: Option<SessionId>,
) -> Result<Concluded, String> {
    let panes = match (&op.plan, session, &result) {
        (Plan::Create(plan), Some(session), Ok(_)) => plan
            .panes
            .as_ref()
            .filter(|p| !p.is_agent_alone())
            .map(|panes| (plan, session, panes)),
        _ => None,
    };
    // The worktree's key, as the Index lists it, for its layout.
    let owner = match panes {
        Some((plan, ..)) => {
            crate::layout::owner_of_dir(shared, plan.working_dir()).unwrap_or_else(|e| {
                eprintln!("chasmd: no layout for {}: {e}", plan.path.display());
                None
            })
        }
        None => None,
    };
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let now = now_ms();
    let mut terminals = Vec::new();
    let (result, row, released) = match result {
        // chasmd's own removal on merge that failed before changing anything
        // leaves nothing to retry: merge removal records why.
        Err((0, failure)) if matches!(op.request.policy, Some(Policy::OnMerge { .. })) => {
            tx.execute(
                "DELETE FROM worktree_ops WHERE op_id = ?1",
                [op.id.to_string()],
            )
            .map_err(|e| e.to_string())?;
            (rejected(Rejection::WorktreeFailed(failure)), None, None)
        }
        Err((step, failure)) => {
            let log = serde_json::to_string(log).expect("lines encode");
            tx.execute(
                "UPDATE worktree_ops SET state = 'failed', step = ?2, failure = ?3, log = ?4, \
                 log_truncated = ?5, pending_action = NULL, pending_hash = NULL, \
                 hook_pid = NULL, hook_start_us = NULL, updated_at = ?6 WHERE op_id = ?1",
                params![
                    op.id.to_string(),
                    step as i64,
                    serde_json::to_string(&failure).expect("a failure encodes"),
                    log,
                    failure.truncated,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
            let row = read_op(&tx, op.id)
                .map_err(|e| e.to_string())?
                .and_then(Result::ok)
                .map(|s| s.row());
            (rejected(Rejection::WorktreeFailed(failure)), row, None)
        }
        Ok(result) => {
            if let (Some((plan, session, panes)), Some(owner)) = (panes, &owner) {
                terminals = crate::layout::lay_out_panes(
                    &tx,
                    owner,
                    session,
                    panes,
                    &plan.working_dir().to_string_lossy(),
                    now,
                )
                .map_err(|e| e.to_string())?;
            }
            tx.execute(
                "DELETE FROM worktree_ops WHERE op_id = ?1",
                [op.id.to_string()],
            )
            .map_err(|e| e.to_string())?;
            (result, None, session)
        }
    };
    command::store_receipt(&tx, op.action, &op.hash, &result).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(Concluded {
        result,
        released,
        row,
        terminals,
    })
}

/// Whether `session`'s worktree is being set up, or its setup failed and
/// waits: its prompts wait too.
pub(crate) fn holds(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM worktree_ops WHERE session_id = ?1)",
        [session],
        |r| r.get(0),
    )
}

/// How long one `gh` request may take.
const GH_TIMEOUT: Duration = Duration::from_secs(30);

/// The pull request `selector` names, in the project's GitHub repository
/// or, for a URL, the repository of one of its remotes.
fn pull_request(
    tools: &Tools,
    hosts: &chasm_catalog::github::Hosts,
    project: &Project,
    selector: &str,
) -> Result<chasm_catalog::pulls::PullHead, String> {
    // A URL on an Enterprise host gh is signed in to counts.
    hosts.learn_tools(tools);
    let selector = chasm_catalog::pulls::Selector::parse(hosts, selector)?;
    let repo = chasm_worktree::pr::repo(tools, hosts, project, selector.repo.as_ref())?;
    let gh = crate::publish::pr::gh_bin();
    chasm_catalog::pulls::head(tools, &gh, &repo, selector.number, GH_TIMEOUT)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("{repo} has no pull request #{}", selector.number))
}

/// [`reopen`], with `running` locked: an agent can't start in a worktree
/// another run holds, or whose setup hasn't ended.
fn reopen_admitted(
    shared: &Shared,
    running: &HashMap<ActionId, Waiters>,
    action_id: ActionId,
    hash: &[u8],
    agent: Reopened<'_>,
) -> ActResult {
    let path = agent.path;
    if agent.prompt.is_some() {
        let held = match held(&shared.db(), path) {
            Ok(held) => held,
            Err(e) => return internal(e),
        };
        if held || busy(shared, running, path) {
            return store_rejection(
                shared,
                action_id,
                hash,
                rejected(Rejection::WorktreeBusy {}),
            );
        }
    }
    reopen(shared, action_id, hash, agent)
}

/// The agent a create that found its pull request's worktree starts in it:
/// of `harness` in `working_dir`, with `prompt` and the agent that sent
/// it, if a prompt was given.
struct Reopened<'a> {
    path: &'a Path,
    working_dir: &'a Path,
    /// The project's, and the profile the create was planned in.
    planned: &'a Owner,
    prompt: Option<(&'a str, &'a [Attachment], Option<SessionId>)>,
    harness: Harness,
    /// The model and effort the session's first turn takes.
    model: Option<&'a str>,
    effort: Option<&'a str>,
}

/// The result of a create that found its pull request's worktree at
/// `path`: an agent of `harness` in `working_dir` with `prompt`, if one
/// was given, and the agent that sent it, stored with the receipt.
fn reopen(shared: &Shared, action_id: ActionId, hash: &[u8], agent: Reopened<'_>) -> ActResult {
    let Reopened {
        path,
        working_dir,
        planned,
        prompt,
        harness,
        model,
        effort,
    } = agent;
    let path_text = path.to_string_lossy().into_owned();
    let made = match prompt {
        Some(_) => match allocate(shared, &working_dir.to_string_lossy(), &planned.profile) {
            Ok(made) => Some(made),
            Err(reason) => return store_rejection(shared, action_id, hash, rejected(reason)),
        },
        None => None,
    };
    let owner = made.as_ref().and_then(|(_, cwd, _)| {
        crate::layout::owner_of_dir(shared, Path::new(cwd)).unwrap_or_else(|e| {
            eprintln!("chasmd: no tab for the session in {cwd}: {e}");
            None
        })
    });
    let mode = command::default_mode(shared, harness);
    let stored = (|| -> Result<ActResult, ActResult> {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(internal)?;
        decided(&tx, shared, action_id, hash)?;
        if made.is_some()
            && !still_in(&tx, &planned.project, &planned.profile.id).map_err(internal)?
        {
            let result = plan_failure("the project moved to another profile; try again");
            command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
            tx.commit().map_err(internal)?;
            return Err(result);
        }
        let now = now_ms();
        if let (Some((session, cwd, profile)), Some((text, attachments, from))) = (&made, prompt) {
            command::insert_session(&tx, *session, profile, cwd, harness, false, now)
                .map_err(internal)?;
            command::set_parent(&tx, *session, from).map_err(internal)?;
            command::start_mode(&tx, *session, harness, false, mode).map_err(internal)?;
            command::start_choices(&tx, *session, model, effort, action_id).map_err(internal)?;
            if let Some(owner) = &owner {
                crate::layout::place_new_session(&tx, owner, *session).map_err(internal)?;
                // Its first prompt, as a send's would.
                command::remember_harness(&tx, &owner.project, harness).map_err(internal)?;
            }
            command::queue(
                &tx,
                now,
                command::Prompt {
                    action_id,
                    session: &session.to_string(),
                    text,
                    attachments,
                    mode: SendMode::Queue,
                    from: from.map(|session| chasm_model::PromptSource::Agent { session }),
                },
            )
            .map_err(internal)?;
        }
        let result = ActResult::Done {
            created: Some(Created::Worktree {
                path: path_text.clone(),
                session: made.as_ref().map(|(s, ..)| *s),
                existing: true,
            }),
            draft_rev: None,
        };
        command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
        tx.commit().map_err(internal)?;
        Ok(result)
    })();
    match stored {
        Ok(result) => {
            if let Some((session, ..)) = made {
                shared.publish(GlobalMsg::Session(session));
                shared.publish(GlobalMsg::Workspace);
                shared.publish(GlobalMsg::Projects);
                shared.poke(&session.to_string());
            }
            result
        }
        Err(result) => result,
    }
}

/// Makes `op`'s session in the worktree `plan` just made: in one
/// transaction, its row, its tab, its first prompt and the operation's
/// `session_id`, which holds its prompts until setup ends.
fn attach(
    shared: &Shared,
    op: &Op,
    plan: &CreatePlan,
    progress: &Progress,
) -> Result<SessionId, String> {
    // The Index lists the new worktree, so the session gets a tab in it.
    refresh(shared, &plan.main_root);
    let profile = crate::profile::of_project(shared, &op.project)?;
    let (session, cwd, profile) = allocate(shared, &plan.working_dir().to_string_lossy(), &profile)
        .map_err(|reason| match reason {
            Rejection::Internal { message } => message,
            other => format!("{other:?}"),
        })?;
    let owner = crate::layout::owner_of_dir(shared, Path::new(&cwd)).unwrap_or_else(|e| {
        eprintln!("chasmd: no tab for the session in {cwd}: {e}");
        None
    });
    let harness = op.request.harness.unwrap_or(Harness::Claude);
    let mode = command::default_mode(shared, harness);
    let stored = (|| {
        let mut db = shared.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        command::insert_session(&tx, session, &profile, &cwd, harness, false, now)?;
        command::set_parent(&tx, session, op.request.from)?;
        command::start_mode(&tx, session, harness, false, mode)?;
        command::start_choices(
            &tx,
            session,
            op.request.model.as_deref(),
            op.request.effort.as_deref(),
            op.id,
        )?;
        if let Some(owner) = &owner {
            crate::layout::place_new_session(&tx, owner, session)?;
        }
        if let Some((text, attachments)) = op.request.first() {
            // Its first prompt, as a send's would.
            if let Some(owner) = &owner {
                command::remember_harness(&tx, &owner.project, harness)?;
            }
            command::queue(
                &tx,
                now,
                command::Prompt {
                    action_id: op.id,
                    session: &session.to_string(),
                    text,
                    attachments,
                    mode: SendMode::Queue,
                    from: op
                        .request
                        .from
                        .map(|session| chasm_model::PromptSource::Agent { session }),
                },
            )?;
        }
        tx.execute(
            "UPDATE worktree_ops SET session_id = ?2, updated_at = ?3 WHERE op_id = ?1",
            params![op.id.to_string(), session.to_string(), now],
        )?;
        tx.commit()
    })();
    stored.map_err(|e: rusqlite::Error| e.to_string())?;
    shared.publish(GlobalMsg::Session(session));
    shared.publish(GlobalMsg::Workspace);
    shared.publish(GlobalMsg::Projects);
    progress.update(shared, |row| row.session = Some(session));
    Ok(session)
}

/// Shared state between a naming worker thread and its waiter.
struct NamingState {
    result: Mutex<Option<Result<String, String>>>,
    ready: Condvar,
}

impl NamingState {
    fn new() -> Self {
        Self {
            result: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn finish(&self, res: Result<String, String>) {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(res);
            self.ready.notify_all();
        }
    }

    fn wake(&self) {
        let _guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        self.ready.notify_all();
    }

    fn wait(self: &Arc<Self>, stop: &Stop, deadline: Option<Instant>) -> WaitOutcome {
        let _attached = stop.attach(Arc::clone(self));
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if stop.is_stopped() {
                return WaitOutcome::Stopped;
            }
            if let Some(res) = guard.as_ref() {
                return WaitOutcome::Ready(res.clone());
            }
            match deadline {
                Some(deadline) => {
                    let Some(rem) = deadline
                        .checked_duration_since(Instant::now())
                        .filter(|d| !d.is_zero())
                    else {
                        return WaitOutcome::TimedOut;
                    };
                    let (g, _) = self
                        .ready
                        .wait_timeout(guard, rem)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = g;
                }
                None => {
                    guard = self.ready.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }
}

/// Delivers a naming worker's result, or records a deterministic error if the
/// worker panics or drops without producing one.
struct NamingProducer {
    state: Arc<NamingState>,
    completed: bool,
}

impl NamingProducer {
    fn new(state: Arc<NamingState>) -> Self {
        Self {
            state,
            completed: false,
        }
    }

    fn run<F>(mut self, work: F)
    where
        F: FnOnce() -> Result<String, String>,
    {
        let res = work();
        self.completed = true;
        self.state.finish(res);
    }
}

impl Drop for NamingProducer {
    fn drop(&mut self) {
        if !self.completed {
            let message = if thread::panicking() {
                "naming panicked"
            } else {
                "naming ended without a result"
            };
            self.state.finish(Err(message.into()));
        }
    }
}

/// Outcome of waiting on a [`Namer`].
enum WaitOutcome {
    Ready(Result<String, String>),
    TimedOut,
    Stopped,
}

/// A branch name being asked for, or an already-known naming result.
#[derive(Clone)]
enum Namer {
    Pending(Arc<NamingState>),
    Ready(Result<String, String>),
}

impl Namer {
    fn spawn<F>(work: F) -> Self
    where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        Self::spawn_with(work, |task| {
            thread::Builder::new()
                .name("chasmd-naming".into())
                .spawn(task)
        })
    }

    fn spawn_with<F, S>(work: F, spawner: S) -> Self
    where
        F: FnOnce() -> Result<String, String> + Send + 'static,
        S: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<thread::JoinHandle<()>>,
    {
        let state = Arc::new(NamingState::new());
        let producer = NamingProducer::new(Arc::clone(&state));
        let task: Box<dyn FnOnce() + Send + 'static> = Box::new(move || producer.run(work));
        match spawner(task) {
            Ok(_) => Self::Pending(state),
            Err(e) => Self::Ready(Err(format!("cannot start naming: {e}"))),
        }
    }

    fn wait_until(&self, stop: &Stop, deadline: Instant) -> WaitOutcome {
        self.wait_inner(stop, Some(deadline))
    }

    fn wait(&self, stop: &Stop) -> Option<Result<String, String>> {
        match self.wait_inner(stop, None) {
            WaitOutcome::Ready(res) => Some(res),
            WaitOutcome::Stopped | WaitOutcome::TimedOut => None,
        }
    }

    fn wait_inner(&self, stop: &Stop, deadline: Option<Instant>) -> WaitOutcome {
        if stop.is_stopped() {
            return WaitOutcome::Stopped;
        }
        match self {
            Self::Ready(res) => WaitOutcome::Ready(res.clone()),
            Self::Pending(state) => state.wait(stop, deadline),
        }
    }
}

/// Starts naming `op`'s branch from its prompt, if it is a create with
/// its naming step still to run.
fn namer(shared: &Shared, op: &Op) -> Option<Namer> {
    let Plan::Create(plan) = &op.plan else {
        return None;
    };
    if !plan.steps[op.from.min(plan.steps.len())..].contains(&chasm_worktree::Step::Name) {
        return None;
    }
    let prompt = op.request.prompt.as_deref()?;
    Some(start_namer(shared, op, prompt))
}

/// Starts a naming worker for `op` and `prompt`, or returns a ready error
/// without spawning if the project profile cannot be resolved or spawning fails.
fn start_namer(shared: &Shared, op: &Op, prompt: &str) -> Namer {
    let profile = match crate::profile::of_project(shared, &op.project) {
        Ok(profile) => profile,
        Err(e) => return Namer::Ready(Err(e)),
    };
    let (prompt, dir) = (prompt.to_owned(), shared.paths.data_dir.join("naming"));
    let titles = shared.settings.config().titles.clone();
    Namer::spawn(move || ask_name(profile, &titles, &prompt, &dir))
}

/// Asks the agent of `titles` ([`crate::titles::asker`]), or what
/// [`NAMING_BIN_ENV`] names, for a branch name for `prompt`, in the empty
/// directory `dir`, with the account of the project's `profile`: a prompt
/// stays with the account its project is in. An error names the model or
/// agent asked.
fn ask_name(
    profile: Profile,
    titles: &chasm_config::Titles,
    prompt: &str,
    dir: &Path,
) -> Result<String, String> {
    let tools = profile_tools(&profile)?;
    let env: std::collections::BTreeMap<String, String> = tools
        .env
        .iter()
        .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v.to_str()?.to_owned())))
        .collect();
    let bin = |harness| {
        let own = match harness {
            Harness::Codex => chasm_codex::launch::BIN_ENV,
            Harness::Pi => chasm_pi::launch::BIN_ENV,
            _ => crate::harness::claude::CLAUDE_BIN_ENV,
        };
        std::env::var_os(NAMING_BIN_ENV).or_else(|| std::env::var_os(own))
    };
    let asker = crate::titles::asker(titles, &profile, bin, |_| Ok(env.clone()))
        .map_err(|e| format!("naming: {e}"))?;
    let model = titles.model(asker.harness);
    let instructions = chasm_worktree::naming::INSTRUCTIONS;
    let task = chasm_worktree::naming::task(prompt);
    let args = match asker.harness {
        Harness::Codex => {
            chasm_codex::launch::exec_args(model, &format!("{instructions}\n\n{task}"))
        }
        Harness::Pi => chasm_pi::launch::print_args(model, instructions, &task),
        _ => chasm_worktree::naming::claude_args(
            model.unwrap_or(chasm_config::Titles::CLAUDE_MODEL),
            prompt,
        ),
    };
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    chasm_worktree::naming::ask(
        Path::new(&asker.program),
        dir,
        &tools.env,
        &args,
        NAMING_TIMEOUT,
    )
    .map_err(|e| {
        format!(
            "naming with {}: {e}",
            model.unwrap_or(asker.harness.as_str())
        )
    })
}

/// The naming step: renames the temporary branch to what `namer` found,
/// else to a name from the prompt's first words. Keeps it, saying why,
/// when it can't be renamed safely; fails only if git does.
fn name_branch(
    shared: &Shared,
    op: &Op,
    plan: &CreatePlan,
    tools: &Tools,
    namer: Option<Namer>,
    stop: &Stop,
    progress: &Progress,
) -> Result<(), StepError> {
    // Named already, by a run chasmd stopped during before it moved on.
    if !chasm_worktree::create::is_temporary(&plan.branch) {
        return Ok(());
    }
    let Some(prompt) = &op.request.prompt else {
        progress.line(&format!(
            "kept {}: there is no prompt to name it from",
            plan.branch
        ));
        return Ok(());
    };
    let namer = match namer {
        Some(namer) => namer,
        None => start_namer(shared, op, prompt),
    };
    // The answer is waited for until a stop; the model's run then ends at
    // its own timeout.
    let Some(asked) = namer.wait(stop) else {
        return Err(StepError {
            kind: FailKind::Stopped,
            message: "naming the branch was stopped".into(),
            exit_code: None,
        });
    };
    let wanted = match asked {
        Ok(name) => Some(name),
        Err(e) => {
            progress.line(&e);
            chasm_worktree::naming::fallback(prompt)
        }
    };
    let Some(wanted) = wanted else {
        progress.line(&format!("kept {}: no name found", plan.branch));
        return Ok(());
    };
    let name = match plan
        .rename_branch(tools, &wanted)
        .map_err(StepError::failed)?
    {
        Ok(name) => name,
        Err(why) => {
            progress.line(&why);
            return Ok(());
        }
    };
    progress.line(&format!("renamed branch {} to {name}", plan.branch));
    let mut renamed = plan.clone();
    renamed.branch = name.clone();
    let saved = shared.with_db(|db| {
        db.execute(
            "UPDATE worktree_ops SET plan = ?2 WHERE op_id = ?1",
            params![
                op.id.to_string(),
                serde_json::to_string(&Plan::Create(Box::new(renamed))).expect("a plan encodes")
            ],
        )
    });
    if let Err(e) = saved {
        eprintln!(
            "chasmd: cannot record worktree operation {}'s branch: {e}",
            op.id
        );
    }
    progress.update(shared, |row| row.branch = Some(name));
    refresh(shared, &plan.main_root);
    Ok(())
}

/// Interrupts every operation a previous chasmd stopped during, before any
/// action is taken: stops its hook if it still runs, marks it interrupted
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
                publish(shared, id, row.map(|r| r.row()));
                if let Some(before) = before {
                    shared.load(Load::path(before.op.root().to_string_lossy().into_owned()));
                }
            }
            Err(e) => errors.push(format!("cannot interrupt worktree operation {op_id}: {e}")),
        }
    }
    errors
}

/// The removals in the project at `root` running now: their plans and
/// when each started.
fn running_removals(shared: &Shared, root: &Path) -> Result<Vec<(Box<RemovePlan>, i64)>, String> {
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
fn taken_by(
    running: &[(Box<RemovePlan>, i64)],
    snapshot: &chasm_worktree::snapshot::Snapshot,
) -> bool {
    running
        .iter()
        .any(|(plan, since)| plan.took(snapshot, *since))
}

/// Unlocks, rebases or merges a worktree as `UnlockWorktree`,
/// `RebaseWorktree` or `MergeWorktree` asks, for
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
    let mut hold = Hold {
        shared,
        action: action_id,
        merge_published: false,
        target: None,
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
            let result = merge(shared, &mut hold, worktree, &options, *from, &mut head);
            crate::report::merged(
                shared,
                crate::report::Merge {
                    action: action_id,
                    path: Path::new(&worktree.path),
                    from: *from,
                    remove: *remove,
                    head: head.as_deref(),
                },
                &result,
            );
            result
        }
        _ => unreachable!("routed by its kind"),
    };
    match result {
        ActResult::Done { created, .. } => Ok(created),
        ActResult::Rejected { reason } => Err(reason),
    }
}

/// The checkouts a rebase, merge or unlock works in, let go when it is
/// dropped.
struct Hold<'a> {
    shared: &'a Shared,
    action: ActionId,
    merge_published: bool,
    target: Option<MergeTarget>,
    wait: Option<&'a Conn>,
}

impl Hold<'_> {
    /// Holds the worktree at `path` too, as `role`, unless an operation,
    /// another rebase, merge or unlock, or a rewind or undo putting files
    /// back is there.
    fn add(&mut self, path: &Path, role: CheckoutRole) -> Result<(), Rejection> {
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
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

    /// Returns whether we waited and must inspect both checkouts again.
    fn join(&mut self, project: &Project, into: &str) -> Result<bool, ActResult> {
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
                return Err(check_failed("merge canceled while waiting".into(), None));
            }
            if queues[&key].front() == Some(&self.action) {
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
        if self.merge_published {
            self.shared.publish(GlobalMsg::MergeFinished(self.action));
        }
        self.release();
        if let Some(key) = &self.target {
            let ops = &self.shared.worktree_ops;
            let mut queues = ops.merges.lock().unwrap_or_else(|e| e.into_inner());
            let queue = queues.get_mut(key).unwrap();
            queue.retain(|id| *id != self.action);
            if queue.is_empty() {
                queues.remove(key);
            }
            ops.merge_changed.notify_all();
        }
    }
}

/// Unlocks `worktree`, if git has it locked.
fn unlock(shared: &Shared, worktree: &chasm_protocol::WorktreeRef) -> ActResult {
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

/// How long a rebase or a merge may run, its hooks with it.
const REBASE_TIMEOUT: Duration = Duration::from_secs(600);

/// A rejection as `WorktreeFailed` in its check.
fn check_failed(message: String, exit_code: Option<i32>) -> ActResult {
    rejected(Rejection::WorktreeFailed(failure(
        WorktreeStage::Check,
        message,
        exit_code,
    )))
}

enum CheckoutRole {
    Source,
    MergeTarget,
}

/// A running turn only blocks rewriting its own branch. Open requests
/// from other agents block changes to either checkout.
fn agents_busy(
    shared: &Shared,
    path: &Path,
    from: Option<SessionId>,
    role: CheckoutRole,
) -> Result<(), ActResult> {
    let agents = crate::removal::chasm_in(shared, path)
        .map_err(|e| check_failed(e, None))?
        .agents;
    for agent in agents.into_iter().filter(|a| Some(a.session) != from) {
        let reason = match agent.state {
            WorktreeAgentState::Working {} if matches!(role, CheckoutRole::MergeTarget) => continue,
            WorktreeAgentState::Working {} => BusyReason::Turn {},
            WorktreeAgentState::Waiting {} => BusyReason::Request {},
            WorktreeAgentState::Idle {} => continue,
        };
        return Err(rejected(Rejection::Busy { reason }));
    }
    Ok(())
}

/// The project of `worktree`, the worktree as git lists it, and the tools
/// to run git with, unless an agent in it but `from` is busy.
fn rewritable(
    shared: &Shared,
    worktree: &chasm_protocol::WorktreeRef,
    from: Option<SessionId>,
) -> Result<(Catalog, chasm_catalog::Worktree, Tools), ActResult> {
    let path = Path::new(&worktree.path);
    agents_busy(shared, path, from, CheckoutRole::Source)?;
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
struct Tail {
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
fn rebase(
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
/// their agents. The worktree stays. A merge done sets `head` to the
/// target's commit after it.
fn merge(
    shared: &Shared,
    hold: &mut Hold<'_>,
    worktree: &chasm_protocol::WorktreeRef,
    options: &chasm_worktree::land::MergeOptions<'_>,
    from: Option<SessionId>,
    head: &mut Option<String>,
) -> ActResult {
    let inspect = || -> Result<_, ActResult> {
        let (catalog, found, tools) = rewritable(shared, worktree, from)?;
        let base = chasm_worktree::land::target(&tools, &catalog.project, &found, options.into);
        Ok((catalog, found, tools, base))
    };
    let prepare = (|| {
        let (catalog, found, tools, base) = inspect()?;
        if let Some(into) = &base
            && hold.join(&catalog.project, into)?
        {
            if let Some(reason) = shared.state().rejection() {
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
    // The fast-forward changes the target's checkout under its agents too.
    let base_dir = (catalog.worktrees.iter())
        .find(|w| base.is_some() && w.branch_name() == base.as_deref())
        .map(|w| w.path.clone());
    if let Some(dir) = base_dir.filter(|dir| *dir != found.path) {
        // Its rebase or conflict isn't the merge's to abort.
        if let Err(reason) = hold.add(&dir, CheckoutRole::MergeTarget) {
            return rejected(reason);
        }
        if let Err(result) = agents_busy(shared, &dir, from, CheckoutRole::MergeTarget) {
            return result;
        }
    }
    if hold.wait.is_some_and(Conn::is_closed) {
        return check_failed("merge canceled before starting".into(), None);
    }
    let stop = AtomicBool::new(false);
    let mut tail = Tail::default();
    let mut ctx = StepCtx {
        tools: &tools,
        timeout: REBASE_TIMEOUT,
        stop: &stop,
        on_line: &mut |line| tail.push(line),
        on_spawn: &mut |_| {},
    };
    if let (Some(branch), Some(into)) = (found.branch_name(), base) {
        shared.publish(GlobalMsg::MergeStarted(chasm_protocol::WorktreeMergeRow {
            id: hold.action,
            worktree: worktree.clone(),
            branch: branch.to_owned(),
            into,
        }));
        hold.merge_published = true;
    }
    let merged = chasm_worktree::land::merge(&catalog.project, &found, options, &mut ctx);
    refresh(shared, &catalog.project.root);
    match merged {
        Ok(merged) => ActResult::Done {
            created: Some(Created::Merged {
                // Moved out before the rest of `merged`.
                branch: {
                    *head = Some(merged.head);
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
        Err(MergeRefused::Failed(e)) => tail.failed(e),
    }
}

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
            for dir in dirs {
                chasm_worktree::trash::sweep(Path::new(&dir));
            }
        }
        Err(e) => eprintln!("chasmd: cannot list projects to empty their trash: {e}"),
    }
}

/// Deletes the project's expired snapshots, but those of removals running
/// now.
fn expire(shared: &Shared, tools: &Tools, root: &Path) -> Result<Vec<String>, String> {
    let running = running_removals(shared, root)?;
    chasm_worktree::snapshot::expire(tools, root, now_ms(), |s| taken_by(&running, s))
}

/// Deletes the snapshot an interrupted removal took, if its worktree is
/// still as the snapshot holds it, as a failed one does.
fn forget_unremoved(shared: &Shared, stored: &Stored) {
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
fn hook_token(attempt: ActionId) -> String {
    format!("worktree-{attempt}")
}

/// Stops what is left of the hooks of a run a previous chasmd started on or
/// after `started_ms`: the process group of the hook running then, if
/// `group`'s pid still names the process that started at its time, and
/// every process carrying `token`, which finds descendants of hooks that
/// have exited, but not those whose environment macOS withholds.
fn stop_orphans(group: Option<(i32, u64)>, token: Option<&str>, started_ms: i64) {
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
                chasm_run::procs::signal_leftovers(token, None, not_before, boot, sig)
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

/// The paths of project `id`'s removed worktrees, each once as it was
/// last removed, with the branch it had. Runs git.
pub(crate) fn removed_snapshots(
    shared: &Shared,
    id: &ProjectId,
) -> Result<Vec<(String, Option<String>)>, String> {
    let Some(project) = project_of(shared, id)? else {
        return Ok(Vec::new());
    };
    let listed = chasm_worktree::snapshot::list(&tools(shared)?, &project.root)?;
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    // Newest first: the first of a path is its last removal.
    for s in listed {
        let path = s.path.to_string_lossy().into_owned();
        if !out.iter().any(|(p, _)| *p == path) {
            out.push((path, s.branch));
        }
    }
    Ok(out)
}

/// Answers `InspectWorktree`, `WorktreeLog`, `RemovedWorktrees`, `PullRequests` and `Branches`. Runs
/// git and `gh`, so on a thread of the caller's.
pub fn fetch(shared: &Shared, what: &FetchReq) -> Result<FetchBody, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    let project_id = match what {
        FetchReq::InspectWorktree { worktree } | FetchReq::WorktreeLog { worktree, .. } => {
            &worktree.project
        }
        FetchReq::RemovedWorktrees { project }
        | FetchReq::PullRequests { project }
        | FetchReq::Branches { project } => project,
        _ => unreachable!("only worktree fetches come here"),
    };
    let project = project_of(shared, project_id)
        .map_err(internal)?
        .ok_or(FetchError::NotFound {})?;
    let tools = crate::profile::of_project(shared, project_id)
        .and_then(|profile| tools_for(shared, &profile))
        .map_err(internal)?;
    match what {
        FetchReq::InspectWorktree { worktree } => {
            let found =
                inspect::inspect(&tools, &project, Path::new(&worktree.path)).map_err(internal)?;
            Ok(FetchBody::InspectWorktree {
                inspection: Box::new(
                    crate::removal::inspection(shared, project_id, found, None)
                        .map_err(internal)?,
                ),
            })
        }
        FetchReq::RemovedWorktrees { .. } => {
            expire(shared, &tools, &project.root).map_err(internal)?;
            let listed = chasm_worktree::snapshot::list(&tools, &project.root).map_err(internal)?;
            // Read after the list: a removal whose snapshot is listed
            // started before it, so it is here unless it has ended.
            let running = running_removals(shared, &project.root).map_err(internal)?;
            // One that ended meanwhile without removing its worktree
            // deleted its snapshot first: what is still there is kept.
            let still = chasm_worktree::snapshot::list(&tools, &project.root).map_err(internal)?;
            Ok(FetchBody::RemovedWorktrees {
                snapshots: listed
                    .into_iter()
                    .filter(|s| !taken_by(&running, s) && still.contains(s))
                    .map(|s| RemovedWorktree {
                        snapshot: s.reference,
                        path: s.path.to_string_lossy().into_owned(),
                        branch: s.branch,
                        removed_ms: s.removed_ms,
                        reason: s.reason.as_deref().and_then(RemovalReason::parse),
                        pr: s.pr,
                    })
                    .collect(),
            })
        }
        FetchReq::WorktreeLog { worktree, limit } => {
            let listed = chasm_catalog::list_worktrees(&tools, &project)
                .map_err(|e| internal(e.to_string()))?;
            let path = Path::new(&worktree.path);
            let canonical = std::fs::canonicalize(path).ok();
            let found = (listed.iter())
                .find(|w| w.path == path || Some(&w.path) == canonical.as_ref())
                .ok_or(FetchError::NotFound {})?;
            let log = chasm_worktree::log::log(&tools, &project, found, *limit as usize);
            let commit = |c: chasm_worktree::log::Commit| chasm_protocol::LogCommit {
                oid: c.oid,
                subject: c.subject,
                committed_ms: c.committed_ms,
            };
            Ok(FetchBody::WorktreeLog {
                log: chasm_protocol::WorktreeLog {
                    base: log.base,
                    ahead: log.ahead,
                    behind: log.behind,
                    moved: log.moved,
                    changed: log.changed.map(|n| n as u32),
                    untracked: log.untracked.map(|n| n as u32),
                    commits: log.commits.into_iter().map(commit).collect(),
                    head: log.head.map(commit),
                },
            })
        }
        FetchReq::Branches { .. } => Ok(FetchBody::Branches {
            branches: chasm_worktree::list::branches(&tools, &project).map_err(internal)?,
        }),
        FetchReq::PullRequests { .. } => {
            let repo = chasm_worktree::pr::repo(&tools, shared.settings.hosts(), &project, None)
                .map_err(internal)?;
            let gh = crate::publish::pr::gh_bin();
            let pulls = chasm_catalog::pulls::list_open(&tools, &gh, &repo, GH_TIMEOUT)
                .map_err(|e| internal(e.to_string()))?;
            Ok(FetchBody::PullRequests {
                repo: repo.to_string(),
                pulls: pulls
                    .into_iter()
                    .map(|p| OpenPullRequest {
                        number: p.number,
                        title: p.title,
                        author: p.author,
                        draft: p.draft,
                        checks: p.checks.map(crate::publish::pr::checks),
                        review_requested: p.review_requested,
                        branch: p.branch,
                        fork: p.fork,
                    })
                    .collect(),
            })
        }
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_plan_stores_no_receipt_for_an_action_whose_operation_runs() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let (running, other) = (
            ActionId(ulid::Ulid::generate()),
            ActionId(ulid::Ulid::generate()),
        );
        let hash = [7u8; 32];
        db.execute(
            "INSERT INTO worktree_ops (op_id, kind, project_id, state, plan, request, step, \
             pending_action, pending_hash, started_at, updated_at) \
             VALUES (?1, 'create', 'p', 'running', '{}', '{}', 0, ?1, ?2, 0, 0)",
            params![running.to_string(), &hash[..]],
        )
        .unwrap();
        let failed = plan_failure("the branch exists");
        assert_eq!(
            store_unless_decided(&db, running, &hash, failed.clone()).unwrap(),
            failed
        );
        assert!(!command::has_receipt(&db, running).unwrap());
        // The operation's own result can still be stored.
        command::store_receipt(&db, running, &hash, &internal("done")).unwrap();

        store_unless_decided(&db, other, &hash, failed.clone()).unwrap();
        assert!(command::has_receipt(&db, other).unwrap());
    }

    #[test]
    fn namer_timeout_hands_original_pending_result_to_later_step_once() {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = mpsc::channel();
        let (started_tx, started_rx) = mpsc::channel();
        let calls_worker = Arc::clone(&calls);
        let namer = Namer::spawn(move || {
            calls_worker.fetch_add(1, Ordering::SeqCst);
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Ok("late-branch".into())
        });
        started_rx.recv().unwrap();

        let naming = Mutex::new(HashMap::new());
        let id = ActionId(ulid::Ulid::generate());
        let pending = match wait_first(&naming, id, namer, Duration::from_millis(15)) {
            Named::Later(namer) => namer,
            Named::Name(n) => panic!("expected timeout, got name {n}"),
            Named::Stopped => panic!("expected timeout, got stopped"),
        };
        assert!(matches!(pending, Namer::Pending(_)));
        assert!(naming.lock().unwrap().is_empty());

        release_tx.send(()).unwrap();
        let stop = Stop::new();
        assert_eq!(pending.wait(&stop), Some(Ok("late-branch".into())));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn namer_stop_wakes_wait_first_and_wait_promptly() {
        // 0. Already-triggered stop returns immediately without blocking.
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let namer = Namer::spawn(move || {
            let _ = release_rx.recv();
            Ok("never".into())
        });
        let stop = Stop::new();
        stop.trigger();
        assert_eq!(namer.wait(&stop), None);
        drop(release_tx);

        // 1. Stop during wait_first wakes waiter promptly.
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (started_tx, started_rx) = mpsc::channel();
        let namer = Namer::spawn(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Ok("never".into())
        });
        started_rx.recv().unwrap();

        let naming: Arc<Mutex<HashMap<ActionId, Arc<Stop>>>> = Arc::new(Mutex::new(HashMap::new()));
        let id = ActionId(ulid::Ulid::generate());
        let naming_waiter = Arc::clone(&naming);
        let (done_tx, done_rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            let start = Instant::now();
            let named = wait_first(&naming_waiter, id, namer, Duration::from_secs(30));
            let _ = done_tx.send((named, start.elapsed()));
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        let stop = loop {
            if let Some(stop) = naming.lock().unwrap().get(&id).cloned() {
                break stop;
            }
            assert!(
                Instant::now() < deadline,
                "wait_first never registered stop"
            );
            thread::sleep(Duration::from_millis(1));
        };
        stop.trigger();

        let (named, elapsed) = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("wait_first did not wake on stop");
        waiter.join().unwrap();
        assert!(matches!(named, Named::Stopped));
        assert!(
            elapsed < Duration::from_secs(2),
            "stop took too long: {elapsed:?}"
        );
        assert!(naming.lock().unwrap().is_empty());
        drop(release_tx);

        // 2. Stop during name_branch's unbounded wait wakes waiter promptly.
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (started_tx, started_rx) = mpsc::channel();
        let namer = Namer::spawn(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Ok("never".into())
        });
        started_rx.recv().unwrap();

        let stop = Stop::new();
        let stop_waiter = Arc::clone(&stop);
        let (done_tx, done_rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            let start = Instant::now();
            let res = namer.wait(&stop_waiter);
            let _ = done_tx.send((res, start.elapsed()));
        });

        // Wait until the waiter has attached its state to `stop`.
        let deadline = Instant::now() + Duration::from_secs(2);
        while stop.namer.lock().unwrap().is_none() {
            assert!(Instant::now() < deadline, "waiter never attached to stop");
            thread::sleep(Duration::from_millis(1));
        }
        stop.trigger();

        let (res, elapsed) = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("namer.wait did not wake on stop");
        waiter.join().unwrap();
        assert_eq!(res, None);
        assert!(
            elapsed < Duration::from_secs(2),
            "stop took too long: {elapsed:?}"
        );
        drop(release_tx);
    }

    #[test]
    fn namer_handles_spawn_failure_worker_error_panic_and_disconnect() {
        let naming = Mutex::new(HashMap::new());
        let stop = Stop::new();

        // Spawn failure never runs work or spawns a fallback thread.
        let failed_spawn = Namer::spawn_with(
            || panic!("work must not run when spawn fails"),
            |_| Err(std::io::Error::other("EAGAIN")),
        );
        assert!(matches!(failed_spawn, Namer::Ready(Err(_))));
        let id = ActionId(ulid::Ulid::generate());
        let later = match wait_first(&naming, id, failed_spawn, Duration::from_secs(5)) {
            Named::Later(namer) => namer,
            _ => panic!("expected Later on spawn failure"),
        };
        assert_eq!(
            later.wait(&stop),
            Some(Err("cannot start naming: EAGAIN".into()))
        );

        // Worker returning Err produces Ready(Err) without dummy thread.
        let worker_err = Namer::spawn(|| Err("model failed".into()));
        let later = match wait_first(
            &naming,
            ActionId(ulid::Ulid::generate()),
            worker_err,
            Duration::from_secs(5),
        ) {
            Named::Later(namer) => namer,
            _ => panic!("expected Later on worker error"),
        };
        assert!(matches!(later, Namer::Ready(Err(_))));
        assert_eq!(later.wait(&stop), Some(Err("model failed".into())));

        // Worker panicking while waiter is actively blocked wakes waiter deterministically.
        let (panic_tx, panic_rx) = mpsc::channel();
        let panicked = Namer::spawn(move || -> Result<String, String> {
            let _ = panic_rx.recv();
            panic!("boom");
        });
        let panic_stop = Stop::new();
        let panic_stop_waiter = Arc::clone(&panic_stop);
        let (done_tx, done_rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            let _ = done_tx.send(panicked.wait(&panic_stop_waiter));
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while panic_stop.namer.lock().unwrap().is_none() {
            assert!(Instant::now() < deadline, "panic waiter never attached");
            thread::sleep(Duration::from_millis(1));
        }
        panic_tx.send(()).unwrap();
        let res = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("panic did not wake waiter");
        waiter.join().unwrap();
        assert_eq!(res, Some(Err("naming panicked".into())));

        // Producer dropped without running or panicking while waiter is actively blocked
        // wakes waiter deterministically.
        let state = Arc::new(NamingState::new());
        let producer = NamingProducer::new(Arc::clone(&state));
        let disconnected = Namer::Pending(state);
        let disc_stop = Stop::new();
        let disc_stop_waiter = Arc::clone(&disc_stop);
        let (done_tx, done_rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            let _ = done_tx.send(disconnected.wait(&disc_stop_waiter));
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while disc_stop.namer.lock().unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "disconnect waiter never attached"
            );
            thread::sleep(Duration::from_millis(1));
        }
        drop(producer);
        let res = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("disconnect did not wake waiter");
        waiter.join().unwrap();
        assert_eq!(res, Some(Err("naming ended without a result".into())));
    }
}
