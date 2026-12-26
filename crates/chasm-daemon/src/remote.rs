//! Read-only host identity metadata and durable remote launch/activity
//! queries backed by the tables added in migration `0049_remote_servers.sql`.

use std::sync::LazyLock;

use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    CheckoutValidation, DirectoryEntry, FetchBody, FetchError, LaunchRequestId, LaunchStatus,
    MAX_DIRECTORY_ENTRIES, MAX_REMOTE_ACTIVITY, ProjectId, ProjectKind, RemoteActivity,
    RemoteActivityKind, WorktreeRef,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub(crate) use chasm_core::remote::{hostname, platform};

/// Maximum number of `remote_activity` rows kept across retention passes.
pub(crate) const MAX_STORED_ACTIVITY: usize = 10_000;

pub(crate) struct LaunchRow {
    pub(crate) state: String,
    pub(crate) project_id: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) worktree_path: Option<String>,
    pub(crate) setup_step: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) prompt_id: Option<String>,
    pub(crate) error: Option<String>,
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

    let Some(row) = row else {
        return Ok(LaunchStatus::Missing {});
    };

    project_launch_status(request_id, row)
}

/// Projects a fetched `launch_requests` row into [`LaunchStatus`], returning
/// [`FetchError::Internal`] on corrupt combinations.
pub(crate) fn project_launch_status(
    request_id: LaunchRequestId,
    row: LaunchRow,
) -> Result<LaunchStatus, FetchError> {
    let LaunchRow {
        state,
        project_id,
        branch,
        worktree_path,
        setup_step,
        session_id,
        prompt_id,
        error,
    } = row;

    // A step before the worktree's leaves none. A refusal at that step may be
    // because something else is at the path.
    let made = match setup_step.as_deref() {
        None => false,
        Some("worktree" | "worktree:running") => state == "canceled",
        Some(step) => !step.starts_with("fetch"),
    };
    let left = || match (&project_id, &worktree_path) {
        (Some(project), Some(path)) if made && std::path::Path::new(path).is_dir() => {
            Some(chasm_protocol::LeftWorktree {
                worktree: WorktreeRef {
                    project: ProjectId(project.clone()),
                    path: path.clone(),
                },
                branch: branch.clone(),
            })
        }
        _ => None,
    };
    match state.as_str() {
        "refused" => Ok(LaunchStatus::Refused {
            left: left(),
            reason: error.ok_or_else(|| corrupt(request_id, "missing error"))?,
        }),
        "canceled" => Ok(LaunchStatus::Canceled { left: left() }),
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

/// Returns the accepted remote launch root session for `session` (itself or
/// any ancestor along `sessions.parent_session`), or `None` for local sessions.
/// Uses `UNION` so any malformed parent cycle terminates cleanly.
pub(crate) fn remote_root(
    db: &Connection,
    session: SessionId,
) -> rusqlite::Result<Option<SessionId>> {
    let found: Option<String> = db
        .query_row(
            "WITH RECURSIVE ancestry(session_id) AS ( \
                 SELECT ?1 \
                 UNION \
                 SELECT s.parent_session \
                 FROM sessions s \
                 JOIN ancestry a ON s.session_id = a.session_id \
                 WHERE s.parent_session IS NOT NULL \
             ) \
             SELECT a.session_id \
             FROM ancestry a \
             JOIN launch_requests l ON l.session_id = a.session_id \
             WHERE l.state = 'accepted' \
             LIMIT 1",
            [session.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.and_then(|s| s.parse().ok()))
}

/// Whether this chasmd is a server's. Asked first as chasmd starts, before
/// an update can replace the files that tell.
pub(crate) fn on_server() -> bool {
    static SERVER: LazyLock<bool> = LazyLock::new(|| chasm_core::remote::headless() == Some(true));
    *SERVER
}

/// Whether `session`'s work is recorded for a user who is away: every
/// session's on a server, and elsewhere that of a remote launch and of the
/// sessions started from it.
pub(crate) fn recorded(db: &Connection, session: SessionId) -> rusqlite::Result<bool> {
    Ok(on_server() || remote_root(db, session)?.is_some())
}

/// Durable activity event written to `remote_activity`.
pub(crate) enum Activity<'a> {
    Started {
        session: SessionId,
        parent: SessionId,
        worktree: Option<&'a str>,
        project: Option<&'a ProjectId>,
        at_ms: i64,
    },
    Completed {
        cause: &'a str,
        session: SessionId,
        parent: SessionId,
        worktree: &'a str,
        at_ms: i64,
    },
    Merged {
        cause: &'a str,
        session: SessionId,
        parent: SessionId,
        worktree: &'a str,
        summary: &'a str,
        at_ms: i64,
    },
}

/// Inserts a durable `remote_activity` row deduplicated strictly on
/// `UNIQUE(cause)` so unrelated constraint failures surface.
pub(crate) fn record_activity(tx: &Connection, activity: Activity<'_>) -> rusqlite::Result<bool> {
    let start_cause;
    let (cause, kind_str, session, parent, worktree, project, summary, at_ms) = match activity {
        Activity::Started {
            session,
            parent,
            worktree,
            project,
            at_ms,
        } => {
            start_cause = format!("start:{session}");
            (
                start_cause.as_str(),
                "worker_started",
                session,
                Some(parent),
                worktree,
                project,
                None,
                at_ms,
            )
        }
        Activity::Completed {
            cause,
            session,
            parent,
            worktree,
            at_ms,
        } => (
            cause,
            "worker_completed",
            session,
            Some(parent),
            Some(worktree),
            None,
            None,
            at_ms,
        ),
        Activity::Merged {
            cause,
            session,
            parent,
            worktree,
            summary,
            at_ms,
        } => (
            cause,
            "worker_merged",
            session,
            Some(parent),
            Some(worktree),
            None,
            Some(summary),
            at_ms,
        ),
    };
    let inserted = tx.execute(
        "INSERT INTO remote_activity \
         (cause, kind, session_id, parent_session_id, worktree, project_id, summary, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(cause) DO NOTHING",
        params![
            cause,
            kind_str,
            session.to_string(),
            parent.map(|p| p.to_string()),
            worktree,
            project.map(|p| p.0.as_str()),
            summary,
            at_ms,
        ],
    )?;
    Ok(inserted > 0)
}

/// Prunes a contiguous prefix of `remote_activity` rows older than `cutoff` or
/// exceeding [`MAX_STORED_ACTIVITY`], advancing `daemon.activity_pruned_through`
/// in the same transaction so `ActivitySince` accurately reports `truncated`.
pub(crate) fn prune_activity(tx: &Connection, cutoff: i64) -> rusqlite::Result<usize> {
    let age_seq: Option<i64> = tx
        .query_row(
            "SELECT MAX(seq) FROM remote_activity WHERE created_at < ?1",
            [cutoff],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let count_seq: Option<i64> = tx
        .query_row(
            "SELECT seq FROM remote_activity ORDER BY seq DESC LIMIT 1 OFFSET ?1",
            [MAX_STORED_ACTIVITY as i64],
            |r| r.get(0),
        )
        .optional()?;
    let prune_through = match (age_seq, count_seq) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    let Some(prune_through) = prune_through else {
        return Ok(0);
    };
    let deleted = tx.execute(
        "DELETE FROM remote_activity WHERE seq <= ?1",
        [prune_through],
    )?;
    if deleted > 0 {
        tx.execute(
            "UPDATE daemon SET activity_pruned_through = max(activity_pruned_through, ?1) \
             WHERE id = 1",
            [prune_through],
        )?;
    }
    Ok(deleted)
}

/// Lists subdirectories of an absolute directory path, bounded by
/// [`MAX_DIRECTORY_ENTRIES`] and paginated lexicographically with `after`.
pub(crate) fn browse_directory(
    path: &str,
    after: Option<&str>,
    limit: u32,
) -> Result<FetchBody, FetchError> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return Err(FetchError::InvalidInput {
            message: "path must be non-empty and contain no control characters".into(),
        });
    }
    let raw = std::path::Path::new(path);
    if !raw.is_absolute() {
        return Err(FetchError::InvalidInput {
            message: "path must be absolute".into(),
        });
    }
    let dir = match chasm_core::os::canonicalize(raw) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(FetchError::NotFound {}),
        Err(e) => return Err(internal(e)),
    };
    let meta = std::fs::metadata(&dir).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            FetchError::NotFound {}
        } else {
            internal(e)
        }
    })?;
    if !meta.is_dir() {
        return Err(FetchError::InvalidInput {
            message: format!("{} is not a directory", dir.display()),
        });
    }
    let read = std::fs::read_dir(&dir).map_err(internal)?;
    let mut dirs: Vec<(String, String)> = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if let Some(cursor) = after
            && name <= cursor
        {
            continue;
        }
        let entry_path = entry.path();
        if !entry_path.is_dir() {
            continue;
        }
        let Some(path_str) = entry_path.to_str() else {
            continue;
        };
        dirs.push((name.to_owned(), path_str.to_owned()));
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    let take = limit.min(MAX_DIRECTORY_ENTRIES) as usize;
    let has_more = take > 0 && dirs.len() > take;
    dirs.truncate(take);
    let next = if has_more {
        dirs.last().map(|(name, _)| name.clone())
    } else {
        None
    };
    let entries = dirs
        .into_iter()
        .map(|(name, path)| DirectoryEntry { name, path })
        .collect();
    let parent = dir
        .parent()
        .filter(|p| *p != dir.as_path())
        .map(|p| p.to_string_lossy().into_owned());
    Ok(FetchBody::BrowseDirectory {
        path: dir.to_string_lossy().into_owned(),
        parent,
        entries,
        next,
    })
}

/// Validates a path on this host as a Git checkout or folder project without
/// creating or modifying anything.
pub(crate) fn validate_checkout(
    db: &Connection,
    config: &chasm_config::Config,
    tools: &chasm_catalog::Tools,
    path: &str,
) -> Result<FetchBody, FetchError> {
    let invalid = |message: String| {
        Ok(FetchBody::ValidateCheckout {
            result: CheckoutValidation::Invalid { message },
        })
    };
    if path.is_empty() || path.chars().any(char::is_control) {
        return invalid("path must be non-empty and contain no control characters".into());
    }
    let raw = std::path::Path::new(path);
    if !raw.is_absolute() {
        return invalid("path must be absolute".into());
    }
    let meta = match std::fs::metadata(raw) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(FetchBody::ValidateCheckout {
                result: CheckoutValidation::Missing {},
            });
        }
        Err(e) => {
            return Ok(FetchBody::ValidateCheckout {
                result: CheckoutValidation::Unreadable {
                    message: e.to_string(),
                },
            });
        }
    };
    if !meta.is_dir() {
        return Ok(FetchBody::ValidateCheckout {
            result: CheckoutValidation::NotDirectory {},
        });
    }
    let real = chasm_core::os::canonicalize(raw).unwrap_or_else(|_| raw.to_path_buf());
    let real_str = real.to_string_lossy().into_owned();
    let profiles = config.profiles.as_deref().unwrap_or_default();
    if crate::folder::is_home(&real) {
        let project: Option<(String, Option<String>)> = db
            .query_row(
                "SELECT project_id, profile_id FROM projects \
                 WHERE root = ?1 AND common_git_dir IS NULL LIMIT 1",
                [&real_str],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        let (project, profile) = match project {
            Some((id, prof)) => (Some(ProjectId(id)), prof),
            None => (
                None,
                crate::profile::by_roots(profiles, &real)
                    .flatten()
                    .map(str::to_owned),
            ),
        };
        return Ok(FetchBody::ValidateCheckout {
            result: CheckoutValidation::Valid {
                path: real_str,
                kind: ProjectKind::Home,
                project,
                profile,
                main: None,
                branch: None,
                head: None,
            },
        });
    }
    match chasm_catalog::Catalog::load(tools, &real) {
        Ok(catalog) => {
            let git_dir_str = catalog.project.git_dir.to_string_lossy().into_owned();
            let main_str = catalog.project.root.to_string_lossy().into_owned();
            let found_wt = catalog
                .worktrees
                .iter()
                .filter(|w| w.path == real || real.starts_with(&w.path))
                .max_by_key(|w| w.path.components().count());
            let branch = found_wt.and_then(|w| w.branch_name().map(str::to_owned));
            let head = found_wt.and_then(|w| w.head.clone());
            let project: Option<(String, Option<String>)> = db
                .query_row(
                    "SELECT project_id, profile_id FROM projects WHERE common_git_dir = ?1 LIMIT 1",
                    [&git_dir_str],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(internal)?;
            let (project, profile) = match project {
                Some((id, prof)) => (Some(ProjectId(id)), prof),
                None => (
                    None,
                    crate::profile::by_roots(profiles, &catalog.project.root)
                        .flatten()
                        .map(str::to_owned),
                ),
            };
            return Ok(FetchBody::ValidateCheckout {
                result: CheckoutValidation::Valid {
                    path: real_str,
                    kind: ProjectKind::Git,
                    project,
                    profile,
                    main: Some(main_str),
                    branch,
                    head,
                },
            });
        }
        Err(e) if real.join(".git").exists() => {
            return invalid(format!("invalid git repository: {e}"));
        }
        Err(_) => {}
    }
    if let Err(e) = std::fs::read_dir(&real) {
        return Ok(FetchBody::ValidateCheckout {
            result: CheckoutValidation::Unreadable {
                message: e.to_string(),
            },
        });
    }
    let project: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT project_id, profile_id FROM projects \
             WHERE root = ?1 AND common_git_dir IS NULL LIMIT 1",
            [&real_str],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(internal)?;
    let (project, profile) = match project {
        Some((id, prof)) => (Some(ProjectId(id)), prof),
        None => (
            None,
            crate::profile::by_roots(profiles, &real)
                .flatten()
                .map(str::to_owned),
        ),
    };
    Ok(FetchBody::ValidateCheckout {
        result: CheckoutValidation::Valid {
            path: real_str,
            kind: ProjectKind::Folder,
            project,
            profile,
            main: None,
            branch: None,
            head: None,
        },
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
                left: None,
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
            LaunchStatus::Canceled { left: None }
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
                left: None,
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
            LaunchStatus::Canceled { left: None }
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

    #[test]
    fn remote_root_walks_ancestry_and_terminates_on_cycles() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let root = session(0);
        let child = session(1);
        let grandchild = session(2);
        let local = session(3);
        let local_child = session(4);
        let cyc_a = session(5);
        let cyc_b = session(6);

        for (s, parent) in [
            (root, None),
            (child, Some(root)),
            (grandchild, Some(child)),
            (local, None),
            (local_child, Some(local)),
            (cyc_a, Some(cyc_b)),
            (cyc_b, Some(cyc_a)),
        ] {
            crate::command::insert_session(
                &db,
                s,
                "default",
                "/tmp",
                chasm_model::Harness::Claude,
                false,
                1,
            )
            .unwrap();
            crate::command::set_parent(&db, s, parent).unwrap();
        }
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, worktree_path, \
              session_id, prompt_action_id, created_at, updated_at) \
             VALUES (?1, 'd', 'accepted', 'p1', '/wt/r', ?2, ?3, 1, 1)",
            params![id(1).to_string(), root.to_string(), id(2).to_string()],
        )
        .unwrap();

        assert_eq!(remote_root(&db, root).unwrap(), Some(root));
        assert_eq!(remote_root(&db, child).unwrap(), Some(root));
        assert_eq!(remote_root(&db, grandchild).unwrap(), Some(root));
        assert_eq!(remote_root(&db, local).unwrap(), None);
        assert_eq!(remote_root(&db, local_child).unwrap(), None);
        assert_eq!(remote_root(&db, cyc_a).unwrap(), None);

        assert!(recorded(&db, grandchild).unwrap());
        assert!(!recorded(&db, local_child).unwrap());
    }

    #[test]
    fn record_and_prune_activity_dedup_and_advance_watermark() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let s1 = session(1);
        let p0 = session(0);
        let proj = ProjectId("p1".into());

        assert!(
            record_activity(
                &db,
                Activity::Started {
                    session: s1,
                    parent: p0,
                    worktree: Some("/wt/1"),
                    project: Some(&proj),
                    at_ms: 100,
                },
            )
            .unwrap()
        );
        // Duplicate cause is ignored.
        assert!(
            !record_activity(
                &db,
                Activity::Started {
                    session: s1,
                    parent: p0,
                    worktree: Some("/wt/1"),
                    project: Some(&proj),
                    at_ms: 101,
                },
            )
            .unwrap()
        );
        assert!(
            record_activity(
                &db,
                Activity::Completed {
                    cause: "complete:s1:1.1",
                    session: s1,
                    parent: p0,
                    worktree: "/wt/1",
                    at_ms: 200,
                },
            )
            .unwrap()
        );
        assert!(
            record_activity(
                &db,
                Activity::Merged {
                    cause: "merge:a1",
                    session: s1,
                    parent: p0,
                    worktree: "/wt/1",
                    summary: "merged",
                    at_ms: 300,
                },
            )
            .unwrap()
        );

        // Non-conflict constraint violation (bad CHECK kind) must still surface.
        assert!(
            db.execute(
                "INSERT INTO remote_activity (cause, kind, session_id, created_at) \
                 VALUES ('bad', 'invalid_kind', ?1, 1)",
                [s1.to_string()],
            )
            .is_err()
        );

        assert_eq!(prune_activity(&db, 250).unwrap(), 2);
        let FetchBody::ActivitySince {
            rows,
            seq,
            truncated,
        } = activity_since(&mut db, 0, 10).unwrap()
        else {
            panic!("expected ActivitySince");
        };
        assert!(truncated);
        // AUTOINCREMENT seq advances past the ignored duplicate row too.
        assert_eq!(seq, 4);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, RemoteActivityKind::WorkerMerged {});
    }

    #[test]
    fn browse_directory_paginates_filters_and_validates_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in ["alpha", "beta", "gamma", ".hidden"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        std::fs::write(root.join("plain-file"), "x").unwrap();

        let FetchBody::BrowseDirectory {
            parent,
            entries,
            next,
            ..
        } = browse_directory(root.to_str().unwrap(), None, 2).unwrap()
        else {
            panic!("expected BrowseDirectory");
        };
        assert!(parent.is_some());
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "beta"]
        );
        assert_eq!(next.as_deref(), Some("beta"));

        let FetchBody::BrowseDirectory { entries, next, .. } =
            browse_directory(root.to_str().unwrap(), next.as_deref(), 2).unwrap()
        else {
            panic!("expected BrowseDirectory");
        };
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["gamma"]
        );
        assert_eq!(next, None);

        assert!(matches!(
            browse_directory("relative/path", None, 10),
            Err(FetchError::InvalidInput { .. })
        ));
        assert!(matches!(
            browse_directory(root.join("missing").to_str().unwrap(), None, 10),
            Err(FetchError::NotFound {})
        ));
        assert!(matches!(
            browse_directory(root.join("plain-file").to_str().unwrap(), None, 10),
            Err(FetchError::InvalidInput { .. })
        ));
    }

    #[test]
    fn validate_checkout_handles_git_folder_missing_file_and_invalid() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let config = chasm_config::Config::default();
        let tools = chasm_catalog::Tools {
            git: "git".into(),
            env: Vec::new(),
            lease: None,
            worktree: Default::default(),
        };
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let run_git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(&repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "T")
                .env("GIT_AUTHOR_EMAIL", "t@e")
                .env("GIT_COMMITTER_NAME", "T")
                .env("GIT_COMMITTER_EMAIL", "t@e")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("f"), "hi\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-q", "-m", "init"]);

        let FetchBody::ValidateCheckout { result } =
            validate_checkout(&db, &config, &tools, repo.to_str().unwrap()).unwrap()
        else {
            panic!("expected ValidateCheckout");
        };
        match result {
            CheckoutValidation::Valid {
                kind,
                main,
                branch,
                head,
                ..
            } => {
                assert_eq!(kind, ProjectKind::Git);
                assert!(main.is_some());
                assert_eq!(branch.as_deref(), Some("main"));
                assert!(head.is_some());
            }
            other => panic!("expected Valid git, got {other:?}"),
        }

        let folder = tmp.path().join("plain");
        std::fs::create_dir(&folder).unwrap();
        assert!(matches!(
            validate_checkout(&db, &config, &tools, folder.to_str().unwrap()).unwrap(),
            FetchBody::ValidateCheckout {
                result: CheckoutValidation::Valid {
                    kind: ProjectKind::Folder,
                    ..
                }
            }
        ));

        let file = tmp.path().join("not-a-dir");
        std::fs::write(&file, "x").unwrap();
        assert!(matches!(
            validate_checkout(&db, &config, &tools, file.to_str().unwrap()).unwrap(),
            FetchBody::ValidateCheckout {
                result: CheckoutValidation::NotDirectory {}
            }
        ));
        assert!(matches!(
            validate_checkout(
                &db,
                &config,
                &tools,
                tmp.path().join("nope").to_str().unwrap()
            )
            .unwrap(),
            FetchBody::ValidateCheckout {
                result: CheckoutValidation::Missing {}
            }
        ));
        assert!(matches!(
            validate_checkout(&db, &config, &tools, "relative").unwrap(),
            FetchBody::ValidateCheckout {
                result: CheckoutValidation::Invalid { .. }
            }
        ));
    }
}
