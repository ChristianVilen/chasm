//! Moving a session to another worktree of its project
//! (`Action::MoveSession`), as a worktree operation that holds the session's
//! prompts like the setup of a new one.
//!
//! A move to a new branch is a create that carries the session there: the
//! session stays where it is until the worktree has its files, so a create
//! that fails or is stopped before that has moved nothing. Then it
//! [lands](land), and the setup's other steps run. One to a worktree that
//! is there is an operation whose one step is the landing.
//!
//! Landing waits until no turn runs, stops the session's run, which ends its
//! background tasks, and once nothing of the run is left changes, in one
//! transaction, the session's directory, its tab, its record of moves
//! ([`crate::moves`]), what its agent is told with its next prompt, and the
//! operation's row. A move given up instead puts the prompts sent since it
//! was asked for back into the draft ([`give_up`]).

use chasm_model::{RunSeq, RunState, TaskStatus, TurnState};
use chasm_protocol::{MoveOptions, MoveTarget, SessionMove, WorktreeRef};

use super::*;
use crate::{layout, moves, seal, stop as stops};

/// How long an agent may take to be ready to stop, or to stop.
const STOP_WAIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(50);
/// The most files [`options`] names.
const NAMED_FILES: usize = 200;

/// A move to a worktree that is there.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct MovePlan {
    pub main_root: PathBuf,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl MovePlan {
    /// What the worktree is called: its branch, or its directory.
    pub fn name(&self) -> String {
        name_of(self.branch.as_deref(), &self.path)
    }
}

/// What a move operation was asked of its session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Moving {
    /// The branch it moves from, or the directory's name.
    from: String,
    from_path: PathBuf,
    /// Its directory in that worktree, which it keeps where the new
    /// one has it.
    #[serde(default)]
    within: PathBuf,
    #[serde(default)]
    with_changes: bool,
    #[serde(default)]
    go_on: bool,
    /// The last prompt sent to it before the move was asked for.
    #[serde(default)]
    since: i64,
}

impl Moving {
    pub fn row(&self, moved: bool) -> SessionMove {
        SessionMove {
            from: self.from.clone(),
            from_path: self.from_path.to_string_lossy().into_owned(),
            moved,
            with_changes: self.with_changes,
        }
    }
}

/// The worktree a session lands in.
pub(super) struct To<'a> {
    pub root: &'a Path,
    /// Where it starts unless it has the directory it was in.
    pub dir: &'a Path,
    pub name: &'a str,
}

/// A session that can move, and where it is.
pub(super) struct Source {
    pub id: SessionId,
    pub owner: WorktreeRef,
    cwd: PathBuf,
    /// It has a turn running or a request open.
    busy: bool,
    tasks: Vec<String>,
}

fn name_of(branch: Option<&str>, path: &Path) -> String {
    match (branch, path.file_name()) {
        (Some(branch), _) => branch.to_owned(),
        (None, Some(name)) => name.to_string_lossy().into_owned(),
        (None, None) => path.to_string_lossy().into_owned(),
    }
}

fn cannot(reason: impl Into<String>) -> Rejection {
    Rejection::CannotMove {
        reason: reason.into(),
    }
}

/// `session` as it is now, or why it can't move anywhere.
pub(super) fn source(shared: &Shared, id: SessionId) -> Result<Source, Rejection> {
    let internal = |message: String| Rejection::Internal { message };
    let session = id.to_string();
    let (cwd, side_chat, archived, harness, held) = shared
        .with_db(|db| {
            let row: Option<(String, bool)> = db
                .query_row(
                    "SELECT cwd, side_chat_of IS NOT NULL FROM sessions WHERE session_id = ?1",
                    [&session],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((cwd, side_chat)) = row else {
                return Ok(None);
            };
            Ok(Some((
                cwd,
                side_chat,
                crate::disposition::is_archived(db, &session)?,
                crate::harness::session_harness(db, &session)?,
                free(db, id)?,
            )))
        })
        .map_err(|e: rusqlite::Error| internal(e.to_string()))?
        .ok_or(Rejection::NotFound {})?;
    if archived {
        return Err(Rejection::Archived {});
    }
    if side_chat {
        return Err(cannot("a side chat moves with its chat"));
    }
    if !harness.caps().moves {
        return Err(cannot(format!(
            "{} can't continue in another directory",
            harness.display_name()
        )));
    }
    held?;
    let cwd = PathBuf::from(cwd);
    let profile = crate::profile::of_session_now(shared, &session).map_err(cannot)?;
    let owner = layout::owner_of_dir_in(shared, &cwd, Some(&profile.id))
        .map_err(internal)?
        .ok_or_else(|| cannot("it isn't in a project"))?;
    let live = shared.engine().live(&session).map_err(internal)?;
    let tasks = (live.tasks.iter())
        .filter(|t| t.status == TaskStatus::Running)
        .map(|t| t.description.clone())
        .collect();
    Ok(Source {
        id,
        owner,
        cwd: chasm_core::os::canonicalize(&cwd).unwrap_or(cwd),
        busy: matches!(live.turn, TurnState::Running { .. }) || !live.open_requests.is_empty(),
        tasks,
    })
}

/// Whether nothing else holds `session` where it is.
pub(super) fn free(db: &Connection, session: SessionId) -> rusqlite::Result<Result<(), Rejection>> {
    let id = session.to_string();
    let moves: Option<Option<String>> = db
        .query_row(
            "SELECT moves FROM worktree_ops WHERE session_id = ?1",
            [&id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match moves {
        Some(Some(moves)) if moves == "pending" => Err(cannot("it is moving already")),
        Some(_) => Err(cannot("its worktree is still being set up")),
        None if holds(db, &id)?
            || crate::removal::holds_session(db, &id)?
            || crate::rewind::stepping(db, &id)? =>
        {
            Err(cannot("something else is changing its worktree"))
        }
        None if crate::disposition::is_archived(db, &id)? => Err(Rejection::Archived {}),
        None => Ok(()),
    })
}

/// The worktree of `project` at `path`, as git lists it.
fn listed(
    tools: &Tools,
    project: &Project,
    path: &Path,
) -> Result<Option<chasm_catalog::Worktree>, Rejection> {
    let path = chasm_core::os::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let worktrees =
        chasm_catalog::list_worktrees(tools, project).map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
    Ok(worktrees.into_iter().find(|w| w.path == path))
}

/// The plan of moving `source` to `to`, and what its operation keeps of it.
pub(super) fn plan(
    shared: &Shared,
    tools: &Tools,
    project: &Project,
    source: &Source,
    to: &MoveTarget,
    (with_changes, go_on): (bool, bool),
) -> Result<(Plan, Moving), Rejection> {
    if source.busy {
        return Err(cannot("a turn is running; move it once that ends"));
    }
    if go_on {
        return Err(cannot("it has no running turn to go on from"));
    }
    if with_changes {
        return Err(cannot("uncommitted changes can't come along yet"));
    }
    let from_path = PathBuf::from(&source.owner.path);
    let from = listed(tools, project, &from_path)?
        .ok_or_else(|| cannot(format!("{} isn't a worktree", from_path.display())))?;
    let plan = match to {
        MoveTarget::NewBranch { name, base } => {
            let name = name.trim();
            if name.is_empty() {
                return Err(cannot("name the new branch"));
            }
            if create::branch_exists(tools, &project.root, name)
                .map_err(|e| cannot(e.to_string()))?
            {
                return Err(cannot(format!("there is a branch {name} already")));
            }
            let config = create::config(tools, project, &project.root).map_err(cannot)?;
            let request = CreateRequest {
                branch: Some(name),
                generated: None,
                base: base.as_deref().map(str::trim).filter(|b| !b.is_empty()),
                start: Some(&project.root),
            };
            Plan::Create(Box::new(
                create::plan_with_config(tools, project, &request, config).map_err(cannot)?,
            ))
        }
        MoveTarget::Worktree { path } => {
            let found = listed(tools, project, Path::new(path))?
                .ok_or_else(|| cannot(format!("the project has no worktree at {path}")))?;
            if found.path == from.path {
                return Err(cannot("it is in that worktree already"));
            }
            if found.prunable.is_some() || !found.path.is_dir() {
                return Err(cannot(format!("{} is gone", found.path.display())));
            }
            Plan::Move(MovePlan {
                main_root: project.root.clone(),
                branch: found.branch_name().map(str::to_owned),
                path: found.path,
            })
        }
    };
    let since = shared
        .with_db(|db| {
            db.query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM prompts WHERE session_id = ?1",
                [source.id.to_string()],
                |r| r.get(0),
            )
        })
        .map_err(|e| Rejection::Internal {
            message: e.to_string(),
        })?;
    Ok((
        plan,
        Moving {
            from: name_of(from.branch_name(), &from.path),
            within: (source.cwd.strip_prefix(&from.path))
                .map(Path::to_owned)
                .unwrap_or_default(),
            from_path: from.path,
            with_changes,
            go_on,
            since,
        },
    ))
}

/// Answers `FetchReq::MoveOptions`. Runs git, so on a thread of the
/// caller's.
pub(crate) fn options(shared: &Shared, session: SessionId) -> Result<FetchBody, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    let blocked = |reason: String| {
        Ok(FetchBody::MoveOptions {
            options: MoveOptions {
                blocked: Some(reason),
                ..MoveOptions::default()
            },
        })
    };
    let source = match source(shared, session) {
        Ok(source) => source,
        Err(Rejection::NotFound {}) => return Err(FetchError::NotFound {}),
        Err(Rejection::CannotMove { reason }) => return blocked(reason),
        Err(Rejection::Archived {}) => return blocked("it is archived".into()),
        Err(Rejection::Internal { message }) => return Err(internal(message)),
        Err(other) => return Err(internal(format!("{other:?}"))),
    };
    let project = match project_of(shared, &source.owner.project) {
        Ok(Some(project)) => project,
        Ok(None) => return Err(FetchError::NotFound {}),
        // A folder project's says worktrees need git.
        Err(reason) => return blocked(reason),
    };
    let tools = crate::profile::of_project(shared, &source.owner.project)
        .and_then(|profile| tools_for(shared, &profile))
        .map_err(internal)?;
    let path = Path::new(&source.owner.path);
    let from = match listed(&tools, &project, path) {
        Ok(Some(from)) => from,
        Ok(None) => return blocked(format!("{} isn't a worktree", path.display())),
        Err(reason) => return Err(internal(format!("{reason:?}"))),
    };
    let scan =
        chasm_worktree::changeset::scan(&tools, path).map_err(|e| internal(e.to_string()))?;
    Ok(FetchBody::MoveOptions {
        options: MoveOptions {
            blocked: None,
            from: name_of(from.branch_name(), &from.path),
            from_path: source.owner.path.clone(),
            base: create::base(&tools, &project),
            changed: scan.files.len() as u32,
            files: (scan.files.iter().take(NAMED_FILES))
                .map(|f| f.path.clone())
                .collect(),
            changes_blocked: (!scan.files.is_empty())
                .then(|| "uncommitted changes can't come along yet".to_owned()),
            tasks: source.tasks,
            waits: source.busy,
        },
    })
}

fn failed(message: impl Into<String>) -> StepError {
    StepError::failed(message.into())
}

/// Where a session's run stands before it moves.
enum Rest {
    /// No run of it is left; its last one, if it had any.
    Ready(Option<String>),
    /// Its run was asked to stop.
    Stopping,
    /// A turn runs, or a request is open.
    Turn,
    /// Its run can't be stopped just now.
    NotYet,
}

/// Moves `op`'s session to `to`, once no turn of it runs and its agent has
/// stopped.
pub(super) fn land(
    shared: &Arc<Shared>,
    op: &Op,
    moving: &Moving,
    to: To<'_>,
    stop: &Stop,
    progress: &Progress,
) -> Result<(), StepError> {
    let id = op.session.expect("a move has its session");
    let session = id.to_string();
    // The index lists the worktree, so the session gets a tab in it.
    refresh(shared, op.root());
    let mut since = Instant::now();
    let mut stopping = false;
    loop {
        if stop.is_stopped() {
            return Err(StepError {
                kind: FailKind::Stopped,
                message: "stopped before the session moved".into(),
                exit_code: None,
            });
        }
        match rest(shared, &session).map_err(failed)? {
            // Whoever is resuming it finds its prompts held, and lets go.
            Rest::Ready(last) => {
                if let Some(permit) = crate::resume::Permit::try_begin(shared, &session) {
                    let landed = settle(shared, op, id, moving, &to, last.as_deref())?;
                    drop(permit);
                    if landed {
                        break;
                    }
                }
            }
            Rest::Turn => since = Instant::now(),
            Rest::Stopping if !stopping => {
                stopping = true;
                since = Instant::now();
            }
            Rest::Stopping | Rest::NotYet => {}
        }
        if since.elapsed() >= STOP_WAIT {
            return Err(failed("its agent didn't stop in the old worktree"));
        }
        thread::sleep(POLL);
    }
    crate::kill_point("session-moved");
    progress.update(shared, |row| {
        row.placed = false;
        if let Some(moves) = &mut row.moves {
            moves.moved = true;
        }
    });
    shared.publish(GlobalMsg::Session(id));
    shared.publish(GlobalMsg::Workspace);
    shared.engine().moved(&session);
    Ok(())
}

/// Where the session's run stands, asking an idle one to stop as the idle
/// stop does: it shows in no row, and its end not in the timeline.
fn rest(shared: &Arc<Shared>, session: &str) -> Result<Rest, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let run = {
        let db = shared.db();
        let run: Option<String> = db
            .query_row(
                "SELECT current_run FROM sessions WHERE session_id = ?1",
                [session],
                |r| r.get(0),
            )
            .map_err(sql)?;
        let Some(run) = run else {
            return Ok(Rest::Ready(None));
        };
        if seal::ended(&db, session, &run).map_err(sql)?.is_some() {
            return Ok(match stops::unfinished(&db, session, &run).map_err(sql)? {
                true => Rest::Stopping,
                false => Rest::Ready(Some(run)),
            });
        }
        run
    };
    let seq = crate::source::parse_run(&run).ok_or_else(|| format!("bad run {run}"))?;
    if stops::is_stopped(&shared.db(), session, seq).map_err(sql)? {
        return Ok(Rest::Stopping);
    }
    // A write queued after the mark is one the state read may not show.
    let mark = crate::idle_stop::writes_mark(&shared.db(), session).map_err(sql)?;
    let live = shared.engine().live(session)?;
    if matches!(live.turn, TurnState::Running { .. }) || !live.open_requests.is_empty() {
        return Ok(Rest::Turn);
    }
    // One that named no provider session couldn't be continued.
    if live.run != (RunState::Running { run: seq }) || live.provider_session.is_none() {
        return Ok(Rest::NotYet);
    }
    {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let st = shared.state();
        if crate::idle_stop::writes_mark(&tx, session).map_err(sql)? != mark
            || crate::scheduler::in_flight(&tx, session, &run, live.last_turn).map_err(sql)?
            || !matches!(
                command::writable(&tx, &st, session, seq).map_err(sql)?,
                command::Writable::Yes(_)
            )
        {
            return Ok(Rest::NotYet);
        }
        let requested = stops::request_idle(&tx, session, &run, now_ms())?;
        drop(st);
        tx.commit().map_err(sql)?;
        if !matches!(requested, stops::Requested::Accepted) {
            return Ok(Rest::Stopping);
        }
    }
    stops::requested(shared, session, &run);
    Ok(Rest::Stopping)
}

/// Records the move of a session whose run `last` is over: whether it did,
/// as another run may have started since.
fn settle(
    shared: &Arc<Shared>,
    op: &Op,
    id: SessionId,
    moving: &Moving,
    to: &To<'_>,
    last: Option<&str>,
) -> Result<bool, StepError> {
    let session = id.to_string();
    // The directory it was in, if the new worktree has it.
    let same = to.root.join(&moving.within);
    let dir = match !moving.within.as_os_str().is_empty()
        && chasm_core::os::canonicalize(&same).is_ok_and(|d| d.is_dir() && d.starts_with(to.root))
    {
        true => same,
        false => to.dir.to_owned(),
    };
    let dir = dir.to_string_lossy().into_owned();
    let owner = WorktreeRef {
        project: op.project.clone(),
        path: to.root.to_string_lossy().into_owned(),
    };
    let now = now_ms();
    let moved = moves::Move {
        action: op.id,
        after_run: last.and_then(crate::source::parse_run).unwrap_or(RunSeq(0)),
        from: moving.from.clone(),
        from_path: moving.from_path.to_string_lossy().into_owned(),
        to: to.name.to_owned(),
        to_path: owner.path.clone(),
        changes: 0,
        at_ms: now,
    };
    let sides =
        crate::side_chat::unarchived(&shared.db(), id).map_err(|e| failed(e.to_string()))?;
    let idle: Vec<bool> = (sides.iter())
        .map(|side| {
            (shared.engine().live(side)).is_ok_and(|live| {
                matches!(live.turn, TurnState::Idle {}) && live.open_requests.is_empty()
            })
        })
        .collect();
    let config = shared.settings.config();
    let mut stopped = Vec::new();
    let landed = (|| -> rusqlite::Result<bool> {
        let mut db = shared.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: Option<String> = tx.query_row(
            "SELECT current_run FROM sessions WHERE session_id = ?1",
            [&session],
            |r| r.get(0),
        )?;
        if current.as_deref() != last {
            return Ok(false);
        }
        tx.execute(
            "UPDATE sessions SET cwd = ?2 WHERE session_id = ?1",
            params![session, dir],
        )?;
        layout::move_session(&tx, &config, &owner, id)?;
        for (side, idle) in sides.iter().zip(&idle) {
            tx.execute(
                "UPDATE sessions SET cwd = ?2 WHERE session_id = ?1",
                params![side, dir],
            )?;
            if let Ok(side) = side.parse() {
                layout::move_side_chat(&tx, &owner, id, side)?;
            }
            let run: Option<String> = tx.query_row(
                "SELECT current_run FROM sessions WHERE session_id = ?1",
                [side],
                |r| r.get(0),
            )?;
            // One at work finishes its turn where it is.
            if let Some(run) = run.filter(|_| *idle)
                && let Ok(stops::Requested::Accepted) = stops::request_idle(&tx, side, &run, now)
            {
                stopped.push((side.clone(), run));
            }
        }
        moves::record(&tx, &session, &moved)?;
        crate::stop_job::tell(&tx, id, op.id, &moved.told(&dir))?;
        // What waited for the operation resumes it there.
        if let Some(last) = last {
            tx.execute(
                "UPDATE prompts SET resume_from = ?2 WHERE session_id = ?1 AND status = 'queued'",
                params![session, last],
            )?;
        }
        tx.execute(
            "UPDATE worktree_ops SET moves = 'moved', placed = 0, updated_at = ?2 WHERE op_id = ?1",
            params![op.id.to_string(), now],
        )?;
        tx.commit()?;
        Ok(true)
    })()
    .map_err(|e| failed(format!("cannot move the session: {e}")))?;
    if landed {
        for (side, run) in &stopped {
            stops::requested(shared, side, run);
        }
        for side in sides.iter().filter_map(|s| s.parse().ok()) {
            shared.publish(GlobalMsg::Session(side));
        }
    }
    Ok(landed)
}

/// Gives up the move of operation `id` if its session hasn't moved: the
/// prompts sent since it was asked for go back into the draft, above what it
/// holds, so that none is sent in the old worktree. Returns that session;
/// `None` if the operation is no such move. The caller deletes its row.
pub(super) fn give_up(tx: &Connection, id: ActionId) -> rusqlite::Result<Option<SessionId>> {
    let row: Option<(String, String)> = tx
        .query_row(
            "SELECT session_id, request FROM worktree_ops \
             WHERE op_id = ?1 AND moves = 'pending' AND session_id IS NOT NULL",
            [id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((session, request)) = row else {
        return Ok(None);
    };
    let since = serde_json::from_str::<Request>(&request)
        .ok()
        .and_then(|r| r.moving)
        .map_or(0, |m| m.since);
    command::queued_to_draft(tx, &session, since)?;
    Ok(session.parse().ok())
}
