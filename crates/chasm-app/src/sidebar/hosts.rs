//! Collapsible per-host section headers and reconnect "While away" summary
//! cards for the multi-host sidebar.
//!
//! When no remote servers are registered, neither host headers nor summaries
//! render, leaving the local-only sidebar unchanged.

use std::rc::Rc;

use chasm_protocol::RemoteActivityKind;
use chasm_ui::fade::Hover;
use chasm_ui::tip::Beside as _;
use chrono::TimeZone as _;
use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, MouseButton, Point, SharedString, Stateful,
    Window, div, prelude::*,
};

use crate::hosts::{
    HostEntry, HostId, HostStatus, RemoteUpdate, RemoteUpdatePhase, ServerId, UpdateHint,
};
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use crate::workspace::Selection;

/// Connection health as shown beside a host section header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostHealth {
    Connected,
    Offline {
        last_synced_ms: Option<i64>,
        explicit: bool,
        /// Why it can't be connected to, if that is known.
        why: Option<String>,
    },
    Connecting,
    IdentityMismatch(String),
    /// Another app is connected to the server.
    InUse,
    Incompatible(String),
    /// An update is installing this app's version on the server.
    Updating(String),
    /// The last update of the server failed.
    UpdateFailed(String),
    /// The same of a server that is connected.
    ConnectedUpdateFailed(String),
    /// The server needs an update that can't be installed from here.
    UpdateBlocked(String),
    /// The protocols differ, and the update belongs on the other side or
    /// in the server's own desktop app.
    UpdateElsewhere {
        this_app: bool,
    },
    CrashLoop(String),
}

impl HostHealth {
    pub fn of(status: &HostStatus, last_synced_ms: Option<i64>) -> Self {
        match status {
            HostStatus::Ready => Self::Connected,
            HostStatus::ExplicitlyDisconnected => Self::Offline {
                last_synced_ms,
                explicit: true,
                why: None,
            },
            HostStatus::Unavailable => Self::Offline {
                last_synced_ms,
                explicit: false,
                why: None,
            },
            HostStatus::Connecting | HostStatus::Synchronizing => Self::Connecting,
            HostStatus::IdentityMismatch(m) => Self::IdentityMismatch(m.to_string()),
            HostStatus::InUse => Self::InUse,
            HostStatus::Incompatible(reason) => Self::Incompatible(format!("{reason:?}")),
            HostStatus::CrashLoop { detail } => Self::CrashLoop(detail.clone()),
        }
    }

    /// The health with what `entry` knows beyond the host's status.
    pub fn with_entry(mut self, entry: &HostEntry, cx: &App) -> Self {
        if let Self::Offline { why, .. } = &mut self {
            *why = entry.offline_reason(cx);
        }
        self.with_update(entry.remote_update())
    }

    /// The health of a remote host whose version the registry is handling
    /// as `update` says.
    pub fn with_update(self, update: &RemoteUpdate) -> Self {
        if let RemoteUpdatePhase::Updating { detail } = update.phase()
            && !matches!(
                self,
                Self::Connected | Self::Offline { explicit: true, .. } | Self::IdentityMismatch(_)
            )
        {
            return Self::Updating(detail.clone());
        }
        match self {
            Self::Connected => match update.hint() {
                UpdateHint::Failed(why) => Self::ConnectedUpdateFailed(why),
                _ => Self::Connected,
            },
            away @ (Self::Offline {
                explicit: false, ..
            }
            | Self::Connecting) => match update.hint() {
                UpdateHint::Failed(why) => Self::UpdateFailed(why),
                _ => away,
            },
            Self::Incompatible(detail) => match update.hint() {
                UpdateHint::Failed(why) => Self::UpdateFailed(why),
                UpdateHint::Blocked(why) => Self::UpdateBlocked(why),
                UpdateHint::ThisApp => Self::UpdateElsewhere { this_app: true },
                UpdateHint::RemoteDesktop => Self::UpdateElsewhere { this_app: false },
                UpdateHint::Updating | UpdateHint::Needed => Self::Incompatible(detail),
            },
            other => other,
        }
    }

    /// True whenever the host should render cached rows read-only with frozen
    /// elapsed timers and static (non-spinning) status glyphs.
    pub fn is_offline(&self) -> bool {
        !matches!(self, Self::Connected | Self::ConnectedUpdateFailed(_))
    }

    #[cfg(test)]
    pub fn is_explicit_disconnect(&self) -> bool {
        matches!(self, Self::Offline { explicit: true, .. })
    }

    /// What a host's bar says of its health, the clearest first and then
    /// what it says with less room. [`Self::status_tip`] tells the rest.
    pub fn status_words(&self) -> &'static [&'static str] {
        match self {
            Self::Connected => &[],
            Self::Offline { explicit: true, .. } => &["Disconnected", "Offline"],
            Self::Offline { .. } => &["Offline"],
            Self::Connecting => &["Connecting…"],
            Self::IdentityMismatch(_) => &["Identity changed", "Changed"],
            Self::InUse => &["In use elsewhere", "In use"],
            Self::Incompatible(_) | Self::UpdateBlocked(_) => &["Update needed", "Outdated"],
            Self::Updating(_) => &["Updating…"],
            Self::UpdateFailed(_) | Self::ConnectedUpdateFailed(_) => &["Update failed", "Failed"],
            Self::UpdateElsewhere { this_app: true } => &["Update this app", "Update app"],
            Self::UpdateElsewhere { this_app: false } => &["Update on server", "Outdated"],
            Self::CrashLoop(_) => &["Error"],
        }
    }

    pub fn status_tip(&self) -> Option<String> {
        match self {
            Self::Connected => None,
            Self::Offline {
                last_synced_ms,
                explicit,
                why,
            } => {
                let state = if *explicit { "Disconnected" } else { "Offline" };
                let synced = last_synced_ms.map_or(String::new(), |ms| {
                    format!(" Last synced {} (local time).", format_local_datetime(ms))
                });
                let next = match explicit {
                    true => "Choose Reconnect to resume.",
                    false => "Will reconnect automatically when reachable.",
                };
                let why = (why.as_ref()).map_or(String::new(), |why| format!("\n{why}"));
                Some(format!("{state}.{synced} {next}{why}"))
            }
            Self::Connecting => Some("Connecting to server…".to_owned()),
            Self::IdentityMismatch(detail) => Some(format!(
                "Server identity mismatch ({detail}). Re-pairing required; pending actions are paused."
            )),
            Self::InUse => Some(crate::hosts::in_use_text("this server")),
            Self::Incompatible(detail) => Some(format!(
                "Protocol incompatible ({detail}). Update required."
            )),
            Self::Updating(detail) => Some(format!(
                "{detail} Agents and terminals on the server keep running."
            )),
            Self::UpdateFailed(detail) | Self::ConnectedUpdateFailed(detail) => Some(format!(
                "{detail}\nRetry from Settings → Servers."
            )),
            Self::UpdateBlocked(detail) => Some(detail.clone()),
            Self::UpdateElsewhere { this_app: true } => Some(
                "The server runs a newer Chasm. Update Chasm on this machine to connect."
                    .to_owned(),
            ),
            Self::UpdateElsewhere { this_app: false } => Some(
                "The server runs the Chasm desktop app. Update Chasm on the server through that app."
                    .to_owned(),
            ),
            Self::CrashLoop(detail) => Some(format!("Daemon error: {detail}")),
        }
    }

    pub fn cold_empty_message(&self, name: &str) -> String {
        match self {
            Self::Connected | Self::ConnectedUpdateFailed(_) => {
                format!("No active sessions on {name}.")
            }
            Self::Offline { explicit: true, .. } => {
                format!("{name} is disconnected. Reconnect to view sessions.")
            }
            Self::Offline { .. } => {
                format!("{name} is offline. Sessions will appear when reachable.")
            }
            Self::Connecting => format!("Connecting to {name}…"),
            Self::IdentityMismatch(_) => {
                format!("{name}'s identity changed. Re-pair before continuing.")
            }
            Self::InUse => format!("{name} is in use elsewhere. Reconnect to view sessions."),
            Self::Incompatible(_) | Self::UpdateFailed(_) | Self::UpdateBlocked(_) => {
                format!("{name} requires an update before connecting.")
            }
            Self::Updating(_) => format!("Updating {name}…"),
            Self::UpdateElsewhere { this_app: true } => {
                format!("{name} runs a newer Chasm. Update this app to connect.")
            }
            Self::UpdateElsewhere { this_app: false } => {
                format!("Update the Chasm desktop app on {name} to connect.")
            }
            Self::CrashLoop(detail) => format!("{name} failed to start: {detail}"),
        }
    }
}

/// Formats unix milliseconds as `HH:MM` in the viewer's local timezone.
pub fn format_local_hhmm(ms: i64) -> String {
    chrono::Local
        .timestamp_millis_opt(ms)
        .single()
        .map_or_else(|| "??:??".to_owned(), |dt| dt.format("%H:%M").to_string())
}

/// Formats unix milliseconds as local date+time for tooltips.
pub fn format_local_datetime(ms: i64) -> String {
    chrono::Local.timestamp_millis_opt(ms).single().map_or_else(
        || "unknown time".to_owned(),
        |dt| dt.format("%Y-%m-%d %H:%M %Z").to_string(),
    )
}

/// Formats unix milliseconds as UTC (server-time reference) for tooltips.
pub fn format_utc_datetime(ms: i64) -> String {
    chrono::Utc.timestamp_millis_opt(ms).single().map_or_else(
        || "unknown time".to_owned(),
        |dt| dt.format("%Y-%m-%d %H:%M UTC").to_string(),
    )
}

/// Formats a viewer-local time with UTC server-time reference in parentheses.
pub fn format_local_with_server_tip(ms: i64) -> String {
    format!(
        "Local: {} · UTC: {}",
        format_local_datetime(ms),
        format_utc_datetime(ms)
    )
}

/// What is right above a host's bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAbove {
    /// The top of the list.
    Nothing,
    /// The bar of a folded host.
    Bar,
    /// The rows of a host.
    Rows,
}

/// Presentation state for one collapsible host section header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostHeaderState {
    pub host: HostId,
    pub name: String,
    pub health: HostHealth,
    pub collapsed: bool,
    pub needs_you: usize,
    pub can_act: bool,
    pub above: HostAbove,
    pub pending_launches: usize,
}

/// Actions emitted from a host section header or "While away" summary.
#[derive(Clone, Debug, PartialEq)]
pub enum HostAction {
    ToggleCollapse(HostId),
    OpenProject(HostId),
    ServerMenu(ServerId, Point<gpui::Pixels>),
    Reconnect(ServerId),
    Settings(ServerId),
    OpenWhileAwayTarget {
        host: HostId,
        target: Selection,
    },
    DismissWhileAway(ServerId),
    ReconnectAndCheckLaunch {
        server_id: ServerId,
        request_id: chasm_protocol::LaunchRequestId,
    },
    CancelLaunch {
        server_id: ServerId,
        request_id: chasm_protocol::LaunchRequestId,
    },
    DismissLaunch(chasm_protocol::LaunchRequestId),
}

/// Callback invoked when the user interacts with a host header or banner.
pub type OnHostAction = Rc<dyn Fn(HostAction, &mut Window, &mut App)>;

/// One clickable entry in a host's "While away" summary card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhileAwayLink {
    pub label: String,
    pub target: Selection,
    pub kind: WhileAwayKind,
    /// The cause for attention it tells of: once that is gone, so is this.
    pub cause: Option<String>,
    pub at_ms: Option<i64>,
    pub expired: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhileAwayKind {
    /// Current unresolved request (approval / question / failure).
    Request,
    /// Coordinator session that launched or received reports.
    Coordinator,
    /// Worker completed while away.
    Completed,
    /// An agent of the user's own finished a turn while away, not read yet.
    Finished,
    /// Worker merged while away.
    Merged,
    /// Worker started while away.
    Started,
}

impl WhileAwayKind {
    pub fn from_activity(kind: &RemoteActivityKind) -> Self {
        match kind {
            RemoteActivityKind::WorkerStarted {} => Self::Started,
            RemoteActivityKind::WorkerCompleted {} => Self::Completed,
            RemoteActivityKind::WorkerMerged {} => Self::Merged,
        }
    }

    pub fn sort_rank(self) -> u8 {
        match self {
            Self::Request => 0,
            Self::Coordinator => 1,
            Self::Merged => 2,
            Self::Finished => 3,
            Self::Completed => 4,
            Self::Started => 5,
        }
    }
}

/// Dismissible summary shown under a remote host header after reconnect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhileAwaySummary {
    pub server_id: ServerId,
    /// Short headline such as `"2 workers merged · 1 question"`.
    pub headline: String,
    /// True when `ActivitySince` returned `truncated == true`.
    pub partial_history: bool,
    /// Current requests first, followed by coordinator / merged / completed.
    pub links: Vec<WhileAwayLink>,
    /// Sessions already counted in this summary's history to prevent duplicate
    /// activity rows across repeated reconnects.
    pub seen_activity_seqs: Vec<u64>,
}

/// A bar's height, its sides, the gap between what it
/// holds, and the sides of its icon, dot and chevron.
const BAR: f32 = 30.;
const BAR_LEFT: f32 = 14.;
const BAR_RIGHT: f32 = 9.;
const BAR_GAP: f32 = 7.;
const BAR_ICON: f32 = 13.;
const DOT: f32 = 6.;
const BAR_CHEVRON: f32 = 20.;
/// The sides of a recovery button, and its width as an icon alone.
const RECOVERY_PAD: f32 = 7.;
const RECOVERY_ICON: f32 = 24.;
/// The most of a host's name that words beside it give way to.
const CLEAR_NAME: f32 = 120.;
/// The least of a host's name that its buttons leave.
const MIN_NAME: f32 = 44.;

/// The widths of what a host's bar may hold beside its icon and chevron.
struct BarParts {
    name: f32,
    /// A connected server's dot, which follows the name.
    dot: bool,
    /// The agents that need the user, said in full and as a number alone.
    needs: Option<(f32, f32)>,
    /// What each of a troubled server's [`HostHealth::status_words`] takes,
    /// which follow its dot.
    trouble: Option<Vec<f32>>,
    /// The label of the button that recovers a server.
    recovery: Option<f32>,
    /// The buttons a hovered bar shows.
    actions: f32,
}

/// How a host's bar fits its room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BarFit {
    /// The agents that need the user are a number alone.
    brief: bool,
    /// Which of the status words show, if any.
    words: Option<usize>,
    /// The recovery button is an icon alone.
    icon_only: bool,
    actions: bool,
}

/// What of `parts` shows in a sidebar `width` wide. The words give way
/// first, for the name to keep [`CLEAR_NAME`]. For it to keep [`MIN_NAME`],
/// a hovered bar's buttons give way to a recovery button, and last that
/// button's label goes.
fn fit_bar(parts: &BarParts, width: f32, hovered: bool) -> BarFit {
    // Less the sidebar's border, and a pixel spare for rounding.
    let room = width - 1. - BAR_LEFT - BAR_ICON - BAR_GAP - BAR_GAP - BAR_CHEVRON - BAR_RIGHT - 1.;
    let name_room = |fit: BarFit| {
        let mut left = room;
        let mut take = |part: f32| left -= part + BAR_GAP;
        if parts.dot {
            take(DOT);
        }
        if let Some((full, brief)) = parts.needs {
            take(if fit.brief { brief } else { full });
        }
        if parts.trouble.is_some() {
            take(DOT);
        }
        if let (Some(words), Some(n)) = (&parts.trouble, fit.words) {
            take(words[n]);
        }
        if let Some(label) = parts.recovery {
            take(if fit.icon_only { RECOVERY_ICON } else { label });
        }
        if fit.actions {
            take(parts.actions);
        }
        left
    };
    let fits = |fit: &BarFit, least: f32| name_room(*fit) >= parts.name.min(least);

    let troubled = parts.trouble.is_some();
    let bare = BarFit {
        brief: true,
        words: None,
        icon_only: false,
        actions: false,
    };
    let words = parts.trouble.as_ref().map_or(0, Vec::len);
    for actions in [true, false] {
        if actions && !hovered {
            continue;
        }
        let bare = BarFit { actions, ..bare };
        let wordy = if troubled {
            (0..words)
                .map(|n| BarFit {
                    words: Some(n),
                    ..bare
                })
                .collect()
        } else {
            vec![BarFit {
                brief: false,
                ..bare
            }]
        };
        if let Some(fit) = wordy.into_iter().find(|fit| fits(fit, CLEAR_NAME)) {
            return fit;
        }
        if fits(&bare, MIN_NAME) || (actions && parts.recovery.is_none()) {
            return bare;
        }
    }
    BarFit {
        icon_only: true,
        ..bare
    }
}

/// The button that recovers a server, by what is wrong with it.
struct Recovery {
    label: &'static str,
    /// What it shows without room for its label.
    glyph: Icon,
    target: String,
    action: HostAction,
}

impl Recovery {
    fn of(server: &ServerId, health: &HostHealth) -> Option<Self> {
        let settings = |label, glyph, target: &str| Self {
            label,
            glyph,
            target: format!("{target}-{server}"),
            action: HostAction::Settings(server.clone()),
        };
        Some(match health {
            HostHealth::Offline { .. }
            | HostHealth::InUse
            | HostHealth::UpdateElsewhere { .. }
            | HostHealth::CrashLoop(_) => Self {
                label: "Reconnect",
                glyph: Icon::Refresh,
                target: format!("host-reconnect-{server}"),
                action: HostAction::Reconnect(server.clone()),
            },
            HostHealth::Incompatible(_)
            | HostHealth::UpdateFailed(_)
            | HostHealth::ConnectedUpdateFailed(_) => {
                settings("Update…", Icon::Update, "host-update")
            }
            HostHealth::UpdateBlocked(_) => settings("Settings", Icon::Sliders, "host-update"),
            HostHealth::IdentityMismatch(_) => settings("Re-pair…", Icon::Sliders, "host-repair"),
            HostHealth::Connected | HostHealth::Connecting | HostHealth::Updating(_) => {
                return None;
            }
        })
    }
}

/// The colour of a server's dot and whether it is filled.
fn health_dot(health: &HostHealth) -> (gpui::Rgba, bool) {
    match health {
        HostHealth::Connected => (style::run(), true),
        HostHealth::Offline { explicit: true, .. } => (style::faint(), false),
        HostHealth::Offline { .. } | HostHealth::Connecting | HostHealth::Updating(_) => {
            (style::wait(), false)
        }
        HostHealth::InUse | HostHealth::UpdateElsewhere { .. } | HostHealth::UpdateBlocked(_) => {
            (style::wait(), true)
        }
        HostHealth::IdentityMismatch(_)
        | HostHealth::Incompatible(_)
        | HostHealth::UpdateFailed(_)
        | HostHealth::ConnectedUpdateFailed(_)
        | HostHealth::CrashLoop(_) => (style::fail(), true),
    }
}

/// Renders the bar that heads a host's section, across a sidebar `width`
/// wide. It has no surface of its own: a line and some room set it apart
/// from the host above, but for folded hosts in a row, which read as one
/// list. A click on it folds or unfolds the section.
pub fn host_header(
    state: &HostHeaderState,
    width: f32,
    on_action: OnHostAction,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let host = &state.host;
    let server = host.remote_id();
    let troubled = server.is_some() && !state.health.status_words().is_empty();
    // The hovered bar lays out its buttons, which a hover style can't do
    // for what is inside it.
    let hover = window.use_keyed_state(
        SharedString::from(format!("host-hovered-{host}")),
        cx,
        |_, _| false,
    );
    let hovered = *hover.read(cx);

    let words = if troubled {
        state.health.status_words()
    } else {
        &[]
    };
    let recovery = server.and_then(|server| Recovery::of(server, &state.health));
    let needs = (state.collapsed && state.needs_you > 0).then_some(state.needs_you);
    let fit = {
        let caption = |text: &str, weight| {
            super::headings::text_width(window, text, style::ty::CAPTION, weight)
        };
        let pill = |text: &str| 2. * 6. + 10. + 4. + caption(text, FontWeight::SEMIBOLD);
        let parts = BarParts {
            // Shaped as one line, as it shows.
            name: super::headings::text_width(
                window,
                &state.name.replace(['\n', '\r'], " "),
                style::ty::LABEL,
                FontWeight::SEMIBOLD,
            ),
            dot: server.is_some() && !troubled,
            needs: needs.map(|n| (pill(&super::headings::needs_text(n)), pill(&n.to_string()))),
            trouble: troubled.then(|| {
                (words.iter())
                    .map(|word| caption(word, FontWeight::NORMAL))
                    .collect()
            }),
            recovery: (recovery.as_ref())
                .map(|r| 2. * RECOVERY_PAD + 2. + caption(r.label, FontWeight::MEDIUM)),
            actions: if server.is_some() { 41. } else { 20. },
        };
        fit_bar(&parts, width, hovered)
    };

    let (dot_color, filled) = health_dot(&state.health);
    let dot = || {
        let id = format!("host-dot-{host}");
        div()
            .debug_selector(move || id)
            .flex_none()
            .size(style::r(DOT))
            .rounded_full()
            .map(|d| match filled {
                true => d.bg(dot_color),
                false => d.border_1().border_color(dot_color),
            })
    };
    let status = fit.words.map(|n| {
        let id = format!("host-status-{host}");
        let color = match &state.health {
            HostHealth::Offline { explicit: true, .. } => style::muted(),
            _ => dot_color,
        };
        div()
            .debug_selector(move || id)
            .flex_none()
            .whitespace_nowrap()
            .ty(style::ty::CAPTION)
            .text_color(color)
            .child(words[n])
    });
    let pill = needs.map(|n| {
        let id = format!("host-needs-{host}");
        div()
            .debug_selector(move || id)
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(4.))
            .h(style::r(18.))
            .px(style::r(6.))
            .rounded(style::radius::R10)
            .bg(style::alpha(style::wait(), 0.14))
            .whitespace_nowrap()
            .ty(style::ty::CAPTION)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(style::wait())
            .child(icon(Icon::StatusApproval, style::icon::I10).text_color(style::wait()))
            .child(SharedString::from(match fit.brief {
                true => n.to_string(),
                false => super::headings::needs_text(n),
            }))
    });
    let recovery = recovery.map(|recovery| {
        let Recovery {
            label,
            glyph,
            target,
            action,
        } = recovery;
        let id = format!("host-recovery-{host}");
        let group = SharedString::from(format!("{id}-button"));
        let on_recover = on_action.clone();
        div()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id)
            .children(crate::dev_control::maybe_target(move || target))
            .group(group.clone())
            .flex_none()
            .h(style::r(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(style::radius::R5)
            .border_1()
            .border_color(style::edge())
            .whitespace_nowrap()
            .ty(style::ty::CAPTION)
            .font_weight(FontWeight::MEDIUM)
            .text_color(style::text2())
            .cursor_pointer()
            .hover(|s| s.bg(style::stripe()).text_color(style::strong()))
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_recover(action.clone(), window, cx);
            })
            .map(|d| match fit.icon_only {
                false => d.px(style::r(RECOVERY_PAD)).child(label),
                true => d
                    .w(style::r(RECOVERY_ICON))
                    .tooltip_beside(move |_, cx| crate::tooltip::text(label, cx))
                    .child(
                        icon(glyph, style::icon::I12)
                            .text_color(style::text2())
                            .group_hover(group, |s| s.text_color(style::strong())),
                    ),
            })
    });
    let actions = fit.actions.then(|| bar_actions(state, &on_action));

    let name_color = match () {
        _ if hovered => style::strong(),
        _ if troubled && state.health.is_offline() => style::muted(),
        _ => style::text2(),
    };
    let glyph = match server {
        Some(_) => Icon::Server,
        None => Icon::Laptop,
    };
    let chevron = match state.collapsed {
        true => Icon::ChevronRight,
        false => Icon::ChevronDown,
    };
    let row = div()
        .h(style::r(BAR))
        .pl(style::r(BAR_LEFT))
        .pr(style::r(BAR_RIGHT))
        .flex()
        .items_center()
        .gap(style::r(BAR_GAP))
        .child(
            icon(glyph, style::icon::I13)
                .flex_none()
                .text_color(style::faint()),
        )
        .child({
            let id = format!("host-name-{host}");
            div()
                .debug_selector(move || id)
                .min_w_0()
                .truncate()
                .ty(style::ty::LABEL)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(name_color)
                .child(SharedString::from(state.name.clone()))
        })
        .children((server.is_some() && !troubled).then(dot))
        // What follows is at the bar's end. Its own gap makes up for the
        // one this adds.
        .child(div().flex_1().ml(style::r(-BAR_GAP)))
        .children(pill)
        .children(troubled.then(dot))
        .children(status)
        // Before the recovery button, which so stays under a pointer that
        // comes to press it.
        .children(actions)
        .children(recovery)
        .child({
            let id = format!("host-fold-{host}");
            super::headings::fold_chevron(chevron)
                .mx_0()
                .flex_none()
                // An open host's rows show that it is open.
                .when(!state.collapsed && !hovered, |d| d.opacity(0.))
                .id(SharedString::from(id.clone()))
                .children(crate::dev_control::maybe_target(|| id.clone()))
                .debug_selector(move || id)
        });

    let id = format!("host-header-{host}");
    let toggle = HostAction::ToggleCollapse(host.clone());
    let on_toggle = on_action.clone();
    let bar = div()
        .id(SharedString::from(id.clone()))
        .children(crate::dev_control::maybe_target(|| id.clone()))
        .debug_selector(move || id)
        .w_full()
        .overflow_hidden()
        .cursor_pointer()
        .on_hover(move |on, _, cx| {
            hover.update(cx, |hovered, cx| {
                if *hovered != *on {
                    *hovered = *on;
                    cx.notify();
                }
            });
        })
        .when_some(state.health.status_tip(), |d, tip| {
            let tip = SharedString::from(tip);
            d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        })
        // As on a project's heading, a click folds or unfolds it.
        .on_click(move |_: &ClickEvent, window, cx| on_toggle(toggle.clone(), window, cx))
        .when_some(server.cloned(), |d, server| {
            d.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                let action = HostAction::ServerMenu(server.clone(), event.position);
                on_action(action, window, cx);
            })
        })
        .child(row);
    let apart = match state.above {
        HostAbove::Nothing => false,
        HostAbove::Bar => !state.collapsed,
        HostAbove::Rows => true,
    };
    let line = apart.then(|| {
        let id = format!("host-line-{host}");
        div()
            .debug_selector(move || id)
            .w_full()
            .h(gpui::px(1.))
            .mt(style::r(10.))
            .mb(style::r(4.))
            .bg(style::border())
    });
    div().w_full().flex().flex_col().children(line).child(bar)
}

/// The buttons of a hovered bar.
fn bar_actions(state: &HostHeaderState, on_action: &OnHostAction) -> Div {
    let host = &state.host;
    let fade = SharedString::from(format!("host-buttons-{host}"));
    let settings = host.remote_id().map(|server| {
        let on_settings = on_action.clone();
        let action = HostAction::Settings(server.clone());
        header_action_btn(
            SharedString::from(format!("host-settings-{server}")),
            Icon::Sliders,
            "Server settings",
        )
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_settings(action.clone(), window, cx);
        })
    });
    let can_open = state.can_act && !state.health.is_offline();
    let on_open = on_action.clone();
    let action = HostAction::OpenProject(host.clone());
    let open = header_action_btn(
        SharedString::from(format!("host-open-project-{host}")),
        Icon::FolderPlus,
        &format!("Open project on {}…", state.name),
    )
    // Disabled, it still keeps its click from folding the host.
    .when(!can_open, |d| d.opacity(0.45))
    .on_click(move |_: &ClickEvent, window, cx| {
        cx.stop_propagation();
        if can_open {
            on_open(action.clone(), window, cx);
        }
    });
    let buttons = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(gpui::px(1.))
        .child(Hover::appearance(fade.clone()))
        .children(settings)
        .child(open);
    Hover::appearing(buttons, &fade)
}

fn header_action_btn(id: SharedString, glyph: Icon, tip: &str) -> Stateful<Div> {
    let tip = SharedString::from(tip.to_owned());
    let group = SharedString::from(format!("{id}-button"));
    let target = id.clone();
    div()
        .id(id)
        .debug_selector({
            let id = target.clone();
            move || id.to_string()
        })
        .children(crate::dev_control::maybe_target(|| target.to_string()))
        .group(group.clone())
        .flex_none()
        .w(style::r(20.))
        .h(style::r(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R4)
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(|s| s.bg(style::sel()).border_color(style::edge()))
        .active(|s| s.bg(style::press()).border_color(style::edge()))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        // An SVG takes no colour from its parent's text.
        .child(
            icon(glyph, style::icon::I12)
                .text_color(style::muted())
                .group_hover(group, |s| s.text_color(style::text())),
        )
}

/// A card under a host's heading: launch progress or what happened while
/// the host was away. It is inset like the rows beneath it.
pub fn host_card() -> Div {
    div()
        .ml(style::r(6.))
        .mr(style::r(6.))
        .my(style::r(4.))
        .px(style::r(10.))
        .py(style::r(8.))
        .flex()
        .flex_col()
        .gap(style::r(3.))
        .rounded(style::radius::R6)
        .border_1()
        .border_color(style::border())
        .bg(style::panel_low())
}

/// A small text button in a [`host_card`]; `primary` gives it an outline.
pub fn card_action(id: SharedString, label: &'static str, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(style::r(20.))
        .px(style::r(6.))
        .flex()
        .items_center()
        .rounded(style::radius::R5)
        .ty(style::ty::CAPTION)
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .when(primary, |d| {
            d.border_1()
                .border_color(style::edge())
                .text_color(style::text())
        })
        .when(!primary, |d| d.text_color(style::muted()))
        .hover(|s| s.bg(style::hover()).text_color(style::strong()))
        .child(label)
}

/// Renders the compact dismissible "While away" summary beneath a remote
/// host header after reconnect.
pub fn while_away_banner(
    host: &HostId,
    summary: &WhileAwaySummary,
    on_action: OnHostAction,
) -> Div {
    let dismiss_srv = summary.server_id.clone();
    let on_dismiss = on_action.clone();
    let links: Vec<AnyElement> = summary
        .links
        .iter()
        .enumerate()
        .map(|(ix, link)| {
            let color = if link.expired {
                style::faint()
            } else {
                match link.kind {
                    WhileAwayKind::Request => style::wait(),
                    WhileAwayKind::Merged => style::merged(),
                    WhileAwayKind::Completed | WhileAwayKind::Finished => style::done(),
                    WhileAwayKind::Coordinator => style::accent(),
                    WhileAwayKind::Started => style::muted(),
                }
            };
            let target = link.target;
            let link_host = host.clone();
            let on_open = on_action.clone();
            let time_tag = link.at_ms.map(format_local_hhmm);
            let tip = link.at_ms.map(format_local_with_server_tip);
            div()
                .id(SharedString::from(format!(
                    "while-away-link-{}-{ix}",
                    summary.server_id
                )))
                .h(style::r(22.))
                .px(style::r(4.))
                .mx(style::r(-4.))
                .flex()
                .items_center()
                .gap(style::r(7.))
                .rounded(style::radius::R5)
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .when_some(tip, |d, tip| {
                    let tip = SharedString::from(tip);
                    // Not over the rows below.
                    d.tooltip_right(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                })
                .on_click(move |_: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    on_open(
                        HostAction::OpenWhileAwayTarget {
                            host: link_host.clone(),
                            target,
                        },
                        window,
                        cx,
                    );
                })
                .child(
                    div()
                        .flex_none()
                        .size(style::r(6.))
                        .rounded_full()
                        .bg(color),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .ty(style::ty::LABEL)
                        .text_color(if link.expired {
                            style::muted()
                        } else {
                            style::text()
                        })
                        .child(SharedString::from(link.label.clone())),
                )
                .children(link.expired.then(|| {
                    div()
                        .flex_none()
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child("expired")
                }))
                .children(time_tag.map(|t| {
                    div()
                        .flex_none()
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(SharedString::from(t))
                }))
                .into_any_element()
        })
        .collect();

    host_card()
        .child(
            div()
                .flex()
                .items_center()
                .gap(style::r(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .ty(style::ty::LABEL)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(style::text())
                        .child("While away"),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "while-away-dismiss-{}",
                            summary.server_id
                        )))
                        .flex_none()
                        .size(style::r(18.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(style::radius::R4)
                        .text_color(style::faint())
                        .cursor_pointer()
                        .hover(|s| s.bg(style::hover()).text_color(style::text()))
                        .tooltip_beside(|_, cx| crate::tooltip::text("Dismiss", cx))
                        .on_click(move |_: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            on_dismiss(
                                HostAction::DismissWhileAway(dismiss_srv.clone()),
                                window,
                                cx,
                            );
                        })
                        .child(icon(Icon::X, style::icon::I10)),
                ),
        )
        .child(
            div()
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .child(SharedString::from(crate::sheet::sentence_case(
                    &summary.headline,
                ))),
        )
        .when(summary.partial_history, |d| {
            d.child(
                div()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child("Older events were pruned on the server."),
            )
        })
        .when(!links.is_empty(), |d| {
            d.child(div().pt(style::r(2.)).flex().flex_col().children(links))
        })
}

/// Builds a concise headline such as `"2 workers merged · 1 question"` from
/// current attention requests and newly observed activity rows.
#[allow(clippy::too_many_arguments)]
pub fn build_while_away_headline(
    merged: usize,
    completed: usize,
    agents_finished: usize,
    started: usize,
    questions: usize,
    approvals: usize,
    agents_failed: usize,
    other_requests: usize,
) -> String {
    let mut parts = Vec::new();
    let noun = |n: usize, s: &'static str, p: &'static str| if n == 1 { s } else { p };
    if approvals > 0 {
        parts.push(format!(
            "{approvals} {}",
            noun(approvals, "approval", "approvals")
        ));
    }
    if questions > 0 {
        parts.push(format!(
            "{questions} {}",
            noun(questions, "question", "questions")
        ));
    }
    if agents_failed > 0 {
        parts.push(format!(
            "{agents_failed} {} failed",
            noun(agents_failed, "agent", "agents")
        ));
    }
    if other_requests > 0 {
        parts.push(format!(
            "{other_requests} {}",
            noun(other_requests, "request", "requests")
        ));
    }
    if merged > 0 {
        parts.push(format!(
            "{merged} {} merged",
            noun(merged, "worker", "workers")
        ));
    }
    if agents_finished > 0 {
        parts.push(format!(
            "{agents_finished} {} finished",
            noun(agents_finished, "agent", "agents")
        ));
    }
    if completed > 0 {
        parts.push(format!(
            "{completed} {} finished",
            noun(completed, "worker", "workers")
        ));
    }
    if started > 0 && merged == 0 && completed == 0 && agents_finished == 0 {
        parts.push(format!(
            "{started} {} started",
            noun(started, "worker", "workers")
        ));
    }
    if parts.is_empty() {
        "caught up".to_owned()
    } else {
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn a_shortened_status_is_told_whole_by_its_tooltip() {
        assert!(HostHealth::Connected.status_words().is_empty());
        assert_eq!(HostHealth::Connected.status_tip(), None);
        assert!(!HostHealth::Connected.is_offline());

        let off = offline(true);
        assert!(off.is_offline());
        assert!(off.is_explicit_disconnect());
        assert_eq!(off.status_words(), ["Disconnected", "Offline"]);
        assert!(off.status_tip().unwrap().contains("Last synced "));
        assert_eq!(
            off.cold_empty_message("build"),
            "build is disconnected. Reconnect to view sessions."
        );
    }

    #[test]
    fn a_server_that_an_update_left_offline_says_so() {
        use crate::hosts::RemoteUpdate;

        let failed = RemoteUpdate::failed("Couldn't update build: why.\nstatus 1");
        for status in [HostStatus::Unavailable, HostStatus::Connecting] {
            let health = HostHealth::of(&status, None).with_update(&failed);
            assert_eq!(health.status_words()[0], "Update failed");
            assert!(health.status_tip().unwrap().contains("status 1"));
        }
        let off = HostStatus::ExplicitlyDisconnected;
        let health = HostHealth::of(&off, None).with_update(&failed);
        assert_eq!(health.status_words()[0], "Disconnected");
        assert!(health.is_explicit_disconnect());
    }

    #[test]
    fn a_connected_server_whose_update_failed_says_so_and_stays_usable() {
        let failed = crate::hosts::RemoteUpdate::failed("Couldn't update build: why.");
        let health = HostHealth::of(&HostStatus::Ready, None).with_update(&failed);
        assert_eq!(health.status_words()[0], "Update failed");
        assert!(health.status_tip().unwrap().contains("why."));
        assert!(!health.is_offline());
        assert_eq!(
            Recovery::of(&server(), &health).map(|r| r.label),
            Some("Update…")
        );
        let settings = crate::servers::server_status_label(&HostStatus::Ready, &failed, 0).0;
        assert_eq!(settings, "Connected · update failed");
    }

    #[test]
    fn a_server_in_use_elsewhere_never_asks_for_an_update() {
        use crate::hosts::RemoteUpdate;
        use chasm_client::{ConnState, Event, Incompatible};

        let mut state = crate::sync::state::SyncState::default();
        state.apply(Event::State(ConnState::Incompatible(
            Incompatible::Refused(chasm_protocol::Refusal::UiLocked {}),
        )));
        let status = HostStatus::from_state(&state);
        assert_eq!(status, HostStatus::InUse);
        let update = RemoteUpdate::default();
        let health = HostHealth::of(&status, None).with_update(&update);
        assert_eq!(health.status_words(), ["In use elsewhere", "In use"]);
        let settings = crate::servers::server_status_label(&status, &update, 0).0;
        assert_eq!(settings, "In use elsewhere");
        for text in [
            health.status_tip().unwrap(),
            health.cold_empty_message("build"),
        ] {
            assert!(text.contains("econnect"), "{text}");
            assert!(!text.to_lowercase().contains("update"), "{text}");
        }
    }

    #[test]
    fn headline_orders_requests_before_worker_activity() {
        assert_eq!(
            build_while_away_headline(2, 1, 0, 3, 1, 0, 0, 0),
            "1 question · 2 workers merged · 1 worker finished"
        );
        assert_eq!(
            build_while_away_headline(0, 0, 0, 2, 0, 0, 0, 0),
            "2 workers started"
        );
        assert_eq!(
            build_while_away_headline(0, 0, 0, 0, 0, 0, 0, 0),
            "caught up"
        );
    }

    struct Harness {
        state: HostHeaderState,
        width: f32,
        on_action: OnHostAction,
    }

    impl gpui::Render for Harness {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let on_action = self.on_action.clone();
            // As wide as the sidebar inside its border, and away from the
            // corner, where the pointer rests.
            div()
                .pt(gpui::px(40.))
                .w(gpui::px(self.width - 1.))
                .child(host_header(&self.state, self.width, on_action, window, cx))
        }
    }

    type Emitted = Rc<RefCell<Vec<HostAction>>>;

    fn show(
        state: HostHeaderState,
        width: f32,
        cx: &mut gpui::TestAppContext,
    ) -> (Emitted, &mut gpui::VisualTestContext) {
        let emitted = Emitted::default();
        let sink = emitted.clone();
        let (_, cx) = cx.add_window_view(|_, _| Harness {
            state,
            width,
            on_action: Rc::new(move |act, _, _| sink.borrow_mut().push(act)),
        });
        (emitted, cx)
    }

    fn server() -> ServerId {
        ServerId::parse("srv-1").unwrap()
    }

    fn header_state(host: HostId, health: HostHealth) -> HostHeaderState {
        HostHeaderState {
            host,
            name: "chasm-remote-test".into(),
            health,
            collapsed: false,
            needs_you: 0,
            can_act: true,
            above: HostAbove::Nothing,
            pending_launches: 0,
        }
    }

    /// Where the part `name` of `host`'s bar is, if it shows.
    fn part(
        cx: &mut gpui::VisualTestContext,
        name: &str,
        host: &HostId,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        cx.debug_bounds(format!("{name}-{host}").leak())
    }

    fn hover(cx: &mut gpui::VisualTestContext, at: Point<gpui::Pixels>) {
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn offline(explicit: bool) -> HostHealth {
        HostHealth::Offline {
            last_synced_ms: Some(1_700_000_000_000),
            explicit,
            why: None,
        }
    }

    /// The narrowest sidebar, that of the largest text.
    fn narrowest() -> f32 {
        let zoom = f32::from(chasm_config::Ui::MAX_TEXT_SIZE) / 14.;
        crate::sidebar::width(zoom, 0.)
    }

    #[gpui::test]
    fn what_a_bar_holds_stays_apart_and_inside_it(cx: &mut gpui::TestAppContext) {
        let remote = HostId::Remote(server());
        let states = [
            (HostId::Local, HostHealth::Connected),
            (remote.clone(), HostHealth::Connected),
            (remote.clone(), offline(false)),
            (remote.clone(), offline(true)),
            (remote.clone(), HostHealth::Connecting),
            (remote.clone(), HostHealth::Updating("Copying.".into())),
            (remote.clone(), HostHealth::InUse),
            (remote.clone(), HostHealth::Incompatible("old".into())),
            (remote.clone(), HostHealth::UpdateFailed("why".into())),
            (
                remote.clone(),
                HostHealth::ConnectedUpdateFailed("why".into()),
            ),
            (remote.clone(), HostHealth::UpdateBlocked("why".into())),
            (
                remote.clone(),
                HostHealth::UpdateElsewhere { this_app: true },
            ),
            (
                remote.clone(),
                HostHealth::UpdateElsewhere { this_app: false },
            ),
            (remote.clone(), HostHealth::IdentityMismatch("id".into())),
            (remote, HostHealth::CrashLoop("why".into())),
        ];
        for (host, health) in states {
            for name in [
                "ci",
                "chasm-remote-test",
                "build-runner-eu-central-1.example",
            ] {
                for (width, needs_you) in [336., 240., narrowest()]
                    .into_iter()
                    .flat_map(|w| [(w, 0), (w, 1), (w, 12)])
                {
                    let state = HostHeaderState {
                        name: name.into(),
                        collapsed: needs_you > 0,
                        needs_you,
                        ..header_state(host.clone(), health.clone())
                    };
                    let (_, cx) = show(state, width, cx);
                    for hovered in [false, true] {
                        let bar = part(cx, "host-header", &host).unwrap();
                        if hovered {
                            hover(cx, bar.center());
                        }
                        let case = format!("{health:?} {name} {width} {needs_you} {hovered}");
                        let mut shown = Vec::new();
                        for part_name in [
                            "host-name",
                            "host-needs",
                            "host-dot",
                            "host-status",
                            "host-settings",
                            "host-open-project",
                            "host-recovery",
                            "host-fold",
                        ] {
                            let found = match part_name {
                                "host-settings" => cx.debug_bounds("host-settings-srv-1"),
                                _ => part(cx, part_name, &host),
                            };
                            shown.extend(found.map(|bounds| (part_name, bounds)));
                        }
                        shown.sort_by_key(|(_, bounds)| bounds.left());
                        for pair in shown.windows(2) {
                            assert!(
                                pair[0].1.right() <= pair[1].1.left(),
                                "{case}: {:?} covers {:?}",
                                pair[0],
                                pair[1]
                            );
                        }
                        for (part_name, bounds) in &shown {
                            assert!(
                                bounds.left() >= bar.left() && bounds.right() <= bar.right(),
                                "{case}: {part_name} is outside"
                            );
                            assert!(
                                bounds.top() >= bar.top() && bounds.bottom() <= bar.bottom(),
                                "{case}: {part_name} is outside"
                            );
                        }
                        let has = |name: &str| shown.iter().any(|(n, _)| *n == name);
                        let shown_name = shown.iter().find(|(n, _)| *n == "host-name").unwrap().1;
                        let least = match () {
                            _ if name == "ci" => 1.,
                            _ if hovered => 30.,
                            _ => 40.,
                        };
                        assert!(
                            shown_name.size.width >= gpui::px(least),
                            "{case}: {shown_name:?}"
                        );
                        assert_eq!(has("host-needs"), needs_you > 0, "{case}");
                        if !hovered {
                            assert!(!has("host-open-project"), "{case}");
                        } else if !health.is_offline() && !has("host-recovery") {
                            assert!(has("host-open-project"), "{case}");
                        }
                    }
                }
            }
        }
    }

    #[gpui::test]
    fn a_server_with_trouble_says_so_and_recovers(cx: &mut gpui::TestAppContext) {
        let host = HostId::Remote(server());
        for (health, expected) in [
            (
                HostHealth::Incompatible("too old".into()),
                HostAction::Settings(server()),
            ),
            (offline(true), HostAction::Reconnect(server())),
            (HostHealth::InUse, HostAction::Reconnect(server())),
            (
                HostHealth::IdentityMismatch("changed".into()),
                HostAction::Settings(server()),
            ),
        ] {
            for width in [336., narrowest()] {
                let state = HostHeaderState {
                    name: "build".into(),
                    ..header_state(host.clone(), health.clone())
                };
                let (emitted, cx) = show(state, width, cx);
                if width == 336. {
                    assert!(part(cx, "host-status", &host).is_some(), "{health:?}");
                }
                let button = part(cx, "host-recovery", &host).unwrap();
                hover(cx, button.center());
                // It stays under the pointer that came for it.
                assert_eq!(part(cx, "host-recovery", &host), Some(button), "{health:?}");
                cx.simulate_click(button.center(), gpui::Modifiers::none());
                assert_eq!(emitted.take(), vec![expected.clone()]);
            }
        }
    }

    #[gpui::test]
    fn each_click_on_a_host_folds_it_but_those_on_its_buttons(cx: &mut gpui::TestAppContext) {
        let remote = HostId::Remote(server());
        for (host, can_act) in [
            (HostId::Local, true),
            (remote.clone(), true),
            (remote, false),
        ] {
            let state = HostHeaderState {
                name: "build".into(),
                can_act,
                ..header_state(host.clone(), HostHealth::Connected)
            };
            let (emitted, cx) = show(state, 240., cx);
            let fold = HostAction::ToggleCollapse(host.clone());
            let click = |cx: &mut gpui::VisualTestContext, position, click_count| {
                hover(cx, position);
                cx.simulate_event(gpui::MouseDownEvent {
                    position,
                    click_count,
                    ..Default::default()
                });
                cx.simulate_event(gpui::MouseUpEvent {
                    position,
                    click_count,
                    ..Default::default()
                });
            };

            // On the chevron, the name or the empty space after it.
            let bar = part(cx, "host-header", &host).unwrap();
            let chevron = part(cx, "host-fold", &host).unwrap();
            let name = part(cx, "host-name", &host).unwrap();
            for at in [chevron.center(), name.center(), bar.center()] {
                click(cx, at, 1);
                click(cx, at, 2);
                assert_eq!(emitted.take(), vec![fold.clone(), fold.clone()]);
            }

            let open = part(cx, "host-open-project", &host).unwrap().center();
            click(cx, open, 1);
            let expected = can_act.then(|| HostAction::OpenProject(host.clone()));
            assert_eq!(emitted.take(), Vec::from_iter(expected));
            if !host.is_local() {
                let settings = cx.debug_bounds("host-settings-srv-1").unwrap().center();
                click(cx, settings, 1);
                assert_eq!(emitted.take(), vec![HostAction::Settings(server())]);
                cx.simulate_event(gpui::MouseDownEvent {
                    button: MouseButton::Right,
                    position: name.center(),
                    click_count: 1,
                    ..Default::default()
                });
                assert_eq!(
                    emitted.take(),
                    vec![HostAction::ServerMenu(server(), name.center())]
                );
            }
        }
    }
}
