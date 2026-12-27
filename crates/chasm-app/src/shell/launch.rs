//! What the window says of the connection to chasmd, and in place of its
//! content if that can't come. What a launch that goes well shows is in
//! [`super::dimmed`].

use chasm_client::{ConnState, Incompatible};
use chasm_protocol::{DaemonPhase, Refusal};
use gpui::{ClickEvent, Context, Div, Rgba, SharedString, Stateful, div, prelude::*, px};

use super::{Shell, button};
use crate::hosts::HostStatus;
use crate::icons::{Icon, icon};
use crate::style::{self, Typed as _};
use crate::sync::state::refusal_text;
use crate::titlebar;

/// What there is to say of the connection to chasmd.
pub(super) struct ConnectionNote {
    pub tone: Rgba,
    pub message: String,
    /// The error behind it.
    pub detail: Option<SharedString>,
    pub retry: bool,
    pub diagnose: bool,
    /// It goes by itself: nothing failed.
    waits: bool,
}

impl ConnectionNote {
    fn waits(message: String) -> Self {
        Self {
            tone: style::muted(),
            message,
            detail: None,
            retry: false,
            diagnose: false,
            waits: true,
        }
    }
}

impl Shell {
    /// Whether the window has nothing to show yet: the sidebar's rows or
    /// what was open are still to come. Never again once both came.
    pub(super) fn unloaded(&self) -> bool {
        !(self.loaded && self.workspace_loaded)
    }

    /// Whether the main area is [`Self::launch_page`], rather than a page
    /// opened meanwhile.
    pub(super) fn launch_shown(&self) -> bool {
        self.unloaded() && self.loose.is_none() && !self.paged()
    }

    /// Whether a page is over the main area.
    pub(super) fn paged(&self) -> bool {
        self.history.is_some()
            || self.diagnostics.is_some()
            || self.usage.is_some()
            || self.archive.is_some()
            || self.settings.is_some()
    }

    /// What the main area says a launch waits for, if nothing failed. It
    /// goes with the logo: see [`super::dimmed`].
    pub(super) fn launch_waits(&self, cx: &Context<Self>) -> Option<String> {
        (self.launch_shown() && !self.launch_restarts(cx))
            .then(|| self.connection_note(cx))
            .flatten()
            .filter(|note| note.waits)
            .map(|note| note.message)
    }

    /// The restart's own banner or cover says what goes on.
    fn launch_restarts(&self, cx: &Context<Self>) -> bool {
        self.restart_phase(cx).is_some()
            || crate::updates::Updates::try_global(cx).is_some_and(|u| u.read(cx).restarting())
    }

    /// Whether this is the view of a server that isn't connected, which the
    /// banner says by the server's name.
    pub(super) fn server_unreachable(&self, cx: &Context<Self>) -> bool {
        let state = self.hub.read(cx).state();
        !self.host.id().is_local()
            && (HostStatus::from_state(state) == HostStatus::InUse
                || !matches!(
                    state.conn(),
                    ConnState::Ready
                        | ConnState::Synchronizing
                        | ConnState::Incompatible(_)
                        | ConnState::CrashLoop { .. }
                ))
    }

    /// What the window says of the connection, if anything. With something
    /// on screen, chasmd syncing or recovering is the status bar's to say.
    pub(super) fn connection_note(&self, cx: &Context<Self>) -> Option<ConnectionNote> {
        if self.server_unreachable(cx) {
            return None;
        }
        let state = self.hub.read(cx).state();
        let unloaded = self.unloaded();
        if unloaded && let Some(line) = state.launch_line() {
            return Some(ConnectionNote::waits(line));
        }
        let (tone, message, retry) = match state.conn() {
            ConnState::Ready | ConnState::Synchronizing => match state.phase() {
                Some(DaemonPhase::Failed { errors }) => (
                    style::fail(),
                    format!(
                        "chasmd hit errors and takes no actions until it is restarted (`chasm \
                         ctl restart`): {}",
                        errors.join("; ")
                    ),
                    false,
                ),
                _ => return None,
            },
            ConnState::Incompatible(reason @ Incompatible::Refused(Refusal::UiLocked {})) => {
                (style::wait(), refusal_text(reason), true)
            }
            ConnState::Incompatible(reason) => (style::fail(), refusal_text(reason), true),
            ConnState::CrashLoop { .. } => (
                style::fail(),
                "chasmd keeps exiting, so Chasm stopped starting it. Fix the cause, then Retry."
                    .to_owned(),
                true,
            ),
            _ if state.welcomed() && !unloaded => (
                style::wait(),
                "Lost connection to chasmd. Reconnecting; open shells keep working, but agents, \
                 and creating or closing shells, wait until it is back."
                    .to_owned(),
                state.error().is_some(),
            ),
            _ => (
                style::fail(),
                "Cannot connect to chasmd. Retrying.".to_owned(),
                true,
            ),
        };
        let detail = match state.conn() {
            ConnState::CrashLoop { detail } if !detail.is_empty() => Some(detail.clone()),
            _ => state.error().map(str::to_owned),
        };
        Some(ConnectionNote {
            tone,
            message,
            detail: detail.map(SharedString::from),
            retry,
            diagnose: true,
            waits: false,
        })
    }

    pub(super) fn retry_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        button("retry", "Retry")
            .debug_selector(|| "retry-connection".to_owned())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.hub.update(cx, |hub, cx| hub.retry(cx))
            }))
    }

    /// The main area until there is something to show: what went wrong, if
    /// anything did. It waits a moment, so a refusal that is being dealt
    /// with doesn't flash as an error.
    pub(super) fn launch_page(&self, cx: &Context<Self>) -> Div {
        let note = (!self.launch_restarts(cx))
            .then(|| self.connection_note(cx))
            .flatten();
        let local = self.host.id().is_local();
        let shown = note.and_then(|note| match note.waits {
            false => Some(chasm_ui::fade::after_loading_delay(
                "launch-failed",
                self.launch_failed(note, cx),
            )),
            // This machine's goes with the logo.
            true if local => None,
            true => Some(chasm_ui::fade::after_loading_delay(
                "server-loads",
                div().child(super::placeholder(&note.message)),
            )),
        });
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .children(shown)
            // With no tab strip, the top row is the title bar.
            .child(
                self.drag
                    .area("empty-title-space")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(titlebar::ROW_HEIGHT)),
            )
    }

    fn launch_failed(&self, note: ConnectionNote, cx: &Context<Self>) -> Div {
        div()
            .debug_selector(|| "launch-failed".to_owned())
            .relative()
            .children(crate::dev_control::maybe_target(|| "launch-failed"))
            .max_w(style::r(560.))
            .px_4()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(icon(Icon::Warn, style::icon::I22).text_color(note.tone))
            .child(
                div()
                    .max_w(style::r(420.))
                    .text_center()
                    .ty(style::ty::BODY)
                    .text_color(style::text())
                    .child(note.message),
            )
            .children(note.detail.map(|detail| {
                chasm_ui::scroll_edges::shaded(
                    div()
                        .id("launch-detail")
                        .max_w_full()
                        .max_h(style::r(240.))
                        .overflow_y_scroll()
                        .ty(style::ty::CAPTION.mono())
                        .text_color(style::muted())
                        .child(chasm_ui::selectable::SelectableText::new(
                            "launch-detail-text",
                            ends(&detail),
                        )),
                )
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .children(note.retry.then(|| self.retry_button(cx)))
                    .children(
                        note.diagnose
                            .then(|| self.diagnose_button("diagnose", cx))
                            .flatten(),
                    ),
            )
    }
}

/// The first line of `detail`, which says what failed, and its last few: a
/// log's end says why chasmd exited.
fn ends(detail: &str) -> SharedString {
    const LAST: usize = 5;
    let lines: Vec<_> = detail.lines().collect();
    if lines.len() <= LAST + 1 {
        return detail.to_owned().into();
    }
    let last = &lines[lines.len() - LAST..];
    format!("{}\n…\n{}", lines[0], last.join("\n")).into()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chasm_client::Event;
    use chasm_protocol::Topic;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::shell::sidebar_view::tests::{index_events, mount_launching};
    use crate::shell::tests::workspace_events;
    use crate::sync::SyncHub;
    use crate::sync::state::tests::welcome;

    fn apply(cx: &mut VisualTestContext, events: Vec<Event>) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| hub.apply_events(events, cx));
        cx.run_until_parked();
    }

    /// What the window says, once what waits a moment is due.
    fn said(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (bool, bool, bool) {
        shell.update(cx, |shell, _| {
            shell.age_launch_for_test(Duration::from_secs(5))
        });
        redraw(shell, cx);
        std::thread::sleep(style::motion::LOADING_DELAY);
        redraw(shell, cx);
        (
            cx.debug_bounds("launch-line").is_some(),
            cx.debug_bounds("launch-failed").is_some(),
            shell.update(cx, |shell, cx| shell.banner(cx).is_some()),
        )
    }

    fn redraw(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }

    fn bar_is_quiet(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        shell.read_with(cx, |shell, cx| shell.status_bar.read(cx).state().launching)
    }

    fn index(cx: &mut VisualTestContext) -> Vec<Event> {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        index_events(handle, true, 0, Vec::new())
    }

    #[test]
    fn a_long_error_keeps_its_first_line_and_its_end() {
        assert_eq!(ends("refused"), "refused");
        let log: Vec<_> = (0..20).map(|n| format!("line {n}")).collect();
        let detail = format!("chasmd exited\n{}", log.join("\n"));
        assert_eq!(
            ends(&detail),
            "chasmd exited\n…\nline 15\nline 16\nline 17\nline 18\nline 19"
        );
    }

    #[gpui::test]
    fn a_launch_says_one_line_until_both_views_are_in(cx: &mut TestAppContext) {
        let (shell, cx) = mount_launching(cx);
        assert!(cx.debug_bounds("launch-line").is_none(), "said at once");
        assert_eq!(said(&shell, cx), (true, false, false));
        assert!(bar_is_quiet(&shell, cx));

        apply(cx, vec![Event::State(ConnState::Negotiating)]);
        apply(cx, vec![welcome(DaemonPhase::Ready {})]);
        apply(cx, vec![Event::State(ConnState::Synchronizing)]);
        assert_eq!(said(&shell, cx), (true, false, false));
        let events = index(cx);
        apply(cx, events);
        assert_eq!(said(&shell, cx), (true, false, false), "no workspace yet");

        let events = workspace_events(cx, 0, Vec::new());
        apply(cx, events);
        assert_eq!(said(&shell, cx), (false, false, false));
        assert!(!bar_is_quiet(&shell, cx));

        // What is on screen stays when the connection goes.
        apply(cx, vec![Event::State(ConnState::Disconnected)]);
        assert_eq!(said(&shell, cx), (false, false, true));
        apply(cx, vec![Event::State(ConnState::Negotiating)]);
        apply(cx, vec![welcome(DaemonPhase::Ready {})]);
        apply(cx, vec![Event::State(ConnState::Synchronizing)]);
        assert_eq!(said(&shell, cx), (false, false, false), "the bar says it");
    }

    #[gpui::test]
    fn a_launch_that_fails_says_so_in_place_of_the_line(cx: &mut TestAppContext) {
        let (shell, cx) = mount_launching(cx);
        let detail = "exit 1".to_owned();
        apply(cx, vec![Event::State(ConnState::CrashLoop { detail })]);
        assert_eq!(said(&shell, cx), (false, true, false));
        assert!(cx.debug_bounds("retry-connection").is_some());

        apply(cx, vec![Event::State(ConnState::Disconnected)]);
        apply(cx, vec![Event::ConnectFailed("refused".into())]);
        assert_eq!(said(&shell, cx), (false, true, false));
        // Each attempt of the backoff leaves it as it is.
        apply(cx, vec![Event::State(ConnState::Connecting)]);
        assert!(cx.debug_bounds("launch-failed").is_some());

        let retry = cx.debug_bounds("retry-connection").unwrap().center();
        cx.simulate_click(retry, gpui::Modifiers::default());
        redraw(&shell, cx);
        assert!(cx.debug_bounds("launch-failed").is_none());
        assert_eq!(said(&shell, cx), (true, false, false));
    }

    /// A page opened during the launch covers the line, so a banner over
    /// it says what the window waits for.
    #[gpui::test]
    fn a_page_opened_meanwhile_has_the_banner(cx: &mut TestAppContext) {
        let (shell, cx) = mount_launching(cx);
        shell.update_in(cx, |shell, window, cx| shell.open_diagnostics(window, cx));
        cx.run_until_parked();
        assert_eq!(said(&shell, cx), (false, false, true));
    }
}
