//! A session before its first run: where it runs and the agent it starts,
//! which can change until then. And, for one whose harness can't run now,
//! why, over its transcript.

use chasm_model::{Harness, ItemBody, Notice, ScopeId};
use chasm_protocol::Action;
use chasm_ui::tip::Beside as _;
use gpui::{AnyElement, App, Context, Div, FontWeight, SharedString, div, prelude::*};

use super::ChatView;
use super::facts::Facts;
use super::ui::{Cap, kbd};
use crate::harness::{CHOICES, mark, next_choice, unavailable};
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

impl ChatView {
    /// The form over a session that never ran and shows nothing yet.
    pub(super) fn blank_form(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let facts = self.blank_facts(cx)?;
        let can_act = self.mode == super::Mode::Active && self.hub.read(cx).state().can_act();
        let location = match (&facts.project_name, &facts.worktree) {
            (Some(project), Some((_, Some(branch)))) => format!("{project} › {branch}"),
            (Some(project), _) => project.clone(),
            (None, _) => crate::paths::tilde(&facts.cwd),
        };
        let segments = CHOICES.into_iter().enumerate().map(|(i, h)| {
            let chosen = h == facts.harness;
            let why = unavailable(h, &facts.availability(h));
            let pickable = can_act && why.is_none() && !chosen;
            let tip = match &why {
                Some((reason, fix)) if fix.is_empty() => SharedString::from(reason.clone()),
                Some((reason, fix)) => SharedString::from(format!("{reason}. {fix}.")),
                None => SharedString::from(match default_why(facts, h) {
                    Some(why) => format!("{} · {why}", h.display_name()),
                    None => h.display_name().to_owned(),
                }),
            };
            div()
                .id(SharedString::from(format!("blank-harness-{}", h.as_str())))
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap(style::space::S6)
                .h_full()
                .px(style::space::S8)
                .when(i > 0, |d| d.border_l_1().border_color(style::border()))
                .text_color(if chosen {
                    style::text()
                } else {
                    style::muted()
                })
                .when(chosen, |d| d.bg(style::sel()))
                .when(why.is_some(), |d| d.opacity(0.4))
                .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
                .child(mark(
                    h,
                    style::icon::I14,
                    if chosen {
                        style::text()
                    } else {
                        style::muted()
                    },
                    if chosen { 1. } else { 0.75 },
                ))
                .child(h.display_name())
                .when(pickable, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.text_color(style::text()))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_harness(h, cx)))
                })
        });
        let fallback = fallback_note(facts);
        let row = |name: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(style::space::S12)
                .min_h(style::r(44.))
                .px(style::space::S14)
                .child(
                    div()
                        .flex_none()
                        .w(style::r(76.))
                        .text_color(style::muted())
                        .child(name),
                )
        };
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(style::space::S8)
                .px(style::column::GUTTER)
                .ty(style::ty::LABEL)
                .child(
                    div()
                        .size(style::r(40.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(style::radius::R8)
                        .border_1()
                        .border_color(style::edge())
                        .bg(style::panel())
                        .child(icon(Icon::Spark, style::r(18.)).text_color(style::text())),
                )
                .child(
                    div()
                        .mt(style::space::S8)
                        .ty(style::ty::BODY)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(style::strong())
                        .child("New session"),
                )
                .child(
                    div()
                        .text_color(style::muted())
                        .child("Choose the agent, then send the first message."),
                )
                .child(
                    div()
                        .mt(style::space::S12)
                        .w_full()
                        .max_w(style::r(480.))
                        .flex()
                        .flex_col()
                        .border_1()
                        .border_color(style::border())
                        .rounded(style::radius::R8)
                        .bg(style::panel())
                        .overflow_hidden()
                        .child(
                            row("Location").child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(style::space::S6)
                                    .ty(style::ty::CODE)
                                    .text_color(style::text())
                                    .child(
                                        icon(Icon::Branch, style::icon::I12)
                                            .text_color(style::muted()),
                                    )
                                    .child(div().min_w_0().truncate().child(location)),
                            ),
                        )
                        .child(
                            row("Agent")
                                .border_t_1()
                                .border_color(style::border())
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .h(style::r(28.))
                                        .border_1()
                                        .border_color(style::border())
                                        .rounded(style::radius::R6)
                                        .bg(style::bg())
                                        .overflow_hidden()
                                        .children(segments),
                                ),
                        )
                        .children(fallback),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S6)
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(kbd("⇧⇥", Cap::Outline))
                        .child("switches the agent. No worktree is created."),
                )
                .into_any_element(),
        )
    }

    /// Why the session's harness can't run, over a transcript it can't go
    /// on from until it can.
    pub(super) fn unavailable_banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.blank_facts(cx).is_some() {
            return None;
        }
        let (reason, fix) = self.facts.as_ref()?.unavailable()?;
        let running = self
            .live_ref(cx)
            .is_some_and(|l| matches!(l.state.run, chasm_model::RunState::Running { .. }));
        if running {
            return None;
        }
        let then = if fix.is_empty() {
            String::new()
        } else {
            format!(" {fix}, then send a message.")
        };
        Some(
            note_row()
                .border_b_1()
                .child(div().flex_1().min_w_0().child(SharedString::from(format!(
                    "{reason}, so this session can't continue.{then}"
                ))))
                .into_any_element(),
        )
    }

    /// Says the session runs with another profile's accounts than its
    /// project's, which a message resumes it with.
    pub(super) fn other_account_banner(&self) -> Option<AnyElement> {
        let facts = self.facts.as_ref()?;
        let (mine, project, owner) = facts.other_account.as_ref()?;
        let text = match facts.blank {
            true => format!(
                "This session is {mine}'s, in {project}, a {owner} project, so it's listed in \
                 {mine}. It starts with {mine}'s accounts."
            ),
            false => format!(
                "This session ran with {mine}'s accounts in {project}, a {owner} project, so \
                 it's listed in {mine}. Sending a message resumes it with {mine}'s accounts."
            ),
        };
        Some(
            note_row()
                .border_b_1()
                .child(div().flex_1().min_w_0().child(SharedString::from(text)))
                .into_any_element(),
        )
    }

    /// The session's facts while it never ran, shows nothing and holds no
    /// prompt, so its form shows.
    fn blank_facts(&self, cx: &App) -> Option<&Facts> {
        self.facts
            .as_ref()
            .filter(|f| f.blank && self.unstarted(cx) && !self.rows.iter().any(|r| r.key.is_item()))
    }

    /// Whether the session never ran and holds no prompt.
    fn unstarted(&self, cx: &App) -> bool {
        self.live_ref(cx).is_none_or(|l| {
            matches!(l.state.run, chasm_model::RunState::NotStarted {})
                && l.state.open_requests.is_empty()
                && l.queued.is_empty()
                && l.outbox.is_empty()
        })
    }

    /// The harness a handed over session came from while it never ran and
    /// shows nothing after the note saying so: its own harness can still
    /// change, to any other.
    fn handed_from(&self, cx: &App) -> Option<Harness> {
        if !self.facts.as_ref().is_some_and(|f| f.blank) || !self.unstarted(cx) {
            return None;
        }
        let hub = self.hub.read(cx);
        let last = self
            .view(hub, &ScopeId::Main {})?
            .rows
            .values()
            .next_back()?;
        match &last.item.body {
            ItemBody::Notice {
                notice: Notice::HandedOver { harness, .. },
            } => Some(*harness),
            _ => None,
        }
    }

    /// Makes the never-run session start `harness` instead.
    fn set_harness(&mut self, harness: Harness, cx: &mut Context<Self>) {
        let action = Action::SetHarness {
            session: self.session,
            harness,
        };
        self.hub.update(cx, |hub, _| hub.act(action));
    }

    /// The next harness a never-run session can start, after its own, for
    /// ⇧⇥: any for a blank one, any but the one it came from for one
    /// handed over. Whether there was a harness to change.
    pub(super) fn cycle_harness(&mut self, cx: &mut Context<Self>) -> bool {
        let from = match self.blank_facts(cx) {
            Some(_) => None,
            None => match self.handed_from(cx) {
                Some(from) => Some(from),
                None => return false,
            },
        };
        let Some(facts) = &self.facts else {
            return false;
        };
        if self.mode != super::Mode::Active || !self.hub.read(cx).state().can_act() {
            return true;
        }
        let ready = |h: Harness| Some(h) != from && facts.availability(h).ready();
        if let Some(next) = next_choice(facts.harness, ready) {
            self.set_harness(next, cx);
        }
        true
    }
}

/// Why a new session in the project starts `harness`, if it does: the
/// project's last harness, or Claude Code when there is none that can run.
fn default_why(facts: &Facts, harness: Harness) -> Option<String> {
    let last = facts
        .last_harness
        .filter(|h| facts.availability(*h).ready());
    match last {
        Some(h) if h == harness => Some(match &facts.project_name {
            Some(project) => format!("last used in {project}"),
            None => "last used".to_owned(),
        }),
        None if harness == Harness::Claude => Some("the default".to_owned()),
        _ => None,
    }
}

/// The project's last harness can't run, so the session starts Claude Code.
fn fallback_note(facts: &Facts) -> Option<Div> {
    let last = facts.last_harness.filter(|h| *h != Harness::Claude)?;
    if facts.harness != Harness::Claude {
        return None;
    }
    let (reason, fix) = unavailable(last, &facts.availability(last))?;
    let name = last.as_str();
    let fix = if fix.is_empty() {
        String::new()
    } else {
        format!(" {fix} to use {name}.")
    };
    Some(
        note_row()
            .border_t_1()
            .child(div().flex_1().min_w_0().child(SharedString::from(format!(
                "{name} was last used here, but {reason}, so this starts Claude Code.{fix}"
            )))),
    )
}

/// A warning's row (`.lnote`): 12px text in the waiting tone.
fn note_row() -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S8)
        .min_h(style::r(30.))
        .px(style::space::S16)
        .py(style::space::S6)
        .border_color(style::border())
        .bg(style::mix(style::wait(), 0.05, style::panel()))
        .ty(style::ty::LABEL)
        .text_color(style::wait())
        .child(
            icon(Icon::Warn, style::icon::I13)
                .flex_none()
                .text_color(style::wait()),
        )
}
