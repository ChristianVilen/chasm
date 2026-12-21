//! GPUI modal entity driving [`SetupMachine`] with an injectable
//! [`ServerRunner`].

use std::sync::Arc;

use chasm_client::ssh::HostIdentity;
use chasm_editor::{Editor, EditorEvent};
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString,
    Subscription, Task, Window, div, prelude::*,
};

use super::field_style;
use super::machine::SetupMachine;
use super::types::{
    InstallMode, InstallStep, InstallationDetails, ServerRunner, SetupEffect, SetupEvent,
    SetupModalEvent, SetupPhase, SetupTarget, SkewKind, StepState, VerifiedServer,
    may_push_headless,
};
use super::{Confirm, Dismiss};
use crate::dev_control::maybe_target;
use crate::hosts::{HostRegistry, ServerId, ServerRecord};
use crate::icons::{Icon, icon};
use crate::sheet::{Look, button, kbd, note, sentence_case};
use crate::style::{self, Typed as _};

/// GPUI modal sheet driving [`SetupMachine`] with an injectable [`ServerRunner`].
pub struct ServerSetupModal {
    pub(super) machine: SetupMachine,
    pub(super) runner: Arc<dyn ServerRunner>,
    pub(super) registry: Option<Entity<HostRegistry>>,
    pub(super) input: Entity<Editor>,
    pub(super) focus: FocusHandle,
    pub(super) generation: u64,
    pub(super) manual_copied: bool,
    /// Whether the manual instructions are open under a failed install.
    pub(super) failed_manual_open: bool,
    /// Whether focus was last put in the destination field.
    pub(super) field_focused: bool,
    task: Option<Task<()>>,
    #[cfg(test)]
    pub(super) offline_registration: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SetupModalEvent> for ServerSetupModal {}

impl Focusable for ServerSetupModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ServerSetupModal {
    pub fn new(
        channel: String,
        runner: Arc<dyn ServerRunner>,
        registry: Option<Entity<HostRegistry>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let machine = SetupMachine::new(channel);
        Self::build(machine, runner, registry, window, cx)
    }

    /// Opens the modal prefilled with `destination` and immediately runs a
    /// real SSH preflight (used by Settings → Update and Re-pair).
    pub fn for_preflight(
        target: SetupTarget,
        runner: Arc<dyn ServerRunner>,
        registry: Option<Entity<HostRegistry>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut machine = SetupMachine::new(target.channel.clone());
        let effects = machine.transition(SetupEvent::Connect {
            destination: target.destination,
        });
        let mut this = Self::build(machine, runner, registry, window, cx);
        for effect in effects {
            this.run_effect(effect, cx);
        }
        this
    }

    fn build(
        machine: SetupMachine,
        runner: Arc<dyn ServerRunner>,
        registry: Option<Entity<HostRegistry>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| chasm_ui::theme::editor("", |_| field_style(), cx));
        input.update(cx, |e, _| e.sync_placeholder("build or dev@example.com"));
        let sub = cx.subscribe(&input, |this, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::Edited)
                && let SetupPhase::Destination { destination, error } = &mut this.machine.phase
            {
                *destination = this.input.read(cx).text().to_owned();
                *error = None;
                cx.notify();
            }
        });
        let focus = cx.focus_handle();
        let field_focused = matches!(machine.phase, SetupPhase::Destination { .. });
        let initial_focus = if field_focused {
            input.read(cx).focus_handle(cx)
        } else {
            focus.clone()
        };
        window.focus(&initial_focus, cx);
        Self {
            machine,
            runner,
            registry,
            input,
            focus,
            generation: 0,
            manual_copied: false,
            failed_manual_open: false,
            field_focused,
            task: None,
            #[cfg(test)]
            offline_registration: false,
            _subs: vec![sub],
        }
    }

    #[cfg(test)]
    pub fn phase(&self) -> &SetupPhase {
        &self.machine.phase
    }

    pub fn dispatch(&mut self, event: SetupEvent, cx: &mut Context<Self>) {
        let effects = self.machine.transition(event);
        for effect in effects {
            self.run_effect(effect, cx);
        }
        cx.notify();
    }

    fn run_effect(&mut self, effect: SetupEffect, cx: &mut Context<Self>) {
        match effect {
            SetupEffect::RunPreflight(target) => {
                self.generation += 1;
                let epoch = self.generation;
                let runner = self.runner.clone();
                let work = cx.background_spawn(async move { runner.preflight(&target) });
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = work.await;
                    this.update(cx, |this, cx| {
                        if this.generation == epoch {
                            this.dispatch(SetupEvent::PreflightDone(result), cx);
                        }
                    })
                    .ok();
                }));
            }
            SetupEffect::RegisterExisting(server) | SetupEffect::RegisterInstalled(server) => {
                self.register_verified(server, cx);
            }
            SetupEffect::CleanupStaging(receipt) => {
                let runner = self.runner.clone();
                cx.background_spawn(async move { runner.cleanup_staging(&receipt) })
                    .detach();
            }
            SetupEffect::RePairExisting {
                id,
                store_id,
                remote_bin,
                abandon_pending_launches,
            } => {
                let Some(reg) = self.registry.clone() else {
                    self.dispatch(
                        SetupEvent::Registered(Err("Host registry is unavailable.".into())),
                        cx,
                    );
                    return;
                };
                let res = reg
                    .update(cx, |r, cx| {
                        if abandon_pending_launches {
                            r.re_pair_remote_force(&id, store_id, remote_bin, cx)
                        } else {
                            r.re_pair_remote(&id, store_id, remote_bin, cx)
                        }
                    })
                    .map(|()| id);
                self.dispatch(SetupEvent::Registered(res), cx);
            }
            SetupEffect::RunCopyBinaries { target, is_update } => {
                self.generation += 1;
                let epoch = self.generation;
                let runner = self.runner.clone();
                let work =
                    cx.background_spawn(async move { runner.copy_binaries(&target, is_update) });
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = work.await;
                    this.update(cx, |this, cx| {
                        if this.generation == epoch {
                            this.dispatch(SetupEvent::Step1Done(result), cx);
                        }
                    })
                    .ok();
                }));
            }
            SetupEffect::RunStartService(receipt) => {
                self.generation += 1;
                let epoch = self.generation;
                let runner = self.runner.clone();
                let work = cx.background_spawn(async move { runner.start_service(&receipt) });
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = work.await;
                    this.update(cx, |this, cx| {
                        if this.generation == epoch {
                            this.dispatch(SetupEvent::Step2Done(result), cx);
                        }
                    })
                    .ok();
                }));
            }
            SetupEffect::RunVerifyService(receipt) => {
                self.generation += 1;
                let epoch = self.generation;
                let runner = self.runner.clone();
                let work = cx.background_spawn(async move { runner.verify_service(&receipt) });
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = work.await;
                    this.update(cx, |this, cx| {
                        if this.generation == epoch {
                            this.dispatch(SetupEvent::Step3Done(result), cx);
                        }
                    })
                    .ok();
                }));
            }
            SetupEffect::Rollback(receipt) => {
                self.generation += 1;
                let epoch = self.generation;
                let runner = self.runner.clone();
                let work = cx.background_spawn(async move { runner.rollback(&receipt) });
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = work.await;
                    this.update(cx, |this, cx| {
                        if this.generation == epoch {
                            this.dispatch(SetupEvent::RollbackFinished(result), cx);
                        }
                    })
                    .ok();
                }));
            }
            SetupEffect::Close => cx.emit(SetupModalEvent::Closed),
            SetupEffect::CompleteAndSwitch(id) => cx.emit(SetupModalEvent::Completed(id)),
        }
    }

    fn register_verified(&mut self, server: VerifiedServer, cx: &mut Context<Self>) {
        let Some(reg) = self.registry.clone() else {
            self.dispatch(
                SetupEvent::Registered(Err("Host registry is unavailable.".into())),
                cx,
            );
            return;
        };
        let identity = HostIdentity {
            store_id: server.store_id.clone(),
            channel: server.channel.clone(),
        };
        // Deduplicate aliases pointing at the same (store_id, channel).
        if let Some((existing_id, _)) = reg.read(cx).find_by_identity(&identity) {
            let id = existing_id.clone();
            // An updated server speaks this app's protocol now; its hub
            // gave up on the old one and waits for a retry.
            let updated = matches!(
                self.machine.phase,
                SetupPhase::Installing {
                    mode: InstallMode::Update,
                    ..
                }
            );
            let res = if updated {
                reg.update(cx, |r, cx| r.finish_manual_update(&id, cx))
                    .map(|()| id)
            } else {
                Ok(id)
            };
            self.dispatch(SetupEvent::Registered(res), cx);
            return;
        }
        // Check (destination, channel) conflicts so replacing a server always
        // requires explicit re-pair confirmation (and never collides across channels).
        let dest_match = reg.read(cx).remotes().find_map(|(id, entry)| {
            let rec = entry.record()?;
            (rec.destination == server.destination
                && rec.channel == server.channel
                && rec.store_id != server.store_id)
                .then(|| {
                    (
                        id.clone(),
                        rec.display_name.clone(),
                        rec.store_id.clone(),
                        rec.pending_launches.len(),
                    )
                })
        });
        if let Some((existing_id, display_name, expected_store_id, pending_launches)) = dest_match {
            self.dispatch(
                SetupEvent::IdentityMismatchDetected {
                    existing_id,
                    display_name,
                    expected_store_id,
                    actual_store_id: server.store_id,
                    remote_bin: server.remote_bin,
                    pending_launches,
                },
                cx,
            );
            return;
        }
        let mut record = ServerRecord::new(
            ServerId::generate(),
            server.display_name,
            server.destination,
            server.store_id,
            server.channel,
        );
        record.remote_bin = server.remote_bin;
        let id = record.id.clone();
        let res = reg
            .update(cx, |r, cx| {
                #[cfg(test)]
                if self.offline_registration {
                    return r.attach_remote_offline(record, cx);
                }
                r.attach_remote_ssh(record, cx)
            })
            .map(|_| id);
        self.dispatch(SetupEvent::Registered(res), cx);
    }

    pub(super) fn on_dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        if self.machine.phase.can_dismiss_with_escape() {
            self.dispatch(SetupEvent::Cancel, cx);
        }
    }

    pub(super) fn on_confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        let event = match &self.machine.phase {
            SetupPhase::Destination { .. } => SetupEvent::Connect {
                destination: self.input.read(cx).text().to_owned(),
            },
            SetupPhase::PreflightBlocked {
                retryable: true, ..
            } => SetupEvent::Retry,
            SetupPhase::ProtocolSkew {
                kind: SkewKind::ServerOlder,
                status,
                ..
            } if may_push_headless(status) => SetupEvent::StartUpdate,
            SetupPhase::ConfirmInstall { .. } => SetupEvent::StartInstall,
            SetupPhase::Installing {
                registered_id: Some(_),
                ..
            } => SetupEvent::Done,
            // Re-pairing replaces a pinned identity, so it takes a click.
            _ => return,
        };
        self.dispatch(event, cx);
    }

    /// Keeps keyboard focus where the phase takes input: in the field while
    /// it asks for a destination, and on the sheet otherwise, so that ↵ and
    /// esc reach it.
    pub(super) fn sync_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wants_field = matches!(self.machine.phase, SetupPhase::Destination { .. });
        if wants_field == self.field_focused {
            return;
        }
        self.field_focused = wants_field;
        if wants_field {
            window.focus(&self.input.read(cx).focus_handle(cx), cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    pub(super) fn cancel_button(
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        button("server-setup-cancel", label, Look::Quiet)
            .children(maybe_target(|| "server-setup-cancel".to_owned()))
            .child(kbd("esc", Look::Quiet))
            .on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| this.dispatch(SetupEvent::Cancel, cx)),
            )
    }

    /// The sheet's main button, which ↵ also presses.
    pub(super) fn primary_button(
        id: &'static str,
        label: impl Into<SharedString>,
        event: SetupEvent,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        button(id, label, Look::Plain)
            .children(maybe_target(|| id.to_owned()))
            .child(kbd("↵", Look::Plain))
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.dispatch(event.clone(), cx)),
            )
    }

    pub(super) fn buttons(children: impl IntoIterator<Item = gpui::AnyElement>) -> gpui::Div {
        div()
            .pt(style::r(4.))
            .flex()
            .items_center()
            .justify_end()
            .gap(style::r(8.))
            .children(children)
    }

    /// A bordered section whose heading row opens and closes it.
    pub(super) fn disclosure(
        id: &'static str,
        label: &'static str,
        open: bool,
        on_toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        body: Option<gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .overflow_hidden()
            .child(
                div()
                    .id(id)
                    .children(maybe_target(|| id.to_owned()))
                    .h(style::r(32.))
                    .px(style::r(10.))
                    .flex()
                    .items_center()
                    .gap(style::r(6.))
                    .cursor_pointer()
                    .ty(style::ty::LABEL)
                    .text_color(style::text2())
                    .hover(|s| s.bg(style::hover()).text_color(style::text()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| on_toggle(this, cx)))
                    .child(
                        div()
                            .w(style::r(14.))
                            .flex_none()
                            .flex()
                            .justify_center()
                            .child(
                                icon(
                                    if open {
                                        Icon::ChevronDown
                                    } else {
                                        Icon::ChevronRight
                                    },
                                    style::icon::I10,
                                )
                                .text_color(style::faint()),
                            ),
                    )
                    .child(label),
            )
            .when_some(body.filter(|_| open), |d, body| {
                d.child(
                    div()
                        .border_t_1()
                        .border_color(style::border())
                        .bg(style::panel_low())
                        .px(style::r(12.))
                        .py(style::r(10.))
                        .child(body),
                )
            })
    }

    /// The command that installs Chasm by hand, with a button that copies it.
    fn manual_body(
        host_label: &str,
        channel: &str,
        copied: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cmd = InstallationDetails::manual_command(channel);
        let cmd_for_copy = cmd.clone();
        div()
            .flex()
            .flex_col()
            .gap(style::r(8.))
            .child(note(
                &format!("Run this on {host_label} as the account Chasm should use, then come back and connect again."),
                style::muted(),
            ))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(style::r(8.))
                    .pl(style::r(10.))
                    .pr(style::r(4.))
                    .py(style::r(4.))
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(style::edge())
                    .bg(style::bg())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .py(style::r(3.))
                            .ty(style::ty::CAPTION.mono())
                            .text_color(style::text())
                            .child(cmd),
                    )
                    .child(
                        div()
                            .id("server-setup-copy-manual")
                            .children(maybe_target(|| "server-setup-copy-manual".to_owned()))
                            .flex_none()
                            .h(style::r(22.))
                            .px(style::r(6.))
                            .flex()
                            .items_center()
                            .gap(style::r(5.))
                            .rounded(style::radius::R5)
                            .cursor_pointer()
                            .ty(style::ty::CAPTION)
                            .text_color(if copied { style::run() } else { style::muted() })
                            .hover(|s| s.bg(style::hover()).text_color(style::text()))
                            .child(
                                icon(if copied { Icon::Check } else { Icon::Copy }, style::icon::I12)
                                    .text_color(if copied { style::run() } else { style::faint() }),
                            )
                            .child(if copied { "Copied" } else { "Copy" })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    cmd_for_copy.clone(),
                                ));
                                this.manual_copied = true;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn manual_disclosure(
        open: bool,
        host_label: &str,
        channel: &str,
        copied: bool,
        on_toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let body = open.then(|| Self::manual_body(host_label, channel, copied, cx));
        Self::disclosure(
            "server-setup-manual-toggle",
            "Install it yourself",
            open,
            move |this, cx| {
                this.manual_copied = false;
                on_toggle(this, cx);
            },
            body,
            cx,
        )
    }

    pub(super) fn details_body(details: &InstallationDetails) -> gpui::AnyElement {
        let row = |key: &'static str, value: String, mono: bool| {
            div()
                .flex()
                .items_start()
                .gap(style::r(10.))
                .child(
                    div()
                        .w(style::r(64.))
                        .flex_none()
                        .ty(style::ty::LABEL)
                        .text_color(style::faint())
                        .child(key),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .ty(if mono {
                            style::ty::LABEL.mono()
                        } else {
                            style::ty::LABEL
                        })
                        .text_color(style::text2())
                        .child(value),
                )
        };
        div()
            .flex()
            .flex_col()
            .gap(style::r(6.))
            .child(row(
                "Account",
                format!("{}, with that account's permissions", details.account),
                false,
            ))
            .child(row("Programs", details.install_dir.clone(), true))
            .child(row("Command", details.bin_link.clone(), true))
            .child(row("Service", details.unit_path.clone(), true))
            .child(
                div()
                    .mt(style::r(2.))
                    .p(style::r(8.))
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(style::border())
                    .bg(style::bg())
                    .ty(style::ty::CAPTION.mono())
                    .text_color(style::muted())
                    .child(details.service_unit.clone()),
            )
            .into_any_element()
    }

    pub(super) fn render_steps(steps: &[InstallStep; 3]) -> gpui::Div {
        let ty = style::ty::LABEL;
        div()
            .flex()
            .flex_col()
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .overflow_hidden()
            .children(steps.iter().enumerate().map(|(ix, step)| {
                let (glyph, color, note, text) = match &step.state {
                    StepState::Pending => (Icon::StepPending, style::faint(), None, style::muted()),
                    StepState::Running => (Icon::StatusRunning, style::run(), None, style::text()),
                    StepState::Passed { detail } => (
                        Icon::Check,
                        style::run(),
                        detail.as_deref().map(sentence_case),
                        style::text(),
                    ),
                    StepState::Failed { message } => (
                        Icon::X,
                        style::fail(),
                        Some(sentence_case(message)),
                        style::text(),
                    ),
                };
                let failed = matches!(step.state, StepState::Failed { .. });
                div()
                    .id(SharedString::from(format!("server-setup-step-{ix}")))
                    .children(maybe_target(|| format!("server-setup-step-{ix}")))
                    .flex()
                    .flex_col()
                    .gap(style::r(1.))
                    .px(style::r(11.))
                    .py(style::r(7.))
                    .when(ix > 0, |d| d.border_t_1().border_color(style::border()))
                    .when(failed, |d| {
                        d.bg(style::mix(style::fail(), 0.06, style::panel()))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(style::r(9.))
                            .child(
                                div()
                                    .flex_none()
                                    .size(style::r(14.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(crate::icons::status_icon(
                                        glyph,
                                        style::icon::I12,
                                        color,
                                    )),
                            )
                            .child(div().ty(ty).text_color(text).child(step.title)),
                    )
                    .when_some(note, |d, note| {
                        d.child(
                            div()
                                .pl(style::r(23.))
                                .ty(style::ty::CAPTION)
                                .text_color(if failed {
                                    style::mix(style::fail(), 0.55, style::muted())
                                } else {
                                    style::muted()
                                })
                                .child(note),
                        )
                    })
            }))
    }
}
