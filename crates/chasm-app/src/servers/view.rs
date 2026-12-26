//! Rendering for [`ServerSetupModal`].

use gpui::{ClickEvent, Context, Render, SharedString, Window, div, prelude::*};

use super::KEY_CONTEXT;
use super::modal::{Copied, ServerSetupModal};
use super::progress::step_list;
use super::types::{InstallMode, SetupEvent, SetupPhase, SkewKind, StepState, may_push_headless};
use crate::dev_control::maybe_target;
use crate::icons::{Icon, icon};
use crate::sheet::{Look, button, button_off, checking, inline_error, kbd, note, sheet};
use crate::style::{self, Typed as _};

impl Render for ServerSetupModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_focus(window, cx);
        let heading = self.machine.phase.heading();
        let copied = self.copied;
        let body: Vec<gpui::AnyElement> = match &self.machine.phase {
            SetupPhase::Destination { error, .. } => {
                let has_error = error.is_some();
                vec![
                    note(
                        "Enter a host from your SSH config, or user@host.",
                        style::muted(),
                    )
                    .into_any_element(),
                    div()
                        .id("server-setup-destination")
                        .children(maybe_target(|| "server-setup-destination".to_owned()))
                        .h(style::r(30.))
                        .px(style::r(9.))
                        .flex()
                        .items_center()
                        .rounded(style::radius::R6)
                        .border_1()
                        .border_color(if has_error {
                            style::mix(style::fail(), 0.6, style::edge())
                        } else {
                            style::edge()
                        })
                        .bg(style::bg())
                        .child(div().flex_1().min_w_0().child(self.input.clone()))
                        .into_any_element(),
                ]
                .into_iter()
                .chain(error.as_deref().map(|e| inline_error(e).into_any_element()))
                .chain(self.host_list(cx))
                .chain([Self::buttons([
                    Self::cancel_button("Cancel", cx).into_any_element(),
                    button("server-setup-connect", "Connect", Look::Plain)
                        .children(maybe_target(|| "server-setup-connect".to_owned()))
                        .child(kbd("↵", Look::Plain))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.connect(cx);
                        }))
                        .into_any_element(),
                ])
                .into_any_element()])
                .collect()
            }
            SetupPhase::Checking { target } => vec![
                checking(&format!("Checking {} over SSH…", target.host_label()), cx),
                Self::buttons([Self::cancel_button("Cancel", cx).into_any_element()])
                    .into_any_element(),
            ],
            SetupPhase::PreflightBlocked {
                target,
                error,
                manual_open,
                ..
            } => {
                let host_label = target.host_label().to_owned();
                let channel = target.channel.clone();
                let command = error.command.clone().map(|command| {
                    Self::command_box(
                        "server-setup-copy-command",
                        command,
                        Copied::Command,
                        copied,
                        cx,
                    )
                    .into_any_element()
                });
                let output = error.output.clone().map(ssh_output);
                // Where Retry can't help, neither does another installer.
                let manual = error.retryable.then(|| {
                    Self::manual_disclosure(
                        *manual_open,
                        &host_label,
                        &channel,
                        copied,
                        |this, cx| this.dispatch(SetupEvent::ToggleManual, cx),
                        cx,
                    )
                    .into_any_element()
                });
                [inline_error(&error.message).into_any_element()]
                    .into_iter()
                    .chain(command)
                    .chain(output)
                    .chain(manual)
                    .chain([Self::buttons(
                        [Self::cancel_button("Cancel", cx).into_any_element()]
                            .into_iter()
                            .chain(error.retryable.then(|| {
                                Self::primary_button(
                                    "server-setup-retry",
                                    "Retry",
                                    SetupEvent::Retry,
                                    cx,
                                )
                                .into_any_element()
                            })),
                    )
                    .into_any_element()])
                    .collect()
            }
            SetupPhase::ProtocolSkew {
                target,
                status,
                kind,
                ..
            } => {
                let host = target.host_label().to_owned();
                let theirs = status.daemon_protocol.map_or_else(
                    || "an unknown protocol".to_owned(),
                    |p| format!("protocol {p}"),
                );
                let ours = chasm_protocol::PROTOCOL;
                let pushable = may_push_headless(status);
                let detail = match kind {
                    SkewKind::ServerOlder if !pushable => format!(
                        "{host} runs an older Chasm desktop app ({theirs}; this app needs protocol {ours}). Update Chasm on {host} through its own app, then connect again."
                    ),
                    SkewKind::ServerOlder => format!(
                        "{host} runs an older Chasm ({theirs}; this app needs protocol {ours}). Updating installs this app's version on {host}; its agents and terminals keep running."
                    ),
                    SkewKind::DesktopOlder => format!(
                        "{host} runs a newer Chasm ({theirs}) than this app (protocol {ours}). Update Chasm on this machine to connect."
                    ),
                    SkewKind::Incompatible => format!(
                        "{host} runs {theirs}, which this app (protocol {ours}) can't talk to."
                    ),
                };
                vec![
                    note(&detail, style::muted()).into_any_element(),
                    Self::buttons(
                        [Self::cancel_button("Cancel", cx).into_any_element()]
                            .into_iter()
                            .chain((*kind == SkewKind::ServerOlder && pushable).then(|| {
                                Self::primary_button(
                                    "server-setup-update",
                                    format!("Update {host}"),
                                    SetupEvent::StartUpdate,
                                    cx,
                                )
                                .into_any_element()
                            })),
                    )
                    .into_any_element(),
                ]
            }
            SetupPhase::IdentityMismatch {
                display_name,
                expected_store_id,
                actual_store_id,
                pending_launches,
                ..
            } => {
                let pending = *pending_launches;
                let (launches, them) = match pending {
                    1 => ("launch belongs", "it"),
                    _ => ("launches belong", "them"),
                };
                let repair = if pending > 0 {
                    button("server-setup-repair", "Abandon & Re-pair", Look::Danger)
                        .children(maybe_target(|| "server-setup-repair".to_owned()))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.dispatch(SetupEvent::ConfirmAbandonAndRePair, cx)
                        }))
                } else {
                    button("server-setup-repair", "Re-pair server", Look::Danger)
                        .children(maybe_target(|| "server-setup-repair".to_owned()))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.dispatch(SetupEvent::ConfirmRePair, cx)
                        }))
                };
                vec![
                    note(
                        &format!("The server at {display_name} isn't the one this app paired with. Pending actions are paused. Re-pair only if you rebuilt or replaced it."),
                        style::muted(),
                    )
                    .into_any_element(),
                    div()
                        .flex()
                        .flex_col()
                        .gap(style::r(4.))
                        .px(style::r(11.))
                        .py(style::r(8.))
                        .rounded(style::radius::R8)
                        .border_1()
                        .border_color(style::border())
                        .child(id_row("Paired", expected_store_id))
                        .child(id_row("Found", actual_store_id))
                        .into_any_element(),
                ]
                .into_iter()
                .chain((pending > 0).then(|| {
                    note(
                        &format!("{pending} unresolved {launches} to the old server and can't be checked on it. Re-pairing abandons {them}."),
                        style::wait(),
                    )
                    .into_any_element()
                }))
                .chain([Self::buttons([
                    Self::cancel_button("Cancel", cx).into_any_element(),
                    repair.into_any_element(),
                ])
                .into_any_element()])
                .collect()
            }
            SetupPhase::ConfirmInstall {
                target,
                details,
                details_open,
                manual_open,
            } => {
                let host_label = target.host_label().to_owned();
                let channel = target.channel.clone();
                let details_body = details_open.then(|| Self::details_body(details));
                vec![
                    note(
                        "Chasm runs a background service on the server so agents keep working after you disconnect. Projects, chats and agent sign-ins there are kept on the server.",
                        style::muted(),
                    )
                    .into_any_element(),
                    div()
                        .flex()
                        .flex_col()
                        .gap(style::r(8.))
                        .child(Self::disclosure(
                            "server-setup-details-toggle",
                            "Installation details",
                            *details_open,
                            |this, cx| this.dispatch(SetupEvent::ToggleDetails, cx),
                            details_body,
                            cx,
                        ))
                        .child(Self::manual_disclosure(
                            *manual_open,
                            &host_label,
                            &channel,
                            copied,
                            |this, cx| this.dispatch(SetupEvent::ToggleManual, cx),
                            cx,
                        ))
                        .into_any_element(),
                    Self::buttons([
                        Self::cancel_button("Cancel", cx).into_any_element(),
                        Self::primary_button(
                            "server-setup-install",
                            "Install",
                            SetupEvent::StartInstall,
                            cx,
                        )
                        .into_any_element(),
                    ])
                    .into_any_element(),
                ]
            }
            SetupPhase::Installing {
                target,
                mode,
                steps,
                registered_id,
                error,
                rolling_back,
                rolled_back,
                rollback_error,
                ..
            } => {
                let done_ready = registered_id.is_some();
                let failed = error.is_some() && !*rolling_back;
                let rollback: Option<gpui::AnyElement> = if error.is_none() {
                    None
                } else if *rolling_back {
                    Some(checking("Rolling back setup changes…", cx))
                } else if let Some(rb_err) = rollback_error {
                    Some(inline_error(&format!("Rollback failed: {rb_err}")).into_any_element())
                } else if *rolled_back && *mode == InstallMode::FreshInstall {
                    Some(note("Setup changes were rolled back.", style::muted()).into_any_element())
                } else {
                    None
                };
                // The step shows the failure; the error is repeated only
                // when no step holds it.
                let unplaced = error
                    .as_deref()
                    .filter(|_| {
                        !steps
                            .iter()
                            .any(|s| matches!(s.state, StepState::Failed { .. }))
                    })
                    .map(|e| inline_error(e).into_any_element());
                let manual = (failed && *mode == InstallMode::FreshInstall).then(|| {
                    Self::manual_disclosure(
                        self.failed_manual_open,
                        target.host_label(),
                        &target.channel,
                        copied,
                        |this, cx| {
                            this.failed_manual_open = !this.failed_manual_open;
                            cx.notify();
                        },
                        cx,
                    )
                    .into_any_element()
                });
                let buttons: Vec<gpui::AnyElement> = if failed {
                    vec![
                        Self::cancel_button("Close", cx).into_any_element(),
                        Self::primary_button("server-setup-retry", "Retry", SetupEvent::Retry, cx)
                            .into_any_element(),
                    ]
                } else if done_ready {
                    vec![
                        Self::primary_button("server-setup-done", "Done", SetupEvent::Done, cx)
                            .into_any_element(),
                    ]
                } else {
                    vec![
                        button_off("server-setup-done", "Done", Look::Plain)
                            .children(maybe_target(|| "server-setup-done".to_owned()))
                            .into_any_element(),
                    ]
                };
                [step_list(steps, &self.motion, window, cx).into_any_element()]
                    .into_iter()
                    .chain(unplaced)
                    .chain(rollback)
                    .chain(manual)
                    .chain([Self::buttons(buttons).into_any_element()])
                    .collect()
            }
        };

        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            div()
                .flex()
                .items_center()
                .gap(style::r(8.))
                .child(icon(Icon::Server, style::icon::I14).text_color(style::muted()))
                .child(crate::sheet::title(&heading, "", cx)),
            div()
                .id("server-setup-modal")
                .children(maybe_target(|| "server-setup-modal".to_owned()))
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .children(body),
            div(),
        )
        .on_action(cx.listener(Self::on_dismiss))
        .on_action(cx.listener(Self::on_confirm))
        .on_action(cx.listener(Self::on_next))
        .on_action(cx.listener(Self::on_previous))
    }
}

impl ServerSetupModal {
    /// The hosts the SSH config suggests for what is typed, if any.
    fn host_list(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let hosts = self.suggested(cx);
        if hosts.is_empty() {
            return None;
        }
        let rows = hosts.into_iter().enumerate().map(|(at, host)| {
            let id = format!("server-setup-host-{host}");
            div()
                .id(SharedString::from(id.clone()))
                .children(maybe_target(|| id))
                .flex_none()
                .h(style::r(26.))
                .px(style::r(9.))
                .flex()
                .items_center()
                .rounded(style::radius::R6)
                .cursor_pointer()
                .ty(style::ty::CODE)
                .text_color(style::text2())
                .when(self.highlighted == Some(at), |d| d.bg(style::sel()))
                // The pointer moves the highlight, so only one row is lit.
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.highlighted != Some(at) {
                        this.highlighted = Some(at);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener({
                    let host = host.clone();
                    move |this, _: &ClickEvent, _, cx| this.connect_to(host.clone(), cx)
                }))
                .child(div().min_w_0().truncate().child(SharedString::from(host)))
        });
        Some(
            div()
                .relative()
                .child(
                    div()
                        .id("server-setup-hosts")
                        .max_h(style::r(156.))
                        .flex()
                        .flex_col()
                        .overflow_y_scroll()
                        .track_scroll(&self.hosts_scroll)
                        // Else Connect, below, would take the last row passed.
                        .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                            if !inside {
                                this.highlighted = None;
                                cx.notify();
                            }
                        }))
                        .children(rows),
                )
                .child(chasm_ui::scroll_edges::scroll_edges(
                    "server-setup-hosts-edges",
                    &self.hosts_scroll,
                ))
                .into_any_element(),
        )
    }
}

/// What SSH printed, as it printed it.
fn ssh_output(output: String) -> gpui::AnyElement {
    div()
        .id("server-setup-ssh-output")
        .children(maybe_target(|| "server-setup-ssh-output".to_owned()))
        .max_h(style::r(240.))
        .overflow_y_scroll()
        .p(style::r(8.))
        .rounded(style::radius::R6)
        .border_1()
        .border_color(style::border())
        .bg(style::bg())
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
        .child(SharedString::from(output))
        .into_any_element()
}

/// A store identity, labelled, for the identity-changed sheet.
fn id_row(key: &'static str, id: &str) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(style::r(10.))
        .child(
            div()
                .w(style::r(52.))
                .flex_none()
                .ty(style::ty::LABEL)
                .text_color(style::faint())
                .child(key),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .ty(style::ty::CAPTION.mono())
                .text_color(style::text2())
                .child(SharedString::from(id.to_owned())),
        )
}
