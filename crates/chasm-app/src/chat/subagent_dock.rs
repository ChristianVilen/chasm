//! The agents dock above the composer: the session's subagents that
//! haven't ended, one row each, under a header that counts them and folds
//! the list. A row opens its agent in the pane.

use chasm_model::SubagentPhase;
use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*};

use super::ChatView;
use crate::style;
use crate::style::Typed as _;
use crate::subagents::{self, Subagent, TapeForm};

/// What the dock keeps between frames.
#[derive(Default)]
pub(super) struct State {}

impl ChatView {
    /// The agents dock, while a subagent of the session hasn't ended.
    pub(super) fn subagent_dock(&self, _window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let mut live = self.session_subagents(cx);
        live.retain(Subagent::is_live);
        if live.is_empty() {
            return None;
        }
        let asking = (live.iter())
            .filter(|a| a.phase == SubagentPhase::NeedsApproval)
            .count();
        let working = live.len() - asking;
        let counts = [
            (asking > 0).then(|| format!("{asking} needs approval")),
            (working > 0).then(|| format!("{working} working")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
        let folded = self.agents_folded();
        let header = div()
            .id("agents-dock-header")
            .flex()
            .items_center()
            .gap(style::space::S8)
            .px(style::space::S12)
            .py(style::space::S6)
            .cursor_pointer()
            .ty(style::ty::CAPTION)
            .text_color(style::muted())
            .child("Agents")
            .child(
                div()
                    .text_color(style::faint())
                    .child(SharedString::from(counts)),
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_agents_folded(cx)));
        let now = crate::sidebar::now_ms();
        let rows = (!folded).then(|| {
            live.iter()
                .map(|agent| self.subagent_dock_row(agent, now, cx))
                .collect::<Vec<_>>()
        });
        Some(
            div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R8)
                .bg(style::panel())
                .overflow_hidden()
                .child(header)
                .children(rows.into_iter().flatten())
                .into_any_element(),
        )
    }

    fn subagent_dock_row(&self, agent: &Subagent, now: i64, cx: &Context<Self>) -> AnyElement {
        // Keyed by the agent, so what a row keeps stays with it as others
        // come and go.
        let key = match (&agent.task, &agent.launch) {
            (Some(task), _) => task.0.clone(),
            (None, Some(launch)) => launch.to_string(),
            (None, None) => String::new(),
        };
        let task = agent.task.clone();
        let stop = (task.as_ref())
            .filter(|t| self.can_stop_subagent(t, cx))
            .cloned()
            .map(|task| {
                div()
                    .id(SharedString::from(format!("agents-dock-stop-{key}")))
                    .flex_none()
                    .cursor_pointer()
                    .text_color(style::muted())
                    .child("Stop")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.stop_subagent(&task, cx)
                    }))
            });
        let doing = match agent.phase {
            SubagentPhase::NeedsApproval => Some("Waiting for your approval".to_owned()),
            _ => agent.activity.clone(),
        };
        let opens = agent.task.clone().filter(|_| agent.openable);
        div()
            .id(SharedString::from(format!("agents-dock-row-{key}")))
            .flex()
            .items_center()
            .gap(style::space::S8)
            .px(style::space::S12)
            .py(style::space::S6)
            .border_t_1()
            .border_color(style::border())
            .ty(style::ty::CAPTION)
            .text_color(style::text())
            .child(
                div()
                    .flex_none()
                    .text_color(subagents::phase_color(agent.phase))
                    .child(subagents::phase_word(agent.phase)),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(gpui::relative(0.4))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(SharedString::from(agent.title.clone())),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(style::faint())
                    .child(SharedString::from(agent.name())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(style::muted())
                    .children(doing.map(SharedString::from)),
            )
            .child(subagents::step_tape(
                SharedString::from(format!("agents-dock-tape-{key}")),
                &agent.tape,
                TapeForm::Compact,
                cx,
            ))
            .children(agent.elapsed_text(now).map(|e| {
                div()
                    .flex_none()
                    .text_color(style::faint())
                    .child(SharedString::from(e))
            }))
            .children(stop)
            .when_some(opens, |d, task| {
                d.cursor_pointer().hover(|s| s.bg(style::hover())).on_click(
                    cx.listener(move |this, _, _, cx| this.open_subagent(task.clone(), cx)),
                )
            })
            .into_any_element()
    }
}
