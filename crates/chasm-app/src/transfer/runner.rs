//! Effect executor for [`crate::transfer::machine`].
//!
//! Keeps blocking SSH bundle transfers (`upload_transfer_bundle` /
//! `download_transfer_bundle`) and local `.git/objects` sizing on GPUI's
//! background executor so the interactive command stream, local chats, and
//! approvals stay responsive throughout.
//!
//! **Re-entry invariant:** [`run_effects`] never calls `WeakEntity::update`
//! synchronously inside the caller's entity borrow. Immediate UI effects and
//! synchronous dispatch errors are returned directly to the caller to handle
//! with its own `&mut Context<V>`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chasm_client::ssh::{
    SshConfig, download_transfer_bundle_with_cancel, upload_transfer_bundle_with_cancel,
};
use chasm_model::{Attachment, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, FetchBody, FetchError, FetchReq, ProjectId, Rejection,
    TransferAction, TransferCreated, TransferFetch, TransferFetchBody, TransferId,
};
use gpui::{App, Context, Entity, WeakEntity};

use crate::hosts::{HostId, HostRegistry, ServerId};
use crate::remote_launch::RemoteLaunchCoordinator;
use crate::sheet::fetch_error;
use crate::transfer::failure::{Machines, recognised};
pub(crate) use crate::transfer::machine::RunnerReply;
use crate::transfer::machine::{
    ActionOutcome, ActionPurpose, Effect, TransferFailure, local_staging_bundle_path,
    new_project_root,
};
use crate::transfer::origin::TransferOriginStore;

/// Immediate UI effects returned by [`run_effects`] for the caller to emit
/// without re-entering its own GPUI borrow.
pub(crate) enum UiEffect {
    Reply(Box<RunnerReply>),
    Toast(String),
    Banner(String),
    LaunchSubmitted(chasm_protocol::LaunchRequestId),
    OpenRemoteProject {
        server_id: ServerId,
        worktree: chasm_protocol::WorktreeRef,
    },
    SeedFinishedForLaunch {
        worktree: chasm_protocol::WorktreeRef,
        context: Box<crate::transfer::machine::UseCurrentFilesContext>,
    },
    OpenLocalWorktree(chasm_protocol::WorktreeRef),
    Close,
}

#[derive(Clone, Copy)]
enum FetchKind {
    Preview,
    Pairings,
    Suggestions,
    CommonCommits,
}

impl FetchKind {
    fn of(query: &TransferFetch) -> Self {
        match query {
            TransferFetch::ListPairings { .. } => Self::Pairings,
            TransferFetch::SuggestPairings { .. } => Self::Suggestions,
            TransferFetch::CommonCommits { .. } => Self::CommonCommits,
            _ => Self::Preview,
        }
    }

    fn err(self, op_gen: u64, message: String) -> RunnerReply {
        match self {
            Self::Preview => RunnerReply::Preview {
                op_gen,
                result: Err(message),
            },
            Self::Pairings => RunnerReply::Pairings {
                op_gen,
                result: Err(message),
            },
            Self::Suggestions => RunnerReply::Suggestions {
                op_gen,
                result: Err(message),
            },
            Self::CommonCommits => RunnerReply::CommonCommits {
                op_gen,
                result: Err(message),
            },
        }
    }
}

/// Converts a daemon [`Rejection`] into user-facing text.
pub(crate) fn rejection_text(reason: &Rejection) -> String {
    match reason {
        Rejection::NotFound {} => "Not found on the target host.".to_owned(),
        Rejection::PayloadMismatch {} => {
            "Transfer request conflicted with an existing record.".to_owned()
        }
        Rejection::CreateProjectFailed { message, .. } => message.clone(),
        other => crate::actions::draft::describe(other),
    }
}

/// Classifies a daemon rejection message into a typed [`TransferFailure`],
/// isolating legacy preview-drift string matching at the runner boundary.
pub(crate) fn classify_rejection(reason: &Rejection) -> TransferFailure {
    let message = rejection_text(reason);
    if is_preview_changed_message(&message) {
        TransferFailure::PreviewChanged(message)
    } else {
        TransferFailure::Rejected(message)
    }
}

fn is_preview_changed_message(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("previewchanged")
        || lower.contains("changed since preview")
        || lower.contains("working tree changed")
        || lower.contains("head changed")
}

/// Generates a fresh, safe transfer ID matching daemon validation rules.
pub(crate) fn new_transfer_id() -> TransferId {
    TransferId(format!("tr-{}", chasm_client::new_action_id().0))
}

fn host_name(host: &HostId, cx: &App) -> String {
    match HostRegistry::try_global(cx) {
        Some(reg) if !host.is_local() => reg.read(cx).host_display_name(host).to_owned(),
        _ => crate::hosts::local_name_in_text().to_string(),
    }
}

/// Puts a plain sentence before why something failed on `on`, or on the way
/// between this machine and `server`.
fn explained(failure: TransferFailure, on: &HostId, server: &HostId, cx: &App) -> TransferFailure {
    failure.explained(&Machines {
        on: &host_name(on, cx),
        server: &host_name(server, cx),
    })
}

/// Why asking `host` something failed.
fn unanswered(host: &HostId, why: &FetchError, cx: &App) -> String {
    let name = host_name(host, cx);
    let said = fetch_error(why);
    let machines = Machines {
        on: &name,
        server: &name,
    };
    recognised(&said, &machines).unwrap_or(said)
}

/// Makes `prompt` the draft of the chat it was typed for.
pub(crate) fn keep_prompt(host: &HostId, session: SessionId, prompt: &str, cx: &mut App) {
    let handle = HostRegistry::try_global(cx)
        .and_then(|reg| reg.read(cx).entry(host).map(|e| e.handle().clone()));
    if let Some(handle) = handle {
        (handle.actions()).update(cx, |a, cx| a.edited(session, prompt, cx));
    }
}

/// What is attached to the draft of this machine's `session`.
pub(crate) fn attached(session: SessionId, cx: &App) -> Vec<Attachment> {
    let handle = HostRegistry::try_global(cx).map(|reg| reg.read(cx).local());
    (handle.as_ref())
        .and_then(|h| h.actions().read(cx).draft(session))
        .map(|d| d.attachments().to_vec())
        .unwrap_or_default()
}

fn host_hub(host: &HostId, cx: &App) -> Result<Entity<crate::sync::SyncHub>, String> {
    let reg =
        HostRegistry::try_global(cx).ok_or_else(|| "Host registry unavailable.".to_owned())?;
    let entry = reg
        .read(cx)
        .entry(host)
        .ok_or_else(|| "Target host is no longer registered.".to_owned())?;
    Ok(entry.handle().hub().clone())
}

fn remote_ssh_config(server_id: &ServerId, cx: &App) -> Result<SshConfig, String> {
    let reg =
        HostRegistry::try_global(cx).ok_or_else(|| "Host registry unavailable.".to_owned())?;
    let reg = reg.read(cx);
    let rec = reg
        .entry(&HostId::Remote(server_id.clone()))
        .and_then(|e| e.record())
        .ok_or_else(|| "Server is no longer registered.".to_owned())?;
    Ok(rec.ssh_config())
}

/// Dispatches a list of pure state-machine [`Effect`]s for `view`.
///
/// Returns immediate [`UiEffect`]s instead of re-entering `view.update(cx, ...)`.
pub(crate) fn run_effects<V: 'static>(
    effects: Vec<Effect>,
    local_data_dir: &Path,
    view: WeakEntity<V>,
    on_reply: fn(&mut V, RunnerReply, &mut Context<V>),
    cancel_flag: &Arc<AtomicBool>,
    cx: &mut Context<V>,
) -> Vec<UiEffect> {
    let mut immediate = Vec::new();
    for effect in effects {
        match effect {
            Effect::FetchLocal { op_gen, query } => {
                if let Some(reply) = dispatch_transfer_fetch(
                    HostId::Local,
                    op_gen,
                    query,
                    view.clone(),
                    on_reply,
                    cx,
                ) {
                    immediate.push(UiEffect::Reply(Box::new(reply)));
                }
            }
            Effect::FetchRemote {
                op_gen,
                server_id,
                query,
            } => {
                if let Some(reply) = dispatch_transfer_fetch(
                    HostId::Remote(server_id),
                    op_gen,
                    query,
                    view.clone(),
                    on_reply,
                    cx,
                ) {
                    immediate.push(UiEffect::Reply(Box::new(reply)));
                }
            }
            Effect::MeasureLocalRepoSize { op_gen, path } => {
                spawn_repo_size(path, op_gen, view.clone(), on_reply, cx);
            }
            // Without an answer the field stays as it is, for the user to
            // fill in; the server checks the destination again on copying.
            Effect::FetchRemoteRoot { op_gen, server_id } => {
                if let Ok(hub) = host_hub(&HostId::Remote(server_id), cx) {
                    let view = view.clone();
                    hub.update(cx, |h, _| {
                        h.fetch_then(FetchReq::HostInfo {}, view.clone(), move |v, _, res, cx| {
                            if let Ok(FetchBody::HostInfo { info }) = res {
                                let home = info.home;
                                on_reply(v, RunnerReply::RemoteHome { op_gen, home }, cx);
                            }
                        });
                        h.fetch_then(FetchReq::Repos {}, view, move |v, _, res, cx| {
                            if let Ok(FetchBody::Repos { repos, roots, .. }) = res {
                                let root = new_project_root(&repos, &roots);
                                on_reply(v, RunnerReply::RemoteRoot { op_gen, root }, cx);
                            }
                        });
                    });
                }
            }
            Effect::CheckRemoteDest {
                op_gen,
                server_id,
                path,
            } => {
                if let Ok(hub) = host_hub(&HostId::Remote(server_id), cx) {
                    let view = view.clone();
                    let req = FetchReq::ValidateCheckout { path: path.clone() };
                    hub.update(cx, |h, _| {
                        h.fetch_then(req, view, move |v, _, res, cx| {
                            if let Ok(FetchBody::ValidateCheckout { result: found }) = res {
                                let reply = RunnerReply::DestChecked {
                                    op_gen,
                                    path,
                                    found,
                                };
                                on_reply(v, reply, cx);
                            }
                        });
                    });
                }
            }
            Effect::FetchRemoteBranches {
                op_gen,
                server_id,
                project,
            } => {
                if let Some(reply) = dispatch_branches_fetch(
                    HostId::Remote(server_id),
                    op_gen,
                    project,
                    view.clone(),
                    on_reply,
                    cx,
                ) {
                    immediate.push(UiEffect::Reply(Box::new(reply)));
                }
            }
            Effect::FetchLocalBranches { op_gen, project } => {
                if let Some(reply) = dispatch_branches_fetch(
                    HostId::Local,
                    op_gen,
                    project,
                    view.clone(),
                    on_reply,
                    cx,
                ) {
                    immediate.push(UiEffect::Reply(Box::new(reply)));
                }
            }
            Effect::ListLocalCandidateCommits {
                op_gen,
                path,
                fallback_head,
            } => {
                spawn_candidate_commits(path, fallback_head, op_gen, view.clone(), on_reply, cx);
            }
            Effect::ActLocal {
                op_gen,
                purpose,
                action,
            } => {
                if let Some(reply) = dispatch_action(
                    HostId::Local,
                    op_gen,
                    purpose,
                    action,
                    view.clone(),
                    on_reply,
                    cx,
                ) {
                    immediate.push(UiEffect::Reply(Box::new(reply)));
                }
            }
            Effect::ActRemote {
                op_gen,
                server_id,
                purpose,
                action,
            } => {
                if let Some(reply) = dispatch_action(
                    HostId::Remote(server_id),
                    op_gen,
                    purpose,
                    action,
                    view.clone(),
                    on_reply,
                    cx,
                ) {
                    immediate.push(UiEffect::Reply(Box::new(reply)));
                }
            }
            Effect::UploadBundle {
                op_gen,
                server_id,
                transfer_id,
                expected_bytes,
                expected_sha256,
                max_bytes,
            } => {
                let server = HostId::Remote(server_id.clone());
                let ssh = match remote_ssh_config(&server_id, cx) {
                    Ok(cfg) => cfg,
                    Err(e) => {
                        let failure = TransferFailure::Transport(e);
                        immediate.push(UiEffect::Reply(Box::new(RunnerReply::BundleFinished {
                            op_gen,
                            result: Err(explained(failure, &server, &server, cx)),
                        })));
                        continue;
                    }
                };
                let bundle_path = local_staging_bundle_path(local_data_dir, &transfer_id);
                let tid = transfer_id.0;
                let cancel_io = cancel_flag.clone();
                spawn_bundle_io(
                    op_gen,
                    view.clone(),
                    on_reply,
                    cancel_flag.clone(),
                    (server.clone(), server),
                    cx,
                    move |on_progress| {
                        run_upload_bundle(
                            &ssh,
                            &tid,
                            &bundle_path,
                            expected_bytes,
                            &expected_sha256,
                            max_bytes,
                            cancel_io,
                            on_progress,
                        )
                    },
                );
            }
            Effect::DownloadBundle {
                op_gen,
                server_id,
                transfer_id,
                transfer_kind,
                max_bytes,
            } => {
                let server = HostId::Remote(server_id.clone());
                let ssh = match remote_ssh_config(&server_id, cx) {
                    Ok(cfg) => cfg,
                    Err(e) => {
                        let failure = TransferFailure::Transport(e);
                        immediate.push(UiEffect::Reply(Box::new(RunnerReply::BundleFinished {
                            op_gen,
                            result: Err(explained(failure, &server, &server, cx)),
                        })));
                        continue;
                    }
                };
                let dest_path = local_staging_bundle_path(local_data_dir, &transfer_id);
                let tid = transfer_id.0;
                let cancel_io = cancel_flag.clone();
                spawn_bundle_io(
                    op_gen,
                    view.clone(),
                    on_reply,
                    cancel_flag.clone(),
                    (HostId::Local, server),
                    cx,
                    move |on_progress| {
                        run_download_bundle(
                            &ssh,
                            &tid,
                            &transfer_kind,
                            &dest_path,
                            max_bytes,
                            cancel_io,
                            on_progress,
                        )
                    },
                );
            }
            Effect::SubmitRemoteLaunch {
                op_gen: _,
                server_id,
                launch,
                origin_host,
                origin_session,
                label,
                choice,
                origin,
            } => {
                let request_id = launch.request_id;
                let remote_host = HostId::Remote(server_id.clone());
                TransferOriginStore::update_if_present(cx, |store| {
                    store.record_pending_launch(request_id, &remote_host, origin);
                });
                let Some(coord) = RemoteLaunchCoordinator::try_global(cx) else {
                    immediate.push(UiEffect::Banner(
                        "Remote launch coordinator isn't available.".into(),
                    ));
                    continue;
                };
                // The draft is what is sent if this launch is tried again.
                if let Some(session) = origin_session {
                    keep_prompt(&origin_host, session, &launch.prompt, cx);
                }
                let submit_res = coord.update(cx, |c, cx| {
                    c.submit(
                        server_id,
                        *launch,
                        origin_session.map(|s| (origin_host, s)),
                        Some(label),
                        choice,
                        cx,
                    )
                });
                match submit_res {
                    Ok(req_id) => immediate.push(UiEffect::LaunchSubmitted(req_id)),
                    Err(err) => {
                        TransferOriginStore::update_if_present(cx, |store| {
                            store.drop_pending_launch(request_id);
                        });
                        immediate.push(UiEffect::Banner(err));
                    }
                }
            }
            Effect::RecordOrigin {
                host,
                worktree,
                origin,
            } => {
                TransferOriginStore::update_if_present(cx, |store| {
                    store.record(&host, &worktree, origin);
                });
            }
            Effect::CancelTransfer { host, transfer_id } => {
                cancel_flag.store(true, Ordering::Release);
                if let Ok(hub) = host_hub(&host, cx) {
                    hub.update(cx, |h, _| {
                        let _ = h.act(Action::Transfer {
                            action: Box::new(TransferAction::Cancel { transfer_id }),
                        });
                    });
                }
            }
            Effect::Toast(text) => immediate.push(UiEffect::Toast(text)),
            Effect::OpenRemoteProject {
                server_id,
                worktree,
            } => {
                immediate.push(UiEffect::OpenRemoteProject {
                    server_id,
                    worktree,
                });
            }
            Effect::SeedFinishedForLaunch { worktree, context } => {
                immediate.push(UiEffect::SeedFinishedForLaunch { worktree, context });
            }
            Effect::OpenLocalWorktree(wt) => immediate.push(UiEffect::OpenLocalWorktree(wt)),
            Effect::Close => immediate.push(UiEffect::Close),
        }
    }
    immediate
}

fn dispatch_transfer_fetch<V: 'static>(
    host: HostId,
    op_gen: u64,
    query: TransferFetch,
    view: WeakEntity<V>,
    on_reply: fn(&mut V, RunnerReply, &mut Context<V>),
    cx: &mut Context<V>,
) -> Option<RunnerReply> {
    let kind = FetchKind::of(&query);
    let hub = match host_hub(&host, cx) {
        Ok(h) => h,
        Err(err) => return Some(kind.err(op_gen, err)),
    };
    let req = FetchReq::Transfer {
        query: Box::new(query),
    };
    hub.update(cx, |h, _| {
        h.fetch_then(req, view, move |v, _, res, cx| {
            let reply = match res {
                Ok(FetchBody::Transfer { body }) => match *body {
                    TransferFetchBody::Preview { preview } => RunnerReply::Preview {
                        op_gen,
                        result: Ok(preview),
                    },
                    TransferFetchBody::Pairings { pairings } => RunnerReply::Pairings {
                        op_gen,
                        result: Ok(pairings),
                    },
                    TransferFetchBody::Suggestions {
                        suggestions,
                        ambiguous,
                    } => RunnerReply::Suggestions {
                        op_gen,
                        result: Ok((suggestions, ambiguous)),
                    },
                    TransferFetchBody::CommonCommits { oids } => RunnerReply::CommonCommits {
                        op_gen,
                        result: Ok(oids),
                    },
                    other => kind.err(op_gen, format!("Unexpected transfer response: {other:?}")),
                },
                Ok(other) => kind.err(op_gen, format!("Unexpected response: {other:?}")),
                Err(e) => kind.err(op_gen, unanswered(&host, &e, cx)),
            };
            on_reply(v, reply, cx);
        });
    });
    None
}

fn dispatch_branches_fetch<V: 'static>(
    host: HostId,
    op_gen: u64,
    project: ProjectId,
    view: WeakEntity<V>,
    on_reply: fn(&mut V, RunnerReply, &mut Context<V>),
    cx: &mut Context<V>,
) -> Option<RunnerReply> {
    let hub = match host_hub(&host, cx) {
        Ok(h) => h,
        Err(err) => {
            return Some(RunnerReply::Branches {
                op_gen,
                result: Err(err),
            });
        }
    };
    let req = FetchReq::Branches { project };
    hub.update(cx, |h, _| {
        h.fetch_then(req, view, move |v, _, res, cx| {
            let result = match res {
                Ok(FetchBody::Branches { branches }) => Ok(branches),
                Ok(other) => Err(format!("Unexpected branches response: {other:?}")),
                Err(e) => Err(unanswered(&host, &e, cx)),
            };
            on_reply(v, RunnerReply::Branches { op_gen, result }, cx);
        });
    });
    None
}

fn dispatch_action<V: 'static>(
    host: HostId,
    op_gen: u64,
    purpose: ActionPurpose,
    action: Action,
    view: WeakEntity<V>,
    on_reply: fn(&mut V, RunnerReply, &mut Context<V>),
    cx: &mut Context<V>,
) -> Option<RunnerReply> {
    let hub = match host_hub(&host, cx) {
        Ok(h) => h,
        Err(err) => {
            let failure = TransferFailure::Transport(err);
            return Some(RunnerReply::ActionCompleted {
                op_gen,
                purpose,
                result: Err(explained(failure, &host, &host, cx)),
            });
        }
    };
    hub.update(cx, |h, _| {
        h.act_then(action, view, move |v, _, res, cx| {
            let result = match res {
                ActResult::Done { created, .. } => match created {
                    Some(Created::Transfer { result }) => match *result {
                        TransferCreated::Pairing { pairing } => Ok(ActionOutcome::Pairing(pairing)),
                        TransferCreated::Prepared { record, manifest } => {
                            Ok(ActionOutcome::Prepared { record, manifest })
                        }
                        TransferCreated::Updated { record, .. } => {
                            Ok(ActionOutcome::Updated(record))
                        }
                        _ if purpose == ActionPurpose::Discard => Ok(ActionOutcome::Empty),
                        other => Err(TransferFailure::Transport(format!(
                            "Unexpected transfer result: {other:?}"
                        ))),
                    },
                    None if purpose == ActionPurpose::Discard => Ok(ActionOutcome::Empty),
                    other => Err(TransferFailure::Transport(format!(
                        "Unexpected action result: {other:?}"
                    ))),
                },
                ActResult::Rejected { reason } => Err(classify_rejection(&reason)),
            };
            let result = result.map_err(|failure| explained(failure, &host, &host, cx));
            on_reply(
                v,
                RunnerReply::ActionCompleted {
                    op_gen,
                    purpose,
                    result,
                },
                cx,
            );
        });
    });
    None
}

fn spawn_bundle_io<V: 'static>(
    op_gen: u64,
    view: WeakEntity<V>,
    on_reply: fn(&mut V, RunnerReply, &mut Context<V>),
    cancel: Arc<AtomicBool>,
    (on, server): (HostId, HostId),
    cx: &mut Context<V>,
    run: impl FnOnce(&mut dyn FnMut(u64)) -> Result<(), String> + Send + 'static,
) {
    let (tx, rx) = std::sync::mpsc::sync_channel::<u64>(4);
    let view_prog = view.clone();
    let work = cx.background_executor().spawn(async move {
        let mut emit = |bytes: u64| {
            let _ = tx.try_send(bytes);
        };
        run(&mut emit)
    });
    cx.spawn(async move |_, cx| {
        loop {
            while let Ok(bytes) = rx.try_recv() {
                if !cancel.load(Ordering::Acquire) {
                    let _ = view_prog.update(cx, |v, cx| {
                        on_reply(v, RunnerReply::BundleProgress { op_gen, bytes }, cx);
                    });
                }
            }
            if work.is_ready() {
                let result = work.await.map_err(TransferFailure::Transport);
                if !cancel.load(Ordering::Acquire) {
                    let _ = view.update(cx, |v, cx| {
                        let result = result.map_err(|e| explained(e, &on, &server, cx));
                        on_reply(v, RunnerReply::BundleFinished { op_gen, result }, cx);
                    });
                }
                break;
            }
            cx.background_executor()
                .timer(std::time::Duration::from_millis(80))
                .await;
        }
    })
    .detach();
}

/// Estimates a local Git repository's transfer size by summing `.git/objects`
/// on a background thread (accurate for committed-only initial seed copies,
/// where `TransferFetch::Preview` reports only working-tree diff bytes).
fn spawn_repo_size<V: 'static>(
    repo_root: PathBuf,
    op_gen: u64,
    view: WeakEntity<V>,
    on_reply: fn(&mut V, RunnerReply, &mut Context<V>),
    cx: &mut Context<V>,
) {
    let work = cx
        .background_executor()
        .spawn(async move { git_objects_size(&repo_root) });
    cx.spawn(async move |_, cx| {
        let bytes = work.await;
        let _ = view.update(cx, |v, cx| {
            on_reply(v, RunnerReply::RepoSize { op_gen, bytes }, cx);
        });
    })
    .detach();
}

fn git_objects_size(repo_root: &Path) -> u64 {
    let dot_git = repo_root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        return 0;
    };
    dir_size(&git_dir.join("objects"))
}

fn dir_size(path: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.is_dir() {
            total = total.saturating_add(dir_size(&entry.path()));
        }
    }
    total
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_upload_bundle(
    ssh: &SshConfig,
    transfer_id: &str,
    bundle_path: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
    max_bytes: u64,
    cancel: Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(u64),
) -> Result<(), String> {
    upload_transfer_bundle_with_cancel(
        ssh,
        transfer_id,
        bundle_path,
        expected_bytes,
        expected_sha256,
        max_bytes,
        Some(cancel),
        on_progress,
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

pub(crate) fn run_download_bundle(
    ssh: &SshConfig,
    transfer_id: &str,
    transfer_kind: &str,
    dest_path: &Path,
    max_bytes: u64,
    cancel: Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(u64),
) -> Result<(), String> {
    if let Some(parent) = dest_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    download_transfer_bundle_with_cancel(
        ssh,
        transfer_id,
        transfer_kind,
        dest_path,
        max_bytes,
        Some(cancel),
        on_progress,
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn spawn_candidate_commits<V: 'static>(
    repo_root: PathBuf,
    fallback_head: String,
    op_gen: u64,
    view: WeakEntity<V>,
    on_reply: fn(&mut V, RunnerReply, &mut Context<V>),
    cx: &mut Context<V>,
) {
    let work = cx
        .background_executor()
        .spawn(async move { list_local_candidate_commits(&repo_root, &fallback_head) });
    cx.spawn(async move |_, cx| {
        let candidates = work.await;
        let _ = view.update(cx, |v, cx| {
            on_reply(v, RunnerReply::CandidateCommits { op_gen, candidates }, cx);
        });
    })
    .detach();
}

pub(crate) fn list_local_candidate_commits(repo_root: &Path, fallback_head: &str) -> Vec<String> {
    const MAX_CANDIDATES: usize = 64;
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["log", "--format=%H", "-n"])
        .arg(MAX_CANDIDATES.to_string())
        .arg("HEAD")
        .output();
    if let Ok(output) = out
        && output.status.success()
    {
        let oids: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| {
                (l.len() == 40 || l.len() == 64) && l.bytes().all(|b| b.is_ascii_hexdigit())
            })
            .map(str::to_owned)
            .collect();
        if !oids.is_empty() {
            return oids;
        }
    }
    let fb = fallback_head.trim();
    if (fb.len() == 40 || fb.len() == 64) && fb.bytes().all(|b| b.is_ascii_hexdigit()) {
        vec![fb.to_owned()]
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_client::ssh::SshTransport;

    #[test]
    fn cancel_flag_propagates_to_upload_and_download() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("tx.bundle");
        std::fs::write(&bundle, b"bundle-bytes").unwrap();
        let cfg = SshConfig::new(
            SshTransport::Command {
                program: PathBuf::from("nonexistent-ssh-should-not-run"),
                args: Vec::new(),
                env: Vec::new(),
            },
            "test-ch",
        )
        .with_pinned_store_id("store-1");
        let cancel = Arc::new(AtomicBool::new(true));

        let up = run_upload_bundle(
            &cfg,
            "tx-cancel",
            &bundle,
            12,
            &"a".repeat(64),
            1024,
            cancel.clone(),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(up.to_ascii_lowercase().contains("cancel"), "got: {up}");

        let dl_dest = tmp.path().join("sub").join("out.bundle");
        let dl = run_download_bundle(
            &cfg,
            "tx-cancel",
            "returns",
            &dl_dest,
            1024,
            cancel,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(dl.to_ascii_lowercase().contains("cancel"), "got: {dl}");
    }

    #[test]
    fn classify_rejection_maps_preview_drift_strings_at_runner_boundary() {
        for msg in [
            "PreviewChanged: working tree changed since preview",
            "source files changed since preview",
            "Working tree changed",
            "HEAD changed during prepare",
        ] {
            assert_eq!(
                classify_rejection(&Rejection::Internal {
                    message: msg.to_owned(),
                }),
                TransferFailure::PreviewChanged(msg.to_owned())
            );
        }
        assert_eq!(
            classify_rejection(&Rejection::NotFound {}),
            TransferFailure::Rejected("Not found on the target host.".to_owned())
        );
    }

    #[test]
    fn a_rejection_is_told_in_words() {
        assert_eq!(
            rejection_text(&Rejection::DaemonFailed {}),
            "chasmd hit errors and needs a restart: `chasm ctl restart`"
        );
    }
}
