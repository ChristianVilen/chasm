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
//! A move asked for while a turn runs waits for its end, however it ends,
//! with nothing done yet: its row is `waiting` until the scheduler has it
//! [planned again](start_waiting) and run. Steers still reach that turn;
//! other prompts wait for the move. One its agent asked for has the agent go
//! on in the new worktree, if that turn completed: chasm queues a prompt of
//! its own ahead of the others as the session lands.
//!
//! Landing waits until no turn runs, stops the session's run, which ends its
//! background tasks, and once nothing of the run is left changes, in one
//! transaction, the session's directory, its tab, its record of moves
//! ([`crate::moves`]), what its agent is told with its next prompt, and the
//! operation's row. A move given up instead puts the prompts sent since it
//! was asked for back into the draft ([`give_up`]).

use chasm_model::{
    ChasmSource, PromptSource, RunSeq, RunState, TaskStatus, TurnOutcome, TurnState,
};
use chasm_protocol::{MoveOptions, MoveTarget, QueuePlace, SessionMove, WorktreeRef};

use super::*;
use crate::{layout, moves, seal, stop as stops};

/// How long an agent may take to be ready to stop, or to stop.
const STOP_WAIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(50);
/// The most files [`options`] names.
const NAMED_FILES: usize = 200;
/// What an agent that asked for the move is told once it can go on.
const GO_ON: &str = "The session has moved to the worktree, and its setup has ended. \
                     Continue there with what the user asked for.";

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
    pub from_path: PathBuf,
    /// Its directory in that worktree, which it keeps where the new
    /// one has it.
    #[serde(default)]
    within: PathBuf,
    #[serde(default)]
    pub with_changes: bool,
    #[serde(default)]
    go_on: bool,
    /// The prompts of other agents the turn it goes on from owes reports
    /// on: each one's action and sender.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    reports: Vec<(ActionId, SessionId)>,
    /// Where it was asked to go.
    to: MoveTarget,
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
    pub busy: bool,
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
    source_but(shared, id, None)
}

/// [`source`], with move `except` not counting as what holds it.
fn source_but(
    shared: &Shared,
    id: SessionId,
    except: Option<ActionId>,
) -> Result<Source, Rejection> {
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
                free(db, id, except)?,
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
    let busy = matches!(live.turn, TurnState::Running { .. }) || !live.open_requests.is_empty();
    // A turn waits for what it runs in the foreground, so a move after the
    // turn stops none of that.
    let tasks = (live.tasks.iter())
        .filter(|t| t.status == TaskStatus::Running && (t.backgrounded || !busy))
        .map(|t| t.description.clone())
        .collect();
    Ok(Source {
        id,
        owner,
        cwd: chasm_core::os::canonicalize(&cwd).unwrap_or(cwd),
        busy,
        tasks,
    })
}

/// Whether nothing but its waiting move `except` holds `session` where it
/// is.
pub(super) fn free(
    db: &Connection,
    session: SessionId,
    except: Option<ActionId>,
) -> rusqlite::Result<Result<(), Rejection>> {
    let id = session.to_string();
    let op: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT op_id, moves FROM worktree_ops WHERE session_id = ?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let own = matches!((&op, except), (Some((op, _)), Some(except)) if *op == except.to_string());
    let moves = op.map(|(_, moves)| moves).filter(|_| !own);
    Ok(match moves {
        Some(Some(moves)) if moves == "pending" => Err(cannot("it is moving already")),
        Some(_) => Err(cannot("its worktree is still being set up")),
        None if (!own && holds(db, &id)?)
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
    if go_on && !source.busy {
        return Err(cannot("it has no running turn to go on from"));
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
            let mut plan =
                create::plan_with_config(tools, project, &request, config).map_err(cannot)?;
            if with_changes {
                // Made on the local base, they may conflict with newer
                // commits.
                plan.keep_local_base();
            }
            Plan::Create(Box::new(plan))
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
    if with_changes {
        if !matches!(plan, Plan::Create(_)) {
            return Err(cannot(
                "uncommitted changes only come along to a new worktree",
            ));
        }
        let internal = |message| Rejection::Internal { message };
        let scan = chasm_worktree::changeset::scan(tools, &from.path)
            .map_err(|e| internal(e.to_string()))?;
        // Until the turn ends another agent's may too.
        let blocked = bring::blocked(shared, tools, &from.path, &scan, source.id, !source.busy)
            .map_err(internal)?;
        if let Some(reason) = blocked {
            return Err(cannot(format!(
                "the uncommitted changes can't come along: {reason}"
            )));
        }
    }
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
            reports: Vec::new(),
            to: to.clone(),
            since,
        },
    ))
}

/// Whether `session` is to move once its turn ends.
pub(crate) fn waits_to_move(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM worktree_ops WHERE session_id = ?1 AND state = 'waiting')",
        [session],
        |r| r.get(0),
    )
}

/// Whether `session`'s agent, whose turn ended at `ended_ms`, goes on by
/// itself in another worktree: its move is under way, or the prompt that
/// has it go on is queued, or was sent since.
pub(crate) fn going_on(db: &Connection, session: &str, ended_ms: i64) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM worktree_ops WHERE session_id = ?1 \
           AND moves IS NOT NULL AND json_extract(request, '$.moving.go_on')) \
         OR EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 \
           AND (status = 'queued' OR status = 'dispatched' AND queued_at >= ?2) \
           AND json_extract(source, '$.Chasm.reason.Moved') IS NOT NULL)",
        params![session, ended_ms],
        |r| r.get(0),
    )
}

/// Runs the move `session` waits for, planned again as things are now, if
/// its turn is over; the end of a turn that runs has the scheduler call it
/// again. One that can't be planned any more fails, for the user to try
/// again or give up.
pub(crate) fn start_waiting(shared: &Arc<Shared>, session: &str) -> Result<(), String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let waiting: Option<String> = (shared.db())
        .query_row(
            "SELECT op_id FROM worktree_ops WHERE session_id = ?1 AND state = 'waiting'",
            [session],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    let Some(id) = waiting.and_then(|id| id.parse::<ActionId>().ok()) else {
        return Ok(());
    };
    let Some(mut op) = shared
        .with_db(|db| read_op(db, id))
        .map_err(sql)?
        .transpose()?
        .map(|stored| stored.op)
    else {
        return Ok(());
    };
    match replan(shared, &mut op) {
        Ok(Some(profile)) => begin(shared, op, &profile),
        Ok(None) => Ok(()),
        Err(Rejection::Archived {} | Rejection::NotFound {}) => {
            let gone = withdraw(&shared.db(), session).map_err(sql)?;
            withdrawn(shared, gone.as_slice());
            Ok(())
        }
        Err(reason) => unplanned(shared, id, reason),
    }
}

/// Plans waiting move `op` again, and returns the profile it was planned
/// in; `None` while its session's turn runs.
fn replan(shared: &Shared, op: &mut Op) -> Result<Option<String>, Rejection> {
    let (Some(session), Some(asked)) = (op.session, op.request.moving.clone()) else {
        return Err(Rejection::NotFound {});
    };
    let internal = |message: String| Rejection::Internal { message };
    let source = source_but(shared, session, Some(op.id))?;
    let id = session.to_string();
    let ended = shared.engine().snapshot(&id).map_err(internal)?;
    if source.busy || matches!(ended.live.turn, TurnState::Running { .. }) {
        return Ok(None);
    }
    let run: Option<String> = shared
        .with_db(|db| {
            db.query_row(
                "SELECT current_run FROM sessions WHERE session_id = ?1",
                [&id],
                |r| r.get(0),
            )
        })
        .map_err(|e: rusqlite::Error| internal(e.to_string()))?;
    // A prompt on its way starts a turn, whose end is the one to wait for.
    if let Some(run) = &run
        && crate::scheduler::in_flight(&shared.db(), &id, run, ended.live.last_turn)
            .map_err(|e| internal(e.to_string()))?
    {
        return Ok(None);
    }
    if source.owner.project != op.project {
        return Err(cannot("it is in another project now"));
    }
    let project = project_of(shared, &op.project)
        .map_err(cannot)?
        .ok_or_else(|| cannot("its project is gone"))?;
    let profile = crate::profile::of_project(shared, &op.project).map_err(cannot)?;
    let tools = tools_for(shared, &profile).map_err(cannot)?;
    let completed = (ended.live.last_turn_end.as_ref())
        .is_some_and(|end| end.outcome == TurnOutcome::Completed {});
    let (plan, mut moving) = plan(
        shared,
        &tools,
        &project,
        &source,
        &asked.to,
        (asked.with_changes, false),
    )?;
    // The user who stopped the turn has the next word.
    moving.go_on = asked.go_on && completed;
    if moving.go_on {
        moving.reports = ended.owes;
    }
    moving.since = asked.since;
    op.plan = plan;
    op.request.moving = Some(moving);
    Ok(Some(profile.id))
}

/// Records `op`, a move that waited, as running, under an action of its
/// own, and runs it. One cancelled meanwhile is left at that.
fn begin(shared: &Arc<Shared>, mut op: Op, profile: &str) -> Result<(), String> {
    let sql = |e: rusqlite::Error| e.to_string();
    op.action = ActionId(ulid::Ulid::generate());
    op.hash = command::hash(&Action::RetryWorktreeOp {
        op: op.id,
        attempt: op.action,
    });
    op.started_ms = now_ms();
    op.from = 0;
    op.waits = false;
    let running = shared.worktree_ops.runs.lock().unwrap();
    let busy = busy(shared, &running, op.path());
    let refused = {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let refused = if busy || crate::rewind::stepping_in(&tx, op.path()).map_err(sql)? {
            Some(cannot(format!(
                "something else is changing {}",
                op.path().display()
            )))
        } else if !still_in(&tx, &op.project, profile).map_err(sql)? {
            Some(cannot("the project moved to another profile"))
        } else {
            match op.session {
                Some(session) => free(&tx, session, Some(op.id)).map_err(sql)?.err(),
                None => None,
            }
        };
        if refused.is_none() {
            let begun = tx
                .execute(
                    "UPDATE worktree_ops SET state = 'running', plan = ?2, request = ?3, \
                     step = 0, failure = NULL, pending_action = ?4, pending_hash = ?5, \
                     attempt = ?4, started_at = ?6, updated_at = ?6, path = ?7 \
                     WHERE op_id = ?1 AND state = 'waiting'",
                    params![
                        op.id.to_string(),
                        serde_json::to_string(&op.plan).expect("a plan encodes"),
                        serde_json::to_string(&op.request).expect("a request encodes"),
                        op.action.to_string(),
                        op.hash,
                        op.started_ms,
                        op.path().to_string_lossy(),
                    ],
                )
                .map_err(sql)?;
            if begun == 0 {
                return Ok(());
            }
            tx.commit().map_err(sql)?;
        }
        refused
    };
    match refused {
        Some(reason) => {
            drop(running);
            unplanned(shared, op.id, reason)
        }
        None => {
            launch(shared, running, op, Vec::new(), None);
            Ok(())
        }
    }
}

/// Fails waiting move `id`, which can't be planned for `reason`.
fn unplanned(shared: &Shared, id: ActionId, reason: Rejection) -> Result<(), String> {
    let message = match reason {
        Rejection::CannotMove { reason } => reason,
        Rejection::Internal { message } => message,
        other => format!("{other:?}"),
    };
    let failure = failure(WorktreeStage::Plan, message, None);
    let row = shared
        .with_db(|db| {
            let failed = db.execute(
                "UPDATE worktree_ops SET state = 'failed', failure = ?2, updated_at = ?3 \
                 WHERE op_id = ?1 AND state = 'waiting'",
                params![
                    id.to_string(),
                    serde_json::to_string(&failure).expect("a failure encodes"),
                    now_ms()
                ],
            )?;
            match failed {
                0 => Ok(None),
                _ => read_op(db, id),
            }
        })
        .map_err(|e: rusqlite::Error| e.to_string())?;
    if let Some(Ok(stored)) = row {
        let row = stored.row();
        let session = row.session;
        publish(shared, id, Some(row));
        held_changed(shared, session);
    }
    Ok(())
}

/// Queues chasm's prompt that has `session`'s agent go on where it landed,
/// ahead of what else is queued.
fn go_on(tx: &Connection, session: &str, moving: &Moving, now: i64) -> rusqlite::Result<()> {
    let action = ActionId(ulid::Ulid::generate());
    let first: Option<String> = tx
        .query_row(
            "SELECT action_id FROM prompts WHERE session_id = ?1 AND status = 'queued' \
             ORDER BY seq LIMIT 1",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    command::queue(
        tx,
        now,
        command::Prompt {
            action_id: action,
            session,
            text: GO_ON,
            attachments: &[],
            mode: SendMode::Queue,
            from: Some(PromptSource::Chasm {
                reason: ChasmSource::Moved {
                    reports: moving.reports.clone(),
                },
            }),
        },
    )?;
    if let Some(first) = first.and_then(|a| a.parse().ok()) {
        command::move_queued(tx, session, action, QueuePlace::Before(first))?;
    }
    Ok(())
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
            changes_blocked: bring::blocked(shared, &tools, path, &scan, session, !source.busy)
                .map_err(internal)?,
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
    // Deleting the session from History takes it off the operation.
    let id = op.session.ok_or_else(|| failed("the session is gone"))?;
    let session = id.to_string();
    // The index lists the worktree, so the session gets a tab in it.
    refresh(shared, op.root());
    let mut since = Instant::now();
    let mut stopping = false;
    let mut warning = None;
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
                if let Some(permit) = crate::resume::Permit::try_begin(shared, &session)
                    && current_run(&shared.db(), &session).map_err(|e| failed(e.to_string()))?
                        == last
                {
                    let brought = match moving.with_changes {
                        true => Some(
                            bring::bring(shared, op, id, &moving.from_path, to.root)
                                .map_err(failed)?,
                        ),
                        false => None,
                    };
                    let changes = brought.as_ref().map_or(0, bring::Brought::files);
                    let landed = settle(shared, op, id, moving, &to, last.as_deref(), changes);
                    match (&landed, brought) {
                        (Ok(true), brought) => {
                            crate::kill_point("session-moved");
                            warning = brought.and_then(bring::Brought::moved);
                        }
                        (_, Some(brought)) => brought.stayed().map_err(failed)?,
                        (_, None) => {}
                    }
                    drop(permit);
                    if landed? {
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
    if let Some(warning) = &warning {
        eprintln!("chasmd: session {session}: {warning}");
        progress.line(warning);
    }
    progress.update(shared, |row| {
        row.placed = false;
        if warning.is_some() {
            row.warning = warning;
        }
        if let Some(moves) = &mut row.moves {
            moves.moved = true;
        }
    });
    shared.devices.session_left(&moving.from_path, id);
    shared.publish(GlobalMsg::Session(id));
    shared.publish(GlobalMsg::Workspace);
    shared.engine().moved(&session);
    Ok(())
}

fn current_run(db: &Connection, session: &str) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT current_run FROM sessions WHERE session_id = ?1",
        [session],
        |r| r.get(0),
    )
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
    changes: u32,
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
        changes,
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
        if current_run(&tx, &session)?.as_deref() != last {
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
        if moving.go_on {
            go_on(&tx, &session, moving, now)?;
        }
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
