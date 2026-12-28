use super::*;
use crate::publish::inbox::InboxMsg;

/// Runs a connection's actions in order, each to its `Ack`.
pub struct Worker {
    tx: Sender<(ActionId, Action)>,
}

impl Worker {
    pub fn spawn(shared: Weak<Shared>, conn: Arc<Conn>) -> Self {
        let (tx, rx) = mpsc::channel::<(ActionId, Action)>();
        thread::spawn(move || {
            for (action_id, action) in rx {
                let kind = if conn.is_app() { "app" } else { "ctl" };
                set_client(format!("conn {} ({kind})", conn.id));
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                act(&shared, &conn, action_id, &action);
            }
        });
        Self { tx }
    }

    pub fn send(&self, action_id: ActionId, action: Action) {
        let _ = self.tx.send((action_id, action));
    }
}

fn act(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, action: &Action) {
    match route(action) {
        Route::Land => {
            let client = conn.clone();
            return act_detached(
                shared,
                conn,
                action_id,
                action,
                move |shared, id, action| crate::worktree::land(shared, id, action, &client),
            );
        }
        Route::Worktree => return crate::worktree::act(shared, conn, action_id, action),
        Route::Launch => return act_launch(shared, conn, action_id, action),
        Route::DeleteHistory => {
            return crate::history_delete::act(shared, conn, action_id, action);
        }
        Route::OpenProject(path) => return open_project(shared, conn, action_id, path),
        Route::DismissRunaway { pid, start_us } => {
            return dismiss_runaway(shared, conn, action_id, pid, start_us);
        }
        Route::StopProcesses => {
            return crate::removal::stop_processes(shared, conn, action_id, action);
        }
        Route::Detached(work) => return act_detached(shared, conn, action_id, action, work),
        Route::Transactional => {}
    }
    // A message sent before the reply goes to the agent before it.
    if let Action::Approve { session, .. }
    | Action::ApproveAlways { session, .. }
    | Action::Deny { session, .. }
    | Action::Answer { session, .. } = action
        && let Err(e) = crate::scheduler::settle_steers(shared, &session.to_string())
    {
        eprintln!("chasmd: session {session}: {e}");
    }
    let (result, fx) = execute(shared, action_id, action);
    // A pane closed, or a popup replaced, closes terminals: a replaced
    // popup's row goes before its replacement's, so a worktree never
    // shows two.
    let replaced = matches!(
        action,
        Action::EnsurePopup { .. } | Action::EnsureGlobalPopup { .. }
    ) && fx
        .terminals
        .iter()
        .any(|e| matches!(e, terminal::Effect::Close { .. }));
    if closes_panes(action, &result) || replaced {
        shared.publish(GlobalMsg::ClosedTerminals);
    }
    // The terminal's row goes out before the states its effect gives its
    // run, and both before the `Ack`. A replay reads the rows again too:
    // a pane or tab closed names no terminal, so every row is checked.
    if let Some(terminal) = terminal_changed(action, &result) {
        // The layout showing a new terminal goes out before its row: the
        // sidebar lists a shell no layout shows on a line of its own, so
        // with the row first the app could draw that line for a frame.
        if places_terminal(action, &result) {
            shared.publish(GlobalMsg::Workspace);
        }
        shared.publish(GlobalMsg::Terminal(terminal));
    }
    for effect in fx.terminals {
        terminal::apply(shared, effect);
    }
    // Before the layout that no longer shows them, and the `Ack`; a
    // replay checks every row again, as its first may still be on its way.
    let discards = closes_panes(action, &result)
        || matches!(action, Action::Archive { .. } | Action::DiscardUntouched {});
    crate::discard::forget(shared, &fx.discarded, discards);
    if let Some((session, items)) = &fx.earlier {
        crate::images::Images::new(&shared.paths.data_dir)
            .keep_earlier(&session.to_string(), items);
    }
    crate::worktree::withdrawn(shared, &fx.withdrawn);
    if let Action::SetSpeed { session, .. }
    | Action::SetModel { session, .. }
    | Action::SetHarness { session, .. } = action
    {
        shared.engine().control_changed(&session.to_string());
    }
    if let Some((session, run)) = &fx.kick {
        shared.engine().control_changed(session);
        crate::live::kick(shared, &(session.clone(), run.clone()));
    }
    // The row shows the stop with the disposition, once the `Ack` reaches
    // the global actor.
    // Ahead of the `Ack`, which reads the action's session's again.
    let closed = match (action, &result) {
        (Action::CloseProject { plan, .. }, ActResult::Done { .. }) => Some(plan),
        _ => None,
    };
    let dispositions = closed
        .into_iter()
        .flat_map(|plan| plan.agents.iter().chain(&plan.side_chats))
        .chain(fx.dispositions.iter().filter(|_| closed.is_none()));
    for session in dispositions {
        shared.engine().control_changed(&session.to_string());
        shared.publish(GlobalMsg::Disposition(*session));
    }
    for session in &fx.retired {
        shared.engine().control_changed(&session.to_string());
    }
    for (session, run) in fx.stops {
        shared.engine().control_changed(&session);
        shared.wake_stop(stop::Wake::Run((session, run)));
    }
    if let Some(side_chat) = fx.side_chat {
        shared.poke(&side_chat.to_string());
    }
    let session = target(action).session().map(|s| s.to_string());
    if let (Some((rewind, files)), Some(session)) = (fx.rewound, &session) {
        crate::rewind::applied(shared, session, rewind, files);
    }
    if let (Some(undone), Some(session)) = (fx.undone, &session) {
        crate::rewind::undone(shared, session, undone);
    }
    // Ahead of its first run.
    if fx.reseeded
        && let Some(session) = &session
    {
        shared.engine().rewound(session);
    }
    // The reports queued for it are dropped with its other prompts.
    if let Action::Archive { session, .. } = action {
        shared.engine().look(&session.to_string());
    }
    if fx.poke
        && let Some(session) = &session
    {
        shared.poke(session);
    }
    // A replayed result goes the same way, in case the first is still on
    // its way.
    if let ActResult::Done {
        created:
            Some(
                Created::Session { session }
                | Created::Placed {
                    resource: Placed::Agent { session },
                    ..
                },
            ),
        ..
    } = &result
    {
        shared.publish(GlobalMsg::Session(*session));
    }
    if let (
        Action::SetHarness { session, .. }
        | Action::SetApprovals { session, .. }
        | Action::SetModel { session, .. }
        | Action::SetMode { session, .. }
        | Action::SetSpeed { session, .. }
        | Action::SetEffort { session, .. }
        | Action::Approve { session, .. }
        | Action::ApproveAlways { session, .. },
        ActResult::Done { .. },
    ) = (action, &result)
    {
        shared.publish(GlobalMsg::Session(*session));
    }
    if fx.projects {
        shared.publish(GlobalMsg::Projects);
    }
    if let (
        Action::RenameProject { project, .. }
        | Action::SetProjectIcon { project, .. }
        | Action::MuteProject { project, .. }
        | Action::HideEnvHint { project },
        ActResult::Done { .. },
    ) = (action, &result)
    {
        shared.publish(GlobalMsg::RereadProject(project.clone()));
    }
    if let Action::SetGithubLevel { project, .. } | Action::MarkGithubSeen { project, .. } = action
    {
        shared.publish(GlobalMsg::Github(project.clone()));
    }
    if let Action::SetGithubLevel { project, .. } = action {
        shared.inbox(InboxMsg::Changed {
            project: project.clone(),
            forget: false,
        });
    }
    if fx.schedule {
        shared.wake_schedule();
        // Its live snapshot lists the session's heartbeats, and a handover
        // moves them to the new session.
        if let Some(session) = &session {
            shared.engine().control_changed(session);
        }
        if let Action::HandOver {
            session: source, ..
        } = &action
        {
            shared.engine().control_changed(&source.to_string());
        }
        if let ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } = &result
        {
            shared.engine().control_changed(&session.to_string());
        }
    }
    // Republished whatever the result, ahead of the Ack: a replay's first
    // publication may still be on its way, and a conflict reports a
    // revision another worker may not have published yet. The actor
    // publishes what is stored now.
    if matches!(
        action,
        Action::SetUiState { .. }
            | Action::SetDisplayState { .. }
            | Action::KeepSidebarProjects { .. }
            | Action::MoveSidebarProject { .. }
            | Action::ListSidebarProject { .. }
            | Action::RemoveSidebarProject { .. }
            | Action::CloseProject { .. }
            | Action::SetActiveProfile { .. }
            | Action::Layout(_)
            | Action::CloseTerminal { .. }
            | Action::NewSession { .. }
            | Action::ForkSession { .. }
            | Action::StartSideChat { .. }
            | Action::ReopenSideChat { .. }
            | Action::HandOver { .. }
            | Action::CreateShell { .. }
            | Action::Archive { .. }
            | Action::DiscardUntouched {}
    ) {
        shared.publish(GlobalMsg::Workspace);
        // Some of these list a project.
        shared.inbox(InboxMsg::Listed);
        shared.upstreams(crate::publish::upstream::UpstreamMsg::Listed);
    }
    // Ahead of the Ack too, so a client told of it has the review as it is.
    if matches!(
        action,
        Action::SendReview { .. } | Action::LeaveOutThreads { .. } | Action::LookedAtThreads { .. }
    ) {
        shared.reviews().marked();
    }
    let (done, queued) = mpsc::channel();
    let ack = Ack {
        conn: conn.clone(),
        msg: ServerMsg::Ack {
            action_id,
            result: result.clone(),
        },
        done,
        // Read again whatever the result, as a replay's first may still be
        // on its way.
        disposition: match action {
            Action::Snooze { session, .. }
            | Action::Wake { session }
            | Action::UndoSnooze { session, .. }
            | Action::Archive { session, .. }
            | Action::UndoArchive { session, .. }
            | Action::Restore { session }
            | Action::RenameSession { session, .. }
            | Action::Send {
                session,
                from: None,
                ..
            }
            | Action::SendReview { session, .. } => Some(*session),
            _ => None,
        },
    };
    if let Some(session) = session.filter(|s| shared.engine().exists(s)) {
        shared.engine().acked(&session, ack);
        return wait(&queued);
    }
    shared.publish(GlobalMsg::Ack(ack));
    wait(&queued);
}

/// Asks `session`'s agent to stop its background task `task` of run
/// `run`, as `StopTask` does, for a job the user stopped.
pub(crate) fn stop_task(
    shared: &Shared,
    session: SessionId,
    run: chasm_model::RunSeq,
    task: chasm_model::TaskId,
) -> ActResult {
    let action = Action::StopTask { session, run, task };
    let (result, fx) = execute(shared, ActionId(chasm_core::clock::ulid()), &action);
    if let Some((session, run)) = &fx.kick {
        shared.engine().control_changed(session);
        crate::live::kick(shared, &(session.clone(), run.clone()));
    }
    result
}

/// What a detached action's replays wait for: its result, once it has one.
type Slot = Arc<(std::sync::Mutex<Option<ActResult>>, std::sync::Condvar)>;

/// The detached actions running now, by id and payload hash
/// ([`act_detached`]).
pub(crate) type Detached = std::sync::Mutex<Vec<(ActionId, Vec<u8>, Slot)>>;

/// Answers `action` on a thread of its own with what `work` decides, for
/// an action that waits, so the connection's other actions don't. A
/// replay gets the stored receipt, or waits for the run it repeats; the
/// receipt and the runs are looked at under one lock, so an action runs
/// once.
pub(crate) fn act_detached(
    shared: &Arc<Shared>,
    conn: &Arc<Conn>,
    action_id: ActionId,
    action: &Action,
    work: impl FnOnce(&Arc<Shared>, ActionId, &Action) -> Result<Option<Created>, Rejection>
    + Send
    + 'static,
) {
    let ack = move |conn: &Conn, result| {
        conn.push_global(ServerMsg::Ack { action_id, result });
    };
    let hash = hash(action);
    // Through the global actor, behind the rows the work published.
    let queue_ack = move |shared: &Shared, conn: &Arc<Conn>, result| {
        let (done, _) = mpsc::channel();
        shared.publish(GlobalMsg::Ack(Ack {
            conn: conn.clone(),
            msg: ServerMsg::Ack { action_id, result },
            done,
            disposition: None,
        }));
    };
    let (shared, conn, action) = (shared.clone(), conn.clone(), action.clone());
    let mut running = shared.detached.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, ran, slot)) = running.iter().find(|(id, ..)| *id == action_id) {
        if *ran != hash {
            return ack(&conn, rejected(Rejection::PayloadMismatch {}));
        }
        let slot = slot.clone();
        drop(running);
        thread::spawn(move || {
            let (result, done) = &*slot;
            let result = done
                .wait_while(result.lock().unwrap_or_else(|e| e.into_inner()), |r| {
                    r.is_none()
                })
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("set");
            queue_ack(&shared, &conn, result);
        });
        return;
    }
    match receipt(&shared.db(), action_id, &hash) {
        // Behind the rows the run published, which may still be queued.
        Ok(Some(result)) => return queue_ack(&shared, &conn, result),
        Ok(None) => {}
        Err(e) => return ack(&conn, internal(e)),
    }
    if let Some(reason) = shared.state().rejection() {
        return ack(&conn, rejected(reason));
    }
    let slot: Slot = Default::default();
    running.push((action_id, hash.clone(), slot.clone()));
    drop(running);
    thread::spawn(move || {
        let worked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            work(&shared, action_id, &action)
        }));
        let result = match worked {
            Ok(Ok(created)) => ActResult::Done {
                created,
                draft_rev: None,
            },
            Ok(Err(reason)) => rejected(reason),
            Err(_) => internal("the action panicked".to_string()),
        };
        if !retryable(&result) {
            // Work that records what it did stores its receipt with it.
            let stored = shared.with_db(|db| match receipt(db, action_id, &hash)? {
                None => store_receipt(db, action_id, &hash, &result),
                Some(_) => Ok(()),
            });
            if let Err(e) = stored {
                eprintln!("chasmd: cannot store the receipt of {action_id}: {e}");
            }
        }
        let (cell, done) = &*slot;
        *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(result.clone());
        done.notify_all();
        // After the receipt is stored, so a replay finds one or the other.
        (shared.detached.lock().unwrap_or_else(|e| e.into_inner()))
            .retain(|(id, ..)| *id != action_id);
        queue_ack(&shared, &conn, result);
    });
}

/// Runs [`Action::LaunchRemote`] or [`Action::CancelLaunch`] on a worker
/// thread, relying on `launch_requests` as the durable idempotency authority
/// across restarts and receipt expiration. Only terminal outcomes and
/// non-mutating rejections (`WrongStore`, `PayloadMismatch`) are cached in
/// `receipts`; non-terminal `Preparing` / `SettingUp` snapshots never freeze.
fn act_launch(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, action: &Action) {
    let ack = move |conn: &Conn, result| {
        conn.push_global(ServerMsg::Ack { action_id, result });
    };
    let hash = hash(action);
    match receipt(&shared.db(), action_id, &hash) {
        Ok(Some(result)) => {
            let (done, _) = mpsc::channel();
            shared.publish(GlobalMsg::Ack(Ack {
                conn: conn.clone(),
                msg: ServerMsg::Ack { action_id, result },
                done,
                disposition: None,
            }));
            return;
        }
        Ok(None) => {}
        Err(e) => return ack(conn, internal(e)),
    }
    if let Some(reason) = shared.state().rejection() {
        return ack(conn, rejected(reason));
    }
    let queue_ack = move |shared: &Shared, conn: &Arc<Conn>, result| {
        let (done, _) = mpsc::channel();
        shared.publish(GlobalMsg::Ack(Ack {
            conn: conn.clone(),
            msg: ServerMsg::Ack { action_id, result },
            done,
            disposition: None,
        }));
    };
    let (shared, conn, action) = (shared.clone(), conn.clone(), action.clone());
    thread::spawn(move || {
        let worked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &action {
            Action::LaunchRemote { launch } => crate::remote_launch::launch(&shared, launch),
            Action::CancelLaunch {
                store_id,
                channel,
                request_id,
            } => crate::remote_launch::cancel(&shared, store_id, channel, *request_id),
            Action::Transfer { action } => crate::transfer::act(&shared, action),
            _ => unreachable!("routed by its kind"),
        }));
        let (result, cacheable) = match worked {
            Ok(pair) => pair,
            Err(_) => (internal("the launch action panicked".to_string()), false),
        };
        if cacheable && !retryable(&result) {
            let stored = shared.with_db(|db| {
                if !has_receipt(db, action_id)? {
                    store_receipt(db, action_id, &hash, &result)?;
                }
                Ok::<_, rusqlite::Error>(())
            });
            if let Err(e) = stored {
                eprintln!("chasmd: cannot store the receipt of {action_id}: {e}");
            }
        }
        queue_ack(&shared, &conn, result);
    });
}

/// Makes the project a `CreateProject` asks for ([`crate::create`]),
/// detached: it runs git, and a replay finds its receipt.
pub(super) fn create_project(
    shared: &Arc<Shared>,
    _: ActionId,
    action: &Action,
) -> Result<Option<Created>, Rejection> {
    let Action::CreateProject { path, init } = action else {
        unreachable!("routed by its kind")
    };
    match crate::create::create(shared, Path::new(path), *init) {
        Ok((row, _)) => Ok(Some(Created::Project {
            project: row.id,
            root: row.root,
        })),
        Err(message) => Err(Rejection::CreateProjectFailed {
            path: path.clone(),
            message,
        }),
    }
}

/// Acknowledged once the connection has the snapshot that shows the job
/// dismissed: the jobs actor queues the `Ack` behind it.
fn dismiss_runaway(
    shared: &Arc<Shared>,
    conn: &Arc<Conn>,
    action_id: ActionId,
    pid: i32,
    start_us: u64,
) {
    if let Some(reason) = shared.state().rejection() {
        conn.push_global(ServerMsg::Ack {
            action_id,
            result: rejected(reason),
        });
        return;
    }
    shared.jobs(crate::jobs::JobsMsg::Dismiss {
        pid,
        start_us,
        ack: (conn.clone(), action_id),
    });
}

/// Registers the repository holding `path` through the catalog, or the
/// directory as a folder project if no repository holds it, whose rows
/// reach the global actor ahead of the `Ack` queued behind them. No
/// receipt is kept: registering again finds the same project.
fn open_project(shared: &Arc<Shared>, conn: &Arc<Conn>, action_id: ActionId, path: &str) {
    let rejection = shared.state().rejection();
    let result = match rejection {
        Some(reason) => rejected(reason),
        None => match crate::worktree::open(shared, Path::new(path)) {
            Some(Ok((row, _))) => ActResult::Done {
                created: Some(Created::Project {
                    project: row.id,
                    root: row.root,
                }),
                draft_rev: None,
            },
            Some(Err(message)) => rejected(Rejection::NotARepository {
                path: path.to_owned(),
                message,
            }),
            None => rejected(Rejection::Internal {
                message: "the project catalog didn't answer in time".into(),
            }),
        },
    };
    let (done, queued) = mpsc::channel();
    shared.publish(GlobalMsg::Ack(Ack {
        conn: conn.clone(),
        msg: ServerMsg::Ack { action_id, result },
        done,
        disposition: None,
    }));
    wait(&queued);
}

/// Waits for an `Ack` to be queued, so the next action's goes after it.
/// An actor that stopped first drops it.
fn wait(queued: &Receiver<()>) {
    let _ = queued.recv();
}
