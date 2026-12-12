//! The agent pane: the open subagent's own transcript beside the lead's
//! conversation, read-only, within the chat. Beside it where the chat is
//! wide enough, over its right side where it isn't.

use std::cell::Cell;
use std::rc::Rc;

use chasm_model::ItemBody;
use gpui::{
    AnyElement, Context, Div, Pixels, ScrollHandle, SharedString, Stateful, Window, canvas, div,
    prelude::*, px, relative,
};

use super::ChatView;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use crate::subagents::{self, Subagent, TapeForm};

/// What the pane keeps between frames.
#[derive(Default)]
pub(super) struct State {
    /// The chat's width as last painted, which decides where the pane
    /// goes.
    width: Rc<Cell<Option<Pixels>>>,
    scroll: ScrollHandle,
}

impl State {
    /// Readies the pane for another agent: at the top of its transcript.
    pub(super) fn opened(&mut self) {
        self.scroll = ScrollHandle::new();
    }
}

/// The chat's width from which the pane goes beside the conversation
/// rather than over it.
const BESIDE_FROM: Pixels = px(760.);
/// The share of the chat's width the pane takes beside the conversation,
/// and over it.
const SHARE: f32 = 0.45;
const OVER_SHARE: f32 = 0.9;
/// The ticks the wide tape shows before the chat's width is known.
const COMPACT_FALLBACK: usize = subagents::COMPACT_TICKS;

impl ChatView {
    /// `lead`, the lead's conversation with its dock and composer, with
    /// the open subagent's pane beside or over it; `lead` alone while no
    /// subagent is open.
    pub(super) fn with_subagent_pane(
        &mut self,
        lead: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = self.agent_pane.width.clone();
        let measure = canvas(
            move |bounds, _, _| width.set(Some(bounds.size.width)),
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let beside = (self.agent_pane.width.get()).is_none_or(|w| w >= BESIDE_FROM);
        let share = if beside { SHARE } else { OVER_SHARE };
        // The header's inner width, which the wide tape fills.
        let rem = window.rem_size();
        let inner = (self.agent_pane.width.get())
            .map(|w| w * share - style::space::S16.to_pixels(rem) * 2.);
        let fit = inner.map_or(COMPACT_FALLBACK, |w| subagents::tape::wide_fit(w, rem));
        let Some(pane) = self.subagent_pane(fit, cx) else {
            return div()
                .size_full()
                .relative()
                .child(measure)
                .child(lead)
                .into_any_element();
        };
        let pane = pane.w(relative(share));
        if beside {
            div()
                .size_full()
                .relative()
                .flex()
                .child(measure)
                .child(div().flex_1().min_w_0().h_full().child(lead))
                .child(
                    pane.flex_none()
                        .h_full()
                        .border_l_1()
                        .border_color(style::border()),
                )
                .into_any_element()
        } else {
            div()
                .size_full()
                .relative()
                .child(measure)
                .child(lead)
                .child(
                    pane.absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .border_l_1()
                        .border_color(style::border())
                        .shadow_lg(),
                )
                .into_any_element()
        }
    }

    /// The pane of the open subagent: its header, its tape `fit` ticks
    /// wide, then its transcript as plain lines.
    fn subagent_pane(&mut self, fit: usize, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let task = self.subagent_open()?.clone();
        let agent = self.open_agent(cx);
        let header = self.subagent_pane_header(&task, agent.as_ref(), fit, cx);
        let lines: Vec<AnyElement> = self
            .agent_scope(cx)
            .into_iter()
            .flat_map(|view| view.rows.values())
            .filter_map(|row| transcript_line(&row.item.body))
            .map(|line| {
                div()
                    .ty(style::ty::BODY)
                    .text_color(style::text())
                    .child(SharedString::from(line))
                    .into_any_element()
            })
            .collect();
        let body = div()
            .id("agent-pane-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.agent_pane.scroll)
            .flex()
            .flex_col()
            .gap(style::space::S8)
            .p(style::space::S16)
            .when(lines.is_empty(), |d| {
                d.child(
                    div()
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child("Nothing to show yet"),
                )
            })
            .children(lines);
        Some(
            div()
                .id("agent-pane")
                .bg(style::bg())
                .flex()
                .flex_col()
                .occlude()
                .child(header)
                .child(body),
        )
    }

    fn subagent_pane_header(
        &self,
        task: &chasm_model::TaskId,
        agent: Option<&Subagent>,
        fit: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let now = crate::sidebar::now_ms();
        let name = agent.map_or_else(|| subagents::FALLBACK_NAME.to_owned(), Subagent::name);
        let title = agent.map(|a| a.title.clone()).unwrap_or_default();
        let phase = agent.map(|a| a.phase);
        let facts = [
            phase.map(subagents::phase_word).map(str::to_owned),
            agent.and_then(|a| a.elapsed_text(now)),
            agent.and_then(Subagent::step_count).map(|n| match n {
                1 => "1 step".to_owned(),
                n => format!("{n} steps"),
            }),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let stop = self.can_stop_subagent(task, cx).then(|| {
            let task = task.clone();
            div()
                .id("agent-pane-stop")
                .flex_none()
                .px(style::space::S6)
                .rounded(style::radius::R4)
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .child("Stop")
                .on_click(cx.listener(move |this, _, _, cx| this.stop_subagent(&task, cx)))
        });
        let close = div()
            .id("agent-pane-close")
            .flex_none()
            .p(style::space::S4)
            .rounded(style::radius::R4)
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            .child(icon(Icon::X, style::icon::I13).text_color(style::faint()))
            .on_click(cx.listener(|this, _, window, cx| this.close_subagent(window, cx)));
        let tape = agent
            .filter(|a| a.tape.total() > 0)
            .map(|a| subagents::step_tape("agent-pane-tape", &a.tape, TapeForm::Wide { fit }, cx));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(style::space::S4)
            .px(style::space::S16)
            .py(style::space::S10)
            .border_b_1()
            .border_color(style::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .ty(style::ty::LABEL)
                            .text_color(style::strong())
                            .child(SharedString::from(title)),
                    )
                    .children(stop)
                    .child(close),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .ty(style::ty::CAPTION)
                    .text_color(phase.map_or(style::muted(), subagents::phase_color))
                    .child(SharedString::from(name))
                    .child(
                        div()
                            .text_color(style::muted())
                            .child(SharedString::from(facts)),
                    ),
            )
            .children(tape)
    }
}

/// One line of a subagent's transcript, plainly: what it said, and each
/// tool it called with what it called it on.
fn transcript_line(body: &ItemBody) -> Option<String> {
    match body {
        ItemBody::AssistantText { text, .. } => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        }
        ItemBody::ToolCall { name, input, .. } => {
            let on = ["command", "file_path", "path", "pattern", "url", "query"]
                .iter()
                .find_map(|k| input[*k].as_str());
            Some(match on {
                Some(on) => format!("{name} {}", on.lines().next().unwrap_or_default()),
                None => name.clone(),
            })
        }
        ItemBody::UserMessage { text, .. } => Some(text.trim().to_owned()),
        _ => None,
    }
}
