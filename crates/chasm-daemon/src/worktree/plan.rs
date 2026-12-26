use super::*;

/// What an action that starts comes to.
pub(super) enum Planned {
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
pub(super) struct Owner {
    pub(super) project: ProjectId,
    pub(super) profile: crate::profile::Profile,
}

/// Whether `project` is in profile `profile`.
pub(crate) fn still_in(
    db: &Connection,
    project: &ProjectId,
    profile: &str,
) -> rusqlite::Result<bool> {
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
pub(super) fn plan(
    shared: &Shared,
    action_id: ActionId,
    hash: &[u8],
    action: &Action,
    on_merge: Option<i64>,
) -> Result<Planned, ActResult> {
    {
        let db = shared.db();
        decided(&db, shared, action_id, hash)?;
    }
    let source = match action {
        Action::MoveSession { session, .. } => Some(
            moving::source(shared, *session)
                .map_err(|reason| store_rejection(shared, action_id, hash, rejected(reason)))?,
        ),
        _ => None,
    };
    let (project_id, kind) = match action {
        Action::MoveSession { to, .. } => {
            let kind = match to {
                chasm_protocol::MoveTarget::NewBranch { .. } => WorktreeOpKind::Create,
                chasm_protocol::MoveTarget::Worktree { .. } => WorktreeOpKind::Move,
            };
            (&source.as_ref().expect("read above").owner.project, kind)
        }
        Action::CreateWorktree { project, .. } => (project, WorktreeOpKind::Create),
        Action::RecreateWorktree { worktree, .. } => (&worktree.project, WorktreeOpKind::Create),
        Action::RestoreWorktree { project, .. } => (project, WorktreeOpKind::Restore),
        Action::RemoveWorktree { worktree, .. } => (&worktree.project, WorktreeOpKind::Remove),
        _ => unreachable!("only operations that start are admitted"),
    };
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
            start,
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
            mode,
            issue,
            issue_title,
            last_picked,
            ..
        } => {
            let requested = start.as_ref().map(|path| project.root.join(path));
            let start = requested.as_deref().unwrap_or(&project.root);
            if start != project.root
                && (!start.is_dir()
                    || chasm_catalog::Catalog::load(&tools, start)
                        .map_err(|e| fail(e.to_string()))?
                        .project
                        .git_dir
                        != project.git_dir)
            {
                return Err(fail("starting directory is outside this project".into()));
            }
            let config = create::config(&tools, &project, start).map_err(fail)?;
            if let Some(model) = model {
                harness.check_model(model).map_err(&fail)?;
            }
            if let Some(effort) = effort {
                harness.check_effort(effort).map_err(&fail)?;
            }
            if let Some(mode) = mode
                && !harness.modes().contains(mode)
            {
                return Err(fail(format!(
                    "{} has no {} mode",
                    harness.display_name(),
                    mode.as_str()
                )));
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
            request.mode = *mode;
            request.last_picked = *last_picked && !first && model.is_none() && effort.is_none();
            // Only a worktree with an agent needs its harness to start.
            if *agent || first {
                let driver = crate::harness::startable(*harness, &profile).map_err(|reason| {
                    store_rejection(shared, action_id, hash, rejected(Rejection::from(reason)))
                })?;
                crate::attach::check(
                    &shared.paths,
                    prompt.as_deref().unwrap_or_default(),
                    attachments,
                )
                .map_err(|reason| {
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
            // The number is one of the repository the project's row shows;
            // without one it names no issue.
            request.issue = issue.and_then(|number| {
                let repo = shared.publisher.repo_url(project_id)?;
                Some(chasm_worktree::snapshot::IssueRef { repo, number })
            });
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
                match chasm_worktree::pr::plan_with_config(
                    &tools,
                    shared.settings.hosts(),
                    &project,
                    &pull,
                    config,
                )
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
                    let named = match issue {
                        Some(number) => Named::Name(chasm_worktree::naming::for_issue(
                            *number,
                            issue_title.as_deref().unwrap_or_default(),
                        )),
                        None => name_first(shared, action_id, &profile, prompt),
                    };
                    match named {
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
                let explicit_base = base.as_deref().map(str::trim).filter(|b| !b.is_empty());
                let from_session = *from;
                let req = CreateRequest {
                    branch: (!name.is_empty()).then_some(name),
                    generated: generated.as_deref(),
                    base: explicit_base,
                    start: Some(start),
                };
                Plan::Create(Box::new(
                    create::plan_with_parent_resolver(&tools, &project, &req, config, || {
                        match from_session {
                            Some(from_session) => {
                                resolve_inherited_parent(shared, &tools, &project, from_session)
                            }
                            None => Ok(None),
                        }
                    })
                    .map_err(fail)?,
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
            request.issue.clone_from(&found.issue);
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
        Action::MoveSession {
            to,
            with_changes,
            go_on,
            ..
        } => {
            let source = source.as_ref().expect("read above");
            let (plan, moving) = moving::plan(
                shared,
                &tools,
                &project,
                source,
                to,
                (*with_changes, *go_on),
            )
            .map_err(|reason| store_rejection(shared, action_id, hash, rejected(reason)))?;
            request.moving = Some(moving);
            plan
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
            session: source.as_ref().map(|s| s.id),
            placed: false,
            moved: false,
            undo: false,
            waits: source.as_ref().is_some_and(|s| s.busy),
        }),
        namer_asked.filter(|_| renames),
    ))
}

/// Records a planned operation as running, unless another run holds its
/// worktree; or as waiting, which is its action's result.
pub(super) fn admit(
    shared: &Shared,
    running: &HashMap<ActionId, Waiters>,
    op: Op,
    profile: &str,
) -> Result<Op, ActResult> {
    let (action_id, hash, kind) = (op.id, op.hash.clone(), op.kind);
    let hash = hash.as_slice();
    if !op.waits && busy(shared, running, op.path()) {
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
    if let Some(session) = op.session
        && let Err(reason) = moving::free(&tx, session, None).map_err(internal)?
    {
        let result = rejected(reason);
        command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
        tx.commit().map_err(internal)?;
        return Err(result);
    }
    // A removal takes a worktree whose setup stopped short, and the setup
    // with it; one still running keeps the worktree.
    let mut ended = Vec::new();
    if op.kind == WorktreeOpKind::Remove {
        let setups = match leaving_held(&tx, op.path()).map_err(internal)? {
            true => None,
            false => end_stopped(&tx, op.path(), op.started_ms).map_err(internal)?,
        };
        match setups {
            Some(setups) => ended = setups,
            None => {
                let result = rejected(Rejection::WorktreeBusy {});
                command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
                tx.commit().map_err(internal)?;
                return Err(result);
            }
        }
    }
    tx.execute(
        "INSERT INTO worktree_ops (op_id, kind, project_id, state, plan, request, step, \
         pending_action, pending_hash, started_at, updated_at, path, attempt, session_id, \
         moves) \
         VALUES (?1, ?2, ?3, ?11, ?4, ?5, 0, ?12, ?6, ?7, ?7, ?8, ?1, ?9, ?10)",
        params![
            action_id.to_string(),
            kind_name(kind),
            op.project.0,
            serde_json::to_string(&op.plan).expect("a plan encodes"),
            serde_json::to_string(&op.request).expect("a request encodes"),
            (!op.waits).then_some(hash),
            op.started_ms,
            op.path().to_string_lossy(),
            op.session.map(|s| s.to_string()),
            op.request.moving.as_ref().map(|_| "pending"),
            if op.waits { "waiting" } else { "running" },
            (!op.waits).then(|| action_id.to_string()),
        ],
    )
    .map_err(internal)?;
    if op.waits {
        let result = move_waits(op.id);
        command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
        tx.commit().map_err(internal)?;
        drop(db);
        publish(shared, op.id, Some(op.row(0, WorktreeOpState::Waiting {})));
        held_changed(shared, op.session);
        if let Some(session) = op.session {
            // The turn may have ended since it was looked at.
            shared.poke(&session.to_string());
        }
        return Err(result);
    }
    tx.commit().map_err(internal)?;
    drop(db);
    for (setup, session) in ended {
        publish(shared, setup, None);
        shared.engine().control_changed(&session);
    }
    Ok(op)
}

/// For a genuinely new branch requested by an agent in an accepted remote job
/// (or a descendant of one), returns the immediate parent session's checked-out
/// local branch after verifying it exists and is clean. Returns `None` for
/// unrelated local sessions, different projects, or existing branches.
fn resolve_inherited_parent(
    shared: &Shared,
    tools: &Tools,
    project: &Project,
    from: SessionId,
) -> Result<Option<String>, String> {
    let parent_cwd: Option<String> = {
        let db = shared.db();
        if crate::remote::remote_root(&db, from)
            .map_err(|e| e.to_string())?
            .is_none()
        {
            return Ok(None);
        }
        db.query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [from.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
    };
    let Some(parent_cwd) = parent_cwd.filter(|c| !c.trim().is_empty()) else {
        return Err(
            "remote parent session has no checkout directory; pass --base explicitly".into(),
        );
    };
    let parent_path = Path::new(&parent_cwd);
    if !parent_path.is_dir() {
        return Err(format!(
            "remote parent checkout {} is missing; cannot inherit its branch (pass --base explicitly)",
            parent_path.display()
        ));
    }
    let parent_catalog = chasm_catalog::Catalog::load(tools, parent_path).map_err(|e| {
        format!(
            "cannot read remote parent checkout {}: {e}; pass --base explicitly",
            parent_path.display()
        )
    })?;
    if parent_catalog.project.git_dir != project.git_dir {
        return Ok(None);
    }
    create::parent_branch(tools, &project.root, parent_path).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_core::channel::{Channel, ChannelPaths};

    #[test]
    fn missing_or_invalid_remote_parent_checkout_refuses_instead_of_falling_back() {
        let home = tempfile::tempdir().unwrap();
        let channel = Channel::parse(&format!("test-plan-parent-{}", std::process::id())).unwrap();
        // SAFETY: no preconditions.
        let uid = unsafe { libc::getuid() };
        let paths = ChannelPaths::new(channel, home.path(), uid);
        let _guard = chasm_run::procs::ChannelGuard::new(paths.clone());
        let daemon = crate::Daemon::start(paths).unwrap();
        let shared = daemon.shared();
        let repo = home.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let tools = chasm_catalog::Tools::inherit();
        let out = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q", "-b", "main"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let project = Project {
            root: chasm_core::os::canonicalize(&repo).unwrap(),
            git_dir: chasm_core::os::canonicalize(&repo).unwrap().join(".git"),
        };

        let missing_parent = chasm_model::SessionId(
            "01ARZ3NDEKTSV4RRFFQ69G5FB1"
                .parse::<chasm_model::ActionId>()
                .unwrap()
                .0,
        );
        let corrupt_dir = home.path().join("not-a-repo");
        std::fs::create_dir(&corrupt_dir).unwrap();
        let corrupt_parent = chasm_model::SessionId(
            "01ARZ3NDEKTSV4RRFFQ69G5FB2"
                .parse::<chasm_model::ActionId>()
                .unwrap()
                .0,
        );
        let missing_path = home.path().join("does-not-exist");
        shared.with_db(|db| {
            for (sid, cwd) in [
                (missing_parent, missing_path.as_path()),
                (corrupt_parent, corrupt_dir.as_path()),
            ] {
                db.execute(
                    "INSERT INTO sessions (session_id, profile_id, cwd, harness, created_at) \
                     VALUES (?1, 'default', ?2, 'claude', 1)",
                    rusqlite::params![sid.to_string(), cwd.to_string_lossy()],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO launch_requests \
                     (request_id, digest, state, session_id, prompt_action_id, project_id, worktree_path, created_at, updated_at) \
                     VALUES (?1, ?1, 'accepted', ?2, ?3, 'p1', ?4, 1, 1)",
                    rusqlite::params![
                        format!("req-{sid}"),
                        sid.to_string(),
                        format!("prompt-{sid}"),
                        cwd.to_string_lossy()
                    ],
                )
                .unwrap();
            }
        });

        let err1 = resolve_inherited_parent(shared, &tools, &project, missing_parent).unwrap_err();
        assert!(err1.contains("missing"), "unexpected error: {err1}");

        let err2 = resolve_inherited_parent(shared, &tools, &project, corrupt_parent).unwrap_err();
        assert!(
            err2.contains("cannot read remote parent checkout"),
            "unexpected error: {err2}"
        );

        // Existing branch does not invoke the parent resolver even if parent checkout is missing.
        let out = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["commit", "--allow-empty", "-q", "-m", "init"])
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@e")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@e")
            .status()
            .unwrap();
        assert!(out.success());
        let cfg = create::config(&tools, &project, &project.root).unwrap();
        let req = CreateRequest {
            branch: Some("main"),
            generated: None,
            base: None,
            start: Some(&project.root),
        };
        // Detach HEAD in main repo so checking out existing branch `main` is allowed.
        let out = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["checkout", "--detach", "HEAD"])
            .status()
            .unwrap();
        assert!(out.success());
        let plan = create::plan_with_parent_resolver(&tools, &project, &req, cfg, || {
            resolve_inherited_parent(shared, &tools, &project, missing_parent)
        })
        .unwrap();
        assert_eq!(plan.source, chasm_worktree::Source::Existing);
    }
}
