//! Durable idempotent execution of [`Action::LaunchRemote`] and
//! [`Action::CancelLaunch`], backed by the `launch_requests` table added in
//! migration `0049_remote_servers.sql`.
//!
//! State machine (first durable decision wins):
//! - `preparing`: logical `request_id` reserved with its canonical digest,
//!   target branch/worktree uniqueness (enforced by partial unique indexes).
//! - `setting_up`: worktree created and setup steps run once, checkpointing
//!   each completed step and marking hooks in flight before spawning them so
//!   an uncertain hook is never re-executed automatically on retry or restart.
//! - `accepted`: session row, launch settings, layout tab, first prompt, and
//!   launch acceptance committed in ONE `IMMEDIATE` SQLite transaction.
//! - `refused` / `canceled`: terminal outcomes; `canceled` excludes any later
//!   acceptance, and `CancelLaunch` after `accepted` leaves it accepted.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chasm_model::{ActionId, ApprovalMode, Attachment};
use chasm_protocol::{
    ActResult, Created, LaunchRequestId, LaunchStatus, LaunchTarget, ProjectId, Rejection,
    RemoteLaunch, SendMode, WorktreeRef,
};
use chasm_shim_protocol::MAX_WRITE;
use chasm_worktree::{CreatePlan, CreateRequest, FailKind, Step, StepCtx, create};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::command::{self, Prompt, allocate, rejected};
use crate::publish::global::GlobalMsg;
use crate::{Shared, now_ms};

/// Per-daemon registry serializing concurrent attempts for the same logical
/// [`LaunchRequestId`] and propagating cancellation flags to active runners.
#[derive(Default)]
pub(crate) struct LaunchGuard {
    entries: Mutex<HashMap<ActionId, Arc<Entry>>>,
}

struct Entry {
    exec: Mutex<()>,
    stop: Arc<AtomicBool>,
}

impl LaunchGuard {
    fn entry(&self, request_id: LaunchRequestId) -> Arc<Entry> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(request_id.0)
            .or_insert_with(|| {
                Arc::new(Entry {
                    exec: Mutex::new(()),
                    stop: Arc::new(AtomicBool::new(false)),
                })
            })
            .clone()
    }

    pub(crate) fn signal_cancel(&self, request_id: LaunchRequestId) {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get(&request_id.0) {
            entry.stop.store(true, Ordering::Release);
        }
    }

    /// True if a launch runner is currently executing on `path`.
    fn remove_if_idle(&self, request_id: LaunchRequestId) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get(&request_id.0)
            && Arc::strong_count(entry) == 2
        {
            map.remove(&request_id.0);
        }
    }
}

/// Durable reservation stored in `launch_requests.reservation_json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum Reservation {
    Existing {
        profile_id: String,
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    NewWorktree {
        profile_id: String,
        plan: Box<CreatePlan>,
        #[serde(default)]
        completed_steps: usize,
        /// Hook step index recorded durably before execution; if still set on
        /// replay or restart, the hook's outcome is unknown and it must never
        /// be repeated automatically.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        in_flight_hook: Option<usize>,
    },
}

#[derive(Serialize)]
struct CanonicalLaunch<'a> {
    request_id: LaunchRequestId,
    store_id: &'a str,
    channel: &'a str,
    project: &'a ProjectId,
    target: &'a LaunchTarget,
    agent: &'a chasm_protocol::LaunchAgent,
    prompt: &'a str,
    attachments: &'a [Attachment],
    snapshot: &'a Option<String>,
    // Omit when false so pre-upgrade canonical digests remain byte-identical.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    trust_setup: bool,
}

/// Computes the canonical lowercase SHA-256 hex digest of a decoded
/// [`RemoteLaunch`], excluding `digest` itself.
pub(crate) fn canonical_digest(launch: &RemoteLaunch) -> String {
    let canonical = CanonicalLaunch {
        request_id: launch.request_id,
        store_id: &launch.store_id,
        channel: &launch.channel,
        project: &launch.project,
        target: &launch.target,
        agent: &launch.agent,
        prompt: &launch.prompt,
        attachments: &launch.attachments,
        snapshot: &launch.snapshot,
        trust_setup: launch.trust_setup,
    };
    let encoded = serde_json::to_vec(&canonical).expect("RemoteLaunch encodes canonically");
    let hash = Sha256::digest(&encoded);
    let mut hex = String::with_capacity(hash.len() * 2);
    for byte in hash {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn check_store(shared: &Shared, store_id: &str, channel: &str) -> Result<(), Rejection> {
    if store_id != shared.store_id || channel != shared.paths.channel.to_string() {
        return Err(Rejection::WrongStore {});
    }
    Ok(())
}

fn created(request_id: LaunchRequestId, status: LaunchStatus) -> Option<Created> {
    Some(Created::Launch {
        request_id,
        status: Box::new(status),
    })
}

/// Borrowed serialization mirror of `Reservation::NewWorktree` so setup
/// step checkpoints avoid cloning `CreatePlan` twice per step while
/// emitting byte-identical JSON.
#[derive(Serialize)]
enum ReservationRef<'a> {
    NewWorktree {
        profile_id: &'a str,
        plan: &'a CreatePlan,
        completed_steps: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        in_flight_hook: Option<usize>,
    },
}

/// Outcome of a conditional launch step checkpoint write.
#[must_use]
enum Transition<T> {
    Applied(T),
    Superseded(LaunchStatus),
}

fn launch_act_result(request_id: LaunchRequestId, status: LaunchStatus) -> (ActResult, bool) {
    let terminal = is_terminal(&status);
    (
        ActResult::Done {
            created: created(request_id, status),
            draft_rev: None,
        },
        terminal,
    )
}

fn is_terminal(status: &LaunchStatus) -> bool {
    matches!(
        status,
        LaunchStatus::Accepted { .. }
            | LaunchStatus::Refused { .. }
            | LaunchStatus::Canceled { .. }
    )
}

/// Executes [`chasm_protocol::Action::CancelLaunch`]. Returns `Ok((result, true))`
/// when `result` is terminal and eligible for an action receipt.
pub(crate) fn cancel(
    shared: &Arc<Shared>,
    store_id: &str,
    channel: &str,
    request_id: LaunchRequestId,
) -> (ActResult, bool) {
    if let Err(reason) = check_store(shared, store_id, channel) {
        return (rejected(reason), true);
    }
    let id = request_id.0.to_string();
    let now = now_ms();
    let res = (|| -> Result<LaunchStatus, String> {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let changed = tx
            .execute(
                "INSERT INTO launch_requests (request_id, digest, state, created_at, updated_at) \
                 VALUES (?1, NULL, 'canceled', ?2, ?2) \
                 ON CONFLICT(request_id) DO UPDATE SET \
                   state = 'canceled', \
                   updated_at = excluded.updated_at \
                 WHERE launch_requests.state IN ('preparing', 'setting_up')",
                params![id, now],
            )
            .map_err(|e| e.to_string())?;
        if changed > 0 {
            crate::transfer::cancel_for_launch(&tx, request_id, now).map_err(|e| e.to_string())?;
        }
        let status = crate::remote::launch_status(&tx, request_id).map_err(|e| format!("{e:?}"))?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(status)
    })();
    match res {
        Ok(status) => {
            if matches!(status, LaunchStatus::Canceled { .. }) {
                shared.launches.signal_cancel(request_id);
            }
            launch_act_result(request_id, status)
        }
        Err(message) => (rejected(Rejection::Internal { message }), false),
    }
}

/// Executes [`chasm_protocol::Action::LaunchRemote`]. Returns `(result, cacheable)`
/// where `cacheable` is true only for terminal outcomes or non-mutating
/// rejections (`WrongStore`, `PayloadMismatch`). Non-terminal `Preparing` /
/// `SettingUp` snapshots are never frozen into `receipts`.
pub(crate) fn launch(shared: &Arc<Shared>, launch: &RemoteLaunch) -> (ActResult, bool) {
    if let Err(reason) = check_store(shared, &launch.store_id, &launch.channel) {
        return (rejected(reason), true);
    }
    let digest = canonical_digest(launch);
    if let Some(supplied) = &launch.digest
        && supplied != &digest
    {
        return (rejected(Rejection::PayloadMismatch {}), true);
    }
    let entry = shared.launches.entry(launch.request_id);
    let _guard = entry.exec.lock().unwrap_or_else(|e| e.into_inner());
    // Clear any stale flag only when we have verified the row is not canceled.
    let outcome = run_launch(shared, launch, &digest, &entry.stop);
    shared.launches.remove_if_idle(launch.request_id);
    // The worktree a launch left is listed, for the user to open it.
    let left = match &outcome {
        Ok(LaunchStatus::Refused { left, .. } | LaunchStatus::Canceled { left }) => left.is_some(),
        Ok(LaunchStatus::SettingUp { .. }) => true,
        _ => false,
    };
    if left && let Ok(Some(project)) = crate::worktree::project_of(shared, &launch.project) {
        let _ = crate::worktree::refresh(shared, &project.root);
    }
    match outcome {
        Ok(status) => launch_act_result(launch.request_id, status),
        Err(reason) => {
            let cacheable = matches!(
                reason,
                Rejection::WrongStore {} | Rejection::PayloadMismatch {}
            );
            (rejected(reason), cacheable)
        }
    }
}

/// Startup reconciliation:
/// - Marks any `setting_up` launch with an in-flight hook as
///   `hook:{index}:uncertain` (and leaves already-`:uncertain` rows alone) so
///   replays never silently repeat a hook whose outcome was lost during
///   shutdown or crash.
/// - Transitions interrupted `preparing` and non-hook `setting_up` rows to
///   terminal `'refused'` with an actionable retry message and releases any
///   bound transfer reservations so callers never hang in `Starting` forever.
pub(crate) fn reconcile(shared: &Shared) -> Vec<String> {
    let mut errors = Vec::new();
    let rows = shared.with_db(|db| {
        db.prepare(
            "SELECT request_id, state, setup_step, reservation_json FROM launch_requests \
             WHERE state IN ('preparing', 'setting_up')",
        )?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
    });
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return vec![format!("cannot list pending launch requests: {e}")],
    };
    let now = now_ms();
    for (req_id, state, setup_step, res_json) in rows {
        if state == "setting_up" {
            if let Some(index) = res_json
                .as_deref()
                .and_then(|j| serde_json::from_str::<Reservation>(j).ok())
                .and_then(|r| match r {
                    Reservation::NewWorktree { in_flight_hook, .. } => in_flight_hook,
                    Reservation::Existing { .. } => None,
                })
            {
                let step = format!("hook:{index}:uncertain");
                if let Err(e) = shared.with_db(|db| {
                    db.execute(
                        "UPDATE launch_requests SET setup_step = ?2, updated_at = ?3 \
                         WHERE request_id = ?1 AND state = 'setting_up'",
                        params![req_id, step, now],
                    )
                }) {
                    errors.push(format!(
                        "cannot mark uncertain hook for launch {req_id}: {e}"
                    ));
                }
                continue;
            }
            if setup_step
                .as_deref()
                .is_some_and(|s| s.ends_with(":uncertain"))
            {
                continue;
            }
        }
        let reason = "Chasm restarted on the server before the agent started";
        let res = (|| -> rusqlite::Result<()> {
            let mut db = shared.db();
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let changed = tx.execute(
                "UPDATE launch_requests \
                 SET state = 'refused', error = ?2, updated_at = ?3 \
                 WHERE request_id = ?1 AND state IN ('preparing', 'setting_up')",
                params![req_id, reason, now],
            )?;
            if changed > 0
                && let Ok(parsed) = req_id.parse::<ActionId>()
            {
                crate::transfer::fail_for_launch(
                    &tx,
                    LaunchRequestId(parsed),
                    "Interrupted",
                    reason,
                    now,
                )?;
            }
            tx.commit()
        })();
        if let Err(e) = res {
            errors.push(format!("cannot refuse interrupted launch {req_id}: {e}"));
        }
    }
    errors
}

fn load_existing(
    conn: &Connection,
    request_id: LaunchRequestId,
    digest: &str,
) -> Result<Option<(LaunchStatus, Option<String>)>, Rejection> {
    let row: Option<(Option<String>, Option<String>, crate::remote::LaunchRow)> = conn
        .query_row(
            "SELECT digest, reservation_json, state, project_id, branch, worktree_path, \
                    setup_step, session_id, prompt_action_id, error \
             FROM launch_requests WHERE request_id = ?1",
            [request_id.0.to_string()],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    crate::remote::LaunchRow {
                        state: r.get(2)?,
                        project_id: r.get(3)?,
                        branch: r.get(4)?,
                        worktree_path: r.get(5)?,
                        setup_step: r.get(6)?,
                        session_id: r.get(7)?,
                        prompt_id: r.get(8)?,
                        error: r.get(9)?,
                    },
                ))
            },
        )
        .optional()
        .map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
    let Some((stored_digest, reservation_json, launch_row)) = row else {
        return Ok(None);
    };
    // A pre-submission cancel tombstone has digest = NULL.
    if launch_row.state == "canceled" && stored_digest.is_none() {
        return Ok(Some((LaunchStatus::Canceled { left: None }, None)));
    }
    if stored_digest.as_deref() != Some(digest) {
        return Err(Rejection::PayloadMismatch {});
    }
    let status = crate::remote::project_launch_status(request_id, launch_row).map_err(|e| {
        Rejection::Internal {
            message: format!("{e:?}"),
        }
    })?;
    Ok(Some((status, reservation_json)))
}

/// Why a setup step failed, naming the step once: a hook's own message
/// starts with its command.
pub(crate) fn setup_failure(step: &Step, message: &str) -> String {
    match step {
        Step::Hook { .. } if message.starts_with('`') => format!("setup step {message}"),
        _ => format!("setup step {} failed: {message}", step.label()),
    }
}

fn store_refused(
    shared: &Shared,
    request_id: LaunchRequestId,
    digest: &str,
    project: Option<&ProjectId>,
    reason: String,
) -> Result<LaunchStatus, Rejection> {
    let id = request_id.0.to_string();
    let now = now_ms();
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
    if let Some((existing, _)) = load_existing(&tx, request_id, digest)?
        && is_terminal(&existing)
    {
        return Ok(existing);
    }
    let updated = tx
        .execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, error, created_at, updated_at) \
             VALUES (?1, ?2, 'refused', ?3, ?4, ?5, ?5) \
             ON CONFLICT(request_id) DO UPDATE SET \
               state = 'refused', \
               error = excluded.error, \
               updated_at = excluded.updated_at \
             WHERE launch_requests.state IN ('preparing', 'setting_up') \
               AND launch_requests.digest = excluded.digest",
            params![id, digest, project.map(|p| p.0.as_str()), reason, now],
        )
        .map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
    if updated > 0 {
        crate::transfer::fail_for_launch(&tx, request_id, "Internal", &reason, now).map_err(
            |e| Rejection::Internal {
                message: e.to_string(),
            },
        )?;
    }
    let status =
        crate::remote::launch_status(&tx, request_id).map_err(|e| Rejection::Internal {
            message: format!("{e:?}"),
        })?;
    tx.commit().map_err(|e| Rejection::Internal {
        message: e.to_string(),
    })?;
    Ok(status)
}

fn run_launch(
    shared: &Arc<Shared>,
    launch: &RemoteLaunch,
    digest: &str,
    stop: &Arc<AtomicBool>,
) -> Result<LaunchStatus, Rejection> {
    let request_id = launch.request_id;
    let id = request_id.0.to_string();

    // 1. Check for an existing durable record first.
    let existing = {
        let db = shared.db();
        load_existing(&db, request_id, digest)?
    };
    let (status, mut reservation) = match existing {
        Some((status, _)) if is_terminal(&status) => return Ok(status),
        Some((status, Some(res_json))) => {
            let res: Reservation =
                serde_json::from_str(&res_json).map_err(|e| Rejection::Internal {
                    message: format!("corrupt launch reservation {id}: {e}"),
                })?;
            (status, res)
        }
        Some((status, None)) => return Ok(status),
        None => {
            stop.store(false, Ordering::Release);
            // 2. Validate new launch inputs before reserving anything.
            if let Err(reason) = validate_new_launch(shared, launch) {
                return store_refused(shared, request_id, digest, Some(&launch.project), reason);
            }
            let reservation = match plan_reservation(shared, launch) {
                Ok(res) => res,
                Err(reason) => {
                    return store_refused(
                        shared,
                        request_id,
                        digest,
                        Some(&launch.project),
                        reason,
                    );
                }
            };
            let res_json =
                serde_json::to_string(&reservation).map_err(|e| Rejection::Internal {
                    message: e.to_string(),
                })?;
            let req_json = serde_json::to_string(launch).map_err(|e| Rejection::Internal {
                message: e.to_string(),
            })?;
            let (branch, worktree_path) = match &reservation {
                Reservation::Existing { path, branch, .. } => {
                    (branch.clone(), path.to_string_lossy().into_owned())
                }
                Reservation::NewWorktree { plan, .. } => (
                    Some(plan.branch.clone()),
                    plan.path.to_string_lossy().into_owned(),
                ),
            };
            let now = now_ms();
            let mut db = shared.db();
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| Rejection::Internal {
                    message: e.to_string(),
                })?;
            // Re-check inside the write transaction in case a concurrent
            // CancelLaunch or LaunchRemote committed while we planned.
            if let Some((status, res_json)) = load_existing(&tx, request_id, digest)? {
                tx.commit().ok();
                if is_terminal(&status) {
                    return Ok(status);
                }
                let res: Reservation =
                    serde_json::from_str(res_json.as_deref().ok_or_else(|| {
                        Rejection::Internal {
                            message: format!("launch {id} missing reservation_json"),
                        }
                    })?)
                    .map_err(|e| Rejection::Internal {
                        message: e.to_string(),
                    })?;
                (status, res)
            } else {
                if crate::worktree::op_holds(
                    &shared.worktree_ops,
                    &tx,
                    Path::new(&worktree_path),
                    None,
                )
                .map_err(|e| Rejection::Internal {
                    message: e.to_string(),
                })? {
                    let _ = tx.rollback();
                    drop(db);
                    return store_refused(
                        shared,
                        request_id,
                        digest,
                        Some(&launch.project),
                        format!("worktree {worktree_path} is busy with another operation"),
                    );
                }
                let inserted = tx.execute(
                    "INSERT INTO launch_requests \
                     (request_id, digest, state, project_id, branch, worktree_path, \
                      request_json, reservation_json, created_at, updated_at) \
                     VALUES (?1, ?2, 'preparing', ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                    params![
                        id,
                        digest,
                        launch.project.0,
                        branch,
                        worktree_path,
                        req_json,
                        res_json,
                        now,
                    ],
                );
                match inserted {
                    Ok(_) => {
                        if let Some(snapshot_id) = launch.snapshot.as_deref()
                            && let Err(msg) = crate::transfer::claim_for_launch(
                                &tx,
                                snapshot_id,
                                &launch.project,
                                request_id,
                                branch.as_deref().unwrap_or_default(),
                                &worktree_path,
                                now,
                            )
                        {
                            let _ = tx.rollback();
                            drop(db);
                            return store_refused(
                                shared,
                                request_id,
                                digest,
                                Some(&launch.project),
                                msg,
                            );
                        }
                        tx.commit().map_err(|e| Rejection::Internal {
                            message: e.to_string(),
                        })?;
                        let status = LaunchStatus::Preparing {
                            worktree: Some(WorktreeRef {
                                project: launch.project.clone(),
                                path: worktree_path,
                            }),
                            branch,
                        };
                        (status, reservation)
                    }
                    Err(rusqlite::Error::SqliteFailure(err, _))
                        if err.code == rusqlite::ErrorCode::ConstraintViolation =>
                    {
                        let _ = tx.rollback();
                        drop(db);
                        let msg = match &branch {
                            Some(b) => format!(
                                "branch {b:?} or worktree {worktree_path} is already reserved by another launch"
                            ),
                            None => format!(
                                "worktree {worktree_path} is already reserved by another launch"
                            ),
                        };
                        return store_refused(
                            shared,
                            request_id,
                            digest,
                            Some(&launch.project),
                            msg,
                        );
                    }
                    Err(e) => {
                        return Err(Rejection::Internal {
                            message: e.to_string(),
                        });
                    }
                }
            }
        }
    };

    if is_terminal(&status) {
        return Ok(status);
    }

    // 3. For NewWorktree, transition preparing -> setting_up and execute steps once.
    if let Reservation::NewWorktree {
        profile_id,
        plan,
        completed_steps,
        in_flight_hook,
    } = &mut reservation
    {
        // Refuse to re-run an uncertain hook whose outcome was never confirmed.
        if let Some(hook_idx) = *in_flight_hook {
            let step = format!("hook:{hook_idx}:uncertain");
            return match update_step(shared, request_id, digest, &step, None)? {
                Transition::Applied(()) => Ok(LaunchStatus::SettingUp {
                    worktree: Some(WorktreeRef {
                        project: launch.project.clone(),
                        path: plan.path.to_string_lossy().into_owned(),
                    }),
                    branch: Some(plan.branch.clone()),
                    step: Some(step),
                }),
                Transition::Superseded(status) => Ok(status),
            };
        }
        // Enter setting_up if still preparing.
        {
            let mut db = shared.db();
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| Rejection::Internal {
                    message: e.to_string(),
                })?;
            if let Some((cur, _)) = load_existing(&tx, request_id, digest)?
                && is_terminal(&cur)
            {
                return Ok(cur);
            }
            let now = now_ms();
            let updated = tx
                .execute(
                    "UPDATE launch_requests \
                     SET state = 'setting_up', \
                         setup_step = COALESCE(setup_step, 'worktree'), \
                         updated_at = ?2 \
                     WHERE request_id = ?1 AND state IN ('preparing', 'setting_up') AND digest = ?3",
                    params![id, now, digest],
                )
                .map_err(|e| Rejection::Internal {
                    message: e.to_string(),
                })?;
            if updated != 1 {
                return crate::remote::launch_status(&tx, request_id).map_err(|e| {
                    Rejection::Internal {
                        message: format!("{e:?}"),
                    }
                });
            }
            if launch.snapshot.is_some() {
                crate::transfer::setting_up_for_launch(&tx, request_id, "worktree", now).map_err(
                    |e| Rejection::Internal {
                        message: e.to_string(),
                    },
                )?;
            }
            tx.commit().map_err(|e| Rejection::Internal {
                message: e.to_string(),
            })?;
        }
        let profile = {
            let config = shared.settings.config();
            crate::profile::Profile::resolve(&config, profile_id)
                .map_err(|e| Rejection::Internal { message: e })?
        };
        let tools = crate::worktree::tools_for(shared, &profile)
            .map_err(|e| Rejection::Internal { message: e })?;
        let timeout = shared.settings.config().worktree.hook_timeout;

        for index in *completed_steps..plan.steps.len() {
            if stop.load(Ordering::Acquire) {
                let db = shared.db();
                return crate::remote::launch_status(&db, request_id).map_err(|e| {
                    Rejection::Internal {
                        message: format!("{e:?}"),
                    }
                });
            }
            {
                let db = shared.db();
                if let Some((cur, _)) = load_existing(&db, request_id, digest)?
                    && is_terminal(&cur)
                {
                    return Ok(cur);
                }
            }
            let step = &plan.steps[index];
            let (step_tag, hook_index) = match step {
                Step::Fetch { number } => (format!("fetch:{number}"), None),
                Step::FetchBranch { .. } => ("fetch_branch".to_owned(), None),
                Step::Worktree => ("worktree".to_owned(), None),
                Step::Restore => ("restore".to_owned(), None),
                Step::Files => ("files".to_owned(), None),
                Step::Hook { index: hi, .. } => (format!("hook:{hi}"), Some(*hi)),
                Step::Name => ("name".to_owned(), None),
            };
            let is_hook = hook_index.is_some();
            if let Some(hi) = hook_index {
                *in_flight_hook = Some(hi);
            }
            let running_json = serde_json::to_string(&ReservationRef::NewWorktree {
                profile_id,
                plan,
                completed_steps: *completed_steps,
                in_flight_hook: *in_flight_hook,
            })
            .map_err(|e| Rejection::Internal {
                message: e.to_string(),
            })?;
            let running_label = format!("{step_tag}:running");
            if let Transition::Superseded(status) = update_step(
                shared,
                request_id,
                digest,
                &running_label,
                Some(&running_json),
            )? {
                return Ok(status);
            }
            let mut on_line = |_line: &str| {};
            let mut on_spawn = |_pid: Option<u32>| {};
            let mut ctx = StepCtx {
                tools: &tools,
                timeout,
                stop: stop.as_ref(),
                on_line: &mut on_line,
                on_progress: &mut |_| {},
                on_spawn: &mut on_spawn,
            };
            let step_result = plan.run(index, &mut ctx);
            if let Err(err) = step_result {
                if stop.load(Ordering::Acquire) {
                    let db = shared.db();
                    return crate::remote::launch_status(&db, request_id).map_err(|e| {
                        Rejection::Internal {
                            message: format!("{e:?}"),
                        }
                    });
                }
                if is_hook && matches!(err.kind, FailKind::TimedOut | FailKind::Stopped) {
                    let uncertain = format!("{step_tag}:uncertain");
                    return match update_step(
                        shared,
                        request_id,
                        digest,
                        &uncertain,
                        Some(&running_json),
                    )? {
                        Transition::Applied(()) => Ok(LaunchStatus::SettingUp {
                            worktree: Some(WorktreeRef {
                                project: launch.project.clone(),
                                path: plan.path.to_string_lossy().into_owned(),
                            }),
                            branch: Some(plan.branch.clone()),
                            step: Some(uncertain),
                        }),
                        Transition::Superseded(status) => Ok(status),
                    };
                }
                // Known failure before acceptance: refuse terminally while preserving
                // any created worktree for diagnosis.
                return store_refused(
                    shared,
                    request_id,
                    digest,
                    Some(&launch.project),
                    setup_failure(step, &err.message),
                );
            }
            *in_flight_hook = None;
            *completed_steps = index + 1;
            let next_label = if *completed_steps >= plan.steps.len() {
                "ready".to_owned()
            } else {
                format!("{step_tag}:done")
            };
            let after_json = serde_json::to_string(&ReservationRef::NewWorktree {
                profile_id,
                plan,
                completed_steps: *completed_steps,
                in_flight_hook: None,
            })
            .map_err(|e| Rejection::Internal {
                message: e.to_string(),
            })?;
            if let Transition::Superseded(status) =
                update_step(shared, request_id, digest, &next_label, Some(&after_json))?
            {
                return Ok(status);
            }
        }
        // Refresh catalog so the new worktree is indexed for tab placement.
        let _ = crate::worktree::refresh(shared, &plan.main_root);
        // For snapshot-backed launches, verify branch, HEAD, and tracked
        // cleanliness after trusted setup before committing acceptance.
        if launch.snapshot.is_some() {
            let expected_tip = match &plan.source {
                chasm_worktree::Source::Transfer { tip, .. } => Some(tip.as_str()),
                _ => None,
            };
            if let Some(tip) = expected_tip {
                match chasm_worktree::transfer::check_post_setup_clean(
                    &tools,
                    &plan.path,
                    &plan.branch,
                    tip,
                ) {
                    Ok(modified) if !modified.is_empty() => {
                        return store_refused(
                            shared,
                            request_id,
                            digest,
                            Some(&launch.project),
                            format!(
                                "setup modified tracked files before dispatch: {}",
                                modified.join(", ")
                            ),
                        );
                    }
                    Ok(_) => {}
                    Err(e) => {
                        return store_refused(
                            shared,
                            request_id,
                            digest,
                            Some(&launch.project),
                            e.to_string(),
                        );
                    }
                }
            }
        }
    }

    // 4. Atomic acceptance: session + first prompt + launch receipt in ONE transaction.
    accept(shared, launch, digest, &reservation, stop)
}

fn update_step(
    shared: &Shared,
    request_id: LaunchRequestId,
    digest: &str,
    setup_step: &str,
    reservation_json: Option<&str>,
) -> Result<Transition<()>, Rejection> {
    let now = now_ms();
    let db = shared.db();
    let changed = if let Some(json) = reservation_json {
        db.execute(
            "UPDATE launch_requests \
             SET setup_step = ?2, reservation_json = ?3, updated_at = ?4 \
             WHERE request_id = ?1 AND state = 'setting_up' AND digest = ?5",
            params![request_id.0.to_string(), setup_step, json, now, digest],
        )
    } else {
        db.execute(
            "UPDATE launch_requests \
             SET setup_step = ?2, updated_at = ?3 \
             WHERE request_id = ?1 AND state = 'setting_up' AND digest = ?4",
            params![request_id.0.to_string(), setup_step, now, digest],
        )
    }
    .map_err(|e| Rejection::Internal {
        message: e.to_string(),
    })?;
    if changed == 1 {
        Ok(Transition::Applied(()))
    } else {
        let current =
            crate::remote::launch_status(&db, request_id).map_err(|e| Rejection::Internal {
                message: format!("{e:?}"),
            })?;
        Ok(Transition::Superseded(current))
    }
}

fn validate_new_launch(shared: &Shared, launch: &RemoteLaunch) -> Result<(), String> {
    if let Some(snapshot_id) = &launch.snapshot {
        match &launch.target {
            LaunchTarget::NewWorktree { start, base, .. } => {
                if start.as_deref().is_some_and(|s| !s.trim().is_empty())
                    || base.as_deref().is_some_and(|b| !b.trim().is_empty())
                {
                    return Err(
                        "snapshot launches cannot specify a separate start directory or base branch"
                            .into(),
                    );
                }
            }
            LaunchTarget::Existing { .. } => {
                return Err("snapshot launches require a new worktree target".into());
            }
        }
        crate::transfer::validate_for_launch(
            shared,
            snapshot_id,
            &launch.project,
            launch.request_id,
        )?;
    }
    let copied =
        |path| chasm_core::attachments::incoming_id(&shared.paths.data_dir, path).is_some();
    if (launch.attachments.iter())
        .filter_map(Attachment::path)
        .any(|path| !copied(path))
    {
        return Err("an attached file isn't on this server".into());
    }
    if launch.prompt.trim().is_empty() && launch.attachments.is_empty() {
        return Err("launch prompt cannot be empty".into());
    }
    let profile = crate::profile::of_project(shared, &launch.project)?;
    if let Some(requested_profile) = &launch.agent.profile
        && requested_profile != &profile.id
    {
        return Err(format!(
            "project {} uses profile {:?}, not {:?}",
            launch.project.0, profile.id, requested_profile
        ));
    }
    if launch.agent.tier.is_some() {
        return Err("speed tier overrides are not yet supported for remote launch".into());
    }
    let harness = launch.agent.harness;
    if harness == chasm_model::Harness::OpenCode
        && matches!(launch.agent.approvals, Some(ApprovalMode::Ask))
    {
        return Err("OpenCode does not support per-action approval prompts".into());
    }
    let driver = crate::harness::startable(harness, &profile).map_err(|r| format!("{r:?}"))?;
    if let Some(model) = &launch.agent.model {
        harness.check_model(model)?;
    }
    if let Some(effort) = &launch.agent.effort {
        harness.check_effort(effort)?;
    }
    crate::attach::check(&shared.paths, &launch.prompt, &launch.attachments)?;
    let probe_id = launch.request_id.0;
    if !crate::harness::prompt_fits(
        driver,
        probe_id,
        &crate::attach::content(&shared.paths, &launch.prompt, &launch.attachments),
        MAX_WRITE,
        &profile.harness_env(),
    ) {
        return Err(format!("the prompt is over the {MAX_WRITE}-byte limit"));
    }
    Ok(())
}

fn plan_reservation(shared: &Shared, launch: &RemoteLaunch) -> Result<Reservation, String> {
    let profile = crate::profile::of_project(shared, &launch.project)?;
    let tools = crate::worktree::tools_for(shared, &profile)?;
    match &launch.target {
        LaunchTarget::Existing { path } => {
            let raw = Path::new(path);
            if !raw.is_absolute() {
                return Err("existing path must be absolute".into());
            }
            let real = chasm_core::os::canonicalize(raw)
                .map_err(|e| format!("cannot access {path}: {e}"))?;
            if !real.is_dir() {
                return Err(format!("{path} is not a directory"));
            }
            let row: Option<(String, Option<String>, String)> = shared
                .with_db(|db| {
                    db.query_row(
                        "SELECT root, common_git_dir, kind FROM projects WHERE project_id = ?1",
                        [&launch.project.0],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()
                })
                .map_err(|e| e.to_string())?;
            let Some((root, common_git_dir, _kind)) = row else {
                return Err(format!("project {} not found", launch.project.0));
            };
            let branch = if let Some(git_dir) = common_git_dir {
                let catalog =
                    chasm_catalog::Catalog::load(&tools, &real).map_err(|e| e.to_string())?;
                if catalog.project.git_dir != Path::new(&git_dir) {
                    return Err(format!(
                        "{path} does not belong to project {}",
                        launch.project.0
                    ));
                }
                catalog
                    .worktrees
                    .iter()
                    .filter(|w| w.path == real || real.starts_with(&w.path))
                    .max_by_key(|w| w.path.components().count())
                    .and_then(|w| w.branch_name().map(str::to_owned))
            } else {
                let proj_root =
                    chasm_core::os::canonicalize(&root).unwrap_or_else(|_| PathBuf::from(&root));
                if real != proj_root {
                    return Err(format!(
                        "{path} does not match folder project {}",
                        launch.project.0
                    ));
                }
                None
            };
            Ok(Reservation::Existing {
                profile_id: profile.id,
                path: real,
                branch,
            })
        }
        LaunchTarget::NewWorktree { start, base, name } => {
            let Some(project) = crate::worktree::project_of(shared, &launch.project)? else {
                return Err(format!("project {} not found", launch.project.0));
            };
            let requested = start.as_ref().map(|p| project.root.join(p));
            let start_dir = requested.as_deref().unwrap_or(&project.root);
            if start_dir != project.root
                && (!start_dir.is_dir()
                    || chasm_catalog::Catalog::load(&tools, start_dir)
                        .map_err(|e| e.to_string())?
                        .project
                        .git_dir
                        != project.git_dir)
            {
                return Err("starting directory is outside this project".into());
            }
            let config = create::config(&tools, &project, start_dir)?;
            let branch_name = name.as_deref().map(str::trim).filter(|b| !b.is_empty());
            let base_name = base.as_deref().map(str::trim).filter(|b| !b.is_empty());
            // Deterministic fallback branch name tied to request_id when omitted.
            let generated = if branch_name.is_none() {
                let id_str = launch.request_id.0.to_string().to_ascii_lowercase();
                let suffix = &id_str[id_str.len().saturating_sub(8)..];
                Some(format!("remote-{suffix}"))
            } else {
                None
            };
            let plan = if let Some(snapshot_id) = &launch.snapshot {
                let rec = crate::transfer::validate_for_launch(
                    shared,
                    snapshot_id,
                    &launch.project,
                    launch.request_id,
                )?;
                let branch = branch_name
                    .map(str::to_owned)
                    .or(generated)
                    .ok_or_else(|| "snapshot launch requires a branch name".to_owned())?;
                let ref_name = rec
                    .ref_name
                    .ok_or_else(|| "transfer snapshot missing ref_name".to_owned())?;
                let tip = rec
                    .transport_tip
                    .ok_or_else(|| "transfer snapshot missing transport_tip".to_owned())?;
                create::plan_transfer(
                    &tools,
                    &project,
                    &branch,
                    snapshot_id,
                    &ref_name,
                    &tip,
                    false,
                    None,
                    None,
                    launch.trust_setup,
                )?
            } else {
                let req = CreateRequest {
                    branch: branch_name,
                    generated: generated.as_deref(),
                    base: base_name,
                    start: Some(start_dir),
                };
                create::plan_with_config(&tools, &project, &req, config)?
            };
            Ok(Reservation::NewWorktree {
                profile_id: profile.id,
                plan: Box::new(plan),
                completed_steps: 0,
                in_flight_hook: None,
            })
        }
    }
}

fn accept(
    shared: &Arc<Shared>,
    launch: &RemoteLaunch,
    digest: &str,
    reservation: &Reservation,
    stop: &Arc<AtomicBool>,
) -> Result<LaunchStatus, Rejection> {
    let request_id = launch.request_id;
    let id = request_id.0.to_string();
    let (profile_id, worktree_path, working_dir, branch) = match reservation {
        Reservation::Existing {
            profile_id,
            path,
            branch,
        } => (
            profile_id.as_str(),
            path.as_path(),
            path.as_path(),
            branch.clone(),
        ),
        Reservation::NewWorktree {
            profile_id, plan, ..
        } => (
            profile_id.as_str(),
            plan.path.as_path(),
            plan.working_dir(),
            Some(plan.branch.clone()),
        ),
    };
    let profile = {
        let config = shared.settings.config();
        crate::profile::Profile::resolve(&config, profile_id)
            .map_err(|e| Rejection::Internal { message: e })?
    };
    let (session, cwd, profile) = allocate(shared, &working_dir.to_string_lossy(), &profile)?;
    let owner = crate::layout::owner_of_dir(shared, Path::new(&cwd)).unwrap_or_else(|e| {
        eprintln!("chasmd: no tab for remote launch session in {cwd}: {e}");
        None
    });
    let harness = launch.agent.harness;
    // A mode chosen says by itself whether it asks.
    let ask_approvals =
        launch.agent.mode.is_none() && matches!(launch.agent.approvals, Some(ApprovalMode::Ask));
    let default_mode = launch
        .agent
        .mode
        .or_else(|| command::default_mode(shared, harness));
    let prompt_action_id = ActionId(ulid::Ulid::generate());
    let wt_str = worktree_path.to_string_lossy().into_owned();
    let now = now_ms();

    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
    if stop.load(Ordering::Acquire)
        && let Some((cur, _)) = load_existing(&tx, request_id, digest)?
    {
        return Ok(cur);
    }
    if let Some((cur, _)) = load_existing(&tx, request_id, digest)?
        && is_terminal(&cur)
    {
        return Ok(cur);
    }
    if !crate::worktree::still_in(&tx, &launch.project, &profile).map_err(|e| {
        Rejection::Internal {
            message: e.to_string(),
        }
    })? {
        let msg = "the project moved to another profile";
        let changed = tx
            .execute(
                "UPDATE launch_requests SET state = 'refused', error = ?2, updated_at = ?3 \
                 WHERE request_id = ?1 AND state IN ('preparing', 'setting_up') AND digest = ?4",
                params![id, msg, now, digest],
            )
            .map_err(|e| Rejection::Internal {
                message: e.to_string(),
            })?;
        if changed > 0 {
            crate::transfer::fail_for_launch(&tx, request_id, "Internal", msg, now).map_err(
                |e| Rejection::Internal {
                    message: e.to_string(),
                },
            )?;
        }
        let status =
            crate::remote::launch_status(&tx, request_id).map_err(|e| Rejection::Internal {
                message: format!("{e:?}"),
            })?;
        tx.commit().map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
        return Ok(status);
    }
    command::insert_session(&tx, session, &profile, &cwd, harness, ask_approvals, now).map_err(
        |e| Rejection::Internal {
            message: e.to_string(),
        },
    )?;
    command::start_mode(&tx, session, harness, ask_approvals, default_mode).map_err(|e| {
        Rejection::Internal {
            message: e.to_string(),
        }
    })?;
    command::start_choices(
        &tx,
        session,
        launch.agent.model.as_deref(),
        launch.agent.effort.as_deref(),
        prompt_action_id,
    )
    .map_err(|e| Rejection::Internal {
        message: e.to_string(),
    })?;
    if let Some(owner) = &owner {
        crate::layout::place_new_session(&tx, owner, session).map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
        command::remember_harness(&tx, &owner.project, harness).map_err(|e| {
            Rejection::Internal {
                message: e.to_string(),
            }
        })?;
    }
    command::queue(
        &tx,
        now,
        Prompt {
            action_id: prompt_action_id,
            session: &session.to_string(),
            text: &launch.prompt,
            attachments: &launch.attachments,
            mode: SendMode::Queue,
            from: None,
        },
    )
    .map_err(|e| Rejection::Internal {
        message: e.to_string(),
    })?;
    let changed = tx
        .execute(
            "UPDATE launch_requests \
             SET state = 'accepted', \
                 session_id = ?2, \
                 prompt_action_id = ?3, \
                 worktree_path = ?4, \
                 branch = ?5, \
                 setup_step = 'accepted', \
                 updated_at = ?6 \
             WHERE request_id = ?1 \
               AND state IN ('preparing', 'setting_up') \
               AND digest = ?7",
            params![
                id,
                session.to_string(),
                prompt_action_id.to_string(),
                wt_str,
                branch,
                now,
                digest,
            ],
        )
        .map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
    if changed != 1 {
        let cur =
            crate::remote::launch_status(&tx, request_id).map_err(|e| Rejection::Internal {
                message: format!("{e:?}"),
            })?;
        drop(tx);
        return Ok(cur);
    }
    if launch.snapshot.is_some() {
        let completed =
            crate::transfer::complete_for_launch(&tx, request_id, branch.as_deref(), &wt_str, now)
                .map_err(|e| Rejection::Internal {
                    message: e.to_string(),
                })?;
        if completed != 1 {
            return Err(Rejection::Internal {
                message: format!(
                    "bound transfer for launch {} was not active during acceptance",
                    request_id.0
                ),
            });
        }
    }
    tx.commit().map_err(|e| Rejection::Internal {
        message: e.to_string(),
    })?;
    drop(db);

    shared.publish(GlobalMsg::Session(session));
    shared.publish(GlobalMsg::Workspace);
    shared.publish(GlobalMsg::Projects);
    shared.poke(&session.to_string());

    Ok(LaunchStatus::Accepted {
        session,
        prompt: prompt_action_id,
        worktree: WorktreeRef {
            project: launch.project.clone(),
            path: wt_str,
        },
        branch,
    })
}

/// Checks if any `launch_requests` row in `preparing` or `setting_up` reserves
/// `path` or an overlapping parent/child directory.
pub(crate) fn path_reserved(db: &Connection, path: &Path) -> rusqlite::Result<bool> {
    let mut stmt = db.prepare_cached(
        "SELECT worktree_path FROM launch_requests \
         WHERE state IN ('preparing', 'setting_up') AND worktree_path IS NOT NULL",
    )?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.iter().any(|p| {
        let reserved = Path::new(p);
        reserved.starts_with(path) || path.starts_with(reserved)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::Harness;
    use chasm_protocol::LaunchAgent;

    fn sample_launch(request_id: LaunchRequestId, prompt: &str) -> RemoteLaunch {
        RemoteLaunch {
            request_id,
            store_id: "store-1".into(),
            channel: "test-ch".into(),
            digest: None,
            project: ProjectId("p1".into()),
            target: LaunchTarget::Existing {
                path: "/srv/repo".into(),
            },
            agent: LaunchAgent {
                harness: Harness::Claude,
                profile: None,
                model: None,
                effort: None,
                mode: None,
                approvals: None,
                tier: None,
                confirm_tier: false,
            },
            prompt: prompt.into(),
            attachments: Vec::new(),
            snapshot: None,
            trust_setup: false,
        }
    }

    #[test]
    fn a_setup_failure_names_its_step_once() {
        let hook = Step::Hook {
            index: 0,
            command: "just setup".into(),
        };
        let failed = "`just setup` failed (exit status: 1)";
        assert_eq!(setup_failure(&hook, failed), format!("setup step {failed}"));
        assert_eq!(
            setup_failure(&hook, "cannot start sh: gone"),
            "setup step just setup failed: cannot start sh: gone"
        );
        assert_eq!(
            setup_failure(&Step::Files, "no space"),
            "setup step Copy and link files failed: no space"
        );
    }

    #[test]
    fn canonical_digest_ignores_supplied_digest_and_changes_on_payload_change() {
        let id = LaunchRequestId("01ARZ3NDEKTSV4RRFFQ69G5FA1".parse().unwrap());
        let mut a = sample_launch(id, "hello world");
        let mut b = a.clone();
        b.digest = Some("deadbeef".into());
        assert_eq!(canonical_digest(&a), canonical_digest(&b));

        a.prompt = "different prompt".into();
        assert_ne!(canonical_digest(&a), canonical_digest(&b));

        let mut c = b.clone();
        c.trust_setup = true;
        assert_ne!(canonical_digest(&b), canonical_digest(&c));

        // Digest with trust_setup=false must match the pre-upgrade canonical JSON
        // (which omitted the `trust_setup` field entirely).
        #[derive(Serialize)]
        struct LegacyCanonical<'a> {
            request_id: LaunchRequestId,
            store_id: &'a str,
            channel: &'a str,
            project: &'a ProjectId,
            target: &'a LaunchTarget,
            agent: &'a LaunchAgent,
            prompt: &'a str,
            attachments: &'a [Attachment],
            snapshot: &'a Option<String>,
        }
        let legacy_json = serde_json::to_vec(&LegacyCanonical {
            request_id: b.request_id,
            store_id: &b.store_id,
            channel: &b.channel,
            project: &b.project,
            target: &b.target,
            agent: &b.agent,
            prompt: &b.prompt,
            attachments: &b.attachments,
            snapshot: &b.snapshot,
        })
        .unwrap();
        let legacy_hex: String = Sha256::digest(&legacy_json)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(canonical_digest(&b), legacy_hex);
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@e")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@e")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn test_daemon(
        tag: &str,
    ) -> (
        tempfile::TempDir,
        chasm_run::procs::ChannelGuard,
        crate::Daemon,
        ProjectId,
        PathBuf,
    ) {
        use chasm_core::channel::{Channel, ChannelPaths};
        let home = tempfile::tempdir().unwrap();
        let channel = Channel::parse(&format!("test-rl-{tag}-{}", std::process::id())).unwrap();
        // SAFETY: no preconditions.
        let uid = unsafe { libc::getuid() };
        let paths = ChannelPaths::new(channel, home.path(), uid);
        let guard = chasm_run::procs::ChannelGuard::new(paths.clone());
        let daemon = crate::Daemon::start(paths).unwrap();
        // Install a disposable fake `claude` on a configured `default` profile's
        // PATH so unit tests do not depend on a host Claude installation.
        let fake_bin = home.path().join("bin");
        std::fs::create_dir(&fake_bin).unwrap();
        std::fs::create_dir(home.path().join(".claude")).unwrap();
        let fake_claude = fake_bin.join("claude");
        std::fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path_env = match std::env::var("PATH") {
            Ok(p) if !p.is_empty() => format!("{}:{p}", fake_bin.display()),
            _ => fake_bin.display().to_string(),
        };
        let yaml = format!(
            "profiles:\n  default:\n    default: true\n    env:\n      PATH: {:?}\n",
            path_env
        );
        let cfg = chasm_config::parse(&yaml, "stable", home.path())
            .config
            .expect("valid test profile config");
        daemon.shared().settings.set_config(cfg);
        let repo = home.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .current_dir(&repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "T")
                .env("GIT_AUTHOR_EMAIL", "t@e")
                .env("GIT_COMMITTER_NAME", "T")
                .env("GIT_COMMITTER_EMAIL", "t@e")
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README"), "init\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let real = chasm_core::os::canonicalize(&repo).unwrap();
        let git_dir = real.join(".git");
        let project = ProjectId("p1".into());
        daemon.shared().with_db(|db| {
            db.execute(
                "INSERT INTO projects (project_id, name, root, common_git_dir, profile_id, kind, created_at) \
                 VALUES (?1, 'repo', ?2, ?3, 'default', 'git', 1)",
                params![
                    project.0,
                    real.to_string_lossy(),
                    git_dir.to_string_lossy(),
                ],
            )
            .unwrap();
        });
        (home, guard, daemon, project, real)
    }

    fn req_id(n: u8) -> LaunchRequestId {
        let ch = if n < 10 { b'0' + n } else { b'A' + (n - 10) } as char;
        LaunchRequestId(format!("01ARZ3NDEKTSV4RRFFQ69G5FC{ch}").parse().unwrap())
    }

    #[test]
    fn launch_validates_store_digest_attachments_and_cancel_tombstones() {
        let (_home, _guard, daemon, project, repo) = test_daemon("validate");
        let shared = daemon.shared();
        let store = shared.store_id.clone();
        let channel = shared.paths.channel.to_string();

        // Wrong store_id / channel rejected without mutating launch_requests.
        let mut wrong = sample_launch(req_id(1), "hi");
        wrong.store_id = "other".into();
        wrong.channel = channel.clone();
        wrong.project = project.clone();
        wrong.target = LaunchTarget::Existing {
            path: repo.to_string_lossy().into_owned(),
        };
        let (res, cacheable) = launch(shared, &wrong);
        assert!(cacheable);
        assert_eq!(res, rejected(Rejection::WrongStore {}));
        assert_eq!(
            shared.with_db(|db| crate::remote::launch_status(db, req_id(1)).unwrap()),
            LaunchStatus::Missing {}
        );

        // Supplied digest mismatch rejected without mutating launch_requests.
        let mut bad_digest = sample_launch(req_id(2), "hi");
        bad_digest.store_id = store.clone();
        bad_digest.channel = channel.clone();
        bad_digest.project = project.clone();
        bad_digest.digest = Some("0000".into());
        let (res, _) = launch(shared, &bad_digest);
        assert_eq!(res, rejected(Rejection::PayloadMismatch {}));
        assert_eq!(
            shared.with_db(|db| crate::remote::launch_status(db, req_id(2)).unwrap()),
            LaunchStatus::Missing {}
        );

        // Path-backed video attachment is refused terminally.
        let mut video = sample_launch(req_id(3), "look");
        video.store_id = store.clone();
        video.channel = channel.clone();
        video.project = project.clone();
        video.target = LaunchTarget::Existing {
            path: repo.to_string_lossy().into_owned(),
        };
        video.attachments.push(Attachment::Video {
            path: "/local/clip.mp4".into(),
            bytes: 10,
            duration_ms: None,
            poster: None,
            origin: None,
        });
        let (res, cacheable) = launch(shared, &video);
        assert!(cacheable);
        assert!(matches!(
            res,
            ActResult::Done {
                created: Some(Created::Launch { status, .. }),
                ..
            } if matches!(*status, LaunchStatus::Refused { .. })
        ));

        // Snapshot reference is refused until transfer exists.
        let mut snap = sample_launch(req_id(4), "hi");
        snap.store_id = store.clone();
        snap.channel = channel.clone();
        snap.project = project.clone();
        snap.snapshot = Some("snap-1".into());
        let (res, _) = launch(shared, &snap);
        assert!(matches!(
            res,
            ActResult::Done {
                created: Some(Created::Launch { status, .. }),
                ..
            } if matches!(*status, LaunchStatus::Refused { .. })
        ));

        // Pre-submission cancel tombstone prevents later acceptance.
        let (res, _) = cancel(shared, &store, &channel, req_id(5));
        assert!(matches!(
            res,
            ActResult::Done {
                created: Some(Created::Launch { status, .. }),
                ..
            } if matches!(*status, LaunchStatus::Canceled { .. })
        ));
        let mut late = sample_launch(req_id(5), "too late");
        late.store_id = store;
        late.channel = channel;
        late.project = project;
        late.target = LaunchTarget::Existing {
            path: repo.to_string_lossy().into_owned(),
        };
        let (res, _) = launch(shared, &late);
        assert!(matches!(
            res,
            ActResult::Done {
                created: Some(Created::Launch { status, .. }),
                ..
            } if matches!(*status, LaunchStatus::Canceled { .. })
        ));
    }

    #[test]
    fn existing_launch_accepts_once_and_rejects_digest_reuse_and_post_accept_cancel() {
        let (_home, _guard, daemon, project, repo) = test_daemon("existing");
        let shared = daemon.shared();
        let store = shared.store_id.clone();
        let channel = shared.paths.channel.to_string();

        // Point harness at a trivial executable so `startable` succeeds.
        let mut req = sample_launch(req_id(1), "first prompt");
        req.store_id = store.clone();
        req.channel = channel.clone();
        req.project = project.clone();
        req.target = LaunchTarget::Existing {
            path: repo.to_string_lossy().into_owned(),
        };
        let digest = canonical_digest(&req);
        req.digest = Some(digest.clone());
        let res_json = serde_json::to_string(&Reservation::Existing {
            profile_id: "default".into(),
            path: repo.clone(),
            branch: Some("main".into()),
        })
        .unwrap();
        shared.with_db(|db| {
            db.execute(
                "INSERT INTO launch_requests \
                 (request_id, digest, state, project_id, branch, worktree_path, \
                  request_json, reservation_json, created_at, updated_at) \
                 VALUES (?1, ?2, 'preparing', ?3, 'main', ?4, '{}', ?5, 1, 1)",
                params![
                    req_id(1).0.to_string(),
                    digest,
                    project.0,
                    repo.to_string_lossy(),
                    res_json,
                ],
            )
            .unwrap();
        });

        let (res1, cacheable1) = launch(shared, &req);
        assert!(cacheable1);
        let ActResult::Done {
            created: Some(Created::Launch { status: s1, .. }),
            ..
        } = res1
        else {
            panic!("expected accepted launch");
        };
        let LaunchStatus::Accepted {
            session: sess1,
            prompt: prompt1,
            ..
        } = *s1
        else {
            panic!("expected Accepted, got {s1:?}");
        };

        // Replay returns the exact same session & prompt without enqueueing a second prompt.
        let (res2, _) = launch(shared, &req);
        let ActResult::Done {
            created: Some(Created::Launch { status: s2, .. }),
            ..
        } = res2
        else {
            panic!("expected replay done");
        };
        assert!(matches!(
            *s2,
            LaunchStatus::Accepted { session, prompt, .. }
            if session == sess1 && prompt == prompt1
        ));
        let prompt_count: i64 = shared.with_db(|db| {
            db.query_row(
                "SELECT COUNT(*) FROM prompts WHERE session_id = ?1",
                [sess1.to_string()],
                |r| r.get(0),
            )
            .unwrap()
        });
        assert_eq!(prompt_count, 1);

        // Reusing the same request_id with a different prompt fails without mutating state.
        let mut tampered = req.clone();
        tampered.digest = None;
        tampered.prompt = "different".into();
        let (res_bad, _) = launch(shared, &tampered);
        assert_eq!(res_bad, rejected(Rejection::PayloadMismatch {}));

        // CancelLaunch after Accepted does not un-accept and returns Accepted.
        let (res_cancel, _) = cancel(shared, &store, &channel, req_id(1));
        assert!(matches!(
            res_cancel,
            ActResult::Done {
                created: Some(Created::Launch { status, .. }),
                ..
            } if matches!(*status, LaunchStatus::Accepted { session, prompt, .. } if session == sess1 && prompt == prompt1)
        ));

        // Ordinary receipt expiry does not affect FetchReq::LaunchStatus.
        shared.with_db(|db| {
            db.execute("DELETE FROM receipts", []).unwrap();
            db.execute(
                "UPDATE daemon SET receipts_pruned_before = 9999999999999",
                [],
            )
            .unwrap();
            let durable = crate::remote::launch_status(db, req_id(1)).unwrap();
            assert!(matches!(
                durable,
                LaunchStatus::Accepted { session, prompt, .. }
                if session == sess1 && prompt == prompt1
            ));
        });
    }

    #[test]
    fn new_worktree_hook_runs_once_and_uncertain_hook_is_never_repeated() {
        let (_home, _guard, daemon, project, repo) = test_daemon("hook");
        let shared = daemon.shared();
        let store = shared.store_id.clone();
        let channel = shared.paths.channel.to_string();
        let marker = _home.path().join("hook-count");
        std::fs::write(
            repo.join(".chasm.yaml"),
            format!(
                "worktree:\n  hooks:\n    post_create:\n      - \"echo x >> {}\"\n",
                marker.display()
            ),
        )
        .unwrap();
        let st = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["add", ".chasm.yaml"])
            .status()
            .unwrap();
        assert!(st.success());
        let st = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["commit", "-q", "-m", "hook"])
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@e")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@e")
            .status()
            .unwrap();
        assert!(st.success());

        let mut req = sample_launch(req_id(1), "run hook test");
        req.store_id = store.clone();
        req.channel = channel.clone();
        req.project = project.clone();
        req.target = LaunchTarget::NewWorktree {
            start: None,
            base: Some("main".into()),
            name: Some("hooked".into()),
        };
        let digest = canonical_digest(&req);
        let reservation = plan_reservation(shared, &req).unwrap();
        let res_json = serde_json::to_string(&reservation).unwrap();
        let Reservation::NewWorktree { plan, .. } = &reservation else {
            panic!("expected NewWorktree");
        };
        let wt_path = plan.path.to_string_lossy().into_owned();
        shared.with_db(|db| {
            db.execute(
                "INSERT INTO launch_requests \
                 (request_id, digest, state, project_id, branch, worktree_path, \
                  request_json, reservation_json, created_at, updated_at) \
                 VALUES (?1, ?2, 'preparing', ?3, 'hooked', ?4, '{}', ?5, 1, 1)",
                params![
                    req_id(1).0.to_string(),
                    digest,
                    project.0,
                    wt_path,
                    res_json
                ],
            )
            .unwrap();
        });

        let (res, _) = launch(shared, &req);
        assert!(matches!(
            res,
            ActResult::Done {
                created: Some(Created::Launch { status, .. }),
                ..
            } if matches!(*status, LaunchStatus::Accepted { .. })
        ));
        assert_eq!(std::fs::read_to_string(&marker).unwrap().lines().count(), 1);

        // Replay does not re-run the hook.
        let _ = launch(shared, &req);
        assert_eq!(std::fs::read_to_string(&marker).unwrap().lines().count(), 1);

        // Simulate a crash mid-hook on a second request: reconcile marks it uncertain,
        // and replay refuses to re-run the hook.
        let marker2 = _home.path().join("hook-count-2");
        let mut req2 = sample_launch(req_id(2), "uncertain hook");
        req2.store_id = store;
        req2.channel = channel;
        req2.project = project.clone();
        req2.target = LaunchTarget::NewWorktree {
            start: None,
            base: Some("main".into()),
            name: Some("uncertain".into()),
        };
        let digest2 = canonical_digest(&req2);
        let mut res2 = plan_reservation(shared, &req2).unwrap();
        let wt_path2 = if let Reservation::NewWorktree {
            plan,
            in_flight_hook,
            ..
        } = &mut res2
        {
            *in_flight_hook = Some(1);
            plan.path.to_string_lossy().into_owned()
        } else {
            panic!("expected NewWorktree");
        };
        let res2_json = serde_json::to_string(&res2).unwrap();
        shared.with_db(|db| {
            db.execute(
                "INSERT INTO launch_requests \
                 (request_id, digest, state, project_id, branch, worktree_path, \
                  request_json, reservation_json, setup_step, created_at, updated_at) \
                 VALUES (?1, ?2, 'setting_up', ?3, 'uncertain', ?4, '{}', ?5, 'hook:0:running', 1, 1)",
                params![req_id(2).0.to_string(), digest2, project.0, wt_path2, res2_json],
            )
            .unwrap();
        });
        assert!(reconcile(shared).is_empty());
        let (replay, cacheable) = launch(shared, &req2);
        assert!(!cacheable);
        assert!(matches!(
            replay,
            ActResult::Done {
                created: Some(Created::Launch { status, .. }),
                ..
            } if matches!(&*status, LaunchStatus::SettingUp { step: Some(s), .. } if s.contains("uncertain"))
        ));
        assert!(!marker2.exists());
    }

    #[test]
    fn a_launch_that_fails_or_is_canceled_names_the_worktree_it_left() {
        let (_home, _guard, daemon, project, repo) = test_daemon("left");
        let shared = daemon.shared();
        std::fs::write(
            repo.join(".chasm.yaml"),
            "worktree:\n  hooks:\n    post_create:\n      - \"false\"\n",
        )
        .unwrap();
        for args in [
            &["add", ".chasm.yaml"][..],
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "commit",
                "-qm",
                "h",
            ],
        ] {
            let git = std::process::Command::new("git")
                .current_dir(&repo)
                .args(args)
                .status()
                .unwrap();
            assert!(git.success());
        }
        let mut req = sample_launch(req_id(1), "try");
        req.store_id = shared.store_id.clone();
        req.channel = shared.paths.channel.to_string();
        req.project = project.clone();
        req.target = LaunchTarget::NewWorktree {
            start: None,
            base: Some("main".into()),
            name: Some("tried".into()),
        };
        let (res, _) = launch(shared, &req);
        let ActResult::Done {
            created: Some(Created::Launch { status, .. }),
            ..
        } = res
        else {
            panic!("{res:?}");
        };
        let LaunchStatus::Refused {
            left: Some(left), ..
        } = *status
        else {
            panic!("{status:?}");
        };
        assert_eq!(left.branch.as_deref(), Some("tried"));
        assert_eq!(left.worktree.project, project);
        assert!(Path::new(&left.worktree.path).join(".chasm.yaml").exists());

        // Once canceled it is still named, until it is removed.
        let status = |state: &str, step: Option<&str>| {
            shared.with_db(|db| {
                db.execute(
                    "UPDATE launch_requests SET state = ?1, setup_step = ?2",
                    params![state, step],
                )
                .unwrap();
                crate::remote::launch_status(db, req_id(1)).unwrap()
            })
        };
        let canceled = |left| LaunchStatus::Canceled { left };
        let here = || canceled(Some(left.clone()));
        assert_eq!(status("canceled", Some("hook:0:uncertain")), here());
        assert_eq!(status("canceled", None), canceled(None));
        // What is at the path when making the worktree fails isn't its own.
        assert!(matches!(
            status("refused", Some("worktree:running")),
            LaunchStatus::Refused { left: None, .. }
        ));
        std::fs::remove_dir_all(&left.worktree.path).unwrap();
        assert_eq!(status("canceled", Some("ready")), canceled(None));
    }

    #[test]
    fn reconcile_refuses_interrupted_non_hook_launches_and_releases_transfers() {
        let (_home, _guard, daemon, project, _repo) = test_daemon("reconcile-nonhook");
        let shared = daemon.shared();
        let prep_id = req_id(1);
        let setup_id = req_id(2);
        let hook_id = req_id(3);
        let mut hook_req = sample_launch(hook_id, "hook in flight");
        hook_req.store_id = shared.store_id.clone();
        hook_req.channel = shared.paths.channel.to_string();
        hook_req.project = project.clone();
        hook_req.target = LaunchTarget::NewWorktree {
            start: None,
            base: Some("main".into()),
            name: Some("hook-row".into()),
        };
        let mut hook_res = plan_reservation(shared, &hook_req).unwrap();
        if let Reservation::NewWorktree { in_flight_hook, .. } = &mut hook_res {
            *in_flight_hook = Some(0);
        }
        let hook_res_json = serde_json::to_string(&hook_res).unwrap();

        shared.with_db(|db| {
            // Preparing launch with bound transfer.
            db.execute(
                "INSERT INTO launch_requests \
                 (request_id, digest, state, project_id, branch, worktree_path, \
                  request_json, created_at, updated_at) \
                 VALUES (?1, 'd1', 'preparing', ?2, 'prep-br', '/tmp/prep-wt', '{}', 1, 1)",
                params![prep_id.0.to_string(), project.0],
            )
            .unwrap();
            db.execute(
                "INSERT INTO transfers \
                 (transfer_id, direction, state, project_id, branch, worktree_path, \
                  launch_request_id, created_at, updated_at) \
                 VALUES ('tx-prep', 'incoming', 'reserved', ?1, 'prep-br', '/tmp/prep-wt', ?2, 1, 1)",
                params![project.0, prep_id.0.to_string()],
            )
            .unwrap();
            // Non-hook setting_up launch with bound transfer.
            db.execute(
                "INSERT INTO launch_requests \
                 (request_id, digest, state, project_id, branch, worktree_path, \
                  request_json, setup_step, created_at, updated_at) \
                 VALUES (?1, 'd2', 'setting_up', ?2, 'setup-br', '/tmp/setup-wt', '{}', 'worktree:running', 1, 1)",
                params![setup_id.0.to_string(), project.0],
            )
            .unwrap();
            db.execute(
                "INSERT INTO transfers \
                 (transfer_id, direction, state, project_id, branch, worktree_path, \
                  launch_request_id, created_at, updated_at) \
                 VALUES ('tx-setup', 'incoming', 'setting_up', ?1, 'setup-br', '/tmp/setup-wt', ?2, 1, 1)",
                params![project.0, setup_id.0.to_string()],
            )
            .unwrap();
            // Hook-in-flight setting_up launch stays uncertain.
            db.execute(
                "INSERT INTO launch_requests \
                 (request_id, digest, state, project_id, branch, worktree_path, \
                  request_json, reservation_json, setup_step, created_at, updated_at) \
                 VALUES (?1, 'd3', 'setting_up', ?2, 'hook-row', '/tmp/hook-wt', '{}', ?3, 'hook:0:running', 1, 1)",
                params![hook_id.0.to_string(), project.0, hook_res_json],
            )
            .unwrap();
        });

        assert!(reconcile(shared).is_empty());

        let db = shared.db();
        assert!(matches!(
            crate::remote::launch_status(&db, prep_id).unwrap(),
            LaunchStatus::Refused { reason, .. } if reason.contains("restarted")
        ));
        assert!(matches!(
            crate::remote::launch_status(&db, setup_id).unwrap(),
            LaunchStatus::Refused { reason, .. } if reason.contains("restarted")
        ));
        assert!(matches!(
            crate::remote::launch_status(&db, hook_id).unwrap(),
            LaunchStatus::SettingUp { step: Some(s), .. } if s == "hook:0:uncertain"
        ));

        for tid in ["tx-prep", "tx-setup"] {
            let state: String = db
                .query_row(
                    "SELECT state FROM transfers WHERE transfer_id = ?1",
                    [tid],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(state, "failed", "transfer {tid} should be released");
        }
    }

    #[test]
    fn snapshot_launch_enforces_trust_setup_and_releases_transfer_on_profile_refusal() {
        let (_home, _guard, daemon, project, repo) = test_daemon("snap-trust");
        let shared = daemon.shared();
        let store = shared.store_id.clone();
        let channel = shared.paths.channel.to_string();
        let marker_untrusted = _home.path().join("marker-untrusted");
        let marker_trusted = _home.path().join("marker-trusted");
        std::fs::write(
            repo.join(".chasm.yaml"),
            format!(
                "worktree:\n  hooks:\n    post_create:\n      - \"printf x >> '{}'\"\n",
                marker_untrusted.display()
            ),
        )
        .unwrap();
        git(&repo, &["add", ".chasm.yaml"]);
        git(&repo, &["commit", "-q", "-m", "add hook"]);
        let tip1 = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
        git(
            &repo,
            &["update-ref", "refs/chasm/incoming/tx-untrusted", &tip1],
        );
        shared.with_db(|db| {
            db.execute(
                "INSERT INTO transfers \
                 (transfer_id, direction, state, project_id, source_head, transport_tip, \
                  work_tree, is_wip, object_format, ref_name, created_at, updated_at) \
                 VALUES ('tx-untrusted', 'incoming', 'imported', ?1, ?2, ?2, ?2, 0, 'sha1', \
                         'refs/chasm/incoming/tx-untrusted', 1, 1)",
                params![project.0, tip1],
            )
            .unwrap();
        });

        let mut req_untrusted = sample_launch(req_id(1), "untrusted snapshot");
        req_untrusted.store_id = store.clone();
        req_untrusted.channel = channel.clone();
        req_untrusted.project = project.clone();
        req_untrusted.target = LaunchTarget::NewWorktree {
            start: None,
            base: None,
            name: Some("snap-untrusted".into()),
        };
        req_untrusted.snapshot = Some("tx-untrusted".into());
        req_untrusted.trust_setup = false;
        let (res1, _) = launch(shared, &req_untrusted);
        assert!(matches!(
            res1,
            ActResult::Done {
                created: Some(Created::Launch { status, .. }),
                ..
            } if matches!(*status, LaunchStatus::Accepted { .. })
        ));
        assert!(
            !marker_untrusted.exists(),
            "hook must not run when trust_setup is false"
        );

        // Now with trust_setup = true: hook must execute.
        std::fs::write(
            repo.join(".chasm.yaml"),
            format!(
                "worktree:\n  hooks:\n    post_create:\n      - \"printf x >> '{}'\"\n",
                marker_trusted.display()
            ),
        )
        .unwrap();
        git(&repo, &["add", ".chasm.yaml"]);
        git(&repo, &["commit", "-q", "-m", "add trusted hook"]);
        let tip2 = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
        git(
            &repo,
            &["update-ref", "refs/chasm/incoming/tx-trusted", &tip2],
        );
        shared.with_db(|db| {
            db.execute(
                "INSERT INTO transfers \
                 (transfer_id, direction, state, project_id, source_head, transport_tip, \
                  work_tree, is_wip, object_format, ref_name, created_at, updated_at) \
                 VALUES ('tx-trusted', 'incoming', 'imported', ?1, ?2, ?2, ?2, 0, 'sha1', \
                         'refs/chasm/incoming/tx-trusted', 1, 1)",
                params![project.0, tip2],
            )
            .unwrap();
        });
        let mut req_trusted = sample_launch(req_id(2), "trusted snapshot");
        req_trusted.store_id = store.clone();
        req_trusted.channel = channel.clone();
        req_trusted.project = project.clone();
        req_trusted.target = LaunchTarget::NewWorktree {
            start: None,
            base: None,
            name: Some("snap-trusted".into()),
        };
        req_trusted.snapshot = Some("tx-trusted".into());
        req_trusted.trust_setup = true;
        let (res2, _) = launch(shared, &req_trusted);
        assert!(matches!(
            res2,
            ActResult::Done {
                created: Some(Created::Launch { status, .. }),
                ..
            } if matches!(*status, LaunchStatus::Accepted { .. })
        ));
        assert!(
            marker_trusted.exists(),
            "hook must run when trust_setup is true"
        );

        // Profile-move refusal inside accept() must mark bound transfer 'failed'.
        let req_move_id = req_id(3);
        let mut req_move = sample_launch(req_move_id, "profile moved");
        req_move.store_id = store;
        req_move.channel = channel;
        req_move.project = project.clone();
        req_move.target = LaunchTarget::NewWorktree {
            start: None,
            base: None,
            name: Some("snap-moved".into()),
        };
        req_move.snapshot = Some("tx-moved".into());
        let digest_move = canonical_digest(&req_move);
        let moved_wt = _home.path().join("moved-wt");
        std::fs::create_dir_all(&moved_wt).unwrap();
        let moved_res = Reservation::Existing {
            profile_id: "default".into(),
            path: moved_wt.clone(),
            branch: Some("snap-moved".into()),
        };
        shared.with_db(|db| {
            db.execute(
                "INSERT INTO launch_requests \
                 (request_id, digest, state, project_id, branch, worktree_path, \
                  request_json, created_at, updated_at) \
                 VALUES (?1, ?2, 'setting_up', ?3, 'snap-moved', ?4, '{}', 1, 1)",
                params![
                    req_move_id.0.to_string(),
                    digest_move,
                    project.0,
                    moved_wt.to_string_lossy()
                ],
            )
            .unwrap();
            db.execute(
                "INSERT INTO transfers \
                 (transfer_id, direction, state, project_id, branch, worktree_path, \
                  launch_request_id, created_at, updated_at) \
                 VALUES ('tx-moved', 'incoming', 'setting_up', ?1, 'snap-moved', ?2, ?3, 1, 1)",
                params![
                    project.0,
                    moved_wt.to_string_lossy(),
                    req_move_id.0.to_string()
                ],
            )
            .unwrap();
            // Simulate project moving to a different profile before accept().
            db.execute(
                "UPDATE projects SET profile_id = 'other-profile' WHERE project_id = ?1",
                [&project.0],
            )
            .unwrap();
        });
        let stop = Arc::new(AtomicBool::new(false));
        let status = accept(shared, &req_move, &digest_move, &moved_res, &stop).unwrap();
        assert!(matches!(status, LaunchStatus::Refused { .. }));
        let tx_state: String = shared
            .with_db(|db| {
                db.query_row(
                    "SELECT state FROM transfers WHERE transfer_id = 'tx-moved'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(tx_state, "failed");
    }

    #[test]
    fn update_step_returns_superseded_status_when_canceled_concurrently() {
        let (_home, _guard, daemon, project, _repo) = test_daemon("cancel-race");
        let shared = daemon.shared();
        let id = req_id(1);
        let mut req = sample_launch(id, "race test");
        req.store_id = shared.store_id.clone();
        req.channel = shared.paths.channel.to_string();
        req.project = project.clone();
        req.target = LaunchTarget::NewWorktree {
            start: None,
            base: Some("main".into()),
            name: Some("race-wt".into()),
        };
        let digest = canonical_digest(&req);
        let mut res = plan_reservation(shared, &req).unwrap();
        let wt_path = if let Reservation::NewWorktree {
            plan,
            in_flight_hook,
            ..
        } = &mut res
        {
            *in_flight_hook = Some(0);
            plan.path.to_string_lossy().into_owned()
        } else {
            panic!("expected NewWorktree");
        };
        let res_json = serde_json::to_string(&res).unwrap();
        shared.with_db(|db| {
            db.execute(
                "INSERT INTO launch_requests \
                 (request_id, digest, state, project_id, branch, worktree_path, \
                  request_json, reservation_json, setup_step, created_at, updated_at) \
                 VALUES (?1, ?2, 'canceled', ?3, 'race-wt', ?4, '{}', ?5, 'hook:0:running', 1, 2)",
                params![id.0.to_string(), digest, project.0, wt_path, res_json],
            )
            .unwrap();
        });

        match update_step(shared, id, &digest, "hook:0:uncertain", Some(&res_json)).unwrap() {
            Transition::Superseded(status) => {
                assert_eq!(status, LaunchStatus::Canceled { left: None });
            }
            Transition::Applied(()) => panic!("canceled launch must not accept checkpoint update"),
        }

        // Calling run_launch on a canceled row with in_flight_hook must return Canceled.
        let stop = Arc::new(AtomicBool::new(false));
        let status = run_launch(shared, &req, &digest, &stop).unwrap();
        assert_eq!(status, LaunchStatus::Canceled { left: None });
    }

    #[test]
    fn reservation_ref_serializes_identically_to_reservation() {
        let (_home, _guard, daemon, project, _repo) = test_daemon("res-ref");
        let shared = daemon.shared();
        let mut req = sample_launch(req_id(1), "json test");
        req.store_id = shared.store_id.clone();
        req.channel = shared.paths.channel.to_string();
        req.project = project;
        req.target = LaunchTarget::NewWorktree {
            start: None,
            base: Some("main".into()),
            name: Some("json-wt".into()),
        };
        let res = plan_reservation(shared, &req).unwrap();
        let Reservation::NewWorktree {
            profile_id,
            plan,
            completed_steps,
            in_flight_hook,
        } = &res
        else {
            panic!("expected NewWorktree");
        };
        let owned = serde_json::to_string(&res).unwrap();
        let borrowed = serde_json::to_string(&ReservationRef::NewWorktree {
            profile_id,
            plan,
            completed_steps: *completed_steps,
            in_flight_hook: *in_flight_hook,
        })
        .unwrap();
        assert_eq!(owned, borrowed);
    }
}
