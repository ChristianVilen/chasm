//! Durable, idempotent remote agent launch coordinator (Plan D.2).
//!
//! One [`RemoteLaunchCoordinator`] lives beside [`HostRegistry`] (shared across
//! windows, independent of individual `ChatView` lifetimes) so switching tabs
//! or closing the originating draft never drops launch confirmation or
//! reconnect recovery.
//!
//! Guarantees:
//! - A [`LaunchRequestId`] is persisted in `servers.json` **before**
//!   `Action::LaunchRemote` is dispatched.
//! - A disconnect before confirmation marks only that launch `Uncertain` with
//!   `Reconnect and check`, keeping local chats and other hosts completely
//!   independent and writable.
//! - Reconnect (including across desktop restarts) queries
//!   `FetchReq::LaunchStatus` with the persisted `request_id` against the
//!   pinned `(store_id, channel)`.
//! - `LaunchStatus::Missing` is never treated as refusal or cancellation.
//! - `Action::CancelLaunch` respects first-durable-decision-wins from the
//!   server: if the server already accepted, the coordinator settles to that
//!   single accepted session instead of canceling or duplicating the prompt.

use std::collections::{BTreeMap, HashMap, HashSet};

use chasm_model::{ActionId, Attachment, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, FetchBody, FetchError, FetchId, FetchReq, LaunchRequestId,
    LaunchStatus, LeftWorktree, ProjectId, Rejection, RemoteLaunch, SessionStatus,
    TransferPreviewToken, WorktreeRef,
};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, EventEmitter, Global, Subscription};

use serde::{Deserialize, Serialize};

use crate::hosts::{
    FailedLaunch, HostChange, HostHandle, HostId, HostRegistry, PendingLaunch, ServerId,
};
use crate::remote_files::{self, Upload};
use crate::sidebar::now_ms;

/// Where the user chose to run a draft on a server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchChoice {
    /// The server's project.
    pub project: ProjectId,
    /// The project's name, as the composer shows it.
    pub project_name: String,
    pub place: LaunchPlace,
}

/// The checkout a launch starts its agent in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LaunchPlace {
    /// Open an existing checkout/worktree on the destination host.
    Existing {
        path: String,
        branch: Option<String>,
    },
    /// Create a fresh linked worktree on the destination host.
    NewWorktree {
        start: Option<String>,
        base: Option<String>,
        name: Option<String>,
    },
    /// A new worktree there with the files of the draft's own.
    CurrentFiles(CurrentFiles),
}

/// What the user chose when sending a worktree's files to a server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentFiles {
    /// The files as the user last saw them listed.
    pub token: TransferPreviewToken,
    pub branch: String,
    pub trust_setup: bool,
}

/// User-facing lifecycle state of one remote launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteLaunchPhase {
    /// The files attached to the prompt are on their way to the server,
    /// which hasn't heard of the launch yet.
    Attaching,
    /// Setting up the worktree and submitting the task.
    Starting,
    /// Querying the original `request_id` on the pinned server.
    Checking,
    /// Connection dropped before confirmation; check original `request_id`.
    Uncertain { reason: String },
    /// Server durably stored the prompt and can dispatch independently.
    Accepted {
        session: SessionId,
        prompt: ActionId,
        worktree: WorktreeRef,
        branch: Option<String>,
    },
    /// Server observed a running turn for the accepted session.
    Running {
        session: SessionId,
        worktree: WorktreeRef,
        branch: Option<String>,
    },
    /// Server reported a setup step with an uncertain outcome (for example an
    /// interrupted hook). Non-terminal: stays persisted so the user can
    /// inspect or durably cancel it without silently rerunning the hook.
    SetupUncertain { reason: String },
    /// Preflight, provider, or setup failure before acceptance; draft kept.
    NeedsSetup { reason: String },
    /// Server recorded a terminal cancellation tombstone; draft kept.
    Canceled,
}

impl RemoteLaunchPhase {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Accepted { .. } | Self::Running { .. } | Self::NeedsSetup { .. } | Self::Canceled
        )
    }

    /// Whether it ended without an agent, so that it can be tried again.
    pub fn failed(&self) -> bool {
        matches!(self, Self::NeedsSetup { .. } | Self::Canceled)
    }

    pub fn is_in_flight(&self) -> bool {
        matches!(
            self,
            Self::Attaching
                | Self::Starting
                | Self::Checking
                | Self::Uncertain { .. }
                | Self::SetupUncertain { .. }
        )
    }

    pub fn session(&self) -> Option<SessionId> {
        match self {
            Self::Accepted { session, .. } | Self::Running { session, .. } => Some(*session),
            _ => None,
        }
    }

    /// Brief status copy matching the remote launch spec.
    pub fn label(&self, host_name: &str) -> String {
        match self {
            Self::Attaching => format!("Sending attachments to {host_name}"),
            Self::Starting => format!("Starting on {host_name}"),
            Self::Checking => "Checking launch…".to_owned(),
            Self::Uncertain { .. } => "Checking launch…".to_owned(),
            Self::Accepted { .. } => format!("Accepted by {host_name}"),
            Self::Running { .. } => format!("Running on {host_name}"),
            Self::SetupUncertain { .. } => format!("Stopped on {host_name}"),
            Self::NeedsSetup { .. } => format!("Didn't start on {host_name}"),
            Self::Canceled => "Canceled".to_owned(),
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Uncertain { reason }
            | Self::SetupUncertain { reason }
            | Self::NeedsSetup { reason } => Some(reason.as_str()),
            _ => None,
        }
    }

    /// Shared theme color token for this launch phase.
    pub fn tone(&self) -> gpui::Rgba {
        match self {
            Self::Running { .. } => crate::style::run(),
            Self::Accepted { .. } => crate::style::accent(),
            Self::Uncertain { .. } | Self::SetupUncertain { .. } | Self::NeedsSetup { .. } => {
                crate::style::wait()
            }
            Self::Attaching | Self::Starting | Self::Checking => crate::style::muted(),
            Self::Canceled => crate::style::faint(),
        }
    }
}

/// How long a launch goes on before the sidebar shows a card of it.
const CARD_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// One tracked remote launch owned by [`RemoteLaunchCoordinator`].
#[derive(Clone, Debug)]
pub struct TrackedLaunch {
    pub server_id: ServerId,
    pub host_name: String,
    pub request_id: LaunchRequestId,
    pub branch: Option<String>,
    pub label: Option<String>,
    pub origin_host: Option<HostId>,
    pub origin_session: Option<SessionId>,
    pub cancel_requested: bool,
    pub phase: RemoteLaunchPhase,
    pub pinned_store_id: String,
    pub channel: String,
    pub choice: Option<LaunchChoice>,
    /// The worktree it left on the server, having stopped without an agent.
    pub left: Option<LeftWorktree>,
    /// Set while it is [`RemoteLaunchPhase::Attaching`].
    unsent: Option<Unsent>,
    /// What its agent is asked first, once it is sent by this process.
    asked: Option<(String, Vec<Attachment>)>,
    /// The user dismissed its card in the sidebar.
    dismissed: bool,
    /// It was sent less than [`CARD_DELAY`] ago.
    fresh: bool,
    action_id: Option<ActionId>,
    in_flight_check: Option<FetchId>,
    /// True after disconnect, cold restore, or readiness transition until a
    /// `FetchReq::LaunchStatus` probe is dispatched. Prevents spamming status
    /// RPCs on every hub event while a launch is `Missing`.
    needs_reconcile: bool,
    generation: u64,
}

/// What the server hasn't heard of yet.
#[derive(Clone, Debug)]
struct Unsent {
    /// The attached files on their way there.
    uploads: Vec<Upload>,
    /// What to keep of the launch once it goes or fails.
    pending: PendingLaunch,
}

impl TrackedLaunch {
    /// The attached file on its way that takes long, and how far it is.
    pub fn sending(&self) -> Option<String> {
        let uploads = &self.unsent.as_ref()?.uploads;
        (uploads.iter().map(Upload::shown))
            .find_map(|a| Some((a.percent.filter(|p| *p < 100)?, a.file.label())))
            .map(|(percent, name)| format!("{name} {percent}%"))
    }
}

/// Events emitted by [`RemoteLaunchCoordinator`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchEvent {
    Updated(LaunchRequestId),
    /// A launch reached `Accepted` with a concrete session on `server_id`.
    /// Listeners must preserve focus if the user moved away from `origin`.
    Settled {
        server_id: ServerId,
        request_id: LaunchRequestId,
        session: SessionId,
        worktree: WorktreeRef,
        origin_host: Option<HostId>,
        origin_session: Option<SessionId>,
    },
}

impl EventEmitter<LaunchEvent> for RemoteLaunchCoordinator {}

struct GlobalLaunchCoordinator(Entity<RemoteLaunchCoordinator>);

impl Global for GlobalLaunchCoordinator {}

/// Outcome passed to [`RemoteLaunchCoordinator::settle`] when a launch reaches
/// a terminal server decision.
enum LaunchOutcome {
    Accepted {
        session: SessionId,
        prompt: ActionId,
        worktree: WorktreeRef,
        branch: Option<String>,
    },
    Refused {
        reason: String,
        left: Option<LeftWorktree>,
    },
    Canceled {
        left: Option<LeftWorktree>,
    },
}

/// Coordinates durable remote agent launches and reconnect recovery across all
/// registered servers.
pub struct RemoteLaunchCoordinator {
    registry: Entity<HostRegistry>,
    launches: HashMap<LaunchRequestId, TrackedLaunch>,
    polls: HashMap<LaunchRequestId, gpui::Task<()>>,
    next_gen: u64,
    rev: u64,
    _registry_sub: Subscription,
    hub_subs: BTreeMap<ServerId, Subscription>,
}

impl RemoteLaunchCoordinator {
    /// Creates and installs the global [`RemoteLaunchCoordinator`], restoring
    /// all unresolved `pending_launches` from [`HostRegistry`].
    pub fn init(registry: Entity<HostRegistry>, cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|cx| Self::new(registry, cx));
        cx.set_global(GlobalLaunchCoordinator(entity.clone()));
        entity
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalLaunchCoordinator>()
            .map(|g| g.0.clone())
    }

    fn new(registry: Entity<HostRegistry>, cx: &mut Context<Self>) -> Self {
        let registry_sub = cx.subscribe(&registry, Self::on_host_change);
        let mut this = Self {
            registry,
            launches: HashMap::new(),
            polls: HashMap::new(),
            next_gen: 1,
            rev: 0,
            _registry_sub: registry_sub,
            hub_subs: BTreeMap::new(),
        };
        this.restore_all_from_registry(cx);
        this
    }

    /// Monotonic revision bumped whenever tracked launches or their phases
    /// change, allowing sidebar caches to invalidate on phase transitions even
    /// when the pending count is unchanged.
    pub fn revision(&self) -> u64 {
        self.rev
    }

    fn bump_rev(&mut self) {
        self.rev = self.rev.wrapping_add(1);
    }

    fn bump_gen(&mut self) -> u64 {
        let g = self.next_gen;
        self.next_gen = self.next_gen.wrapping_add(1);
        g
    }

    pub fn get(&self, id: LaunchRequestId) -> Option<&TrackedLaunch> {
        self.launches.get(&id)
    }

    /// The launches of `server` with a card in the sidebar: the active,
    /// uncertain and recently settled ones, without those the user
    /// dismissed. One that goes as it should gets its card only once it
    /// takes [`CARD_DELAY`]: most are over sooner, and the card would flash.
    pub fn launches_for(&self, server: &ServerId) -> Vec<&TrackedLaunch> {
        let well = |l: &TrackedLaunch| l.phase.detail().is_none() && !l.phase.failed();
        self.launches
            .values()
            .filter(|l| &l.server_id == server && !l.dismissed && !(l.fresh && well(l)))
            .collect()
    }

    /// Returns the latest launch originating from `(origin_host, origin_session)`.
    pub fn for_origin(
        &self,
        origin_host: &HostId,
        origin_session: SessionId,
    ) -> Option<&TrackedLaunch> {
        self.launches
            .values()
            .filter(|l| {
                l.origin_host.as_ref() == Some(origin_host)
                    && l.origin_session == Some(origin_session)
            })
            .max_by_key(|l| l.generation)
    }

    /// Takes a terminal launch off the sidebar once the user acknowledged
    /// it. A failed one stays with its draft, whose Send tries it again.
    pub fn dismiss(&mut self, request_id: LaunchRequestId, cx: &mut Context<Self>) {
        let Some(launch) = self.launches.get_mut(&request_id) else {
            return;
        };
        if !launch.phase.is_terminal() {
            return;
        }
        if launch.phase.failed() && launch.origin_session.is_some() {
            launch.dismissed = true;
        } else {
            self.launches.remove(&request_id);
        }
        self.bump_rev();
        cx.emit(LaunchEvent::Updated(request_id));
        cx.notify();
    }

    /// Drops the failed launches of a draft, which goes elsewhere now.
    pub fn forget_failed(&mut self, host: &HostId, session: SessionId, cx: &mut Context<Self>) {
        let failed: Vec<_> = (self.launches.values())
            .filter(|l| {
                l.phase.failed()
                    && l.origin_host.as_ref() == Some(host)
                    && l.origin_session == Some(session)
            })
            .map(|l| (l.server_id.clone(), l.request_id))
            .collect();
        for (server_id, request_id) in failed {
            self.launches.remove(&request_id);
            if let Err(err) = self.registry.update(cx, |reg, cx| {
                reg.forget_failed_launch(&server_id, request_id, cx)
            }) {
                eprintln!("chasm-app: forget a failed launch: {err}");
            }
            self.bump_rev();
            cx.emit(LaunchEvent::Updated(request_id));
            cx.notify();
        }
    }

    /// True if a remote launch from `(origin_host, origin_session)` has
    /// already been durably accepted, so the originating draft must not
    /// accidentally resubmit the same prompt.
    pub fn origin_settled(&self, origin_host: &HostId, origin_session: SessionId) -> bool {
        self.for_origin(origin_host, origin_session)
            .is_some_and(|l| {
                matches!(
                    l.phase,
                    RemoteLaunchPhase::Accepted { .. } | RemoteLaunchPhase::Running { .. }
                )
            })
    }

    fn ensure_hub_sub(
        &mut self,
        server_id: &ServerId,
        handle: &HostHandle,
        cx: &mut Context<Self>,
    ) {
        if self.hub_subs.contains_key(server_id) {
            return;
        }
        let sid = server_id.clone();
        let hub = handle.hub().clone();
        let sub = cx.observe(&hub, move |this, hub, cx| {
            this.on_hub_observed(&sid, &hub, cx);
        });
        self.hub_subs.insert(server_id.clone(), sub);
    }

    fn discard_pending_action(
        &mut self,
        server_id: &ServerId,
        request_id: LaunchRequestId,
        cx: &mut Context<Self>,
    ) {
        let Some(action_id) = self
            .launches
            .get_mut(&request_id)
            .and_then(|e| e.action_id.take())
        else {
            return;
        };
        if let Some(hub) = self
            .registry
            .read(cx)
            .entry(&HostId::Remote(server_id.clone()))
            .map(|e| e.handle().hub().clone())
        {
            hub.update(cx, |hub, _| {
                hub.discard(action_id);
            });
        }
    }

    fn schedule_repoll(
        &mut self,
        server_id: ServerId,
        request_id: LaunchRequestId,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            let _ = this.update(cx, |coord, cx| {
                let still_active = coord.launches.get(&request_id).is_some_and(|e| {
                    e.generation == generation
                        && matches!(e.phase, RemoteLaunchPhase::Starting)
                        && e.in_flight_check.is_none()
                });
                if still_active {
                    coord.check_status(&server_id, request_id, cx);
                }
            });
        });
        if let Some(entry) = self.launches.get(&request_id)
            && entry.generation == generation
        {
            self.polls.insert(request_id, task);
        }
    }

    /// Restores every persisted `PendingLaunch` from `HostRegistry` (e.g. on
    /// cold desktop restart) and probes any server that is already ready.
    pub fn restore_all_from_registry(&mut self, cx: &mut Context<Self>) {
        struct RestoreSnapshot {
            server_id: ServerId,
            host_name: String,
            store_id: String,
            channel: String,
            handle: HostHandle,
            ready: bool,
            pending: Vec<PendingLaunch>,
            failed: Vec<FailedLaunch>,
        }
        let snapshots: Vec<RestoreSnapshot> = {
            let reg = self.registry.read(cx);
            reg.remotes()
                .filter_map(|(id, entry)| {
                    let rec = entry.record()?;
                    let ready = entry.status(cx).is_ready();
                    Some(RestoreSnapshot {
                        server_id: id.clone(),
                        host_name: rec.display_name.clone(),
                        store_id: rec.store_id.clone(),
                        channel: rec.channel.clone(),
                        handle: entry.handle(),
                        ready,
                        pending: rec.pending_launches.clone(),
                        failed: rec.failed_launches.clone(),
                    })
                })
                .collect()
        };
        for snap in snapshots {
            let RestoreSnapshot {
                server_id,
                host_name,
                store_id,
                channel,
                handle,
                ready,
                pending,
                failed,
            } = snap;
            self.ensure_hub_sub(&server_id, &handle, cx);
            for FailedLaunch {
                launch,
                reason,
                left,
            } in failed
            {
                if self.launches.contains_key(&launch.request_id) {
                    continue;
                }
                self.launches.insert(
                    launch.request_id,
                    TrackedLaunch {
                        server_id: server_id.clone(),
                        host_name: host_name.clone(),
                        request_id: launch.request_id,
                        branch: launch.branch,
                        label: launch.label,
                        origin_host: launch.origin_host,
                        origin_session: launch.origin_session,
                        cancel_requested: launch.cancel_requested,
                        phase: match reason {
                            Some(reason) => RemoteLaunchPhase::NeedsSetup { reason },
                            None => RemoteLaunchPhase::Canceled,
                        },
                        pinned_store_id: store_id.clone(),
                        channel: channel.clone(),
                        choice: launch.choice,
                        left,
                        unsent: None,
                        asked: None,
                        dismissed: true,
                        fresh: false,
                        action_id: None,
                        in_flight_check: None,
                        needs_reconcile: false,
                        // A launch still on its way counts before it.
                        generation: 0,
                    },
                );
                self.bump_rev();
            }
            for item in pending {
                if self.launches.contains_key(&item.request_id) {
                    continue;
                }
                let phase = RemoteLaunchPhase::Uncertain {
                    reason: format!("Reconnect to {host_name} to check this launch."),
                };
                let generation = self.bump_gen();
                self.launches.insert(
                    item.request_id,
                    TrackedLaunch {
                        server_id: server_id.clone(),
                        host_name: host_name.clone(),
                        request_id: item.request_id,
                        branch: item.branch,
                        label: item.label,
                        origin_host: item.origin_host,
                        origin_session: item.origin_session,
                        cancel_requested: item.cancel_requested,
                        phase,
                        pinned_store_id: store_id.clone(),
                        channel: channel.clone(),
                        choice: item.choice,
                        left: None,
                        unsent: None,
                        asked: None,
                        dismissed: false,
                        fresh: false,
                        action_id: None,
                        in_flight_check: None,
                        needs_reconcile: true,
                        generation,
                    },
                );
                self.bump_rev();
                if ready {
                    self.reconcile_one(&server_id, item.request_id, cx);
                }
            }
        }
    }

    /// Sends `launch` to `server_id`, after the files attached to it if it
    /// comes from this machine, which has them. Files dropped into its text
    /// go along as attached ones do.
    pub fn submit(
        &mut self,
        server_id: ServerId,
        mut launch: RemoteLaunch,
        origin: Option<(HostId, SessionId)>,
        label: Option<String>,
        choice: Option<LaunchChoice>,
        cx: &mut Context<Self>,
    ) -> Result<LaunchRequestId, String> {
        if let Some((HostId::Local, session)) = &origin {
            let local = self.registry.read(cx).local();
            let dropped = local.actions().read(cx).dropped(*session);
            let (prompt, files) =
                crate::chat::attachments::attach_mentioned(&launch.prompt, dropped)
                    .map_err(|e| crate::chat::launch::sentence(&e))?;
            launch.prompt = prompt;
            launch.attachments.extend(files);
        }
        let (handle, host_name) = self.can_launch(&server_id, &launch, cx)?;
        let request_id = launch.request_id;
        let from_here = origin.as_ref().is_some_and(|(host, _)| host.is_local());
        let uploads: Vec<_> = match from_here {
            true => launch
                .attachments
                .iter()
                .cloned()
                .map(Upload::new)
                .collect(),
            false => Vec::new(),
        };
        let pending = pending(&launch, origin, label, choice);
        if uploads.is_empty() {
            self.start(server_id, host_name, handle, launch, pending, cx)?;
            return Ok(request_id);
        }
        let phase = RemoteLaunchPhase::Attaching;
        self.track(&server_id, host_name, &launch, &pending, phase, cx);
        if let Some(entry) = self.launches.get_mut(&request_id) {
            entry.unsent = Some(Unsent {
                uploads: uploads.clone(),
                pending,
            });
        }
        let sending = remote_files::upload_to(&HostId::Remote(server_id.clone()), uploads, cx);
        let task = cx.spawn(async move |this, cx| {
            let look = |cx: &mut AsyncApp| {
                let _ = this.update(cx, |_, cx| cx.notify());
            };
            let sent = remote_files::with_progress(sending, cx, look).await;
            let _ = this.update(cx, |this, cx| {
                this.attached(server_id, launch, sent, cx);
            });
        });
        self.polls.insert(request_id, task);
        Ok(request_id)
    }

    /// Starts `launch` with its files as the server has them, or says why
    /// they didn't get there.
    fn attached(
        &mut self,
        server_id: ServerId,
        mut launch: RemoteLaunch,
        sent: Vec<Result<Attachment, String>>,
        cx: &mut Context<Self>,
    ) {
        // Canceled meanwhile, or its server is gone.
        let Some(unsent) =
            (self.launches.get_mut(&launch.request_id)).and_then(|l| l.unsent.take())
        else {
            return;
        };
        let pending = unsent.pending;
        let started = sent.into_iter().collect::<Result<_, _>>().and_then(|sent| {
            launch.attachments = sent;
            let (handle, host_name) = self.can_launch(&server_id, &launch, cx)?;
            self.start(
                server_id.clone(),
                host_name,
                handle,
                launch,
                pending.clone(),
                cx,
            )
        });
        if let Err(reason) = started {
            let reason = crate::chat::launch::sentence(&reason);
            let outcome = LaunchOutcome::Refused { reason, left: None };
            self.end_unsent(&server_id, pending, outcome, cx);
        }
    }

    /// Ends a launch the server never heard of, keeping what was chosen for
    /// it as for one that failed there.
    fn end_unsent(
        &mut self,
        server_id: &ServerId,
        pending: PendingLaunch,
        outcome: LaunchOutcome,
        cx: &mut Context<Self>,
    ) {
        let request_id = pending.request_id;
        let origin = pending.origin_host.clone().zip(pending.origin_session);
        let recorded = self.registry.update(cx, |reg, cx| {
            reg.record_pending_launch(server_id, pending, cx)
        });
        if let Err(err) = recorded {
            eprintln!("chasm-app: keep a launch that wasn't sent: {err}");
        }
        if let Some((host, session)) = origin {
            self.forget_failed(&host, session, cx);
        }
        self.settle(request_id, outcome, cx);
        self.bump_rev();
        cx.emit(LaunchEvent::Updated(request_id));
        cx.notify();
    }

    /// The server's handle and name, if `launch` can go there now.
    fn can_launch(
        &self,
        server_id: &ServerId,
        launch: &RemoteLaunch,
        cx: &App,
    ) -> Result<(HostHandle, String), String> {
        let (handle, host_name, can_act) = {
            let reg = self.registry.read(cx);
            let Some(entry) = reg.entry(&HostId::Remote(server_id.clone())) else {
                return Err(format!("Unknown server {server_id}"));
            };
            let Some(rec) = entry.record() else {
                return Err(format!("Missing registration for server {server_id}"));
            };
            if rec.explicitly_disconnected {
                return Err(format!(
                    "{} is disconnected. Reconnect first.",
                    rec.display_name
                ));
            }
            if entry.handle().is_revoked() {
                return Err(format!("{} is no longer connected.", rec.display_name));
            }
            let hub = entry.handle().hub().read(cx);
            if let Some(mismatch) = hub.state().identity_mismatch() {
                return Err(format!("Server identity changed: {mismatch}"));
            }
            if rec.store_id.is_empty() || rec.channel.is_empty() {
                return Err(format!(
                    "{} is missing a pinned identity.",
                    rec.display_name
                ));
            }
            if launch.store_id != rec.store_id || launch.channel != rec.channel {
                return Err(format!(
                    "Launch target identity does not match pinned server {}.",
                    rec.display_name
                ));
            }
            (
                entry.handle(),
                rec.display_name.clone(),
                hub.state().can_act(),
            )
        };
        if !can_act {
            return Err(format!("{host_name} isn't connected right now."));
        }
        Ok((handle, host_name))
    }

    /// Persists `launch.request_id` in `servers.json` **before** dispatching
    /// `Action::LaunchRemote` to the pinned remote host.
    fn start(
        &mut self,
        server_id: ServerId,
        host_name: String,
        handle: HostHandle,
        launch: RemoteLaunch,
        pending: PendingLaunch,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let origin = pending.origin_host.clone().zip(pending.origin_session);
        // Persist BEFORE dispatch so a crash or drop right after sending always
        // has the logical request_id on disk for recovery.
        self.registry.update(cx, |reg, cx| {
            reg.record_pending_launch(&server_id, pending.clone(), cx)
        })?;
        if let Some((host, session)) = origin {
            self.forget_failed(&host, session, cx);
        }

        self.ensure_hub_sub(&server_id, &handle, cx);
        let phase = RemoteLaunchPhase::Starting;
        let generation = self.track(&server_id, host_name, &launch, &pending, phase, cx);
        self.dispatch_launch(launch.request_id, handle, launch, generation, cx);
        Ok(())
    }

    /// Tracks `launch` in `phase` from now on. Returns its generation.
    fn track(
        &mut self,
        server_id: &ServerId,
        host_name: String,
        launch: &RemoteLaunch,
        pending: &PendingLaunch,
        phase: RemoteLaunchPhase,
        cx: &mut Context<Self>,
    ) -> u64 {
        let request_id = launch.request_id;
        let generation = self.bump_gen();
        self.launches.insert(
            request_id,
            TrackedLaunch {
                server_id: server_id.clone(),
                host_name,
                request_id,
                branch: pending.branch.clone(),
                label: pending.label.clone(),
                origin_host: pending.origin_host.clone(),
                origin_session: pending.origin_session,
                cancel_requested: false,
                phase,
                pinned_store_id: launch.store_id.clone(),
                channel: launch.channel.clone(),
                choice: pending.choice.clone(),
                left: None,
                unsent: None,
                asked: None,
                dismissed: false,
                fresh: true,
                action_id: None,
                in_flight_check: None,
                needs_reconcile: false,
                generation,
            },
        );
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CARD_DELAY).await;
            let _ = this.update(cx, |coord, cx| {
                if let Some(launch) =
                    (coord.launches.get_mut(&request_id)).filter(|l| l.generation == generation)
                {
                    launch.fresh = false;
                    coord.bump_rev();
                    cx.notify();
                }
            });
        })
        .detach();
        self.bump_rev();
        cx.emit(LaunchEvent::Updated(request_id));
        cx.notify();
        generation
    }

    fn dispatch_launch(
        &mut self,
        request_id: LaunchRequestId,
        handle: HostHandle,
        launch: RemoteLaunch,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(entry) = self.launches.get_mut(&request_id) {
            entry.asked = Some((launch.prompt.clone(), launch.attachments.clone()));
        }
        let me = cx.weak_entity();
        let hub = handle.hub().clone();
        let action_id = hub.update(cx, |hub, _| {
            hub.act_then(
                Action::LaunchRemote {
                    launch: Box::new(launch),
                },
                me,
                move |this, _, result, cx| {
                    this.on_launch_reply(request_id, generation, result, cx);
                },
            )
        });
        if let Some(entry) = self.launches.get_mut(&request_id)
            && entry.generation == generation
        {
            entry.action_id = Some(action_id);
        }
    }

    fn on_launch_reply(
        &mut self,
        request_id: LaunchRequestId,
        generation: u64,
        result: ActResult,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.launches.get(&request_id) else {
            return;
        };
        if entry.generation != generation || entry.phase.is_terminal() {
            return;
        }
        match result {
            ActResult::Done {
                created:
                    Some(Created::Launch {
                        request_id: reply_id,
                        status,
                    }),
                ..
            } if reply_id == request_id => {
                self.apply_status(request_id, *status, cx);
            }
            ActResult::Done { .. } => {
                // Unexpected empty Done reply: query authoritative status.
                let server_id = entry.server_id.clone();
                self.check_status(&server_id, request_id, cx);
            }
            ActResult::Rejected { reason } => {
                let server_id = entry.server_id.clone();
                let msg = describe_rejection(&reason);
                match reason {
                    // Transient or in-progress rejections must NEVER remove the
                    // persisted launch ID; query authoritative status instead.
                    Rejection::InProgress {} => {
                        self.check_status(&server_id, request_id, cx);
                    }
                    Rejection::Internal { .. } | Rejection::NotReady { .. } => {
                        if let Some(entry) = self.launches.get_mut(&request_id) {
                            entry.in_flight_check = None;
                            entry.needs_reconcile = true;
                            entry.phase = RemoteLaunchPhase::Uncertain { reason: msg };
                        }
                        self.bump_rev();
                        cx.emit(LaunchEvent::Updated(request_id));
                        cx.notify();
                    }
                    _ => {
                        self.settle(
                            request_id,
                            LaunchOutcome::Refused {
                                reason: msg,
                                left: None,
                            },
                            cx,
                        );
                        self.bump_rev();
                        cx.emit(LaunchEvent::Updated(request_id));
                        cx.notify();
                    }
                }
            }
        }
    }

    /// Requests durable cancellation of `request_id`. Respects
    /// first-durable-decision-wins: if the server already accepted, settles to
    /// that accepted session instead of canceling.
    pub fn cancel(
        &mut self,
        server_id: &ServerId,
        request_id: LaunchRequestId,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.launches.get(&request_id) else {
            return;
        };
        if &entry.server_id != server_id || entry.phase.is_terminal() {
            return;
        }
        if let Some(unsent) = entry.unsent.clone() {
            unsent.uploads.iter().for_each(Upload::cancel);
            let outcome = LaunchOutcome::Canceled { left: None };
            return self.end_unsent(server_id, unsent.pending, outcome, cx);
        }
        // Persist cancel intent before relying on it for recovery; discard any
        // queued LaunchRemote so reconnect cannot replay it ahead of CancelLaunch.
        if let Err(err) = self.registry.update(cx, |reg, cx| {
            reg.mark_pending_launch_cancel(server_id, request_id, cx)
        }) {
            if let Some(entry) = self.launches.get_mut(&request_id) {
                entry.phase = RemoteLaunchPhase::Uncertain {
                    reason: format!("Couldn't persist cancel request: {err}"),
                };
            }
            cx.emit(LaunchEvent::Updated(request_id));
            self.bump_rev();
            cx.notify();
            return;
        }
        self.discard_pending_action(server_id, request_id, cx);
        if let Some(entry) = self.launches.get_mut(&request_id) {
            entry.cancel_requested = true;
        }
        self.polls.remove(&request_id);
        self.dispatch_cancel_if_ready(server_id, request_id, cx);
        self.bump_rev();
        cx.emit(LaunchEvent::Updated(request_id));
        cx.notify();
    }

    fn dispatch_cancel_if_ready(
        &mut self,
        server_id: &ServerId,
        request_id: LaunchRequestId,
        cx: &mut Context<Self>,
    ) {
        let Some(info) = self.verified_ready_handle(server_id, request_id, cx) else {
            return;
        };
        let (handle, store_id, channel, generation) = info;
        let me = cx.weak_entity();
        let hub = handle.hub().clone();
        hub.update(cx, |hub, _| {
            hub.act_then(
                Action::CancelLaunch {
                    store_id,
                    channel,
                    request_id,
                },
                me,
                move |this, _, result, cx| {
                    this.on_cancel_reply(request_id, generation, result, cx);
                },
            )
        });
    }

    fn on_cancel_reply(
        &mut self,
        request_id: LaunchRequestId,
        generation: u64,
        result: ActResult,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.launches.get(&request_id) else {
            return;
        };
        if entry.generation != generation || entry.phase.is_terminal() {
            return;
        }
        match result {
            ActResult::Done {
                created:
                    Some(Created::Launch {
                        request_id: reply_id,
                        status,
                    }),
                ..
            } if reply_id == request_id => {
                self.apply_status(request_id, *status, cx);
            }
            ActResult::Rejected { reason } => {
                // A failed cancel says nothing terminal about the launch; keep
                // it recoverable so an authoritative Accepted can still settle.
                if let Some(entry) = self.launches.get_mut(&request_id) {
                    entry.needs_reconcile = false;
                    entry.phase = RemoteLaunchPhase::Uncertain {
                        reason: format!("Couldn't cancel launch: {}", describe_rejection(&reason)),
                    };
                }
                self.bump_rev();
                cx.emit(LaunchEvent::Updated(request_id));
                cx.notify();
            }
            _ => {
                let server_id = entry.server_id.clone();
                self.check_status(&server_id, request_id, cx);
            }
        }
    }

    /// Reconnects `server_id` if offline and checks the original `request_id`
    /// on the verified store.
    pub fn reconnect_and_check(
        &mut self,
        server_id: &ServerId,
        request_id: LaunchRequestId,
        cx: &mut Context<Self>,
    ) {
        let is_ready = self
            .registry
            .read(cx)
            .entry(&HostId::Remote(server_id.clone()))
            .is_some_and(|e| e.status(cx).is_ready());
        if !is_ready {
            if let Err(err) = self
                .registry
                .update(cx, |reg, cx| reg.reconnect_remote(server_id, cx))
            {
                if let Some(entry) = self.launches.get_mut(&request_id) {
                    entry.phase = RemoteLaunchPhase::Uncertain { reason: err };
                    self.bump_rev();
                    cx.emit(LaunchEvent::Updated(request_id));
                    cx.notify();
                }
                return;
            }
            if let Some(entry) = self.launches.get_mut(&request_id)
                && entry.phase.is_in_flight()
            {
                entry.needs_reconcile = true;
                entry.phase = RemoteLaunchPhase::Uncertain {
                    reason: format!("Reconnecting to {}…", entry.host_name),
                };
                self.bump_rev();
                cx.emit(LaunchEvent::Updated(request_id));
                cx.notify();
            }
            return;
        }
        if let Some(entry) = self.launches.get_mut(&request_id) {
            entry.needs_reconcile = true;
        }
        self.reconcile_one(server_id, request_id, cx);
    }

    fn reconcile_one(
        &mut self,
        server_id: &ServerId,
        request_id: LaunchRequestId,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.launches.get(&request_id) else {
            return;
        };
        // The server doesn't know it yet.
        if entry.phase == RemoteLaunchPhase::Attaching {
            return;
        }
        let cancel_requested = entry.cancel_requested;
        if cancel_requested {
            self.dispatch_cancel_if_ready(server_id, request_id, cx);
            return;
        }
        self.check_status(server_id, request_id, cx);
    }

    fn check_status(
        &mut self,
        server_id: &ServerId,
        request_id: LaunchRequestId,
        cx: &mut Context<Self>,
    ) {
        let Some((handle, _, _, generation)) =
            self.verified_ready_handle(server_id, request_id, cx)
        else {
            return;
        };
        if self
            .launches
            .get(&request_id)
            .is_some_and(|e| e.in_flight_check.is_some())
        {
            return;
        }
        let me = cx.weak_entity();
        let hub = handle.hub().clone();
        let fetch_id = hub.update(cx, |hub, _| {
            hub.fetch_then(
                FetchReq::LaunchStatus { request_id },
                me,
                move |this, id, body, cx| {
                    this.on_status_reply(request_id, generation, id, body, cx);
                },
            )
        });
        if let Some(entry) = self.launches.get_mut(&request_id)
            && entry.generation == generation
        {
            entry.in_flight_check = Some(fetch_id);
            entry.needs_reconcile = false;
            entry.phase = RemoteLaunchPhase::Checking;
        }
        self.bump_rev();
        cx.emit(LaunchEvent::Updated(request_id));
        cx.notify();
    }

    fn on_status_reply(
        &mut self,
        request_id: LaunchRequestId,
        generation: u64,
        fetch_id: FetchId,
        body: Result<FetchBody, FetchError>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.launches.get_mut(&request_id) else {
            return;
        };
        if entry.generation != generation || entry.in_flight_check != Some(fetch_id) {
            return;
        }
        entry.in_flight_check = None;
        if entry.phase.is_terminal() {
            return;
        }
        match body {
            Ok(FetchBody::LaunchStatus {
                request_id: reply_id,
                status,
            }) if reply_id == request_id => {
                self.apply_status(request_id, status, cx);
            }
            Ok(_) => {
                let host_name = entry.host_name.clone();
                entry.phase = RemoteLaunchPhase::Uncertain {
                    reason: format!("Unexpected status reply from {host_name}."),
                };
                self.bump_rev();
                cx.emit(LaunchEvent::Updated(request_id));
                cx.notify();
            }
            Err(err) => {
                let host_name = entry.host_name.clone();
                entry.phase = RemoteLaunchPhase::Uncertain {
                    reason: format!("Couldn't check launch on {host_name}: {err:?}"),
                };
                self.bump_rev();
                cx.emit(LaunchEvent::Updated(request_id));
                cx.notify();
            }
        }
    }

    fn settle(
        &mut self,
        request_id: LaunchRequestId,
        outcome: LaunchOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(existing) = self.launches.get(&request_id) else {
            return;
        };
        if existing.phase.is_terminal() {
            return;
        }
        let server_id = existing.server_id.clone();
        let host_name = existing.host_name.clone();
        let origin_host = existing.origin_host.clone();
        let origin_session = existing.origin_session;

        let persist_err = match &outcome {
            LaunchOutcome::Accepted { .. } => self.resolve_persisted(&server_id, request_id, cx),
            LaunchOutcome::Refused { reason, left } => {
                let (reason, left) = (Some(reason.clone()), left.clone());
                self.registry.update(cx, |reg, cx| {
                    reg.fail_pending_launch(&server_id, request_id, reason, left, cx)
                })
            }
            LaunchOutcome::Canceled { left } => {
                let left = left.clone();
                self.registry.update(cx, |reg, cx| {
                    reg.fail_pending_launch(&server_id, request_id, None, left, cx)
                })
            }
        }
        .err();
        self.polls.remove(&request_id);
        let settled_event = match outcome {
            LaunchOutcome::Accepted {
                session,
                prompt,
                worktree,
                branch,
            } => {
                let asked =
                    (self.launches.get_mut(&request_id)).and_then(|entry| entry.asked.take());
                let host = HostId::Remote(server_id.clone());
                if let Some(asked) = asked
                    && let Some(handle) = self.registry.read(cx).entry(&host).map(|e| e.handle())
                {
                    (handle.actions())
                        .update(cx, |a, cx| a.launched_here(session, prompt, asked, cx));
                }
                if let Some(entry) = self.launches.get_mut(&request_id) {
                    entry.in_flight_check = None;
                    entry.needs_reconcile = false;
                    if branch.is_some() {
                        entry.branch = branch.clone();
                    }
                    entry.phase = match persist_err {
                        Some(err) => RemoteLaunchPhase::Uncertain {
                            reason: format!(
                                "Accepted by {host_name}, but couldn't update servers.json: {err}"
                            ),
                        },
                        None => RemoteLaunchPhase::Accepted {
                            session,
                            prompt,
                            worktree: worktree.clone(),
                            branch,
                        },
                    };
                }
                self.refresh_running_state(&server_id, request_id, cx);
                if let (Some(host), Some(session)) = (&origin_host, origin_session) {
                    self.forget_failed(host, session, cx);
                }
                Some(LaunchEvent::Settled {
                    server_id,
                    request_id,
                    session,
                    worktree,
                    origin_host,
                    origin_session,
                })
            }
            LaunchOutcome::Refused { reason, left } => {
                if let Some(entry) = self.launches.get_mut(&request_id) {
                    entry.left = left;
                    entry.in_flight_check = None;
                    entry.needs_reconcile = false;
                    entry.phase = match persist_err {
                        Some(err) => RemoteLaunchPhase::Uncertain {
                            reason: format!("{reason} (couldn't update servers.json: {err})"),
                        },
                        None => RemoteLaunchPhase::NeedsSetup { reason },
                    };
                }
                None
            }
            LaunchOutcome::Canceled { left } => {
                if let Some(entry) = self.launches.get_mut(&request_id) {
                    entry.left = left;
                    entry.in_flight_check = None;
                    entry.needs_reconcile = false;
                    entry.phase = match persist_err {
                        Some(err) => RemoteLaunchPhase::Uncertain {
                            reason: format!("Canceled, but couldn't update servers.json: {err}"),
                        },
                        None => RemoteLaunchPhase::Canceled,
                    };
                }
                None
            }
        };
        if let Some(event) = settled_event {
            cx.emit(event);
        }
    }

    fn apply_status(
        &mut self,
        request_id: LaunchRequestId,
        status: LaunchStatus,
        cx: &mut Context<Self>,
    ) {
        let Some(existing) = self.launches.get(&request_id) else {
            return;
        };
        if existing.phase.is_terminal() {
            return;
        }
        let server_id = existing.server_id.clone();
        let host_name = existing.host_name.clone();
        let cancel_requested = existing.cancel_requested;
        let generation = existing.generation;
        match status {
            LaunchStatus::Missing {} => {
                // Missing is never terminal on its own because a delayed
                // submission may still be in flight. Leave needs_reconcile=false
                // so unrelated hub events do not spam FetchReq::LaunchStatus.
                if cancel_requested {
                    self.dispatch_cancel_if_ready(&server_id, request_id, cx);
                } else if let Some(entry) = self.launches.get_mut(&request_id) {
                    entry.needs_reconcile = false;
                    entry.phase = RemoteLaunchPhase::Uncertain {
                        reason: format!(
                            "{host_name} has not recorded this launch yet. Reconnect and check, or cancel to keep the draft."
                        ),
                    };
                }
            }
            LaunchStatus::Preparing { branch, .. } => {
                if cancel_requested {
                    self.dispatch_cancel_if_ready(&server_id, request_id, cx);
                } else {
                    if let Some(entry) = self.launches.get_mut(&request_id) {
                        if branch.is_some() {
                            entry.branch = branch;
                        }
                        entry.phase = RemoteLaunchPhase::Starting;
                    }
                    self.schedule_repoll(server_id, request_id, generation, cx);
                }
            }
            LaunchStatus::SettingUp {
                worktree,
                branch,
                step,
            } => {
                let uncertain_hook = step.as_deref().is_some_and(|s| s.contains(":uncertain"));
                if let Some(entry) = self.launches.get_mut(&request_id) {
                    if uncertain_hook {
                        entry.left = worktree.map(|worktree| LeftWorktree {
                            worktree,
                            branch: branch.clone(),
                        });
                    }
                    if branch.is_some() {
                        entry.branch = branch;
                    }
                    if uncertain_hook {
                        entry.needs_reconcile = false;
                        // Keep non-terminal and persisted so the user can inspect
                        // or durably cancel without hiding recovery controls.
                        entry.phase = RemoteLaunchPhase::SetupUncertain {
                            reason: format!(
                                "Setup on {host_name} didn't finish. Cancel, then send again."
                            ),
                        };
                    } else {
                        entry.phase = RemoteLaunchPhase::Starting;
                    }
                }
                if uncertain_hook {
                    self.polls.remove(&request_id);
                } else {
                    if cancel_requested {
                        self.dispatch_cancel_if_ready(&server_id, request_id, cx);
                    } else {
                        self.schedule_repoll(server_id, request_id, generation, cx);
                    }
                }
            }
            LaunchStatus::Accepted {
                session,
                prompt,
                worktree,
                branch,
            } => {
                self.settle(
                    request_id,
                    LaunchOutcome::Accepted {
                        session,
                        prompt,
                        worktree,
                        branch,
                    },
                    cx,
                );
            }
            LaunchStatus::Refused { reason, left } => {
                self.settle(request_id, LaunchOutcome::Refused { reason, left }, cx);
            }
            LaunchStatus::Canceled { left } => {
                self.settle(request_id, LaunchOutcome::Canceled { left }, cx);
            }
        }
        self.bump_rev();
        cx.emit(LaunchEvent::Updated(request_id));
        cx.notify();
    }

    fn resolve_persisted(
        &self,
        server_id: &ServerId,
        request_id: LaunchRequestId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.registry.update(cx, |reg, cx| {
            reg.resolve_pending_launch(server_id, request_id, cx)
        })
    }

    fn refresh_running_state(
        &mut self,
        server_id: &ServerId,
        request_id: LaunchRequestId,
        cx: &App,
    ) {
        let Some(entry) = self.launches.get(&request_id) else {
            return;
        };
        let RemoteLaunchPhase::Accepted {
            session,
            worktree,
            branch,
            ..
        } = entry.phase.clone()
        else {
            return;
        };
        // Borrow Index directly without cloning the whole HashMap.
        let running = self
            .registry
            .read(cx)
            .entry(&HostId::Remote(server_id.clone()))
            .is_some_and(|e| {
                let hub = e.handle().hub().read(cx);
                hub.index().is_some_and(|rows| {
                    matches!(
                        rows.get(&chasm_protocol::Key::Session { id: session }),
                        Some(chasm_protocol::Row::Session(s))
                            if matches!(s.status, SessionStatus::Working {})
                    )
                })
            });
        if running && let Some(entry) = self.launches.get_mut(&request_id) {
            entry.phase = RemoteLaunchPhase::Running {
                session,
                worktree,
                branch,
            };
        }
    }

    fn verified_ready_handle(
        &self,
        server_id: &ServerId,
        request_id: LaunchRequestId,
        cx: &App,
    ) -> Option<(HostHandle, String, String, u64)> {
        let entry = self.launches.get(&request_id)?;
        if &entry.server_id != server_id {
            return None;
        }
        let reg = self.registry.read(cx);
        let host_entry = reg.entry(&HostId::Remote(server_id.clone()))?;
        let rec = host_entry.record()?;
        if rec.explicitly_disconnected
            || host_entry.handle().is_revoked()
            || rec.store_id != entry.pinned_store_id
            || rec.channel != entry.channel
        {
            return None;
        }
        let hub = host_entry.handle().hub().read(cx);
        if hub.state().identity_mismatch().is_some() || !hub.state().can_act() {
            return None;
        }
        Some((
            host_entry.handle(),
            entry.pinned_store_id.clone(),
            entry.channel.clone(),
            entry.generation,
        ))
    }

    fn on_hub_observed(
        &mut self,
        server_id: &ServerId,
        hub: &Entity<crate::sync::SyncHub>,
        cx: &mut Context<Self>,
    ) {
        let (connected, explicit, mismatch) = {
            let state = hub.read(cx).state();
            (
                state.connected() && state.daemon_ready(),
                state.explicitly_disconnected(),
                state.identity_mismatch().is_some(),
            )
        };
        let mut changed = false;
        let ids: Vec<LaunchRequestId> = self
            .launches
            .values()
            .filter(|l| &l.server_id == server_id)
            .map(|l| l.request_id)
            .collect();
        if !connected || explicit || mismatch {
            for id in ids {
                let should_drop = self.launches.get(&id).is_some_and(|entry| {
                    matches!(
                        entry.phase,
                        RemoteLaunchPhase::Starting | RemoteLaunchPhase::Checking
                    )
                });
                if should_drop {
                    // Discard pending client action so reconnect queries
                    // LaunchStatus instead of silently replaying LaunchRemote.
                    self.discard_pending_action(server_id, id, cx);
                    if let Some(entry) = self.launches.get_mut(&id) {
                        let reason = if mismatch {
                            format!(
                                "{} identity changed before confirmation. Re-pair carefully.",
                                entry.host_name
                            )
                        } else {
                            format!(
                                "Connection to {} dropped before confirmation. Reconnect to check the original request.",
                                entry.host_name
                            )
                        };
                        entry.in_flight_check = None;
                        entry.needs_reconcile = true;
                        entry.phase = RemoteLaunchPhase::Uncertain { reason };
                        cx.emit(LaunchEvent::Updated(id));
                        changed = true;
                    }
                    self.polls.remove(&id);
                }
            }
        } else {
            for id in ids {
                let needs_reconcile = self.launches.get(&id).is_some_and(|l| {
                    l.needs_reconcile && l.in_flight_check.is_none() && l.phase.is_in_flight()
                });
                if needs_reconcile {
                    self.reconcile_one(server_id, id, cx);
                    changed = true;
                    continue;
                }
                let before = self.launches.get(&id).map(|l| l.phase.clone());
                self.refresh_running_state(server_id, id, cx);
                let after = self.launches.get(&id).map(|l| l.phase.clone());
                if before != after {
                    cx.emit(LaunchEvent::Updated(id));
                    changed = true;
                }
            }
        }
        if changed {
            self.bump_rev();
            cx.notify();
        }
    }

    fn on_host_change(
        &mut self,
        _: Entity<HostRegistry>,
        event: &HostChange,
        cx: &mut Context<Self>,
    ) {
        match event {
            HostChange::Added(HostId::Remote(server_id))
            | HostChange::Replaced(HostId::Remote(server_id)) => {
                self.hub_subs.remove(server_id);
                // When a server is re-paired, invalidate ALL launches (including
                // accepted/terminal ones) whose pinned `(store_id, channel)` no
                // longer matches the new host identity so an Open click can
                // never collide with a session on the new store. Also drop
                // in-flight launches removed from `pending_launches`.
                if matches!(event, HostChange::Replaced(_)) {
                    let (new_identity, live_ids): (
                        Option<(String, String)>,
                        HashSet<LaunchRequestId>,
                    ) = self
                        .registry
                        .read(cx)
                        .entry(&HostId::Remote(server_id.clone()))
                        .and_then(|e| e.record())
                        .map(|r| {
                            (
                                Some((r.store_id.clone(), r.channel.clone())),
                                r.pending_launches.iter().map(|p| p.request_id).collect(),
                            )
                        })
                        .unwrap_or((None, HashSet::new()));
                    let mut dropped = Vec::new();
                    self.launches.retain(|id, l| {
                        if &l.server_id != server_id {
                            return true;
                        }
                        let identity_mismatch = match &new_identity {
                            Some((store_id, channel)) => {
                                l.pinned_store_id != *store_id || l.channel != *channel
                            }
                            None => true,
                        };
                        let abandoned_in_flight = l.phase.is_in_flight() && !live_ids.contains(id);
                        if identity_mismatch || abandoned_in_flight {
                            dropped.push(*id);
                            false
                        } else {
                            true
                        }
                    });
                    for id in &dropped {
                        self.polls.remove(id);
                    }
                    if !dropped.is_empty() {
                        crate::transfer::TransferOriginStore::update_if_present(cx, |store| {
                            for id in &dropped {
                                store.drop_pending_launch(*id);
                            }
                        });
                        for id in dropped {
                            cx.emit(LaunchEvent::Updated(id));
                        }
                    }
                }
                self.restore_all_from_registry(cx);
                self.bump_rev();
                cx.notify();
            }
            HostChange::Removed(HostId::Remote(server_id)) => {
                self.hub_subs.remove(server_id);
                let mut dropped = Vec::new();
                self.launches.retain(|id, l| {
                    if &l.server_id == server_id {
                        dropped.push(*id);
                        false
                    } else {
                        true
                    }
                });
                for id in &dropped {
                    self.polls.remove(id);
                }
                if !dropped.is_empty() {
                    crate::transfer::TransferOriginStore::update_if_present(cx, |store| {
                        for id in &dropped {
                            store.drop_pending_launch(*id);
                        }
                    });
                    for id in dropped {
                        cx.emit(LaunchEvent::Updated(id));
                    }
                }
                self.bump_rev();
                cx.notify();
            }
            HostChange::Reconnected {
                host: HostId::Remote(server_id),
                ..
            } => {
                let ids: Vec<LaunchRequestId> = self
                    .launches
                    .values()
                    .filter(|l| &l.server_id == server_id && l.phase.is_in_flight())
                    .map(|l| l.request_id)
                    .collect();
                for id in ids {
                    self.reconcile_one(server_id, id, cx);
                }
            }
            _ => {}
        }
    }
}

/// What is kept of `launch` until the server has decided on it.
fn pending(
    launch: &RemoteLaunch,
    origin: Option<(HostId, SessionId)>,
    label: Option<String>,
    choice: Option<LaunchChoice>,
) -> PendingLaunch {
    let (origin_host, origin_session) = origin.unzip();
    PendingLaunch {
        request_id: launch.request_id,
        project: launch.project.0.clone(),
        branch: match &launch.target {
            chasm_protocol::LaunchTarget::NewWorktree { name, base, .. } => {
                name.clone().or_else(|| base.clone())
            }
            chasm_protocol::LaunchTarget::Existing { path } => Some(path.clone()),
        },
        created_at_ms: now_ms(),
        label,
        origin_host,
        origin_session,
        cancel_requested: false,
        choice,
    }
}

fn describe_rejection(reason: &Rejection) -> String {
    match reason {
        Rejection::WrongStore {} => {
            "Server identity did not match the pinned store. Reconnect aborted.".to_owned()
        }
        Rejection::PayloadMismatch {} => {
            "Launch request payload changed for an existing request ID.".to_owned()
        }
        other => crate::actions::draft::describe(other),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::hosts::ServerRecord;
    use chasm_client::{ConnState, Event};
    use chasm_model::InstanceId;
    use chasm_protocol::{DaemonPhase, FetchBody};

    fn daemon_ready_events(store_id: &str) -> Vec<Event> {
        vec![
            Event::Welcome {
                instance: InstanceId(chasm_client::new_action_id().0),
                build_id: chasm_build::BUILD_ID.to_owned(),
                build_seq: chasm_build::BUILD_SEQ,
                projection_epoch: 1,
                phase: DaemonPhase::Ready {},
                store_id: store_id.to_owned(),
            },
            Event::State(ConnState::Ready),
            Event::DaemonReady,
        ]
    }

    pub(crate) fn make_payload(
        request_id: LaunchRequestId,
        store_id: &str,
        channel: &str,
    ) -> RemoteLaunch {
        RemoteLaunch {
            request_id,
            store_id: store_id.into(),
            channel: channel.into(),
            digest: None,
            project: ProjectId("proj-1".into()),
            target: chasm_protocol::LaunchTarget::NewWorktree {
                start: None,
                base: Some("main".into()),
                name: Some("fix-csv".into()),
            },
            agent: chasm_protocol::LaunchAgent {
                harness: chasm_model::Harness::Claude,
                profile: None,
                model: None,
                effort: None,
                mode: None,
                approvals: Some(chasm_model::ApprovalMode::Ask),
                tier: None,
                confirm_tier: false,
            },
            prompt: "Fix CSV imports".into(),
            attachments: Vec::new(),
            snapshot: None,
            trust_setup: false,
        }
    }

    pub(crate) fn bring_ready(
        reg: &Entity<HostRegistry>,
        host: &HostId,
        store_id: &str,
        cx: &mut gpui::TestAppContext,
    ) {
        let hub = reg.read_with(cx, |r, _| r.entry(host).unwrap().handle().hub().clone());
        hub.update(cx, |h, cx| {
            h.apply_events(daemon_ready_events(store_id), cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn interrupted_launch_persists_survives_restart_and_resolves_once(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let sid = ServerId::parse("srv-build").unwrap();
        let remote_host = HostId::Remote(sid.clone());
        let session_id: SessionId = format!("{:026}", 42).parse().unwrap();
        let prompt_id = chasm_client::new_action_id();
        let request_id = LaunchRequestId(chasm_client::new_action_id());

        let reg = cx.update(|cx| HostRegistry::init_offline_in_dir(dir.path(), cx));
        let rec = ServerRecord::new(sid.clone(), "build", "build.local", "store-build", "stable");
        reg.update(cx, |r, cx| {
            r.attach_remote_offline(rec, cx).unwrap();
        });
        bring_ready(&reg, &HostId::Local, "store-local", cx);
        bring_ready(&reg, &remote_host, "store-build", cx);

        let coord = cx.update(|cx| RemoteLaunchCoordinator::init(reg.clone(), cx));
        coord
            .update(cx, |c, cx| {
                c.submit(
                    sid.clone(),
                    make_payload(request_id, "store-build", "stable"),
                    Some((HostId::Local, format!("{:026}", 1).parse().unwrap())),
                    Some("build › From main".into()),
                    None,
                    cx,
                )
            })
            .unwrap();

        // Persisted in servers.json immediately AND dispatched to remote only (local untouched).
        assert_eq!(
            reg.read_with(cx, |r, _| r.pending_launches_for(&sid).len()),
            1
        );
        let remote_hub = reg.read_with(cx, |r, _| {
            r.entry(&remote_host).unwrap().handle().hub().clone()
        });
        let local_hub = reg.read_with(cx, |r, _| r.local().hub().clone());
        assert_eq!(remote_hub.read_with(cx, |h, _| h.acted().len()), 1);
        assert!(local_hub.read_with(cx, |h, _| h.acted().is_empty()));

        // Disconnect remote before confirmation: ONLY that launch becomes Uncertain,
        // local hub stays completely ready and writable.
        remote_hub.update(cx, |h, cx| {
            h.apply_events(vec![Event::State(ConnState::Disconnected)], cx);
        });
        cx.run_until_parked();
        assert!(matches!(
            coord.read_with(cx, |c, _| c.get(request_id).map(|l| l.phase.clone())),
            Some(RemoteLaunchPhase::Uncertain { .. })
        ));
        assert!(local_hub.read_with(cx, |h, _| h.state().can_act()));

        // Simulate app restart: fresh HostRegistry + fresh RemoteLaunchCoordinator
        // reading the same servers.json.
        let reg2 = cx.update(|cx| HostRegistry::init_offline_in_dir(dir.path(), cx));
        assert_eq!(
            reg2.read_with(cx, |r, _| r.pending_launches_for(&sid).len()),
            1
        );
        let coord2 = cx.update(|cx| RemoteLaunchCoordinator::init(reg2.clone(), cx));
        assert!(matches!(
            coord2.read_with(cx, |c, _| c.get(request_id).map(|l| l.phase.clone())),
            Some(RemoteLaunchPhase::Uncertain { .. })
        ));

        // Reconnect remote: queries FetchReq::LaunchStatus with the persisted request_id
        // and settles cleanly to Accepted without re-sending LaunchRemote.
        bring_ready(&reg2, &remote_host, "store-build", cx);
        let remote_hub2 = reg2.read_with(cx, |r, _| {
            r.entry(&remote_host).unwrap().handle().hub().clone()
        });
        assert!(
            remote_hub2.read_with(cx, |h, _| h.acted().is_empty()),
            "reconnect recovery must NOT enqueue a duplicate LaunchRemote"
        );
        let fetch_id = coord2
            .read_with(cx, |c, _| c.get(request_id).and_then(|l| l.in_flight_check))
            .expect("reconnect must issue FetchReq::LaunchStatus");
        remote_hub2.update(cx, |h, cx| {
            h.answer(
                fetch_id,
                Ok(FetchBody::LaunchStatus {
                    request_id,
                    status: LaunchStatus::Accepted {
                        session: session_id,
                        prompt: prompt_id,
                        worktree: WorktreeRef {
                            project: ProjectId("proj-1".into()),
                            path: "/srv/repo-fix-csv".into(),
                        },
                        branch: Some("fix-csv".into()),
                    },
                }),
                cx,
            );
        });
        cx.run_until_parked();
        assert!(matches!(
            coord2.read_with(cx, |c, _| c.get(request_id).map(|l| l.phase.clone())),
            Some(RemoteLaunchPhase::Accepted { session, .. }) if session == session_id
        ));
        assert!(
            reg2.read_with(cx, |r, _| r.pending_launches_for(&sid).is_empty()),
            "settled launch must be removed from servers.json"
        );
    }

    #[gpui::test]
    fn missing_status_stays_uncertain_and_cancel_respects_accepted(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let sid = ServerId::parse("srv-build").unwrap();
        let remote_host = HostId::Remote(sid.clone());
        let session_id: SessionId = format!("{:026}", 77).parse().unwrap();
        let prompt_id = chasm_client::new_action_id();
        let missing_req = LaunchRequestId(chasm_client::new_action_id());
        let race_req = LaunchRequestId(chasm_client::new_action_id());

        let reg = cx.update(|cx| HostRegistry::init_offline_in_dir(dir.path(), cx));
        let rec = ServerRecord::new(sid.clone(), "build", "build.local", "store-build", "stable");
        reg.update(cx, |r, cx| {
            r.attach_remote_offline(rec, cx).unwrap();
        });
        bring_ready(&reg, &remote_host, "store-build", cx);
        let remote_hub = reg.read_with(cx, |r, _| {
            r.entry(&remote_host).unwrap().handle().hub().clone()
        });

        let coord = cx.update(|cx| RemoteLaunchCoordinator::init(reg.clone(), cx));
        coord
            .update(cx, |c, cx| {
                c.submit(
                    sid.clone(),
                    make_payload(missing_req, "store-build", "stable"),
                    None,
                    None,
                    None,
                    cx,
                )
            })
            .unwrap();
        let act_id = coord.read_with(cx, |c, _| c.get(missing_req).unwrap().action_id.unwrap());
        remote_hub.update(cx, |h, cx| {
            h.apply_events(
                vec![Event::Ack {
                    action_id: act_id,
                    result: ActResult::Done {
                        created: Some(Created::Launch {
                            request_id: missing_req,
                            status: Box::new(LaunchStatus::Missing {}),
                        }),
                        draft_rev: None,
                    },
                }],
                cx,
            );
        });
        cx.run_until_parked();
        assert!(
            matches!(
                coord.read_with(cx, |c, _| c.get(missing_req).map(|l| l.phase.clone())),
                Some(RemoteLaunchPhase::Uncertain { .. })
            ),
            "Missing must remain Uncertain, never Refused or Canceled"
        );
        assert_eq!(
            reg.read_with(cx, |r, _| r.pending_launches_for(&sid).len()),
            1
        );

        // User cancels, but server already durably Accepted: first decision wins.
        coord.update(cx, |c, cx| {
            c.submit(
                sid.clone(),
                make_payload(race_req, "store-build", "stable"),
                None,
                None,
                None,
                cx,
            )
            .unwrap();
            c.cancel(&sid, race_req, cx);
        });
        let cancel_action_id = remote_hub.read_with(cx, |h, _| {
            h.acted()
                .iter()
                .find_map(|(id, a)| {
                    matches!(a, Action::CancelLaunch { request_id, .. } if *request_id == race_req)
                        .then_some(*id)
                })
                .expect("CancelLaunch must be dispatched")
        });
        remote_hub.update(cx, |h, cx| {
            h.apply_events(
                vec![Event::Ack {
                    action_id: cancel_action_id,
                    result: ActResult::Done {
                        created: Some(Created::Launch {
                            request_id: race_req,
                            status: Box::new(LaunchStatus::Accepted {
                                session: session_id,
                                prompt: prompt_id,
                                worktree: WorktreeRef {
                                    project: ProjectId("proj-1".into()),
                                    path: "/srv/repo".into(),
                                },
                                branch: Some("fix-csv".into()),
                            }),
                        }),
                        draft_rev: None,
                    },
                }],
                cx,
            );
        });
        cx.run_until_parked();
        assert!(matches!(
            coord.read_with(cx, |c, _| c.get(race_req).map(|l| l.phase.clone())),
            Some(RemoteLaunchPhase::Accepted { session, .. }) if session == session_id
        ));
    }

    #[gpui::test]
    fn refused_and_uncertain_hook_preserve_draft_as_needs_setup(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let sid = ServerId::parse("srv-build").unwrap();
        let remote_host = HostId::Remote(sid.clone());
        let refused_req = LaunchRequestId(chasm_client::new_action_id());
        let hook_req = LaunchRequestId(chasm_client::new_action_id());

        let reg = cx.update(|cx| HostRegistry::init_offline_in_dir(dir.path(), cx));
        let rec = ServerRecord::new(sid.clone(), "build", "build.local", "store-build", "stable");
        reg.update(cx, |r, cx| {
            r.attach_remote_offline(rec, cx).unwrap();
        });
        bring_ready(&reg, &remote_host, "store-build", cx);
        let remote_hub = reg.read_with(cx, |r, _| {
            r.entry(&remote_host).unwrap().handle().hub().clone()
        });
        let coord = cx.update(|cx| RemoteLaunchCoordinator::init(reg.clone(), cx));

        coord
            .update(cx, |c, cx| {
                c.submit(
                    sid.clone(),
                    make_payload(refused_req, "store-build", "stable"),
                    None,
                    None,
                    None,
                    cx,
                )
            })
            .unwrap();
        let act_id = coord.read_with(cx, |c, _| c.get(refused_req).unwrap().action_id.unwrap());
        remote_hub.update(cx, |h, cx| {
            h.apply_events(
                vec![Event::Ack {
                    action_id: act_id,
                    result: ActResult::Done {
                        created: Some(Created::Launch {
                            request_id: refused_req,
                            status: Box::new(LaunchStatus::Refused {
                                left: None,
                                reason: "Sign in to Claude on build, then retry.".into(),
                            }),
                        }),
                        draft_rev: None,
                    },
                }],
                cx,
            );
        });
        cx.run_until_parked();
        assert!(matches!(
            coord.read_with(cx, |c, _| c.get(refused_req).map(|l| l.phase.clone())),
            Some(RemoteLaunchPhase::NeedsSetup { reason }) if reason.contains("Sign in to Claude")
        ));

        // Uncertain hook during SettingUp surfaces non-terminal SetupUncertain
        // without re-running hook or clearing the persisted launch record.
        coord
            .update(cx, |c, cx| {
                c.submit(
                    sid.clone(),
                    make_payload(hook_req, "store-build", "stable"),
                    None,
                    None,
                    None,
                    cx,
                )
            })
            .unwrap();
        let act_id2 = coord.read_with(cx, |c, _| c.get(hook_req).unwrap().action_id.unwrap());
        remote_hub.update(cx, |h, cx| {
            h.apply_events(
                vec![Event::Ack {
                    action_id: act_id2,
                    result: ActResult::Done {
                        created: Some(Created::Launch {
                            request_id: hook_req,
                            status: Box::new(LaunchStatus::SettingUp {
                                worktree: None,
                                branch: Some("fix-csv".into()),
                                step: Some("hook:0:uncertain".into()),
                            }),
                        }),
                        draft_rev: None,
                    },
                }],
                cx,
            );
        });
        cx.run_until_parked();
        assert!(matches!(
            coord.read_with(cx, |c, _| c.get(hook_req).map(|l| l.phase.clone())),
            Some(RemoteLaunchPhase::SetupUncertain { reason }) if reason.contains("Cancel, then send again")
        ));
        assert!(
            !reg.read_with(cx, |r, _| r.pending_launches_for(&sid).is_empty()),
            "uncertain setup hook must keep persisted record until canceled or resolved"
        );
    }

    /// How a launch ends is kept with where it was to run, across restarts,
    /// until its draft goes elsewhere or is launched again.
    #[gpui::test]
    fn a_failed_launch_keeps_its_place_until_its_draft_goes_elsewhere(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let sid = ServerId::parse("srv-build").unwrap();
        let host = HostId::Remote(sid.clone());
        let draft: SessionId = format!("{:026}", 5).parse().unwrap();
        let choice = LaunchChoice {
            project: ProjectId("proj-1".into()),
            project_name: "ledger".into(),
            place: LaunchPlace::CurrentFiles(CurrentFiles {
                token: TransferPreviewToken {
                    worktree_top: "/w".into(),
                    head: "h".into(),
                    index_tree: "i".into(),
                    work_tree: "t".into(),
                    mode: chasm_protocol::TransferMode::WorkingTree {},
                    object_format: "sha1".into(),
                },
                branch: "csv".into(),
                trust_setup: true,
            }),
        };
        let reg = cx.update(|cx| HostRegistry::init_offline_in_dir(dir.path(), cx));
        let rec = ServerRecord::new(sid.clone(), "build", "build.local", "store-build", "stable");
        reg.update(cx, |r, cx| r.attach_remote_offline(rec, cx).unwrap());
        bring_ready(&reg, &host, "store-build", cx);
        let coord = cx.update(|cx| RemoteLaunchCoordinator::init(reg.clone(), cx));

        let run = |status: LaunchStatus, cx: &mut gpui::TestAppContext| {
            let request_id = LaunchRequestId(chasm_client::new_action_id());
            coord.update(cx, |c, cx| {
                let launch = make_payload(request_id, "store-build", "stable");
                let origin = Some((HostId::Local, draft));
                c.submit(sid.clone(), launch, origin, None, Some(choice.clone()), cx)
                    .unwrap();
                c.apply_status(request_id, status, cx);
            });
            cx.run_until_parked();
            request_id
        };
        // Another start of the app.
        let reopened = |cx: &mut gpui::TestAppContext| {
            let reg = cx.update(|cx| HostRegistry::init_offline_in_dir(dir.path(), cx));
            assert!(reg.read_with(cx, |r, _| r.pending_launches_for(&sid).is_empty()));
            cx.update(|cx| RemoteLaunchCoordinator::init(reg, cx))
        };
        let left = LeftWorktree {
            worktree: WorktreeRef {
                project: ProjectId("proj-1".into()),
                path: "/srv/left".into(),
            },
            branch: Some("left".into()),
        };
        let refused = || LaunchStatus::Refused {
            left: Some(left.clone()),
            reason: "setup failed".into(),
        };
        let first = run(refused(), cx);
        coord.update(cx, |c, cx| c.dismiss(first, cx));
        for coord in [coord.clone(), reopened(cx)] {
            coord.read_with(cx, |c, _| {
                let kept = c.for_origin(&HostId::Local, draft).unwrap();
                assert_eq!(kept.request_id, first);
                assert_eq!(kept.choice.as_ref(), Some(&choice));
                assert_eq!(kept.left.as_ref(), Some(&left));
                assert!(matches!(
                    &kept.phase,
                    RemoteLaunchPhase::NeedsSetup { reason } if reason == "setup failed"
                ));
                assert!(c.launches_for(&sid).is_empty());
            });
        }
        // The next one takes its place.
        let second = run(LaunchStatus::Canceled { left: None }, cx);
        let again = reopened(cx);
        again.read_with(cx, |c, _| {
            assert!(c.get(first).is_none());
            let kept = c.for_origin(&HostId::Local, draft).unwrap();
            assert_eq!(
                (kept.request_id, &kept.phase),
                (second, &RemoteLaunchPhase::Canceled)
            );
            assert_eq!(kept.choice.as_ref(), Some(&choice));
        });
        coord.update(cx, |c, cx| c.forget_failed(&HostId::Local, draft, cx));
        for coord in [coord.clone(), reopened(cx)] {
            coord.read_with(cx, |c, _| {
                assert!(c.for_origin(&HostId::Local, draft).is_none())
            });
        }
        // Nor does one stay once a launch got through.
        run(refused(), cx);
        run(
            LaunchStatus::Accepted {
                session: format!("{:026}", 6).parse().unwrap(),
                prompt: chasm_client::new_action_id(),
                worktree: WorktreeRef {
                    project: ProjectId("proj-1".into()),
                    path: "/srv/w".into(),
                },
                branch: None,
            },
            cx,
        );
        reopened(cx).read_with(cx, |c, _| {
            assert!(c.for_origin(&HostId::Local, draft).is_none());
        });
    }

    #[test]
    fn phase_labels_match_spec() {
        assert_eq!(
            RemoteLaunchPhase::Starting.label("build"),
            "Starting on build"
        );
        assert_eq!(
            RemoteLaunchPhase::Checking.label("build"),
            "Checking launch…"
        );
        assert_eq!(
            RemoteLaunchPhase::Uncertain {
                reason: "dropped".into()
            }
            .label("build"),
            "Checking launch…"
        );
        assert_eq!(
            RemoteLaunchPhase::Accepted {
                session: format!("{:026}", 1).parse().unwrap(),
                prompt: chasm_client::new_action_id(),
                worktree: WorktreeRef {
                    project: ProjectId("p".into()),
                    path: "/w".into(),
                },
                branch: None,
            }
            .label("build"),
            "Accepted by build"
        );
        assert_eq!(
            RemoteLaunchPhase::Running {
                session: format!("{:026}", 1).parse().unwrap(),
                worktree: WorktreeRef {
                    project: ProjectId("p".into()),
                    path: "/w".into(),
                },
                branch: None,
            }
            .label("build"),
            "Running on build"
        );
        assert_eq!(
            RemoteLaunchPhase::NeedsSetup {
                reason: "auth".into()
            }
            .label("build"),
            "Didn't start on build"
        );
    }

    #[gpui::test]
    fn force_re_pair_drops_abandoned_launches_from_coordinator(cx: &mut gpui::TestAppContext) {
        let srv_id = ServerId::parse("srv-abandon").unwrap();
        let req_id = LaunchRequestId(chasm_client::new_action_id());
        let origin_session: SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T801".parse().unwrap();

        let (reg, coord) = cx.update(|cx| {
            let reg = HostRegistry::init_offline(cx);
            let mut rec = crate::hosts::ServerRecord::new(
                srv_id.clone(),
                "build",
                "dev@build",
                "store-old",
                "stable",
            );
            rec.pending_launches.push(PendingLaunch {
                request_id: req_id,
                project: "p".into(),
                branch: Some("feat".into()),
                created_at_ms: 1000,
                label: Some("abandoned".into()),
                origin_host: Some(HostId::Local),
                origin_session: Some(origin_session),
                cancel_requested: false,
                choice: None,
            });
            reg.update(cx, |r, cx| {
                r.attach_remote_offline(rec, cx).unwrap();
            });
            let coord = RemoteLaunchCoordinator::init(reg.clone(), cx);
            (reg, coord)
        });
        cx.run_until_parked();
        assert!(coord.read_with(cx, |c, _| {
            c.for_origin(&HostId::Local, origin_session).is_some()
        }));

        reg.update(cx, |r, cx| {
            r.re_pair_remote_force(&srv_id, "store-new".into(), None, cx)
                .unwrap();
        });
        cx.run_until_parked();
        assert!(coord.read_with(cx, |c, _| {
            c.for_origin(&HostId::Local, origin_session).is_none()
        }));
        assert!(coord.read_with(cx, |c, _| c.get(req_id).is_none()));
    }

    #[gpui::test]
    fn re_pair_invalidates_accepted_launches_from_old_store(cx: &mut gpui::TestAppContext) {
        let srv_id = ServerId::parse("srv-repair").unwrap();
        let remote_host = HostId::Remote(srv_id.clone());
        let req_id = LaunchRequestId(chasm_client::new_action_id());
        let session_id: SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T901".parse().unwrap();
        let prompt_id = chasm_client::new_action_id();

        let reg = cx.update(HostRegistry::init_offline);
        let rec = ServerRecord::new(srv_id.clone(), "build", "dev@build", "store-old", "stable");
        reg.update(cx, |r, cx| {
            r.attach_remote_offline(rec, cx).unwrap();
        });
        bring_ready(&reg, &remote_host, "store-old", cx);
        let remote_hub = reg.read_with(cx, |r, _| {
            r.entry(&remote_host).unwrap().handle().hub().clone()
        });
        let coord = cx.update(|cx| RemoteLaunchCoordinator::init(reg.clone(), cx));
        coord
            .update(cx, |c, cx| {
                c.submit(
                    srv_id.clone(),
                    make_payload(req_id, "store-old", "stable"),
                    None,
                    Some("accepted-old".into()),
                    None,
                    cx,
                )
            })
            .unwrap();
        let act_id = coord.read_with(cx, |c, _| c.get(req_id).unwrap().action_id.unwrap());
        remote_hub.update(cx, |h, cx| {
            h.apply_events(
                vec![Event::Ack {
                    action_id: act_id,
                    result: ActResult::Done {
                        created: Some(Created::Launch {
                            request_id: req_id,
                            status: Box::new(LaunchStatus::Accepted {
                                session: session_id,
                                prompt: prompt_id,
                                worktree: WorktreeRef {
                                    project: ProjectId("proj-1".into()),
                                    path: "/srv/repo".into(),
                                },
                                branch: Some("fix-csv".into()),
                            }),
                        }),
                        draft_rev: None,
                    },
                }],
                cx,
            );
        });
        cx.run_until_parked();
        assert!(matches!(
            coord.read_with(cx, |c, _| c.get(req_id).map(|l| l.phase.clone())),
            Some(RemoteLaunchPhase::Accepted { session, .. }) if session == session_id
        ));

        let rev_before = coord.read_with(cx, |c, _| c.revision());
        reg.update(cx, |r, cx| {
            r.re_pair_remote_force(&srv_id, "store-new".into(), None, cx)
                .unwrap();
        });
        cx.run_until_parked();
        assert!(
            coord.read_with(cx, |c, _| c.get(req_id).is_none()),
            "accepted launch from old store must be invalidated on re-pair"
        );
        assert!(coord.read_with(cx, |c, _| c.launches_for(&srv_id).is_empty()));
        assert!(coord.read_with(cx, |c, _| c.revision() > rev_before));
    }
}
