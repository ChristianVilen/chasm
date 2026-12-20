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
    Window, div, prelude::*, px,
};

use crate::hosts::{HostId, HostStatus, ServerId};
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
        match self {
            Self::Connected => None,
            Self::Offline {
                last_synced_ms: Some(ms),
                ..
            } => Some(format!("Offline · Last synced {}", format_local_hhmm(*ms))),
            Self::Offline {
                last_synced_ms: None,
                ..
            } => Some("Offline".to_owned()),
            Self::Connecting => Some("Connecting…".to_owned()),
            Self::IdentityMismatch(_) => Some("Identity changed".to_owned()),
            Self::Incompatible(_) => Some("Update needed".to_owned()),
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
            Self::CrashLoop(detail) => Some(format!("Daemon error: {detail}")),
        }
    }

    pub fn cold_empty_message(&self, name: &str) -> String {
        match self {
            Self::Connected => format!("No active sessions on {name}."),
            Self::Offline {
                explicit: true,
                last_synced_ms: None,
            } => format!("{name} is disconnected. Reconnect to view sessions."),
            Self::Offline { .. } => {
                format!("{name} is offline. Sessions will appear when reachable.")
            }
            Self::Connecting => format!("Connecting to {name}…"),
            Self::IdentityMismatch(_) => {
                format!("{name}'s identity changed. Re-pair before continuing.")
            }
            Self::Incompatible(_) => format!("{name} requires an update before connecting."),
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
    NewAgent(HostId),
    ServerMenu(ServerId, Point<gpui::Pixels>),
    Disconnect(ServerId),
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
                .size(style::r(7.))
                .rounded_full()
                .bg(style::run())
                .into_any_element(),
        ),
        HostHealth::Connected => None,
        HostHealth::Offline { .. } | HostHealth::Connecting => Some(
            div()
                .flex_none()
                .size(style::r(7.))
                .rounded_full()
                .border_1()
                .border_color(style::wait())
                .into_any_element(),
        ),
        HostHealth::IdentityMismatch(_)
        | HostHealth::Incompatible(_)
        | HostHealth::CrashLoop(_) => Some(
            div()
                .flex_none()
                .size(style::r(7.))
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
                | HostHealth::CrashLoop(_) => style::fail(),
                _ => style::wait(),
            };
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(color)
                .whitespace_nowrap()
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

    let mut actions_row = div().flex_none().flex().items_center().gap(style::r(2.));

    if let HostId::Remote(server_id) = &state.host {
        let srv = server_id.clone();
        let on_conn = on_action.clone();
        let (conn_icon, conn_tip, is_reconnect) = match &state.health {
            HostHealth::Connected | HostHealth::Connecting => (Icon::X, "Disconnect", false),
            HostHealth::Offline { .. }
            | HostHealth::IdentityMismatch(_)
            | HostHealth::Incompatible(_)
            | HostHealth::CrashLoop(_) => (Icon::Refresh, "Reconnect", true),
        };
        actions_row = actions_row.child(
            header_action_btn(
                SharedString::from(format!("host-conn-{server_id}")),
                conn_icon,
                conn_tip,
            )
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let act = if is_reconnect {
                    HostAction::Reconnect(srv.clone())
                } else {
                    HostAction::Disconnect(srv.clone())
                };
                on_conn(act, window, cx);
            }),
        );

        let srv_settings = server_id.clone();
        let on_settings = on_action.clone();
        actions_row = actions_row.child(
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

    let add_label = format!("New agent on {}", state.name);
    let can_add = state.can_act && !state.health.is_offline();
    actions_row = actions_row.child(
        header_action_btn(
            SharedString::from(format!("host-new-{}", state.host)),
            Icon::Plus,
            &add_label,
        )
        .when(!can_add, |d| d.opacity(0.45))
        .when(can_add, |d| {
            d.on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_new(HostAction::NewAgent(new_host.clone()), window, cx);
            })
        }),
    );

    let revealed_actions = Hover::revealed(actions_row, &group_name);
    let tip = state.health.status_tip();
    let host_for_menu = state.host.clone();
    let on_menu = on_action.clone();
    let name_color = if state.health.is_offline() && is_remote {
        style::muted()
    } else {
        style::text2()
    };

    let inner = div()
        .id(SharedString::from(format!("host-header-{}", state.host)))
        .children(crate::dev_control::maybe_target(|| {
            format!("host-header-{}", state.host)
        }))
        .group(group_name.clone())
        .relative()
        .flex_none()
        .h(style::r(30.))
        .px(style::r(6.))
        .flex()
        .items_center()
        .gap(style::r(6.))
        .rounded(style::radius::R6)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .when_some(tip, |d, tip| {
            let tip = SharedString::from(tip);
            d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        })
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
        .child(icon(chevron, style::icon::I10).text_color(style::faint()))
        .child(
            div()
                .flex_initial()
                .min_w_0()
                .truncate()
                .ty(style::ty::LABEL)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(name_color)
                .child(SharedString::from(state.name.clone())),
        )
        .children(status_dot)
        .children(status_text)
        .child(div().flex_1().min_w_0())
        .children(collapsed_needs)
        .child(revealed_actions);

    if state.is_first {
        inner
    } else {
        // Subtle separator between host sections, matching the prototype.
        div()
            .id(SharedString::from(format!("host-section-{}", state.host)))
            .flex_none()
            .flex()
            .flex_col()
            .mt(style::r(8.))
            .pt(style::r(6.))
            .border_t_1()
            .border_color(style::border())
            .child(inner)
    }
}

fn header_action_btn(id: SharedString, glyph: Icon, tip: &str) -> Stateful<Div> {
    let tip = SharedString::from(tip.to_owned());
    div()
        .id(id)
        .flex_none()
        .size(style::r(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R5)
        .text_color(style::muted())
        .cursor_pointer()
        .hover(|s| s.bg(style::sel()).text_color(style::strong()))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .child(icon(glyph, style::icon::I12))
}

/// Renders the compact dismissible "While away" summary banner beneath a
/// remote host header after reconnect.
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
                style::muted()
            } else {
                match link.kind {
                    WhileAwayKind::Request => style::wait(),
                    WhileAwayKind::Merged => style::merged(),
                    WhileAwayKind::Completed => style::done(),
                    WhileAwayKind::Coordinator => style::accent(),
                    WhileAwayKind::Started => style::text2(),
                }
            };
            let target = link.target;
            let link_host = host.clone();
            let on_open = on_action.clone();
            let time_tag = link.at_ms.map(format_local_hhmm);
            let label = match (link.expired, time_tag) {
                (true, Some(t)) => format!("{} · {t} (expired)", link.label),
                (true, None) => format!("{} (expired)", link.label),
                (false, Some(t)) => format!("{} · {t}", link.label),
                (false, None) => link.label.clone(),
            };
            let tip = link.at_ms.map(format_local_with_server_tip);
            div()
                .id(SharedString::from(format!(
                    "while-away-link-{}-{ix}",
                    summary.server_id
                )))
                .flex_none()
                .max_w_full()
                .px(style::r(6.))
                .py(px(1.))
                .rounded(style::radius::R4)
                .bg(style::well())
                .ty(style::ty::CAPTION)
                .text_color(color)
                .truncate()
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
                .child(SharedString::from(label))
                .into_any_element()
        })
        .collect();

    div()
        .mx(style::r(4.))
        .my(style::r(4.))
        .px(style::r(8.))
        .py(style::r(6.))
        .flex()
        .flex_col()
        .gap(style::r(4.))
        .rounded(style::radius::R6)
        .border_1()
        .border_color(style::border())
        .bg(style::panel2())
        .child(
            div()
                .flex()
                .items_center()
                .gap(style::r(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .ty(style::ty::CAPTION)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(style::text2())
                        .truncate()
                        .child(SharedString::from(format!(
                            "While away · {}",
                            summary.headline
                        ))),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "while-away-dismiss-{}",
                            summary.server_id
                        )))
                        .flex_none()
                        .size(style::r(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(style::radius::R4)
                        .text_color(style::faint())
                        .cursor_pointer()
                        .hover(|s| s.bg(style::hover()).text_color(style::text()))
                        .tooltip_beside(|_, cx| crate::tooltip::text("Dismiss summary", cx))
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
        .when(summary.partial_history, |d| {
            d.child(
                div()
                    .ty(style::ty::CAPTION)
                    .text_color(style::wait())
                    .child("Partial history: older events were pruned on the server."),
            )
        })
        .when(!links.is_empty(), |d| {
            d.child(div().flex().flex_wrap().gap(style::r(4.)).children(links))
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
                .starts_with("Offline · Last synced ")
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
}
