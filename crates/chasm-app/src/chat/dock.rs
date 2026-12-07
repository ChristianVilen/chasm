//! Below the transcript: what the session's `Live` topic says is waiting
//! on the user or running now, and the prompts on their way to the agent.
//! Requests are answered, tasks stopped and uncertain prompts resent or
//! discarded from here.

use chasm_model::{
    ActionId, AlwaysOffer, LiveState, OpenRequest, Question, Request, RequestId, RunState,
    SessionId, TaskKind, TaskStatus, TurnState,
};
use chasm_protocol::{Action, LiveSnapshot, OutboxStatus, QuestionAnswer, SendMode};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Context, Div, Focusable, FontWeight,
    KeyDownEvent, SharedString, Stateful, Window, div, prelude::*, px, relative,
};

use super::ui::{self, Cap, Tone, button, kbd, text_button};
use super::{ChatView, attachments};
use crate::actions::prompts::needs_recovery;
use crate::actions::{Actions, Busy};
use crate::icons::{Icon, icon};
use crate::style;

/// The options picked for each question of an open `Question` request.
pub(super) type Picks = Vec<Vec<String>>;

/// What a form's questions hold besides their picks: a request asking
/// several questions, or one that may take several options, which is
/// answered as a whole.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Form {
    /// The question the user opened, over the first unanswered one.
    pub open: Option<usize>,
    /// Each question's answer in the user's own words, from the composer.
    pub own: Vec<Option<String>>,
}

/// Whether `questions` are answered as a form rather than by one pick.
impl ChatView {
    /// Whether the questions are answered as a form, one question at a
    /// time: several questions, or one taking any number of answers, of a
    /// harness other than Claude Code, whose questions keep their cards.
    pub(super) fn is_form(&self, questions: &[Question]) -> bool {
        self.harness() != chasm_model::Harness::Claude
            && (questions.len() > 1 || questions.first().is_some_and(|q| q.multi_select))
    }

    pub(super) fn dock(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let live = self.live_ref(cx)?;
        let can_act = self.hub.read(cx).state().can_act();
        let actions = self.actions.read(cx);
        let state = &live.state;
        let unsupported = state
            .open_requests
            .iter()
            .any(|r| matches!(r.req, Request::Unsupported { .. }));
        let running = matches!(state.turn, chasm_model::TurnState::Running { .. });
        let cards: Vec<AnyElement> = state
            .open_requests
            .iter()
            .map(|open| self.request_card(open, can_act, unsupported, running, actions, cx))
            .collect();
        let tasks = self.running_tasks(state, can_act && !unsupported, actions, cx);
        let working = working_line(state);
        let prompts = self.prompts(live, can_act, actions, cx);
        let strip = self.task_strip(state, false, cx);
        if cards.is_empty()
            && tasks.is_none()
            && working.is_none()
            && prompts.is_none()
            && strip.is_none()
        {
            return None;
        }
        Some(
            div()
                .id("dock")
                .flex_none()
                .max_h(relative(0.5))
                .overflow_y_scroll()
                .w_full()
                .flex()
                .justify_center()
                .px(style::column::GUTTER)
                // The cards' gap, clear of the composer's 3px focus ring.
                .pb(style::space::S9)
                .child(
                    div()
                        .w_full()
                        .max_w(style::column::MAX_WIDTH)
                        .flex()
                        .flex_col()
                        .gap(style::space::S6)
                        .children(cards)
                        .children(working)
                        .children(tasks)
                        .children(strip)
                        .children(prompts),
                )
                .into_any_element(),
        )
    }

    /// Tasks other than subagents still running, each with Stop:
    /// background commands, and commands in the foreground, which `Live`
    /// doesn't tell apart.
    fn running_tasks(
        &self,
        state: &LiveState,
        can_act: bool,
        actions: &Actions,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let running: Vec<_> = state
            .tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Running && t.kind != TaskKind::Subagent)
            .collect();
        if running.is_empty() {
            return None;
        }
        let run = match state.run {
            RunState::Running { run } => Some(run),
            _ => None,
        };
        let session = self.session;
        Some(
            div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R8)
                .bg(style::panel())
                .overflow_hidden()
                .children(running.into_iter().enumerate().map(|(i, task)| {
                    let busy = actions.is_busy(&Busy::Stop(session, task.id.clone()));
                    let stop = run
                        .filter(|_| can_act && !busy && self.harness().caps().stop_task)
                        .map(|run| {
                            let task_id = task.id.clone();
                            move |this: &mut Self,
                                  _: &ClickEvent,
                                  _: &mut gpui::Window,
                                  cx: &mut Context<Self>| {
                                let action = Action::StopTask {
                                    session,
                                    run,
                                    task: task_id.clone(),
                                };
                                this.actions.update(cx, |a, cx| {
                                    a.act(Busy::Stop(session, task_id.clone()), action, cx)
                                });
                            }
                        });
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(style::height::H28)
                        .pl(style::space::S10)
                        .pr(style::space::S4)
                        .when(i > 0, |d| d.border_t_1().border_color(style::border()))
                        .text_size(style::size::S12_5)
                        .text_color(style::muted())
                        .child(icon(Icon::Terminal, style::icon::I12).text_color(style::run()))
                        .child(div().flex_none().child("Running"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .font_family(style::mono())
                                .text_size(style::size::S11_5)
                                .text_color(style::text())
                                .child(SharedString::from(task.description.clone())),
                        )
                        .child(
                            text_button(
                                format!("stop-{}", task.id.0),
                                if busy { "Stopping…" } else { "Stop" },
                                stop.is_some(),
                            )
                            .when_some(stop, |b, stop| b.on_click(cx.listener(stop))),
                        )
                }))
                .into_any_element(),
        )
    }

    fn request_card(
        &self,
        open: &OpenRequest,
        can_act: bool,
        unsupported: bool,
        running: bool,
        actions: &Actions,
        cx: &Context<Self>,
    ) -> AnyElement {
        let session = self.session;
        let busy = actions.request_busy(session, &open.id);
        let enabled = can_act && !busy;
        // `.appr`, and `.appr.k-ask` for a question.
        let (tone, edge, fill) = match open.req {
            Request::Question { .. } => (style::ask(), 0.38, 0.04),
            _ => (style::wait(), 0.40, 0.05),
        };
        let card = div()
            .flex()
            .flex_col()
            .gap(style::space::S10)
            .pt(style::space::S12)
            .px(style::space::S14)
            .pb(style::r(13.))
            .border_1()
            .border_color(style::mix(tone, edge, style::border()))
            .bg(style::mix(tone, fill, style::panel()))
            .rounded(style::radius::R10)
            .text_size(style::size::S13)
            .text_color(style::text());
        let deny = self.deny_button(&open.id, enabled, cx);
        match &open.req {
            Request::Approval {
                tool,
                input,
                always,
                ..
            } => {
                let (verb, body) = approval_text(tool, input);
                let always = always.as_ref().and_then(always_label).map(|label| {
                    let request = open.id.clone();
                    let on = enabled && !unsupported;
                    button(
                        format!("always-{}", open.id.provider),
                        "Always allow",
                        Tone::Secondary,
                        on,
                    )
                    .child(
                        div()
                            .min_w_0()
                            .max_w(style::r(320.))
                            .truncate()
                            .font_family(style::mono())
                            .text_size(style::size::S12)
                            .child(SharedString::from(label)),
                    )
                    .when(on, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            let action = Action::ApproveAlways {
                                session,
                                request: request.clone(),
                            };
                            this.actions.update(cx, |a, cx| {
                                a.act(Busy::Request(session, request.clone()), action, cx)
                            });
                        }))
                    })
                });
                let request = open.id.clone();
                let harness = self.harness();
                // With nothing to contrast it with, Allow is just Allow; a
                // Claude Code approval keeps saying once.
                let lone = always.is_none() && harness != chasm_model::Harness::Claude;
                let no_always = lone.then(|| {
                    let tip = SharedString::from(format!(
                        "{} offers no always-allow for this request",
                        harness.as_str()
                    ));
                    div()
                        .id("no-always")
                        .text_size(style::size::S11_5)
                        .text_color(style::faint())
                        .tooltip(move |_, cx| crate::tabs::tip(tip.clone(), cx))
                        .child("No always-allow here")
                });
                let allow = button(
                    format!("allow-{}", open.id.provider),
                    match (busy, lone) {
                        (true, _) => "Sending…",
                        (false, true) => "Allow",
                        (false, false) => "Allow once",
                    },
                    Tone::Primary,
                    enabled && !unsupported,
                )
                .when(enabled && !unsupported, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        let action = Action::Approve {
                            session,
                            request: request.clone(),
                        };
                        this.actions.update(cx, |a, cx| {
                            a.act(Busy::Request(session, request.clone()), action, cx)
                        });
                    }))
                });
                card.child(
                    card_heading(tone).child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(style::space::S6)
                            .min_w_0()
                            .child("Allow")
                            .child(tool_chip(tool.clone()))
                            .child(SharedString::from(verb)),
                    ),
                )
                .children(body.map(|(shell, b)| well(shell, b).into_any_element()))
                .child(
                    buttons()
                        .child(allow)
                        .children(always)
                        .child(div().flex_1())
                        .children(no_always)
                        .child(deny),
                )
                .into_any_element()
            }
            Request::Question { questions } if self.is_form(questions) => self.form_card(
                open,
                questions,
                card,
                enabled && !unsupported,
                busy,
                deny,
                cx,
            ),
            Request::Question { questions } => {
                let picks = self.picks.get(&open.id);
                let single = questions.len() == 1 && !questions[0].multi_select;
                let complete = picks
                    .is_some_and(|p| p.len() == questions.len() && p.iter().all(|q| !q.is_empty()));
                let submit_enabled = enabled && complete && !unsupported;
                let request = open.id.clone();
                let qs = questions.clone();
                let submit = (!single).then(|| {
                    button(
                        format!("answer-{}", open.id.provider),
                        if busy { "Sending…" } else { "Answer" },
                        Tone::Primary,
                        submit_enabled,
                    )
                    .when(submit_enabled, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            let picks = this.picks.get(&request).cloned().unwrap_or_default();
                            this.answer(&request, &qs, picks, cx);
                        }))
                    })
                });
                let options = (questions.get(pick_target(questions, picks, None)))
                    .map_or(0, |q| q.options.len().min(9));
                let keyed = (self.live_ref(cx))
                    .and_then(|l| key_target(&l.state.open_requests))
                    .is_some_and(|k| k.id == open.id);
                let keys = keyed && enabled && !unsupported && options > 0;
                card.children(
                    questions.iter().enumerate().map(|(qi, q)| {
                        self.question(open, qi, q, enabled && !unsupported, busy, cx)
                    }),
                )
                .children(keys.then(|| key_hint(options)))
                .child(buttons().children(submit).child(div().flex_1()).child(deny))
                .into_any_element()
            }
            Request::Unsupported { subtype, .. } => {
                let interrupt_busy = actions.is_busy(&Busy::Interrupt(session));
                let interrupt_enabled = can_act && !interrupt_busy && running;
                card.child(format!(
                    "The agent asked something Chasm can't show ({subtype}). Deny it, or \
                     interrupt the turn."
                ))
                .child(
                    buttons().child(deny).child(
                        button(
                            format!("interrupt-{}", open.id.provider),
                            if interrupt_busy {
                                "Interrupting…"
                            } else {
                                "Interrupt"
                            },
                            Tone::Secondary,
                            interrupt_enabled,
                        )
                        .when(interrupt_enabled, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| this.interrupt(cx)))
                        }),
                    ),
                )
                .into_any_element()
            }
        }
    }

    fn deny_button(&self, request: &RequestId, enabled: bool, cx: &Context<Self>) -> Stateful<Div> {
        let session = self.session;
        let request = request.clone();
        button(
            format!("deny-{}", request.provider),
            "Deny",
            Tone::Secondary,
            enabled,
        )
        .when(enabled, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| {
                this.pick_timer = None;
                let action = Action::Deny {
                    session,
                    request: request.clone(),
                    message: None,
                };
                this.actions.update(cx, |a, cx| {
                    a.act(Busy::Request(session, request.clone()), action, cx)
                });
            }))
        })
    }

    /// A form's card (`.appr.k-ask.qf`): one question open at a time, the
    /// others a line each, answered or not yet, and Submit once each has
    /// an answer.
    #[allow(clippy::too_many_arguments)]
    fn form_card(
        &self,
        open: &OpenRequest,
        questions: &[Question],
        card: Div,
        enabled: bool,
        busy: bool,
        deny: Stateful<Div>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let request = &open.id;
        let picks = self.picks.get(request);
        let form = self.forms.get(request);
        let n = questions.len();
        let current = pick_target(questions, picks, form);
        let done = (0..n).filter(|&qi| answered(picks, form, qi)).count();
        let complete = done == n;
        let keyed = (self.live_ref(cx))
            .and_then(|l| key_target(&l.state.open_requests))
            .is_some_and(|k| k.id == *request);
        let heading = if n == 1 {
            questions[0].question.clone()
        } else {
            format!("The agent has {n} questions")
        };
        let rows = questions.iter().enumerate().map(|(qi, q)| {
            if qi == current {
                self.form_question(open, questions, qi, n > 1, enabled, busy, cx)
            } else {
                self.form_line(open, qi, q, enabled, cx)
            }
        });
        let options = questions[current].options.len().min(8);
        let keys = keyed && enabled && options > 0;
        let submit_enabled = enabled && complete;
        let qs = questions.to_vec();
        let id = request.clone();
        let submit = button(
            format!("submit-{}", request.provider),
            if busy { "Sending…" } else { "Submit answers" },
            Tone::Primary,
            submit_enabled,
        )
        .child(kbd("↵", Cap::OnAccent))
        .when(submit_enabled, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| this.submit(&id, &qs, cx)))
        });
        card.child(
            card_heading(style::ask()).child(div().min_w_0().child(SharedString::from(heading))),
        )
        .child(div().flex().flex_col().gap(style::space::S2).children(rows))
        .children(keys.then(|| form_keys(options)))
        .child(
            buttons()
                .child(submit)
                .child(
                    div()
                        .text_size(style::size::S11_5)
                        .text_color(style::faint())
                        .child(format!("{done} of {n} answered")),
                )
                .child(div().flex_1())
                .child(deny),
        )
        .into_any_element()
    }

    /// The open question of a form: its line, unless it is the form's
    /// only one, then its options and a last one for the user's own words.
    #[allow(clippy::too_many_arguments)]
    fn form_question(
        &self,
        open: &OpenRequest,
        questions: &[Question],
        qi: usize,
        numbered: bool,
        enabled: bool,
        busy: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let q = &questions[qi];
        let picked = self.picks.get(&open.id).and_then(|p| p.get(qi));
        let own = self
            .forms
            .get(&open.id)
            .and_then(|f| f.own.get(qi).cloned().flatten());
        let lit = style::mix(style::ask(), 0.06, style::bg());
        let lit_edge = style::mix(style::ask(), 0.55, style::border());
        let option_row = |id: String, number: usize, on: bool| {
            div()
                .id(SharedString::from(id))
                .flex()
                .items_start()
                .gap(style::r(11.))
                .pt(style::space::S9)
                .pr(style::space::S12)
                .pb(style::space::S10)
                .pl(style::space::S10)
                .border_1()
                .border_color(if on { lit_edge } else { style::border() })
                .rounded(style::radius::R8)
                .bg(if on { lit } else { style::bg() })
                .when(busy, |d| d.opacity(0.6))
                .child(div().mt(px(1.5)).child(kbd(
                    SharedString::from(number.to_string()),
                    if on { Cap::Accent } else { Cap::Outline },
                )))
        };
        let options = q.options.iter().enumerate().map(|(oi, o)| {
            let on = picked.is_some_and(|p| p.contains(&o.label));
            let request = open.id.clone();
            let label = o.label.clone();
            let qs = questions.to_vec();
            option_row(format!("form-{}-{qi}-{oi}", open.id.provider), oi + 1, on)
                .when(q.multi_select, |d| d.child(checkbox(on)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(style::strong())
                                .child(SharedString::from(o.label.clone())),
                        )
                        .children(o.description.clone().map(|d| {
                            div()
                                .mt(style::space::S2)
                                .text_size(style::size::S12_5)
                                .line_height(relative(style::size::LINE_HEIGHT))
                                .text_color(style::muted())
                                .child(SharedString::from(d))
                        })),
                )
                .when(enabled, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.border_color(lit_edge).bg(lit))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pick(&request, &qs, qi, label.clone(), false, cx);
                        }))
                })
                .into_any_element()
        });
        let typed = own.is_some();
        let something_else = option_row(
            format!("form-{}-{qi}-own", open.id.provider),
            q.options.len() + 1,
            typed,
        )
        .when(!typed, |d| d.border_dashed())
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(style::space::S8)
                .min_w_0()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .when(typed, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .text_color(if typed {
                            style::strong()
                        } else {
                            style::muted()
                        })
                        .child(SharedString::from(
                            own.clone().unwrap_or_else(|| "Something else".to_owned()),
                        )),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(style::size::S12)
                        .text_color(style::faint())
                        .child(if typed {
                            "your own answer"
                        } else {
                            "type it in the composer"
                        }),
                ),
        )
        .when(enabled, |d| {
            d.cursor_pointer()
                .on_click(cx.listener(|this, _, window, cx| {
                    let focus = this.editor.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }))
        })
        .into_any_element();
        div()
            .flex()
            .flex_col()
            .gap(style::space::S6)
            .py(style::space::S4)
            .when(numbered, |d| {
                d.child(
                    div()
                        .flex()
                        .items_baseline()
                        .pl(style::r(3.))
                        .child(number_col(qi))
                        .child(
                            div()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(style::strong())
                                .child(SharedString::from(q.question.clone())),
                        )
                        .when(q.multi_select, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .ml(style::space::S8)
                                    .text_size(style::size::S12)
                                    .text_color(style::muted())
                                    .child("Pick any"),
                            )
                        }),
                )
            })
            .children(options)
            .child(something_else)
            .into_any_element()
    }

    /// A form question that isn't open: its answer, or that it has none
    /// yet. A click opens it.
    fn form_line(
        &self,
        open: &OpenRequest,
        qi: usize,
        q: &Question,
        enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let picks = self
            .picks
            .get(&open.id)
            .and_then(|p| p.get(qi))
            .cloned()
            .unwrap_or_default();
        let own = self
            .forms
            .get(&open.id)
            .and_then(|f| f.own.get(qi).cloned().flatten());
        let answer: Vec<String> = picks.into_iter().chain(own).collect();
        let request = open.id.clone();
        let line = div()
            .id(SharedString::from(format!(
                "form-{}-{qi}",
                open.id.provider
            )))
            .flex()
            .items_center()
            .gap(style::space::S8)
            .pt(style::r(5.))
            .pr(style::space::S6)
            .pb(style::r(5.))
            .pl(style::r(3.))
            .rounded(style::radius::R6)
            .text_size(style::size::S12_5)
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(style::mix(style::ask(), 0.07, style::panel())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.forms.entry(request.clone()).or_default().open = Some(qi);
                        cx.notify();
                    }))
            });
        if answer.is_empty() {
            line.child(number_col(qi))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(style::faint())
                        .child(SharedString::from(q.question.clone())),
                )
                .into_any_element()
        } else {
            line.child(
                div()
                    .flex_none()
                    .w(style::r(14.))
                    .child(icon(Icon::Check, style::icon::I12).text_color(style::run())),
            )
            // The answer follows its question, as `.fq.done` reads.
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(style::muted())
                    .child(SharedString::from(q.question.clone())),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.45))
                    .truncate()
                    .text_color(style::text())
                    .child(SharedString::from(answer.join(", "))),
            )
            .into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn question(
        &self,
        open: &OpenRequest,
        qi: usize,
        q: &Question,
        enabled: bool,
        busy: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let picked = self.picks.get(&open.id).and_then(|p| p.get(qi));
        // Every question's heading has the card's dot, so several read as
        // a list.
        div()
            .flex()
            .flex_col()
            .gap(style::space::S10)
            .child(
                card_heading(style::ask())
                    .children(q.header.clone().map(|h| {
                        div()
                            .flex_none()
                            .px(style::space::S6)
                            .py(px(1.))
                            .rounded(style::radius::R4)
                            .bg(style::mix(style::ask(), 0.14, style::panel2()))
                            .text_size(style::size::S12)
                            .text_color(style::ask())
                            .child(SharedString::from(h))
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .child(SharedString::from(q.question.clone())),
                    ),
            )
            .child(div().flex().flex_col().gap(style::space::S6).children(
                q.options.iter().enumerate().map(|(oi, o)| {
                    let on = picked.is_some_and(|p| p.contains(&o.label));
                    let request = open.id.clone();
                    let label = o.label.clone();
                    let questions = match &open.req {
                        Request::Question { questions } => questions.clone(),
                        _ => Vec::new(),
                    };
                    let lit = style::mix(style::accent(), 0.07, style::bg());
                    let number = SharedString::from((oi + 1).to_string());
                    let group = SharedString::from(format!(
                        "opt-{}-{}-{qi}-{oi}",
                        self.session, open.id.provider
                    ));
                    // `.opt`, and `.opt.hi` once picked or under the pointer.
                    div()
                        .id(SharedString::from(format!(
                            "opt-{}-{qi}-{oi}",
                            open.id.provider
                        )))
                        .group(group.clone())
                        .flex()
                        .items_start()
                        .gap(style::r(11.))
                        .pt(style::space::S9)
                        .pr(style::space::S12)
                        .pb(style::space::S10)
                        .pl(style::space::S10)
                        .border_1()
                        .border_color(if on { style::accent() } else { style::border() })
                        .rounded(style::radius::R8)
                        .bg(if on { lit } else { style::bg() })
                        .when(enabled, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.border_color(style::accent()).bg(lit))
                        })
                        .when(busy, |d| d.opacity(0.6))
                        .child(div().mt(px(1.5)).child(if on {
                            kbd(number, Cap::Accent)
                        } else {
                            kbd(number, Cap::Outline).when(enabled, |k| {
                                k.group_hover(group, |s| {
                                    s.border_color(style::accent()).text_color(style::text())
                                })
                            })
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(style::strong())
                                        .child(SharedString::from(o.label.clone())),
                                )
                                .children(o.description.clone().map(|d| {
                                    div()
                                        .mt(style::space::S2)
                                        .text_size(style::size::S12_5)
                                        .line_height(relative(style::size::LINE_HEIGHT))
                                        .text_color(style::muted())
                                        .child(SharedString::from(d))
                                })),
                        )
                        .when(enabled, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.pick(&request, &questions, qi, label.clone(), false, cx);
                            }))
                        })
                }),
            ))
            .children(q.multi_select.then(|| hint("Several may be chosen.")))
            .into_any_element()
    }

    /// Picks option `label` of question `qi`. The only option of a lone
    /// single-choice question answers it, at once from a click, or from a
    /// key once the pick has shown; otherwise a single choice replaces the
    /// question's pick and a multiple choice is toggled.
    fn pick(
        &mut self,
        request: &RequestId,
        questions: &[Question],
        qi: usize,
        label: String,
        from_key: bool,
        cx: &mut Context<Self>,
    ) {
        // A newer pick replaces the one a key left to answer.
        self.pick_timer = None;
        let single = questions.len() == 1 && !questions[0].multi_select;
        if single && !from_key {
            self.answer(request, questions, vec![vec![label]], cx);
            return;
        }
        let picks = self
            .picks
            .entry(request.clone())
            .or_insert_with(|| vec![Vec::new(); questions.len()]);
        let chosen = &mut picks[qi];
        if questions[qi].multi_select {
            if let Some(ix) = chosen.iter().position(|l| *l == label) {
                chosen.remove(ix);
            } else {
                chosen.push(label.clone());
            }
        } else {
            *chosen = vec![label.clone()];
        }
        if self.is_form(questions) {
            let form = self.forms.entry(request.clone()).or_default();
            if questions[qi].multi_select {
                // Toggling stays on its question.
                form.open = Some(qi);
            } else {
                // A pick replaces the question's own answer, and moves on.
                if let Some(own) = form.own.get_mut(qi) {
                    *own = None;
                }
                form.open = None;
            }
        }
        if single {
            let (request, questions) = (request.clone(), questions.to_vec());
            self.pick_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(KEY_PICK_SHOWN).await;
                this.update(cx, |this, cx| {
                    if this.can_pick(&request, cx).is_some() {
                        this.answer(&request, &questions, vec![vec![label]], cx);
                    }
                })
                .ok();
            }));
        }
        cx.notify();
    }

    /// A digit key picks that option of the first open question's
    /// [`pick_target`], unless the composer has focus and text or a
    /// modifier is held. Its repeats while held do nothing more. Keys
    /// typed into the find bar are its own.
    pub(super) fn pick_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_focused(window, cx) {
            return;
        }
        let key = &event.keystroke;
        if key.key == "enter" && !key.modifiers.modified() && !event.is_held {
            let composing = self.editor.read(cx).focus_handle(cx).is_focused(window);
            if !composing && let Some((request, questions)) = self.form_target(cx) {
                cx.stop_propagation();
                self.advance(&request, &questions, cx);
            }
            return;
        }
        let Some(n) = (key.key.len() == 1)
            .then(|| key.key.parse::<usize>().ok())
            .flatten()
            .filter(|n| (1..=9).contains(n))
        else {
            return;
        };
        if key.modifiers.modified() {
            return;
        }
        let editor = self.editor.read(cx);
        if editor.focus_handle(cx).is_focused(window) && !editor.text().is_empty() {
            return;
        }
        let Some(request) = self
            .live_ref(cx)
            .and_then(|l| key_target(&l.state.open_requests).map(|open| open.id.clone()))
        else {
            return;
        };
        let Some(questions) = self.can_pick(&request, cx) else {
            return;
        };
        let qi = pick_target(
            &questions,
            self.picks.get(&request),
            self.forms.get(&request),
        );
        // Past a form's options, its own answer: typed in the composer.
        if self.is_form(&questions) && questions.get(qi).is_some_and(|q| n == q.options.len() + 1) {
            cx.stop_propagation();
            if !event.is_held {
                let focus = self.editor.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                cx.notify();
            }
            return;
        }
        let Some(option) = questions.get(qi).and_then(|q| q.options.get(n - 1)) else {
            return;
        };
        let label = option.label.clone();
        cx.stop_propagation();
        // A held key's repeats are its first press's, not text.
        if !event.is_held {
            self.pick(&request, &questions, qi, label, true, cx);
        }
    }

    /// The questions of `request` if it is open and can be answered now.
    fn can_pick(&self, request: &RequestId, cx: &Context<Self>) -> Option<Vec<Question>> {
        if !self.hub.read(cx).state().can_act()
            || self.actions.read(cx).request_busy(self.session, request)
        {
            return None;
        }
        let open = &self.live_ref(cx)?.state.open_requests;
        if open
            .iter()
            .any(|r| matches!(r.req, Request::Unsupported { .. }))
        {
            return None;
        }
        open.iter().find_map(|r| match &r.req {
            Request::Question { questions } if r.id == *request => Some(questions.clone()),
            _ => None,
        })
    }

    fn answer(
        &mut self,
        request: &RequestId,
        questions: &[Question],
        picks: Picks,
        cx: &mut Context<Self>,
    ) {
        let session = self.session;
        let own = self
            .forms
            .get(request)
            .map(|f| f.own.clone())
            .unwrap_or_default();
        let answers = questions
            .iter()
            .zip(picks)
            .enumerate()
            .map(|(qi, (q, labels))| QuestionAnswer {
                question: q.question.clone(),
                labels,
                text: own.get(qi).cloned().flatten(),
            })
            .collect();
        let action = Action::Answer {
            session,
            request: request.clone(),
            answers,
        };
        self.actions.update(cx, |a, cx| {
            a.act(Busy::Request(session, request.clone()), action, cx)
        });
    }

    /// Prompts on their way: uncertain writes to resend or discard, the
    /// queue, and those just sent.
    fn prompts(
        &self,
        live: &LiveSnapshot,
        can_act: bool,
        actions: &Actions,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let session = self.session;
        let recover: Vec<AnyElement> = live
            .outbox
            .iter()
            .filter(|r| needs_recovery(r))
            .map(|row| {
                let busy = actions.is_busy(&Busy::Outbox(session, row.intent_id.clone()))
                    || actions.is_busy(&Busy::Resend(session, row.intent_id.clone()));
                let enabled = can_act && !busy;
                let why = match row.status {
                    OutboxStatus::Uncertain => "May not have reached the agent",
                    OutboxStatus::Failed => "Couldn't be sent",
                    _ => "Not sent: its run ended first",
                };
                let text = row.text.clone().unwrap_or_default();
                let attachments = row.attachments.clone();
                let (resend_intent, discard_intent) =
                    (row.intent_id.clone(), row.intent_id.clone());
                bubble(attachments::with_summary(&text, &attachments))
                    .border_color(style::alpha(style::fail(), 0.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(style::r(10.))
                            .text_size(style::size::S11_5)
                            .child(div().flex_1().text_color(style::fail()).child(why))
                            .child(
                                text_button(format!("resend-{}", row.intent_id), "Resend", enabled)
                                    .when(enabled, |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            let (intent, text, attachments) = (
                                                resend_intent.clone(),
                                                text.clone(),
                                                attachments.clone(),
                                            );
                                            this.actions.update(cx, |a, cx| {
                                                a.resend(session, intent, text, attachments, cx)
                                            });
                                        }))
                                    }),
                            )
                            .child(
                                text_button(
                                    format!("discard-{}", row.intent_id),
                                    "Discard",
                                    enabled,
                                )
                                .when(enabled, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        let intent_id = discard_intent.clone();
                                        this.actions.update(cx, |a, cx| {
                                            a.act(
                                                Busy::Outbox(session, intent_id.clone()),
                                                Action::Discard { session, intent_id },
                                                cx,
                                            )
                                        });
                                    }))
                                }),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        let pending: Vec<AnyElement> = actions
            .prompts
            .shown(session, Some(live))
            .map(|p| {
                let label = match p.mode {
                    SendMode::Steer => "Steering…",
                    SendMode::Queue => "Sending…",
                };
                bubble(attachments::with_summary(&p.text, &p.attachments))
                    .opacity(0.7)
                    .child(
                        div()
                            .text_size(style::size::S11)
                            .text_color(style::faint())
                            .child(label),
                    )
                    .into_any_element()
            })
            .collect();
        let queued = (!live.queued.is_empty()).then(|| {
            let running = matches!(live.state.turn, TurnState::Running { .. });
            // A harness that can't steer takes a prompt only between turns.
            let sends_now = !running || self.harness().caps().steer;
            let held = self.setup_row().is_some();
            let n = live.queued.len();
            strip()
                .child(
                    div()
                        .h(style::height::H28)
                        .px(style::space::S10)
                        .flex()
                        .items_center()
                        .text_color(style::muted())
                        .child(SharedString::from(format!(
                            "{n} queued{}",
                            if held {
                                " · runs after setup"
                            } else if running {
                                " · runs after this turn"
                            } else {
                                ""
                            }
                        ))),
                )
                .when_some(live.resume_blocked.as_deref(), |d, why| {
                    d.child(
                        div()
                            .px(style::space::S10)
                            .pb(style::space::S6)
                            .text_size(style::size::S11)
                            .text_color(style::muted())
                            .child(SharedString::from(format!(
                                "Can't resume the agent: {why}. Send now tries again."
                            ))),
                    )
                })
                .children(live.queued.iter().enumerate().map(|(i, q)| {
                    let blocked = live.resume_blocked.is_some();
                    let prompt = q.action;
                    let enabled = can_act && !actions.is_busy(&Busy::Queued(session, prompt));
                    let act =
                        |name: &str, label, action: fn(SessionId, ActionId) -> Option<Action>| {
                            text_button(format!("q{name}-{prompt}"), label, enabled).when(
                                enabled,
                                |b| {
                                    b.on_click(cx.listener(move |this, _, window, cx| {
                                        let Some(action) = action(session, prompt) else {
                                            let edited = this.actions.update(cx, |a, cx| {
                                                a.edit_queued(session, prompt, cx)
                                            });
                                            if edited {
                                                let focus = this.editor.read(cx).focus_handle(cx);
                                                focus.focus(window, cx);
                                            }
                                            return;
                                        };
                                        this.actions.update(cx, |a, cx| {
                                            a.act(Busy::Queued(session, prompt), action, cx)
                                        });
                                    }))
                                },
                            )
                        };
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S2)
                        .h(style::height::H28)
                        .pl(style::space::S10)
                        .pr(style::space::S4)
                        .border_t_1()
                        .border_color(style::border())
                        .child(
                            div()
                                .flex_none()
                                .w(style::r(18.))
                                .font_family(style::mono())
                                .text_size(style::size::S11)
                                .text_color(style::faint())
                                .child(SharedString::from((i + 1).to_string())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_color(style::text())
                                .child(SharedString::from(attachments::with_summary(
                                    &first_line(&q.text),
                                    &q.attachments,
                                ))),
                        )
                        .when(q.mode == SendMode::Steer, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(style::space::S5)
                                    .text_size(style::size::S11)
                                    .text_color(style::muted())
                                    .child(
                                        icon(Icon::Steer, style::icon::I11)
                                            .text_color(style::muted()),
                                    )
                                    .child("Steer"),
                            )
                        })
                        .child(act("edit", "Edit", |_, _| None))
                        // Sending again retries a resume that can't start,
                        // whichever way the prompt was queued.
                        .when((q.mode == SendMode::Queue && sends_now) || blocked, |d| {
                            d.child(act("send", "Send now", |session, prompt| {
                                Some(Action::SendQueuedNow { session, prompt })
                            }))
                        })
                        .child(
                            act("rm", "", |session, prompt| {
                                Some(Action::RemoveQueued { session, prompt })
                            })
                            .flex()
                            .items_center()
                            .py(style::r(4.))
                            .child(icon(Icon::X, style::icon::I11).text_color(style::muted())),
                        )
                }))
                .into_any_element()
        });
        if recover.is_empty() && pending.is_empty() && queued.is_none() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(style::space::S6)
                .children(recover)
                .children(pending)
                .children(queued)
                .into_any_element(),
        )
    }

    /// Forgets the picks of requests no longer open.
    pub(super) fn prune_picks(&mut self, open: &[OpenRequest]) {
        self.picks.retain(|id, _| open.iter().any(|r| r.id == *id));
        self.forms.retain(|id, _| open.iter().any(|r| r.id == *id));
    }

    /// The form keys and the composer answer now, and its questions.
    fn form_target(&self, cx: &Context<Self>) -> Option<(RequestId, Vec<Question>)> {
        let request = self
            .live_ref(cx)
            .and_then(|l| key_target(&l.state.open_requests))?
            .id
            .clone();
        let questions = self.can_pick(&request, cx).filter(|q| self.is_form(q))?;
        Some((request, questions))
    }

    /// The number of the form question the composer answers, from 1.
    pub(super) fn own_answer_to(&self, cx: &Context<Self>) -> Option<usize> {
        let (request, questions) = self.form_target(cx)?;
        Some(
            pick_target(
                &questions,
                self.picks.get(&request),
                self.forms.get(&request),
            ) + 1,
        )
    }

    /// Whether question `qi` has an answer: a pick or the user's own.
    fn answered(&self, request: &RequestId, qi: usize) -> bool {
        answered(self.picks.get(request), self.forms.get(request), qi)
    }

    /// Moves on from the open question to the next one without an answer,
    /// or submits the form once each has one.
    fn advance(&mut self, request: &RequestId, questions: &[Question], cx: &mut Context<Self>) {
        let n = questions.len();
        if (0..n).all(|qi| self.answered(request, qi)) {
            self.submit(request, questions, cx);
            return;
        }
        let current = pick_target(questions, self.picks.get(request), self.forms.get(request));
        let next = (1..n)
            .map(|d| (current + d) % n)
            .find(|&qi| !self.answered(request, qi));
        if let Some(next) = next {
            self.forms.entry(request.clone()).or_default().open = Some(next);
            cx.notify();
        }
    }

    fn submit(&mut self, request: &RequestId, questions: &[Question], cx: &mut Context<Self>) {
        let mut picks = self.picks.get(request).cloned().unwrap_or_default();
        picks.resize(questions.len(), Vec::new());
        self.answer(request, questions, picks, cx);
    }

    /// Takes the composer's text as the open form question's own answer,
    /// if a form is open; whether it did. Empty text moves on instead.
    pub(super) fn own_answer(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let Some((request, questions)) = self.form_target(cx) else {
            return false;
        };
        let text = text.trim();
        if text.is_empty() {
            self.advance(&request, &questions, cx);
            return true;
        }
        let qi = pick_target(
            &questions,
            self.picks.get(&request),
            self.forms.get(&request),
        );
        if !questions[qi].multi_select
            && let Some(picks) = self.picks.get_mut(&request)
            && let Some(p) = picks.get_mut(qi)
        {
            p.clear();
        }
        let form = self.forms.entry(request.clone()).or_default();
        form.own.resize(questions.len(), None);
        form.own[qi] = Some(text.to_owned());
        form.open = None;
        self.editor.update(cx, |editor, cx| editor.set_text("", cx));
        cx.notify();
        true
    }
}

/// What the running turn is doing (`.live`): a spinner, the shimmering
/// verb and how long it has run.
fn working_line(state: &LiveState) -> Option<AnyElement> {
    let TurnState::Running { since_ms, .. } = state.turn else {
        return None;
    };
    // An open request is the more useful thing to look at.
    if !state.open_requests.is_empty() {
        return None;
    }
    let elapsed = div()
        .flex_none()
        .text_size(style::size::S11_5)
        .text_color(style::faint())
        .with_animation(
            "working-for",
            Animation::new(std::time::Duration::from_secs(1))
                .repeat()
                .with_max_fps(1.),
            move |el, _| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                el.child(format!("Working for {}", duration((now - since_ms) / 1000)))
            },
        );
    Some(
        div()
            .flex()
            .items_center()
            .gap_2()
            .min_h(style::height::H24)
            .pl(style::space::S2)
            .text_size(style::size::S12_5)
            .text_color(style::muted())
            .child(ui::spinner(style::icon::I11, style::run()))
            .child(ui::shimmer("Working"))
            .child(div().flex_1())
            .child(elapsed)
            .into_any_element(),
    )
}

/// `ms` as `41.0s` under a minute, else as [`duration`] has it.
pub(super) fn duration_ms(ms: i64) -> String {
    let tenths = (ms.max(0) + 50) / 100;
    if tenths < 600 {
        format!("{}.{}s", tenths / 10, tenths % 10)
    } else {
        duration(tenths / 10)
    }
}

/// `secs` as `42s`, `3m 05s` or `1h 02m`.
pub(super) fn duration(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs / 60 % 60),
    }
}

fn first_line(text: &str) -> String {
    text.trim().lines().next().unwrap_or("").to_owned()
}

/// A prompt as the user's bubble, right-aligned as in the transcript.
fn bubble(text: String) -> Div {
    div()
        .self_end()
        .max_w(relative(0.8))
        .flex()
        .flex_col()
        .gap(style::space::S5)
        .px(style::r(13.))
        .py(style::space::S8)
        .rounded_tl(style::radius::R12)
        .rounded_tr(style::radius::R12)
        .rounded_bl(style::radius::R12)
        .rounded_br(style::radius::R4)
        .border_1()
        .border_color(style::border())
        .bg(style::panel2())
        .text_size(style::size::S13_5)
        .text_color(style::text())
        .child(SharedString::from(text))
}

/// A bordered strip above the composer (`.qdock`, `.tdock`, `.bgdock`).
fn strip() -> Div {
    div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(style::border())
        .rounded(style::radius::R8)
        .bg(style::panel())
        .overflow_hidden()
        .text_size(style::size::S12_5)
}

/// A request card's first line (`.appr .q`): its dot, then what the
/// caller adds.
fn card_heading(tone: gpui::Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S10)
        .pl(style::r(3.))
        .text_size(style::size::S13_5)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::strong())
        .child(ui::halo_dot(tone))
}

/// The tool an approval names (`.appr .q .tk`).
fn tool_chip(tool: String) -> Div {
    div()
        .flex_none()
        .px(style::space::S6)
        .py(px(1.))
        .rounded(style::radius::R4)
        .bg(style::mix(style::wait(), 0.14, style::panel2()))
        .font_family(style::mono())
        .text_size(style::size::S12)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::wait())
        .child(SharedString::from(tool))
}

fn buttons() -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(style::space::S8)
}

/// What the approval asks, after the tool name, and all of the input it
/// would allow.
/// A shell command's text comes without its `$`, which the well adds.
fn approval_text(tool: &str, input: &serde_json::Value) -> (String, Option<(bool, String)>) {
    let field = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    let json = || match input {
        serde_json::Value::Object(m) if m.is_empty() => None,
        _ => Some(serde_json::to_string_pretty(input).unwrap_or_default()),
    };
    let (verb, text) = match tool {
        "Bash" => ("to run this command?".into(), field("command")),
        "Edit" => (
            "to change this file?".into(),
            match (field("file_path"), field("old_string"), field("new_string")) {
                (Some(path), Some(old), Some(new)) => Some(format!(
                    "{path}\n\n{}\n{}",
                    prefixed("- ", &old),
                    prefixed("+ ", &new)
                )),
                _ => json(),
            },
        ),
        "Write" => (
            "to write this file?".into(),
            match (field("file_path"), field("content")) {
                (Some(path), Some(content)) => Some(format!("{path}\n\n{content}")),
                _ => json(),
            },
        ),
        "WebFetch" => ("to fetch this page?".into(), field("url")),
        _ => ("to run?".into(), json()),
    };
    (verb, text.map(|t| (tool == "Bash", t)))
}

/// How long a key-picked option shows picked before it answers.
const KEY_PICK_SHOWN: Duration = Duration::from_millis(200);

/// The request digit keys answer: the first open question.
fn key_target(open: &[OpenRequest]) -> Option<&OpenRequest> {
    open.iter()
        .find(|r| matches!(r.req, Request::Question { .. }))
}

/// The question digit keys pick for: the one the user opened, else the
/// first without an answer, or once each has one, the last.
fn pick_target(questions: &[Question], picks: Option<&Picks>, form: Option<&Form>) -> usize {
    form.and_then(|f| f.open)
        .filter(|&qi| qi < questions.len())
        .or_else(|| (0..questions.len()).find(|&qi| !answered(picks, form, qi)))
        .unwrap_or(questions.len().saturating_sub(1))
}

fn answered(picks: Option<&Picks>, form: Option<&Form>, qi: usize) -> bool {
    picks.is_some_and(|p| p.get(qi).is_some_and(|p| !p.is_empty()))
        || form.is_some_and(|f| f.own.get(qi).is_some_and(Option::is_some))
}

/// A form question's number, in its own column.
fn number_col(qi: usize) -> Div {
    div()
        .flex_none()
        .w(style::r(14.))
        .font_family(style::mono())
        .text_size(style::size::S11)
        .text_color(style::faint())
        .child(SharedString::from((qi + 1).to_string()))
}

/// A multiple-choice option's box, checked once picked.
fn checkbox(on: bool) -> Div {
    div()
        .flex_none()
        .mt(style::r(2.))
        .size(style::r(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R4)
        .map(|d| {
            if on {
                d.bg(style::ask())
                    .child(icon(Icon::Check, style::r(10.)).text_color(style::bg()))
            } else {
                d.border(px(1.5)).border_color(style::edge())
            }
        })
}

/// What a form's keys do (`.qf .alt`).
fn form_keys(n: usize) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(style::space::S5)
        .pl(style::r(3.))
        .text_size(style::size::S11_5)
        .text_color(style::faint())
        .child("Press")
        .child(kbd("1", Cap::Outline))
        .when(n > 1, |d| {
            d.child("–")
                .child(kbd(SharedString::from(n.to_string()), Cap::Outline))
        })
        .child("to pick (or toggle),")
        .child(kbd("↵", Cap::Outline))
        .child("for the next question (or to submit), or type your own answer below")
}

/// "Press 1–N to pick" for the question keys pick for (`.alt`).
fn key_hint(n: usize) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .pl(style::r(3.))
        .text_size(style::size::S11_5)
        .text_color(style::faint())
        .child("Press")
        .child(kbd("1", Cap::Outline))
        .when(n > 1, |d| {
            d.child("–")
                .child(kbd(SharedString::from(n.to_string()), Cap::Outline))
        })
        .child("to pick")
}

/// What Always allow names: for rules, every rule it grants, each as the
/// command or path it matches with a trailing wildcard dropped, or as its
/// tool for a rule over all the tool's calls; for an option, its label.
/// `None` for an offer of no rules, which chasmd would refuse.
fn always_label(offer: &AlwaysOffer) -> Option<String> {
    match offer {
        AlwaysOffer::Rules { rules } if rules.is_empty() => None,
        AlwaysOffer::Rules { rules } => Some(
            rules
                .iter()
                .map(|rule| match &rule.content {
                    Some(content) => content.strip_suffix(":*").unwrap_or(content),
                    None => &rule.tool,
                })
                .collect::<Vec<_>>()
                .join(", "),
        ),
        AlwaysOffer::Option { label, .. } => Some(label.clone()),
    }
}

fn prefixed(prefix: &str, text: &str) -> String {
    text.lines()
        .map(|l| format!("{prefix}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What an approval would allow, in a well (`.appr pre`); a shell
/// command follows a faint `$`.
fn well(shell: bool, text: String) -> Div {
    div()
        .flex()
        .gap(style::space::S9)
        .px(style::r(11.))
        .py(style::space::S8)
        .rounded(style::radius::R6)
        .bg(style::well())
        .border_1()
        .border_color(style::border())
        .font_family(style::mono())
        .text_size(style::size::S12)
        .line_height(relative(style::size::LINE_HEIGHT))
        .text_color(style::text())
        .when(shell, |d| {
            d.child(div().flex_none().text_color(style::faint()).child("$"))
        })
        .child(div().min_w_0().child(SharedString::from(text)))
}

fn hint(text: &'static str) -> Div {
    div()
        .text_size(style::size::S11_5)
        .text_color(style::faint())
        .child(text)
}
