//! Below the transcript: what the session's `Live` topic says is waiting
//! on the user or running now, and the prompts on their way to the agent.
//! Requests are answered, tasks stopped and uncertain prompts resent or
//! discarded from here.

use chasm_model::{
    LiveState, OpenRequest, Question, Request, RequestId, RunState, TaskKind, TaskStatus, TurnState,
};
use chasm_protocol::{Action, LiveSnapshot, OutboxStatus, QuestionAnswer, SendMode};
use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, SharedString, Stateful, div, prelude::*, px,
    relative,
};

use super::ChatView;
use crate::actions::prompts::needs_recovery;
use crate::actions::{Actions, Busy};
use crate::style;

/// The options picked for each question of an open `Question` request.
pub(super) type Picks = Vec<Vec<String>>;

impl ChatView {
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
        if cards.is_empty() && tasks.is_none() && working.is_none() && prompts.is_none() {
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
                .px(px(24.))
                .pb(px(10.))
                .child(
                    div()
                        .w_full()
                        .max_w(px(752.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .children(prompts)
                        .children(working)
                        .children(tasks)
                        .children(cards),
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
                    let stop = run.filter(|_| can_act && !busy).map(|run| {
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
                        .h(px(28.))
                        .pl(px(10.))
                        .pr(px(4.))
                        .when(i > 0, |d| d.border_t_1().border_color(style::border()))
                        .text_size(style::size::S12)
                        .text_color(style::text2())
                        .child(
                            div()
                                .flex_none()
                                .size(px(6.))
                                .rounded_full()
                                .bg(style::run()),
                        )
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
                                .text_color(style::soft())
                                .child(SharedString::from(task.description.clone())),
                        )
                        .child(
                            quiet_button(
                                SharedString::from(format!("stop-{}", task.id.0)),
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
        let card = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .border_1()
            .border_color(style::alpha(style::wait(), 0.45))
            .bg(style::alpha(style::wait(), 0.06))
            .rounded(style::radius::R10)
            .text_size(style::size::S13)
            .text_color(style::text());
        let deny = self.deny_button(&open.id, enabled, cx);
        match &open.req {
            Request::Approval { tool, input, .. } => {
                let (verb, body) = approval_text(tool, input);
                let request = open.id.clone();
                let allow = button(
                    SharedString::from(format!("allow-{}", open.id.provider)),
                    if busy { "Sending…" } else { "Allow once" },
                    true,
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
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .font_weight(FontWeight::MEDIUM)
                        .child(div().mr_1().size(px(8.)).rounded_full().bg(style::wait()))
                        .child("Allow")
                        .child(
                            code(tool.clone())
                                .bg(style::alpha(style::wait(), 0.16))
                                .text_color(style::wait()),
                        )
                        .child(SharedString::from(verb)),
                )
                .children(body.map(|b| well(b).into_any_element()))
                .child(buttons().child(allow).child(div().flex_1()).child(deny))
                .into_any_element()
            }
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
                        SharedString::from(format!("answer-{}", open.id.provider)),
                        if busy { "Sending…" } else { "Answer" },
                        true,
                        submit_enabled,
                    )
                    .when(submit_enabled, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            let picks = this.picks.get(&request).cloned().unwrap_or_default();
                            this.answer(&request, &qs, picks, cx);
                        }))
                    })
                });
                card.children(questions.iter().enumerate().map(|(qi, q)| {
                    self.question(open, qi, q, single, enabled && !unsupported, busy, cx)
                }))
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
                            SharedString::from(format!("interrupt-{}", open.id.provider)),
                            if interrupt_busy {
                                "Interrupting…"
                            } else {
                                "Interrupt"
                            },
                            false,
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
            SharedString::from(format!("deny-{}", request.provider)),
            "Deny",
            false,
            enabled,
        )
        .when(enabled, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| {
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

    #[allow(clippy::too_many_arguments)]
    fn question(
        &self,
        open: &OpenRequest,
        qi: usize,
        q: &Question,
        single: bool,
        enabled: bool,
        busy: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let picked = self.picks.get(&open.id).and_then(|p| p.get(qi));
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .children(q.header.clone().map(|h| {
                        div()
                            .text_size(style::size::S11)
                            .text_color(style::wait())
                            .child(SharedString::from(h))
                    }))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(SharedString::from(q.question.clone())),
                    ),
            )
            .children(q.options.iter().enumerate().map(|(oi, o)| {
                let on = picked.is_some_and(|p| p.contains(&o.label));
                let request = open.id.clone();
                let label = o.label.clone();
                let count = match &open.req {
                    Request::Question { questions } => questions.len(),
                    _ => 0,
                };
                let questions = match &open.req {
                    Request::Question { questions } => questions.clone(),
                    _ => Vec::new(),
                };
                let multi = q.multi_select;
                div()
                    .id(SharedString::from(format!(
                        "opt-{}-{qi}-{oi}",
                        open.id.provider
                    )))
                    .flex()
                    .items_start()
                    .gap(px(9.))
                    .px(px(10.))
                    .py(px(6.))
                    .border_1()
                    .border_color(if on { style::accent() } else { style::border() })
                    .rounded(style::radius::R6)
                    .bg(if on {
                        style::alpha(style::accent(), 0.1)
                    } else {
                        style::panel()
                    })
                    .when(enabled, |d| {
                        d.cursor_pointer().hover(|s| s.border_color(style::edge()))
                    })
                    .when(busy, |d| d.opacity(0.6))
                    .child(
                        div()
                            .flex_none()
                            .mt(px(1.))
                            .text_size(style::size::S11)
                            .text_color(style::faint())
                            .child(SharedString::from((oi + 1).to_string())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_color(style::strong())
                                    .child(SharedString::from(o.label.clone())),
                            )
                            .children(o.description.clone().map(|d| {
                                div()
                                    .text_size(style::size::S12)
                                    .text_color(style::muted())
                                    .child(SharedString::from(d))
                            })),
                    )
                    .when(enabled, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            if single {
                                this.answer(&request, &questions, vec![vec![label.clone()]], cx);
                                return;
                            }
                            let picks = this
                                .picks
                                .entry(request.clone())
                                .or_insert_with(|| vec![Vec::new(); count]);
                            let chosen = &mut picks[qi];
                            if multi {
                                if let Some(ix) = chosen.iter().position(|l| *l == label) {
                                    chosen.remove(ix);
                                } else {
                                    chosen.push(label.clone());
                                }
                            } else {
                                *chosen = vec![label.clone()];
                            }
                            cx.notify();
                        }))
                    })
            }))
            .children(q.multi_select.then(|| hint("Several may be chosen.")))
            .into_any_element()
    }

    fn answer(
        &mut self,
        request: &RequestId,
        questions: &[Question],
        picks: Picks,
        cx: &mut Context<Self>,
    ) {
        let session = self.session;
        let answers = questions
            .iter()
            .zip(picks)
            .map(|(q, labels)| QuestionAnswer {
                question: q.question.clone(),
                labels,
                text: None,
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
                let (resend_intent, discard_intent) =
                    (row.intent_id.clone(), row.intent_id.clone());
                bubble(text.clone())
                    .border_color(style::alpha(style::fail(), 0.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .text_size(style::size::S11_5)
                            .child(div().flex_1().text_color(style::fail()).child(why))
                            .child(
                                quiet_button(
                                    SharedString::from(format!("resend-{}", row.intent_id)),
                                    "Resend",
                                    enabled,
                                )
                                .when(enabled, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        let (intent, text) = (resend_intent.clone(), text.clone());
                                        this.actions.update(cx, |a, cx| {
                                            a.resend(session, intent, text, cx)
                                        });
                                    }))
                                }),
                            )
                            .child(
                                quiet_button(
                                    SharedString::from(format!("discard-{}", row.intent_id)),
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
                bubble(p.text.clone())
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
            let n = live.queued.len();
            div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R8)
                .bg(style::panel())
                .text_size(style::size::S12_5)
                .child(
                    div()
                        .h(px(28.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .text_color(style::muted())
                        .child(SharedString::from(format!(
                            "{n} queued{}",
                            if running {
                                " · runs after this turn"
                            } else {
                                ""
                            }
                        ))),
                )
                .children(live.queued.iter().enumerate().map(|(i, q)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .h(px(28.))
                        .px(px(10.))
                        .border_t_1()
                        .border_color(style::border())
                        .child(
                            div()
                                .flex_none()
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
                                .text_color(style::text2())
                                .child(SharedString::from(first_line(&q.text))),
                        )
                        .when(q.mode == SendMode::Steer, |d| {
                            d.child(
                                div()
                                    .text_size(style::size::S11)
                                    .text_color(style::faint())
                                    .child("steer"),
                            )
                        })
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
                .gap(px(8.))
                .children(recover)
                .children(pending)
                .children(queued)
                .into_any_element(),
        )
    }

    /// Forgets the picks of requests no longer open.
    pub(super) fn prune_picks(&mut self, open: &[OpenRequest]) {
        self.picks.retain(|id, _| open.iter().any(|r| r.id == *id));
    }
}

fn working_line(state: &LiveState) -> Option<AnyElement> {
    let TurnState::Running { .. } = state.turn else {
        return None;
    };
    // An open request is the more useful thing to look at.
    if !state.open_requests.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(22.))
            .text_size(style::size::S12_5)
            .text_color(style::muted())
            .child(div().size(px(7.)).rounded_full().bg(style::run()))
            .child("Working…")
            .into_any_element(),
    )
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
        .gap(px(5.))
        .px(px(12.))
        .py(px(8.))
        .rounded(style::radius::R10)
        .border_1()
        .border_color(style::border())
        .bg(style::panel2())
        .text_size(style::size::S13_5)
        .text_color(style::text())
        .child(SharedString::from(text))
}

fn buttons() -> Div {
    div().flex().items_center().gap(px(8.)).mt(px(2.))
}

fn button(
    id: impl Into<SharedString>,
    label: &'static str,
    primary: bool,
    enabled: bool,
) -> Stateful<Div> {
    let (bg, fg, border) = if primary {
        (style::accent(), style::bg(), style::accent())
    } else {
        (style::panel2(), style::text(), style::edge())
    };
    div()
        .id(gpui::ElementId::Name(id.into()))
        .flex_none()
        .h(px(26.))
        .px(px(11.))
        .flex()
        .items_center()
        .rounded(style::radius::R6)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(style::size::S12_5)
        .font_weight(FontWeight::MEDIUM)
        .when(!enabled, |b| b.opacity(0.45))
        .when(enabled, |b| b.cursor_pointer().hover(|s| s.opacity(0.85)))
        .child(label)
}

fn quiet_button(id: impl Into<SharedString>, label: &'static str, enabled: bool) -> Stateful<Div> {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .flex_none()
        .px(px(7.))
        .py(px(3.))
        .rounded(style::radius::R5)
        .text_size(style::size::S11_5)
        .text_color(style::muted())
        .when(!enabled, |b| b.opacity(0.5))
        .when(enabled, |b| {
            b.cursor_pointer()
                .hover(|s| s.bg(style::hover()).text_color(style::text()))
        })
        .child(label)
}

/// What the approval asks, after the tool name, and all of the input it
/// would allow.
fn approval_text(tool: &str, input: &serde_json::Value) -> (String, Option<String>) {
    let field = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    let json = || match input {
        serde_json::Value::Object(m) if m.is_empty() => None,
        _ => Some(serde_json::to_string_pretty(input).unwrap_or_default()),
    };
    match tool {
        "Bash" => (
            "to run this command?".into(),
            field("command").map(|c| format!("$ {c}")),
        ),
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
    }
}

fn prefixed(prefix: &str, text: &str) -> String {
    text.lines()
        .map(|l| format!("{prefix}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn code(text: String) -> Div {
    div()
        .px(px(4.))
        .rounded(style::radius::R4)
        .bg(style::panel2())
        .font_family(style::mono())
        .text_size(style::size::S12)
        .text_color(style::strong())
        .child(SharedString::from(text))
}

fn well(text: String) -> Div {
    div()
        .px(px(10.))
        .py(px(8.))
        .rounded(style::radius::R6)
        .bg(style::well())
        .border_1()
        .border_color(style::border())
        .font_family(style::mono())
        .text_size(style::size::S11_5)
        .line_height(relative(1.55))
        .text_color(style::soft())
        .child(SharedString::from(text))
}

fn hint(text: &'static str) -> Div {
    div()
        .text_size(style::size::S11_5)
        .text_color(style::faint())
        .child(text)
}
