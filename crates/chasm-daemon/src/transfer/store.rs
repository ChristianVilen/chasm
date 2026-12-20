//! SQLite persistence for `repo_pairings` and `transfers`, including atomic
//! launch binding helpers and strict row decoding.

use std::path::Path;

use chasm_model::ActionId;
use chasm_protocol::{
    LaunchRequestId, PairingSuggestion, ProjectId, Rejection, RepoPairing, TransferDirection,
    TransferId, TransferRecord, TransferState,
};
use chasm_worktree::transfer as wt;
use rusqlite::{Connection, OptionalExtension, params, types::Type};

use super::err_internal;
use super::manifest::parse_error_code;
use crate::{Shared, now_ms};

/// Checks if any active transfer in `reserved` or `setting_up` holds `path`
/// or an overlapping parent/child directory.
pub(crate) fn path_reserved(db: &Connection, path: &Path) -> rusqlite::Result<bool> {
    let mut stmt = db.prepare_cached(
        "SELECT worktree_path FROM transfers \
         WHERE state IN ('reserved', 'setting_up') \
           AND launch_request_id IS NULL \
           AND worktree_path IS NOT NULL",
    )?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.iter().any(|p| {
        let reserved = Path::new(p);
        reserved.starts_with(path) || path.starts_with(reserved)
    }))
}

/// Validates and loads a verified incoming transfer ready to be bound to a
/// [`crate::remote_launch`] request (or already bound to `request_id`).
pub(crate) fn validate_for_launch(
    shared: &Shared,
    transfer_id: &str,
    project: &ProjectId,
    request_id: LaunchRequestId,
) -> Result<TransferRecord, String> {
    wt::validate_transfer_id(transfer_id).map_err(|e| e.to_string())?;
    let db = shared.db();
    let rec = load_record(&db, transfer_id)
        .map_err(|e| format!("cannot read transfer {transfer_id}: {e}"))?
        .ok_or_else(|| format!("transfer snapshot {transfer_id:?} not found"))?;
    if !matches!(
        rec.direction,
        TransferDirection::Incoming {} | TransferDirection::Seed {}
    ) {
        return Err(format!(
            "transfer {transfer_id} is not an incoming snapshot"
        ));
    }
    if rec.project_id != *project {
        return Err(format!(
            "transfer {transfer_id} belongs to project {}, not {}",
            rec.project_id.0, project.0
        ));
    }
    if let Some(bound) = rec.launch_request_id {
        if bound != request_id {
            return Err(format!(
                "transfer {transfer_id} is already bound to launch request {}",
                bound.0
            ));
        }
        return Ok(rec);
    }
    if !matches!(rec.state, TransferState::Imported {}) {
        return Err(format!(
            "transfer {transfer_id} is not imported and ready (state={:?})",
            rec.state
        ));
    }
    if rec.ref_name.is_none() || rec.transport_tip.is_none() {
        return Err(format!(
            "transfer {transfer_id} is missing imported ref metadata"
        ));
    }
    Ok(rec)
}

/// Atomically claims an `imported` transfer for `request_id` inside the
/// caller's `IMMEDIATE` launch reservation transaction.
pub(crate) fn claim_for_launch(
    tx: &Connection,
    transfer_id: &str,
    project: &ProjectId,
    request_id: LaunchRequestId,
    branch: &str,
    worktree_path: &str,
    now: i64,
) -> Result<(), String> {
    let changed = tx
        .execute(
            "UPDATE transfers \
             SET launch_request_id = ?2, \
                 state = 'reserved', \
                 branch = ?3, \
                 worktree_path = ?4, \
                 updated_at = ?5 \
             WHERE transfer_id = ?1 \
               AND direction IN ('incoming', 'seed') \
               AND project_id = ?6 \
               AND state = 'imported' \
               AND launch_request_id IS NULL",
            params![
                transfer_id,
                request_id.0.to_string(),
                branch,
                worktree_path,
                now,
                project.0
            ],
        )
        .map_err(|e| e.to_string())?;
    if changed != 1 {
        let already_mine: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM transfers \
                 WHERE transfer_id = ?1 AND launch_request_id = ?2)",
                params![transfer_id, request_id.0.to_string()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !already_mine {
            return Err(format!(
                "transfer {transfer_id} could not be claimed (already bound or not imported)"
            ));
        }
    }
    Ok(())
}

/// Transitions a transfer bound to `request_id` to `setting_up` inside the
/// launch setup transition transaction.
pub(crate) fn setting_up_for_launch(
    tx: &Connection,
    request_id: LaunchRequestId,
    step: &str,
    now: i64,
) -> rusqlite::Result<usize> {
    tx.execute(
        "UPDATE transfers \
         SET state = 'setting_up', \
             setup_step = COALESCE(setup_step, ?2), \
             updated_at = ?3 \
         WHERE launch_request_id = ?1 \
           AND state IN ('reserved', 'setting_up')",
        params![request_id.0.to_string(), step, now],
    )
}

/// Transitions a transfer bound to `request_id` to `completed` inside the
/// launch acceptance transaction.
pub(crate) fn complete_for_launch(
    tx: &Connection,
    request_id: LaunchRequestId,
    branch: Option<&str>,
    worktree_path: &str,
    now: i64,
) -> rusqlite::Result<usize> {
    tx.execute(
        "UPDATE transfers \
         SET state = 'completed', \
             branch = COALESCE(?2, branch), \
             worktree_path = ?3, \
             setup_step = 'accepted', \
             updated_at = ?4 \
         WHERE launch_request_id = ?1 \
           AND state IN ('reserved', 'setting_up')",
        params![request_id.0.to_string(), branch, worktree_path, now],
    )
}

/// Transitions a transfer bound to `request_id` to `failed` inside the
/// launch refusal transaction, releasing active reservation indexes while
/// preserving diagnostic details.
pub(crate) fn fail_for_launch(
    tx: &Connection,
    request_id: LaunchRequestId,
    code: &str,
    error: &str,
    now: i64,
) -> rusqlite::Result<usize> {
    tx.execute(
        "UPDATE transfers \
         SET state = 'failed', \
             error_code = ?2, \
             error = ?3, \
             updated_at = ?4 \
         WHERE launch_request_id = ?1 \
           AND state IN ('reserved', 'setting_up')",
        params![request_id.0.to_string(), code, error, now],
    )
}

/// Transitions a transfer bound to `request_id` to `canceled` inside the
/// launch cancellation transaction, releasing active reservation indexes.
pub(crate) fn cancel_for_launch(
    tx: &Connection,
    request_id: LaunchRequestId,
    now: i64,
) -> rusqlite::Result<usize> {
    tx.execute(
        "UPDATE transfers \
         SET state = 'canceled', \
             updated_at = ?2 \
         WHERE launch_request_id = ?1 \
           AND state IN ('reserved', 'setting_up')",
        params![request_id.0.to_string(), now],
    )
}

pub(super) fn validate_pairing_for_dest(
    db: &Connection,
    shared: &Shared,
    pairing_id: &str,
    project: &ProjectId,
) -> Result<(), Rejection> {
    let row: Option<(String, String, String, String)> = db
        .query_row(
            "SELECT dest_store_id, dest_channel, dest_project_id, dest_common_git_dir \
             FROM repo_pairings WHERE pairing_id = ?1",
            [pairing_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(err_internal)?;
    let Some((dest_store_id, dest_channel, dest_project_id, dest_common_git_dir)) = row else {
        return Err(Rejection::Internal {
            message: format!("unknown pairing_id {pairing_id:?}"),
        });
    };
    if dest_store_id != shared.store_id
        || dest_channel != shared.paths.channel.to_string()
        || dest_project_id != project.0
    {
        return Err(Rejection::PayloadMismatch {});
    }
    if !dest_common_git_dir.is_empty() {
        let proj_git_dir: Option<String> = db
            .query_row(
                "SELECT common_git_dir FROM projects WHERE project_id = ?1",
                [&project.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(err_internal)?
            .flatten();
        if let Some(actual) = proj_git_dir
            && actual != dest_common_git_dir
        {
            return Err(Rejection::PayloadMismatch {});
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn confirm_pairing(
    shared: &Shared,
    source_store_id: &str,
    source_project_id: &ProjectId,
    dest_store_id: &str,
    dest_channel: &str,
    dest_project_id: &ProjectId,
    dest_main_root: &str,
    origin_url: Option<&str>,
) -> Result<RepoPairing, Rejection> {
    if source_store_id.is_empty()
        || dest_store_id.is_empty()
        || dest_channel.is_empty()
        || dest_main_root.is_empty()
    {
        return Err(Rejection::Internal {
            message: "pairing fields must be non-empty".into(),
        });
    }
    // Preserve already-canonicalized wire origins (e.g. `github.com/org/repo`)
    // while still stripping credentials from raw Git URLs.
    let normalized = origin_url.and_then(chasm_core::remote::normalize_origin_wire);
    let now = now_ms();
    let candidate_id = ActionId(ulid::Ulid::generate()).to_string();
    // Resolve `dest_common_git_dir` before opening the write statement so we
    // never hold `shared.db()` across `Catalog::load`.
    let dest_common_git_dir: String =
        if dest_store_id == shared.store_id && dest_channel == shared.paths.channel.to_string() {
            let from_db = shared
                .with_db(|db| {
                    db.query_row(
                        "SELECT COALESCE(common_git_dir, '') FROM projects WHERE project_id = ?1",
                        [&dest_project_id.0],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                })
                .map_err(|e| Rejection::Internal {
                    message: e.to_string(),
                })?
                .unwrap_or_default();
            if !from_db.is_empty() {
                from_db
            } else {
                let tools = crate::worktree::tools(shared)
                    .unwrap_or_else(|_| chasm_catalog::Tools::inherit());
                chasm_catalog::Catalog::load(&tools, Path::new(dest_main_root))
                    .ok()
                    .map(|c| c.project.git_dir.to_string_lossy().into_owned())
                    .unwrap_or_default()
            }
        } else {
            String::new()
        };
    let db = shared.db();
    let row = db
        .query_row(
            "INSERT INTO repo_pairings \
             (pairing_id, source_store_id, source_project_id, dest_store_id, dest_channel, \
              dest_project_id, dest_main_root, dest_common_git_dir, origin_url, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10) \
             ON CONFLICT(source_store_id, source_project_id, dest_store_id, dest_channel, dest_project_id) \
             DO UPDATE SET dest_main_root = excluded.dest_main_root, \
                           dest_common_git_dir = CASE WHEN excluded.dest_common_git_dir <> '' THEN excluded.dest_common_git_dir ELSE repo_pairings.dest_common_git_dir END, \
                           origin_url = COALESCE(excluded.origin_url, repo_pairings.origin_url), \
                           updated_at = excluded.updated_at \
             RETURNING pairing_id, source_store_id, source_project_id, dest_store_id, dest_channel, \
                       dest_project_id, dest_main_root, dest_common_git_dir, origin_url, created_at, updated_at",
            params![
                candidate_id,
                source_store_id,
                source_project_id.0,
                dest_store_id,
                dest_channel,
                dest_project_id.0,
                dest_main_root,
                dest_common_git_dir,
                normalized,
                now
            ],
            row_to_pairing,
        )
        .map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
    Ok(row)
}

pub(super) fn list_pairings(
    db: &Connection,
    source_project: Option<&ProjectId>,
    dest_store_id: Option<&str>,
    dest_channel: Option<&str>,
) -> rusqlite::Result<Vec<RepoPairing>> {
    let mut stmt = db.prepare(
        "SELECT pairing_id, source_store_id, source_project_id, dest_store_id, dest_channel, \
                dest_project_id, dest_main_root, dest_common_git_dir, origin_url, created_at, updated_at \
         FROM repo_pairings \
         WHERE (?1 IS NULL OR source_project_id = ?1) \
           AND (?2 IS NULL OR dest_store_id = ?2) \
           AND (?3 IS NULL OR dest_channel = ?3) \
         ORDER BY updated_at DESC",
    )?;
    let rows = stmt
        .query_map(
            params![
                source_project.map(|p| p.0.as_str()),
                dest_store_id,
                dest_channel
            ],
            row_to_pairing,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub(super) fn suggest_pairings(
    shared: &Shared,
    normalized_origin: &str,
) -> Result<Vec<PairingSuggestion>, String> {
    let projects: Vec<(String, String)> = shared
        .with_db(|db| {
            db.prepare("SELECT project_id, root FROM projects WHERE common_git_dir IS NOT NULL")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(|e| e.to_string())?;
    let tools = crate::worktree::tools(shared).unwrap_or_else(|_| chasm_catalog::Tools::inherit());
    let mut out = Vec::new();
    for (project_id, root) in projects {
        if let Some(origin) = wt::origin_url(&tools, Path::new(&root))
            && origin == normalized_origin
        {
            out.push(PairingSuggestion {
                project_id: ProjectId(project_id),
                root,
                origin_url: Some(origin),
            });
        }
    }
    Ok(out)
}

pub(super) fn load_record(
    db: &Connection,
    transfer_id: &str,
) -> rusqlite::Result<Option<TransferRecord>> {
    db.query_row(
        "SELECT transfer_id, direction, state, project_id, pairing_id, branch, worktree_path, \
                departure_transfer_id, departure_tip, source_head, transport_tip, result_head, \
                is_wip, object_format, expected_sha256, expected_bytes, received_bytes, \
                ref_name, setup_step, launch_request_id, error_code, error, created_at, updated_at \
         FROM transfers WHERE transfer_id = ?1",
        [transfer_id],
        row_to_record,
    )
    .optional()
}

fn row_to_pairing(r: &rusqlite::Row<'_>) -> rusqlite::Result<RepoPairing> {
    let common_git: String = r.get(7)?;
    Ok(RepoPairing {
        pairing_id: r.get(0)?,
        source_store_id: r.get(1)?,
        source_project_id: ProjectId(r.get(2)?),
        dest_store_id: r.get(3)?,
        dest_channel: r.get(4)?,
        dest_project_id: ProjectId(r.get(5)?),
        dest_main_root: r.get(6)?,
        dest_common_git_dir: (!common_git.is_empty()).then_some(common_git),
        origin_url: r.get(8)?,
        created_at_ms: r.get(9)?,
        updated_at_ms: r.get(10)?,
    })
}

fn decode_err(col: usize, message: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        col,
        Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            message,
        )),
    )
}

fn row_to_record(r: &rusqlite::Row<'_>) -> rusqlite::Result<TransferRecord> {
    let dir_str: String = r.get(1)?;
    let state_str: String = r.get(2)?;
    let is_wip: i64 = r.get(12)?;
    let launch_id: Option<String> = r.get(19)?;
    let err_code: Option<String> = r.get(20)?;
    let direction = match dir_str.as_str() {
        "incoming" => TransferDirection::Incoming {},
        "outgoing" => TransferDirection::Outgoing {},
        "seed" => TransferDirection::Seed {},
        "return" => TransferDirection::Return {},
        other => {
            return Err(decode_err(
                1,
                format!("unknown transfer direction {other:?}"),
            ));
        }
    };
    let state = match state_str.as_str() {
        "preparing" => TransferState::Preparing {},
        "receiving" => TransferState::Receiving {},
        "staged" => TransferState::Staged {},
        "importing" => TransferState::Importing {},
        "imported" => TransferState::Imported {},
        "reserved" => TransferState::Reserved {},
        "setting_up" => TransferState::SettingUp {},
        "completed" => TransferState::Completed {},
        "failed" => TransferState::Failed {},
        "canceled" => TransferState::Canceled {},
        other => return Err(decode_err(2, format!("unknown transfer state {other:?}"))),
    };
    let launch_request_id = launch_id
        .map(|s| {
            s.parse::<ActionId>()
                .map(LaunchRequestId)
                .map_err(|_| decode_err(19, format!("invalid launch_request_id {s:?}")))
        })
        .transpose()?;
    Ok(TransferRecord {
        transfer_id: TransferId(r.get(0)?),
        direction,
        state,
        project_id: ProjectId(r.get(3)?),
        pairing_id: r.get(4)?,
        branch: r.get(5)?,
        worktree_path: r.get(6)?,
        departure_transfer_id: r.get::<_, Option<String>>(7)?.map(TransferId),
        departure_tip: r.get(8)?,
        source_head: r.get(9)?,
        transport_tip: r.get(10)?,
        result_head: r.get(11)?,
        is_wip: is_wip != 0,
        object_format: r.get(13)?,
        expected_sha256: r.get(14)?,
        expected_bytes: r.get::<_, i64>(15)?.max(0) as u64,
        received_bytes: r.get::<_, i64>(16)?.max(0) as u64,
        ref_name: r.get(17)?,
        setup_step: r.get(18)?,
        launch_request_id,
        error_code: err_code.as_deref().and_then(parse_error_code),
        error: r.get(21)?,
        created_at_ms: r.get(22)?,
        updated_at_ms: r.get(23)?,
    })
}

#[cfg(test)]
mod store_tests {
    use super::*;
    use chasm_core::channel::{Channel, ChannelPaths};

    #[test]
    fn row_to_record_rejects_corrupt_direction_state_and_launch_id() {
        let db = Connection::open_in_memory().unwrap();
        let decode = |id: &str, dir: &str, state: &str, launch_id: Option<&str>| {
            db.query_row(
                "SELECT ?1, ?2, ?3, 'p1', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, \
                        0, 'sha1', '', 0, 0, NULL, NULL, ?4, NULL, NULL, 1, 1",
                params![id, dir, state, launch_id],
                row_to_record,
            )
        };

        let err = decode("bad-dir", "bogus", "staged", None).unwrap_err();
        assert!(
            err.to_string().contains("unknown transfer direction"),
            "{err}"
        );

        let err = decode("bad-state", "incoming", "bogus", None).unwrap_err();
        assert!(err.to_string().contains("unknown transfer state"), "{err}");

        let err = decode("bad-launch", "incoming", "reserved", Some("not-a-ulid")).unwrap_err();
        assert!(
            err.to_string().contains("invalid launch_request_id"),
            "{err}"
        );

        let valid_id = "01ARZ3NDEKTSV4RRFFQ69G5FT1";
        let rec = decode("ok-row", "incoming", "reserved", Some(valid_id)).unwrap();
        assert_eq!(rec.direction, TransferDirection::Incoming {});
        assert_eq!(rec.state, TransferState::Reserved {});
        assert_eq!(
            rec.launch_request_id,
            Some(LaunchRequestId(valid_id.parse().unwrap()))
        );
    }

    #[test]
    fn confirm_pairing_preserves_canonical_origin_and_strips_raw_credentials() {
        let home = tempfile::tempdir().unwrap();
        let channel = Channel::parse(&format!("test-tx-origin-{}", std::process::id())).unwrap();
        // SAFETY: no preconditions.
        let uid = unsafe { libc::getuid() };
        let paths = ChannelPaths::new(channel, home.path(), uid);
        let _guard = chasm_run::procs::ChannelGuard::new(paths.clone());
        let daemon = crate::Daemon::start(paths).unwrap();
        let shared = daemon.shared();
        let dest_root = home.path().join("repo");
        std::fs::create_dir(&dest_root).unwrap();

        let p1 = confirm_pairing(
            shared,
            "src-s",
            &ProjectId("src-p1".into()),
            "other-s",
            "main",
            &ProjectId("dst-p1".into()),
            dest_root.to_str().unwrap(),
            Some("github.com/org/repo"),
        )
        .unwrap();
        assert_eq!(p1.origin_url.as_deref(), Some("github.com/org/repo"));

        let p2 = confirm_pairing(
            shared,
            "src-s",
            &ProjectId("src-p2".into()),
            "other-s",
            "main",
            &ProjectId("dst-p2".into()),
            dest_root.to_str().unwrap(),
            Some("https://user:secret@GitHub.com/org/repo.git/"),
        )
        .unwrap();
        assert_eq!(p2.origin_url.as_deref(), Some("github.com/org/repo"));
    }
}
