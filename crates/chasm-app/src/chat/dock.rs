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

use super::ChatView;
use super::ui::{self, Cap, Tone, button, kbd, text_button};
use crate::actions::prompts::needs_recovery;
use crate::actions::{Actions, Busy};
use crate::icons::{Icon, icon};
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
                .pb(style::space::S6)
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
            .pb(px(13.))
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
                            .max_w(px(320.))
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
                let allow = button(
                    format!("allow-{}", open.id.provider),
                    if busy { "Sending…" } else { "Allow once" },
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
                        .child(deny),
                )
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
                let options = (questions.get(pick_target(questions, picks)))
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
                        .gap(px(11.))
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
    /// modifier is held. Its repeats while held do nothing more.
    pub(super) fn pick_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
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
        let qi = pick_target(&questions, self.picks.get(&request));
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
                                text_button(format!("resend-{}", row.intent_id), "Resend", enabled)
                                    .when(enabled, |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            let (intent, text) =
                                                (resend_intent.clone(), text.clone());
                                            this.actions.update(cx, |a, cx| {
                                                a.resend(session, intent, text, cx)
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
                            if running {
                                " · runs after this turn"
                            } else {
                                ""
                            }
                        ))),
                )
                .children(live.queued.iter().enumerate().map(|(i, q)| {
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
                                .w(px(18.))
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
                                .child(SharedString::from(first_line(&q.text))),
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
                        .when(q.mode == SendMode::Queue, |d| {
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
                            .py(px(4.))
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
        .px(px(13.))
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
        .pl(px(3.))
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

/// The question digit keys pick for: the first with nothing picked, or
/// once each has a pick, the last.
fn pick_target(questions: &[Question], picks: Option<&Picks>) -> usize {
    (0..questions.len())
        .find(|&qi| picks.is_none_or(|p| p.get(qi).is_none_or(Vec::is_empty)))
        .unwrap_or(questions.len().saturating_sub(1))
}

/// "Press 1–N to pick" for the question keys pick for (`.alt`).
fn key_hint(n: usize) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .pl(px(3.))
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
        .px(px(11.))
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
