//! `CreateWorktree`: runs `workmux add` for a project on a thread of its
//! own, so neither the actors nor the connection's later actions wait for
//! its hooks.
//!
//! An admitted operation is a `worktree_ops` row, committed before workmux
//! starts, and an in-memory entry naming the connections waiting for its
//! `Ack`. The same action ID sent again while it runs joins the waiters;
//! sent after, it gets the stored receipt. When workmux finishes, the
//! project's worktrees are read again and queued for the global actor, then
//! one transaction allocates the session asked for, stores the receipt and
//! deletes the row, and the session's row and every waiter's `Ack` are
//! queued behind the worktrees.
//!
//! Other actions check the table in their own transaction, so no action
//! takes the ID of an operation that has no receipt yet.
//!
//! A row found when chasmd starts belongs to an operation it stopped
//! during. workmux isn't run again for it: recovery stores a failure
//! saying whether git lists a worktree on its branch, whose hooks may not
//! have finished.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chasm_catalog::{Catalog, CreateFailure, CreateRequest, FailureKind, Tools};
use chasm_model::{ActionId, Harness, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, Rejection, SendMode, ServerMsg, WorktreeFailure, WorktreeRef,
    WorktreeStage,
};
use chasm_shim_protocol::MAX_WRITE;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::command::{self, allocate, internal, rejected};
use crate::launch::{DEFAULT_PROFILE, child_env, shell_inherits};
use crate::publish::catalog::{Load, Loaded};
use crate::publish::global::{Ack, GlobalMsg};
use crate::publish::out::Conn;
use crate::{Shared, now_ms};

/// Overrides the `workmux` chasmd runs; by default it is the first on the
/// child's `PATH`.
pub const WORKMUX_BIN_ENV: &str = "CHASM_WORKMUX_BIN";
/// Overrides how long workmux and its hooks may run, in milliseconds.
pub const WORKMUX_TIMEOUT_ENV: &str = "CHASM_WORKMUX_TIMEOUT_MS";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How long to wait for the project's worktrees to be read again before
/// acknowledging without them.
const REFRESH_TIMEOUT: Duration = Duration::from_secs(30);

/// Operations whose workmux is running, by action ID.
#[derive(Default)]
pub struct Running(Mutex<HashMap<ActionId, Waiters>>);

struct Waiters {
    hash: Vec<u8>,
    conns: Vec<Arc<Conn>>,
}

/// What `CreateWorktree` asked for.
struct Op {
    action_id: ActionId,
    hash: Vec<u8>,
    project: String,
    root: PathBuf,
    /// The project's common git dir, which `root` must still be in.
    git_dir: PathBuf,
    branch: String,
    base: Option<String>,
    prompt: Option<String>,
    agent: bool,
}

/// Handles a `CreateWorktree` from `conn`: answers it now when it is
/// decided or rejected, or starts it, or joins it to the same operation
/// already running. Returns without waiting for workmux.
pub fn act(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, action: &Action) {
    let Action::CreateWorktree {
        project,
        name,
        base,
        prompt,
        agent,
    } = action
    else {
        unreachable!("only CreateWorktree is handled here");
    };
    let hash = command::hash(action);
    let mut running = shared.worktree_ops.0.lock().unwrap();
    if let Some(waiters) = running.get_mut(&action_id) {
        if waiters.hash != hash {
            drop(running);
            return ack(
                shared,
                conn,
                action_id,
                rejected(Rejection::PayloadMismatch {}),
            );
        }
        // A client sends a pending action again on each connection.
        waiters.conns.retain(|c| !c.is_closed() && c.id != conn.id);
        waiters.conns.push(conn.clone());
        return;
    }
    let op = Op {
        action_id,
        hash,
        project: project.0.clone(),
        root: PathBuf::new(),
        git_dir: PathBuf::new(),
        branch: name.clone(),
        base: base.clone(),
        prompt: prompt.clone(),
        agent: *agent || prompt.is_some(),
    };
    let op = match admit(shared, op) {
        Ok(op) => op,
        Err(result) => {
            drop(running);
            return ack(shared, conn, action_id, result);
        }
    };
    running.insert(
        action_id,
        Waiters {
            hash: op.hash.clone(),
            conns: vec![conn.clone()],
        },
    );
    drop(running);
    let op = Arc::new(op);
    let (thread_shared, thread_op) = (shared.clone(), op.clone());
    let spawned = thread::Builder::new()
        .name("chasmd-worktree".into())
        .spawn(move || run(&thread_shared, &thread_op));
    if spawned.is_err() {
        // Holds up this connection's later actions, but still answers.
        run(shared, &op);
    }
}

/// Queues `result` as `conn`'s `Ack` and waits until it is queued.
fn ack(shared: &Shared, conn: &Arc<Conn>, action_id: ActionId, result: ActResult) {
    let (done, queued) = mpsc::channel();
    shared.publish(GlobalMsg::Ack(Ack {
        conn: conn.clone(),
        msg: ServerMsg::Ack { action_id, result },
        done,
        disposition: None,
    }));
    let _ = queued.recv();
}

/// Records the operation before workmux runs, or returns the action's
/// result: its receipt, `NotReady`, or a rejection stored as its receipt.
fn admit(shared: &Shared, mut op: Op) -> Result<Op, ActResult> {
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(internal)?;
    if let Some(result) = command::receipt(&tx, op.action_id, &op.hash).map_err(internal)? {
        return Err(result);
    }
    if let Some(hash) = pending(&tx, op.action_id).map_err(internal)? {
        // Its workmux finished but its result couldn't be stored; a restart
        // concludes it.
        return Err(if hash == op.hash {
            internal("the operation's result isn't stored yet")
        } else {
            rejected(Rejection::PayloadMismatch {})
        });
    }
    if !shared.state().global_blockers().is_empty() {
        return Err(rejected(Rejection::NotReady {}));
    }
    let project: Option<(String, String)> = tx
        .query_row(
            "SELECT root, common_git_dir FROM projects WHERE project_id = ?1",
            [&op.project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((root, git_dir)) = project else {
        let result = rejected(Rejection::NotFound {});
        command::store_receipt(&tx, op.action_id, &op.hash, &result).map_err(internal)?;
        tx.commit().map_err(internal)?;
        return Err(result);
    };
    if let Some(text) = &op.prompt
        && !crate::harness::prompt_fits(
            crate::harness::driver(Harness::Claude).map_err(internal)?,
            op.action_id,
            &[chasm_claude_rpc::protocol::Content::Text(text.clone())],
            MAX_WRITE,
        )
    {
        return Err(internal(format!(
            "the prompt is over the {MAX_WRITE}-byte limit"
        )));
    }
    op.root = PathBuf::from(root);
    op.git_dir = PathBuf::from(git_dir);
    tx.execute(
        "INSERT INTO worktree_ops (action_id, payload_hash, root, git_dir, branch, started_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            op.action_id.to_string(),
            op.hash,
            op.root.to_string_lossy(),
            op.git_dir.to_string_lossy(),
            op.branch,
            now_ms()
        ],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(op)
}

/// The payload hash of `action_id`'s operation, if one is recorded.
pub(crate) fn pending(db: &Connection, action_id: ActionId) -> rusqlite::Result<Option<Vec<u8>>> {
    db.query_row(
        "SELECT payload_hash FROM worktree_ops WHERE action_id = ?1",
        [action_id.to_string()],
        |r| r.get(0),
    )
    .optional()
}

fn failure(stage: WorktreeStage, message: impl Into<String>) -> ActResult {
    rejected(Rejection::WorktreeFailed(WorktreeFailure {
        stage,
        message: message.into(),
        exit_code: None,
        output: String::new(),
        truncated: false,
    }))
}

/// git and workmux as chasmd runs them, with a child's environment.
pub(crate) fn tools() -> Result<Tools, String> {
    let env = child_env(DEFAULT_PROFILE, None, std::env::vars_os(), shell_inherits)?;
    Ok(Tools {
        git: "git".into(),
        workmux: std::env::var_os(WORKMUX_BIN_ENV).map_or_else(|| "workmux".into(), PathBuf::from),
        env: env
            .into_iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect(),
    })
}

fn timeout() -> Duration {
    std::env::var(WORKMUX_TIMEOUT_ENV)
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(DEFAULT_TIMEOUT, Duration::from_millis)
}

/// Runs workmux for `op`, then concludes it.
fn run(shared: &Shared, op: &Op) {
    let made = create(op);
    // Whatever happened, the worktrees changed or may have.
    refresh(shared, &op.root);
    let (result, session) = match conclude(shared, op, made) {
        Ok(concluded) => concluded,
        Err(e) => {
            // The row stays, so a restart concludes it.
            eprintln!("chasmd: cannot store worktree action {}: {e}", op.action_id);
            (internal(e), None)
        }
    };
    let mut running = shared.worktree_ops.0.lock().unwrap();
    let waiters = running.remove(&op.action_id);
    // Queued with the map locked: a retry that finds no entry reads the
    // receipt and queues its Ack after these.
    if let Some(session) = session {
        shared.publish(GlobalMsg::Session(session));
        shared.publish(GlobalMsg::Workspace);
        if op.prompt.is_some() {
            shared.poke(&session.to_string());
        }
    }
    for conn in waiters.map(|w| w.conns).unwrap_or_default() {
        let (done, _) = mpsc::channel();
        shared.publish(GlobalMsg::Ack(Ack {
            conn,
            msg: ServerMsg::Ack {
                action_id: op.action_id,
                result: result.clone(),
            },
            done,
            disposition: None,
        }));
    }
}

fn create(op: &Op) -> Result<chasm_catalog::Created, WorktreeFailure> {
    let fail = |stage, message: String| WorktreeFailure {
        stage,
        message,
        exit_code: None,
        output: String::new(),
        truncated: false,
    };
    let tools = tools().map_err(|e| fail(WorktreeStage::Spawn, e))?;
    let catalog =
        Catalog::load(&tools, &op.root).map_err(|e| fail(WorktreeStage::Spawn, e.to_string()))?;
    if catalog.project.git_dir != op.git_dir {
        return Err(fail(
            WorktreeStage::Spawn,
            format!(
                "{} is no longer in the project's repository {}",
                op.root.display(),
                op.git_dir.display()
            ),
        ));
    }
    let request = CreateRequest {
        branch: &op.branch,
        base: op.base.as_deref(),
        name: None,
        timeout: timeout(),
    };
    chasm_catalog::create_worktree(&tools, &catalog.project, &request)
        .map_err(|e| worktree_failure(&e))
}

/// workmux's own message for a failing hook command.
const HOOK_FAILED: &str = "Lifecycle hook command failed";

fn worktree_failure(e: &CreateFailure) -> WorktreeFailure {
    let (stage, exit_code) = match &e.kind {
        FailureKind::Spawn(_) => (WorktreeStage::Spawn, None),
        FailureKind::Io(_) => (WorktreeStage::Create, None),
        FailureKind::Exited(status) if e.log.text.contains(HOOK_FAILED) => {
            (WorktreeStage::Hook, status.code())
        }
        FailureKind::Exited(status) => (WorktreeStage::Create, status.code()),
        FailureKind::TimedOut => (WorktreeStage::Timeout, None),
        FailureKind::BadReceipt { .. } => (WorktreeStage::Parse, None),
    };
    WorktreeFailure {
        stage,
        message: e.to_string(),
        exit_code,
        output: e.log.text.clone(),
        truncated: e.log.truncated,
    }
}

/// Has the catalog read the project's worktrees again and waits until
/// their rows are queued for the global actor. `None` if the catalog
/// didn't answer in time.
pub(crate) fn refresh(shared: &Shared, root: &Path) -> Option<Loaded> {
    let (done, loaded) = mpsc::channel();
    shared.load(Load::waited(root, done));
    loaded.recv_timeout(REFRESH_TIMEOUT).ok()
}

/// Stores the result, allocating the session asked for on success.
fn conclude(
    shared: &Shared,
    op: &Op,
    made: Result<chasm_catalog::Created, WorktreeFailure>,
) -> Result<(ActResult, Option<SessionId>), String> {
    let allocated = match &made {
        Ok(made) if op.agent => {
            let cwd = made.working_directory.to_string_lossy();
            match allocate(shared, &cwd) {
                Ok(session) => Some(session),
                Err(reason) => {
                    // The worktree stays; only the agent is missing.
                    let message = match reason {
                        Rejection::Internal { message } => message,
                        other => format!("{other:?}"),
                    };
                    let failure = WorktreeFailure {
                        stage: WorktreeStage::Create,
                        message: format!(
                            "created {} but cannot start a session in it: {message}",
                            made.worktree_path.display()
                        ),
                        exit_code: None,
                        output: made.log.text.clone(),
                        truncated: made.log.truncated,
                    };
                    let result = rejected(Rejection::WorktreeFailed(failure));
                    return store(shared, op, result, None, None).map(|r| (r, None));
                }
            }
        }
        _ => None,
    };
    let result = match &made {
        Ok(made) => ActResult::Done {
            created: Some(Created::Worktree {
                path: made.worktree_path.to_string_lossy().into_owned(),
                session: allocated.as_ref().map(|(s, _)| *s),
            }),
            draft_rev: None,
        },
        Err(failure) => rejected(Rejection::WorktreeFailed(failure.clone())),
    };
    // The session gets a tab in the worktree that holds its directory, the
    // new one, as git lists it.
    let owner = match &allocated {
        Some((_, cwd)) => crate::layout::owner_of_dir(shared, Path::new(cwd)).unwrap_or_else(|e| {
            eprintln!("chasmd: no tab for the session in {cwd}: {e}");
            None
        }),
        None => None,
    };
    let result = store(shared, op, result, allocated.as_ref(), owner.as_ref())?;
    Ok((result, allocated.map(|(s, _)| s)))
}

/// In one transaction: the session's rows, if any, with its tab in `owner`,
/// the receipt, and the operation's row gone.
fn store(
    shared: &Shared,
    op: &Op,
    result: ActResult,
    session: Option<&(SessionId, String)>,
    owner: Option<&WorktreeRef>,
) -> Result<ActResult, String> {
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let now = now_ms();
    if let Some((session, cwd)) = session {
        command::insert_session(&tx, *session, cwd, Harness::Claude, false, now)
            .map_err(|e| e.to_string())?;
        if let Some(owner) = owner {
            crate::layout::place_new_session(&tx, owner, *session).map_err(|e| e.to_string())?;
        }
        if let Some(text) = &op.prompt {
            command::queue(
                &tx,
                op.action_id,
                &session.to_string(),
                text,
                &[],
                SendMode::Queue,
                now,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    finish(&tx, op.action_id, &op.hash, &result).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(result)
}

fn finish(
    tx: &Connection,
    action_id: ActionId,
    hash: &[u8],
    result: &ActResult,
) -> rusqlite::Result<()> {
    command::store_receipt(tx, action_id, hash, result)?;
    tx.execute(
        "DELETE FROM worktree_ops WHERE action_id = ?1",
        [action_id.to_string()],
    )?;
    Ok(())
}

/// A `worktree_ops` row: action ID, payload hash, root and branch.
type OpRow = (String, Vec<u8>, String, String);

/// Concludes every operation a previous chasmd stopped during, before any
/// action is taken. Returns what it couldn't do.
pub fn reconcile(shared: &Shared) -> Vec<String> {
    let rows: rusqlite::Result<Vec<OpRow>> = shared.with_db(|db| {
        db.prepare("SELECT action_id, payload_hash, root, branch FROM worktree_ops")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect()
    });
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => return vec![format!("cannot list worktree operations: {e}")],
    };
    let mut errors = Vec::new();
    for (action_id, hash, root, branch) in rows {
        let Ok(id) = action_id.parse::<ActionId>() else {
            errors.push(format!(
                "worktree operation {action_id:?} has a bad action ID"
            ));
            continue;
        };
        let found = tools()
            .and_then(|tools| Catalog::load(&tools, Path::new(&root)).map_err(|e| e.to_string()))
            .map(|catalog| {
                catalog
                    .worktrees
                    .into_iter()
                    .find(|w| w.branch_name() == Some(branch.as_str()))
                    .map(|w| w.path)
            });
        let message = match found {
            Ok(Some(path)) => format!(
                "chasmd stopped while workmux ran; {} exists on branch {branch}, \
                 but its hooks may not have finished",
                path.display()
            ),
            Ok(None) => {
                format!("chasmd stopped while workmux ran; no worktree is on branch {branch}")
            }
            Err(e) => {
                format!("chasmd stopped while workmux ran; cannot list the worktrees of {root}: {e}")
            }
        };
        let result = failure(WorktreeStage::Create, message);
        let stored = (|| {
            let mut db = shared.db();
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            finish(&tx, id, &hash, &result)?;
            tx.commit()
        })();
        if let Err(e) = stored {
            errors.push(format!(
                "cannot conclude worktree operation {action_id}: {e}"
            ));
        }
        shared.load(Load::path(root));
    }
    errors
}
