//! Banners and sounds for agents that need the user or finished and for
//! programs' notifications in shells (OSC 9 and 777), the Dock's count,
//! and routing a clicked banner to its agent or shell.
//!
//! [`Notifier`] is an app global. It follows the attention edges of this
//! machine's chasmd and every server's through their hubs, each as a
//! [`Followed`] of its own as session IDs may be equal on two hosts, decides
//! with [`policy::Policy`] against the host's current `Index` and what the
//! main window shows, posts through [`chasm_ui::notify`] and plays sounds
//! through [`chasm_ui::sound`]. What arose while a server wasn't connected
//! raises nothing: its edges are live only. What automations' runs come to
//! is told by the notices in their rows instead, which stay until the
//! notifier says that it told them, so those are told late rather than not.
//! Banners are off until the user turns them on from the app menu, the
//! command palette or Settings; the choice is kept per channel in its data
//! directory.
//! `notifications.banners` says which alerts show one. Sounds follow
//! `notifications.sound` alone, with or without banners. Both are this
//! machine's, for its agents and its servers'. A muted project gets
//! neither.

#[cfg(target_os = "linux")]
mod activation;
mod content;
mod offer;
#[cfg(test)]
mod offer_tests;
mod policy;
#[cfg(test)]
mod server_tests;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use chasm_client::View;
use chasm_config::{BannerScope, NotificationSounds};
use chasm_core::channel::ChannelPaths;
use chasm_model::{SessionId, TerminalId};
use chasm_protocol::{
    Action, AutomationId, AutomationNotice, AutomationNoticeKind, AutomationPause, AutomationRow,
    FetchBody, FetchReq, Key, PeekPreview, ProjectId, Row, Topic,
};
use chasm_ui::notify::{self, Content, PostOutcome, Status, Tag};
use chasm_ui::sound;
use gpui::{
    App, AppContext as _, Context, Entity, EntityId, Global, PromptLevel, Subscription, Task,
    WindowHandle, WindowId, actions,
};
use policy::{Banner, Policy, SoundGate};

use crate::chat::banner_offer::{BannerOffer, OfferCause};
use crate::hosts::{HostChange, HostHandle, HostId, HostRegistry, Hosted, ServerId};
use crate::shell::{Root, Shell};
use crate::sync::{AttentionEdge, AttentionEdges, Lease};
use crate::workspace::{AutomationKey, RunKey, Selection};
use offer::OfferTracker;

actions!(notifications, [EnableBanners, DisableBanners]);

/// What a terminal's banner tags its terminal ID with, where an agent's
/// has its session ID.
const TERMINAL_TAG: &str = "terminal:";

/// What the tag of an automation's run starts with, after its host.
const AUTOMATION_TAG: &str = "automation:";

/// Prefix encoding a remote host alongside its native session/terminal ID.
const HOST_TAG_PREFIX: &str = "host:";

/// Encodes a host-qualified notification target into the platform tag's ID
/// field. Local targets keep their legacy format so upgrades continue to work.
pub(crate) fn encode_target_tag(target: &Hosted<Selection>) -> String {
    match (&target.host, target.value) {
        (HostId::Local, Selection::Agent(session)) => session.to_string(),
        (HostId::Local, Selection::Terminal(terminal)) => format!("{TERMINAL_TAG}{terminal}"),
        (HostId::Remote(server_id), Selection::Agent(session)) => {
            format!("{HOST_TAG_PREFIX}{server_id}:session:{session}")
        }
        (HostId::Remote(server_id), Selection::Terminal(terminal)) => {
            format!("{HOST_TAG_PREFIX}{server_id}:terminal:{terminal}")
        }
        (host, Selection::Automation { id, run }) => {
            let host = match host {
                HostId::Local => String::new(),
                HostId::Remote(server_id) => format!("{HOST_TAG_PREFIX}{server_id}:"),
            };
            let run = run.map_or_else(String::new, |run| format!(":{}", run.id().0));
            format!("{host}{AUTOMATION_TAG}{}{run}", id.id().0)
        }
    }
}

/// Decodes a platform notification tag's ID field into a host-qualified target.
pub(crate) fn decode_target_tag(raw: &str) -> Option<Hosted<Selection>> {
    if let Some(rest) = raw.strip_prefix(HOST_TAG_PREFIX) {
        let (srv, rest) = rest.split_once(':')?;
        let server_id = ServerId::parse(srv).ok()?;
        let selection = if let Some(session) = rest.strip_prefix("session:") {
            session.parse().ok().map(Selection::Agent)?
        } else if let Some(automation) = rest.strip_prefix(AUTOMATION_TAG) {
            automation_of(automation)?
        } else {
            let terminal = rest.strip_prefix("terminal:")?;
            terminal.parse().ok().map(Selection::Terminal)?
        };
        return Some(Hosted::new(HostId::Remote(server_id), selection));
    }
    if let Some(automation) = raw.strip_prefix(AUTOMATION_TAG) {
        return Some(Hosted::new(HostId::Local, automation_of(automation)?));
    }
    let selection = match raw.strip_prefix(TERMINAL_TAG) {
        Some(terminal) => terminal.parse().ok().map(Selection::Terminal)?,
        None => raw.parse().ok().map(Selection::Agent)?,
    };
    Some(Hosted::new(HostId::Local, selection))
}

/// The automation of a tag, and its run.
fn automation_of(raw: &str) -> Option<Selection> {
    let (id, run) = match raw.split_once(':') {
        Some((id, run)) => (id, Some(RunKey::parse(run)?)),
        None => (raw, None),
    };
    Some(Selection::Automation {
        id: AutomationKey::parse(id)?,
        run,
    })
}

/// The file whose presence turns banners on for the channel.
const ENABLED_FILE: &str = "app-banners-enabled";

/// macOS's System Settings at its Notifications pane.
const SYSTEM_NOTIFICATIONS_URL: &str =
    "x-apple.systempreferences:com.apple.Notifications-Settings.extension";

/// Whether banners show, as Settings tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Banners {
    On,
    Off,
    /// The system refuses them, whether the user turned them `on` or not.
    Denied {
        on: bool,
    },
    /// The system can't show them: no app bundle on macOS, no
    /// notification server on Linux.
    Unavailable,
}

impl Banners {
    fn of(enabled: bool, status: Option<Status>) -> Self {
        match status {
            Some(Status::Unavailable) => Self::Unavailable,
            Some(Status::Denied | Status::Authorized { alerts: false, .. }) => {
                Self::Denied { on: enabled }
            }
            _ if enabled => Self::On,
            _ => Self::Off,
        }
    }
}

/// What the notifier keeps of one host: this machine or a server.
struct Followed {
    handle: HostHandle,
    index: Lease,
    workspace: Lease,
    policy: Policy,
    /// Wakes when the next burst is due.
    timer: Option<Task<()>>,
    /// What the Dock leaves out as seen.
    seen: policy::Badge,
    /// The banners to take back once seen.
    posted: policy::Posted,
    /// The muted projects, once an `Index` told them.
    muted: Option<HashSet<ProjectId>>,
    /// The `Index` snapshot bursts were gathered against.
    index_snapshot: u64,
    /// The automations' notices told in this process.
    told: HashSet<i64>,
    /// Wakes to tell the notices that came.
    telling: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl Followed {
    fn new(handle: HostHandle, cx: &mut Context<Notifier>) -> Self {
        let hub = handle.hub().clone();
        let (index, workspace) = hub.update(cx, |hub, cx| {
            (
                hub.acquire(Topic::Index {}, cx),
                hub.acquire(Topic::Workspace {}, cx),
            )
        });
        let index_snapshot = hub.read(cx).snapshots(&index);
        let id = handle.id().clone();
        let (of_edges, of_index) = (id.clone(), id.clone());
        let subs = vec![
            cx.subscribe(
                &hub,
                move |this: &mut Notifier, _, edges: &AttentionEdges, cx| {
                    this.edges(&of_edges, edges, cx)
                },
            ),
            cx.observe(index.cell(), move |this, _, cx| {
                this.index_changed(&of_index, cx)
            }),
            cx.observe(workspace.cell(), |this, _, cx| this.route_click(cx)),
            // The connection going ends what the rows tell, and chasmd
            // taking actions again can let a click through.
            cx.observe(&hub, move |this, _, cx| this.index_changed(&id, cx)),
        ];
        Self {
            handle,
            index,
            workspace,
            policy: Policy::default(),
            timer: None,
            seen: policy::Badge::default(),
            posted: policy::Posted::default(),
            muted: None,
            index_snapshot,
            told: HashSet::new(),
            telling: None,
            _subs: subs,
        }
    }

    /// The `Index` rows while chasmd's view of them is current.
    fn rows<'a>(&self, cx: &'a App) -> Option<&'a HashMap<Key, Row>> {
        match self.handle.hub().read(cx).view(&self.index) {
            Some((View::Index(rows), true)) => Some(rows),
            _ => None,
        }
    }

    /// Drops what waits for a banner or sound in muted projects, and has
    /// the banners of one just muted taken back, an earlier process's too.
    fn follow_muted(&mut self, cx: &App) {
        let hub = self.handle.hub().read(cx);
        let Some((View::Index(rows), true)) = hub.view(&self.index) else {
            return;
        };
        self.policy.drop_muted(rows);
        let muted = policy::muted_projects(rows);
        if let Some(before) = &self.muted {
            for project in muted.difference(before) {
                self.posted.adopt(rows, project);
            }
        }
        self.muted = Some(muted);
    }

    /// The projects whose missing folder paused an automation that isn't
    /// among `untold` for it.
    fn folders_told(
        &self,
        untold: &[(AutomationRow, Vec<AutomationNotice>)],
        cx: &App,
    ) -> HashSet<ProjectId> {
        let new = |a: &AutomationRow| {
            (untold.iter()).any(|(row, new)| {
                row.id == a.id && new.iter().any(|n| n.kind == AutomationNoticeKind::Paused)
            })
        };
        (self.rows(cx).into_iter().flat_map(HashMap::values))
            .filter_map(|row| match row {
                Row::Automation(a)
                    if matches!(a.paused, Some(AutomationPause::FolderGone { .. })) && !new(a) =>
                {
                    Some(a.project.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// The automations with what isn't told of them yet, as of now.
    fn untold(&self, cx: &App) -> Vec<(AutomationRow, Vec<AutomationNotice>)> {
        let automations = self.rows(cx).into_iter().flat_map(HashMap::values);
        automations
            .filter_map(|row| match row {
                Row::Automation(a) => {
                    let new = |n: &&AutomationNotice| !self.told.contains(&n.seq);
                    let new: Vec<_> = a.notices.iter().filter(new).cloned().collect();
                    (!new.is_empty()).then(|| ((**a).clone(), new))
                }
                _ => None,
            })
            .collect()
    }

    /// Whether a clicked banner's agent or shell can be opened. A server's
    /// opens from what was last heard of it, connected or not.
    fn can_open(&self, cx: &App) -> bool {
        let hub = self.handle.hub().read(cx);
        let local = self.handle.id().is_local();
        (!local || hub.state().can_act())
            && [&self.index, &self.workspace].into_iter().all(|lease| {
                hub.view(lease).is_some_and(|(view, current)| {
                    if local {
                        current
                    } else {
                        !matches!(view, View::Empty)
                    }
                })
            })
    }
}

/// A clicked banner's agent or shell.
struct Click {
    target: Hosted<Selection>,
    /// The window shows its server, which hasn't told yet what it runs.
    awaited: bool,
}

impl Click {
    /// Whether the window is still to show its server.
    fn shows_host(&self) -> bool {
        !self.awaited && !self.target.host.is_local()
    }
}

/// One open shell window followed by the notifier.
struct AttachedWindow {
    window: WindowHandle<Root>,
    /// Following which hosts `window` has and whether it is active.
    _shell_watch: Vec<Subscription>,
    /// Following what each host's view in `window` shows.
    host_watch: Vec<(EntityId, Subscription)>,
}

pub struct Notifier {
    hosts: BTreeMap<HostId, Followed>,
    channel: String,
    enabled_file: PathBuf,
    /// The user turned banners on.
    enabled: bool,
    /// Counts the times banners were turned on, so only the latest
    /// request's answer is acted on.
    opt_ins: u64,
    /// The system hasn't said yet whether it takes the banners the user
    /// turned on: what is told until then would be lost.
    opting_in: bool,
    /// One-time offer to turn on notification banners.
    offer: OfferTracker,
    sound_gate: SoundGate,
    /// The count last put on the Dock.
    badge: Option<usize>,
    /// The shell's open windows.
    windows: Vec<AttachedWindow>,
    /// A clicked banner, until the views can show what it is for.
    click: Option<Click>,
    /// A banner was clicked before the window was there to bring forward.
    raise: Option<Option<String>>,
}

struct GlobalNotifier(Entity<Notifier>);

impl Global for GlobalNotifier {}

impl Notifier {
    /// Starts following every host's attention and sets the app menu.
    /// Call after [`notify::init`] and [`HostRegistry::init`].
    pub fn init(paths: &ChannelPaths, cx: &mut App) {
        let registry = HostRegistry::global(cx);
        let enabled_file = paths.data_dir.join(ENABLED_FILE);
        let enabled = cfg!(unix) && enabled_file.exists();
        let offer = OfferTracker::load(paths.data_dir.clone(), enabled);
        let channel = paths.channel.to_string();
        let notifier = cx.new(|cx| {
            cx.subscribe(
                &registry,
                |this: &mut Self, registry, change, cx| match change {
                    HostChange::Added(id) => this.follow(registry.read(cx).get(id), cx),
                    HostChange::Removed(id) => this.unfollow(id, cx),
                    HostChange::Replaced(id) => {
                        this.unfollow(id, cx);
                        this.follow(registry.read(cx).get(id), cx);
                    }
                    HostChange::Updated(_) | HostChange::Reconnected { .. } => {}
                },
            )
            .detach();
            let handles = registry.read(cx).handles();
            Self {
                hosts: (handles.into_iter())
                    .map(|handle| (handle.id().clone(), Followed::new(handle, cx)))
                    .collect(),
                channel,
                enabled_file,
                enabled,
                opt_ins: 0,
                opting_in: enabled,
                offer,
                sound_gate: SoundGate::default(),
                badge: None,
                windows: Vec::new(),
                click: None,
                raise: None,
            }
        });
        cx.set_global(GlobalNotifier(notifier.clone()));
        notify::on_click(cx, Self::on_click);
        if cfg!(unix) {
            cx.on_action(|_: &EnableBanners, cx| {
                Self::global(cx).update(cx, |this, cx| this.ask_to_enable(cx))
            });
            cx.on_action(|_: &DisableBanners, cx| {
                Self::global(cx).update(cx, |this, cx| this.set_enabled(false, cx))
            });
        }
        notifier.update(cx, |this, cx| {
            this.set_menus(cx);
            this.update_badge(cx);
            this.publish_offer(cx);
            if this.enabled {
                this.restore(cx);
            } else if notify::status(cx).is_none() {
                this.refresh(cx);
            }
        });
    }

    /// Follows a host the registry got.
    fn follow(&mut self, handle: Option<HostHandle>, cx: &mut Context<Self>) {
        if let Some(handle) = handle {
            (self.hosts).insert(handle.id().clone(), Followed::new(handle, cx));
            self.update_badge(cx);
        }
    }

    /// Lets go of a server the registry dropped, its banners and a click
    /// waiting for it with it.
    fn unfollow(&mut self, id: &HostId, cx: &mut Context<Self>) {
        let Some(mut host) = self.hosts.remove(id) else {
            return;
        };
        for leaf in host.posted.stale(None, |_| true) {
            self.dismiss(id, leaf, cx);
        }
        self.click.take_if(|click| &click.target.host == id);
        self.offer.unfollow_host(id);
        self.update_badge(cx);
    }

    fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalNotifier>().0.clone()
    }

    /// The notifier, which notifies its observers when what
    /// [`Self::banners`] tells changes.
    pub(crate) fn try_global(cx: &App) -> Option<Entity<Self>> {
        (cx.try_global::<GlobalNotifier>()).map(|global| global.0.clone())
    }

    /// Whether the user turned banners on, where they can be.
    pub(crate) fn enabled(cx: &App) -> Option<bool> {
        let notifier = Self::try_global(cx).filter(|_| cfg!(unix))?;
        Some(notifier.read(cx).enabled)
    }

    /// Whether banners show, where they can be.
    pub(crate) fn banner_state(cx: &App) -> Option<Banners> {
        Some(Banners::of(Self::enabled(cx)?, notify::status(cx)))
    }

    /// Reads the system's permission again, as it may have changed in
    /// System Settings.
    pub(crate) fn reread(cx: &mut App) {
        if let Some(notifier) = Self::try_global(cx) {
            notifier.update(cx, |this, cx| this.refresh(cx));
        }
    }

    /// Opens System Settings at Notifications, where macOS keeps whether
    /// the app may show banners.
    pub(crate) fn open_system_settings(cx: &mut App) {
        cx.open_url(SYSTEM_NOTIFICATIONS_URL);
    }

    pub(crate) fn toggle(cx: &mut App) {
        Self::global(cx).update(cx, |this, cx| {
            if this.enabled {
                this.set_enabled(false, cx);
            } else {
                this.ask_to_enable(cx);
            }
        });
    }

    /// The count last put on the Dock.
    #[cfg(any(test, target_os = "linux"))]
    pub(crate) fn badge(cx: &App) -> Option<usize> {
        Self::global(cx).read(cx).badge
    }

    /// Gives the notifier a shell window: what it shows suppresses
    /// banners, and clicks open their agent there.
    pub fn attach(window: WindowHandle<Root>, cx: &mut App) {
        let notifier = Self::global(cx);
        let raise = notifier.update(cx, |this, _| {
            if !this
                .windows
                .iter()
                .any(|w| w.window.window_id() == window.window_id())
            {
                this.windows.push(AttachedWindow {
                    window,
                    _shell_watch: Vec::new(),
                    host_watch: Vec::new(),
                });
            }
            std::mem::take(&mut this.raise)
        });
        if let Some(token) = raise {
            Self::raise_window(window, token, cx);
        }
        let window_id = window.window_id();
        // Permission may have changed in System Settings meanwhile.
        let watch = window
            .update(cx, |root, window, cx| {
                // What the window shows, and whether it's key, changes
                // what the Dock counts and whether a banner offer commits.
                let shells = root.shells().cloned().collect();
                let root = cx.entity();
                notifier.update(cx, |this, cx| {
                    this.watch_hosts(window_id, shells, cx);
                    vec![
                        cx.observe(&root, move |this, root, cx| {
                            let root = root.read(cx);
                            this.click.take_if(|click| {
                                click.awaited && root.active_host() != &click.target.host
                            });
                            let shells = root.shells().cloned().collect();
                            if this.watch_hosts(window_id, shells, cx) {
                                this.update_badge(cx);
                            }
                            this.check_offer(cx);
                        }),
                        cx.observe_window_activation(window, |this, window, cx| {
                            if window.is_window_active() {
                                this.refresh(cx);
                                this.dismiss_stale(cx);
                                this.check_offer(cx);
                            }
                        }),
                    ]
                })
            })
            .unwrap_or_default();
        notifier.update(cx, |this, cx| {
            if let Some(entry) = this
                .windows
                .iter_mut()
                .find(|w| w.window.window_id() == window_id)
            {
                entry._shell_watch = watch;
            }
            this.update_badge(cx);
            this.check_offer(cx);
            this.publish_offer(cx);
            this.route_click(cx);
        });
    }

    /// Follows what `shells`, one for each host in `window_id`, show.
    /// Returns whether they are others than before.
    fn watch_hosts(
        &mut self,
        window_id: WindowId,
        shells: Vec<Entity<Shell>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(entry) = self
            .windows
            .iter_mut()
            .find(|w| w.window.window_id() == window_id)
        else {
            return false;
        };
        let watched = entry.host_watch.iter().map(|(id, _)| *id);
        if watched.eq(shells.iter().map(Entity::entity_id)) {
            return false;
        }
        entry.host_watch = (shells.iter())
            .map(|shell| {
                let watch = cx.observe(shell, |this, _, cx| {
                    this.update_badge(cx);
                    this.check_offer(cx);
                });
                (shell.entity_id(), watch)
            })
            .collect();
        true
    }

    /// Lets go of a window once it closed: what it showed is no longer
    /// seen, and if none remain a click opens a new one.
    pub fn window_closed(id: WindowId, cx: &mut App) {
        let Some(notifier) = cx.try_global::<GlobalNotifier>().map(|g| g.0.clone()) else {
            return;
        };
        notifier.update(cx, |this, cx| {
            let before = this.windows.len();
            this.windows.retain(|w| w.window.window_id() != id);
            if this.windows.len() != before {
                this.update_badge(cx);
            }
        });
    }

    /// The active attached shell window, or the most recently attached one.
    fn primary_window(&self, cx: &App) -> Option<WindowHandle<Root>> {
        self.windows
            .iter()
            .rev()
            .find(|w| {
                w.window
                    .read(cx)
                    .ok()
                    .is_some_and(|root| root.shell().read(cx).window_active())
            })
            .or_else(|| self.windows.last())
            .map(|w| w.window)
    }

    /// Shows banners as on or off in the app menu and Settings.
    fn set_menus(&self, cx: &mut Context<Self>) {
        crate::menu_bar::set_banners(cfg!(unix).then_some(self.enabled), cx);
        cx.notify();
    }

    /// Reads the permission again, then tells Settings and updates the
    /// one-time offer.
    fn refresh(&self, cx: &mut Context<Self>) {
        let read = notify::refresh(cx);
        cx.spawn(async move |this, cx| {
            read.await;
            this.update(cx, |this, cx| {
                this.check_offer(cx);
                this.publish_offer(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn index_changed(&mut self, id: &HostId, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.get_mut(id) else {
            return;
        };
        let snapshot = host.handle.hub().read(cx).snapshots(&host.index);
        // What waits was gathered against a view that's gone, even if a
        // new snapshot replaced it within one batch.
        if host.rows(cx).is_none() || snapshot != host.index_snapshot {
            host.index_snapshot = snapshot;
            host.policy.reset();
            host.timer = None;
        }
        host.follow_muted(cx);
        self.settle_waited_offer(id, cx);
        self.expect_notices(id, cx);
        self.update_badge(cx);
        self.check_offer(cx);
        self.route_click(cx);
    }

    /// Has the notices host `id` has for the user told once those that come
    /// with them are there.
    fn expect_notices(&mut self, id: &HostId, cx: &mut Context<Self>) {
        let opting_in = self.opting_in;
        let Some(host) = self.hosts.get_mut(id) else {
            return;
        };
        if opting_in || host.telling.is_some() || host.untold(cx).is_empty() {
            return;
        }
        let id = id.clone();
        host.telling = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(policy::COALESCE).await;
            this.update(cx, |this, cx| this.tell_notices(&id, cx)).ok();
        }));
    }

    /// The system answered whether it takes banners.
    fn opted_in(&mut self, cx: &mut Context<Self>) {
        self.opting_in = false;
        let hosts: Vec<HostId> = self.hosts.keys().cloned().collect();
        for id in hosts {
            self.expect_notices(&id, cx);
        }
    }

    /// Tells what the runs of host `id`'s automations came to, with a banner
    /// for each and one sound, and has chasmd know. What the user looks at,
    /// and what a muted project has, passes for told, and so does a missing
    /// folder that paused another automation of the project before.
    fn tell_notices(&mut self, id: &HostId, cx: &mut Context<Self>) {
        let visible = visible_leaves(&self.windows, id, cx);
        let opting_in = self.opting_in;
        let Some(host) = self.hosts.get_mut(id) else {
            return;
        };
        host.telling = None;
        if opting_in {
            return;
        }
        let untold = host.untold(cx);
        let mut gone = host.folders_told(&untold, cx);
        (host.told).extend(untold.iter().flat_map(|(_, new)| new).map(|n| n.seq));
        let handle = host.handle.clone();
        let mut loud = false;
        for (row, new) in untold {
            let mut told = Vec::new();
            for notice in new {
                let run = policy::run_of(&row.id, Some(&notice.run.id));
                let shown = (notice.run.session.map(Selection::Agent).into_iter())
                    .chain(run)
                    .any(|leaf| visible.contains(&leaf));
                let muted = run.is_none_or(|run| self.is_muted(id, run, cx));
                let again = notice.kind == AutomationNoticeKind::Paused
                    && !gone.insert(row.project.clone());
                loud |= !shown && !muted && !again;
                let asks =
                    (notice.run.session).filter(|_| notice.kind == AutomationNoticeKind::Asks);
                if shown && notice.run.outcome.is_some() {
                    // Opening the run tells of it alone: the earlier ones
                    // that the notice stands for come next.
                } else if shown || muted || again || !self.banners(cx) {
                    told.push(notice.seq);
                } else if let Some(chat) = asks {
                    self.tell_asked(&handle, row.clone(), notice, chat, cx);
                } else {
                    if self.post_run(&handle, &row, &notice, None, cx) {
                        told.push(notice.seq);
                    }
                }
            }
            self.mark_told(&handle, &row.id, told, cx);
        }
        if loud && let Some(sound) = (self.sounds(cx)).and_then(|s| s.needs_you.clone()) {
            let now = cx.background_executor().now();
            self.play(&sound, &format!("automations on {id}"), now);
        }
    }

    /// Tells that a run waits for the user, with what it asks as the peek of
    /// `chat` has it.
    fn tell_asked(
        &self,
        of: &HostHandle,
        row: AutomationRow,
        notice: AutomationNotice,
        chat: SessionId,
        cx: &mut Context<Self>,
    ) {
        let what = FetchReq::Peek {
            session: chat,
            tail: 0,
            preview: true,
            before: None,
        };
        let (this, of) = (cx.entity().downgrade(), of.clone());
        of.hub().clone().update(cx, |hub, _| {
            hub.fetch_then(what, this, move |this, _, body, cx| {
                let preview = match body {
                    Ok(FetchBody::Peek { preview, .. }) => preview,
                    _ => None,
                };
                if of.is_revoked() {
                    return;
                }
                if this.post_run(&of, &row, &notice, preview.as_ref(), cx) {
                    this.mark_told(&of, &row.id, vec![notice.seq], cx);
                } else if let Some(host) = this.hosts.get_mut(of.id()) {
                    host.told.remove(&notice.seq);
                }
            })
        });
    }

    /// Posts the banner of `notice`. `preview` is the peek of its run's chat
    /// if that asks; answered, opened or muted meanwhile, it needs none.
    /// Returns whether that settles it: not while the host is away, which
    /// has it told once back.
    fn post_run(
        &mut self,
        of: &HostHandle,
        row: &AutomationRow,
        notice: &AutomationNotice,
        preview: Option<&PeekPreview>,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = of.id();
        let Some(run) = policy::run_of(&row.id, Some(&notice.run.id)) else {
            return true;
        };
        let (label, thread) = host_label(id, cx).unzip();
        let (label, thread) = (label.as_deref(), thread.as_deref());
        let Some(rows) = self.hosts.get(id).and_then(|host| host.rows(cx)) else {
            return false;
        };
        let visible = visible_leaves(&self.windows, id, cx);
        if !self.banners(cx)
            || policy::muted(rows, run)
            || visible.contains(&run)
            || (notice.run.session).is_some_and(|chat| visible.contains(&Selection::Agent(chat)))
        {
            return true;
        }
        let asks = notice.kind == AutomationNoticeKind::Asks;
        let shown = match (notice.run.session).filter(|_| asks) {
            Some(chat) => {
                let Some(Row::Session(chat)) = rows.get(&Key::Session { id: chat }) else {
                    return true;
                };
                let Some(cause) = &chat.effective_attention else {
                    return true;
                };
                content::content_for_host(chat, rows, &cause.reason, preview, label, thread)
            }
            None => {
                let now = crate::sidebar::now_ms();
                content::of_automation(row, rows, notice, label, thread, now)
            }
        };
        let Some(tag) = self.tag(id, run) else {
            return true;
        };
        let outcome = notify::post(cx, &tag, &shown);
        eprintln!(
            "chasm-app: banner for run {} on {id} ({}): {outcome:?}",
            notice.run.id.0,
            notice.kind.as_str()
        );
        match outcome {
            PostOutcome::Posted => {
                if let Some(host) = self.hosts.get_mut(id) {
                    (host.posted).run(run, notice.kind, notice.run.session);
                }
            }
            // Allowed in System Settings since it was last read?
            PostOutcome::NotAuthorized => self.refresh(cx),
            _ => {}
        }
        true
    }

    /// Has chasmd know that `notices` were told. The hub sends it again
    /// until chasmd answers.
    fn mark_told(
        &self,
        of: &HostHandle,
        automation: &AutomationId,
        notices: Vec<i64>,
        cx: &mut Context<Self>,
    ) {
        if notices.is_empty() {
            return;
        }
        let action = Action::MarkAutomationNoticesTold {
            automation: automation.clone(),
            notices,
        };
        of.hub().update(cx, |hub, _| {
            hub.act(action);
        });
    }

    /// Puts the count on the Dock, leaving out what the user has seen and
    /// the servers not connected, and takes back the banners gone stale.
    fn update_badge(&mut self, cx: &mut App) {
        let windows = &self.windows;
        let count = (self.hosts.iter_mut())
            .map(|(id, host)| {
                let visible = visible_leaves(windows, id, cx);
                host.rows(cx).map_or(0, |rows| {
                    let seen = |leaf| visible.contains(&leaf);
                    (host.seen).count(rows.values(), |id| seen(Selection::Agent(id)))
                        + host.seen.count_runs(rows, seen)
                })
            })
            .sum();
        if self.badge != Some(count) {
            self.badge = Some(count);
            notify::set_badge(cx, count);
            #[cfg(target_os = "linux")]
            crate::background::set_needs(count, cx);
        }
        self.dismiss_stale(cx);
    }

    /// Takes back the banners whose agent or shell the user looks at in
    /// the active window, or whose agent no longer waits on their cause.
    fn dismiss_stale(&mut self, cx: &mut App) {
        let active = self.window_active(cx);
        let windows = &self.windows;
        let mut stale = Vec::new();
        for (id, host) in &mut self.hosts {
            let seen = if active {
                visible_leaves(windows, id, cx)
            } else {
                Vec::new()
            };
            let rows = host.rows(cx);
            let gone = host.posted.stale(rows, |leaf| seen.contains(&leaf));
            stale.extend(gone.into_iter().map(|leaf| id.bind(leaf)));
        }
        for Hosted { host, value } in stale {
            self.dismiss(&host, value, cx);
        }
    }

    fn dismiss(&self, host: &HostId, leaf: Selection, cx: &mut App) {
        if let Some(tag) = self.tag(host, leaf) {
            eprintln!("chasm-app: banner dismissed for {leaf:?} on {host}");
            notify::dismiss(cx, &tag);
        }
    }

    fn tag(&self, host: &HostId, leaf: Selection) -> Option<Tag> {
        Tag::new(self.channel.clone(), encode_target_tag(&host.bind(leaf)))
    }

    /// Whether banners post now. Sounds don't depend on it.
    fn banners(&self, cx: &App) -> bool {
        self.enabled && notify::opted_in(cx)
    }

    /// Whether any attached window is key, as its own activation events last
    /// told [`Shell`], so what it shows is what the user looks at. Asking the
    /// platform for the active window panics on Wayland while a window is
    /// still being created, which is when a shell's first notification
    /// reaches the badge.
    fn window_active(&self, cx: &App) -> bool {
        self.windows.iter().any(|entry| {
            entry
                .window
                .read(cx)
                .ok()
                .is_some_and(|root| root.shell().read(cx).window_active())
        })
    }

    /// Plays `sound` unless one played within [`policy::SOUND_GAP`].
    fn play(&mut self, sound: &chasm_config::NotificationSound, what: &str, now: Instant) {
        if self.sound_gate.allow(now) {
            eprintln!("chasm-app: sound {} for {what}", sound.name());
            sound::play(sound);
        }
    }

    fn edges(&mut self, id: &HostId, edges: &AttentionEdges, cx: &mut Context<Self>) {
        // A program's notification is told once and says all it needs.
        for edge in &edges.0 {
            if !cfg!(target_os = "linux")
                && let AttentionEdge::Notice {
                    terminal,
                    title,
                    body,
                } = edge
            {
                self.post_notice(id, *terminal, title, body, cx);
            }
        }
        // Attention edges count only against a current view; one arriving
        // before the view is lost with the connection anyway.
        let Some(host) = self.hosts.get_mut(id).filter(|h| h.rows(cx).is_some()) else {
            return;
        };
        let now = cx.background_executor().now();
        for edge in &edges.0 {
            host.policy.edge(edge, now);
        }
        host.follow_muted(cx);
        self.arm(id, cx);
    }

    /// Whether the project of host `id`'s agent or shell is muted, by the
    /// rows last heard while its chasmd is away.
    fn is_muted(&self, id: &HostId, leaf: Selection, cx: &App) -> bool {
        let Some(host) = self.hosts.get(id) else {
            return false;
        };
        match host.handle.hub().read(cx).view(&host.index) {
            Some((View::Index(rows), _)) => policy::muted(rows, leaf),
            _ => false,
        }
    }

    /// This machine's `notifications.banners`, for every host.
    fn scope(&self, cx: &App) -> BannerScope {
        let Some(local) = self.hosts.get(&HostId::Local) else {
            return BannerScope::default();
        };
        match local.handle.hub().read(cx).view(&local.workspace) {
            Some((View::Workspace(view), _)) => {
                view.config.as_ref().map(|c| c.banners).unwrap_or_default()
            }
            _ => BannerScope::default(),
        }
    }

    /// This machine's sounds, for every host.
    fn sounds<'a>(&self, cx: &'a App) -> Option<&'a NotificationSounds> {
        let local = self.hosts.get(&HostId::Local)?;
        workspace_sounds(local.handle.hub().read(cx).view(&local.workspace)?)
    }

    /// Posts a program's notification from `terminal` at once, unless the
    /// window shows that terminal to the user, and plays the shell sound
    /// unless the user is looking at it. One without a title takes its
    /// terminal's.
    fn post_notice(
        &mut self,
        host: &HostId,
        terminal: TerminalId,
        title: &str,
        body: &str,
        cx: &mut Context<Self>,
    ) {
        if self.is_muted(host, Selection::Terminal(terminal), cx) {
            eprintln!("chasm-app: no alert for terminal {terminal}: its project is muted");
            return;
        }
        let shown =
            visible_leaves(&self.windows, host, cx).contains(&Selection::Terminal(terminal));
        if !(shown && self.window_active(cx))
            && let Some(sound) = self.sounds(cx).and_then(|sounds| sounds.shell.clone())
        {
            let now = cx.background_executor().now();
            self.play(&sound, &format!("terminal {terminal}"), now);
        }
        if !self.banners(cx) || self.scope(cx) == BannerScope::NeedsYou {
            return;
        }
        if shown {
            eprintln!("chasm-app: no banner for terminal {terminal}: it is shown");
            return;
        }
        let Some(tag) = self.tag(host, Selection::Terminal(terminal)) else {
            return;
        };
        let title = match title {
            "" => (self.hosts.get(host))
                .and_then(|host| host.rows(cx))
                .and_then(|rows| match rows.get(&Key::Terminal { id: terminal }) {
                    Some(Row::Terminal(t)) => t.title.clone().or_else(|| t.foreground.clone()),
                    _ => None,
                })
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Shell".to_owned()),
            title => title.to_owned(),
        };
        let (label, host_thread) = host_label(host, cx).unzip();
        let shown = Content {
            title,
            subtitle: label.unwrap_or_default(),
            body: body.to_owned(),
            thread: content::host_thread(
                host_thread.as_deref(),
                format!("{TERMINAL_TAG}{terminal}"),
            ),
        };
        let outcome = notify::post(cx, &tag, &shown);
        eprintln!("chasm-app: banner for terminal {terminal}: {outcome:?}");
        if outcome == PostOutcome::Posted
            && let Some(host) = self.hosts.get_mut(host)
        {
            host.posted.shell(terminal);
        }
        if outcome == PostOutcome::NotAuthorized {
            self.refresh(cx);
        }
    }

    /// Wakes for the next burst due on host `id`.
    fn arm(&mut self, id: &HostId, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.get_mut(id) else {
            return;
        };
        let Some(due) = host.policy.next_due() else {
            host.timer = None;
            return;
        };
        let id = id.clone();
        host.timer = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor();
            let wait = due.saturating_duration_since(executor.now());
            executor.timer(wait).await;
            this.update(cx, |this, cx| this.post_due(&id, cx)).ok();
        }));
    }

    fn post_due(&mut self, id: &HostId, cx: &mut Context<Self>) {
        let visible = visible_leaves(&self.windows, id, cx);
        let now = cx.background_executor().now();
        let Some(host) = self.hosts.get_mut(id) else {
            return;
        };
        let Some(rows) = host.rows(cx) else {
            host.policy.reset();
            host.timer = None;
            return;
        };
        let banners = (host.policy).due(now, rows, |id| visible.contains(&Selection::Agent(id)));
        let handle = host.handle.clone();
        let window_active = self.window_active(cx);
        let scope = self.scope(cx);
        if !window_active && !self.enabled && self.can_offer(cx) {
            let now_ms = crate::sidebar::now_ms();
            for banner in banners.iter().filter(|b| b.in_scope(scope)) {
                let cause = offer::cause_of(&banner.reason, banner.cause_ms, now_ms);
                self.offer
                    .note_away_alert(id.clone(), banner.session, cause);
            }
        }
        let sound = self
            .sounds(cx)
            .and_then(|sounds| policy::burst_sound(&banners, sounds, window_active))
            .cloned();
        if let Some(sound) = sound {
            self.play(&sound, &format!("{} alerts on {id}", banners.len()), now);
        }
        if !self.banners(cx) {
            self.arm(id, cx);
            return;
        }
        // The banner says what the session's peek tells: the start of its
        // reply, or the call an approval waits on.
        let this = cx.entity().downgrade();
        for banner in (banners.into_iter()).filter(|b| !b.visible && b.in_scope(scope)) {
            let what = FetchReq::Peek {
                session: banner.session,
                tail: 0,
                preview: true,
                before: None,
            };
            let of = handle.clone();
            handle.hub().update(cx, |hub, _| {
                hub.fetch_then(what, this.clone(), move |this, _, body, cx| {
                    let preview = match body {
                        Ok(FetchBody::Peek { preview, .. }) => preview,
                        _ => None,
                    };
                    this.post_banner(&of, &banner, preview.as_ref(), cx);
                })
            });
        }
        self.arm(id, cx);
    }

    /// Posts `banner` of host `of` with what `preview` tells, unless its
    /// cause or its server went, its agent came into view or its project was
    /// muted while the peek was fetched.
    fn post_banner(
        &mut self,
        of: &HostHandle,
        banner: &Banner,
        preview: Option<&PeekPreview>,
        cx: &mut Context<Self>,
    ) {
        if of.is_revoked() || !self.banners(cx) {
            return;
        }
        let id = of.id();
        let agent = Selection::Agent(banner.session);
        let Some(rows) = self.hosts.get(id).and_then(|host| host.rows(cx)) else {
            return;
        };
        let Some(Row::Session(row)) = rows.get(&Key::Session { id: banner.session }) else {
            return;
        };
        if row.disposition.is_some()
            || row.effective_attention.as_ref().map(|a| &a.cause_id) != Some(&banner.cause_id)
            || visible_leaves(&self.windows, id, cx).contains(&agent)
            || policy::muted(rows, agent)
        {
            return;
        }
        let (host_label, host_thread) = host_label(id, cx).unzip();
        let shown = content::content_for_host(
            row,
            rows,
            &banner.reason,
            preview,
            host_label.as_deref(),
            host_thread.as_deref(),
        );
        let Some(tag) = self.tag(id, agent) else {
            return;
        };
        let outcome = notify::post(cx, &tag, &shown);
        eprintln!(
            "chasm-app: banner for {} on {id} ({}): {outcome:?}",
            banner.session, banner.cause_id
        );
        if outcome == PostOutcome::Posted
            && let Some(host) = self.hosts.get_mut(id)
        {
            host.posted.agent(banner.session, &banner.cause_id);
        }
        if outcome == PostOutcome::NotAuthorized {
            // Allowed in System Settings since it was last read?
            self.refresh(cx);
        }
    }

    fn raise_window(shell: WindowHandle<Root>, token: Option<String>, cx: &mut App) {
        // Activation may call back into the app.
        cx.defer(move |cx| {
            cx.activate(true);
            shell
                .update(cx, |_, window, _| {
                    #[cfg(target_os = "linux")]
                    activation::activate(window, token.as_deref());
                    #[cfg(not(target_os = "linux"))]
                    {
                        let _ = token;
                        window.activate_window();
                    }
                })
                .ok();
        });
    }

    pub(crate) fn on_click(tag: Tag, token: Option<String>, cx: &mut App) {
        Self::global(cx).update(cx, |this, cx| this.clicked(&tag, token, cx));
    }

    fn clicked(&mut self, tag: &Tag, token: Option<String>, cx: &mut Context<Self>) {
        if cfg!(target_os = "linux") && !self.enabled {
            return;
        }
        if tag.channel() != self.channel {
            eprintln!(
                "chasm-app: ignored a banner of channel {} on channel {}",
                tag.channel(),
                self.channel
            );
            return;
        }
        let Some(target) = decode_target_tag(tag.session()) else {
            return;
        };
        // Ignore clicks targeting a forgotten remote host so they never
        // mutate or focus a similarly named local session.
        if !self.hosts.contains_key(&target.host) {
            eprintln!(
                "chasm-app: ignored banner for forgotten host {}",
                target.host
            );
            return;
        }
        eprintln!("chasm-app: banner clicked for {target:?}");
        self.click = Some(Click {
            target,
            awaited: false,
        });
        self.forward(token, cx);
        self.route_click(cx);
    }

    /// Brings the window forward with the desktop's activation token,
    /// opening one if none is open.
    #[cfg(target_os = "linux")]
    pub(crate) fn bring_forward(token: Option<String>, cx: &mut App) {
        Self::global(cx).update(cx, |this, cx| this.forward(token, cx));
    }

    fn forward(&mut self, token: Option<String>, cx: &mut Context<Self>) {
        if let Some(shell) = self.primary_window(cx) {
            Self::raise_window(shell, token, cx);
        } else {
            // The window comes up, attaches and is raised with the token.
            self.raise = Some(token);
            cx.defer(|cx| {
                cx.activate(true);
                crate::app_window::show(cx, |_, _| {});
            });
        }
    }

    /// Opens the clicked banner's agent once the window is there and its
    /// host's views can show it. A server that hasn't told yet what it runs
    /// shows meanwhile; the click is over once the user leaves it.
    fn route_click(&mut self, cx: &mut Context<Self>) {
        let (Some(shell), Some(click)) = (self.primary_window(cx), &self.click) else {
            return;
        };
        if !click.shows_host() && !self.can_route_click(cx) {
            return;
        }
        // After the window has followed the views that just changed.
        let this = cx.entity().downgrade();
        cx.defer(move |cx| {
            let next = this.update(cx, |this, cx| this.next_click(cx));
            let Some((target, open)) = next.ok().flatten() else {
                return;
            };
            shell
                .update(cx, |root, window, cx| {
                    root.activate_host(target.host.clone(), window, cx);
                    if open && let Some(shell) = root.shell_for(&target.host).cloned() {
                        shell.update(cx, |shell, cx| {
                            shell.open_from_banner(target.value, window, cx)
                        });
                    }
                })
                .ok();
        });
    }

    /// The click to act on now, and whether it can open its agent or shell
    /// or only show its server for now.
    fn next_click(&mut self, cx: &App) -> Option<(Hosted<Selection>, bool)> {
        if self.can_route_click(cx) {
            return self.click.take().map(|click| (click.target, true));
        }
        let click = self.click.as_mut().filter(|click| click.shows_host())?;
        click.awaited = true;
        Some((click.target.clone(), false))
    }

    fn can_route_click(&self, cx: &App) -> bool {
        (self.click.as_ref())
            .and_then(|click| self.hosts.get(&click.target.host))
            .is_some_and(|host| host.can_open(cx))
    }

    /// Turns banners on. On macOS it first explains what they do, as the
    /// system's permission request follows; elsewhere the toggle or
    /// command that asked is intent enough.
    fn ask_to_enable(&mut self, cx: &mut Context<Self>) {
        let Some(shell) = self
            .primary_window(cx)
            .filter(|_| cfg!(target_os = "macos"))
        else {
            self.set_enabled(true, cx);
            return;
        };
        let what = match self.scope(cx) {
            BannerScope::Everything => {
                "when an agent needs you or finishes, or a program in a shell sends a \
                 notification,"
            }
            BannerScope::NeedsYou => "when an agent needs you",
        };
        let detail = format!(
            "Chasm shows a banner {what} while you aren't looking at it. macOS asks for \
             permission the first time."
        );
        // Menu actions run inside the window's update: prompt after it.
        cx.spawn(async move |this, cx| {
            let answer = shell.update(cx, |_, window, cx| {
                window.prompt(
                    PromptLevel::Info,
                    "Turn on notification banners?",
                    Some(&detail),
                    &["Turn On", "Cancel"],
                    cx,
                )
            });
            if let Ok(answer) = answer
                && answer.await == Ok(0)
            {
                this.update(cx, |this, cx| this.set_enabled(true, cx)).ok();
            }
        })
        .detach();
    }

    /// Keeps the choice for the next launch: banners are on while
    /// [`Self::enabled_file`] exists.
    fn store(&self, enabled: bool) -> std::io::Result<()> {
        if enabled {
            std::fs::create_dir_all(self.enabled_file.parent().expect("a data dir"))
                .and_then(|()| std::fs::write(&self.enabled_file, b""))
        } else {
            match std::fs::remove_file(&self.enabled_file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }

    fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.set_enabled_inner(enabled, false, cx);
    }

    fn set_enabled_inner(&mut self, enabled: bool, from_offer: bool, cx: &mut Context<Self>) {
        if let Err(e) = self.store(enabled) {
            eprintln!(
                "chasm-app: can't store the banner choice in {}: {e}",
                self.enabled_file.display()
            );
            self.say("The banner choice couldn't be saved for next time.", cx);
        }
        self.enabled = enabled;
        if enabled && !from_offer {
            self.offer.retire();
        } else if !enabled {
            self.offer.set_asking(false);
        }
        self.publish_offer(cx);
        self.set_menus(cx);
        if enabled {
            self.opt_ins += 1;
            self.opting_in = true;
            let attempt = self.opt_ins;
            let request = notify::opt_in(cx);
            cx.spawn(async move |this, cx| {
                let result = request.await;
                eprintln!("chasm-app: banners turned on: {result:?}");
                this.update(cx, |this, cx| {
                    if this.opt_ins == attempt {
                        this.opted_in(cx);
                    }
                    // The permission read with the request.
                    cx.notify();
                    if !this.enabled || this.opt_ins != attempt {
                        return;
                    }
                    let said = match result {
                        Ok(Status::Authorized { alerts: true, .. }) => {
                            if from_offer {
                                this.offer.retire();
                                this.publish_offer(cx);
                                this.toast("Notification banners are on.", cx);
                            }
                            return;
                        }
                        Ok(_) if cfg!(target_os = "linux") => {
                            if from_offer {
                                this.offer.retire();
                                this.publish_offer(cx);
                            }
                            "Desktop notifications are unavailable."
                        }
                        Ok(Status::Unavailable) => {
                            if from_offer {
                                this.offer.retire();
                                this.publish_offer(cx);
                            }
                            "Banners need Chasm to run as an app bundle."
                        }
                        Ok(_) => {
                            if from_offer {
                                this.offer.retire();
                                this.publish_offer(cx);
                            }
                            this.say_denied(cx);
                            return;
                        }
                        Err(_) => {
                            if from_offer {
                                this.offer.set_asking(false);
                            }
                            // Posting stays off; so do the menu and the
                            // next launch.
                            if let Err(e) = this.store(false) {
                                eprintln!(
                                    "chasm-app: can't remove {}: {e}",
                                    this.enabled_file.display()
                                );
                            }
                            this.enabled = false;
                            this.publish_offer(cx);
                            this.set_menus(cx);
                            if cfg!(target_os = "linux") {
                                "Couldn't enable desktop notifications."
                            } else {
                                "macOS didn't answer the request to show banners."
                            }
                        }
                    };
                    this.say(said, cx);
                })
                .ok();
            })
            .detach();
        } else {
            notify::opt_out(cx);
            self.opted_in(cx);
            if cfg!(target_os = "linux") {
                self.click = None;
                self.raise = None;
            }
            eprintln!("chasm-app: banners turned off");
        }
    }

    /// Whether the system can show banners and banners are currently off.
    fn can_offer(&self, cx: &App) -> bool {
        cfg!(unix) && !self.enabled && offer::status_allows_offer(notify::status(cx))
    }

    /// Publishes the current offer (or `None`) to every chat view.
    fn publish_offer(&self, cx: &mut App) {
        let offer = self.offer.visible_offer(self.enabled, notify::status(cx));
        cx.set_global(BannerOffer {
            offer,
            accept: Self::accept_offer,
            decline: Self::decline_offer,
            freeze_wait: Self::freeze_offer_wait,
        });
    }

    /// Commits a pending away candidate to the first matching chat the user
    /// opens in an active window.
    fn check_offer(&mut self, cx: &mut Context<Self>) {
        if !self.window_active(cx) || !self.can_offer(cx) {
            return;
        }
        let open = open_chats(&self.windows, cx);
        if open.is_empty() {
            return;
        }
        let valid = |host: &HostId, session: SessionId| {
            let Some(rows) = self.hosts.get(host).and_then(|h| h.rows(cx)) else {
                return true;
            };
            matches!(
                rows.get(&Key::Session { id: session }),
                Some(Row::Session(s))
                    if s.disposition.is_none()
                        && !policy::muted(rows, Selection::Agent(session))
            )
        };
        if self.offer.try_commit(&open, valid) {
            self.publish_offer(cx);
        }
    }

    /// Freezes the wait duration of a committed `Waited` offer once the
    /// index shows its open request is gone.
    fn settle_waited_offer(&mut self, id: &HostId, cx: &mut Context<Self>) {
        let (session, since_ms) = match self.offer.state() {
            offer::OfferState::Offered(c) if &c.host == id => match c.cause {
                OfferCause::Waited {
                    since_ms,
                    waited_ms: None,
                } => (c.session, since_ms),
                _ => return,
            },
            _ => return,
        };
        let Some(rows) = self.hosts.get(id).and_then(|h| h.rows(cx)) else {
            return;
        };
        let Some(Row::Session(s)) = rows.get(&Key::Session { id: session }) else {
            return;
        };
        let still_waiting = s.open_request.is_some()
            || !s.open_request_ids.is_empty()
            || s.effective_attention
                .as_ref()
                .is_some_and(|a| offer::is_waiting_reason(&a.reason));
        if !still_waiting {
            let waited = crate::sidebar::now_ms().saturating_sub(since_ms).max(0) as u64;
            if self.offer.freeze_wait(id, session, waited) {
                self.publish_offer(cx);
            }
        }
    }

    fn accept_offer(cx: &mut App) {
        if let Some(notifier) = Self::try_global(cx) {
            notifier.update(cx, |this, cx| this.on_accept_offer(cx));
        }
    }

    fn decline_offer(cx: &mut App) {
        if let Some(notifier) = Self::try_global(cx) {
            notifier.update(cx, |this, cx| this.on_decline_offer(cx));
        }
    }

    fn freeze_offer_wait(host: &HostId, session: SessionId, waited_ms: u64, cx: &mut App) {
        if let Some(notifier) = Self::try_global(cx) {
            notifier.update(cx, |this, cx| {
                if this.offer.freeze_wait(host, session, waited_ms) {
                    this.publish_offer(cx);
                }
            });
        }
    }

    /// Accepts the banner offer directly, skipping `ask_to_enable`'s dialog.
    fn on_accept_offer(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.offer.state(), offer::OfferState::Offered(_)) || self.offer.is_asking() {
            return;
        }
        if notify::status(cx) == Some(Status::NotDetermined) {
            self.offer.set_asking(true);
            self.publish_offer(cx);
        }
        self.set_enabled_inner(true, true, cx);
    }

    /// Declines the banner offer permanently and confirms in a toast.
    fn on_decline_offer(&mut self, cx: &mut Context<Self>) {
        if self.offer.is_asking() {
            return;
        }
        if self.offer.retire() {
            self.publish_offer(cx);
            self.toast("You can turn on notification banners in Settings.", cx);
        }
    }

    /// Dev-control interface for demos and tests (`notifications ...`).
    pub(crate) fn control(args: &[&str], cx: &mut App) -> anyhow::Result<String> {
        use anyhow::{Context as _, bail};
        const USAGE: &str = "usage: notifications state | \
            status unavailable|not-determined|denied|authorized | \
            hold-auth on|off | answer-auth allow|deny | \
            offer finished|needed|waited SECS|waited-open SECS|clear|reset";

        let notifier = Self::try_global(cx).context("the app has no notifier")?;
        match args {
            ["state"] => {}
            ["status", which] => {
                let status = match *which {
                    "unavailable" => Status::Unavailable,
                    "not-determined" => Status::NotDetermined,
                    "denied" => Status::Denied,
                    "authorized" => Status::Authorized {
                        alerts: true,
                        badges: true,
                    },
                    _ => bail!(USAGE),
                };
                if !notify::set_stand_in_status(cx, status) {
                    bail!("notifications stand-in is not active");
                }
                notifier.update(cx, |this, cx| {
                    this.check_offer(cx);
                    this.publish_offer(cx);
                    cx.notify();
                });
            }
            ["hold-auth", which @ ("on" | "off")] => {
                if !notify::set_stand_in_hold_auth(cx, *which == "on") {
                    bail!("notifications stand-in is not active");
                }
            }
            ["answer-auth", which @ ("allow" | "deny")] => {
                let status = if *which == "allow" {
                    Status::Authorized {
                        alerts: true,
                        badges: true,
                    }
                } else {
                    Status::Denied
                };
                if !notify::answer_stand_in_auth(cx, status) {
                    bail!("no held authorization request to answer");
                }
            }
            ["offer", rest @ ..] => match rest {
                ["clear"] => {
                    notifier.update(cx, |this, cx| {
                        this.offer.retire();
                        this.publish_offer(cx);
                    });
                }
                ["reset"] => {
                    notifier.update(cx, |this, cx| {
                        this.set_enabled(false, cx);
                        this.offer.reset();
                        this.publish_offer(cx);
                    });
                }
                ["finished"] | ["needed"] | ["waited", _] | ["waited-open", _] => {
                    if notify::status(cx) == Some(Status::Unavailable) {
                        notify::set_stand_in_status(cx, Status::NotDetermined);
                    }
                    let cause = match rest {
                        ["finished"] => OfferCause::Finished,
                        ["needed"] => OfferCause::NeededYou,
                        ["waited", secs] => {
                            let secs: u64 = secs.parse().context("expected seconds")?;
                            let ms = secs.saturating_mul(1000);
                            let since_ms = crate::sidebar::now_ms().saturating_sub(ms as i64);
                            OfferCause::Waited {
                                since_ms,
                                waited_ms: Some(ms),
                            }
                        }
                        ["waited-open", secs] => {
                            let secs: u64 = secs.parse().context("expected seconds")?;
                            let ms = secs.saturating_mul(1000);
                            let since_ms = crate::sidebar::now_ms().saturating_sub(ms as i64);
                            OfferCause::Waited {
                                since_ms,
                                waited_ms: None,
                            }
                        }
                        _ => unreachable!(),
                    };
                    notifier.update(cx, |this, cx| -> anyhow::Result<()> {
                        let (host, session) = open_chats_any(&this.windows, cx)
                            .into_iter()
                            .next()
                            .context("no chat open")?;
                        if this.enabled {
                            this.set_enabled(false, cx);
                        }
                        this.offer.force_offer(host, session, cause);
                        this.publish_offer(cx);
                        Ok(())
                    })?;
                }
                _ => bail!(USAGE),
            },
            _ => bail!(USAGE),
        }
        Ok(notifier.read(cx).describe(cx))
    }

    fn describe(&self, cx: &App) -> String {
        let status = match notify::status(cx) {
            None => "unknown",
            Some(Status::Unavailable) => "unavailable",
            Some(Status::NotDetermined) => "not-determined",
            Some(Status::Denied) => "denied",
            Some(Status::Authorized { alerts: false, .. }) => "alerts-off",
            Some(Status::Authorized { alerts: true, .. }) => "authorized",
        };
        let offer = match self.offer.state() {
            offer::OfferState::Idle { candidates } if candidates.is_empty() => "idle".to_owned(),
            offer::OfferState::Idle { candidates } => {
                format!("waiting({})", candidates.len())
            }
            offer::OfferState::Offered(c) => {
                let kind = match c.cause {
                    OfferCause::Finished => "finished",
                    OfferCause::NeededYou => "needed",
                    OfferCause::Waited {
                        waited_ms: None, ..
                    } => "waited-open",
                    OfferCause::Waited {
                        waited_ms: Some(_), ..
                    } => "waited",
                };
                format!("offered:{kind}:{}", c.session)
            }
            offer::OfferState::Retired => "retired".to_owned(),
        };
        format!(
            "enabled={} status={status} offer={offer} asking={} stand_in_asking={}",
            self.enabled,
            self.offer.is_asking(),
            notify::stand_in_asking(cx)
        )
    }

    /// Takes up a stored choice at launch. Asking can show the permission
    /// prompt, which only follows the user's own turning banners on: if
    /// macOS doesn't know the app yet, banners wait for that again.
    fn restore(&mut self, cx: &mut Context<Self>) {
        let read = notify::refresh(cx);
        cx.spawn(async move |this, cx| {
            let status = read.await;
            let asked = this.update(cx, |this, cx| {
                cx.notify();
                // Turned off or on again meanwhile, which has its own answer.
                if !this.enabled || this.opt_ins > 0 {
                    return None;
                }
                if status == Status::NotDetermined {
                    eprintln!("chasm-app: banners wait to be turned on again");
                    this.enabled = false;
                    this.set_menus(cx);
                    this.opted_in(cx);
                    return None;
                }
                Some(notify::opt_in(cx))
            });
            if let Ok(Some(asked)) = asked {
                let _ = asked.await;
                this.update(cx, |this, cx| {
                    if this.opt_ins == 0 {
                        this.opted_in(cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn say(&self, text: &'static str, cx: &mut App) {
        if let Some(shell) = self.primary_window(cx) {
            shell
                .update(cx, |root, _, cx| {
                    (root.active_shell().clone()).update(cx, |shell, cx| shell.say(text, cx))
                })
                .ok();
        }
    }

    fn toast(&self, text: &'static str, cx: &mut App) {
        if let Some(shell) = self.primary_window(cx) {
            shell
                .update(cx, |root, _, cx| {
                    (root.active_shell().clone())
                        .update(cx, |shell, cx| shell.toast_banners(text, cx))
                })
                .ok();
        }
    }

    /// Says macOS refuses banners, with a way to System Settings.
    fn say_denied(&self, cx: &mut App) {
        if let Some(shell) = self.primary_window(cx) {
            shell
                .update(cx, |root, _, cx| {
                    (root.active_shell().clone())
                        .update(cx, |shell, cx| shell.say_banners_denied(cx))
                })
                .ok();
        }
    }
}

fn workspace_sounds(view: (&View, bool)) -> Option<&NotificationSounds> {
    let (View::Workspace(view), _) = view else {
        return None;
    };
    Some(&view.config.as_ref()?.notification_sounds)
}

/// The agents and shells of `host` any attached window shows now.
fn visible_leaves(windows: &[AttachedWindow], host: &HostId, cx: &App) -> Vec<Selection> {
    let mut leaves = Vec::new();
    for entry in windows {
        let Some(root) = entry.window.read(cx).ok() else {
            continue;
        };
        let Some(shell) = root.shell_for(host) else {
            continue;
        };
        for leaf in shell.read(cx).visible_leaves() {
            if !leaves.contains(&leaf) {
                leaves.push(leaf);
            }
        }
    }
    leaves
}

/// Open agent chats visible in active windows, focused chat first.
fn open_chats(windows: &[AttachedWindow], cx: &App) -> Vec<(HostId, SessionId)> {
    let mut out = Vec::new();
    for entry in windows.iter().rev() {
        let Some(root) = entry.window.read(cx).ok() else {
            continue;
        };
        let active_shell = root.active_shell().read(cx);
        if !active_shell.window_active() {
            continue;
        }
        if let Some(session) = active_shell.chat_in_view() {
            let pair = (root.active_host().clone(), session);
            if !out.contains(&pair) {
                out.push(pair);
            }
        }
        for shell in root.shells() {
            let shell = shell.read(cx);
            let host = shell.host_id().clone();
            for leaf in shell.visible_leaves() {
                if let Selection::Agent(session) = leaf {
                    let pair = (host.clone(), session);
                    if !out.contains(&pair) {
                        out.push(pair);
                    }
                }
            }
        }
    }
    out
}

/// Open agent chats across all attached windows regardless of active state
/// (for dev-control demos in hidden windows).
fn open_chats_any(windows: &[AttachedWindow], cx: &App) -> Vec<(HostId, SessionId)> {
    let mut out = Vec::new();
    for entry in windows.iter().rev() {
        let Some(root) = entry.window.read(cx).ok() else {
            continue;
        };
        if let Some(session) = root.active_shell().read(cx).chat_in_view() {
            let pair = (root.active_host().clone(), session);
            if !out.contains(&pair) {
                out.push(pair);
            }
        }
    }
    out
}

/// What a banner calls `host`, and what tells its threads from other hosts'.
/// `None` while there is only this machine.
fn host_label(host: &HostId, cx: &App) -> Option<(String, String)> {
    let registry = HostRegistry::try_global(cx)?.read(cx);
    (registry.is_multi_host()).then(|| {
        (
            registry.host_display_name(host).to_owned(),
            host.to_string(),
        )
    })
}

#[cfg(test)]
mod host_tests {
    use chasm_model::SessionId;

    use super::*;

    fn sid(n: u16) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    fn tid(n: u16) -> TerminalId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    #[test]
    fn host_qualified_tags_round_trip_and_stay_disjoint_from_local() {
        let local_agent = Hosted::new(HostId::Local, Selection::Agent(sid(1)));
        let remote_agent = Hosted::new(
            HostId::Remote(ServerId::parse("srv-build").unwrap()),
            Selection::Agent(sid(1)),
        );
        let local_tag = encode_target_tag(&local_agent);
        let remote_tag = encode_target_tag(&remote_agent);
        assert_ne!(local_tag, remote_tag);
        assert_eq!(decode_target_tag(&local_tag), Some(local_agent));
        assert_eq!(decode_target_tag(&remote_tag), Some(remote_agent.clone()));

        let local_term = Hosted::new(HostId::Local, Selection::Terminal(tid(2)));
        let remote_term = Hosted::new(
            HostId::Remote(ServerId::parse("srv-build").unwrap()),
            Selection::Terminal(tid(2)),
        );
        assert_eq!(
            decode_target_tag(&encode_target_tag(&local_term)),
            Some(local_term)
        );
        assert_eq!(
            decode_target_tag(&encode_target_tag(&remote_term)),
            Some(remote_term)
        );

        let id = AutomationKey::parse(&ulid::Ulid(1).to_string()).unwrap();
        let run = RunKey::parse(&ulid::Ulid(2).to_string());
        for host in [HostId::Local, remote_agent.host] {
            for run in [None, run] {
                let of = Hosted::new(host.clone(), Selection::Automation { id, run });
                assert_eq!(decode_target_tag(&encode_target_tag(&of)), Some(of));
            }
        }
    }
}
