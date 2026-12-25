//! Collapsible per-host section headers and reconnect "While away" summary
//! cards for the multi-host sidebar.
//!
//! When no remote servers are registered, neither host headers nor summaries
//! render, leaving the local-only sidebar unchanged.

use std::rc::Rc;

use chasm_model::SessionId;
use chasm_protocol::RemoteActivityKind;
use chasm_ui::fade::Hover;
use chasm_ui::tip::Beside as _;
use chrono::TimeZone as _;
use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, MouseButton, Point, SharedString, Stateful,
    Window, div, prelude::*,
};

use crate::hosts::{HostId, HostStatus, RemoteUpdate, RemoteUpdatePhase, ServerId, UpdateHint};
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
    },
    Connecting,
    IdentityMismatch(String),
    Incompatible(String),
    /// An update is installing this app's version on the server.
    Updating(String),
    /// The last update of the server failed.
    UpdateFailed(String),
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
            },
            HostStatus::Unavailable => Self::Offline {
                last_synced_ms,
                explicit: false,
            },
            HostStatus::Connecting | HostStatus::Synchronizing => Self::Connecting,
            HostStatus::IdentityMismatch(m) => Self::IdentityMismatch(m.to_string()),
            HostStatus::Incompatible(reason) => Self::Incompatible(format!("{reason:?}")),
            HostStatus::CrashLoop { detail } => Self::CrashLoop(detail.clone()),
        }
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
        !matches!(self, Self::Connected)
    }

    #[cfg(test)]
    pub fn is_explicit_disconnect(&self) -> bool {
        matches!(self, Self::Offline { explicit: true, .. })
    }

    pub fn status_text(&self) -> Option<String> {
        let synced = |ms: &Option<i64>| {
            ms.map(|ms| format!(" · Last synced {}", format_local_hhmm(ms)))
                .unwrap_or_default()
        };
        match self {
            Self::Connected => None,
            Self::Offline {
                last_synced_ms,
                explicit: true,
            } => Some(format!("Disconnected{}", synced(last_synced_ms))),
            Self::Offline {
                last_synced_ms,
                explicit: false,
            } => Some(format!("Offline{}", synced(last_synced_ms))),
            Self::Connecting => Some("Connecting…".to_owned()),
            Self::IdentityMismatch(_) => Some("Identity changed".to_owned()),
            Self::Incompatible(_) => Some("Update needed".to_owned()),
            Self::Updating(_) => Some("Updating…".to_owned()),
            Self::UpdateFailed(_) => Some("Update failed".to_owned()),
            Self::UpdateBlocked(_) => Some("Update needed".to_owned()),
            Self::UpdateElsewhere { this_app: true } => Some("Update this app".to_owned()),
            Self::UpdateElsewhere { this_app: false } => Some("Update on server".to_owned()),
            Self::CrashLoop(_) => Some("Error".to_owned()),
        }
    }

    pub fn status_tip(&self) -> Option<String> {
        match self {
            Self::Connected => None,
            Self::Offline {
                explicit: true,
                last_synced_ms: Some(ms),
            } => Some(format!(
                "Disconnected. Last synced {} (local time). Choose Reconnect to resume.",
                format_local_datetime(*ms)
            )),
            Self::Offline {
                explicit: true,
                last_synced_ms: None,
            } => Some("Disconnected. Choose Reconnect to resume.".to_owned()),
            Self::Offline {
                explicit: false,
                last_synced_ms: Some(ms),
            } => Some(format!(
                "Offline. Last synced {} (local time). Will reconnect automatically when reachable.",
                format_local_datetime(*ms)
            )),
            Self::Offline {
                explicit: false,
                last_synced_ms: None,
            } => Some("Offline. Will reconnect automatically when reachable.".to_owned()),
            Self::Connecting => Some("Connecting to server…".to_owned()),
            Self::IdentityMismatch(detail) => Some(format!(
                "Server identity mismatch ({detail}). Re-pairing required; pending actions are paused."
            )),
            Self::Incompatible(detail) => Some(format!(
                "Protocol incompatible ({detail}). Update required."
            )),
            Self::Updating(detail) => Some(format!(
                "{detail} Agents and terminals on the server keep running."
            )),
            Self::UpdateFailed(detail) => Some(format!(
                "{detail} Retry from Settings → Servers."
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
            Self::Connected => format!("No active sessions on {name}."),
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

/// Presentation state for one collapsible host section header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostHeaderState {
    pub host: HostId,
    pub name: String,
    pub health: HostHealth,
    pub collapsed: bool,
    pub needs_you: usize,
    pub can_act: bool,
    pub is_first: bool,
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
            Self::Completed => 3,
            Self::Started => 4,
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
    pub seen_request_causes: Vec<(SessionId, String)>,
}

/// Renders one collapsible host section header.
pub fn host_header(state: &HostHeaderState, on_action: OnHostAction) -> Stateful<Div> {
    let group_name = SharedString::from(format!("host-hdr-{}", state.host));
    let is_remote = !state.host.is_local();
    let chevron = if state.collapsed {
        Icon::ChevronRight
    } else {
        Icon::ChevronDown
    };
    let toggle_host = state.host.clone();
    let on_toggle = on_action.clone();
    let on_new = on_action.clone();
    let new_host = state.host.clone();

    let status_dot = match &state.health {
        HostHealth::Connected if is_remote => Some(
            div()
                .flex_none()
                .size(style::r(6.))
                .rounded_full()
                .bg(style::run())
                .into_any_element(),
        ),
        HostHealth::Connected => None,
        HostHealth::Offline { explicit, .. } => Some(
            div()
                .flex_none()
                .size(style::r(6.))
                .rounded_full()
                .border_1()
                .border_color(if *explicit {
                    style::faint()
                } else {
                    style::wait()
                })
                .into_any_element(),
        ),
        HostHealth::Connecting | HostHealth::Updating(_) => Some(
            div()
                .flex_none()
                .size(style::r(6.))
                .rounded_full()
                .border_1()
                .border_color(style::wait())
                .into_any_element(),
        ),
        HostHealth::UpdateElsewhere { .. } | HostHealth::UpdateBlocked(_) => Some(
            div()
                .flex_none()
                .size(style::r(6.))
                .rounded_full()
                .bg(style::wait())
                .into_any_element(),
        ),
        HostHealth::IdentityMismatch(_)
        | HostHealth::Incompatible(_)
        | HostHealth::UpdateFailed(_)
        | HostHealth::CrashLoop(_) => Some(
            div()
                .flex_none()
                .size(style::r(6.))
                .rounded_full()
                .bg(style::fail())
                .into_any_element(),
        ),
    };

    let status_text = if is_remote {
        state.health.status_text().map(|text| {
            let color = match &state.health {
                HostHealth::IdentityMismatch(_)
                | HostHealth::Incompatible(_)
                | HostHealth::UpdateFailed(_)
                | HostHealth::CrashLoop(_) => style::fail(),
                HostHealth::Offline { explicit: true, .. } => style::muted(),
                _ => style::wait(),
            };
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .ty(style::ty::CAPTION)
                .text_color(color)
                .child(SharedString::from(text))
        })
    } else {
        None
    };

    let collapsed_needs = (state.collapsed && state.needs_you > 0).then(|| {
        let label = format!(
            "{} need{} you",
            state.needs_you,
            if state.needs_you == 1 { "s" } else { "" }
        );
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(4.))
            .h(style::r(18.))
            .px(style::r(6.))
            .rounded(style::radius::R10)
            .bg(style::alpha(style::wait(), 0.14))
            .ty(style::ty::CAPTION)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(style::wait())
            .child(icon(Icon::StatusApproval, style::icon::I10).text_color(style::wait()))
            .child(SharedString::from(label))
    });

    let mut revealed_actions = super::lines::row_actions(&group_name, false, style::r(4.));
    let mut status_button = None;

    if let HostId::Remote(server_id) = &state.host {
        // A lost or refused connection offers its primary recovery action on
        // the status line; disconnecting takes Settings or the host's menu,
        // never one stray click on the heading.
        let recovery = match &state.health {
            HostHealth::Offline { .. }
            | HostHealth::UpdateElsewhere { .. }
            | HostHealth::CrashLoop(_) => Some((
                "Reconnect",
                format!("host-reconnect-{server_id}"),
                HostAction::Reconnect(server_id.clone()),
            )),
            HostHealth::Incompatible(_) | HostHealth::UpdateFailed(_) => Some((
                "Update…",
                format!("host-update-{server_id}"),
                HostAction::Settings(server_id.clone()),
            )),
            HostHealth::UpdateBlocked(_) => Some((
                "Settings",
                format!("host-update-{server_id}"),
                HostAction::Settings(server_id.clone()),
            )),
            HostHealth::IdentityMismatch(_) => Some((
                "Re-pair…",
                format!("host-repair-{server_id}"),
                HostAction::Settings(server_id.clone()),
            )),
            HostHealth::Connected | HostHealth::Connecting | HostHealth::Updating(_) => None,
        };
        if let Some((label, target, action)) = recovery {
            let on_btn = on_action.clone();
            let debug_id = format!("host-action-{server_id}");
            status_button = Some(
                div()
                    .id(SharedString::from(format!("host-conn-{server_id}")))
                    .debug_selector(move || debug_id.clone())
                    .children(crate::dev_control::maybe_target(move || target.clone()))
                    .flex_none()
                    .h(style::r(20.))
                    .px(style::r(7.))
                    .flex()
                    .items_center()
                    .rounded(style::radius::R5)
                    .border_1()
                    .border_color(style::edge())
                    .ty(style::ty::CAPTION)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::text2())
                    .cursor_pointer()
                    .hover(|s| s.bg(style::stripe()).text_color(style::strong()))
                    .on_click(move |_: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        on_btn(action.clone(), window, cx);
                    })
                    .child(label),
            );
        }

        let srv_settings = server_id.clone();
        let on_settings = on_action.clone();
        revealed_actions = revealed_actions.child(
            header_action_btn(
                SharedString::from(format!("host-settings-{server_id}")),
                Icon::Sliders,
                "Server settings",
            )
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_settings(HostAction::Settings(srv_settings.clone()), window, cx);
            }),
        );
    }

    let open_label = format!("Open project on {}…", state.name);
    let can_open = state.can_act && !state.health.is_offline();
    revealed_actions = revealed_actions.child(
        header_action_btn(
            SharedString::from(format!("host-open-project-{}", state.host)),
            Icon::FolderPlus,
            &open_label,
        )
        // Disabled, it still keeps its click from folding the host.
        .when(!can_open, |d| {
            d.opacity(0.45)
                .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
        })
        .when(can_open, |d| {
            d.on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_new(HostAction::OpenProject(new_host.clone()), window, cx);
            })
        }),
    );

    let tip = state.health.status_tip();
    let host_for_menu = state.host.clone();
    let on_menu = on_action.clone();
    let name_color = if state.health.is_offline() && is_remote {
        style::muted()
    } else {
        style::strong()
    };

    // When connected, the remote health dot sits right beside the host name on
    // the single 32 px row. When offline, updating, or in an error state, the
    // status dot, status text, and recovery button move onto a compact second
    // line aligned under the server icon so long names and status text never
    // push the button out of a narrow sidebar, and row-1 hover actions never
    // cover it.
    let (inline_dot, status_row) = if let Some(text) = status_text {
        (
            None,
            Some(
                div()
                    .w_full()
                    .pl(style::r(28.))
                    .pr(style::r(6.))
                    .pb(style::r(6.))
                    .flex()
                    .items_center()
                    .gap(style::r(6.))
                    .overflow_hidden()
                    .children(status_dot)
                    .child(text)
                    .children(status_button),
            ),
        )
    } else {
        (status_dot, None)
    };

    let title_row = div()
        .relative()
        .w_full()
        .h(style::r(32.))
        .pl(style::r(6.))
        .pr(style::r(6.))
        .flex()
        .items_center()
        .gap_2()
        .overflow_hidden()
        .child({
            let id = format!("host-fold-{}", state.host);
            super::headings::fold_chevron(chevron)
                .id(SharedString::from(id.clone()))
                .children(crate::dev_control::maybe_target(|| id.clone()))
                .debug_selector(move || id)
        })
        .child(
            div()
                .flex_shrink_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::r(7.))
                .child(
                    icon(
                        if is_remote {
                            Icon::Server
                        } else {
                            Icon::Laptop
                        },
                        style::icon::I14,
                    )
                    .flex_none()
                    .text_color(if name_color == style::muted() {
                        style::faint()
                    } else {
                        style::muted()
                    }),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .ty(style::ty::UI)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(name_color)
                        .child(SharedString::from(state.name.clone())),
                ),
        )
        .children(inline_dot)
        .child(div().flex_1().min_w_0())
        .children(collapsed_needs)
        .child(revealed_actions);

    let header_debug_id = format!("host-header-{}", state.host);
    let inner = div()
        .id(SharedString::from(format!("host-header-{}", state.host)))
        .debug_selector(move || header_debug_id.clone())
        .children(crate::dev_control::maybe_target(|| {
            format!("host-header-{}", state.host)
        }))
        .group(group_name.clone())
        .relative()
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(style::radius::R6)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .when_some(tip, |d, tip| {
            let tip = SharedString::from(tip);
            d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        })
        // As on a project's heading, a click folds or unfolds it.
        .on_click(move |_: &ClickEvent, window, cx| {
            on_toggle(HostAction::ToggleCollapse(toggle_host.clone()), window, cx);
        })
        .when_some(
            match &host_for_menu {
                HostId::Remote(id) => Some(id.clone()),
                HostId::Local => None,
            },
            |d, server_id| {
                d.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    cx.stop_propagation();
                    on_menu(
                        HostAction::ServerMenu(server_id.clone(), event.position),
                        window,
                        cx,
                    );
                })
            },
        )
        .child(Hover::probe(group_name))
        .child(title_row)
        .children(status_row);

    if state.is_first {
        inner
    } else {
        // A rule between host sections, inset like the list's rows.
        div()
            .id(SharedString::from(format!("host-section-{}", state.host)))
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .mx(style::r(8.))
                    .mt(style::r(10.))
                    .mb(style::r(6.))
                    .h(gpui::px(1.))
                    .bg(style::border()),
            )
            .child(inner)
    }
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
                    WhileAwayKind::Completed => style::done(),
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
                    d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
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
pub fn build_while_away_headline(
    merged: usize,
    completed: usize,
    started: usize,
    questions: usize,
    approvals: usize,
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
    if completed > 0 {
        parts.push(format!(
            "{completed} {} finished",
            noun(completed, "worker", "workers")
        ));
    }
    if started > 0 && merged == 0 && completed == 0 {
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
    use super::*;

    #[test]
    fn health_status_text_reflects_connected_offline_and_errors() {
        assert_eq!(HostHealth::Connected.status_text(), None);
        assert!(!HostHealth::Connected.is_offline());

        let off = HostHealth::Offline {
            last_synced_ms: None,
            explicit: false,
        };
        assert_eq!(off.status_text().as_deref(), Some("Offline"));
        assert!(off.is_offline());

        let synced = HostHealth::Offline {
            last_synced_ms: Some(1_700_000_000_000),
            explicit: true,
        };
        assert!(
            synced
                .status_text()
                .unwrap()
                .starts_with("Disconnected · Last synced ")
        );
        assert_eq!(
            synced.cold_empty_message("build"),
            "build is disconnected. Reconnect to view sessions."
        );
        assert!(synced.is_explicit_disconnect());

        assert_eq!(
            HostHealth::IdentityMismatch("changed".into())
                .status_text()
                .as_deref(),
            Some("Identity changed")
        );
        assert_eq!(
            HostHealth::Incompatible("too old".into())
                .status_text()
                .as_deref(),
            Some("Update needed")
        );
    }

    #[test]
    fn headline_orders_requests_before_worker_activity() {
        assert_eq!(
            build_while_away_headline(2, 1, 3, 1, 0, 0),
            "1 question · 2 workers merged · 1 worker finished"
        );
        assert_eq!(
            build_while_away_headline(0, 0, 2, 0, 0, 0),
            "2 workers started"
        );
        assert_eq!(build_while_away_headline(0, 0, 0, 0, 0, 0), "caught up");
    }

    #[gpui::test]
    fn host_header_recovery_button_fits_inside_narrow_sidebar(cx: &mut gpui::TestAppContext) {
        use std::cell::RefCell;

        struct Harness {
            state: HostHeaderState,
            on_action: OnHostAction,
        }

        impl gpui::Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .w(gpui::px(240.))
                    .child(host_header(&self.state, self.on_action.clone()))
            }
        }

        let server_id = ServerId::parse("srv-1").unwrap();
        let cases = [
            (
                HostHealth::Incompatible("too old".into()),
                HostAction::Settings(server_id.clone()),
            ),
            (
                HostHealth::Offline {
                    last_synced_ms: Some(1_700_000_000_000),
                    explicit: true,
                },
                HostAction::Reconnect(server_id.clone()),
            ),
            (
                HostHealth::IdentityMismatch("changed".into()),
                HostAction::Settings(server_id.clone()),
            ),
        ];

        for (health, expected_action) in cases {
            let emitted: Rc<RefCell<Vec<HostAction>>> = Rc::default();
            let emitted_cb = emitted.clone();
            let state = HostHeaderState {
                host: HostId::Remote(server_id.clone()),
                name: "chasm-remote-test".into(),
                health: health.clone(),
                collapsed: false,
                needs_you: 0,
                can_act: false,
                is_first: false,
                pending_launches: 0,
            };
            let (_, cx) = cx.add_window_view(|_, _| Harness {
                state,
                on_action: Rc::new(move |act, _, _| emitted_cb.borrow_mut().push(act)),
            });
            let header = cx
                .debug_bounds("host-header-remote:srv-1")
                .expect("header bounds");
            let action = cx
                .debug_bounds("host-action-srv-1")
                .expect("action button bounds");
            assert!(
                action.right() <= header.right(),
                "action button overflowed header for {health:?}: action={action:?}, header={header:?}"
            );
            assert!(
                action.left() >= header.left(),
                "action button left out of bounds for {health:?}: action={action:?}, header={header:?}"
            );
            assert!(
                action.size.width > gpui::px(30.),
                "action button crushed for {health:?}: {action:?}"
            );
            cx.simulate_click(action.center(), gpui::Modifiers::none());
            assert_eq!(*emitted.borrow(), vec![expected_action]);
        }
    }

    #[gpui::test]
    fn each_click_on_a_host_folds_it_but_those_on_its_buttons(cx: &mut gpui::TestAppContext) {
        use std::cell::RefCell;

        struct Harness(HostHeaderState, OnHostAction);

        impl gpui::Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .w(gpui::px(240.))
                    .child(host_header(&self.0, self.1.clone()))
            }
        }

        let remote = HostId::Remote(ServerId::parse("srv-1").unwrap());
        for (host, can_act) in [
            (HostId::Local, true),
            (remote.clone(), true),
            (remote, false),
        ] {
            let emitted: Rc<RefCell<Vec<HostAction>>> = Rc::default();
            let sink = emitted.clone();
            let state = HostHeaderState {
                host: host.clone(),
                name: "build".into(),
                health: HostHealth::Connected,
                collapsed: false,
                needs_you: 0,
                can_act,
                is_first: true,
                pending_launches: 0,
            };
            let (_, cx) = cx.add_window_view(|_, _| {
                Harness(state, Rc::new(move |act, _, _| sink.borrow_mut().push(act)))
            });
            let bounds = |cx: &mut gpui::VisualTestContext, name: &str| {
                let selector: &'static str = format!("{name}-{host}").leak();
                cx.debug_bounds(selector).expect("bounds")
            };
            let fold = HostAction::ToggleCollapse(host.clone());
            let click = |cx: &mut gpui::VisualTestContext, position, click_count| {
                cx.simulate_mouse_move(position, None, gpui::Modifiers::none());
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
            let chevron = bounds(cx, "host-fold");
            let row = bounds(cx, "host-header");
            let name = gpui::point(chevron.right() + gpui::px(30.), row.center().y);
            for at in [chevron.center(), name, row.center()] {
                click(cx, at, 1);
                click(cx, at, 2);
                assert_eq!(emitted.take(), vec![fold.clone(), fold.clone()]);
            }

            let open = bounds(cx, "host-open-project").center();
            click(cx, open, 1);
            let expected = can_act.then(|| HostAction::OpenProject(host.clone()));
            assert_eq!(emitted.take(), Vec::from_iter(expected));
            if let HostId::Remote(server) = &host {
                let settings = cx.debug_bounds("host-settings-srv-1").unwrap().center();
                click(cx, settings, 1);
                assert_eq!(emitted.take(), vec![HostAction::Settings(server.clone())]);
            }
        }
    }
}
