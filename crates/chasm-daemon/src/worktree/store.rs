use super::*;

/// Whether an operation, rebase, merge or unlock runs on the worktree at
/// `dir`, one in it, or one above it: a rewind or undo doesn't put files
/// back there meanwhile.
pub(crate) fn running_in(ops: &Running, db: &Connection, dir: &Path) -> rusqlite::Result<bool> {
    if held_over(ops, dir) {
        return Ok(true);
    }
    let mut stmt = db.prepare_cached(
        "SELECT path FROM worktree_ops WHERE state = 'running' AND path IS NOT NULL",
    )?;
    let paths = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(paths
        .iter()
        .map(Path::new)
        .any(|path| path.starts_with(dir) || dir.starts_with(path)))
}

/// Whether a running operation other than `except`, or a rebase, merge
/// or unlock, is on, in or above the worktree at `path`, a setup holding
/// a session keeps it, or a rewind or undo puts files back there.
pub(crate) fn op_holds(
    ops: &Running,
    db: &Connection,
    path: &Path,
    except: Option<ActionId>,
) -> rusqlite::Result<bool> {
    if held_over(ops, path) {
        return Ok(true);
    }
    let mut stmt = db.prepare_cached(
        "SELECT op_id, path FROM worktree_ops WHERE state = 'running' AND path IS NOT NULL",
    )?;
    let running = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let except = except.map(|id| id.to_string());
    let overlaps = running.iter().any(|(id, p)| {
        let p = Path::new(p);
        except.as_ref() != Some(id) && (p.starts_with(path) || path.starts_with(p))
    });
    Ok(overlaps
        || held(db, path)?
        || leaving_held(db, path)?
        || crate::rewind::stepping_in(db, path)?
        || crate::remote_launch::path_reserved(db, path)?
        || crate::transfer::path_reserved(db, path)?)
}

/// Whether the worktree at `path` is one a session is moving out of now, or
/// one whose failed move has made its new worktree already: what is in it
/// may be on its way too.
pub(super) fn leaving_held(db: &Connection, path: &Path) -> rusqlite::Result<bool> {
    Ok((leaving(db, path)?.iter()).any(|(_, _, state, placed)| state == "running" || *placed))
}

/// The moves out of the worktree at `path` that haven't happened: each with
/// its session, state and whether its new worktree is made.
fn leaving(
    db: &Connection,
    path: &Path,
) -> rusqlite::Result<Vec<(ActionId, String, String, bool)>> {
    let mut stmt = db.prepare(
        "SELECT op_id, session_id, state, placed, request FROM worktree_ops \
         WHERE moves = 'pending' AND session_id IS NOT NULL",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut leaving = Vec::new();
    for row in rows {
        let (id, session, state, placed, request) = row?;
        let from = serde_json::from_str::<Request>(&request)
            .ok()
            .and_then(|r| r.moving);
        if let (Ok(id), Some(moving)) = (id.parse(), from)
            && moving.from_path == path
        {
            leaving.push((id, session, state, placed));
        }
    }
    Ok(leaving)
}

/// The setups that hold a session in the worktree at `path`, or that will
/// once its turn ends, unfinished: each with its session and state.
fn holders(db: &Connection, path: &Path) -> rusqlite::Result<Vec<(ActionId, String, String)>> {
    let mut stmt = db.prepare(
        "SELECT op_id, session_id, state FROM worktree_ops \
         WHERE session_id IS NOT NULL",
    )?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut holders = Vec::new();
    for (id, session, state) in rows {
        let Ok(id) = id.parse::<ActionId>() else {
            continue;
        };
        if let Some(Ok(stored)) = read_op(db, id)?
            && stored.op.path() == path
        {
            holders.push((id, session, state));
        }
    }
    Ok(holders)
}

/// Whether a setup that holds a session, unfinished, keeps the worktree
/// at `path` until it ends.
pub(super) fn held(db: &Connection, path: &Path) -> rusqlite::Result<bool> {
    Ok((holders(db, path)?.iter()).any(|(_, _, state)| state != "waiting"))
}

/// Ends the setups of the worktree at `path` that stopped short, for a
/// removal of it: each one's row goes, and its session's queued prompts
/// are set aside as stashed drafts first, so that the hold ending sends
/// none into a worktree that was never set up. Moves to it and out of it
/// that haven't happened end too. Returns each setup and its session, or
/// `None` when one still runs and keeps the worktree.
pub(super) fn end_stopped(
    tx: &Connection,
    path: &Path,
    now: i64,
) -> rusqlite::Result<Option<Vec<(ActionId, String)>>> {
    let holders = holders(tx, path)?;
    if holders.iter().any(|(_, _, state)| state == "running") {
        return Ok(None);
    }
    let holders = holders.into_iter().map(|(id, session, _)| (id, session));
    let leaving = leaving(tx, path)?
        .into_iter()
        .map(|(id, session, ..)| (id, session));
    let mut ended = Vec::new();
    for (id, session) in holders.chain(leaving) {
        // A session that hasn't moved there keeps what was sent to it.
        if moving::give_up(tx, id)?.is_none() {
            crate::command::stash_queued(tx, &session, now)?;
        }
        tx.execute(
            "DELETE FROM worktree_ops WHERE op_id = ?1",
            [id.to_string()],
        )?;
        ended.push((id, session));
    }
    Ok(Some(ended))
}

pub(super) fn kind_name(kind: WorktreeOpKind) -> &'static str {
    match kind {
        WorktreeOpKind::Create => "create",
        WorktreeOpKind::Restore => "restore",
        WorktreeOpKind::Remove => "remove",
        WorktreeOpKind::Move => "move",
    }
}

pub(super) fn kind_of(name: &str) -> Option<WorktreeOpKind> {
    Some(match name {
        "create" => WorktreeOpKind::Create,
        "restore" => WorktreeOpKind::Restore,
        "remove" => WorktreeOpKind::Remove,
        "move" => WorktreeOpKind::Move,
        _ => return None,
    })
}

/// The project `id` names, as git finds it at its root now.
pub(crate) fn project_of(shared: &Shared, id: &ProjectId) -> Result<Option<Project>, String> {
    Ok(catalog_of(shared, id, None)?.map(|c| c.project))
}

/// The catalog of project `id`, checked to be still the repository it was
/// registered as, its git stopped at `deadline` if given. A folder
/// project has none: that is an error saying worktrees need git.
pub(crate) fn catalog_of(
    shared: &Shared,
    id: &ProjectId,
    deadline: Option<std::time::Instant>,
) -> Result<Option<Catalog>, String> {
    let load = || match repository(shared, id)? {
        Some(repository) => repository.load(deadline).map(Some),
        None => Ok(None),
    };
    load().map_err(|e| match e {
        LoadError::Catalog(e) => e.to_string(),
        LoadError::Other(message) => message,
    })
}

/// Why a project's catalog can't be loaded.
pub(crate) enum LoadError {
    /// Reading its repository failed.
    Catalog(chasm_catalog::CatalogError),
    /// Anything else, as a sentence.
    Other(String),
}

impl From<String> for LoadError {
    fn from(message: String) -> Self {
        LoadError::Other(message)
    }
}

/// A project's repository as registered, to load its catalog from.
pub(crate) struct Repository {
    tools: Tools,
    pub(crate) root: PathBuf,
    git_dir: PathBuf,
}

/// The repository of project `id`.
pub(crate) fn repository(shared: &Shared, id: &ProjectId) -> Result<Option<Repository>, LoadError> {
    let row: Option<(String, Option<String>, String, String)> = shared
        .with_db(|db| {
            db.query_row(
                "SELECT root, common_git_dir, COALESCE(renamed, name), kind FROM projects WHERE project_id = ?1",
                [&id.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
        })
        .map_err(|e| e.to_string())?;
    let Some((root, git_dir, name, kind)) = row else {
        return Ok(None);
    };
    let Some(git_dir) = git_dir else {
        return Err(crate::folder::no_git(&name, crate::folder::kind_of(&kind)).into());
    };
    Ok(Some(Repository {
        tools: tools(shared)?,
        root: root.into(),
        git_dir: git_dir.into(),
    }))
}

impl Repository {
    /// Its catalog, checked to be still the repository registered, its git
    /// stopped at `deadline` if given.
    pub(crate) fn load(&self, deadline: Option<std::time::Instant>) -> Result<Catalog, LoadError> {
        let catalog =
            Catalog::load_by(&self.tools, &self.root, deadline).map_err(LoadError::Catalog)?;
        if catalog.project.git_dir != self.git_dir {
            return Err(LoadError::Other(format!(
                "{} is no longer in the project's repository {}",
                self.root.display(),
                self.git_dir.display()
            )));
        }
        Ok(catalog)
    }
}

/// A stored operation.
pub(super) struct Stored {
    pub(super) op: Op,
    state: String,
    pub(super) step: usize,
    pub(super) log: Vec<String>,
    log_truncated: bool,
    pub(super) failure: Option<WorktreeFailure>,
}

pub(super) fn read_op(
    db: &Connection,
    id: ActionId,
) -> rusqlite::Result<Option<Result<Stored, String>>> {
    db.query_row(
        "SELECT kind, project_id, state, plan, request, step, log, log_truncated, failure, \
         started_at, pending_action, pending_hash, session_id, attempt, placed, \
         moves = 'moved' FROM worktree_ops WHERE op_id = ?1",
        [id.to_string()],
        |r| {
            let kind: String = r.get(0)?;
            let plan: String = r.get(3)?;
            let request: String = r.get(4)?;
            let log: String = r.get(6)?;
            let failure: Option<String> = r.get(8)?;
            let pending: Option<String> = r.get(10)?;
            let hash: Option<Vec<u8>> = r.get(11)?;
            let session: Option<String> = r.get(12)?;
            let attempt: Option<String> = r.get(13)?;
            let placed: bool = r.get(14)?;
            let moved = r.get::<_, Option<bool>>(15)?.unwrap_or(false);
            let parsed = (|| -> Result<Stored, String> {
                Ok(Stored {
                    op: Op {
                        id,
                        kind: kind_of(&kind).ok_or_else(|| format!("unknown kind {kind}"))?,
                        project: ProjectId(r.get(1).map_err(|e| e.to_string())?),
                        plan: serde_json::from_str(&plan).map_err(|e| e.to_string())?,
                        request: serde_json::from_str(&request).map_err(|e| e.to_string())?,
                        action: attempt
                            .or(pending)
                            .and_then(|p| p.parse().ok())
                            .unwrap_or(id),
                        hash: hash.unwrap_or_default(),
                        from: 0,
                        started_ms: r.get(9).map_err(|e| e.to_string())?,
                        session: session
                            .map(|s| s.parse().map_err(|_| format!("bad session {s}")))
                            .transpose()?,
                        placed,
                        moved,
                        undo: false,
                        waits: r.get::<_, String>(2).map_err(|e| e.to_string())? == "waiting",
                    },
                    state: r.get(2).map_err(|e| e.to_string())?,
                    step: r.get::<_, i64>(5).map_err(|e| e.to_string())? as usize,
                    log: serde_json::from_str(&log).unwrap_or_default(),
                    log_truncated: r.get(7).map_err(|e| e.to_string())?,
                    failure: failure.and_then(|f| serde_json::from_str(&f).ok()),
                })
            })();
            Ok(parsed)
        },
    )
    .optional()
}

impl Stored {
    pub(super) fn row(&self) -> WorktreeOpRow {
        let state = match (self.state.as_str(), &self.failure) {
            ("failed", Some(failure)) => WorktreeOpState::Failed {
                failure: failure.clone(),
            },
            ("running", _) => WorktreeOpState::Running {},
            ("waiting", _) => WorktreeOpState::Waiting {},
            _ => WorktreeOpState::Interrupted {},
        };
        let mut row = self.op.row(self.step, state);
        row.log = self.log.clone();
        row.log_truncated = self.log_truncated;
        row
    }
}

/// The rows of every stored operation, for the Index topic.
pub(crate) fn rows(db: &Connection) -> rusqlite::Result<Vec<WorktreeOpRow>> {
    let ids: Vec<String> = db
        .prepare("SELECT op_id FROM worktree_ops ORDER BY started_at")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut rows = Vec::new();
    for id in ids {
        let Ok(id) = id.parse::<ActionId>() else {
            continue;
        };
        if let Some(Ok(stored)) = read_op(db, id)? {
            rows.push(stored.row());
        }
    }
    Ok(rows)
}

/// Whether a create may skip step `step`: copying files or a hook, not
/// making the worktree or restoring its files.
pub(super) fn skippable(plan: &Plan, step: usize) -> bool {
    match plan {
        Plan::Create(p) => matches!(
            p.steps.get(step),
            Some(
                chasm_worktree::Step::Files
                    | chasm_worktree::Step::Hook { .. }
                    | chasm_worktree::Step::Name
            )
        ),
        Plan::Remove(_) | Plan::Move(_) => false,
    }
}

#[derive(PartialEq)]
pub(super) enum Resume {
    Retry,
    Continue,
    RemoveAnyway,
    /// Not to run it: to undo it, before its worktree has its files.
    Undo,
}

impl Stored {
    fn waive_hook(&mut self) -> bool {
        if self.state != "failed"
            || !matches!(self.op.request.policy, Some(Policy::Manual { .. }))
            || !matches!(
                self.failure.as_ref().map(|f| &f.stage),
                Some(WorktreeStage::Hook | WorktreeStage::Timeout)
            )
        {
            return false;
        }
        let Plan::Remove(plan) = &mut self.op.plan else {
            return false;
        };
        // The daemon's settle step precedes the immutable removal plan.
        let Some(failed) = self.step.checked_sub(1) else {
            return false;
        };
        if !matches!(plan.steps.get(failed), Some(RemoveStep::Hook { .. })) {
            return false;
        }
        // Retain every check and the snapshot step. Earlier hooks completed.
        for step in &mut plan.steps[..=failed] {
            if let RemoveStep::Hook { index, .. } = step {
                *step = RemoveStep::SkippedHook { index: *index };
            }
        }
        true
    }
}

/// Starts a failed or interrupted operation again: from the step it
/// stopped at, or with `skip`, the one after. `attempt` is the run it
/// was shown.
pub(super) fn resume(
    shared: &Shared,
    running: &HashMap<ActionId, Waiters>,
    action_id: ActionId,
    hash: &[u8],
    id: ActionId,
    attempt: ActionId,
    mode: Resume,
) -> Result<Op, ActResult> {
    if let Some(waiters) = running.get(&id) {
        let reason = match waiters.action == attempt {
            true => Rejection::WorktreeBusy {},
            false => Rejection::AlreadyResolved {},
        };
        return Err(store_rejection(shared, action_id, hash, rejected(reason)));
    }
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(internal)?;
    decided(&tx, shared, action_id, hash)?;
    let stored = match read_op(&tx, id).map_err(internal)? {
        None => Err(rejected(Rejection::NotFound {})),
        Some(Err(e)) => Err(internal(format!(
            "worktree operation {id} is unreadable: {e}"
        ))),
        // Another run took the place of the one shown.
        Some(Ok(stored)) if stored.op.action != attempt => {
            Err(rejected(Rejection::AlreadyResolved {}))
        }
        Some(Ok(stored)) if matches!(stored.state.as_str(), "running" | "waiting") => {
            Err(rejected(Rejection::WorktreeBusy {}))
        }
        Some(Ok(stored)) if busy(shared, running, stored.op.path()) => {
            Err(rejected(Rejection::WorktreeBusy {}))
        }
        // A rewind or undo putting files back there.
        Some(Ok(stored))
            if crate::rewind::stepping_in(&tx, stored.op.path()).map_err(internal)? =>
        {
            Err(rejected(Rejection::WorktreeBusy {}))
        }
        // Only a step after the worktree has its files may be skipped.
        Some(Ok(stored))
            if mode == Resume::Continue && !skippable(&stored.op.plan, stored.step) =>
        {
            Err(rejected(Rejection::Unsupported {}))
        }
        Some(Ok(stored)) if mode == Resume::Undo && !stored.op.placed => {
            Err(rejected(Rejection::Unsupported {}))
        }
        Some(Ok(mut stored)) => {
            if mode == Resume::RemoveAnyway && !stored.waive_hook() {
                Err(rejected(Rejection::Unsupported {}))
            } else {
                Ok(stored)
            }
        }
    };
    let stored = match stored {
        Ok(stored) => stored,
        Err(result) => {
            command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
            tx.commit().map_err(internal)?;
            return Err(result);
        }
    };
    // One that couldn't be planned is planned again, as a move that waited
    // is.
    if mode == Resume::Retry
        && stored.op.unmoved().is_some()
        && !stored.op.placed
        && (stored.failure.as_ref()).is_some_and(|f| f.stage == WorktreeStage::Plan)
    {
        let result = move_waits(id);
        tx.execute(
            "UPDATE worktree_ops SET state = 'waiting', failure = NULL, attempt = ?2, \
             updated_at = ?3 WHERE op_id = ?1",
            params![id.to_string(), action_id.to_string(), now_ms()],
        )
        .map_err(internal)?;
        command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
        let row = read_op(&tx, id).map_err(internal)?.and_then(Result::ok);
        tx.commit().map_err(internal)?;
        drop(db);
        publish(shared, id, row.map(|r| r.row()));
        held_changed(shared, stored.op.session);
        if let Some(session) = stored.op.session {
            shared.poke(&session.to_string());
        }
        return Err(result);
    }
    let mut op = stored.op;
    // A user retrying a removal on merge asks for it: it is checked as
    // cleanup's.
    if let Some(Policy::OnMerge { .. }) = op.request.policy {
        op.request.policy = Some(Policy::Cleanup {});
    }
    op.undo = mode == Resume::Undo;
    op.action = action_id;
    op.hash = hash.to_vec();
    // What a removal's run took is told apart by when the run started.
    op.started_ms = now_ms();
    op.from = match &op.plan {
        // A removal checks the worktree against the token first.
        Plan::Remove(_) | Plan::Move(_) => 0,
        Plan::Create(p) => (stored.step + usize::from(mode == Resume::Continue)).min(p.steps.len()),
    };
    tx.execute(
        "UPDATE worktree_ops SET state = 'running', step = ?2, failure = NULL, \
         pending_action = ?3, pending_hash = ?4, attempt = ?3, started_at = ?5, updated_at = ?5, plan = ?6 \
         WHERE op_id = ?1",
        params![
            id.to_string(),
            op.from as i64,
            action_id.to_string(),
            hash,
            op.started_ms,serde_json::to_string(&op.plan).map_err(internal)?
        ],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(op)
}

/// Whether dismissing operation `id` undoes it: a create that stopped
/// before its worktree had its files.
pub(super) fn undoes(shared: &Shared, id: ActionId) -> bool {
    let placed = shared.with_db(|db| {
        db.query_row(
            "SELECT placed FROM worktree_ops WHERE op_id = ?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .optional()
    });
    placed.ok().flatten().unwrap_or(false)
}

/// The result of an action that leaves move `op` waiting.
pub(super) fn move_waits(op: ActionId) -> ActResult {
    ActResult::Done {
        created: Some(Created::MoveWaits { op }),
        draft_rev: None,
    }
}

/// Whether operation `id` is a move that waits for its session's turn.
pub(super) fn waits(shared: &Shared, id: ActionId) -> bool {
    let waits = shared.with_db(|db| {
        db.query_row(
            "SELECT state = 'waiting' FROM worktree_ops WHERE op_id = ?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .optional()
    });
    waits.ok().flatten().unwrap_or(false)
}

/// Ends the step run `attempt` of the create `id` is at, for the next to
/// run, if it is one that may be skipped.
pub(super) fn skip(
    shared: &Shared,
    running: &HashMap<ActionId, Waiters>,
    action_id: ActionId,
    hash: &[u8],
    id: ActionId,
    attempt: ActionId,
) -> ActResult {
    if let Err(result) = decided(&shared.db(), shared, action_id, hash) {
        return result;
    }
    let result = match running.get(&id) {
        Some(waiters) if waiters.action == attempt => {
            let row = waiters.progress.row();
            use chasm_protocol::SetupStage;
            if matches!(row.stage, Some(SetupStage::Hook {} | SetupStage::Setup {}))
                && row.state == (WorktreeOpState::Running {})
            {
                waiters.stop.skip();
                ActResult::Done {
                    created: None,
                    draft_rev: None,
                }
            } else {
                rejected(Rejection::Unsupported {})
            }
        }
        _ => rejected(Rejection::AlreadyResolved {}),
    };
    store_rejection(shared, action_id, hash, result)
}

/// Stops run `attempt` of operation `id`, if it still runs. A move that
/// waited began a run its canceller may not have seen: until its session
/// has moved, the operation's own ID names that too.
pub(super) fn stop(
    shared: &Shared,
    running: &HashMap<ActionId, Waiters>,
    action_id: ActionId,
    hash: &[u8],
    id: ActionId,
    attempt: ActionId,
) -> ActResult {
    if let Err(result) = decided(&shared.db(), shared, action_id, hash) {
        return result;
    }
    // A create waiting for its branch's name, before it has a row.
    if id == attempt
        && let Some(naming) = shared.worktree_ops.naming.lock().unwrap().get(&id).cloned()
    {
        naming.trigger();
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        return store_rejection(shared, action_id, hash, done);
    }
    // A run stays in the map a moment after its end is stored: the row
    // says whether it still runs.
    let runs = shared.with_db(|db| {
        db.query_row(
            "SELECT EXISTS (SELECT 1 FROM worktree_ops WHERE op_id = ?1 \
             AND state = 'running' AND (attempt = ?2 OR op_id = ?2 AND moves = 'pending'))",
            [id.to_string(), attempt.to_string()],
            |r| r.get::<_, bool>(0),
        )
    });
    let runs = match runs {
        Ok(runs) => runs,
        Err(e) => return internal(e),
    };
    let result = if let Some(waiters) = running.get(&id).filter(|_| runs) {
        waiters.stop.trigger();
        waiters
            .progress
            .update(shared, |row| row.state = WorktreeOpState::Stopping {});
        ActResult::Done {
            created: None,
            draft_rev: None,
        }
    } else {
        match shared.with_db(|db| read_op(db, id)) {
            Ok(Some(_)) => rejected(Rejection::AlreadyResolved {}),
            Ok(None) => rejected(Rejection::NotFound {}),
            Err(e) => return internal(e),
        }
    };
    store_rejection(shared, action_id, hash, result)
}

/// Forgets operation `id`, failed or interrupted in run `attempt`, or not
/// begun yet.
pub(super) fn dismiss(
    shared: &Shared,
    running: &HashMap<ActionId, Waiters>,
    action_id: ActionId,
    hash: &[u8],
    id: ActionId,
    attempt: ActionId,
) -> ActResult {
    if let Some(waiters) = running.get(&id) {
        let reason = match waiters.action == attempt {
            true => Rejection::WorktreeBusy {},
            false => Rejection::AlreadyResolved {},
        };
        return store_rejection(shared, action_id, hash, rejected(reason));
    }
    let mut given_up = None;
    let decided = (|| -> Result<ActResult, ActResult> {
        let mut db = shared.db();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(internal)?;
        decided(&tx, shared, action_id, hash)?;
        // A move whose session is still where it was holds it no longer.
        let state: Option<(String, bool, bool)> = tx
            .query_row(
                "SELECT state, session_id IS NOT NULL AND moves IS NOT 'pending', \
                 attempt IS ?2 FROM worktree_ops WHERE op_id = ?1",
                [id.to_string(), attempt.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        let result = match state
            .as_ref()
            .map(|(s, held, shown)| (s.as_str(), *held, *shown))
        {
            None => rejected(Rejection::NotFound {}),
            // Another run took the place of the one shown.
            Some((state, _, false)) if state != "waiting" => {
                rejected(Rejection::AlreadyResolved {})
            }
            Some(("running", _, _)) => rejected(Rejection::WorktreeBusy {}),
            // Its session's prompts wait on it: continuing past the failed
            // step lets them go, deliberately.
            Some((_, true, _)) => rejected(Rejection::Unsupported {}),
            Some(_) => {
                given_up = moving::give_up(&tx, id).map_err(internal)?;
                tx.execute(
                    "DELETE FROM worktree_ops WHERE op_id = ?1",
                    [id.to_string()],
                )
                .map_err(internal)?;
                ActResult::Done {
                    created: None,
                    draft_rev: None,
                }
            }
        };
        command::store_receipt(&tx, action_id, hash, &result).map_err(internal)?;
        tx.commit().map_err(internal)?;
        Ok(result)
    })();
    let result = decided.unwrap_or_else(|r| r);
    if matches!(result, ActResult::Done { .. }) {
        publish(shared, id, None);
        if let Some(session) = given_up {
            held_changed(shared, Some(session));
            shared.poke(&session.to_string());
        }
    }
    result
}

/// The payload hash of the action a run of an operation holds `action_id`
/// for, if one does.
pub(crate) fn pending(db: &Connection, action_id: ActionId) -> rusqlite::Result<Option<Vec<u8>>> {
    db.query_row(
        "SELECT pending_hash FROM worktree_ops WHERE pending_action = ?1",
        [action_id.to_string()],
        |r| r.get(0),
    )
    .optional()
}

/// In one transaction: the receipt; the row deleted on `Ok`, with the
/// terminals that waited for it let go, or failed at the step of an `Err`,
/// with `log`.
pub(super) fn store(
    shared: &Shared,
    op: &Op,
    log: &[String],
    result: Result<ActResult, (usize, WorktreeFailure)>,
    session: Option<SessionId>,
) -> Result<Concluded, String> {
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let now = now_ms();
    let mut terminals = Vec::new();
    let mut session = session;
    let (result, row, released) = match result {
        // chasmd's own removal on merge that failed before changing anything
        // leaves nothing to retry: merge removal records why.
        Err((0, failure)) if matches!(op.request.policy, Some(Policy::OnMerge { .. })) => {
            tx.execute(
                "DELETE FROM worktree_ops WHERE op_id = ?1",
                [op.id.to_string()],
            )
            .map_err(|e| e.to_string())?;
            (rejected(Rejection::WorktreeFailed(failure)), None, None)
        }
        Err((step, failure)) => {
            let log = serde_json::to_string(log).expect("lines encode");
            tx.execute(
                "UPDATE worktree_ops SET state = 'failed', step = ?2, failure = ?3, log = ?4, \
                 log_truncated = ?5, pending_action = NULL, pending_hash = NULL, \
                 hook_pid = NULL, hook_start_us = NULL, updated_at = ?6 WHERE op_id = ?1",
                params![
                    op.id.to_string(),
                    step as i64,
                    serde_json::to_string(&failure).expect("a failure encodes"),
                    log,
                    failure.truncated,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
            let row = read_op(&tx, op.id)
                .map_err(|e| e.to_string())?
                .and_then(Result::ok)
                .map(|s| s.row());
            (rejected(Rejection::WorktreeFailed(failure)), row, None)
        }
        Ok(result) => {
            // One that ends without having moved its session gave it up.
            if let Some(kept) = moving::give_up(&tx, op.id).map_err(|e| e.to_string())? {
                session = Some(kept);
            }
            // A create leaves the issue it was asked for, or none, in
            // place of whatever its path had; a removal leaves none.
            let link = match (&op.plan, &result) {
                // An issue is a new worktree's.
                (Plan::Move(_), _) => None,
                (Plan::Create(plan), _) => Some((&plan.path, op.request.issue.as_ref())),
                (
                    Plan::Remove(plan),
                    ActResult::Done {
                        created: Some(Created::Removed { .. }),
                        ..
                    },
                ) => Some((&plan.path, None)),
                (Plan::Remove(_), _) => None,
            };
            if let Some((path, issue)) = link {
                crate::github_inbox::link_issue(&tx, &op.project, &path.to_string_lossy(), issue)
                    .map_err(|e| e.to_string())?;
            }
            terminals =
                crate::terminal::release(&tx, &op.id.to_string(), crate::terminal::Until::Setup)
                    .map_err(|e| e.to_string())?;
            tx.execute(
                "DELETE FROM worktree_ops WHERE op_id = ?1",
                [op.id.to_string()],
            )
            .map_err(|e| e.to_string())?;
            (result, None, session)
        }
    };
    command::store_receipt(&tx, op.action, &op.hash, &result).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(Concluded {
        result,
        released,
        row,
        terminals,
    })
}

/// Whether an operation that is under way or stopped short holds `session`:
/// [`holds`], but for a move that waits for the session's turn, which
/// [`withdraw`] ends.
pub(crate) fn sets_up(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    Ok(holds(db, session)? && !moving::waits_to_move(db, session)?)
}

/// Ends the move that waits for `session`'s turn, if one does, as the
/// session is archived. The caller has set its queued prompts aside.
pub(crate) fn withdraw(tx: &Connection, session: &str) -> rusqlite::Result<Option<ActionId>> {
    let op: Option<String> = tx
        .query_row(
            "DELETE FROM worktree_ops WHERE session_id = ?1 AND state = 'waiting' \
             RETURNING op_id",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    Ok(op.and_then(|op| op.parse().ok()))
}

/// Whether `session`'s worktree is being set up, or its setup failed and
/// waits, or it is to move once its turn ends: its prompts wait too. A session made in a worktree without its
/// files yet waits for them.
pub(crate) fn holds(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM worktree_ops WHERE session_id = ?1) \
         OR EXISTS (SELECT 1 FROM worktree_ops o JOIN sessions s \
           ON s.cwd = o.path OR substr(s.cwd, 1, length(o.path) + 1) = o.path || '/' \
           WHERE o.placed AND s.session_id = ?1)",
        [session],
        |r| r.get(0),
    )
}
