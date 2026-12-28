use super::*;

/// How long telling which removed worktrees landed may take, as the user
/// waits for the list. Those not compared by then count as not landed.
const LANDED_TIMEOUT: Duration = Duration::from_secs(2);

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
/// git and `gh`, so on a thread of the caller's. `caller` is the command
/// asking, which an inspection doesn't count as running.
pub(crate) fn fetch(
    shared: &Shared,
    what: &FetchReq,
    caller: Option<crate::removal::Caller>,
) -> Result<FetchBody, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    let project_id = match what {
        FetchReq::InspectWorktree { worktree } | FetchReq::WorktreeLog { worktree, .. } => {
            &worktree.project
        }
        FetchReq::RemovedWorktrees { project, .. }
        | FetchReq::PullRequests { project }
        | FetchReq::Branches { project }
        | FetchReq::CheckoutBranches { project, .. }
        | FetchReq::MissingEnv { project } => project,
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
                    crate::removal::inspection(shared, project_id, found, None, caller)
                        .map_err(internal)?,
                ),
            })
        }
        FetchReq::RemovedWorktrees { landed, .. } => {
            expire(shared, &tools, &project.root).map_err(internal)?;
            let listed = chasm_worktree::snapshot::list(&tools, &project.root).map_err(internal)?;
            // Read after the list: a removal whose snapshot is listed
            // started before it, so it is here unless it has ended.
            let running = running_removals(shared, &project.root).map_err(internal)?;
            // One that ended meanwhile without removing its worktree
            // deleted its snapshot first: what is still there is kept.
            let still = chasm_worktree::snapshot::list(&tools, &project.root).map_err(internal)?;
            let listed: Vec<_> = (listed.into_iter())
                .filter(|s| {
                    // One whose folder went is past what can undo it.
                    let stays = taken_by(&running, s) && s.path.exists();
                    !stays && still.contains(s)
                })
                .collect();
            let found = match landed {
                true => {
                    let by = Instant::now() + LANDED_TIMEOUT;
                    chasm_worktree::landed::landed(&tools, &project, &listed, by).unwrap_or_else(
                        |e| {
                            eprintln!("chasmd: cannot tell which removed worktrees landed: {e}");
                            None
                        },
                    )
                }
                false => None,
            };
            Ok(FetchBody::RemovedWorktrees {
                snapshots: listed
                    .into_iter()
                    .map(|s| RemovedWorktree {
                        landed: (found.as_ref())
                            .is_some_and(|f| f.references.contains(&s.reference)),
                        snapshot: s.reference,
                        path: s.path.to_string_lossy().into_owned(),
                        branch: s.branch,
                        removed_ms: s.removed_ms,
                        reason: s.reason.as_deref().and_then(RemovalReason::parse),
                        pr: s.pr,
                    })
                    .collect(),
                base: found.map(|f| f.base),
            })
        }
        FetchReq::WorktreeLog { worktree, limit } => {
            let listed = chasm_catalog::list_worktrees(&tools, &project)
                .map_err(|e| internal(e.to_string()))?;
            let path = Path::new(&worktree.path);
            let canonical = chasm_core::os::canonicalize(path).ok();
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
        FetchReq::CheckoutBranches { ask_remotes, .. } => {
            let found = chasm_worktree::list::checkouts(&tools, &project, *ask_remotes)
                .map_err(internal)?;
            Ok(FetchBody::CheckoutBranches {
                github: chasm_worktree::pr::base(&tools, shared.settings.hosts(), &project).is_ok(),
                base: chasm_worktree::create::base(&tools, &project),
                branches: (found.branches.into_iter())
                    .map(|b| chasm_protocol::CheckoutBranch {
                        name: b.name,
                        remote: b.remote,
                        author: b.author,
                        at_ms: b.at_ms,
                    })
                    .collect(),
                unreachable: found.unreachable,
            })
        }
        FetchReq::MissingEnv { .. } => Ok(FetchBody::MissingEnv {
            files: chasm_worktree::create::missing_env(&tools, &project).map_err(internal)?,
        }),
        FetchReq::PullRequests { .. } => {
            let (refs, remote, repo) =
                chasm_worktree::pr::base(&tools, shared.settings.hosts(), &project)
                    .map_err(internal)?;
            let gh = crate::publish::pr::gh_bin();
            let pulls = chasm_catalog::pulls::list_open(&tools, &gh, &repo, GH_TIMEOUT)
                .map_err(|e| internal(e.to_string()))?;
            Ok(FetchBody::PullRequests {
                repo: repo.to_string(),
                remote,
                pulls: pulls
                    .into_iter()
                    .map(|p| OpenPullRequest {
                        url: repo.pull_url(p.number),
                        number: p.number,
                        title: p.title,
                        author: p.author,
                        draft: p.draft,
                        checks: p.checks.map(crate::publish::pr::checks),
                        review_requested: p.review_requested,
                        local: (refs.pull_branch(&repo, &p.fork, &p.branch)).map(str::to_owned),
                        updated_ms: chrono::DateTime::parse_from_rfc3339(&p.updated)
                            .ok()
                            .map(|t| t.timestamp_millis()),
                        branch: p.branch,
                        fork: p.fork,
                    })
                    .collect(),
            })
        }
        _ => unreachable!(),
    }
}
