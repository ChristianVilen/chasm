//! GPUI modal entity driving [`SetupMachine`] with an injectable
//! [`ServerRunner`].

use std::sync::Arc;
use std::time::Instant;

use chasm_client::ssh::HostIdentity;
use chasm_editor::{Editor, EditorEvent};
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, ScrollHandle,
    SharedString, Subscription, Task, Window, div, prelude::*,
};

use super::field_style;
use super::machine::SetupMachine;
use super::progress::StepMotion;
use super::types::{
    InstallMode, InstallationDetails, ServerRunner, SetupEffect, SetupEvent, SetupModalEvent,
    SetupPhase, SetupTarget, SkewKind, VerifiedServer, may_push_headless,
};
use super::{Confirm, Dismiss, Next, Previous};
use crate::dev_control::maybe_target;
use crate::hosts::{HostId, HostRegistry, ServerId, ServerRecord};
use crate::icons::{Icon, icon};
use crate::sheet::{Look, button, kbd, note};
use crate::style::{self, Typed as _};

/// Which of the sheet's commands was copied last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Copied {
    /// The one that installs Chasm by hand.
    Manual,
    /// The one that puts an SSH failure right.
    Command,
}

/// GPUI modal sheet driving [`SetupMachine`] with an injectable [`ServerRunner`].
pub struct ServerSetupModal {
    pub(super) machine: SetupMachine,
    pub(super) runner: Arc<dyn ServerRunner>,
    pub(super) registry: Option<Entity<HostRegistry>>,
    pub(super) input: Entity<Editor>,
    pub(super) focus: FocusHandle,
    pub(super) generation: u64,
    pub(super) copied: Option<Copied>,
    /// Whether the manual instructions are open under a failed install.
    pub(super) failed_manual_open: bool,
    /// Whether focus was last put in the destination field.
    pub(super) field_focused: bool,
    /// The hosts of the user's SSH config, once read.
    pub(super) ssh_hosts: Vec<String>,
    /// The suggested host the keyboard or pointer is on, by its place in
    /// [`Self::suggested`].
    pub(super) highlighted: Option<usize>,
    pub(super) hosts_scroll: ScrollHandle,
    /// When the install's steps ended, for the list to move by.
    pub(super) motion: StepMotion,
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
                this.highlighted = None;
                cx.notify();
            }
        });
        let hosts = cx.background_spawn(async {
            // Tests don't see the hosts of whoever runs them.
            (chasm_core::os::home_dir().filter(|_| !cfg!(test)))
                .map(|home| super::ssh_config::hosts(&home))
                .unwrap_or_default()
        });
        cx.spawn(async move |this, cx| {
            let hosts = hosts.await;
            this.update(cx, |this, cx| {
                this.ssh_hosts = hosts;
                cx.notify();
            })
            .ok();
        })
        .detach();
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
            copied: None,
            failed_manual_open: false,
            field_focused,
            ssh_hosts: Vec::new(),
            highlighted: None,
            hosts_scroll: ScrollHandle::new(),
            motion: StepMotion::default(),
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
        match &self.machine.phase {
            SetupPhase::Installing { steps, error, .. } => {
                (self.motion).note(steps, error.is_some(), Instant::now());
            }
            _ => self.motion.clear(),
        }
        if matches!(self.machine.phase, SetupPhase::Checking { .. }) {
            self.copied = None;
        }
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
            SetupEffect::Complete(id) => cx.emit(SetupModalEvent::Completed(id)),
        }
    }

    pub(super) fn register_verified(&mut self, server: VerifiedServer, cx: &mut Context<Self>) {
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
            let res = reg.update(cx, |r, cx| {
                let host = HostId::Remote(id.clone());
                if updated {
                    r.finish_manual_update(&id, cx)?;
                } else if !r.entry(&host).is_some_and(|e| e.status(cx).is_ready()) {
                    // It just answered, whatever kept it away before.
                    r.reconnect_remote(&id, cx)?;
                }
                Ok(id)
            });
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
        // Another account on the same machine has the same host name.
        let taken = (reg.read(cx).remotes()).any(|(_, e)| e.display_name() == server.display_name);
        let name = match taken {
            true => (server.destination.strip_prefix("ssh://"))
                .unwrap_or(&server.destination)
                .to_owned(),
            false => server.display_name,
        };
        let mut record = ServerRecord::new(
            ServerId::generate(),
            name,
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

    /// The hosts of the SSH config that match what is typed and aren't
    /// added yet.
    pub(super) fn suggested(&self, cx: &App) -> Vec<String> {
        let added: Vec<String> = (self.registry.iter())
            .flat_map(|reg| reg.read(cx).remotes())
            .filter_map(|(_, entry)| Some(entry.record()?.destination.clone()))
            .collect();
        super::ssh_config::suggestions(&self.ssh_hosts, &added, self.input.read(cx).text())
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    /// Puts the suggested `host` in the field and connects to it.
    pub(super) fn connect_to(&mut self, host: String, cx: &mut Context<Self>) {
        self.highlighted = None;
        self.input.update(cx, |e, cx| e.set_text(&host, cx));
        self.dispatch(SetupEvent::Connect { destination: host }, cx);
    }

    /// Connects to the highlighted host, else to what is typed.
    pub(super) fn connect(&mut self, cx: &mut Context<Self>) {
        let host = self
            .highlighted
            .and_then(|at| self.suggested(cx).into_iter().nth(at));
        match host {
            Some(host) => self.connect_to(host, cx),
            None => {
                let destination = self.input.read(cx).text().to_owned();
                self.dispatch(SetupEvent::Connect { destination }, cx);
            }
        }
    }

    /// Moves the highlight down the suggested hosts, or up them, past the
    /// ends through no highlight, which is the field itself.
    fn highlight(&mut self, down: bool, cx: &mut Context<Self>) {
        if !matches!(self.machine.phase, SetupPhase::Destination { .. }) {
            return;
        }
        let count = self.suggested(cx).len();
        self.highlighted = match (self.highlighted, down) {
            (None, true) => (count > 0).then_some(0),
            (None, false) => count.checked_sub(1),
            (Some(at), true) => Some(at + 1).filter(|at| *at < count),
            (Some(at), false) => at.checked_sub(1),
        };
        if let Some(at) = self.highlighted {
            self.hosts_scroll.scroll_to_item(at);
        }
        cx.notify();
    }

    pub(super) fn on_next(&mut self, _: &Next, _: &mut Window, cx: &mut Context<Self>) {
        self.highlight(true, cx);
    }

    pub(super) fn on_previous(&mut self, _: &Previous, _: &mut Window, cx: &mut Context<Self>) {
        self.highlight(false, cx);
    }

    pub(super) fn on_dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        if self.machine.phase.can_dismiss_with_escape() {
            self.dispatch(SetupEvent::Cancel, cx);
        }
    }

    pub(super) fn on_confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        let event = match &self.machine.phase {
            SetupPhase::Destination { .. } => return self.connect(cx),
            SetupPhase::PreflightBlocked { error, .. } if error.retryable => SetupEvent::Retry,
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
            SetupPhase::Installing {
                error: Some(_),
                rolling_back: false,
                ..
            } => SetupEvent::Retry,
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
        copied: Option<Copied>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(style::r(8.))
            .child(note(
                &format!("Run this on {host_label} as the account Chasm should use, then come back and connect again."),
                style::muted(),
            ))
            .child(Self::command_box(
                "server-setup-copy-manual",
                InstallationDetails::manual_command(channel),
                Copied::Manual,
                copied,
                cx,
            ))
            .into_any_element()
    }

    /// A command to run in a terminal, with a button that copies it and
    /// says so while it is the one `copied` last.
    pub(super) fn command_box(
        id: &'static str,
        command: String,
        which: Copied,
        copied: Option<Copied>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let copied = copied == Some(which);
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
                    .child(command.clone()),
            )
            .child(
                div()
                    .id(id)
                    .children(maybe_target(|| id.to_owned()))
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
                        icon(
                            if copied { Icon::Check } else { Icon::Copy },
                            style::icon::I12,
                        )
                        .text_color(if copied {
                            style::run()
                        } else {
                            style::faint()
                        }),
                    )
                    .child(if copied { "Copied" } else { "Copy" })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.write_clipboard(
                            gpui::ClipboardKind::Standard,
                            gpui::ClipboardItem::new_string(command.clone()),
                        );
                        this.copied = Some(which);
                        cx.notify();
                    })),
            )
    }

    pub(super) fn manual_disclosure(
        open: bool,
        host_label: &str,
        channel: &str,
        copied: Option<Copied>,
        on_toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let body = open.then(|| Self::manual_body(host_label, channel, copied, cx));
        Self::disclosure(
            "server-setup-manual-toggle",
            "Install it yourself",
            open,
            move |this, cx| {
                this.copied = None;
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
            .child(row(
                "Lingering",
                format!(
                    "Turned on for {}, so agents keep running after you log out",
                    details.account
                ),
                false,
            ))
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
}
