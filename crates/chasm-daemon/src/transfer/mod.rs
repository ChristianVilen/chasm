//! Durable daemon-side optional file copy service backed by migration
//! `0049_remote_servers.sql` (`repo_pairings` and `transfers`).
//!
//! Responsibilities:
//! - Repository pairing confirmation, lookup, and normalized origin-URL
//!   suggestion (ambiguous matches require explicit user selection).
//! - Transfer preview, outgoing bundle preparation (into `staging/` or
//!   `returns/`), bounded staging with free-disk-space checks, SHA-256 + length
//!   + single-ref + prerequisite verification, and hook-free import into
//!     private refs (`refs/chasm/incoming/<id>` or `refs/chasm/returns/<id>`).
//! - Unique branch reservation and linked worktree setup via
//!   [`chasm_worktree::create::plan_transfer`], running trusted setup once,
//!   recording in-flight hooks before spawn so uncertain hooks are never
//!   repeated automatically, preserving failed checkouts for diagnosis, and
//!   rechecking post-setup branch/tip/tracked cleanliness.
//! - Atomic binding for [`crate::remote_launch`] when
//!   `RemoteLaunch.snapshot = Some(transfer_id)`.
//! - Reverse-return review worktree creation (never overwriting existing
//!   checkouts) and `Since departure` endpoint-tree diff queries.
//! - Abandoned staging cleanup and startup reconciliation.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chasm_protocol::{
    ActResult, Created, FetchBody, FetchError, MAX_TRANSFER_BUNDLE_BYTES,
    MAX_TRANSFER_PREVIEW_FILES, ProjectId, Rejection, SinceDepartureDiff, TransferAction,
    TransferCommits, TransferCreated, TransferDirection, TransferFetch, TransferFetchBody,
    TransferFileEntry, TransferId, TransferManifest, TransferMode, TransferPreview,
    TransferPreviewToken, TransferRecord, TransferState,
};
use chasm_worktree::transfer::{self as wt, INCOMING_PREFIX, RETURNS_PREFIX, SinceDepartureResult};
use chasm_worktree::{CreatePlan, FailKind, Step, StepCtx, create};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::command::{internal, rejected};
use crate::{Shared, now_ms};

mod guard;
mod manifest;
mod store;

pub(crate) use self::guard::TransferGuard;
#[cfg(test)]
use self::manifest::sha256_hex;
use self::manifest::{
    direction_to_sql, encode_manifest, to_wire_manifest, to_wt_manifest, transfer_error_code,
};
pub(crate) use self::store::{
    cancel_for_launch, claim_for_launch, complete_for_launch, fail_for_launch, path_reserved,
    setting_up_for_launch, validate_for_launch,
};
use self::store::{
    confirm_pairing, list_pairings, load_record, suggest_pairings, validate_pairing_for_dest,
};
#[cfg(test)]
use chasm_protocol::{LaunchRequestId, TransferErrorCode};
#[cfg(test)]
use chasm_worktree::transfer::BundleManifest;

/// Headroom kept free in addition to the bundle size when admitting staging.
const FREE_SPACE_HEADROOM: u64 = 4 << 20;

/// Default TTL for abandoned `preparing`, `receiving`, and `staged` transfers
/// and unreferenced staging files (24 hours).
pub(crate) const DEFAULT_STAGING_TTL_MS: u64 = 24 * 60 * 60 * 1000;

/// Durable worktree reservation stored in `transfers.reservation_json` for
/// standalone (non-launch) `ReserveAndSetup` operations.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct TransferReservation {
    profile_id: String,
    plan: Box<CreatePlan>,
    #[serde(default)]
    completed_steps: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    in_flight_hook: Option<usize>,
}

/// Directory holding incoming/outgoing staged bundles.
pub(crate) fn staging_dir(shared: &Shared) -> PathBuf {
    shared.paths.data_dir.join("transfers").join("staging")
}

/// Directory holding reverse-return bundles ready for download.
pub(crate) fn returns_dir(shared: &Shared) -> PathBuf {
    shared.paths.data_dir.join("transfers").join("returns")
}

/// Startup reconciliation:
/// - Marks any `setting_up` transfer with an in-flight hook as
///   `hook:{index}:uncertain` so retries never silently rerun it.
/// - Releases interrupted `reserved` return materializations whose worktree
///   and branch were not created yet back to `imported` so retries start
///   cleanly.
/// - Cleans abandoned `preparing`/`receiving`/`staged` rows and stale files
///   past [`DEFAULT_STAGING_TTL_MS`].
pub(crate) fn reconcile(shared: &Shared) -> Vec<String> {
    let mut errors = Vec::new();
    let rows: rusqlite::Result<Vec<(String, Option<String>)>> = shared.with_db(|db| {
        db.prepare(
            "SELECT transfer_id, reservation_json FROM transfers WHERE state = 'setting_up'",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
    });
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return vec![format!("cannot list pending transfers: {e}")],
    };
    let now = now_ms();
    for (transfer_id, res_json) in rows {
        let Some(res_json) = res_json else {
            continue;
        };
        let Ok(TransferReservation {
            in_flight_hook: Some(index),
            ..
        }) = serde_json::from_str::<TransferReservation>(&res_json)
        else {
            continue;
        };
        let step = format!("hook:{index}:uncertain");
        if let Err(e) = shared.with_db(|db| {
            db.execute(
                "UPDATE transfers SET setup_step = ?2, error_code = ?3, updated_at = ?4 \
                 WHERE transfer_id = ?1 AND state = 'setting_up'",
                params![transfer_id, step, "SetupUncertain", now],
            )
        }) {
            errors.push(format!(
                "cannot mark uncertain hook for transfer {transfer_id}: {e}"
            ));
        }
    }
    // Reset unmaterialized interrupted return reservations back to `imported`.
    // Only reset when both filesystem and Git inspection affirmatively confirm
    // absence; preserve reservations on transient inspection errors.
    let return_rows = shared.with_db(|db| {
        db.prepare(
            "SELECT transfer_id, project_id, branch, worktree_path FROM transfers \
             WHERE direction = 'return' AND state = 'reserved'",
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
    match return_rows {
        Ok(return_rows) => {
            for (transfer_id, project_id, branch, wt_path) in return_rows {
                let wt_exists = match wt_path.as_deref() {
                    Some(p) => match Path::new(p).try_exists() {
                        Ok(exists) => exists,
                        Err(e) => {
                            errors.push(format!(
                                "cannot inspect reserved return worktree {p} for {transfer_id}: {e}"
                            ));
                            continue;
                        }
                    },
                    None => false,
                };
                if wt_exists {
                    continue;
                }
                let branch_exists = match branch.as_deref() {
                    None => Ok(false),
                    Some(branch) => (|| -> Result<bool, String> {
                        let pid = ProjectId(project_id);
                        let proj = crate::worktree::project_of(shared, &pid)?
                            .ok_or_else(|| format!("project {} not found", pid.0))?;
                        let profile = crate::profile::of_project(shared, &pid)?;
                        let tools = crate::worktree::tools_for(shared, &profile)?;
                        chasm_worktree::create::branch_exists(&tools, &proj.root, branch)
                    })(),
                };
                match branch_exists {
                    Ok(false) => {
                        if let Err(e) = shared.with_db(|db| {
                            db.execute(
                                "UPDATE transfers \
                                 SET state = 'imported', branch = NULL, worktree_path = NULL, \
                                     setup_step = NULL, updated_at = ?2 \
                                 WHERE transfer_id = ?1 AND direction = 'return' AND state = 'reserved'",
                                params![transfer_id, now],
                            )
                        }) {
                            errors.push(format!(
                                "cannot reset interrupted return transfer {transfer_id}: {e}"
                            ));
                        }
                    }
                    Ok(true) => {}
                    Err(e) => {
                        errors.push(format!(
                            "cannot inspect reserved return branch for {transfer_id}: {e}"
                        ));
                    }
                }
            }
        }
        Err(e) => errors.push(format!("cannot list reserved return transfers: {e}")),
    }
    if let Err(e) = cleanup_abandoned_staging(shared, DEFAULT_STAGING_TTL_MS) {
        errors.push(format!("cannot clean abandoned transfer staging: {e:?}"));
    }
    errors
}

/// Verifies `worktree` is a directory belonging to `project`'s repository
/// (matching its `common_git_dir`).
fn verify_worktree_belongs_to_project(
    shared: &Shared,
    tools: &chasm_catalog::Tools,
    project: &ProjectId,
    worktree: &str,
) -> Result<PathBuf, String> {
    let proj = crate::worktree::project_of(shared, project)?
        .ok_or_else(|| format!("project {} not found", project.0))?;
    let real = chasm_core::os::canonicalize(Path::new(worktree))
        .map_err(|e| format!("cannot resolve worktree {worktree}: {e}"))?;
    let catalog = chasm_catalog::Catalog::load(tools, &real).map_err(|e| e.to_string())?;
    let cat_git =
        chasm_core::os::canonicalize(&catalog.project.git_dir).unwrap_or(catalog.project.git_dir);
    let proj_git = chasm_core::os::canonicalize(&proj.git_dir).unwrap_or(proj.git_dir);
    if cat_git != proj_git {
        return Err(format!(
            "worktree {worktree} does not belong to project {}",
            project.0
        ));
    }
    Ok(real)
}

/// Handles [`chasm_protocol::Action::Transfer`]. Returns `(result, cacheable)`.
pub(crate) fn act(shared: &Arc<Shared>, action: &TransferAction) -> (ActResult, bool) {
    match action {
        TransferAction::ConfirmPairing {
            source_store_id,
            source_project_id,
            dest_store_id,
            dest_channel,
            dest_project_id,
            dest_main_root,
            origin_url,
        } => match confirm_pairing(
            shared,
            source_store_id,
            source_project_id,
            dest_store_id,
            dest_channel,
            dest_project_id,
            dest_main_root,
            origin_url.as_deref(),
        ) {
            Ok(pairing) => (
                ActResult::Done {
                    created: Some(Created::Transfer {
                        result: Box::new(TransferCreated::Pairing { pairing }),
                    }),
                    draft_rev: None,
                },
                true,
            ),
            Err(reason) => (rejected(reason), true),
        },
        TransferAction::DeletePairing { pairing_id } => {
            match shared.with_db(|db| {
                db.execute(
                    "DELETE FROM repo_pairings WHERE pairing_id = ?1",
                    [pairing_id],
                )
            }) {
                Ok(_) => (
                    ActResult::Done {
                        created: Some(Created::Transfer {
                            result: Box::new(TransferCreated::Deleted {}),
                        }),
                        draft_rev: None,
                    },
                    true,
                ),
                Err(e) => (internal(e.to_string()), false),
            }
        }
        TransferAction::PrepareOutgoing {
            transfer_id,
            project,
            worktree,
            token,
            force_seed,
            candidate_bases,
            departure_transfer_id,
            is_return,
        } => match prepare_outgoing(
            shared,
            transfer_id,
            project,
            worktree,
            token,
            *force_seed,
            candidate_bases,
            departure_transfer_id.as_ref(),
            *is_return,
        ) {
            Ok((record, manifest)) => (
                ActResult::Done {
                    created: Some(Created::Transfer {
                        result: Box::new(TransferCreated::Prepared {
                            record: Box::new(record),
                            manifest,
                        }),
                    }),
                    draft_rev: None,
                },
                true,
            ),
            Err(reason) => (rejected(reason), false),
        },
        TransferAction::StageBegin {
            transfer_id,
            direction,
            project,
            pairing_id,
            manifest,
            departure_transfer_id,
            departure_tip,
        } => match stage_begin(
            shared,
            transfer_id,
            *direction,
            project,
            pairing_id.as_deref(),
            manifest,
            departure_transfer_id.as_ref(),
            departure_tip.as_deref(),
        ) {
            Ok(record) => (
                ActResult::Done {
                    created: Some(Created::Transfer {
                        result: Box::new(TransferCreated::Updated {
                            record: Box::new(record),
                            setup_modified_files: Vec::new(),
                        }),
                    }),
                    draft_rev: None,
                },
                false,
            ),
            Err(reason) => (rejected(reason), false),
        },
        TransferAction::ImportStaged {
            transfer_id,
            project,
            expected_ref,
            manifest,
        } => match import_staged(shared, transfer_id, project, expected_ref, manifest) {
            Ok(record) => (
                ActResult::Done {
                    created: Some(Created::Transfer {
                        result: Box::new(TransferCreated::Updated {
                            record: Box::new(record),
                            setup_modified_files: Vec::new(),
                        }),
                    }),
                    draft_rev: None,
                },
                true,
            ),
            Err(reason) => (rejected(reason), false),
        },
        TransferAction::ReserveAndSetup {
            transfer_id,
            project,
            branch,
            trust_setup,
        } => match reserve_and_setup(shared, transfer_id, project, branch, *trust_setup) {
            Ok((record, modified)) => {
                let cacheable = matches!(record.state, TransferState::Completed {});
                (
                    ActResult::Done {
                        created: Some(Created::Transfer {
                            result: Box::new(TransferCreated::Updated {
                                record: Box::new(record),
                                setup_modified_files: modified,
                            }),
                        }),
                        draft_rev: None,
                    },
                    cacheable,
                )
            }
            Err(reason) => (rejected(reason), false),
        },
        TransferAction::CreateReturnWorktree {
            transfer_id,
            project,
            branch,
        } => match create_return_worktree(shared, transfer_id, project, branch) {
            Ok(record) => (
                ActResult::Done {
                    created: Some(Created::Transfer {
                        result: Box::new(TransferCreated::Updated {
                            record: Box::new(record),
                            setup_modified_files: Vec::new(),
                        }),
                    }),
                    draft_rev: None,
                },
                true,
            ),
            Err(reason) => (rejected(reason), false),
        },
        TransferAction::Cancel { transfer_id } => match cancel(shared, transfer_id) {
            Ok(record) => {
                let cacheable = matches!(
                    record.state,
                    TransferState::Canceled {} | TransferState::Completed {}
                );
                (
                    ActResult::Done {
                        created: Some(Created::Transfer {
                            result: Box::new(TransferCreated::Updated {
                                record: Box::new(record),
                                setup_modified_files: Vec::new(),
                            }),
                        }),
                        draft_rev: None,
                    },
                    cacheable,
                )
            }
            Err(reason) => (rejected(reason), false),
        },
        TransferAction::CleanupStaging { max_age_ms } => {
            match cleanup_abandoned_staging(shared, *max_age_ms) {
                Ok(removed_files) => (
                    ActResult::Done {
                        created: Some(Created::Transfer {
                            result: Box::new(TransferCreated::Cleaned { removed_files }),
                        }),
                        draft_rev: None,
                    },
                    false,
                ),
                Err(reason) => (rejected(reason), false),
            }
        }
    }
}

/// The first of `changes` as a preview lists them, and how many it leaves
/// out.
fn listed(changes: Vec<wt::TransferFileChange>) -> (Vec<TransferFileEntry>, u64) {
    let total = changes.len();
    let files = changes.into_iter().take(MAX_TRANSFER_PREVIEW_FILES);
    let files: Vec<_> = files
        .map(|c| TransferFileEntry {
            path: c.path,
            status: c.status,
            size_bytes: c.size_bytes,
            untracked: c.untracked,
            sensitive: c.sensitive,
        })
        .collect();
    let omitted = total.saturating_sub(files.len()) as u64;
    (files, omitted)
}

/// Handles [`chasm_protocol::FetchReq::Transfer`].
pub(crate) fn fetch(shared: &Shared, query: &TransferFetch) -> Result<FetchBody, FetchError> {
    let body = match query {
        TransferFetch::ListPairings {
            source_project,
            dest_store_id,
            dest_channel,
        } => {
            let pairings = list_pairings(
                &shared.db(),
                source_project.as_ref(),
                dest_store_id.as_deref(),
                dest_channel.as_deref(),
            )
            .map_err(fetch_internal)?;
            TransferFetchBody::Pairings { pairings }
        }
        TransferFetch::SuggestPairings { origin_url } => {
            let normalized = chasm_core::remote::normalize_origin_wire(origin_url)
                .unwrap_or_else(|| origin_url.clone());
            let suggestions = suggest_pairings(shared, &normalized).map_err(fetch_internal)?;
            let ambiguous = suggestions.len() > 1;
            TransferFetchBody::Suggestions {
                suggestions,
                ambiguous,
            }
        }
        TransferFetch::Preview {
            project,
            worktree,
            mode,
            base,
        } => {
            let profile = crate::profile::of_project(shared, project).map_err(fetch_internal)?;
            let tools = crate::worktree::tools_for(shared, &profile).map_err(fetch_internal)?;
            let wt_path = verify_worktree_belongs_to_project(shared, &tools, project, worktree)
                .map_err(|message| FetchError::InvalidInput { message })?;
            let wt_mode = match mode {
                TransferMode::WorkingTree {} => wt::TransferMode::WorkingTree,
                TransferMode::CommittedOnly {} => wt::TransferMode::CommittedOnly,
            };
            let invalid = |e: wt::TransferError| FetchError::InvalidInput {
                message: e.to_string(),
            };
            let prev = wt::preview(&tools, &wt_path, wt_mode).map_err(invalid)?;
            let commits = match base {
                Some(base) => wt::commits_since(&tools, &wt_path, base, &prev.token.head),
                None => Ok(None),
            };
            let committed = commits.map_err(invalid)?.map(|c| {
                let (files, omitted_files) = listed(c.changes);
                TransferCommits {
                    commits: c.commits,
                    files,
                    omitted_files,
                }
            });
            let (files, omitted_files) = listed(prev.changes);
            TransferFetchBody::Preview {
                preview: TransferPreview {
                    token: TransferPreviewToken {
                        worktree_top: prev.token.worktree_top.to_string_lossy().into_owned(),
                        head: prev.token.head,
                        index_tree: prev.token.index_tree,
                        work_tree: prev.token.work_tree,
                        mode: *mode,
                        object_format: prev.token.object_format,
                    },
                    files,
                    omitted_files,
                    committed,
                    total_bytes: prev.total_bytes,
                    tracked_changes: prev.tracked_changes,
                    deletions: prev.deletions,
                    untracked_count: prev.untracked_count,
                    ignored_count: prev.ignored_count,
                    sensitive_paths: prev.sensitive_paths,
                },
            }
        }
        TransferFetch::Status { transfer_id } => {
            wt::validate_transfer_id(&transfer_id.0).map_err(|e| FetchError::InvalidInput {
                message: e.to_string(),
            })?;
            let record = load_record(&shared.db(), &transfer_id.0)
                .map_err(fetch_internal)?
                .map(Box::new);
            TransferFetchBody::Status { record }
        }
        TransferFetch::CommonCommits {
            project,
            candidates,
        } => {
            let proj = crate::worktree::project_of(shared, project)
                .map_err(fetch_internal)?
                .ok_or(FetchError::NotFound {})?;
            let profile = crate::profile::of_project(shared, project).map_err(fetch_internal)?;
            let tools = crate::worktree::tools_for(shared, &profile).map_err(fetch_internal)?;
            let oids = wt::common_commits(&tools, &proj.root, candidates)
                .map_err(|e| fetch_internal(e.to_string()))?;
            TransferFetchBody::CommonCommits { oids }
        }
        TransferFetch::SinceDeparture {
            project,
            transfer_id,
            target_tip,
        } => {
            wt::validate_transfer_id(&transfer_id.0).map_err(|e| FetchError::InvalidInput {
                message: e.to_string(),
            })?;
            let rec = load_record(&shared.db(), &transfer_id.0)
                .map_err(fetch_internal)?
                .ok_or(FetchError::NotFound {})?;
            if rec.project_id != *project {
                return Err(FetchError::InvalidInput {
                    message: format!(
                        "transfer {} belongs to project {}, not {}",
                        transfer_id.0, rec.project_id.0, project.0
                    ),
                });
            }
            // Never fall back to transport_tip for a return transfer: a missing
            // departure baseline must explicitly report Unavailable.
            let Some(departure_tip) = rec.departure_tip else {
                return Ok(FetchBody::Transfer {
                    body: Box::new(TransferFetchBody::SinceDeparture {
                        diff: SinceDepartureDiff::Unavailable {
                            reason: format!(
                                "transfer {} has no recorded departure tip",
                                transfer_id.0
                            ),
                        },
                    }),
                });
            };
            let proj = crate::worktree::project_of(shared, project)
                .map_err(fetch_internal)?
                .ok_or(FetchError::NotFound {})?;
            let profile = crate::profile::of_project(shared, project).map_err(fetch_internal)?;
            let tools = crate::worktree::tools_for(shared, &profile).map_err(fetch_internal)?;
            let diff = match wt::since_departure(&tools, &proj.root, &departure_tip, target_tip)
                .map_err(|e| fetch_internal(e.to_string()))?
            {
                SinceDepartureResult::Available {
                    departure_tip,
                    target_tip,
                    files,
                } => SinceDepartureDiff::Available {
                    departure_tip,
                    target_tip,
                    files,
                },
                SinceDepartureResult::Unavailable { reason } => {
                    SinceDepartureDiff::Unavailable { reason }
                }
            };
            TransferFetchBody::SinceDeparture { diff }
        }
    };
    Ok(FetchBody::Transfer {
        body: Box::new(body),
    })
}

fn replay_matches(
    existing: &TransferRecord,
    manifest: &TransferManifest,
    token: &TransferPreviewToken,
    force_seed: bool,
    departure_transfer_id: Option<&TransferId>,
    is_return: bool,
) -> bool {
    // When `force_seed` is false, a natural full-seed fallback (no common
    // ancestor existed) produces `manifest.is_seed == true`; accept it on
    // replay while still rejecting incremental bundles when `force_seed` is true.
    manifest.source_head == token.head
        && manifest.tree_oid == token.work_tree
        && manifest.object_format == token.object_format
        && (!force_seed || manifest.is_seed)
        && matches!(existing.direction, TransferDirection::Return {}) == is_return
        && existing.departure_transfer_id.as_ref() == departure_transfer_id
}

#[allow(clippy::too_many_arguments)]
fn prepare_outgoing(
    shared: &Shared,
    transfer_id: &TransferId,
    project: &ProjectId,
    worktree: &str,
    token: &TransferPreviewToken,
    force_seed: bool,
    candidate_bases: &[String],
    departure_transfer_id: Option<&TransferId>,
    is_return: bool,
) -> Result<(TransferRecord, TransferManifest), Rejection> {
    wt::validate_transfer_id(&transfer_id.0).map_err(err_internal)?;
    let guard_entry = shared.transfers.entry(&transfer_id.0);
    let _guard = guard_entry.exec.lock().unwrap_or_else(|e| e.into_inner());
    let res = prepare_outgoing_locked(
        shared,
        transfer_id,
        project,
        worktree,
        token,
        force_seed,
        candidate_bases,
        departure_transfer_id,
        is_return,
    );
    drop(_guard);
    shared.transfers.remove_if_idle(&transfer_id.0);
    res
}

#[allow(clippy::too_many_arguments)]
fn prepare_outgoing_locked(
    shared: &Shared,
    transfer_id: &TransferId,
    project: &ProjectId,
    worktree: &str,
    token: &TransferPreviewToken,
    force_seed: bool,
    candidate_bases: &[String],
    departure_transfer_id: Option<&TransferId>,
    is_return: bool,
) -> Result<(TransferRecord, TransferManifest), Rejection> {
    // Reject conflicting reuse BEFORE touching refs or overwriting any staged bundle.
    if let Some((existing, manifest_json)) = {
        let db = shared.db();
        let rec = load_record(&db, &transfer_id.0).map_err(err_internal)?;
        match rec {
            Some(r) => {
                let mj: Option<String> = db
                    .query_row(
                        "SELECT manifest_json FROM transfers WHERE transfer_id = ?1",
                        [&transfer_id.0],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(err_internal)?
                    .flatten();
                Some((r, mj))
            }
            None => None,
        }
    } {
        if existing.project_id != *project {
            return Err(Rejection::PayloadMismatch {});
        }
        if matches!(
            existing.state,
            TransferState::Staged {}
                | TransferState::Completed {}
                | TransferState::Reserved {}
                | TransferState::SettingUp {}
                | TransferState::Imported {}
                | TransferState::Canceled {}
        ) {
            if let Some(mj) = manifest_json
                && let Ok(m) = serde_json::from_str::<TransferManifest>(&mj)
                && replay_matches(
                    &existing,
                    &m,
                    token,
                    force_seed,
                    departure_transfer_id,
                    is_return,
                )
            {
                return Ok((existing, m));
            }
            return Err(Rejection::PayloadMismatch {});
        }
    }

    let profile = crate::profile::of_project(shared, project).map_err(err_internal)?;
    let tools = crate::worktree::tools_for(shared, &profile).map_err(err_internal)?;
    let wt_path = verify_worktree_belongs_to_project(shared, &tools, project, worktree)
        .map_err(|message| Rejection::Internal { message })?;
    let now = now_ms();
    let wt_token = wt::PreviewToken {
        worktree_top: PathBuf::from(&token.worktree_top),
        head: token.head.clone(),
        index_tree: token.index_tree.clone(),
        work_tree: token.work_tree.clone(),
        mode: match token.mode {
            TransferMode::WorkingTree {} => wt::TransferMode::WorkingTree,
            TransferMode::CommittedOnly {} => wt::TransferMode::CommittedOnly,
        },
        object_format: token.object_format.clone(),
    };
    let snap = if is_return {
        wt::freeze_return(&tools, &wt_path, &transfer_id.0, &wt_token, now)
    } else {
        wt::freeze_outgoing(&tools, &wt_path, &transfer_id.0, &wt_token, now)
    }
    .map_err(|e| Rejection::Internal {
        message: e.to_string(),
    })?;

    let dir = if is_return {
        returns_dir(shared)
    } else {
        staging_dir(shared)
    };
    ensure_private_dir(&dir).map_err(err_internal)?;
    let bundle_path = dir.join(format!("{}.bundle", transfer_id.0));
    let manifest = wt::create_bundle(
        &tools,
        &wt_path,
        &snap,
        candidate_bases,
        &bundle_path,
        MAX_TRANSFER_BUNDLE_BYTES,
        force_seed,
    )
    .map_err(|e| Rejection::Internal {
        message: e.to_string(),
    })?;

    let direction = if is_return {
        "return"
    } else if manifest.is_seed {
        "seed"
    } else {
        "outgoing"
    };
    let manifest_wire = to_wire_manifest(&manifest);
    let (manifest_json, manifest_digest) = encode_manifest(&manifest_wire)?;
    let departure_tip = if is_return {
        departure_transfer_id.and_then(|dep_id| {
            load_record(&shared.db(), &dep_id.0)
                .ok()
                .flatten()
                .and_then(|r| r.departure_tip)
        })
    } else {
        Some(snap.tip_oid.clone())
    };

    let db = shared.db();
    let changed = db
        .execute(
            "INSERT INTO transfers \
             (transfer_id, direction, state, project_id, departure_transfer_id, departure_tip, \
              source_head, transport_tip, work_tree, is_wip, object_format, expected_sha256, \
              expected_bytes, received_bytes, staging_path, ref_name, manifest_json, manifest_digest, \
              created_at, updated_at) \
             VALUES (?1, ?2, 'staged', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12, ?13, ?14, ?15, ?16, ?17, ?17) \
             ON CONFLICT(transfer_id) DO UPDATE SET \
               state = 'staged', \
               expected_sha256 = excluded.expected_sha256, \
               expected_bytes = excluded.expected_bytes, \
               received_bytes = excluded.received_bytes, \
               staging_path = excluded.staging_path, \
               manifest_json = excluded.manifest_json, \
               manifest_digest = excluded.manifest_digest, \
               updated_at = excluded.updated_at \
             WHERE transfers.state IN ('preparing', 'failed')",
            params![
                transfer_id.0,
                direction,
                project.0,
                departure_transfer_id.map(|d| d.0.as_str()),
                departure_tip,
                snap.source_head,
                snap.tip_oid,
                snap.tree_oid,
                i64::from(snap.is_wip),
                snap.object_format,
                manifest.bundle_sha256,
                manifest.bundle_bytes as i64,
                bundle_path.to_string_lossy(),
                snap.ref_name,
                manifest_json,
                manifest_digest,
                now
            ],
        )
        .map_err(err_internal)?;
    if changed != 1 {
        return Err(Rejection::PayloadMismatch {});
    }
    let record = load_record(&db, &transfer_id.0)
        .map_err(err_internal)?
        .ok_or_else(|| err_internal("transfer disappeared after insert"))?;
    Ok((record, manifest_wire))
}

#[allow(clippy::too_many_arguments)]
fn stage_begin(
    shared: &Shared,
    transfer_id: &TransferId,
    direction: TransferDirection,
    project: &ProjectId,
    pairing_id: Option<&str>,
    manifest: &TransferManifest,
    departure_transfer_id: Option<&TransferId>,
    departure_tip: Option<&str>,
) -> Result<TransferRecord, Rejection> {
    wt::validate_transfer_id(&transfer_id.0).map_err(err_internal)?;
    if manifest.bundle_bytes == 0 || manifest.bundle_bytes > MAX_TRANSFER_BUNDLE_BYTES {
        return Err(Rejection::Internal {
            message: format!(
                "bundle size {} exceeds cap {MAX_TRANSFER_BUNDLE_BYTES}",
                manifest.bundle_bytes
            ),
        });
    }
    let dir = staging_dir(shared);
    ensure_private_dir(&dir).map_err(err_internal)?;
    if let Some(free) = free_bytes(&dir)
        && free < manifest.bundle_bytes.saturating_add(FREE_SPACE_HEADROOM)
    {
        return Err(Rejection::Internal {
            message: format!(
                "insufficient disk space for transfer {} (need {} bytes, free {free} bytes)",
                transfer_id.0, manifest.bundle_bytes
            ),
        });
    }
    let bundle_path = dir.join(format!("{}.bundle", transfer_id.0));
    let (manifest_json, manifest_digest) = encode_manifest(manifest)?;
    let dir_str = direction_to_sql(direction);
    let now = now_ms();
    let db = shared.db();
    if let Some(pid) = pairing_id {
        validate_pairing_for_dest(&db, shared, pid, project)?;
    }
    if let Some(existing) = load_record(&db, &transfer_id.0).map_err(err_internal)? {
        let existing_digest: Option<String> = db
            .query_row(
                "SELECT manifest_digest FROM transfers WHERE transfer_id = ?1",
                [&transfer_id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(err_internal)?
            .flatten();
        if existing_digest.as_deref() != Some(manifest_digest.as_str()) {
            return Err(Rejection::PayloadMismatch {});
        }
        return Ok(existing);
    }
    if manifest.transfer_id != *transfer_id {
        return Err(Rejection::PayloadMismatch {});
    }
    let stored_departure_tip: Option<&str> = match direction {
        TransferDirection::Return {} => departure_tip,
        _ => Some(departure_tip.unwrap_or(&manifest.tip_oid)),
    };
    db.execute(
        "INSERT INTO transfers \
         (transfer_id, direction, state, project_id, pairing_id, departure_transfer_id, \
          departure_tip, source_head, transport_tip, work_tree, is_wip, object_format, \
          expected_sha256, expected_bytes, received_bytes, staging_path, manifest_json, \
          manifest_digest, created_at, updated_at) \
         VALUES (?1, ?2, 'receiving', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 0, ?14, ?15, ?16, ?17, ?17)",
        params![
            transfer_id.0,
            dir_str,
            project.0,
            pairing_id,
            departure_transfer_id.map(|d| d.0.as_str()),
            stored_departure_tip,
            manifest.source_head,
            manifest.tip_oid,
            manifest.tree_oid,
            i64::from(manifest.is_wip),
            manifest.object_format,
            manifest.bundle_sha256.to_ascii_lowercase(),
            manifest.bundle_bytes as i64,
            bundle_path.to_string_lossy(),
            manifest_json,
            manifest_digest,
            now
        ],
    )
    .map_err(err_internal)?;
    load_record(&db, &transfer_id.0)
        .map_err(err_internal)?
        .ok_or_else(|| err_internal("transfer disappeared after stage_begin"))
}

fn import_staged(
    shared: &Shared,
    transfer_id: &TransferId,
    project: &ProjectId,
    expected_ref: &str,
    manifest: &TransferManifest,
) -> Result<TransferRecord, Rejection> {
    wt::validate_transfer_id(&transfer_id.0).map_err(err_internal)?;
    let guard_entry = shared.transfers.entry(&transfer_id.0);
    let _guard = guard_entry.exec.lock().unwrap_or_else(|e| e.into_inner());
    let res = import_staged_locked(shared, transfer_id, project, expected_ref, manifest);
    drop(_guard);
    shared.transfers.remove_if_idle(&transfer_id.0);
    res
}

fn import_staged_locked(
    shared: &Shared,
    transfer_id: &TransferId,
    project: &ProjectId,
    expected_ref: &str,
    manifest: &TransferManifest,
) -> Result<TransferRecord, Rejection> {
    if manifest.transfer_id != *transfer_id {
        return Err(Rejection::PayloadMismatch {});
    }
    if manifest.bundle_bytes == 0 || manifest.bundle_bytes > MAX_TRANSFER_BUNDLE_BYTES {
        return Err(Rejection::Internal {
            message: format!(
                "bundle size {} exceeds cap {MAX_TRANSFER_BUNDLE_BYTES}",
                manifest.bundle_bytes
            ),
        });
    }
    let expected_prefix = if expected_ref.starts_with(RETURNS_PREFIX) {
        RETURNS_PREFIX
    } else if expected_ref.starts_with(INCOMING_PREFIX) {
        INCOMING_PREFIX
    } else {
        return Err(Rejection::Internal {
            message: format!("invalid destination ref {expected_ref:?}"),
        });
    };
    let dest_ref = format!("{expected_prefix}{}", transfer_id.0);
    if expected_ref != dest_ref {
        return Err(Rejection::PayloadMismatch {});
    }
    let bundle_path = staging_dir(shared).join(format!("{}.bundle", transfer_id.0));
    let (manifest_json, manifest_digest) = encode_manifest(manifest)?;
    let now = now_ms();

    let existing_proj = crate::worktree::project_of(shared, project).map_err(err_internal)?;
    let (existing_pairing_id, existing_direction) = {
        let db = shared.db();
        if let Some(existing) = load_record(&db, &transfer_id.0).map_err(err_internal)? {
            // Preserve NotFound precedence when the target project does not exist
            // and this is not a new-repository seed transfer.
            if existing_proj.is_none()
                && !(manifest.is_seed
                    && expected_prefix == INCOMING_PREFIX
                    && matches!(existing.direction, TransferDirection::Seed {})
                    && existing.pairing_id.is_some())
            {
                return Err(Rejection::NotFound {});
            }
            let stored_digest: Option<String> = db
                .query_row(
                    "SELECT manifest_digest FROM transfers WHERE transfer_id = ?1",
                    [&transfer_id.0],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err_internal)?
                .flatten();
            if stored_digest.as_deref() != Some(manifest_digest.as_str()) {
                return Err(Rejection::PayloadMismatch {});
            }
            // Allow idempotent replay of an already-seeded transfer even when
            // the caller still supplies the pre-seed placeholder project ID.
            let seeded_replay = matches!(existing.direction, TransferDirection::Seed {})
                && existing.setup_step.as_deref() == Some("seeded")
                && matches!(
                    existing.state,
                    TransferState::Imported {} | TransferState::Completed {}
                );
            if existing.project_id != *project && !seeded_replay {
                return Err(Rejection::PayloadMismatch {});
            }
            if let Some(pid) = existing.pairing_id.as_deref() {
                validate_pairing_for_dest(&db, shared, pid, &existing.project_id)?;
            }
            if matches!(
                existing.state,
                TransferState::Imported {}
                    | TransferState::Reserved {}
                    | TransferState::SettingUp {}
                    | TransferState::Completed {}
                    | TransferState::Canceled {}
            ) {
                return Ok(existing);
            }
            (existing.pairing_id, Some(existing.direction))
        } else {
            (None, None)
        }
    };

    let wt_manifest = to_wt_manifest(manifest);

    // Seed a brand-new destination repository directly from a verified Seed
    // bundle without creating a fake empty initial commit.
    if existing_proj.is_none() {
        let is_seed = manifest.is_seed
            && expected_prefix == INCOMING_PREFIX
            && matches!(existing_direction, Some(TransferDirection::Seed {}));
        let Some(pid) = existing_pairing_id.as_deref().filter(|_| is_seed) else {
            return Err(Rejection::NotFound {});
        };
        let dest_main_root: String = shared
            .with_db(|db| {
                db.query_row(
                    "SELECT dest_main_root FROM repo_pairings WHERE pairing_id = ?1",
                    [pid],
                    |r| r.get(0),
                )
            })
            .map_err(err_internal)?;
        let dest_path = Path::new(&dest_main_root);
        let seed_branch = manifest
            .ref_name
            .strip_prefix("refs/heads/")
            .filter(|b| !b.is_empty())
            .unwrap_or("main");
        let tools = {
            let parent = dest_path.parent().unwrap_or(dest_path);
            crate::profile::for_new(shared, parent)
                .ok()
                .and_then(|p| crate::worktree::tools_for(shared, &p).ok())
                .or_else(|| crate::worktree::tools(shared).ok())
                .unwrap_or_else(chasm_catalog::Tools::inherit)
        };
        shared
            .with_db(|db| {
                db.execute(
                    "UPDATE transfers SET state = 'importing', received_bytes = ?2, updated_at = ?3 \
                     WHERE transfer_id = ?1 AND state IN ('preparing', 'receiving', 'staged', 'importing', 'failed')",
                    params![transfer_id.0, manifest.bundle_bytes as i64, now],
                )
            })
            .map_err(err_internal)?;
        let imported = match wt::seed_repository_from_bundle(
            &tools,
            dest_path,
            seed_branch,
            &bundle_path,
            &wt_manifest,
        ) {
            Ok(imp) => imp,
            Err(err) => {
                let code = transfer_error_code(&err);
                let msg = err.to_string();
                let _ = shared.with_db(|db| {
                    db.execute(
                        "UPDATE transfers SET state = 'failed', error_code = ?2, error = ?3, updated_at = ?4 \
                         WHERE transfer_id = ?1",
                        params![transfer_id.0, code, msg, now_ms()],
                    )
                });
                return Err(Rejection::Internal { message: msg });
            }
        };
        let (proj_row, _) = match crate::worktree::open(shared, dest_path) {
            Some(Ok(loaded)) => loaded,
            Some(Err(why)) => {
                return Err(Rejection::Internal {
                    message: format!(
                        "seeded repository at {} but could not open project: {why}",
                        dest_path.display()
                    ),
                });
            }
            None => {
                return Err(Rejection::Internal {
                    message: "the project catalog didn't answer in time after seeding".into(),
                });
            }
        };
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err_internal)?;
        let real_common_git_dir: String = tx
            .query_row(
                "SELECT COALESCE(common_git_dir, '') FROM projects WHERE project_id = ?1",
                [&proj_row.id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(err_internal)?
            .unwrap_or_default();
        // Handle the case where a pairing for the resolved project already exists
        // so updating `dest_project_id` never hits the UNIQUE constraint.
        let pairing_conflict: Option<String> = tx
            .query_row(
                "SELECT existing.pairing_id \
                 FROM repo_pairings cur \
                 JOIN repo_pairings existing \
                   ON existing.source_store_id = cur.source_store_id \
                  AND existing.source_project_id = cur.source_project_id \
                  AND existing.dest_store_id = cur.dest_store_id \
                  AND existing.dest_channel = cur.dest_channel \
                  AND existing.dest_project_id = ?2 \
                 WHERE cur.pairing_id = ?1 AND existing.pairing_id <> ?1",
                params![pid, proj_row.id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(err_internal)?;
        let final_pairing_id = if let Some(existing_pid) = pairing_conflict {
            tx.execute(
                "UPDATE repo_pairings \
                 SET dest_main_root = ?2, dest_common_git_dir = ?3, updated_at = ?4 \
                 WHERE pairing_id = ?1",
                params![existing_pid, proj_row.root, real_common_git_dir, now_ms()],
            )
            .map_err(err_internal)?;
            tx.execute("DELETE FROM repo_pairings WHERE pairing_id = ?1", [pid])
                .map_err(err_internal)?;
            existing_pid
        } else {
            tx.execute(
                "UPDATE repo_pairings \
                 SET dest_project_id = ?2, dest_main_root = ?3, dest_common_git_dir = ?4, updated_at = ?5 \
                 WHERE pairing_id = ?1",
                params![
                    pid,
                    proj_row.id.0,
                    proj_row.root,
                    real_common_git_dir,
                    now_ms()
                ],
            )
            .map_err(err_internal)?;
            pid.to_owned()
        };
        tx.execute(
            "UPDATE transfers \
             SET state = 'imported', \
                 project_id = ?2, \
                 pairing_id = ?3, \
                 branch = ?4, \
                 worktree_path = ?5, \
                 ref_name = ?6, \
                 transport_tip = ?7, \
                 source_head = ?8, \
                 work_tree = ?9, \
                 result_head = ?7, \
                 setup_step = 'seeded', \
                 error_code = NULL, \
                 error = NULL, \
                 updated_at = ?10 \
             WHERE transfer_id = ?1",
            params![
                transfer_id.0,
                proj_row.id.0,
                final_pairing_id,
                seed_branch,
                proj_row.root,
                imported.dest_ref,
                imported.tip_oid,
                imported.source_head,
                imported.tree_oid,
                now_ms()
            ],
        )
        .map_err(err_internal)?;
        let record = load_record(&tx, &transfer_id.0)
            .map_err(err_internal)?
            .ok_or_else(|| err_internal("transfer disappeared after seeding"))?;
        tx.commit().map_err(err_internal)?;
        return Ok(record);
    }

    let proj = existing_proj.expect("checked Some above");
    let profile = crate::profile::of_project(shared, project).map_err(err_internal)?;
    let tools = crate::worktree::tools_for(shared, &profile).map_err(err_internal)?;

    {
        let db = shared.db();
        let dir = if expected_prefix == RETURNS_PREFIX {
            "return"
        } else if manifest.is_seed {
            "seed"
        } else {
            "incoming"
        };
        // Return transfers leave departure_tip NULL unless StageBegin explicitly linked one.
        let departure_tip = if expected_prefix == RETURNS_PREFIX {
            None
        } else {
            Some(manifest.tip_oid.as_str())
        };
        let changed = db
            .execute(
                "INSERT INTO transfers \
                 (transfer_id, direction, state, project_id, departure_tip, source_head, \
                  transport_tip, work_tree, is_wip, object_format, expected_sha256, expected_bytes, \
                  received_bytes, staging_path, ref_name, manifest_json, manifest_digest, \
                  created_at, updated_at) \
                 VALUES (?1, ?2, 'importing', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12, ?13, ?14, ?15, ?16, ?16) \
                 ON CONFLICT(transfer_id) DO UPDATE SET \
                   state = 'importing', \
                   received_bytes = excluded.expected_bytes, \
                   ref_name = excluded.ref_name, \
                   updated_at = excluded.updated_at \
                 WHERE transfers.project_id = excluded.project_id \
                   AND transfers.manifest_digest = excluded.manifest_digest \
                   AND transfers.state IN ('preparing', 'receiving', 'staged', 'importing', 'failed')",
                params![
                    transfer_id.0,
                    dir,
                    project.0,
                    departure_tip,
                    manifest.source_head,
                    manifest.tip_oid,
                    manifest.tree_oid,
                    i64::from(manifest.is_wip),
                    manifest.object_format,
                    manifest.bundle_sha256.to_ascii_lowercase(),
                    manifest.bundle_bytes as i64,
                    bundle_path.to_string_lossy(),
                    dest_ref,
                    manifest_json,
                    manifest_digest,
                    now
                ],
            )
            .map_err(err_internal)?;
        if changed != 1 {
            return Err(Rejection::PayloadMismatch {});
        }
    }

    match wt::verify_and_import_bundle(&tools, &proj.root, &bundle_path, &wt_manifest, &dest_ref) {
        Ok(imported) => {
            let db = shared.db();
            db.execute(
                "UPDATE transfers \
                 SET state = 'imported', \
                     ref_name = ?2, \
                     transport_tip = ?3, \
                     source_head = ?4, \
                     work_tree = ?5, \
                     error_code = NULL, \
                     error = NULL, \
                     updated_at = ?6 \
                 WHERE transfer_id = ?1",
                params![
                    transfer_id.0,
                    imported.dest_ref,
                    imported.tip_oid,
                    imported.source_head,
                    imported.tree_oid,
                    now_ms()
                ],
            )
            .map_err(err_internal)?;
            load_record(&db, &transfer_id.0)
                .map_err(err_internal)?
                .ok_or_else(|| err_internal("transfer disappeared after import"))
        }
        Err(err) => {
            let code = transfer_error_code(&err);
            let msg = err.to_string();
            let _ = shared.with_db(|db| {
                db.execute(
                    "UPDATE transfers SET state = 'failed', error_code = ?2, error = ?3, updated_at = ?4 \
                     WHERE transfer_id = ?1",
                    params![transfer_id.0, code, msg, now_ms()],
                )
            });
            Err(Rejection::Internal { message: msg })
        }
    }
}

fn reserve_and_setup(
    shared: &Arc<Shared>,
    transfer_id: &TransferId,
    project: &ProjectId,
    branch: &str,
    trust_setup: bool,
) -> Result<(TransferRecord, Vec<String>), Rejection> {
    wt::validate_transfer_id(&transfer_id.0).map_err(err_internal)?;
    let guard_entry = shared.transfers.entry(&transfer_id.0);
    let _guard = guard_entry.exec.lock().unwrap_or_else(|e| e.into_inner());
    let res = reserve_and_setup_locked(
        shared,
        transfer_id,
        project,
        branch,
        trust_setup,
        &guard_entry.stop,
    );
    drop(_guard);
    shared.transfers.remove_if_idle(&transfer_id.0);
    res
}

fn reserve_and_setup_locked(
    shared: &Arc<Shared>,
    transfer_id: &TransferId,
    project: &ProjectId,
    branch: &str,
    trust_setup: bool,
    stop: &Arc<AtomicBool>,
) -> Result<(TransferRecord, Vec<String>), Rejection> {
    stop.store(false, Ordering::Release);
    // Load current record and any existing reservation without holding `shared.db()`
    // across catalog/profile/git planning calls (which acquire `shared.db()` themselves).
    let (pre_rec, existing_res) = {
        let db = shared.db();
        let rec = load_record(&db, &transfer_id.0)
            .map_err(err_internal)?
            .ok_or(Rejection::NotFound {})?;
        let res: Option<String> = db
            .query_row(
                "SELECT reservation_json FROM transfers WHERE transfer_id = ?1",
                [&transfer_id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(err_internal)?
            .flatten();
        (rec, res)
    };
    if pre_rec.project_id != *project {
        return Err(Rejection::PayloadMismatch {});
    }
    if matches!(
        pre_rec.state,
        TransferState::Completed {} | TransferState::Canceled {}
    ) {
        return Ok((pre_rec, Vec::new()));
    }
    if matches!(pre_rec.direction, TransferDirection::Seed {})
        && pre_rec.setup_step.as_deref() == Some("seeded")
        && pre_rec.worktree_path.is_some()
    {
        let db = shared.db();
        db.execute(
            "UPDATE transfers SET state = 'completed', setup_step = 'completed', updated_at = ?2 \
             WHERE transfer_id = ?1 AND state IN ('imported', 'reserved', 'setting_up')",
            params![transfer_id.0, now_ms()],
        )
        .map_err(err_internal)?;
        let done = load_record(&db, &transfer_id.0)
            .map_err(err_internal)?
            .ok_or_else(|| err_internal("seeded transfer disappeared"))?;
        return Ok((done, Vec::new()));
    }
    if pre_rec.launch_request_id.is_some() {
        return Err(Rejection::Internal {
            message: format!(
                "transfer {} is managed by a remote launch request",
                transfer_id.0
            ),
        });
    }
    let planned_res = if existing_res.is_some() {
        None
    } else {
        if !matches!(pre_rec.state, TransferState::Imported {}) {
            return Err(Rejection::Internal {
                message: format!(
                    "transfer {} must be imported before reservation (state={:?})",
                    transfer_id.0, pre_rec.state
                ),
            });
        }
        let tip = pre_rec
            .transport_tip
            .clone()
            .ok_or_else(|| err_internal("transfer missing transport_tip"))?;
        let ref_name = pre_rec
            .ref_name
            .clone()
            .ok_or_else(|| err_internal("transfer missing ref_name"))?;
        let proj = crate::worktree::project_of(shared, project)
            .map_err(err_internal)?
            .ok_or(Rejection::NotFound {})?;
        let profile = crate::profile::of_project(shared, project).map_err(err_internal)?;
        let tools = crate::worktree::tools_for(shared, &profile).map_err(err_internal)?;
        // Incoming snapshots always start clean at the single-parent transport
        // tip commit; dirty materialization over result HEAD is only for
        // reverse-return review worktrees (`create_return_worktree`).
        let plan = create::plan_transfer(
            &tools,
            &proj,
            branch,
            &transfer_id.0,
            &ref_name,
            &tip,
            false,
            None,
            None,
            trust_setup,
        )
        .map_err(|e| Rejection::Internal { message: e })?;
        Some((profile.id, plan))
    };

    let (rec, mut reservation) = {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err_internal)?;
        let rec = load_record(&tx, &transfer_id.0)
            .map_err(err_internal)?
            .ok_or(Rejection::NotFound {})?;
        if matches!(
            rec.state,
            TransferState::Completed {} | TransferState::Canceled {}
        ) {
            return Ok((rec, Vec::new()));
        }
        if rec.launch_request_id.is_some() {
            return Err(Rejection::Internal {
                message: format!(
                    "transfer {} is managed by a remote launch request",
                    transfer_id.0
                ),
            });
        }
        let existing_res: Option<String> = tx
            .query_row(
                "SELECT reservation_json FROM transfers WHERE transfer_id = ?1",
                [&transfer_id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(err_internal)?
            .flatten();
        let reservation = if let Some(json) = existing_res {
            serde_json::from_str::<TransferReservation>(&json).map_err(err_internal)?
        } else {
            if !matches!(rec.state, TransferState::Imported {}) {
                return Err(Rejection::Internal {
                    message: format!(
                        "transfer {} must be imported before reservation (state={:?})",
                        transfer_id.0, rec.state
                    ),
                });
            }
            let (profile_id, plan) =
                planned_res.ok_or_else(|| err_internal("missing planned transfer reservation"))?;
            if crate::worktree::op_holds(&shared.worktree_ops, &tx, &plan.path, None)
                .map_err(err_internal)?
            {
                return Err(Rejection::Internal {
                    message: format!(
                        "worktree {} is busy with another operation",
                        plan.path.display()
                    ),
                });
            }
            let res = TransferReservation {
                profile_id,
                plan: Box::new(plan),
                completed_steps: 0,
                in_flight_hook: None,
            };
            let json = serde_json::to_string(&res).map_err(err_internal)?;
            tx.execute(
                "UPDATE transfers \
                 SET state = 'reserved', \
                     branch = ?2, \
                     worktree_path = ?3, \
                     reservation_json = ?4, \
                     setup_step = 'reserved', \
                     updated_at = ?5 \
                 WHERE transfer_id = ?1 AND state = 'imported'",
                params![
                    transfer_id.0,
                    res.plan.branch,
                    res.plan.path.to_string_lossy(),
                    json,
                    now_ms()
                ],
            )
            .map_err(err_internal)?;
            res
        };
        let rec = load_record(&tx, &transfer_id.0)
            .map_err(err_internal)?
            .ok_or(Rejection::NotFound {})?;
        tx.commit().map_err(err_internal)?;
        (rec, reservation)
    };

    // Never repeat an uncertain hook automatically.
    if let Some(hook_idx) = reservation.in_flight_hook {
        let step = format!("hook:{hook_idx}:uncertain");
        let _ = shared.with_db(|db| {
            db.execute(
                "UPDATE transfers SET setup_step = ?2, error_code = 'SetupUncertain', updated_at = ?3 \
                 WHERE transfer_id = ?1 AND state = 'setting_up'",
                params![transfer_id.0, step, now_ms()],
            )
        });
        let updated = load_record(&shared.db(), &transfer_id.0)
            .map_err(err_internal)?
            .unwrap_or(rec);
        return Ok((updated, Vec::new()));
    }

    shared
        .with_db(|db| {
            db.execute(
                "UPDATE transfers SET state = 'setting_up', updated_at = ?2 \
                 WHERE transfer_id = ?1 AND state IN ('reserved', 'setting_up')",
                params![transfer_id.0, now_ms()],
            )
        })
        .map_err(err_internal)?;

    let profile = {
        let cfg = shared.settings.config();
        crate::profile::Profile::resolve(&cfg, &reservation.profile_id).map_err(err_internal)?
    };
    let tools = crate::worktree::tools_for(shared, &profile).map_err(err_internal)?;
    let timeout = shared.settings.config().worktree.hook_timeout;

    for index in reservation.completed_steps..reservation.plan.steps.len() {
        if stop.load(Ordering::Acquire) {
            let cur = load_record(&shared.db(), &transfer_id.0)
                .map_err(err_internal)?
                .ok_or(Rejection::NotFound {})?;
            return Ok((cur, Vec::new()));
        }
        let step = &reservation.plan.steps[index];
        let (step_tag, hook_idx) = match step {
            Step::Fetch { number } => (format!("fetch:{number}"), None),
            Step::FetchBranch { .. } => ("fetch_branch".to_owned(), None),
            Step::Worktree => ("worktree".to_owned(), None),
            Step::Restore => ("restore".to_owned(), None),
            Step::Files => ("files".to_owned(), None),
            Step::Hook { index: hi, .. } => (format!("hook:{hi}"), Some(*hi)),
            Step::Name => ("name".to_owned(), None),
        };
        if let Some(hi) = hook_idx {
            reservation.in_flight_hook = Some(hi);
        }
        let running_json = serde_json::to_string(&reservation).map_err(err_internal)?;
        let claimed = shared
            .with_db(|db| {
                db.execute(
                    "UPDATE transfers SET setup_step = ?2, reservation_json = ?3, updated_at = ?4 \
                     WHERE transfer_id = ?1 AND state = 'setting_up'",
                    params![
                        transfer_id.0,
                        format!("{step_tag}:running"),
                        running_json,
                        now_ms()
                    ],
                )
            })
            .map_err(err_internal)?;
        if claimed != 1 {
            let cur = load_record(&shared.db(), &transfer_id.0)
                .map_err(err_internal)?
                .ok_or(Rejection::NotFound {})?;
            return Ok((cur, Vec::new()));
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
        if let Err(err) = reservation.plan.run(index, &mut ctx) {
            if stop.load(Ordering::Acquire) {
                let cur = load_record(&shared.db(), &transfer_id.0)
                    .map_err(err_internal)?
                    .ok_or(Rejection::NotFound {})?;
                return Ok((cur, Vec::new()));
            }
            let (code, step_label) = if hook_idx.is_some()
                && matches!(err.kind, FailKind::TimedOut | FailKind::Stopped)
            {
                ("SetupUncertain", format!("{step_tag}:uncertain"))
            } else {
                ("Internal", format!("{step_tag}:failed"))
            };
            let msg = format!("setup step {} failed: {}", step.label(), err.message);
            // Preserve the failed checkout for diagnosis/retry.
            let _ = shared.with_db(|db| {
                db.execute(
                    "UPDATE transfers \
                     SET state = CASE WHEN ?2 = 'SetupUncertain' THEN 'setting_up' ELSE 'failed' END, \
                         setup_step = ?3, error_code = ?2, error = ?4, updated_at = ?5 \
                     WHERE transfer_id = ?1 AND state = 'setting_up'",
                    params![transfer_id.0, code, step_label, msg, now_ms()],
                )
            });
            return Err(Rejection::Internal { message: msg });
        }
        reservation.in_flight_hook = None;
        reservation.completed_steps = index + 1;
        let done_json = serde_json::to_string(&reservation).map_err(err_internal)?;
        let updated = shared
            .with_db(|db| {
                db.execute(
                    "UPDATE transfers SET setup_step = ?2, reservation_json = ?3, updated_at = ?4 \
                     WHERE transfer_id = ?1 AND state = 'setting_up'",
                    params![
                        transfer_id.0,
                        format!("{step_tag}:done"),
                        done_json,
                        now_ms()
                    ],
                )
            })
            .map_err(err_internal)?;
        if updated != 1 {
            let cur = load_record(&shared.db(), &transfer_id.0)
                .map_err(err_internal)?
                .ok_or(Rejection::NotFound {})?;
            return Ok((cur, Vec::new()));
        }
    }

    if stop.load(Ordering::Acquire) {
        let cur = load_record(&shared.db(), &transfer_id.0)
            .map_err(err_internal)?
            .ok_or(Rejection::NotFound {})?;
        return Ok((cur, Vec::new()));
    }

    // Recheck branch, tip, and tracked cleanliness after setup.
    let expected_tip = rec.transport_tip.as_deref().unwrap_or_default();
    let modified = wt::check_post_setup_clean(
        &tools,
        &reservation.plan.path,
        &reservation.plan.branch,
        expected_tip,
    )
    .map_err(|e| {
        let msg = e.to_string();
        let _ = shared.with_db(|db| {
            db.execute(
                "UPDATE transfers SET state = 'failed', error_code = 'SetupModifiedFiles', error = ?2, updated_at = ?3 \
                 WHERE transfer_id = ?1 AND state = 'setting_up'",
                params![transfer_id.0, msg, now_ms()],
            )
        });
        Rejection::Internal { message: msg }
    })?;

    let _ = crate::worktree::refresh(shared, &reservation.plan.main_root);
    let (err_code, err_msg): (Option<&str>, Option<String>) = if modified.is_empty() {
        (None, None)
    } else {
        (
            Some("SetupModifiedFiles"),
            Some(format!(
                "setup modified tracked files: {}",
                modified.join(", ")
            )),
        )
    };
    let finalized = shared
        .with_db(|db| {
            db.execute(
                "UPDATE transfers \
                 SET state = 'completed', setup_step = 'completed', error_code = ?2, error = ?3, updated_at = ?4 \
                 WHERE transfer_id = ?1 AND state = 'setting_up'",
                params![transfer_id.0, err_code, err_msg, now_ms()],
            )
        })
        .map_err(err_internal)?;
    let final_rec = load_record(&shared.db(), &transfer_id.0)
        .map_err(err_internal)?
        .ok_or_else(|| err_internal("transfer disappeared after setup"))?;
    if finalized != 1 {
        return Ok((final_rec, Vec::new()));
    }
    Ok((final_rec, modified))
}

fn create_return_worktree(
    shared: &Shared,
    transfer_id: &TransferId,
    project: &ProjectId,
    branch: &str,
) -> Result<TransferRecord, Rejection> {
    wt::validate_transfer_id(&transfer_id.0).map_err(err_internal)?;
    let guard_entry = shared.transfers.entry(&transfer_id.0);
    let _guard = guard_entry.exec.lock().unwrap_or_else(|e| e.into_inner());
    let res = create_return_worktree_locked(shared, transfer_id, project, branch);
    drop(_guard);
    shared.transfers.remove_if_idle(&transfer_id.0);
    res
}

fn create_return_worktree_locked(
    shared: &Shared,
    transfer_id: &TransferId,
    project: &ProjectId,
    branch: &str,
) -> Result<TransferRecord, Rejection> {
    let rec = load_record(&shared.db(), &transfer_id.0)
        .map_err(err_internal)?
        .ok_or(Rejection::NotFound {})?;
    if rec.project_id != *project {
        return Err(Rejection::PayloadMismatch {});
    }
    if !matches!(rec.direction, TransferDirection::Return {}) {
        return Err(Rejection::Internal {
            message: format!("transfer {} is not a return transfer", transfer_id.0),
        });
    }
    if matches!(rec.state, TransferState::Completed {}) {
        if rec.branch.as_deref() == Some(branch) {
            return Ok(rec);
        }
        return Err(Rejection::PayloadMismatch {});
    }
    let resuming_reserved = matches!(rec.state, TransferState::Reserved {});
    if resuming_reserved {
        if rec.branch.as_deref() != Some(branch) {
            return Err(Rejection::PayloadMismatch {});
        }
    } else if !matches!(rec.state, TransferState::Imported {}) {
        return Err(Rejection::Internal {
            message: format!(
                "return transfer {} is not imported (state={:?})",
                transfer_id.0, rec.state
            ),
        });
    }
    let proj = crate::worktree::project_of(shared, project)
        .map_err(err_internal)?
        .ok_or(Rejection::NotFound {})?;
    let profile = crate::profile::of_project(shared, project).map_err(err_internal)?;
    let tools = crate::worktree::tools_for(shared, &profile).map_err(err_internal)?;
    let wt_path = if resuming_reserved && let Some(existing_path) = rec.worktree_path.as_deref() {
        PathBuf::from(existing_path)
    } else {
        let cfg = create::config(&tools, &proj, &proj.root).map_err(err_internal)?;
        let handle = cfg.handle(branch);
        if handle.is_empty() {
            return Err(Rejection::Internal {
                message: format!("{branch:?} gives an empty worktree name"),
            });
        }
        let wt_base = cfg
            .worktree_base(&proj.root, &tools.env)
            .map_err(err_internal)?;
        wt_base.join(&handle)
    };
    let immutable_tip = rec
        .transport_tip
        .as_deref()
        .ok_or_else(|| err_internal("return transfer missing immutable transport_tip"))?;

    // If resuming a reserved return whose worktree was already materialized
    // before interruption, verify ownership and contents (finishing WIP
    // materialization if crashed between `worktree add` and `read-tree`).
    if resuming_reserved && wt_path.is_dir() {
        let expected_head = wt::check_or_finish_review_worktree(
            &tools,
            &proj.git_dir,
            &wt_path,
            branch,
            immutable_tip,
            rec.is_wip,
        )
        .map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
        let _ = crate::worktree::refresh(shared, &proj.root);
        let db = shared.db();
        db.execute(
            "UPDATE transfers \
             SET state = 'completed', branch = ?2, worktree_path = ?3, result_head = ?4, \
                 setup_step = 'materialized', error_code = NULL, error = NULL, updated_at = ?5 \
             WHERE transfer_id = ?1 AND state = 'reserved'",
            params![
                transfer_id.0,
                branch,
                wt_path.to_string_lossy(),
                expected_head,
                now_ms()
            ],
        )
        .map_err(err_internal)?;
        return load_record(&db, &transfer_id.0)
            .map_err(err_internal)?
            .ok_or_else(|| err_internal("return transfer disappeared"));
    }

    // Reserve (branch, worktree_path) durably before touching the filesystem.
    if !resuming_reserved {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err_internal)?;
        if crate::worktree::op_holds(&shared.worktree_ops, &tx, &wt_path, None)
            .map_err(err_internal)?
        {
            return Err(Rejection::Internal {
                message: format!(
                    "worktree {} is busy with another operation",
                    wt_path.display()
                ),
            });
        }
        let changed = tx
            .execute(
                "UPDATE transfers \
                 SET state = 'reserved', branch = ?2, worktree_path = ?3, setup_step = 'materializing', updated_at = ?4 \
                 WHERE transfer_id = ?1 AND state = 'imported'",
                params![
                    transfer_id.0,
                    branch,
                    wt_path.to_string_lossy(),
                    now_ms()
                ],
            )
            .map_err(err_internal)?;
        if changed != 1 {
            return Err(Rejection::Internal {
                message: format!("return transfer {} could not be reserved", transfer_id.0),
            });
        }
        tx.commit().map_err(err_internal)?;
    }

    let (result_head, _) = match wt::create_review_worktree(
        &tools,
        &proj.root,
        &wt_path,
        branch,
        immutable_tip,
        rec.is_wip,
    ) {
        Ok(res) => res,
        Err(e) => {
            let msg = e.to_string();
            let _ = shared.with_db(|db| {
                db.execute(
                    "UPDATE transfers SET state = 'failed', error_code = ?2, error = ?3, updated_at = ?4 \
                     WHERE transfer_id = ?1 AND state = 'reserved'",
                    params![transfer_id.0, transfer_error_code(&e), msg, now_ms()],
                )
            });
            return Err(Rejection::Internal { message: msg });
        }
    };
    let _ = crate::worktree::refresh(shared, &proj.root);
    let db = shared.db();
    db.execute(
        "UPDATE transfers \
         SET state = 'completed', branch = ?2, worktree_path = ?3, result_head = ?4, \
             setup_step = 'materialized', updated_at = ?5 \
         WHERE transfer_id = ?1 AND state = 'reserved'",
        params![
            transfer_id.0,
            branch,
            wt_path.to_string_lossy(),
            result_head,
            now_ms()
        ],
    )
    .map_err(err_internal)?;
    load_record(&db, &transfer_id.0)
        .map_err(err_internal)?
        .ok_or_else(|| err_internal("return transfer disappeared"))
}

fn cancel(shared: &Shared, transfer_id: &TransferId) -> Result<TransferRecord, Rejection> {
    wt::validate_transfer_id(&transfer_id.0).map_err(err_internal)?;
    let now = now_ms();
    let db = shared.db();
    if let Some(existing) = load_record(&db, &transfer_id.0).map_err(err_internal)?
        && existing.launch_request_id.is_some()
        && !matches!(
            existing.state,
            TransferState::Canceled {} | TransferState::Completed {}
        )
    {
        return Err(Rejection::Internal {
            message: format!(
                "transfer {} is bound to a remote launch; cancel the launch instead",
                transfer_id.0
            ),
        });
    }
    db.execute(
        "UPDATE transfers SET state = 'canceled', updated_at = ?2 \
         WHERE transfer_id = ?1 AND launch_request_id IS NULL \
           AND state NOT IN ('completed', 'canceled')",
        params![transfer_id.0, now],
    )
    .map_err(err_internal)?;
    let rec = load_record(&db, &transfer_id.0)
        .map_err(err_internal)?
        .ok_or(Rejection::NotFound {})?;
    drop(db);
    if matches!(rec.state, TransferState::Canceled {}) {
        shared.transfers.signal_cancel(&transfer_id.0);
        for dir in [staging_dir(shared), returns_dir(shared)] {
            let _ = fs::remove_file(dir.join(format!("{}.part", transfer_id.0)));
            let _ = fs::remove_file(dir.join(format!("{}.bundle", transfer_id.0)));
        }
    }
    Ok(rec)
}

/// Expires abandoned `preparing`, `receiving`, and `staged` transfers past
/// `max_age_ms` (unbound to any remote launch) and removes abandoned `.part`
/// and `.bundle` files older than `max_age_ms` from both `staging/` and
/// `returns/` that are not referenced by an active transfer.
pub(crate) fn cleanup_abandoned_staging(
    shared: &Shared,
    max_age_ms: u64,
) -> Result<u64, Rejection> {
    cleanup_abandoned_staging_at(shared, now_ms(), max_age_ms)
}

/// Like [`cleanup_abandoned_staging`], using an explicit `now` timestamp for
/// deterministic pruning passes and tests.
pub(crate) fn cleanup_abandoned_staging_at(
    shared: &Shared,
    now: i64,
    max_age_ms: u64,
) -> Result<u64, Rejection> {
    let max_age_i64 = i64::try_from(max_age_ms).unwrap_or(i64::MAX);
    let cutoff = now.saturating_sub(max_age_i64);
    let sdir = staging_dir(shared);
    let candidates: Vec<String> = shared
        .with_db(|db| {
            db.prepare(
                "SELECT transfer_id FROM transfers \
                 WHERE state IN ('preparing', 'receiving', 'staged') \
                   AND launch_request_id IS NULL \
                   AND updated_at <= ?1",
            )?
            .query_map([cutoff], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(err_internal)?;
    // Skip any row whose `.part` file was modified more recently than `cutoff`
    // so an actively uploading bridge is never expired mid-transfer.
    let expired: Vec<String> = candidates
        .into_iter()
        .filter(|tid| {
            let part = sdir.join(format!("{tid}.part"));
            let recent_part = fs::symlink_metadata(&part)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .is_some_and(|d| (d.as_millis() as i64) > cutoff);
            !recent_part
        })
        .collect();
    if !expired.is_empty() {
        shared
            .with_db(|db| {
                for tid in &expired {
                    db.execute(
                        "UPDATE transfers \
                         SET state = 'failed', error_code = 'Internal', error = 'staging expired', \
                             updated_at = ?2 \
                         WHERE transfer_id = ?1 \
                           AND state IN ('preparing', 'receiving', 'staged') \
                           AND launch_request_id IS NULL \
                           AND updated_at <= ?3",
                        params![tid, now, cutoff],
                    )?;
                }
                Ok::<(), rusqlite::Error>(())
            })
            .map_err(err_internal)?;
    }
    let active: std::collections::HashSet<String> = shared
        .with_db(|db| {
            db.prepare(
                "SELECT transfer_id FROM transfers \
                 WHERE state IN ('preparing', 'receiving', 'staged', 'importing', 'reserved', 'setting_up')",
            )?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()
        })
        .map_err(err_internal)?;
    let mut removed = 0u64;
    for dir in [staging_dir(shared), returns_dir(shared)] {
        if !dir.is_dir() {
            continue;
        }
        let entries = fs::read_dir(&dir).map_err(err_internal)?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let tid = name
                .strip_suffix(".part")
                .or_else(|| name.strip_suffix(".bundle"));
            let Some(tid) = tid else {
                continue;
            };
            if active.contains(tid) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as i64);
            if modified_ms <= cutoff && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn free_bytes(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        #[allow(clippy::unnecessary_cast)]
        Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

pub(super) fn err_internal(e: impl std::fmt::Display) -> Rejection {
    Rejection::Internal {
        message: e.to_string(),
    }
}

fn fetch_internal(e: impl std::fmt::Display) -> FetchError {
    FetchError::Internal {
        message: e.to_string(),
    }
}

#[cfg(test)]
mod replay_tests {
    use super::*;
    use chasm_core::channel::{Channel, ChannelPaths};

    #[test]
    fn prepare_outgoing_replay_allows_natural_seed_fallback() {
        let home = tempfile::tempdir().unwrap();
        let channel = Channel::parse(&format!("test-tx-replay-{}", std::process::id())).unwrap();
        // SAFETY: no preconditions.
        let uid = unsafe { libc::getuid() };
        let paths = ChannelPaths::new(channel, home.path(), uid);
        let _guard = chasm_run::procs::ChannelGuard::new(paths.clone());
        let daemon = crate::Daemon::start(paths).unwrap();
        let shared = daemon.shared();
        shared.settings.set_config(chasm_config::Config::default());
        let repo = home.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| -> String {
            let out = std::process::Command::new("git")
                .current_dir(&repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "T")
                .env("GIT_AUTHOR_EMAIL", "t@e")
                .env("GIT_COMMITTER_NAME", "T")
                .env("GIT_COMMITTER_EMAIL", "t@e")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        git(&["init", "-q", "-b", "main"]);
        fs::write(repo.join("f.txt"), "hello\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let real = chasm_core::os::canonicalize(&repo).unwrap();
        let project = ProjectId("proj-replay".into());
        shared.with_db(|db| {
            db.execute(
                "INSERT INTO projects (project_id, common_git_dir, root, name, kind, created_at) \
                 VALUES (?1, ?2, ?3, 'repo', 'git', 1)",
                params![
                    project.0,
                    real.join(".git").to_string_lossy(),
                    real.to_string_lossy()
                ],
            )
            .unwrap();
        });

        let FetchBody::Transfer { body } = fetch(
            shared,
            &TransferFetch::Preview {
                project: project.clone(),
                worktree: real.to_string_lossy().into_owned(),
                mode: TransferMode::CommittedOnly {},
                base: None,
            },
        )
        .unwrap() else {
            panic!("expected transfer fetch");
        };
        let TransferFetchBody::Preview { preview } = *body else {
            panic!("expected preview");
        };

        let tid = TransferId("tx-natural-seed".into());
        // `force_seed: false` with no matching ancestor produces `is_seed: true`.
        let (rec1, m1) = prepare_outgoing(
            shared,
            &tid,
            &project,
            &real.to_string_lossy(),
            &preview.token,
            false,
            &["deadbeef".repeat(5)],
            None,
            false,
        )
        .unwrap();
        assert!(m1.is_seed, "expected natural seed fallback");

        // Replaying the exact same request with `force_seed: false` must succeed.
        let (rec2, m2) = prepare_outgoing(
            shared,
            &tid,
            &project,
            &real.to_string_lossy(),
            &preview.token,
            false,
            &["deadbeef".repeat(5)],
            None,
            false,
        )
        .unwrap();
        assert_eq!(rec1.transfer_id, rec2.transfer_id);
        assert_eq!(m1, m2);

        // Changing request identity (e.g. `is_return: true`) must still reject.
        let err = prepare_outgoing(
            shared,
            &tid,
            &project,
            &real.to_string_lossy(),
            &preview.token,
            false,
            &["deadbeef".repeat(5)],
            None,
            true,
        )
        .unwrap_err();
        assert_eq!(err, Rejection::PayloadMismatch {});
    }
}

#[cfg(test)]
mod tests;
