//! Setting up a first agent: while no agent can run where a blank chat
//! would start one, its composer lists them, each with what brings it
//! nearer to running. Installing and signing in each open the agent's own
//! command in a popup on the chat's machine; chasmd looks again at which
//! agents can run when that ends and when the window becomes active.

use std::collections::HashSet;

use chasm_client::View;
use chasm_model::Harness;
use chasm_protocol::{Action, Availability, Row, SessionStatus};
use chasm_ui::tip::Beside as _;
use gpui::{AnyElement, ClipboardItem, Context, Div, SharedString, Window, div, prelude::*};

use super::facts::Facts;
use super::ui::text_button;
use super::{ChatView, InstallAgent, Mode};
use crate::harness::{CHOICES, FALLBACKS, mark, pick};
use crate::hosts::HostRegistry;
use crate::style;
use crate::style::Typed as _;

/// What brings an agent that can't run nearer to running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Install,
    SignIn,
    /// Its maker's instructions, where Chasm has no command to run.
    Guide,
    /// Nothing here: why it can't run.
    Blocked(String),
}

/// The step for an agent that is `availability`, on a machine whose shell
/// runs `posix` install commands or not; `None` for one that can run.
pub(super) fn step(availability: &Availability, posix: bool) -> Option<Step> {
    Some(match availability {
        Availability::Ready {} => return None,
        Availability::Missing { .. } if posix => Step::Install,
        Availability::Missing { .. } => Step::Guide,
        Availability::SignedOut {} => Step::SignIn,
        Availability::Unavailable { reason } => Step::Blocked(reason.clone()),
    })
}

/// The agents to list, in order: `order`, the user's own, as it is; else
/// those in `used`, then the others.
fn listed(order: Option<&[Harness]>, used: &HashSet<Harness>) -> Vec<Harness> {
    if let Some(order) = order {
        return order.to_vec();
    }
    let mut all = FALLBACKS.to_vec();
    all.sort_by_key(|h| !used.contains(h));
    all
}

/// The note's line, with the name of the server the agents run on if they
/// run on one.
fn title(server: Option<&str>, can_set_up: bool) -> String {
    let what = match can_set_up {
        true => "Choose an agent to set up",
        false => "No agent can run",
    };
    match (server, can_set_up) {
        (Some(server), _) => format!("{what} on {server}"),
        (None, true) => what.to_owned(),
        (None, false) => format!("{what} here"),
    }
}

/// What Check again's tooltip says, with the directories of `searched`,
/// the `PATH` chasmd looked in, each on its line.
fn check_tip(searched: Option<&str>) -> String {
    let look = "Looks again for installed agents";
    let Some(path) = searched else {
        return look.to_owned();
    };
    // A Windows `PATH` has colons in its directories.
    let between = if path.contains(';') { ';' } else { ':' };
    let dirs: Vec<_> = path.split(between).filter(|d| !d.is_empty()).collect();
    format!("{look} in\n{}", dirs.join("\n"))
}

/// Whether no agent can run where the session is.
fn none_ready(facts: &Facts) -> bool {
    !(CHOICES.into_iter()).any(|h| facts.availability(h).ready())
}

impl ChatView {
    /// Whether the never-run session waits for a first agent to be set up.
    pub(super) fn needs_agent(&self, cx: &gpui::App) -> bool {
        self.blank_facts(cx).is_some_and(none_ready)
    }

    /// The agents to set up, over the composer, while none can run.
    pub(super) fn setup_note(
        &self,
        facts: &Facts,
        can_act: bool,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if !none_ready(facts) {
            return None;
        }
        let remote = self.is_remote(cx);
        let order = self.agent_order(cx);
        let steps: Vec<_> = listed(order.as_deref(), &self.used_here(cx))
            .into_iter()
            .filter_map(|h| {
                let step = step(&facts.availability(h), remote || !cfg!(windows))?;
                Some((h, step))
            })
            .collect();
        let can_set_up = steps.iter().any(|(_, s)| !matches!(s, Step::Blocked(_)));
        let host = self.host_id(cx);
        let server = remote.then(|| {
            HostRegistry::try_global(cx).map_or_else(
                || "the server".to_owned(),
                |r| r.read(cx).host_display_name(&host).to_owned(),
            )
        });
        // Where chasmd looked, for an agent installed somewhere else.
        let searched = CHOICES
            .into_iter()
            .find_map(|h| match facts.availability(h) {
                Availability::Missing { path } if !path.is_empty() => Some(path),
                _ => None,
            });
        let tip = SharedString::from(check_tip(searched.as_deref()));
        let checking = self.rechecking;
        let check = text_button(
            "blank-recheck",
            if checking {
                "Checking…"
            } else {
                "Check again"
            },
            can_act && !checking,
        )
        .children(crate::dev_control::maybe_target(|| "agent-setup-check"))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .when(can_act && !checking, |b| {
            b.on_click(cx.listener(|this, _, _, cx| this.recheck(true, cx)))
        });
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .px(style::space::S8)
                .py(style::space::S8)
                .border_b_1()
                .border_color(style::border())
                .ty(style::ty::LABEL)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S8)
                        .pl(style::space::S8)
                        .pb(style::space::S4)
                        .text_color(style::text2())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(title(server.as_deref(), can_set_up)),
                        )
                        .child(check),
                )
                .children(
                    steps
                        .into_iter()
                        .map(|(h, step)| self.setup_line(h, step, can_act, cx)),
                ),
        )
    }

    /// An agent's line: its name, and its step, which a click anywhere on
    /// the line takes.
    fn setup_line(
        &self,
        harness: Harness,
        step: Step,
        can_act: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let terminal = self.has_terminal();
        let copied = self.setup_copied == Some(harness);
        let action = match &step {
            Step::Guide => "How to install",
            Step::Install | Step::SignIn if copied => "Copied",
            Step::Install if terminal => "Install",
            Step::SignIn if terminal => "Sign in",
            Step::Install => "Copy install command",
            Step::SignIn => "Copy sign-in command",
            Step::Blocked(reason) => reason,
        };
        let action = SharedString::from(action.to_owned());
        let blocked = matches!(step, Step::Blocked(_));
        let live = can_act && !blocked;
        let name = harness.as_str();
        div()
            .id(SharedString::from(format!("agent-setup-{name}")))
            .children(crate::dev_control::maybe_target(|| {
                format!("agent-setup-{name}")
            }))
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::height::H26)
            .px(style::space::S8)
            .rounded(style::radius::R5)
            .child(mark(harness, style::icon::I14, style::text2(), 1.))
            .child(
                div()
                    .flex_none()
                    .text_color(if blocked {
                        style::faint()
                    } else {
                        style::text()
                    })
                    .child(harness.display_name()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .justify_end()
                    .ty(style::ty::CAPTION)
                    .text_color(if blocked {
                        style::faint()
                    } else {
                        style::accent()
                    })
                    .child(div().min_w_0().truncate().child(action.clone())),
            )
            .when(blocked, |d| {
                d.tooltip_beside(move |_, cx| crate::tooltip::text(action.clone(), cx))
            })
            .when(!blocked && !can_act, |d| d.opacity(0.5))
            .when(live, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(style::hover()))
                    .active(|s| s.bg(style::press()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.take_setup_step(harness, &step, cx);
                    }))
            })
            .into_any_element()
    }

    /// Whether a popup can open on the chat's machine: one opens over a
    /// worktree or folder.
    fn has_terminal(&self) -> bool {
        self.facts.as_ref().is_some_and(|f| f.worktree.is_some())
    }

    pub(super) fn take_setup_step(
        &mut self,
        harness: Harness,
        step: &Step,
        cx: &mut Context<Self>,
    ) {
        let Some(facts) = &self.facts else {
            return;
        };
        let command = match step {
            Step::Blocked(_) => return,
            Step::Guide => {
                return crate::dev_control::open_url(crate::harness::install_guide(harness), cx);
            }
            Step::Install => crate::harness::install_command(harness).to_owned(),
            Step::SignIn => crate::harness::sign_in_command(
                &facts.harnesses,
                harness,
                !self.hub.read(cx).host().is_local(),
            ),
        };
        let Some((worktree, _)) = facts.worktree.clone() else {
            cx.write_to_clipboard(ClipboardItem::new_string(command));
            self.setup_copied = Some(harness);
            return cx.notify();
        };
        if *step == Step::SignIn {
            self.sign_in(harness, cx);
            return;
        }
        cx.emit(InstallAgent {
            worktree,
            cwd: facts.cwd.clone(),
            harness,
            command,
        });
    }

    /// The agents with sessions that ran on this computer, for a chat on a server;
    /// none for one here, where no agent can run.
    fn used_here(&self, cx: &gpui::App) -> HashSet<Harness> {
        let Some((hub, lease)) = &self.local_index else {
            return HashSet::new();
        };
        match hub.read(cx).view(lease) {
            Some((View::Index(rows), _)) => (rows.values())
                .filter_map(|row| match row {
                    Row::Session(s) if s.status != SessionStatus::New {} => Some(s.harness),
                    _ => None,
                })
                .collect(),
            _ => HashSet::new(),
        }
    }

    /// Asks chasmd to look again at which harnesses can run, saying so
    /// meanwhile if the user `asked`.
    pub(super) fn recheck(&mut self, asked: bool, cx: &mut Context<Self>) {
        self.rechecking |= asked;
        let this = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.act_then(Action::RecheckHarnesses {}, this, move |this, _, _, cx| {
                if asked {
                    this.rechecking = false;
                    cx.notify();
                }
            })
        });
        cx.notify();
    }

    /// Looks again as the user comes back to the window, perhaps from
    /// setting an agent up in another one.
    pub(super) fn recheck_on_return(&mut self, window: &Window, cx: &mut Context<Self>) {
        let active = window.is_window_active();
        let was_active = std::mem::replace(&mut self.window_was_active, active);
        if active
            && !was_active
            && self.mode == Mode::Active
            && self.needs_agent(cx)
            && self.hub.read(cx).state().can_act()
        {
            self.recheck(false, cx);
        }
    }

    /// Once the first agent can run, has the session that waited for one
    /// start it: until then it was set to one that can't.
    pub(super) fn follow_setup(&mut self, cx: &mut Context<Self>) {
        if self.needs_agent(cx) {
            self.awaits_agent = true;
            return;
        }
        if !self.awaits_agent
            || self.mode != Mode::Active
            || !self.hub.read(cx).state().can_act()
            || self.launching()
        {
            return;
        }
        let Some(facts) = self.blank_facts(cx) else {
            return;
        };
        let order = self.agent_order(cx);
        let next = (!facts.availability(facts.harness).ready())
            .then(|| pick(&facts.harnesses, facts.last_harness, order.as_deref()).0);
        self.awaits_agent = false;
        self.setup_copied = None;
        if let Some(next) = next {
            self.set_harness(next, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_state_offers_its_step() {
        let missing = |path: &str| Availability::Missing { path: path.into() };
        assert_eq!(step(&Availability::Ready {}, true), None);
        assert_eq!(step(&missing("/usr/bin"), true), Some(Step::Install));
        assert_eq!(step(&missing(""), true), Some(Step::Install));
        assert_eq!(step(&missing("/usr/bin"), false), Some(Step::Guide));
        assert_eq!(step(&Availability::SignedOut {}, true), Some(Step::SignIn));
        let off = Availability::Unavailable {
            reason: "turned off in work".into(),
        };
        assert_eq!(
            step(&off, true),
            Some(Step::Blocked("turned off in work".into()))
        );
    }

    #[test]
    fn agents_used_here_come_first_unless_the_user_ordered_them() {
        let none = HashSet::new();
        assert_eq!(listed(None, &none), FALLBACKS);
        let used = HashSet::from([Harness::OpenCode, Harness::Pi]);
        let shown = listed(None, &used);
        assert_eq!(shown[..2], [Harness::Pi, Harness::OpenCode]);
        assert_eq!(shown.len(), FALLBACKS.len());
        let order = [Harness::Codex, Harness::Claude];
        assert_eq!(listed(Some(&order), &used), order);
    }

    #[test]
    fn the_searched_directories_are_in_the_tooltip() {
        assert_eq!(check_tip(None), "Looks again for installed agents");
        assert_eq!(
            check_tip(Some("/home/dev/.local/bin:/usr/bin")),
            "Looks again for installed agents in\n/home/dev/.local/bin\n/usr/bin"
        );
        assert_eq!(
            check_tip(Some(r"C:\Windows;D:\bin")),
            "Looks again for installed agents in\nC:\\Windows\nD:\\bin"
        );
    }

    #[test]
    fn the_title_names_only_a_server() {
        assert_eq!(title(None, true), "Choose an agent to set up");
        assert_eq!(
            title(Some("build"), true),
            "Choose an agent to set up on build"
        );
        assert_eq!(title(None, false), "No agent can run here");
        assert_eq!(title(Some("build"), false), "No agent can run on build");
    }
}
