//! Answers `chasm ctl` requests ([`chasm_protocol::ctl`]) arriving as
//! [`ClientMsg::Ctl`](chasm_protocol::ClientMsg::Ctl) on bounded pools
//! independent of ordinary fetch traffic, answering with a `CtlResult` on the
//! request's connection. `Shutdown` and `ShutdownEpoch` bypass all pools so
//! stopping chasmd always makes progress even under saturation.

use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use chasm_model::SessionId;
use chasm_model::reducer::ItemSeq;
use chasm_protocol::{FetchId, ServerMsg};

use super::global::GlobalMsg;
use super::out::Conn;
use super::{Disconnect, submit_reply};
use crate::ctl::{Request, Response, TimelinePage};
use crate::{Shared, launch, live, now_ms, resume, stop};

/// How long a `chasm browser` call waits for the app, which answers each
/// call well within this, or within this past the limit of one that waits.
const BROWSER_WAIT: Duration = Duration::from_secs(30);
/// How long a call on another machine waits for its answer. A connection
/// that went dead is noticed in half of it.
const MACHINE_WAIT: Duration = Duration::from_secs(45);
/// How long `chasm browser open` waits for the app to say that it took the
/// request, which it does before it loads anything.
const OPEN_WAIT: Duration = Duration::from_secs(3);
/// The connection to the app closed with a call unanswered.
const APP_GONE: &str = "the connection to the Chasm app broke before it answered. The command may \
                        still have run: once the app is back, check the page before you repeat it";

/// Items in one `Timeline` page.
const TIMELINE_PAGE: usize = 500;
/// Bytes of items a timeline page carries at most, well inside a frame.
const TIMELINE_PAGE_BYTES: usize = 8 << 20;

/// The leading items of `items` whose encodings fit `budget`, whole. The
/// reader asks again after the last. An item over the budget alone is cut
/// and says so.
fn fit_page(
    items: Vec<(ItemSeq, chasm_model::Item)>,
    budget: usize,
) -> Vec<(u64, chasm_model::Item)> {
    let mut page = Vec::new();
    let mut bytes = 0;
    for (seq, item) in items {
        let size = serde_json::to_vec(&item).map_or(0, |v| v.len());
        if !page.is_empty() && bytes + size > budget {
            break;
        }
        let item = if size > budget {
            super::session::clip_marked(item)
        } else {
            item
        };
        bytes += size.min(budget);
        page.push((seq.0, item));
    }
    page
}
/// How long a `Shutdown` answer may take to reach `chasm ctl`.
const DRAIN: Duration = Duration::from_secs(2);

/// Scheduling domain for pooled `ctl` requests.
#[derive(Clone, Copy)]
enum CtlLane {
    /// Ordinary short/medium `ctl` work.
    Standard,
    /// `RunScript` (can call back into `ctl` or `browser`).
    Scripts,
    /// `Browser` (waits up to 30s).
    Browser,
    /// A `Browser` call that waits for something on the page, for minutes.
    BrowserWait,
    /// `Machines` (waits for another machine).
    Machines,
    /// `Device` (waits for a device, up to minutes).
    Device,
    /// `Status` probe on `ctl_lifecycle` with headroom reserved for `StopRun`.
    LifecycleStatus,
    /// `StopRun` on `ctl_lifecycle` with full queue access.
    LifecycleStop,
}

/// Exhaustive classification of every [`Request`] variant so newly added
/// variants must explicitly choose a scheduling domain and disconnect policy.
///
/// Pooled `ctl` requests use [`Disconnect::Skip`]: if the caller's socket has
/// already closed (for example after a client timeout) before a worker picks
/// the job up, execution is skipped so retries do not create duplicate
/// resources. Once a worker starts executing a request, it runs to completion.
enum CtlRoute {
    Shutdown,
    ShutdownEpoch(u64),
    Pooled(CtlLane, Disconnect),
}

fn classify(request: &Request) -> CtlRoute {
    use CtlLane::*;
    use CtlRoute::*;
    use Disconnect::Skip;
    match request {
        Request::Shutdown => Shutdown,
        Request::ShutdownEpoch { epoch } => ShutdownEpoch(*epoch),
        Request::Status => Pooled(LifecycleStatus, Skip),
        Request::StopRun { .. } => Pooled(LifecycleStop, Skip),
        Request::RunScript(_) => Pooled(Scripts, Skip),
        Request::Browser(call) if call.command.wait_limit().is_some() => Pooled(BrowserWait, Skip),
        Request::Browser(_) => Pooled(Browser, Skip),
        Request::Machines(_) => Pooled(Machines, Skip),
        Request::Device(_) => Pooled(Device, Skip),
        Request::Outbox { .. }
        | Request::CallingShell { .. }
        | Request::Panes { .. }
        | Request::Jobs { .. }
        | Request::Tail { .. }
        | Request::Timeline { .. }
        | Request::Live { .. }
        | Request::ProjectOf { .. }
        | Request::Profiles
        | Request::UnknownProfiles { .. }
        | Request::ResolveTarget { .. }
        | Request::OpenBrowser(_)
        | Request::Prune
        | Request::IdleStop { .. }
        | Request::Heartbeats { .. }
        | Request::Watches { .. }
        | Request::AutoContinue { .. }
        | Request::SessionNew { .. }
        | Request::SendRaw { .. }
        | Request::Resume { .. }
        | Request::ProjectAdd { .. }
        | Request::ProjectRename { .. }
        | Request::ProjectNew { .. }
        | Request::ProjectRefresh
        | Request::ProfileMove { .. }
        | Request::ProfilePlace { .. } => Pooled(Standard, Skip),
    }
}

/// Guarantees the main daemon shutdown channel is signaled even if the
/// shutdown thread panics while draining or cleaning up.
struct ShutdownSignal(Option<Sender<()>>);

impl Drop for ShutdownSignal {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

/// Routes a `Shutdown` or matching `ShutdownEpoch` outside every worker pool
/// so stopping chasmd can never be starved by saturated fetch or `ctl` queues.
fn handle_shutdown(shared: Arc<Shared>, conn: Arc<Conn>, req: FetchId, shutdown: Sender<()>) {
    if !shared.begin_stop() {
        conn.push_global(ServerMsg::CtlResult {
            req,
            response: Box::new(Response::ShuttingDown),
        });
        conn.close_when_drained();
        return;
    }
    let run_shared = shared.clone();
    let run_conn = conn.clone();
    let run_shutdown = shutdown.clone();
    let spawned = thread::Builder::new()
        .name("chasmd-shutdown".into())
        .spawn(move || {
            let _signal = ShutdownSignal(Some(run_shutdown));
            run_shared.finish_stop();
            run_conn.push_global(ServerMsg::CtlResult {
                req,
                response: Box::new(Response::ShuttingDown),
            });
            run_conn.close_when_drained();
            run_conn.wait_closed(DRAIN);
        });
    if let Err(e) = spawned {
        eprintln!("chasmd: cannot start shutdown thread: {e}");
        // Do not run blocking secret cleanup on the socket reader thread:
        // publish the phase change, reply, and signal shutdown so `Daemon::drop`
        // performs cleanup on the main thread.
        shared.publish(GlobalMsg::Phase);
        conn.push_global(ServerMsg::CtlResult {
            req,
            response: Box::new(Response::ShuttingDown),
        });
        conn.close_when_drained();
        let _ = shutdown.send(());
    }
}

pub fn spawn(
    shared: Arc<Shared>,
    conn: Arc<Conn>,
    req: FetchId,
    request: Request,
    shutdown: Sender<()>,
) {
    let (lane, disconnect) = match classify(&request) {
        CtlRoute::ShutdownEpoch(epoch) if epoch != shared.epoch => {
            conn.push_global(ServerMsg::CtlResult {
                req,
                response: Box::new(Response::Error(format!(
                    "chasmd runs epoch {}, not {epoch}",
                    shared.epoch
                ))),
            });
            return;
        }
        CtlRoute::Shutdown | CtlRoute::ShutdownEpoch(_) => {
            handle_shutdown(shared, conn, req, shutdown);
            return;
        }
        CtlRoute::Pooled(lane, disconnect) => (lane, disconnect),
    };

    let (pool, reserve) = match lane {
        CtlLane::Standard => (&shared.pools.ctl, 0),
        CtlLane::Scripts => (&shared.pools.ctl_scripts, 0),
        CtlLane::Browser => (&shared.pools.ctl_browser, 0),
        CtlLane::BrowserWait => (&shared.pools.ctl_browser_wait, 0),
        CtlLane::Machines => (&shared.pools.ctl_machines, 0),
        CtlLane::Device => (&shared.pools.ctl_device, 0),
        CtlLane::LifecycleStatus => (
            &shared.pools.ctl_lifecycle,
            crate::pool::LIFECYCLE_STOP_RESERVE,
        ),
        CtlLane::LifecycleStop => (&shared.pools.ctl_lifecycle, 0),
    };
    let run_shared = shared.clone();
    let caller = conn.clone();
    submit_reply(
        pool,
        reserve,
        &conn,
        disconnect,
        move || match request {
            Request::Browser(call) => browser(&run_shared, call, caller),
            Request::Machines(call) => machines(&run_shared, call),
            // An action is called off with whoever asked for it.
            Request::Device(used) => Response::Device(Box::new(crate::devices::drive(
                &run_shared,
                &used,
                caller.gone(),
            ))),
            request => answer(&run_shared, request),
        },
        move |response| ServerMsg::CtlResult {
            req,
            response: Box::new(response),
        },
        move |message| ServerMsg::CtlResult {
            req,
            response: Box::new(Response::Error(message.to_owned())),
        },
    );
}

/// Has the app do `request` for `caller`, whose leaving ends the call.
fn browser(shared: &Shared, request: chasm_protocol::BrowserCall, caller: Arc<Conn>) -> Response {
    let limit = BROWSER_WAIT + request.command.wait_limit().unwrap_or_default();
    let (reply, result) = std::sync::mpsc::channel();
    shared.publish(GlobalMsg::BrowserCall {
        request,
        caller,
        reply,
    });
    match result.recv_timeout(limit) {
        Ok(Ok(reply)) => Response::Browser(reply),
        Ok(Err(message)) => Response::Error(message),
        Err(RecvTimeoutError::Disconnected) => Response::Error(APP_GONE.into()),
        Err(RecvTimeoutError::Timeout) => Response::Error("the page didn't answer in time".into()),
    }
}

/// Has the app put `call` to another machine.
fn machines(shared: &Shared, call: Box<chasm_protocol::MachineCall>) -> Response {
    let (reply, result) = std::sync::mpsc::channel();
    shared.publish(GlobalMsg::MachineCall { call, reply });
    match result.recv_timeout(MACHINE_WAIT) {
        Ok(Ok(answer)) => Response::Machines(Box::new(answer)),
        Ok(Err(why)) => Response::Error(why),
        Err(RecvTimeoutError::Disconnected) => {
            Response::Error("the connection to the Chasm app broke before it answered".into())
        }
        Err(RecvTimeoutError::Timeout) => Response::Error("no answer came in time".into()),
    }
}

fn answer(shared: &Arc<Shared>, request: Request) -> Response {
    match request {
        Request::RunScript(call) => {
            match crate::script::run(shared, &call, crate::script::Definition::Own) {
                Ok(()) => Response::Done,
                Err(e) => Response::Error(e),
            }
        }
        Request::CallingShell { token, sid } => {
            crate::layout::panes::caller(shared, token, sid).unwrap_or_else(Response::Error)
        }
        Request::Panes { worktree } => {
            if !shared.state().global_blockers().is_empty() {
                return Response::Error("chasmd is unavailable".into());
            }
            for _ in 0..5 {
                let (reply, result) = std::sync::mpsc::channel();
                shared.publish(GlobalMsg::Panes(worktree.clone(), reply));
                match result.recv_timeout(Duration::from_secs(2)) {
                    Ok(Ok(Some(read))) => return Response::Panes(Box::new(read)),
                    Ok(Ok(None)) => thread::sleep(Duration::from_millis(15)),
                    Ok(Err(e)) => return Response::Error(e),
                    Err(_) => break,
                }
            }
            Response::Error("cannot confirm current pane state".into())
        }
        Request::Device(_) => unreachable!("answered with its connection"),
        Request::OpenBrowser(open) => {
            let (reply, result) = std::sync::mpsc::channel();
            shared.publish(GlobalMsg::OpenBrowser { open, reply });
            match result.recv_timeout(OPEN_WAIT) {
                Ok(Ok(_)) => Response::BrowserRequested,
                Ok(Err(message)) => Response::Error(message),
                Err(RecvTimeoutError::Disconnected) => Response::Error(APP_GONE.into()),
                Err(RecvTimeoutError::Timeout) => Response::BrowserUnconfirmed,
            }
        }
        Request::Browser(_) | Request::Machines(_) => unreachable!("answered with its connection"),
        Request::Status => Response::Status(shared.status()),
        Request::Outbox { after, limit } => match shared.outbox(after, limit) {
            Ok(page) => Response::Outbox(page),
            Err(e) => Response::Error(format!("cannot list the outbox: {e}")),
        },
        Request::ShutdownEpoch { epoch } if epoch != shared.epoch => {
            Response::Error(format!("chasmd runs epoch {}, not {epoch}", shared.epoch))
        }
        Request::Shutdown | Request::ShutdownEpoch { .. } => {
            shared.stop();
            Response::ShuttingDown
        }
        Request::Jobs { fresh } => {
            let (reply, latest) = std::sync::mpsc::channel();
            shared.jobs(crate::jobs::JobsMsg::Latest { fresh, reply });
            match latest.recv_timeout(std::time::Duration::from_secs(10)) {
                Ok(latest) => Response::Jobs(latest.map(Box::new)),
                Err(_) => Response::Error("the jobs thread didn't answer in time".into()),
            }
        }
        // As the pass on its thread, which waits for recovery.
        Request::Prune if !shared.state().global_blockers().is_empty() => {
            Response::Error("chasmd is still recovering".into())
        }
        Request::Prune => match crate::prune::run(shared, crate::now_ms()) {
            Ok(pruned) => Response::Pruned(pruned),
            Err(e) => Response::Error(e),
        },
        Request::IdleStop { .. }
        | Request::AutoContinue { .. }
        | Request::Heartbeats { .. }
        | Request::Watches { .. }
            if !shared.state().global_blockers().is_empty() =>
        {
            Response::Error("chasmd is still recovering".into())
        }
        Request::IdleStop { now_ms } => {
            match crate::idle_stop::sweep(shared, now_ms.unwrap_or_else(crate::now_ms)) {
                Ok(stopped) => Response::IdleStopped(stopped),
                Err(e) => Response::Error(e),
            }
        }
        Request::Heartbeats { now_ms } => {
            match crate::schedule::pass(shared, now_ms.unwrap_or_else(crate::now_ms)) {
                Ok(_) => Response::HeartbeatsRan,
                Err(e) => Response::Error(e),
            }
        }
        Request::Watches { now_ms } => {
            match crate::watches::sched::run_due(shared, now_ms.unwrap_or_else(crate::now_ms)) {
                Ok(()) => Response::WatchesRan,
                Err(e) => Response::Error(e),
            }
        }
        Request::AutoContinue { now_ms } => match crate::auto_continue::pass(shared, now_ms) {
            Ok(continued) => Response::AutoContinued(continued),
            Err(e) => Response::Error(e),
        },
        Request::SessionNew {
            cwd,
            harness,
            ask_approvals,
        } => match launch::new_session(shared, &cwd, harness, ask_approvals) {
            Ok((session_id, run_id, state)) => {
                if let Ok(id) = session_id.parse::<SessionId>() {
                    shared.publish(GlobalMsg::Session(id));
                }
                shared.publish(GlobalMsg::Workspace);
                // Its harness is the project's last.
                shared.publish(GlobalMsg::Projects);
                // The session's rows and tab go out before the response.
                let (done, published) = std::sync::mpsc::channel();
                shared.publish(GlobalMsg::Fence(done));
                let _ = published.recv();
                Response::SessionStarted {
                    session_id,
                    run_id,
                    state,
                }
            }
            Err(e) => Response::Error(e),
        },
        Request::SendRaw {
            session_id,
            json,
            nonce,
        } => match live::send_raw(shared, &session_id, &json, &nonce) {
            Ok((intent_id, run_id)) => Response::Sent { intent_id, run_id },
            Err(e) => Response::Error(e),
        },
        Request::Tail {
            session_id,
            from_offset,
            run_id,
        } => match live::tail(shared, &session_id, run_id, from_offset) {
            Ok(tail) => Response::Tail(tail),
            Err(e) => Response::Error(e),
        },
        Request::Timeline {
            session_id,
            after_seq,
        } => match shared
            .engine()
            .timeline(&session_id, after_seq.map(ItemSeq), TIMELINE_PAGE)
        {
            Ok(items) => Response::Timeline(TimelinePage {
                items: fit_page(items, TIMELINE_PAGE_BYTES),
            }),
            Err(e) => Response::Error(e),
        },
        Request::Live { session_id } => match shared.engine().live(&session_id) {
            Ok(live) => Response::Live(Box::new(live)),
            Err(e) => Response::Error(e),
        },
        Request::Resume { session_id } => match resume::resume(shared, &session_id) {
            Ok(resume::Resumed::Started {
                run_id,
                state,
                check,
            }) => Response::Resumed {
                run_id,
                state,
                check,
            },
            Ok(resume::Resumed::Blocked { check, detail }) => {
                Response::ResumeBlocked { check, detail }
            }
            Ok(resume::Resumed::Fenced) => {
                Response::Error(format!("session {session_id}'s worktree is being removed"))
            }
            Err(e) => Response::Error(e),
        },
        Request::ProjectAdd { path, name } => {
            let custom = match name.as_deref() {
                Some(raw) => match crate::project_name::ProjectName::from_cli(
                    raw,
                    "use chasm ctl project rename --reset to restore the default name",
                ) {
                    Ok(parsed) => {
                        if crate::folder::is_home(&crate::profile::canonical(&path)) {
                            return Response::Error("Home can't be renamed".into());
                        }
                        Some(parsed)
                    }
                    Err(e) => return Response::Error(e),
                },
                None => None,
            };
            // Through the catalog thread, so its rows (including any custom
            // display name) reach the global actor in the order git was read.
            let (done, loaded) = std::sync::mpsc::channel();
            shared.load(super::catalog::Load::opened_named(path, custom, done));
            let loaded = loaded
                .recv()
                .unwrap_or_else(|_| Err("the project catalog has stopped".into()));
            match loaded {
                Ok((row, worktrees)) => Response::ProjectAdded {
                    project_id: row.id.0.clone(),
                    kind: crate::folder::kind_text(row.kind).into(),
                    name: row.name.clone(),
                    renamed: row.renamed.clone(),
                    root: row.root.clone(),
                    worktrees: worktrees.iter().map(|w| w.path.clone()).collect(),
                },
                Err(e) => Response::Error(e),
            }
        }
        Request::ProjectRename { path, name } => {
            match crate::project_name::rename_path(shared, &path, name.as_deref()) {
                Ok(updated) => Response::ProjectRenamed {
                    project_id: updated.project_id,
                    name: updated.name,
                    renamed: updated.renamed,
                    root: updated.root,
                },
                Err(e) => Response::Error(e),
            }
        }
        Request::ProjectNew { target, root, init } => {
            let config = shared.settings.config();
            match crate::create::path_for(&target, root, &config)
                .and_then(|path| crate::create::create(shared, &path, init))
            {
                Ok((row, worktrees)) => Response::ProjectAdded {
                    project_id: row.id.0.clone(),
                    kind: crate::folder::kind_text(row.kind).into(),
                    name: row.name.clone(),
                    renamed: row.renamed.clone(),
                    root: row.root.clone(),
                    worktrees: worktrees.iter().map(|w| w.path.clone()).collect(),
                },
                Err(e) => Response::Error(e),
            }
        }
        Request::ProjectOf { path } => {
            let (done, loaded) = std::sync::mpsc::channel();
            shared.load(super::catalog::Load::known(path, done));
            match loaded.recv() {
                Ok(Ok(id)) => Response::ProjectIs { project_id: id.0 },
                Ok(Err(e)) => Response::Error(e),
                Err(_) => Response::Error("the project catalog has stopped".into()),
            }
        }
        Request::ProjectRefresh => {
            shared.publish(GlobalMsg::Refresh);
            Response::Done
        }
        Request::Profiles => {
            let config = shared.settings.config();
            match crate::ownership::report(&shared.db(), &config) {
                Ok(report) => Response::Profiles(report),
                Err(e) => Response::Error(e.to_string()),
            }
        }
        Request::UnknownProfiles { profiles } => {
            let known = profiles.into_iter().collect();
            match crate::ownership::unknown_beside(&shared.db(), &known) {
                Ok(unknown) => Response::UnknownProfiles(unknown),
                Err(e) => Response::Error(e.to_string()),
            }
        }
        Request::ProfileMove { path, profile } => {
            match crate::ownership::move_project(shared, &path, &profile) {
                Ok(moved) => Response::ProfileMoved(moved),
                Err(e) => Response::Error(e),
            }
        }
        Request::ProfilePlace { path, profile } => {
            match crate::ownership::place(shared, &path, &profile) {
                Ok(placed) => Response::ProfilePlaced(placed),
                Err(e) => Response::Error(e),
            }
        }
        Request::StopRun { session_id, run_id } => {
            let requested = stop::commit_request(&mut shared.db(), &session_id, &run_id, now_ms());
            match requested {
                Ok(requested) => {
                    // A stop already under way may have been a restart's,
                    // which shows as a stop from now on.
                    if matches!(
                        requested,
                        stop::Requested::Accepted | stop::Requested::Again { completed: false }
                    ) {
                        stop::requested(shared, &session_id, &run_id);
                    }
                    Response::StopRequested(requested)
                }
                Err(e) if stop::unrecorded(shared, &session_id, &run_id, &e) => {
                    Response::StopRequested(stop::Requested::Accepted)
                }
                Err(e) => Response::Error(e),
            }
        }
        Request::ResolveTarget {
            worktree,
            caller,
            launch,
        } => {
            let resolved = crate::layout::resolve_target(
                shared,
                worktree.as_deref(),
                &caller,
                launch.as_deref(),
            );
            match resolved {
                Ok(resolved) => Response::TargetResolved {
                    worktree: resolved.worktree,
                    cwd: resolved.cwd,
                    layout_rev: resolved.layout_rev,
                },
                Err(e) => Response::Error(e),
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use chasm_model::{Item, ItemBody, ItemId, ItemStatus, ScopeId};

    use super::*;

    fn reply(id: &str, len: usize) -> Item {
        Item {
            id: ItemId::user(id),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: 0,
            body: ItemBody::AssistantText {
                text: "a".repeat(len),
                resume_at: None,
            },
        }
    }

    fn text(item: &Item) -> &str {
        match &item.body {
            ItemBody::AssistantText { text, .. } => text,
            other => panic!("{other:?}"),
        }
    }

    /// A reply too long for a row but inside the budget is listed whole;
    /// the page ends before the item that would overflow it, and one over
    /// the budget alone is cut and says so.
    #[test]
    fn a_page_keeps_whole_items_that_fit_and_marks_one_that_does_not() {
        let whole = 1 << 20;
        let page = fit_page(
            vec![
                (ItemSeq(0), reply("a", whole)),
                (ItemSeq(1), reply("b", whole)),
            ],
            whole + 1000,
        );
        assert_eq!(page.len(), 1);
        assert_eq!(text(&page[0].1).len(), whole);

        let page = fit_page(vec![(ItemSeq(0), reply("a", 2 << 20))], 1 << 20);
        let shown = text(&page[0].1);
        assert!(shown.len() < 1 << 20 && shown.ends_with("bytes of this text not shown]"));
    }

    /// Saturating both ordinary fetch pools and the ordinary `ctl` pool must
    /// never starve `Status`, `ShutdownEpoch` validation, or `Shutdown`.
    #[test]
    fn lifecycle_and_shutdown_progress_under_fetch_and_ctl_saturation() {
        use chasm_core::ipc::IpcStream;
        use std::io::BufReader;
        use std::sync::{Barrier, mpsc};

        use chasm_protocol::queue::Limits;
        use chasm_protocol::wire;

        let (_home, _end, daemon) = crate::test_daemon::start("ctl-sat");
        let shared = daemon.shared().clone();

        // Occupy every worker of `fetches` (6) and `ctl` (8) plus their queues.
        let fetch_workers = 6;
        let ctl_workers = 8;
        let entered = Arc::new(Barrier::new(fetch_workers + ctl_workers + 1));
        let release = Arc::new(Barrier::new(fetch_workers + ctl_workers + 1));
        for _ in 0..fetch_workers {
            let (e, r) = (entered.clone(), release.clone());
            shared
                .pools
                .fetches
                .try_submit(Box::new(move || {
                    e.wait();
                    r.wait();
                }))
                .unwrap();
        }
        for _ in 0..ctl_workers {
            let (e, r) = (entered.clone(), release.clone());
            shared
                .pools
                .ctl
                .try_submit(Box::new(move || {
                    e.wait();
                    r.wait();
                }))
                .unwrap();
        }
        entered.wait();
        // Fill the remaining `fetches` and `ctl` queues completely so both are full.
        while shared.pools.fetches.try_submit(Box::new(|| {})).is_ok() {}
        assert_eq!(
            shared.pools.fetches.try_submit(Box::new(|| {})),
            Err(crate::pool::SubmitError::Full)
        );
        while shared.pools.ctl.try_submit(Box::new(|| {})).is_ok() {}
        assert_eq!(
            shared.pools.ctl.try_submit(Box::new(|| {})),
            Err(crate::pool::SubmitError::Full)
        );

        let (stream, peer) = IpcStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut peer = BufReader::new(peer);
        let conn = Arc::new(Conn::new(stream, Limits::default()));
        let writer = conn.clone();
        thread::spawn(move || writer.run_writer());
        let (shutdown_tx, shutdown_rx) = mpsc::channel();

        // 1. An ordinary `ctl` request rejects immediately with an explicit error.
        spawn(
            shared.clone(),
            conn.clone(),
            FetchId(1),
            Request::ProjectRefresh,
            shutdown_tx.clone(),
        );
        match wire::read::<ServerMsg>(&mut peer).unwrap() {
            Some(ServerMsg::CtlResult {
                req: FetchId(1),
                response,
            }) => match *response {
                Response::Error(msg) => assert!(msg.contains("busy"), "{msg}"),
                other => panic!("expected overload error, got {other:?}"),
            },
            other => panic!("expected CtlResult, got {other:?}"),
        }

        // 2. `Status` runs on `ctl_lifecycle` and succeeds despite saturation.
        spawn(
            shared.clone(),
            conn.clone(),
            FetchId(2),
            Request::Status,
            shutdown_tx.clone(),
        );
        match wire::read::<ServerMsg>(&mut peer).unwrap() {
            Some(ServerMsg::CtlResult {
                req: FetchId(2),
                response,
            }) => assert!(matches!(*response, Response::Status(_))),
            other => panic!("expected Status response, got {other:?}"),
        }

        // 3. `StopRun` retains reserved headroom on `ctl_lifecycle` even if
        //    `Status` probes fill `ctl_lifecycle` up to its reserve limit.
        let life_workers = 4;
        let life_entered = Arc::new(Barrier::new(life_workers + 1));
        let life_release = Arc::new(Barrier::new(life_workers + 1));
        for _ in 0..life_workers {
            let (e, r) = (life_entered.clone(), life_release.clone());
            shared
                .pools
                .ctl_lifecycle
                .try_submit(Box::new(move || {
                    e.wait();
                    r.wait();
                }))
                .unwrap();
        }
        life_entered.wait();
        while shared
            .pools
            .ctl_lifecycle
            .try_submit_reserved(crate::pool::LIFECYCLE_STOP_RESERVE, Box::new(|| {}))
            .is_ok()
        {}
        // Another `Status` is now rejected as busy, while `StopRun` is still
        // admitted into the reserved headroom (verified once workers release).
        spawn(
            shared.clone(),
            conn.clone(),
            FetchId(3),
            Request::Status,
            shutdown_tx.clone(),
        );
        match wire::read::<ServerMsg>(&mut peer).unwrap() {
            Some(ServerMsg::CtlResult {
                req: FetchId(3),
                response,
            }) => match *response {
                Response::Error(msg) => assert!(msg.contains("busy"), "{msg}"),
                other => panic!("expected Status busy under reserve cap, got {other:?}"),
            },
            other => panic!("expected CtlResult, got {other:?}"),
        }
        spawn(
            shared.clone(),
            conn.clone(),
            FetchId(4),
            Request::StopRun {
                session_id: "missing".into(),
                run_id: "1".into(),
            },
            shutdown_tx.clone(),
        );
        life_release.wait();
        match wire::read::<ServerMsg>(&mut peer).unwrap() {
            Some(ServerMsg::CtlResult {
                req: FetchId(4),
                response,
            }) => match *response {
                Response::Error(msg) => {
                    assert!(!msg.contains("busy"), "StopRun was starved: {msg}")
                }
                Response::StopRequested(_) => {}
                other => panic!("unexpected StopRun response: {other:?}"),
            },
            other => panic!("expected StopRun result, got {other:?}"),
        }

        // 4. Mismatched `ShutdownEpoch` fails immediately without touching pools.
        spawn(
            shared.clone(),
            conn.clone(),
            FetchId(5),
            Request::ShutdownEpoch {
                epoch: shared.epoch + 99,
            },
            shutdown_tx.clone(),
        );
        match wire::read::<ServerMsg>(&mut peer).unwrap() {
            Some(ServerMsg::CtlResult {
                req: FetchId(5),
                response,
            }) => assert!(matches!(*response, Response::Error(_))),
            other => panic!("expected epoch mismatch error, got {other:?}"),
        }

        // 5. Matching `ShutdownEpoch` bypasses all pools, replies
        //    `ShuttingDown`, and signals shutdown.
        spawn(
            shared.clone(),
            conn.clone(),
            FetchId(6),
            Request::ShutdownEpoch {
                epoch: shared.epoch,
            },
            shutdown_tx,
        );
        match wire::read::<ServerMsg>(&mut peer).unwrap() {
            Some(ServerMsg::CtlResult {
                req: FetchId(6),
                response,
            }) => assert!(matches!(*response, Response::ShuttingDown)),
            other => panic!("expected ShuttingDown, got {other:?}"),
        }
        shutdown_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        release.wait();
    }

    /// A queued mutating `ctl` request must not execute if its caller's socket
    /// has already closed before a worker picks it up.
    #[test]
    fn queued_mutating_ctl_skips_when_caller_disconnects_before_start() {
        use chasm_core::ipc::IpcStream;
        use std::sync::{Barrier, mpsc};

        use chasm_protocol::queue::Limits;

        let (tmp, _end, daemon) = crate::test_daemon::start("ctl-disc");
        let shared = daemon.shared().clone();

        // Block all 8 `ctl` workers so the next request waits in the queue.
        let ctl_workers = 8;
        let entered = Arc::new(Barrier::new(ctl_workers + 1));
        let release = Arc::new(Barrier::new(ctl_workers + 1));
        for _ in 0..ctl_workers {
            let (e, r) = (entered.clone(), release.clone());
            shared
                .pools
                .ctl
                .try_submit(Box::new(move || {
                    e.wait();
                    r.wait();
                }))
                .unwrap();
        }
        entered.wait();

        let (stream, _peer) = IpcStream::pair().unwrap();
        let conn = Arc::new(Conn::new(stream, Limits::default()));
        let (shutdown_tx, _shutdown_rx) = mpsc::channel();
        let project_dir = tmp.path().join("should-not-be-created");

        spawn(
            shared.clone(),
            conn.clone(),
            FetchId(1),
            Request::ProjectNew {
                target: project_dir.to_string_lossy().into_owned(),
                root: None,
                init: false,
            },
            shutdown_tx,
        );

        // Caller disconnects while the request is still queued.
        conn.close();

        // Submit a sentinel job behind the queued request, then release workers.
        let (done_tx, done_rx) = mpsc::channel();
        shared
            .pools
            .ctl
            .try_submit(Box::new(move || {
                let _ = done_tx.send(());
            }))
            .unwrap();
        release.wait();
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        assert!(
            !project_dir.exists(),
            "queued ProjectNew executed despite caller disconnect before start"
        );
    }
}
