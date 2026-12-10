//! Answers `chasm ctl` requests ([`crate::ctl`]) arriving as
//! [`ClientMsg::Ctl`](chasm_protocol::ClientMsg::Ctl). Each runs on its own
//! thread, as some wait on a run or an actor, and answers with a
//! `CtlResult` on its connection.

use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use chasm_model::reducer::ItemSeq;
use chasm_model::{RawJson, SessionId};
use chasm_protocol::{FetchId, ServerMsg};

use super::global::GlobalMsg;
use super::out::Conn;
use crate::ctl::{Request, Response, TimelinePage};
use crate::{Shared, launch, live, now_ms, resume, stop};

/// Items in one `Timeline` page.
const TIMELINE_PAGE: usize = 500;
/// How long a `Shutdown` answer may take to reach `chasm ctl`.
const DRAIN: Duration = Duration::from_secs(2);

pub fn spawn(
    shared: Arc<Shared>,
    conn: Arc<Conn>,
    req: FetchId,
    request: RawJson,
    shutdown: Sender<()>,
) {
    thread::spawn(move || {
        let response = match serde_json::from_str::<Request>(request.0.get()) {
            Ok(request) => answer(&shared, request),
            Err(e) => Response::Error(format!("not a request this chasmd knows: {e}")),
        };
        let stop = matches!(response, Response::ShuttingDown);
        let response = serde_json::value::to_raw_value(&response).unwrap_or_else(|e| {
            serde_json::value::to_raw_value(&Response::Error(format!(
                "cannot encode the response: {e}"
            )))
            .expect("a string encodes")
        });
        let response = RawJson(response);
        conn.push_global(ServerMsg::CtlResult { req, response });
        if stop {
            conn.close_when_drained();
            conn.wait_closed(DRAIN);
            let _ = shutdown.send(());
        }
    });
}

fn answer(shared: &Arc<Shared>, request: Request) -> Response {
    match request {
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
        Request::IdleStop { .. } | Request::AutoContinue { .. } | Request::Heartbeats { .. }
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
        Request::AutoContinue { now_ms } => {
            match crate::auto_continue::pass(shared, now_ms.unwrap_or_else(crate::now_ms)) {
                Ok(continued) => Response::AutoContinued(continued),
                Err(e) => Response::Error(e),
            }
        }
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
                items: items.into_iter().map(|(seq, item)| (seq.0, item)).collect(),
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
        Request::ProjectAdd { path } => {
            // Through the catalog thread, so its rows and those of other
            // loads reach the global actor in the order git was read.
            let (done, loaded) = std::sync::mpsc::channel();
            shared.load(super::catalog::Load::opened(path, done));
            let loaded = loaded
                .recv()
                .unwrap_or_else(|_| Err("the project catalog has stopped".into()));
            match loaded {
                Ok((row, worktrees)) => Response::ProjectAdded {
                    project_id: row.id.0.clone(),
                    kind: crate::folder::kind_text(row.kind).into(),
                    name: row.name.clone(),
                    root: row.root.clone(),
                    worktrees: worktrees.iter().map(|w| w.path.clone()).collect(),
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
