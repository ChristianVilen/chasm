//! Read-only host identity metadata and durable remote launch/activity
//! queries backed by the tables added in migration `0026_host.sql`.

use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    FetchBody, FetchError, LaunchRequestId, LaunchStatus, MAX_REMOTE_ACTIVITY, ProjectId,
    RemoteActivity, RemoteActivityKind, WorktreeRef,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

/// The OS hostname reported by `gethostname`, when available and UTF-8.
pub(crate) fn hostname() -> Option<String> {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: gethostname writes at most `buf.len()` bytes into `buf`.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if rc != 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let name = std::str::from_utf8(&buf[..end]).ok()?.trim();
        (!name.is_empty()).then(|| name.to_owned())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// The platform string reported in [`HostInfo`](chasm_protocol::HostInfo).
pub(crate) fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

struct LaunchRow {
    state: String,
    project_id: Option<String>,
    branch: Option<String>,
    worktree_path: Option<String>,
    setup_step: Option<String>,
    session_id: Option<String>,
    prompt_id: Option<String>,
    error: Option<String>,
}

/// Reads the durable status of `request_id` from `launch_requests`.
///
/// Missing rows return [`LaunchStatus::Missing`] rather than an error;
/// malformed rows return [`FetchError::Internal`] instead of fabricating state.
pub(crate) fn launch_status(
    db: &Connection,
    request_id: LaunchRequestId,
) -> Result<LaunchStatus, FetchError> {
    let row: Option<LaunchRow> = db
        .query_row(
            "SELECT state, project_id, branch, worktree_path, setup_step, \
                    session_id, prompt_action_id, error \
             FROM launch_requests WHERE request_id = ?1",
            [request_id.0.to_string()],
            |r| {
                Ok(LaunchRow {
                    state: r.get(0)?,
                    project_id: r.get(1)?,
                    branch: r.get(2)?,
                    worktree_path: r.get(3)?,
                    setup_step: r.get(4)?,
                    session_id: r.get(5)?,
                    prompt_id: r.get(6)?,
                    error: r.get(7)?,
                })
            },
        )
        .optional()
        .map_err(internal)?;

    let Some(LaunchRow {
        state,
        project_id,
        branch,
        worktree_path,
        setup_step,
        session_id,
        prompt_id,
        error,
    }) = row
    else {
        return Ok(LaunchStatus::Missing {});
    };

    match state.as_str() {
        "refused" => Ok(LaunchStatus::Refused {
            reason: error.ok_or_else(|| corrupt(request_id, "missing error"))?,
        }),
        "canceled" => Ok(LaunchStatus::Canceled {}),
        "preparing" | "setting_up" => {
            let worktree = match (project_id, worktree_path) {
                (Some(project), Some(path)) => Some(WorktreeRef {
                    project: ProjectId(project),
                    path,
                }),
                // A reservation may record the project before a path exists.
                (Some(_), None) | (None, None) => None,
                (None, Some(_)) => {
                    return Err(corrupt(request_id, "worktree_path without project_id"));
                }
            };
            if state == "preparing" {
                Ok(LaunchStatus::Preparing { worktree, branch })
            } else {
                Ok(LaunchStatus::SettingUp {
                    worktree,
                    branch,
                    step: setup_step,
                })
            }
        }
        "accepted" => {
            let session: SessionId = session_id
                .as_deref()
                .ok_or_else(|| corrupt(request_id, "missing session_id"))?
                .parse()
                .map_err(|_| corrupt(request_id, "invalid session_id"))?;
            let prompt: ActionId = prompt_id
                .as_deref()
                .ok_or_else(|| corrupt(request_id, "missing prompt_action_id"))?
                .parse()
                .map_err(|_| corrupt(request_id, "invalid prompt_action_id"))?;
            let worktree = match (project_id, worktree_path) {
                (Some(project), Some(path)) => WorktreeRef {
                    project: ProjectId(project),
                    path,
                },
                _ => return Err(corrupt(request_id, "missing worktree")),
            };
            Ok(LaunchStatus::Accepted {
                session,
                prompt,
                worktree,
                branch,
            })
        }
        other => Err(corrupt(request_id, &format!("unknown state {other:?}"))),
    }
}

/// Reads durable remote activity rows strictly after `after_seq`, ordered
/// ascending, along with the snapshot high-water cursor and retention status.
///
/// Passing `limit == 0` returns no rows and is used to establish a baseline
/// cursor.
pub(crate) fn activity_since(
    db: &mut Connection,
    after_seq: u64,
    limit: u32,
) -> Result<FetchBody, FetchError> {
    let after = i64::try_from(after_seq).map_err(|_| FetchError::InvalidInput {
        message: "after_seq is out of range".into(),
    })?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(internal)?;
    let pruned_through: i64 = tx
        .query_row(
            "SELECT activity_pruned_through FROM daemon WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .map_err(internal)?;
    let max_seq: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM remote_activity",
            [],
            |r| r.get(0),
        )
        .map_err(internal)?;
    let pruned_through = u64::try_from(pruned_through.max(0)).unwrap_or(0);
    let max_seq = u64::try_from(max_seq.max(0)).unwrap_or(0);
    let seq = pruned_through.max(max_seq);
    let truncated = after_seq < pruned_through;

    let mut rows = Vec::new();
    let take = limit.min(MAX_REMOTE_ACTIVITY);
    if take > 0 {
        let mut stmt = tx
            .prepare(
                "SELECT seq, kind, session_id, parent_session_id, worktree, \
                        project_id, summary, created_at \
                 FROM remote_activity \
                 WHERE seq > ?1 \
                 ORDER BY seq ASC \
                 LIMIT ?2",
            )
            .map_err(internal)?;
        let iter = stmt
            .query_map(rusqlite::params![after, i64::from(take)], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            })
            .map_err(internal)?;
        for item in iter {
            let (row_seq, kind, session_id, parent_id, worktree, project_id, summary, at_ms) =
                item.map_err(internal)?;
            let kind = match kind.as_str() {
                "worker_started" => RemoteActivityKind::WorkerStarted {},
                "worker_completed" => RemoteActivityKind::WorkerCompleted {},
                "worker_merged" => RemoteActivityKind::WorkerMerged {},
                other => {
                    return Err(FetchError::Internal {
                        message: format!("remote_activity {row_seq} has unknown kind {other:?}"),
                    });
                }
            };
            let session: SessionId = session_id.parse().map_err(|_| FetchError::Internal {
                message: format!("remote_activity {row_seq} has invalid session_id"),
            })?;
            let parent = parent_id
                .as_deref()
                .map(|s| {
                    s.parse::<SessionId>().map_err(|_| FetchError::Internal {
                        message: format!("remote_activity {row_seq} has invalid parent_session_id"),
                    })
                })
                .transpose()?;
            rows.push(RemoteActivity {
                seq: u64::try_from(row_seq).map_err(|_| FetchError::Internal {
                    message: format!("remote_activity has negative seq {row_seq}"),
                })?,
                kind,
                session,
                parent,
                worktree,
                project: project_id.map(ProjectId),
                summary,
                at_ms,
            });
        }
    }

    Ok(FetchBody::ActivitySince {
        rows,
        seq,
        truncated,
    })
}

fn corrupt(request_id: LaunchRequestId, detail: &str) -> FetchError {
    FetchError::Internal {
        message: format!("launch request {} is corrupt: {detail}", request_id.0),
    }
}

fn internal(err: impl std::fmt::Display) -> FetchError {
    FetchError::Internal {
        message: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> ActionId {
        let ch = if n < 10 { b'0' + n } else { b'A' + (n - 10) } as char;
        format!("01ARZ3NDEKTSV4RRFFQ69G5FA{ch}").parse().unwrap()
    }

    fn session(n: u8) -> SessionId {
        format!("01ARZ3NDEKTSV4RRFFQ69G5FB{}", (b'0' + n) as char)
            .parse()
            .unwrap()
    }

    #[test]
    fn launch_status_maps_all_states_and_rejects_corrupt_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();

        assert_eq!(
            launch_status(&db, LaunchRequestId(id(0))).unwrap(),
            LaunchStatus::Missing {}
        );

        let r1 = id(1);
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, branch, worktree_path, \
              request_json, created_at, updated_at) \
             VALUES (?1, 'd', 'preparing', 'p1', 'feat', '/wt/1', '{}', 1, 1)",
            [r1.to_string()],
        )
        .unwrap();
        assert_eq!(
            launch_status(&db, LaunchRequestId(r1)).unwrap(),
            LaunchStatus::Preparing {
                worktree: Some(WorktreeRef {
                    project: ProjectId("p1".into()),
                    path: "/wt/1".into(),
                }),
                branch: Some("feat".into()),
            }
        );

        let r2 = id(2);
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, branch, worktree_path, \
              request_json, setup_step, created_at, updated_at) \
             VALUES (?1, 'd', 'setting_up', 'p1', 'feat-2', '/wt/2', '{}', 'post_create', 1, 2)",
            [r2.to_string()],
        )
        .unwrap();
        assert_eq!(
            launch_status(&db, LaunchRequestId(r2)).unwrap(),
            LaunchStatus::SettingUp {
                worktree: Some(WorktreeRef {
                    project: ProjectId("p1".into()),
                    path: "/wt/2".into(),
                }),
                branch: Some("feat-2".into()),
                step: Some("post_create".into()),
            }
        );

        let r3 = id(3);
        let s3 = session(3);
        let p3 = id(4);
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, branch, worktree_path, \
              session_id, prompt_action_id, created_at, updated_at) \
             VALUES (?1, 'd', 'accepted', 'p1', 'feat', '/wt/3', ?2, ?3, 1, 3)",
            rusqlite::params![r3.to_string(), s3.to_string(), p3.to_string()],
        )
        .unwrap();
        assert_eq!(
            launch_status(&db, LaunchRequestId(r3)).unwrap(),
            LaunchStatus::Accepted {
                session: s3,
                prompt: p3,
                worktree: WorktreeRef {
                    project: ProjectId("p1".into()),
                    path: "/wt/3".into(),
                },
                branch: Some("feat".into()),
            }
        );

        let r4 = id(5);
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, error, created_at, updated_at) \
             VALUES (?1, 'd', 'refused', 'not signed in', 1, 4)",
            [r4.to_string()],
        )
        .unwrap();
        assert_eq!(
            launch_status(&db, LaunchRequestId(r4)).unwrap(),
            LaunchStatus::Refused {
                reason: "not signed in".into(),
            }
        );

        let r5 = id(6);
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, created_at, updated_at) \
             VALUES (?1, NULL, 'canceled', 1, 5)",
            [r5.to_string()],
        )
        .unwrap();
        assert_eq!(
            launch_status(&db, LaunchRequestId(r5)).unwrap(),
            LaunchStatus::Canceled {}
        );

        // Refused and canceled rows may retain project_id without a worktree_path.
        let r6 = id(7);
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, error, created_at, updated_at) \
             VALUES (?1, 'd', 'refused', 'p1', 'provider unavailable', 1, 6)",
            [r6.to_string()],
        )
        .unwrap();
        assert_eq!(
            launch_status(&db, LaunchRequestId(r6)).unwrap(),
            LaunchStatus::Refused {
                reason: "provider unavailable".into(),
            }
        );

        let r7 = id(8);
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, created_at, updated_at) \
             VALUES (?1, NULL, 'canceled', 'p1', 1, 7)",
            [r7.to_string()],
        )
        .unwrap();
        assert_eq!(
            launch_status(&db, LaunchRequestId(r7)).unwrap(),
            LaunchStatus::Canceled {}
        );

        // Preparing with project_id only omits worktree cleanly.
        let r8 = id(9);
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, request_json, created_at, updated_at) \
             VALUES (?1, 'd', 'preparing', 'p1', '{}', 1, 8)",
            [r8.to_string()],
        )
        .unwrap();
        assert_eq!(
            launch_status(&db, LaunchRequestId(r8)).unwrap(),
            LaunchStatus::Preparing {
                worktree: None,
                branch: None,
            }
        );

        // worktree_path without project_id on an active row is reported as Internal.
        let r9 = id(10);
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, worktree_path, request_json, created_at, updated_at) \
             VALUES (?1, 'd', 'preparing', '/wt/orphan', '{}', 1, 9)",
            [r9.to_string()],
        )
        .unwrap();
        assert!(matches!(
            launch_status(&db, LaunchRequestId(r9)),
            Err(FetchError::Internal { .. })
        ));
    }

    #[test]
    fn activity_since_paginates_and_tracks_retention_watermark() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();

        let s1 = session(1);
        let p0 = session(0);
        for (i, kind) in ["worker_started", "worker_completed", "worker_merged"]
            .iter()
            .enumerate()
        {
            db.execute(
                "INSERT INTO remote_activity \
                 (cause, kind, session_id, parent_session_id, worktree, project_id, summary, created_at) \
                 VALUES (?1, ?2, ?3, ?4, '/wt/1', 'p1', ?5, ?6)",
                rusqlite::params![
                    format!("c-{i}"),
                    kind,
                    s1.to_string(),
                    p0.to_string(),
                    format!("event {i}"),
                    100 + i as i64
                ],
            )
            .unwrap();
        }

        // Baseline cursor fetch returns no rows and is not truncated.
        assert_eq!(
            activity_since(&mut db, 0, 0).unwrap(),
            FetchBody::ActivitySince {
                rows: Vec::new(),
                seq: 3,
                truncated: false,
            }
        );

        // Limited page alone is not truncated.
        let FetchBody::ActivitySince {
            rows,
            seq,
            truncated,
        } = activity_since(&mut db, 0, 2).unwrap()
        else {
            panic!("expected ActivitySince");
        };
        assert_eq!(seq, 3);
        assert!(!truncated);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].seq, 1);
        assert_eq!(rows[1].seq, 2);

        // Next page picks up strictly after row 2.
        let FetchBody::ActivitySince {
            rows,
            seq,
            truncated,
        } = activity_since(&mut db, 2, 10).unwrap()
        else {
            panic!("expected ActivitySince");
        };
        assert_eq!(seq, 3);
        assert!(!truncated);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].seq, 3);
        assert_eq!(rows[0].kind, RemoteActivityKind::WorkerMerged {});

        // Prune all rows and advance watermark: empty table still reports truncated.
        db.execute("DELETE FROM remote_activity", []).unwrap();
        db.execute(
            "UPDATE daemon SET activity_pruned_through = 3 WHERE id = 1",
            [],
        )
        .unwrap();
        assert_eq!(
            activity_since(&mut db, 1, 10).unwrap(),
            FetchBody::ActivitySince {
                rows: Vec::new(),
                seq: 3,
                truncated: true,
            }
        );
        assert_eq!(
            activity_since(&mut db, 3, 10).unwrap(),
            FetchBody::ActivitySince {
                rows: Vec::new(),
                seq: 3,
                truncated: false,
            }
        );
        assert!(matches!(
            activity_since(&mut db, u64::MAX, 10),
            Err(FetchError::InvalidInput { .. })
        ));
    }

    #[test]
    fn activity_since_clamps_limit_and_reports_partial_retention() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let s1 = session(1);
        for i in 1..=(MAX_REMOTE_ACTIVITY as i64 + 5) {
            db.execute(
                "INSERT INTO remote_activity (cause, kind, session_id, created_at) \
                 VALUES (?1, 'worker_started', ?2, ?3)",
                rusqlite::params![format!("c-{i}"), s1.to_string(), i],
            )
            .unwrap();
        }

        let FetchBody::ActivitySince {
            rows,
            seq,
            truncated,
        } = activity_since(&mut db, 0, MAX_REMOTE_ACTIVITY + 50).unwrap()
        else {
            panic!("expected ActivitySince");
        };
        assert_eq!(rows.len(), MAX_REMOTE_ACTIVITY as usize);
        assert_eq!(seq, MAX_REMOTE_ACTIVITY as u64 + 5);
        assert!(!truncated);

        // Partial retention deletes prefix 1..=2 while leaving rows 3.. alive.
        db.execute("DELETE FROM remote_activity WHERE seq <= 2", [])
            .unwrap();
        db.execute(
            "UPDATE daemon SET activity_pruned_through = 2 WHERE id = 1",
            [],
        )
        .unwrap();
        let FetchBody::ActivitySince {
            rows,
            seq,
            truncated,
        } = activity_since(&mut db, 1, 2).unwrap()
        else {
            panic!("expected ActivitySince");
        };
        assert!(truncated);
        assert_eq!(seq, MAX_REMOTE_ACTIVITY as u64 + 5);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].seq, 3);
        assert_eq!(rows[1].seq, 4);
    }
}
