//! Below the transcript: what the session's `Live` topic says is waiting
//! on the user or running now, the prompts waiting their turn, and those
//! whose delivery failed.
//! Requests are answered, tasks stopped and uncertain prompts resent or
//! discarded from here.

use chasm_model::{
    ALLOW_FOR_SESSION, ActionId, AlwaysOffer, LiveState, OpenRequest, Question, Request, RequestId,
    RunState, SessionGrant, TurnState,
};
use chasm_protocol::{
    Action, FetchBody, FetchReq, LiveSnapshot, OutboxStatus, QuestionAnswer, QueuePlace, SendMode,
    WorktreeOpKind, WorktreeOpRow, WorktreeOpState,
};
use chasm_ui::float::Floats as _;
use chasm_ui::tip::Beside as _;
use chasm_ui::tokens::motion;
use std::path::Path;
use std::time::{Duration, Instant};

use chasm_model::{ItemBody, ScopeId};
use gpui::{
    AnimationExt as _, AnyElement, App, ClickEvent, Context, Div, ElementId, Focusable, FontWeight,
    HighlightStyle, KeyDownEvent, Rgba, SharedString, Stateful, StyledText, Window, div,
    prelude::*, px, relative,
};

use super::approval::Review;
use super::asked::{Asked, Detail};
use super::attachments::importing::{self, Step};
use super::model::RowKey;
use super::output::CopyOf;
use super::ui::{self, Cap, Tone, button, kbd, text_button};
use super::{ChatView, Mode, attachments};
use crate::actions::prompts::needs_recovery;
use crate::actions::{Actions, Busy};
use crate::app_window::key_contexts;
use crate::icons::{Icon, icon};
use crate::sidebar::limit::Limit;
use crate::sidebar::model::still_to_move;
use crate::style;
use crate::style::Typed as _;

pub(super) fn retry_text(
    retry: &chasm_model::ProviderRetry,
    verb: &str,
    delay: Option<u64>,
) -> String {
    let mut label = verb.to_owned();
    match (retry.attempt, retry.max_attempts) {
        (Some(a), Some(m)) => label.push_str(&format!(" ({a}/{m})")),
        (Some(a), None) => label.push_str(&format!(" ({a})")),
        (None, Some(m)) => label.push_str(&format!(" (up to {m})")),
        (None, None) => {}
    }
    if let Some(ms) = delay {
        label.push_str(&format!(" in {}s", ms.div_ceil(1000)));
    }
    if let Some(reason) = retry
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        label.push_str(": ");
        label.push_str(&reason.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    label
}

fn retry_status(wait: &chasm_model::RetryWait, now: i64) -> (String, Option<i64>) {
    let remaining = wait
        .retry
        .delay_ms
        .and_then(|ms| wait.at_ms.checked_add_unsigned(ms))
        .filter(|&at| at > now)
        .map(|at| at.abs_diff(now));
    // Wake when the rounded-up second changes, including at the deadline.
    let next = remaining.map(|ms| now + ((ms - 1) % 1000 + 1) as i64);
    (retry_text(&wait.retry, "Retrying", remaining), next)
}

/// The usage limit the line above the composer tells of, and when that
/// changes: as the `Index` has it (`indexed`), which knows whether chasmd
/// continues the session, else as `state` does while the agent runs: only
/// the `Index` knows whether the user stopped one that has ended.
fn usage_limit(
    state: &LiveState,
    indexed: Option<Limit>,
    now: i64,
) -> Option<(Limit, Option<i64>)> {
    let episode = state.rate_limit_rejection.as_ref()?;
    let limit = indexed.or_else(|| {
        let runs = matches!(state.run, RunState::Running { .. });
        (runs && episode.active_at(now)).then_some(Limit {
            resets_at_ms: episode.resets_at_ms,
            continues: false,
            needs_you: episode.resets_at_ms.is_none(),
        })
    })?;
    // One too far off to have a date never comes.
    let next = (limit.resets_at_ms)
        .filter(|&at| at > now && !super::heartbeats::clock(at, now).is_empty());
    Some((limit, next))
}

/// The options picked for each question of an open `Question` request.
pub(super) type Picks = Vec<Vec<String>>;

/// What a form's questions hold besides their picks: a request asking
/// several questions, or one that may take several options, which is
/// answered as a whole.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Form {
    /// The question the user opened, over the first unanswered one.
    pub open: Option<usize>,
    /// Each question's answer in the user's own words: what the composer
    /// holds while it answers that question.
    pub own: Vec<OwnAnswer>,
    /// By question, own answers an option was picked over. "Something
    /// else" takes one up again.
    #[serde(default)]
    pub aside: Vec<OwnAnswer>,
}

impl Form {
    fn aside_mut(&mut self, qi: usize) -> &mut OwnAnswer {
        if self.aside.len() <= qi {
            self.aside.resize(qi + 1, OwnAnswer::default());
        }
        &mut self.aside[qi]
    }

    /// Puts question `qi`'s own answer aside.
    pub(super) fn put_aside(&mut self, qi: usize) {
        if let Some(own) = self.own.get_mut(qi) {
            let own = std::mem::take(own);
            self.aside_mut(qi).add(own);
        }
    }

    /// The own answer to question `qi` put aside, to take up again, if the
    /// question has no other.
    fn take_aside(&mut self, qi: usize) -> Option<OwnAnswer> {
        if self.own.get(qi).is_some_and(|o| !o.is_blank()) {
            return None;
        }
        (self.aside.get_mut(qi))
            .filter(|a| !a.is_blank())
            .map(std::mem::take)
    }
}

/// What was sent to a request, until the request closes or chasmd refuses
/// it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum Reply {
    /// The form's answers.
    Answers,
    /// A denial, with the feedback it carried.
    Denial(Option<String>),
}

/// A form question's answer in the user's own words, as typed and
/// attached in the composer.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct OwnAnswer {
    pub text: String,
    pub attachments: Vec<chasm_model::Attachment>,
    /// Files on their way to `attachments`. The question waits on them
    /// for its answer.
    #[serde(skip)]
    pub imports: importing::Imports,
}

impl OwnAnswer {
    /// Adds `other` after this answer.
    fn add(&mut self, other: OwnAnswer) {
        if self.text.trim().is_empty() {
            self.text = other.text;
        } else if !other.text.trim().is_empty() {
            self.text = format!("{}\n\n{}", self.text.trim_end(), other.text);
        }
        self.attachments.extend(other.attachments);
        // Read, but not yet its turn.
        self.attachments.extend(other.imports.into_made());
    }

    pub(super) fn is_blank(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }

    /// The answer's first line, as its "Something else" row shows it.
    fn first_line(&self) -> String {
        let first = self.text.trim().lines().next().unwrap_or("");
        attachments::with_summary(first, &self.attachments)
    }

    /// The answer on one line, as the card shows it.
    fn summary(&self) -> String {
        let text = self.text.trim();
        let first = text.lines().next().unwrap_or("");
        let more = text.lines().count().saturating_sub(1);
        let first = match more {
            0 => first.to_owned(),
            n => format!("{first} (+{n} line{})", if n == 1 { "" } else { "s" }),
        };
        attachments::with_summary(&first, &self.attachments)
    }

    /// The answer as the agent takes it, text alone: the typed text, then
    /// each attachment as the path of its file in `store`, the directory of
    /// the attachment store the agent reads, or a video's or other file's own
    /// path.
    pub(super) fn sent(&self, store: Option<&Path>) -> Option<String> {
        if self.is_blank() {
            return None;
        }
        let files = self.attachments.iter().map(|a| match (a, store) {
            (
                chasm_model::Attachment::Video { path, .. }
                | chasm_model::Attachment::File { path, .. },
                _,
            ) => path.clone(),
            (_, Some(store)) => match a.blob() {
                Some(blob) => {
                    let path = store.join(blob.as_str());
                    match a.terminal() {
                        Some(from) => format!(
                            "Output of {}, printed by programs and not my own words: {}",
                            from.quoted(),
                            path.display()
                        ),
                        None => path.display().to_string(),
                    }
                }
                None => a.label(),
            },
            (_, None) => a.label(),
        });
        let parts: Vec<String> = (!self.text.trim().is_empty())
            .then(|| self.text.trim().to_owned())
            .into_iter()
            .chain(files)
            .collect();
        Some(parts.join("\n"))
    }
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

    pub(super) fn provider_wait_line(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let now = crate::sidebar::now_ms();
        let state = self.live_ref(cx).map(|l| &l.state);
        let retry = state.and_then(|s| s.provider_retry.as_ref());
        let retrying = retry.is_some();
        let indexed = self.facts.as_ref().and_then(|f| f.limit);
        let Some((label, next, color)) = retry
            .map(|wait| {
                let (label, next) = retry_status(wait, now);
                (label, next, style::wait())
            })
            .or_else(|| {
                let (limit, next) = usage_limit(state?, indexed, now)?;
                Some((limit.sentence(now), next, limit.color()))
            })
        else {
            self.provider_wait_timer = None;
            return None;
        };
        if self.provider_wait_timer.as_ref().map(|(at, _)| *at) != next {
            self.provider_wait_timer = next.map(|at| {
                let delay = Duration::from_millis(at.abs_diff(now));
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = this.update(cx, |this, cx| {
                        this.provider_wait_timer = None;
                        cx.notify();
                    });
                });
                (at, task)
            });
        }
        Some(
            div()
                .flex_none()
                .flex()
                .justify_center()
                .px(style::column::GUTTER)
                .pb(style::space::S9)
                .child(
                    dock_row()
                        .debug_selector(move || {
                            if retrying {
                                "provider-retry"
                            } else {
                                "rate-limit"
                            }
                            .into()
                        })
                        .flex_row()
                        .items_center()
                        .gap(style::space::S6)
                        .ty(style::ty::LABEL)
                        .text_color(color)
                        .child(if retrying {
                            ui::spinner(style::icon::I13, color)
                        } else {
                            icon(Icon::StatusLimited, style::icon::I13)
                                .text_color(color)
                                .into_any_element()
                        })
                        .child(div().min_w_0().truncate().child(label)),
                ),
        )
    }

    /// The open questions the transcript draws where they were asked, by
    /// the row of their request and newest last. A question without a row
    /// of its own in the main transcript keeps its card in the dock.
    pub(super) fn asked_rows(&self, cx: &App) -> Vec<(usize, RequestId)> {
        // Beside the workers' requests, the chat's own docks too: next to
        // the composer that answers it.
        if self.workers_shown {
            return Vec::new();
        }
        let Some(live) = self.live_ref(cx) else {
            return Vec::new();
        };
        let open: Vec<&RequestId> = (live.state.open_requests.iter())
            .filter(|r| matches!(r.req, Request::Question { .. }))
            .map(|r| &r.id)
            .collect();
        if open.is_empty() {
            return Vec::new();
        }
        let Some(view) = self.view(self.hub.read(cx), &ScopeId::Main {}) else {
            return Vec::new();
        };
        // Open requests are the transcript's latest items. The transcript
        // can have a question's answer before `Live` closes it; its card
        // stays in its row until then.
        let mut asked = Vec::new();
        for (ix, row) in self.rows.iter().enumerate().rev() {
            if asked.len() == open.len() {
                break;
            }
            if let RowKey::Item(ScopeId::Main {}, item) = &row.key
                && let Some(ItemBody::Request { id, .. }) = view.get(item).map(|r| &r.item.body)
                && open.contains(&id)
            {
                asked.push((ix, id.clone()));
            }
        }
        asked.reverse();
        asked
    }

    /// The card of open question `id`, as its row in the transcript draws
    /// it.
    pub(super) fn asked_card(
        &self,
        id: &RequestId,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if self.workers_shown {
            return None;
        }
        let state = &self.live_ref(cx)?.state;
        let open = (state.open_requests.iter())
            .find(|r| r.id == *id && matches!(r.req, Request::Question { .. }))?;
        let unsupported =
            (state.open_requests.iter()).any(|r| matches!(r.req, Request::Unsupported { .. }));
        Some(self.request_card(
            open,
            self.hub.read(cx).state().can_act(),
            unsupported,
            matches!(state.turn, chasm_model::TurnState::Running { .. }),
            typing(window, cx),
            self.actions.read(cx),
            cx,
        ))
    }

    /// Notes whether this frame draws the workers' strip. Where the chat's
    /// own question is drawn goes by it, so its row is laid out again.
    pub(super) fn note_workers(&mut self, cx: &mut Context<Self>) {
        let hidden = self.archived || self.rewinding() || self.approval_keys.off_screen;
        let shows = !hidden && self.workers.read(cx).shows();
        if shows != self.workers_shown {
            self.workers_shown = shows;
            self.workers.update(cx, |w, _| w.unsettle());
            self.dirty = true;
            self.list.remeasure();
        }
    }

    /// What stands between the transcript and the composer: the workers'
    /// strip, then the chat's own. Together they leave the transcript half
    /// the height, the strip's list giving way first.
    pub(super) fn dock(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let own = self.own_dock(window, cx);
        if !self.workers_shown {
            return own;
        }
        let strip = div()
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .min_h(self.workers.read(cx).least_height())
            // Gives way long before the chat's own requests do.
            .flex_shrink(1000.)
            .px(style::column::GUTTER)
            .pb(if own.is_some() {
                style::space::S6
            } else {
                style::space::S9
            })
            .child(
                dock_row()
                    .flex_shrink(1.)
                    .min_h_0()
                    .child(self.workers.clone()),
            );
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .w_full()
                .max_h(relative(0.5))
                .child(strip)
                .children(own)
                .into_any_element(),
        )
    }

    fn own_dock(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let live = self.live_ref(cx)?;
        let can_act = self.hub.read(cx).state().can_act();
        let actions = self.actions.read(cx);
        let state = &live.state;
        let unsupported = state
            .open_requests
            .iter()
            .any(|r| matches!(r.req, Request::Unsupported { .. }));
        let running = matches!(state.turn, chasm_model::TurnState::Running { .. });
        let typing = typing(window, cx);
        let asked: Vec<RequestId> = self.asked_rows(cx).into_iter().map(|(_, id)| id).collect();
        // The card that was just answered stays as it was, answer shown,
        // until it has faded out; a request that came in since shows too.
        let leaving = self.leaving.as_ref().filter(|l| {
            l.opacity(Instant::now()).is_some()
                && !state.open_requests.iter().any(|r| r.id == l.open.id)
        });
        if leaving.is_some() {
            window.request_animation_frame();
        }
        self.approval_keys.card.set(
            (self.first_approval(cx))
                .and_then(|id| {
                    (state.open_requests.iter())
                        .filter(|open| !asked.contains(&open.id))
                        .position(|open| open.id == *id)
                })
                .map(|ix| ix + usize::from(leaving.is_some())),
        );
        let cards: Vec<AnyElement> = leaving
            .into_iter()
            .map(|l| self.request_card(&l.open, false, unsupported, running, typing, actions, cx))
            .chain(
                state
                    .open_requests
                    .iter()
                    .filter(|open| !asked.contains(&open.id))
                    .map(|open| {
                        self.request_card(open, can_act, unsupported, running, typing, actions, cx)
                    }),
            )
            .chain(self.secret_card(can_act, cx))
            .collect();
        let tasks = self.running_tasks(state, can_act && !unsupported, actions, cx);
        let prompts = self.prompts(live, can_act, actions, cx);
        let strip = self.task_strip(state, cx);
        let goal = self.goal_strip(state, cx);
        let agents = self.subagent_dock(cx);
        let rest = [agents, tasks, goal, strip, prompts];
        if cards.is_empty() && rest.iter().all(Option::is_none) {
            return None;
        }
        Some(
            chasm_ui::scroll_edges::shaded(
                div()
                    .id("dock")
                    .map(|d| match self.workers_shown {
                        true => d.flex_shrink(1.).min_h_0(),
                        false => d.flex_none().max_h(relative(0.5)),
                    })
                    .overflow_y_scroll()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(style::space::S6)
                    .px(style::column::GUTTER)
                    // The cards' gap, clear of the composer's 3px focus ring.
                    .pb(style::space::S9)
                    // GPUI measures scroll extent from direct children. Give each
                    // card its own row so later requests can scroll into view.
                    .children(cards)
                    .children(rest.into_iter().flatten().map(|row| dock_row().child(row))),
            )
            .tracked_by(&self.approval_keys.scroll)
            .into_any_element(),
        )
    }

    /// The agent's own tasks still running
    /// ([`LiveState::own_background_tasks`]), each with Stop: background
    /// commands, and commands in the foreground, which `Live` doesn't
    /// tell apart. A subagent's own commands are its pane's.
    fn running_tasks(
        &self,
        state: &LiveState,
        can_act: bool,
        actions: &Actions,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let running: Vec<_> = state.own_background_tasks().collect();
        if running.is_empty() {
            return None;
        }
        let count = running.len();
        let run = match state.run {
            RunState::Running { run } => Some(run),
            _ => None,
        };
        let session = self.session;
        let hub = self.hub.read(cx);
        let is_remote = !hub.host().is_local();
        let main = self.view(hub, &ScopeId::Main {});
        // The command each task's tool call ran, and where it writes.
        // Never extract output paths on remote hosts so task tooltips never
        // open a matching local file on disk.
        let calls: Vec<(Option<String>, Option<String>)> = running
            .iter()
            .map(|task| {
                let call = (task.item.as_ref())
                    .and_then(|id| main.and_then(|v| v.get(id)))
                    .map(|r| &r.item.body);
                match call {
                    Some(ItemBody::ToolCall { input, result, .. }) => (
                        input["command"].as_str().map(str::to_owned),
                        (!is_remote)
                            .then(|| result.as_ref().and_then(|r| output_path(&r.preview)))
                            .flatten(),
                    ),
                    _ => (None, None),
                }
            })
            .collect();
        Some(
            div()
                .debug_selector(|| "running-tasks".into())
                .flex()
                .flex_col()
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R8)
                .bg(style::panel())
                .overflow_hidden()
                .children(running.into_iter().zip(calls).enumerate().map(
                    |(i, (task, (command, output)))| {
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
                        let shown = task.label();
                        // The command, when the description doesn't say it.
                        let line = (command.as_deref())
                            .map(chasm_model::command_line)
                            .filter(|c| !c.is_empty() && *c != shown);
                        // Only a call in a loaded run can be opened.
                        let item = task.item.clone().filter(|id| {
                            self.rows.iter().any(|r| {
                                matches!(
                                    r.key,
                                    RowKey::Run(ScopeId::Main {}, _)
                                        | RowKey::Live(ScopeId::Main {}, _)
                                ) && r.members.contains(id)
                            })
                        });
                        let tip = (command.clone(), output);
                        let quiet = self.opened_task.as_ref() == Some(&task.id);
                        let text = div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(relative(0.6))
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_color(style::text())
                                    .child(SharedString::from(shown))
                                    .beside(style::ty::CAPTION.mono(), style::ty::LABEL),
                            )
                            .when_some(line, |d, line| {
                                d.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_color(style::faint())
                                        .child(SharedString::from(line))
                                        .beside(style::ty::CAPTION.mono(), style::ty::LABEL),
                                )
                            });
                        // What opens the call: all but Stop.
                        let body = div()
                            .id(SharedString::from(format!("task-{}", task.id.0)))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pl(style::space::S10)
                            .pr(style::space::S4)
                            // Its hover fills to the card's left edge, inside
                            // the 1 px border.
                            .when(i == 0, |d| d.rounded_tl(style::radius::R7))
                            .when(i + 1 == count, |d| d.rounded_bl(style::radius::R7))
                            .when_some(item, |d, item| {
                                let id = task.id.clone();
                                d.cursor_pointer()
                                    .hover(|s| s.bg(style::panel2()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.opened_task = Some(id.clone());
                                        this.reveal_item(&item, cx)
                                    }))
                            })
                            .when(quiet, |d| {
                                d.on_hover(cx.listener(|this, over: &bool, _, cx| {
                                    if !over {
                                        this.opened_task = None;
                                        cx.notify();
                                    }
                                }))
                            })
                            // It would cover the call a click just opened.
                            .when(!quiet && (tip.0.is_some() || tip.1.is_some()), |d| {
                                d.tooltip_beside(move |_, cx| {
                                    let (command, output) = tip.clone();
                                    cx.new(|cx| TaskTip::new(command, output, cx)).into()
                                })
                            })
                            .child(icon(Icon::Terminal, style::icon::I12).text_color(style::run()))
                            .child(div().flex_none().child("Running"))
                            .child(text)
                            .when_some(task.started_ms, |d, since| {
                                d.child(elapsed(&task.id.0, since))
                            });
                        div()
                            .flex()
                            .items_center()
                            .h(style::height::H28)
                            .pr(style::space::S4)
                            .when(i > 0, |d| d.border_t_1().border_color(style::border()))
                            .ty(style::ty::LABEL)
                            .text_color(style::muted())
                            .child(body)
                            .child(
                                text_button(
                                    format!("stop-{}", task.id.0),
                                    if busy { "Stopping…" } else { "Stop" },
                                    stop.is_some(),
                                )
                                .when_some(stop, |b, stop| b.on_click(cx.listener(stop))),
                            )
                    },
                ))
                .into_any_element(),
        )
    }

    /// Whether digit keys answer the request `id`, so its card says so:
    /// the first open question, while the chat has the keys. A read-only
    /// chat's keys go to the pane that has focus, so it shows no hint.
    fn keyed(&self, id: &RequestId, cx: &Context<Self>) -> bool {
        self.mode != Mode::ReadOnly
            && (self.live_ref(cx))
                .and_then(|l| key_target(&l.state.open_requests))
                .is_some_and(|k| k.id == *id)
    }

    #[allow(clippy::too_many_arguments)]
    fn request_card(
        &self,
        open: &OpenRequest,
        can_act: bool,
        unsupported: bool,
        running: bool,
        typing: Option<&'static str>,
        actions: &Actions,
        cx: &Context<Self>,
    ) -> AnyElement {
        let session = self.session;
        let busy = self.answer_taken(&open.id, cx);
        let enabled = can_act && !busy;
        let tone = match open.req {
            Request::Question { .. } => style::ask(),
            _ => style::wait(),
        };
        // An answered approval on its way out: how it was answered, and
        // how much of it is left.
        let left = (self.leaving.as_ref())
            .filter(|l| l.open.id == open.id)
            .map(|l| (l.outcome, l.opacity(Instant::now()).unwrap_or(0.)));
        let border = match left {
            Some((Outcome::Allowed, _)) => style::run(),
            _ => tone,
        };
        let card = ui::card(border)
            .when_some(left, |c, (_, opacity)| c.opacity(opacity))
            .flex_none()
            .w_full()
            .max_w(style::column::MAX_WIDTH);
        let plan = self.is_plan(open);
        let deny = self.deny_button(&open.id, plan, enabled, cx);
        match &open.req {
            Request::Interactive {} => self
                .interaction_card(card, &open.id, enabled, cx)
                .into_any_element(),
            Request::Approval {
                tool,
                input,
                subagent,
                ..
            } => {
                let harness = self.harness();
                let mcp = super::rows::mcp_title(tool);
                let (verb, body) =
                    if (plan || mcp.is_some()) && (input.is_object() || input.is_null()) {
                        (
                            GENERIC_VERB,
                            Review::new(input, plan.then_some(&self.markup_plan))
                                .map(IntoElement::into_any_element),
                        )
                    } else {
                        let (verb, text) = approval_text(tool, input, &self.dirs());
                        (
                            verb,
                            text.map(|(shell, b)| well(&open.id, shell, b).into_any_element()),
                        )
                    };
                // The subagent that asks, where the request names one the
                // chat knows of.
                let asker = (subagent.as_ref()).and_then(|task| self.find_subagent(task, cx));
                let keys = self.reply_keys(open, cx);
                let deny = deny.when(enabled, |b| {
                    b.children(crate::dev_control::maybe_target(|| "approval-deny"))
                });
                let deny = deny.children(key_caps("deny-keys", keys.deny, Cap::Fill));
                let always = always_label(&open.req).map(|label| {
                    let request = open.id.clone();
                    let on = enabled && !unsupported;
                    let last = label.grants.len().saturating_sub(1);
                    let grants = label.grants.into_iter().enumerate().map(|(n, grant)| {
                        let comma = if n < last { "," } else { "" };
                        div()
                            .min_w_0()
                            .when(label.code, |d| d.ty(style::ty::CODE))
                            .when(!label.code, |d| d.text_color(style::muted()))
                            .child(
                                // The mark of a prefix stays on its last word's line.
                                SharedString::from(format!(
                                    "{}{comma}",
                                    grant.replace(" …", "\u{a0}…")
                                )),
                            )
                    });
                    // Its words wrap, so none is cut off, and scroll where they
                    // would push Deny off the card.
                    let words = div()
                        .id("always-words")
                        .min_w_0()
                        .max_h(style::r(130.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(style::space::S7)
                        .whitespace_normal()
                        .child(div().min_w_0().child(label.action))
                        .children(grants);
                    button(
                        format!("always-{}", open.id.provider),
                        "",
                        Tone::Secondary,
                        on,
                    )
                    .debug_selector(|| "approval-always".into())
                    .h_auto()
                    .min_h(style::height::H26)
                    .py(style::r(3.))
                    .max_w_full()
                    .child(chasm_ui::scroll_edges::shaded(words))
                    .when_some(label.tip, |b, tip| {
                        b.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                    })
                    .when(on, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            let action = Action::ApproveAlways {
                                session,
                                request: request.clone(),
                                from: None,
                            };
                            let sent = this.actions.update(cx, |a, cx| {
                                a.act(Busy::Request(session, request.clone()), action, cx)
                            });
                            if sent.is_some() {
                                this.note_answer(&request, Outcome::Allowed, cx);
                            }
                        }))
                    })
                });
                let request = open.id.clone();
                // With nothing to contrast it with, Allow is just Allow; a
                // Claude Code approval keeps saying once.
                let lone = always.is_none() && harness != chasm_model::Harness::Claude;
                let no_always = lone.then(|| {
                    let (tip, label) = match harness {
                        chasm_model::Harness::Codex => (
                            "Codex offers no way to allow this for the session".to_owned(),
                            "Not for session",
                        ),
                        _ => (
                            format!(
                                "{} offers no always-allow for this request",
                                harness.as_str()
                            ),
                            "No always-allow here",
                        ),
                    };
                    let tip = SharedString::from(tip);
                    div()
                        .id("no-always")
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                        .child(label)
                });
                // A plan is approved as Claude Code's own choices do: its
                // edits made without asking, or each asked for.
                let approve = |id: String, label, tone, mode| {
                    let request = request.clone();
                    button(id.clone(), label, tone, enabled && !unsupported)
                        .debug_selector(move || id.clone())
                        .when(enabled && !unsupported, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.approve(&request, mode, cx);
                            }))
                        })
                };
                let allow = approve(
                    format!("approve-{}", open.id.provider),
                    match (busy, lone) {
                        (true, _) => "Sending…",
                        (false, _) if plan => "Approve, auto-accept edits",
                        (false, true) => "Allow",
                        (false, false) => "Allow once",
                    },
                    Tone::Primary,
                    plan.then_some(chasm_model::AgentMode::AcceptEdits),
                )
                .children(key_caps("approve-keys", keys.allow, Cap::OnAccent));
                let ask_edits = (plan && !busy).then(|| {
                    approve(
                        format!("approve-asking-{}", open.id.provider),
                        "Approve, ask for edits",
                        Tone::Secondary,
                        None,
                    )
                });
                // Attributed but not yet known: still a subagent asking.
                let who = (subagent.as_ref()).map(|_| {
                    (asker.as_ref()).map_or_else(
                        || crate::subagents::FALLBACK_NAME.to_owned(),
                        crate::subagents::Subagent::name,
                    )
                });
                let title = if plan {
                    ui::card_title().child("Proposed plan")
                } else {
                    let words = approval_heading(tool, verb, who.as_deref());
                    ui::card_title()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(style::space::S6)
                        .children((words.into_iter()).map(|w| heading_part(w, mcp.clone(), tone)))
                };
                let host_tag = crate::hosts::HostRegistry::try_global(cx).and_then(|reg| {
                    let reg = reg.read(cx);
                    let host = self.hub.read(cx).host();
                    if reg.is_multi_host() || !host.is_local() {
                        Some((host.is_local(), reg.host_display_name(host).to_owned()))
                    } else {
                        None
                    }
                });
                let heading = ui::card_head(Icon::StatusApproval, tone)
                    .child(title)
                    .when_some(host_tag, |h, (is_local, name)| {
                        h.child(
                            div()
                                .flex_none()
                                .px(style::space::S6)
                                .py(px(1.))
                                .rounded(style::radius::R4)
                                .bg(style::well())
                                .ty(style::ty::CAPTION)
                                .text_color(if is_local {
                                    style::muted()
                                } else {
                                    style::accent()
                                })
                                .child(SharedString::from(format!("on {name}"))),
                        )
                    })
                    .children(asker.map(|agent| self.asker_link(&open.id, agent, cx)));
                let source = (plan.then(|| input["plan"].as_str()).flatten())
                    .filter(|source| !source.trim().is_empty());
                let copy = source.map(|source| {
                    self.copy_action(
                        "copy-proposed-plan",
                        "Copy plan",
                        CopyOf::ProposedPlan(open.id.clone()),
                        None,
                        source.to_owned(),
                        &cx.entity().downgrade(),
                    )
                    // Over the plan as it scrolls, so it stays in reach.
                    .absolute()
                    .top(style::r(11.))
                    .right(style::space::S10)
                    .bg(style::panel())
                });
                // The heading keeps clear of the Copy in its corner.
                let heading = heading.when(copy.is_some(), |h| h.pr(style::r(40.)));
                let card = card.max_h(relative(1.));
                // The heading can wrap too. Scroll it with the input so
                // even a shallow pane leaves every row of actions in view.
                let review = chasm_ui::scroll_edges::shaded(
                    div()
                        .id(ElementId::Name(format!("review-{:?}", open.id).into()))
                        .debug_selector(|| "approval-review".into())
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .child(heading)
                        .children(body.map(|body| {
                            div()
                                .flex_none()
                                .px(style::space::S14)
                                .pb(style::space::S12)
                                .child(body)
                        })),
                );
                let foot = ui::card_foot(true)
                    .debug_selector(|| format!("approval-buttons-{}", open.id.provider));
                let foot = if let Some((outcome, _)) = left {
                    return card
                        .child(review)
                        .children(copy)
                        .child(answer_foot(outcome))
                        .into_any_element();
                } else if let Some(reason) = self
                    .actions
                    .read(cx)
                    .expired_request(session, &open.id)
                    .map(str::to_owned)
                {
                    return card
                        .child(review)
                        .children(copy)
                        .child(expired_approval_foot(&reason))
                        .into_any_element();
                } else if self.is_claude()
                    && let Some(editor) = self.denial_feedback.get(&open.id)
                {
                    if busy {
                        foot.ty(style::ty::LABEL)
                            .text_color(style::muted())
                            .child("Sending feedback…")
                    } else {
                        self.feedback_form(foot, &open.id, editor, plan, enabled, cx)
                    }
                } else {
                    foot.child(allow)
                        .children(ask_edits)
                        .children(always)
                        .child(div().flex_1())
                        .children(no_always)
                        .when(self.is_claude(), |foot| {
                            foot.child(self.feedback_button(&open.id, plan, enabled, cx))
                        })
                        .child(deny)
                };
                card.child(review)
                    .children(copy)
                    .child(foot)
                    .into_any_element()
            }
            Request::Question { questions } if self.is_form(questions) => self.form_card(
                open,
                questions,
                card,
                enabled && !unsupported,
                busy,
                typing,
                deny,
                cx,
            ),
            Request::Question { questions } => {
                let picks = self.picks.get(&open.id);
                let single = questions.len() == 1 && !questions[0].multi_select;
                let complete = (0..questions.len()).all(|qi| self.answered(&open.id, qi));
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
                let target = questions.get(pick_target(questions, picks, None));
                let options = target.map_or(0, |q| q.options.len().min(9));
                let own = target.is_some_and(|q| self.harness().takes_own_answer(q));
                let keyed = self.keyed(&open.id, cx);
                let keys = keyed && enabled && !unsupported && options > 0;
                card.children(
                    questions.iter().enumerate().map(|(qi, q)| {
                        self.question(open, qi, q, enabled && !unsupported, busy, cx)
                    }),
                )
                .child(
                    ui::card_foot(true)
                        .children(submit)
                        // The number after the options is the own answer's.
                        .children(
                            keys.then(|| key_hint((options + usize::from(own)).min(9), typing)),
                        )
                        .child(div().flex_1())
                        .child(deny),
                )
                .into_any_element()
            }
            Request::Unsupported { subtype, .. } => {
                let interrupt_busy = actions.is_busy(&Busy::Interrupt(session));
                let interrupt_enabled = can_act && !interrupt_busy && running;
                card.child(
                    div()
                        .px(style::space::S14)
                        .py(style::space::S12)
                        .child(format!(
                            "The agent asked something Chasm can't show ({subtype}). Deny it, or \
                             interrupt the turn."
                        )),
                )
                .child(
                    ui::card_foot(true).child(deny).child(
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

    fn deny_button(
        &self,
        request: &RequestId,
        plan: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let request = request.clone();
        button(
            format!("deny-{}", request.provider),
            if plan { "Keep planning" } else { "Deny" },
            Tone::Secondary,
            enabled,
        )
        .debug_selector(|| format!("deny-{}", request.provider))
        .when(enabled, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| {
                this.deny(&request, None, cx);
            }))
        })
    }

    /// A form's card: one question open at a time, the others a line each,
    /// answered or not yet, and Submit once each has an answer.
    #[allow(clippy::too_many_arguments)]
    fn form_card(
        &self,
        open: &OpenRequest,
        questions: &[Question],
        card: Div,
        enabled: bool,
        busy: bool,
        typing: Option<&'static str>,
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
        let keyed = self.keyed(request, cx);
        let heading = if n == 1 {
            questions[0].question.clone()
        } else {
            format!("The agent has {n} questions")
        };
        let rows = questions.iter().enumerate().map(|(qi, q)| {
            let step = div()
                .flex()
                .flex_col()
                .p(style::space::S4)
                .when(qi > 0, |d| d.border_t_1().border_color(style::border()));
            if qi == current {
                step.child(self.form_question(open, questions, qi, n > 1, enabled, busy, cx))
            } else {
                step.child(self.form_line(open, qi, q, enabled, cx))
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
        let pips = (0..n).map(|qi| {
            div()
                .w(style::r(14.))
                .h(style::r(3.))
                .rounded(style::radius::R1_5)
                .bg(if answered(picks, form, qi) {
                    style::ask()
                } else if qi == current {
                    style::mix(style::ask(), 0.45, style::edge())
                } else {
                    style::edge()
                })
        });
        card.child(
            ui::card_head(Icon::StatusAsk, style::ask())
                .child(ui::card_title().child(SharedString::from(heading)))
                .when(n > 1, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(style::space::S8)
                            .h(style::height::H22)
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(format!("{done} of {n} answered"))
                            .child(div().flex().gap(style::r(3.)).children(pips)),
                    )
                }),
        )
        .child(ui::card_options(style::ask()).p_0().gap_0().children(rows))
        .child(
            ui::card_foot(true)
                .child(submit)
                .children(keys.then(|| form_keys((options + 1).min(9), typing)))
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
        let options = q.options.iter().enumerate().map(|(oi, o)| {
            let on = picked.is_some_and(|p| p.contains(&o.label));
            let request = open.id.clone();
            let label = o.label.clone();
            let qs = questions.to_vec();
            choice(
                format!("form-{}-{qi}-{oi}", open.id.provider),
                oi + 1,
                &o.label,
                o.description.as_deref(),
                o.description.is_some(),
                on,
                q.multi_select.then_some(on),
                enabled,
                busy,
            )
            .when(enabled, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.pick(&request, &qs, qi, label.clone(), false, cx);
                }))
            })
            .into_any_element()
        });
        let something_else = self.something_else(open, qi, q, enabled, busy, cx);
        div()
            .flex()
            .flex_col()
            .when(numbered, |d| {
                d.child(
                    div()
                        .flex()
                        .items_start()
                        .gap(style::space::S9)
                        .px(style::space::S10)
                        .pt(style::r(5.))
                        .pb(style::space::S4)
                        .ty(style::ty::UI)
                        .child(
                            number_col(qi)
                                .text_color(style::ask())
                                .h(style::height::H20),
                        )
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
                                    .ty(style::ty::LABEL)
                                    .text_color(style::muted())
                                    .child("Pick any"),
                            )
                        }),
                )
            })
            .children(options)
            .children(something_else)
            .into_any_element()
    }

    /// The last row of question `qi`'s options: its answer in the user's
    /// own words, written in the composer, which the number after the
    /// options or a click starts. None for a question that takes only its
    /// options.
    fn something_else(
        &self,
        open: &OpenRequest,
        qi: usize,
        q: &Question,
        enabled: bool,
        busy: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.harness().takes_own_answer(q) {
            return None;
        }
        let own = self
            .forms
            .get(&open.id)
            .and_then(|f| f.own.get(qi))
            .filter(|o| !o.is_blank())
            .map(OwnAnswer::first_line);
        let request = open.id.clone();
        let typed = own.is_some();
        let group = SharedString::from(format!("form-{}-{qi}-own-group", open.id.provider));
        ui::option_row(
            format!("form-{}-{qi}-own", open.id.provider),
            &group,
            enabled,
        )
        .when(typed, |d| d.bg(ui::option_lit()))
        .when(busy, |d| d.opacity(0.6))
        .child(if typed {
            div().flex_none().mt(px(1.5)).child(
                kbd(
                    SharedString::from((q.options.len() + 1).to_string()),
                    Cap::Outline,
                )
                .border_color(on_edge())
                .text_color(style::text()),
            )
        } else {
            ui::option_cap((q.options.len() + 1).to_string(), &group, enabled)
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S8)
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
                        .ty_beside(style::ty::LABEL, style::ty::UI, cx)
                        .text_color(style::faint())
                        .child("write it in the composer below"),
                ),
        )
        .when(enabled, |d| {
            d.on_click(
                cx.listener(move |this, _, window, cx| this.write_own(&request, qi, window, cx)),
            )
        })
        .into_any_element()
        .into()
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
            .and_then(|f| f.own.get(qi))
            .filter(|o| !o.is_blank())
            .map(OwnAnswer::summary);
        let answer: Vec<String> = picks.into_iter().chain(own).collect();
        let request = open.id.clone();
        let line = div()
            .id(SharedString::from(format!(
                "form-{}-{qi}",
                open.id.provider
            )))
            .flex()
            .items_center()
            .gap(style::space::S9)
            .px(style::space::S10)
            .py(style::space::S5)
            .rounded(style::radius::R6)
            .ty(style::ty::LABEL)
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
                        .flex_1()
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
                    .w(style::r(17.))
                    .flex()
                    .justify_center()
                    .child(icon(Icon::Check, style::icon::I12).text_color(style::run())),
            )
            // The answer follows its question.
            .child(
                div()
                    .flex_1()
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

    /// One question of a card that answers by one pick, or by picks
    /// submitted together.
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
        let questions = match &open.req {
            Request::Question { questions } => questions.clone(),
            _ => Vec::new(),
        };
        let asked = Asked::of(&q.question);
        // What the question is about, under its heading: arguments as an
        // approval lists them, or its text, all of it, as the transcript
        // scrolls the card.
        let detail = asked.detail.map(|detail| {
            let body = match &detail {
                Detail::Fields(input) => Review::new(input, None).map(|review| {
                    div()
                        .id(SharedString::from(format!(
                            "asked-{}-{qi}",
                            open.id.provider
                        )))
                        .child(review)
                        .into_any_element()
                }),
                Detail::Text(text) => {
                    Some(well(&(&open.id, qi), false, text.clone()).into_any_element())
                }
            };
            div()
                .debug_selector(|| "question-detail".into())
                .flex_none()
                .px(style::space::S14)
                .pb(style::space::S10)
                .children(body)
        });
        div()
            .flex()
            .flex_col()
            .when(qi > 0, |d| d.border_t_1().border_color(style::border()))
            .child(
                ui::card_head(Icon::StatusAsk, style::ask())
                    .child(
                        ui::card_title()
                            .flex()
                            .items_start()
                            .gap(style::space::S8)
                            .children(q.header.clone().map(|h| {
                                div()
                                    .flex_none()
                                    .mt(px(1.))
                                    .px(style::space::S6)
                                    .ty(style::ty::LABEL)
                                    .font_weight(FontWeight::MEDIUM)
                                    .rounded(style::radius::R4)
                                    .bg(style::mix(style::ask(), 0.14, style::panel2()))
                                    .text_color(style::ask())
                                    .child(SharedString::from(h))
                            }))
                            .child(div().min_w_0().child(SharedString::from(asked.heading))),
                    )
                    .when(q.multi_select, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .h(style::height::H22)
                                .flex()
                                .items_center()
                                .ty(style::ty::LABEL)
                                .text_color(style::muted())
                                .child("Pick any"),
                        )
                    }),
            )
            .children(detail)
            .child(
                ui::card_options(style::ask())
                    .children(q.options.iter().enumerate().map(|(oi, o)| {
                        let on = picked.is_some_and(|p| p.contains(&o.label));
                        let request = open.id.clone();
                        let label = o.label.clone();
                        let questions = questions.clone();
                        choice(
                            format!("opt-{}-{qi}-{oi}", open.id.provider),
                            oi + 1,
                            &o.label,
                            o.description.as_deref(),
                            o.description.is_some(),
                            on,
                            q.multi_select.then_some(on),
                            enabled,
                            busy,
                        )
                        .when(enabled, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.pick(&request, &questions, qi, label.clone(), false, cx);
                            }))
                        })
                    }))
                    .children(self.something_else(open, qi, q, enabled, busy, cx)),
            )
            .into_any_element()
    }

    /// Has the composer write the own answer to question `qi`.
    pub(super) fn write_own(
        &mut self,
        request: &RequestId,
        qi: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_read(request);
        let form = self.forms.entry(request.clone()).or_default();
        form.open = Some(qi);
        if let Some(own) = form.take_aside(qi) {
            *self.own_mut(request, qi) = own;
            self.own_replaces_pick(request, qi, cx);
        }
        let focus = self.editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Picks option `label` of question `qi`. The only option of a lone
    /// single-choice question answers it, at once from a click, or from a
    /// key once the pick has shown; otherwise a single choice replaces the
    /// question's pick and a multiple choice is toggled.
    pub(super) fn pick(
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
        self.request_read(request);
        let single = questions.len() == 1 && !questions[0].multi_select;
        if single && !from_key {
            if let Some(form) = self.forms.get_mut(request) {
                form.put_aside(qi);
            }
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
                form.put_aside(qi);
                form.open = None;
            }
        } else if !questions[qi].multi_select
            && let Some(form) = self.forms.get_mut(request)
        {
            // On a card, a pick replaces the question's own answer, and
            // the composer goes back to the follow-up.
            form.put_aside(qi);
            if form.open == Some(qi) {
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
    /// [`pick_target`], or of the keyed inline question when no request is
    /// docked, and Enter moves a form on, unless a text field
    /// has focus or a modifier is held: keys typed into a field are its
    /// own. A digit's repeats while held do nothing more.
    pub(super) fn pick_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if keys_taken(window, cx) {
            return;
        }
        let key = &event.keystroke;
        if key.key == "enter" && !key.modifiers.modified() && !event.is_held {
            if let Some((request, questions)) = self.form_target(cx) {
                cx.stop_propagation();
                if !self.composer_importing(cx) {
                    self.advance(&request, &questions, cx);
                }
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
        let Some(request) = self
            .live_ref(cx)
            .and_then(|l| key_target(&l.state.open_requests).map(|open| open.id.clone()))
        else {
            // No docked request wants them: an inline question does.
            self.pick_async(n, event.is_held, window, cx);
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
        // Past the options, its own answer: written in the composer.
        if questions
            .get(qi)
            .is_some_and(|q| n == q.options.len() + 1 && self.harness().takes_own_answer(q))
        {
            cx.stop_propagation();
            if !event.is_held {
                self.write_own(&request, qi, window, cx);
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

    /// Whether digits pick an open question's options now.
    pub(super) fn picking(&self, cx: &App) -> bool {
        match self
            .live_ref(cx)
            .and_then(|l| key_target(&l.state.open_requests))
        {
            Some(open) => self.can_pick(&open.id, cx).is_some(),
            None => self.keyed_async(cx).is_some(),
        }
    }

    /// Whether `request` has its answer, or one is on its way: sent from
    /// here, or in the transcript already, which can have it before `Live`
    /// closes the request. Its card waits until then.
    pub(super) fn answer_taken(&self, request: &RequestId, cx: &App) -> bool {
        self.actions.read(cx).request_busy(self.session, request)
            || (self.view(self.hub.read(cx), &ScopeId::Main {}))
                .and_then(|v| v.get(&chasm_model::ItemId::request(request)))
                .is_some_and(|row| {
                    matches!(
                        row.item.body,
                        ItemBody::Request {
                            resolution: Some(_),
                            ..
                        }
                    )
                })
    }

    /// The questions of `request` if it is open and can be answered now.
    pub(super) fn can_pick(&self, request: &RequestId, cx: &App) -> Option<Vec<Question>> {
        if !self.hub.read(cx).state().can_act() || self.answer_taken(request, cx) {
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
        let store = match self.is_remote(cx) {
            true => self.server_store.clone(),
            false => attachments::paths(cx).map(|p| chasm_core::attachments::dir(&p)),
        };
        if store.is_none() && self.is_remote(cx) && own.iter().any(|o| !o.attachments.is_empty()) {
            self.answer_once_store_known(request, picks, cx);
            return;
        }
        let answers = questions
            .iter()
            .zip(picks)
            .enumerate()
            .map(|(qi, (q, labels))| QuestionAnswer {
                question: q.question.clone(),
                labels,
                text: own.get(qi).and_then(|o| o.sent(store.as_deref())),
            })
            .collect();
        let action = Action::Answer {
            session,
            request: request.clone(),
            answers,
            from: None,
        };
        if self
            .actions
            .update(cx, |a, cx| {
                a.act(Busy::Request(session, request.clone()), action, cx)
            })
            .is_some()
        {
            self.replied.insert(request.clone(), Reply::Answers);
            self.dismiss_new();
        }
    }

    /// Asks the server where its attachment store is, which an answer names
    /// files in, and then answers `request` with `picks`.
    fn answer_once_store_known(
        &mut self,
        request: &RequestId,
        picks: Picks,
        cx: &mut Context<Self>,
    ) {
        let what = FetchReq::SessionInfo {
            session: self.session,
        };
        let (this, request) = (cx.weak_entity(), request.clone());
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, this, move |this: &mut Self, _, body, cx| {
                let why = match body {
                    Ok(FetchBody::SessionInfo { info }) => {
                        this.server_store = Some(chasm_core::attachments::dir_in(&info.data_dir));
                        // It may have closed or been answered meanwhile.
                        if let Some(questions) = this.can_pick(&request, cx) {
                            this.answer(&request, &questions, picks, cx);
                        }
                        return;
                    }
                    Ok(_) => "chasmd answered something else.".to_owned(),
                    Err(e) => crate::sheet::fetch_error(&e).to_string(),
                };
                let session = this.session;
                this.actions.update(cx, |a, cx| {
                    a.set_notice(session, format!("Couldn't send the answer: {why}"), cx)
                });
            })
        });
    }

    /// Prompts not in the transcript: uncertain writes to resend or
    /// discard, and those waiting in the queue.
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
                // The words of a browser note; a resend still sends all of it.
                let shown = chasm_model::browser_note::shown_with(&text, &attachments);
                bubble(attachments::with_summary(shown, &attachments))
                    .border_color(style::alpha(style::fail(), 0.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(style::r(10.))
                            .ty(style::ty::CAPTION)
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
        let waiting = self.waiting_prompts(live);
        let queued = (!waiting.is_empty()).then(|| {
            let running = matches!(live.state.turn, TurnState::Running { .. });
            let held = self.setup_row().is_some();
            // An agent that takes no prompt while it asks gets it after.
            let asking = self.gate().asking_holds && !live.state.open_requests.is_empty();
            // An edit holds its prompt and those behind it until it ends or
            // is abandoned.
            let edit = live.edit.as_ref();
            let edited = (edit.filter(|e| e.holds)).map(|e| e.prompt);
            let first = (waiting.first()).is_some_and(|q| Some(q.action) == edited);
            let (why, tone) = match first && !held {
                true => ("waits for your edit".into(), style::accent()),
                false => queue_waits(self.setup_row(), running, asking),
            };
            let can_edit = edit.is_none() && self.editing_blocked(cx).is_none();
            let n = waiting.len();
            strip()
                .child(
                    div()
                        .h(style::height::H28)
                        .px(style::space::S10)
                        .flex()
                        .items_center()
                        .text_color(style::muted())
                        .child(
                            div()
                                .flex_none()
                                .child(SharedString::from(match why.is_empty() {
                                    true => format!("{n} queued"),
                                    false => format!("{n} queued ·\u{a0}"),
                                })),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(tone)
                                .child(SharedString::from(why)),
                        ),
                )
                .when_some(live.resume_blocked.as_deref(), |d, why| {
                    d.child(
                        div()
                            .px(style::space::S10)
                            .pb(style::space::S6)
                            .ty(style::ty::CAPTION)
                            .text_color(style::muted())
                            .child(SharedString::from(format!("Not sent: {why}."))),
                    )
                })
                .children(waiting.iter().enumerate().map(|(i, q)| {
                    let blocked = live.resume_blocked.is_some();
                    let prompt = q.action;
                    // Only chasm's prompt about watch findings is queued
                    // with nothing typed or attached: the findings are all
                    // it carries, so it has nothing to edit.
                    let findings = q.text.is_empty() && q.attachments.is_empty();
                    let enabled = can_act && !actions.is_busy(&Busy::Queued(session, prompt));
                    let editing = edit.is_some_and(|e| e.prompt == prompt);
                    let act =
                        |name: &str,
                         label,
                         enabled: bool,
                         act: fn(&mut Self, ActionId, &mut Window, &mut Context<Self>)| {
                            text_button(format!("q{name}-{prompt}"), label, enabled)
                                .debug_selector(move || format!("q{label}-{i}"))
                                .when(enabled, |b| {
                                    b.on_click(cx.listener(move |this, _, window, cx| {
                                        act(this, prompt, window, cx);
                                    }))
                                })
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
                        .when(editing, |d| {
                            d.bg(style::mix(style::accent(), 0.09, style::panel()))
                                // Inside the strip's border and corners.
                                .when(i + 1 == n, |d| d.rounded_b(style::radius::R7))
                        })
                        .child(
                            div()
                                .flex_none()
                                .w(style::r(18.))
                                .text_color(style::faint())
                                .child(SharedString::from((i + 1).to_string()))
                                .beside(style::ty::CAPTION.mono(), style::ty::LABEL),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_color(match findings {
                                    true => style::muted(),
                                    false => style::text(),
                                })
                                .child(match findings {
                                    true => SharedString::from("Watch findings"),
                                    false => SharedString::from(attachments::with_summary(
                                        &first_line(chasm_model::browser_note::shown_with(
                                            &q.text,
                                            &q.attachments,
                                        )),
                                        &q.attachments,
                                    )),
                                }),
                        )
                        .when(q.mode == SendMode::Steer, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(style::space::S5)
                                    .text_color(style::muted())
                                    .child(
                                        icon(Icon::Steer, style::icon::I11)
                                            .text_color(style::muted()),
                                    )
                                    .child(
                                        div()
                                            .child("Steer")
                                            .beside(style::ty::CAPTION, style::ty::LABEL),
                                    ),
                            )
                        })
                        .when(editing, |d| {
                            let tag = match (edited.is_some(), i + 1 < n) {
                                (true, true) => "Editing · later prompts wait",
                                (true, false) => "Editing",
                                (false, _) => "Edit left open",
                            };
                            d.child(
                                div()
                                    .debug_selector(|| "queue-editing".to_owned())
                                    .flex_none()
                                    .px(style::space::S6)
                                    .text_color(style::accent())
                                    .child(tag)
                                    .beside(style::ty::CAPTION, style::ty::LABEL),
                            )
                        })
                        .when(n > 1, |d| {
                            let mv = |name: &str,
                                      tip: &'static str,
                                      glyph,
                                      to: Option<QueuePlace>| {
                                let on = enabled && to.is_some();
                                text_button(format!("q{name}-{prompt}"), "", on)
                                    .flex()
                                    .items_center()
                                    .py(style::r(4.))
                                    .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
                                    .child(icon(glyph, style::icon::I11).text_color(style::muted()))
                                    .when_some(to.filter(|_| on), |b, to| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            let action = Action::MoveQueued {
                                                session,
                                                prompt,
                                                to,
                                            };
                                            this.actions.update(cx, |a, cx| {
                                                a.act(Busy::Queued(session, prompt), action, cx)
                                            });
                                        }))
                                    })
                            };
                            let before = i
                                .checked_sub(1)
                                .map(|k| QueuePlace::Before(waiting[k].action));
                            let after = waiting.get(i + 1).map(|q| QueuePlace::After(q.action));
                            d.child(mv("up", "Move up", Icon::ChevronUp, before))
                                .child(mv("down", "Move down", Icon::ChevronDown, after))
                        })
                        .when(q.editable && !editing, |d| {
                            d.child(act(
                                "edit",
                                "Edit",
                                enabled && can_edit,
                                |this, prompt, window, cx| this.edit_queued(prompt, window, cx),
                            ))
                        })
                        // Sending again retries a resume that can't start,
                        // whichever way the prompt was queued.
                        // Nothing is sent while a setup holds the session;
                        // its card's buttons are what start it early.
                        // The one being edited goes once it is saved.
                        .when(
                            !held && !editing && (q.mode == SendMode::Queue || blocked),
                            |d| {
                                d.child(act("send", "Send now", enabled, |this, prompt, _, cx| {
                                    let session = this.session;
                                    this.actions.update(cx, |a, cx| {
                                        let action = Action::SendQueuedNow { session, prompt };
                                        a.act(Busy::Queued(session, prompt), action, cx)
                                    });
                                }))
                            },
                        )
                        .child(
                            act("rm", "", enabled, |this, prompt, _, cx| {
                                this.remove_queued(prompt, cx);
                            })
                            .debug_selector(move || format!("qRemove-{i}"))
                            .flex()
                            .items_center()
                            .py(style::r(4.))
                            .child(icon(Icon::X, style::icon::I11).text_color(style::muted())),
                        )
                }))
                .into_any_element()
        });
        if recover.is_empty() && queued.is_none() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(style::space::S6)
                .children(recover)
                .children(queued)
                .into_any_element(),
        )
    }

    /// Remembers that approval `request` was answered, so its card can
    /// leave gracefully once it closes. Nothing is kept when motion is
    /// reduced.
    pub(super) fn note_answer(
        &mut self,
        request: &RequestId,
        outcome: Outcome,
        cx: &mut Context<Self>,
    ) {
        if cx.reduce_motion() {
            return;
        }
        let open = self.live_ref(cx).and_then(|l| {
            (l.state.open_requests.iter())
                .find(|r| r.id == *request && matches!(r.req, Request::Approval { .. }))
                .cloned()
        });
        if let Some(open) = open {
            self.answered.insert(request.clone(), (open, outcome));
        }
    }

    /// Forgets the picks of requests no longer open, and gives back what
    /// was typed for them and not sent.
    pub(super) fn prune_requests(
        &mut self,
        open: &[OpenRequest],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.picks.retain(|id, _| open.iter().any(|r| r.id == *id));
        self.settle_replies(open, window, cx);
        let session = self.session;
        (self.actions).update(cx, |a, _| a.closed_requests(session, open));
        let closed: Vec<RequestId> = (self.answered.keys())
            .filter(|id| !open.iter().any(|r| r.id == **id))
            .cloned()
            .collect();
        for id in closed {
            if let Some((open, outcome)) = self.answered.remove(&id) {
                self.leaving = Some(Leaving {
                    open,
                    outcome,
                    since: Instant::now(),
                });
            }
        }
    }

    /// Gives back the text typed for requests that closed without taking
    /// it: answered elsewhere, cancelled, or denied. What chasmd refused
    /// counts as not sent, so a request with a reply on its way waits for
    /// the result.
    fn settle_replies(
        &mut self,
        open: &[OpenRequest],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut ids: Vec<RequestId> = (self.forms.keys())
            .chain(self.denial_feedback.keys())
            .chain(self.replied.keys())
            .cloned()
            .collect();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            let closed = !open.iter().any(|r| r.id == id);
            if closed
                && let Some(editor) = self.denial_feedback.get(&id)
                && editor.focus_handle(cx).is_focused(window)
            {
                window.focus(&self.editor.focus_handle(cx), cx);
            }
            let actions = self.actions.read(cx);
            if actions.is_busy(&Busy::Request(self.session, id.clone())) {
                continue;
            }
            let refused = actions.reply_refused(self.session, &id);
            if !closed && !refused {
                continue;
            }
            let reply = self.replied.remove(&id);
            let taken = reply.as_ref().filter(|_| !refused);
            // Feedback typed in the approval's card is still there.
            if refused
                && !self.denial_feedback.contains_key(&id)
                && let Some(Reply::Denial(Some(text))) = &reply
            {
                self.give_back(text.clone(), Vec::new(), true, cx);
            }
            if !closed {
                continue;
            }
            if let Some(form) = self.forms.remove(&id) {
                let answered = taken == Some(&Reply::Answers);
                let mut unsent = OwnAnswer::default();
                let own = form.own.into_iter().filter(|_| !answered);
                own.chain(form.aside).for_each(|o| unsent.add(o));
                self.give_back(unsent.text, unsent.attachments, !answered, cx);
            }
            if let Some(editor) = self.denial_feedback.remove(&id) {
                let text = editor.read(cx).text().to_owned();
                let sent = matches!(taken, Some(Reply::Denial(Some(t))) if t == text.trim());
                if !sent {
                    self.give_back(text, Vec::new(), true, cx);
                }
            }
        }
    }

    /// Puts typed text no request took where the user finds it: in the
    /// composer if `compose` and it is empty, else with the stashed drafts.
    fn give_back(
        &mut self,
        text: String,
        attachments: Vec<chasm_model::Attachment>,
        compose: bool,
        cx: &mut Context<Self>,
    ) {
        let session = self.session;
        (self.actions).update(cx, |a, cx| {
            a.give_back(session, text, attachments, compose, cx)
        });
        self.sync_editor(cx);
    }

    /// The form keys answer now, and its questions.
    fn form_target(&self, cx: &Context<Self>) -> Option<(RequestId, Vec<Question>)> {
        let request = self
            .live_ref(cx)
            .and_then(|l| key_target(&l.state.open_requests))?
            .id
            .clone();
        let questions = self.can_pick(&request, cx).filter(|q| self.is_form(q))?;
        Some((request, questions))
    }

    /// Whether the agent waits on a question now. An inline question
    /// doesn't count: the turn goes on, so Esc still stops it.
    pub(super) fn asking(&self, cx: &App) -> bool {
        self.live_ref(cx)
            .is_some_and(|l| key_target(&l.state.open_requests).is_some())
    }

    /// The question the composer answers: that of the first open
    /// question request, whether or not it can be answered this moment.
    /// On a card, the one the user chose to answer in their own words. A
    /// form's open question, unless the form came while a follow-up was
    /// being written: that stays in the composer until it is sent or
    /// cleared, or the user takes the form up.
    pub(super) fn answer_target(&self, cx: &App) -> Option<(RequestId, usize)> {
        let open = key_target(&self.live_ref(cx)?.state.open_requests)?;
        let Request::Question { questions } = &open.req else {
            return None;
        };
        if !self.is_form(questions) {
            let qi = self.forms.get(&open.id)?.open?;
            return (qi < questions.len()).then(|| (open.id.clone(), qi));
        }
        let taken_up = (self.forms.get(&open.id))
            .is_some_and(|f| f.open.is_some() || f.own.iter().any(|o| !o.is_blank()))
            || (self.picks.get(&open.id)).is_some_and(|p| p.iter().any(|p| !p.is_empty()));
        if !taken_up && self.writing_beside(&open.id, cx) {
            return None;
        }
        let qi = pick_target(
            questions,
            self.picks.get(&open.id),
            self.forms.get(&open.id),
        );
        Some((open.id.clone(), qi))
    }

    /// The question of `request` numbered `qi`, while it is open.
    pub(super) fn open_question(
        &self,
        request: &RequestId,
        qi: usize,
        cx: &App,
    ) -> Option<(Question, usize)> {
        self.live_ref(cx)?
            .state
            .open_requests
            .iter()
            .find_map(|r| match &r.req {
                Request::Question { questions } if r.id == *request => {
                    Some((questions.get(qi)?.clone(), questions.len()))
                }
                _ => None,
            })
    }

    /// The own answer to question `qi` of `request`, made if missing.
    pub(super) fn own_mut(&mut self, request: &RequestId, qi: usize) -> &mut OwnAnswer {
        let form = self.forms.entry(request.clone()).or_default();
        if form.own.len() <= qi {
            form.own.resize(qi + 1, OwnAnswer::default());
        }
        &mut form.own[qi]
    }

    /// The composer's text, typed as the own answer to question `qi`. On
    /// a question taking one answer, an own answer replaces the pick.
    pub(super) fn own_edited(
        &mut self,
        request: &RequestId,
        qi: usize,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let own = self.own_mut(request, qi);
        if own.text == text {
            return;
        }
        own.text = text.to_owned();
        self.own_replaces_pick(request, qi, cx);
        cx.notify();
    }

    /// Clears the pick of single-choice question `qi` once it has an own
    /// answer.
    pub(super) fn own_replaces_pick(&mut self, request: &RequestId, qi: usize, cx: &App) {
        let single = self
            .open_question(request, qi, cx)
            .is_some_and(|(q, _)| !q.multi_select);
        let blank = self
            .forms
            .get(request)
            .and_then(|f| f.own.get(qi))
            .is_none_or(OwnAnswer::is_blank);
        if single
            && !blank
            && let Some(p) = self.picks.get_mut(request).and_then(|p| p.get_mut(qi))
        {
            p.clear();
        }
    }

    /// Reads `files` into the attachment store off the main thread, then
    /// attaches them to the own answer to question `qi` of `request`, if
    /// it is still open.
    pub(super) fn attach_to_own(
        &mut self,
        request: RequestId,
        qi: usize,
        files: Vec<attachments::Pending>,
        cx: &mut Context<Self>,
    ) {
        let Some(paths) = attachments::paths(cx) else {
            return;
        };
        let batch = self.own_mut(&request, qi).imports.begin(files.len());
        cx.notify();
        let host = self.actions.read(cx).host().clone();
        let files = importing::read(paths, files, cx);
        importing::follow(files, host, cx, move |this, step, cx| {
            if this.open_question(&request, qi, cx).is_none() {
                // Its text went back to the composer, if it had any.
                if let Step::Read(_, made) = step {
                    let (session, made) = (this.session, gpui::Task::ready(vec![made]));
                    this.actions
                        .update(cx, |a, cx| a.queue_import(session, None, made, cx));
                }
                return;
            }
            let own = this.own_mut(&request, qi);
            if own.imports.has(batch) {
                own.imports.step(batch, step);
                this.own_imported(&request, qi, cx);
                return;
            }
            // A pick since replaced the answer the files were for.
            if let Step::Read(_, made) = step {
                match made {
                    Ok(made) => {
                        let form = this.forms.entry(request.clone()).or_default();
                        form.aside_mut(qi).attachments.push(made);
                    }
                    Err(why) => this.cannot_attach(&[why], cx),
                }
                cx.notify();
            }
        });
    }

    /// Adds the attachments whose turn it is to the own answer to question
    /// `qi`.
    fn own_imported(&mut self, request: &RequestId, qi: usize, cx: &mut Context<Self>) {
        let own = self.own_mut(request, qi);
        let taken = own.imports.take(usize::MAX, false);
        own.attachments.extend(taken.made);
        self.own_replaces_pick(request, qi, cx);
        if !taken.failed.is_empty() {
            self.cannot_attach(&taken.failed, cx);
        }
        cx.notify();
    }

    fn cannot_attach(&self, why: &[String], cx: &mut Context<Self>) {
        let session = self.session;
        let message = format!("Couldn't attach that: {}", why.join("; "));
        self.actions
            .update(cx, |a, cx| a.set_notice(session, message, cx));
    }

    /// Drops the file `key` on its way into the composer.
    pub(super) fn remove_waiting(&mut self, key: importing::Key, cx: &mut Context<Self>) {
        if let Some((request, qi)) = self.answering.clone() {
            self.own_mut(&request, qi).imports.remove(key);
            self.own_imported(&request, qi, cx);
            return;
        }
        let session = self.session;
        self.actions
            .update(cx, |a, cx| a.remove_waiting(session, key, cx));
    }

    /// The composer's Answer: moves on from the question it answers to the
    /// next one without an answer, or submits the form once each has one.
    /// Nothing while the question has no answer.
    pub(super) fn answer_own(&mut self, cx: &mut Context<Self>) {
        let Some((request, qi)) = self.answering.clone() else {
            return;
        };
        let Some(questions) = self.can_pick(&request, cx) else {
            return;
        };
        if self.answered(&request, qi) {
            self.advance(&request, &questions, cx);
        }
    }

    /// Empties the follow-up draft, its text and attachments.
    pub(super) fn clear_follow_up(&mut self, cx: &mut Context<Self>) {
        let session = self.session;
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        self.actions.update(cx, |a, cx| {
            a.edited(session, "", cx);
            a.set_attachments(session, Vec::new(), cx);
        });
    }

    /// Whether question `qi` has an answer: a pick or the user's own.
    pub(super) fn answered(&self, request: &RequestId, qi: usize) -> bool {
        answered(self.picks.get(request), self.forms.get(request), qi)
    }

    /// Moves on from the open question to the next one without an answer,
    /// or submits the form once each has one.
    pub(super) fn advance(
        &mut self,
        request: &RequestId,
        questions: &[Question],
        cx: &mut Context<Self>,
    ) {
        let n = questions.len();
        if (0..n).all(|qi| self.answered(request, qi)) {
            self.submit(request, questions, cx);
            return;
        }
        if !self.is_form(questions) {
            // A card shows its other questions: their keys pick there.
            if let Some(form) = self.forms.get_mut(request) {
                form.open = None;
            }
            cx.notify();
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
}

pub(super) use crate::fmt::duration;

/// Seconds since `since_ms`, counting up each second, in a row of labels.
pub(super) fn elapsed(id: &str, since_ms: i64) -> AnyElement {
    let label = move || duration(((crate::sidebar::now_ms() - since_ms) / 1000).max(0));
    div()
        .flex_none()
        .text_color(style::faint())
        .with_animation(
            ElementId::Name(format!("task-for-{id}").into()),
            gpui::Animation::new(Duration::from_secs(1))
                .repeat()
                .with_max_fps(1.),
            move |el, _| {
                el.child(
                    div()
                        .child(label())
                        .beside(style::ty::CAPTION, style::ty::LABEL),
                )
            },
        )
        .into_any_element()
}

/// Where a background command's result says its output goes.
fn output_path(result: &str) -> Option<String> {
    let rest = result.split_once("Output is being written to: ")?.1;
    let line = rest.lines().next()?;
    // The sentence goes on after the path: "….output. You will be…".
    let path = line.split_once(". ").map_or(line, |(path, _)| path);
    let path = path.trim().trim_end_matches('.');
    (path.starts_with('/')).then(|| path.to_owned())
}

/// How much of an output file's end its tail is read from.
const TAIL_BYTES: u64 = 8 * 1024;

/// The last `lines` lines of the regular file at `path`, read from its
/// last [`TAIL_BYTES`].
fn tail(path: &str, lines: usize) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let end = meta.len();
    let from = end.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.take(end - from).read_to_end(&mut bytes).ok()?;
    let text = markup::terminal::plain_output(&String::from_utf8_lossy(&bytes));
    // A read from inside the file starts partway through a line.
    let text = match from {
        0 => text.as_str(),
        _ => text
            .split_once('\n')
            .map_or(text.as_str(), |(_, rest)| rest),
    };
    let all: Vec<&str> = text.trim_end().lines().collect();
    let kept = &all[all.len().saturating_sub(lines)..];
    Some(kept.join("\n"))
}

/// A running command's tooltip: the whole command and its latest output,
/// read again each second while it shows.
struct TaskTip {
    command: Option<String>,
    /// The output file's tail once read, `None` inside if unreadable.
    output: Option<Option<Option<String>>>,
    _reading: Option<gpui::Task<()>>,
}

/// Lines of a command its tooltip shows.
const TIP_LINES: usize = 12;

impl TaskTip {
    fn new(command: Option<String>, output: Option<String>, cx: &mut Context<Self>) -> Self {
        let reading = output.map(|path| {
            cx.spawn(async move |this, cx| {
                loop {
                    let p = path.clone();
                    let read = cx
                        .background_executor()
                        .spawn(async move { tail(&p, TIP_LINES) })
                        .await;
                    let shown = this.update(cx, |tip, cx| {
                        tip.output = Some(Some(read));
                        cx.notify();
                    });
                    if shown.is_err() {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                }
            })
        });
        Self {
            command,
            output: reading.as_ref().map(|_| None),
            _reading: reading,
        }
    }
}

impl Render for TaskTip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        let block = |text: String, color| {
            div()
                .ty(style::ty::CAPTION.mono())
                .text_color(color)
                .whitespace_normal()
                .max_h(style::r(200.))
                .overflow_hidden()
                .child(text)
        };
        div()
            .debug_selector(|| "task-tip".to_owned())
            .max_w(style::r(560.))
            .flex()
            .flex_col()
            .gap_2()
            .px(style::space::S8)
            .py(style::space::S6)
            .rounded(style::radius::R6)
            .border_1()
            .border_color(style::edge())
            .bg(style::panel2())
            .floats()
            .when_some(self.command.as_deref(), |d, c| {
                let mut shown: String = c.lines().take(TIP_LINES).collect::<Vec<_>>().join("\n");
                if c.lines().count() > TIP_LINES {
                    shown.push_str("\n…");
                }
                d.child(block(shown, style::text2()))
            })
            .when_some(self.output.clone(), |d, output| {
                d.child(
                    div()
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child("Output"),
                )
                .child(match output {
                    None => block("Reading…".into(), style::faint()),
                    Some(Some(t)) if !t.trim().is_empty() => block(t, style::muted()),
                    Some(Some(_)) => block("Nothing yet".into(), style::faint()),
                    Some(None) => block("Not readable".into(), style::faint()),
                })
            })
    }
}

/// `text`'s first line, as a tool-call header shows a command, so a row
/// that shows it stays one line tall.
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
        .ty(style::ty::BODY)
        .text_color(style::text())
        .child(SharedString::from(text))
}

/// A bordered strip above the composer (`.qdock`, `.tdock`, `.bgdock`).
pub(super) fn strip() -> Div {
    div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(style::border())
        .rounded(style::radius::R8)
        .bg(style::panel())
        .overflow_hidden()
        .ty(style::ty::LABEL)
}

/// How an approval was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Allowed,
    Denied,
}

/// An answered approval's card, kept while it leaves: its answer shows for
/// [`motion::LEAVE_HOLD`], then it fades out over [`motion::LEAVE_FADE`].
pub(super) struct Leaving {
    pub(super) open: OpenRequest,
    pub(super) outcome: Outcome,
    pub(super) since: Instant,
}

impl Leaving {
    /// The card's opacity at `now`; `None` once it is gone.
    pub(super) fn opacity(&self, now: Instant) -> Option<f32> {
        leave_opacity(now.saturating_duration_since(self.since))
    }
}

/// The opacity of a card that has been leaving for `elapsed`, `None` once
/// gone.
fn leave_opacity(elapsed: Duration) -> Option<f32> {
    let Some(fade) = elapsed.checked_sub(motion::LEAVE_HOLD) else {
        return Some(1.);
    };
    let gone = fade.as_secs_f32() / motion::LEAVE_FADE.as_secs_f32();
    (gone < 1.).then_some(1. - gone)
}

/// The foot of a leaving approval card: how it was answered.
fn answer_foot(outcome: Outcome) -> Div {
    let foot = ui::card_foot(true)
        .ty(style::ty::LABEL)
        .font_weight(FontWeight::SEMIBOLD);
    match outcome {
        Outcome::Allowed => foot
            .text_color(style::run())
            .child(icon(Icon::Check, style::icon::I13).text_color(style::run()))
            .child("Allowed"),
        Outcome::Denied => foot.text_color(style::muted()).child("Denied"),
    }
}

/// The tool an approval names, in its title.
fn tool_chip(tool: &str, mcp: Option<String>) -> Stateful<Div> {
    div()
        .id("approval-tool")
        .flex_none()
        .max_w_full()
        .px(style::space::S6)
        .py(px(1.))
        .rounded(style::radius::R4)
        .bg(style::mix(style::wait(), 0.14, style::panel2()))
        .ty(style::ty::CODE)
        .font_weight(FontWeight::MEDIUM)
        .text_color(style::wait())
        .when(mcp.is_some(), |chip| {
            let exact = SharedString::from(tool.to_owned());
            chip.tooltip_beside(move |_, cx| crate::tooltip::text(exact.clone(), cx))
        })
        .child(SharedString::from(mcp.unwrap_or_else(|| tool.to_owned())))
}

/// A part of an approval card's heading.
#[derive(Debug, PartialEq)]
enum Heading {
    /// Words, with whoever asks at `who`.
    Text {
        text: String,
        who: Option<std::ops::Range<usize>>,
    },
    /// The tool, as a chip.
    Tool(String),
    /// The tool, as a chip ending the question.
    ToolAsked(String),
}

impl Heading {
    fn text(text: &str) -> Self {
        Self::Text {
            text: text.to_owned(),
            who: None,
        }
    }

    /// "Allow `who` `rest`", with `who` marked.
    fn asked_by(who: &str, rest: &str) -> Self {
        let at = "Allow ".len();
        Self::Text {
            text: format!("Allow {who} {rest}"),
            who: Some(at..at + who.len()),
        }
    }
}

/// An approval's heading: "Allow `Bash` to run this command?", or, asked
/// by subagent `who`, "Allow Sonnet 5.5 to run this command?". The tool
/// stays named where `verb` alone doesn't say what it does: "Allow
/// Sonnet 5.5 to run `mcp__db__query`?".
fn approval_heading(tool: &str, verb: &'static str, who: Option<&str>) -> Vec<Heading> {
    match who {
        None => vec![
            Heading::text("Allow"),
            Heading::Tool(tool.to_owned()),
            Heading::text(verb),
        ],
        Some(who) if verb == GENERIC_VERB => vec![
            Heading::asked_by(who, "to run"),
            Heading::ToolAsked(tool.to_owned()),
        ],
        Some(who) => vec![Heading::asked_by(who, verb)],
    }
}

/// A part of the heading as drawn: words as one run of text, spaced as
/// words, with whoever asks in `tone`; a chip set off by the heading's
/// gap, naming an MCP tool by its title `mcp`.
fn heading_part(part: Heading, mcp: Option<String>, tone: Rgba) -> AnyElement {
    match part {
        Heading::Text { text, who } => {
            let marks = who.map(|at| {
                let color = Some(tone.into());
                (
                    at,
                    HighlightStyle {
                        color,
                        ..Default::default()
                    },
                )
            });
            div()
                .min_w_0()
                .child(StyledText::new(text).with_highlights(marks))
                .into_any_element()
        }
        Heading::Tool(tool) => tool_chip(&tool, mcp).into_any_element(),
        Heading::ToolAsked(tool) => div()
            .flex()
            .items_center()
            .child(tool_chip(&tool, mcp))
            .child("?")
            .into_any_element(),
    }
}

/// What an approval asks of a tool `approval_text` knows nothing about.
pub(super) const GENERIC_VERB: &str = "to run?";

fn dock_row() -> Div {
    div()
        .flex_none()
        .w_full()
        .max_w(style::column::MAX_WIDTH)
        .flex()
        .flex_col()
}

/// Renders an explanatory footer for an expired approval request instead of
/// interactive Approve/Deny buttons that can no longer succeed.
pub(crate) fn expired_approval_foot(reason: &str) -> Div {
    div()
        .px(style::space::S14)
        .py(style::space::S10)
        .border_t_1()
        .border_color(style::border())
        .flex()
        .items_center()
        .gap(style::space::S8)
        .ty(style::ty::CAPTION)
        .text_color(style::wait())
        .child(icon(Icon::Warn, style::icon::I13).text_color(style::wait()))
        .child(SharedString::from(format!(
            "This approval expired and can no longer be answered: {reason}"
        )))
}

/// What the approval asks, after the tool name, and all of the input it
/// would allow.
/// A shell command's text comes without its `$`, which the well adds.
pub(super) fn approval_text(
    tool: &str,
    input: &serde_json::Value,
    dirs: &[String],
) -> (&'static str, Option<(bool, String)>) {
    let field = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    let json = || match input {
        serde_json::Value::Object(m) if m.is_empty() => None,
        _ => Some(serde_json::to_string_pretty(input).unwrap_or_default()),
    };
    let (verb, text) = match tool {
        "Bash" => ("to run this command?", field("command")),
        "Edit" => (
            "to change this file?",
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
            "to write this file?",
            match (field("file_path"), field("content")) {
                (Some(path), Some(content)) => Some(format!("{path}\n\n{content}")),
                _ => json(),
            },
        ),
        "WebFetch" => ("to fetch this page?", field("url")),
        _ if let Some(patch) = super::patch::Patch::parse(tool, input) => {
            ("to edit these files?", Some(patch.text(dirs)))
        }
        _ => (GENERIC_VERB, json()),
    };
    (verb, text.map(|t| (tool == "Bash", t)))
}

/// `key`'s caps on the button it presses, a cap for each of its steps.
fn key_caps(selector: &'static str, key: Option<SharedString>, cap: Cap) -> Option<Div> {
    let key = key?;
    Some(
        div()
            .debug_selector(move || selector.into())
            .flex()
            .gap(style::r(3.))
            .children(key.split(' ').map(|step| kbd(step.to_owned(), cap))),
    )
}

/// How long a key-picked option shows picked before it answers.
const KEY_PICK_SHOWN: Duration = Duration::from_millis(200);

/// The request digit keys answer: the first open question.
pub(super) fn key_target(open: &[OpenRequest]) -> Option<&OpenRequest> {
    open.iter()
        .find(|r| matches!(r.req, Request::Question { .. }))
}

/// The question digit keys pick for: the one the user opened, else the
/// first without an answer, or once each has one, the last.
pub(super) fn pick_target(
    questions: &[Question],
    picks: Option<&Picks>,
    form: Option<&Form>,
) -> usize {
    form.and_then(|f| f.open)
        .filter(|&qi| qi < questions.len())
        .or_else(|| (0..questions.len()).find(|&qi| !answered(picks, form, qi)))
        .unwrap_or(questions.len().saturating_sub(1))
}

fn answered(picks: Option<&Picks>, form: Option<&Form>, qi: usize) -> bool {
    let own = form.and_then(|f| f.own.get(qi));
    own.is_none_or(|o| o.imports.is_empty())
        && (picks.is_some_and(|p| p.get(qi).is_some_and(|p| !p.is_empty()))
            || own.is_some_and(|o| !o.is_blank()))
}

/// The text field that has focus, whose keys are its own, by the name
/// the question card gives it.
pub(super) fn typing(window: &Window, cx: &App) -> Option<&'static str> {
    let stack = key_contexts(window, cx);
    if !stack
        .iter()
        .any(|c| c.contains("Editor") || c.contains("Secret"))
    {
        return None;
    }
    let field = stack.iter().rev().find_map(|c| {
        if c.contains(super::find::FIND_CONTEXT) {
            Some("find bar")
        } else if c.contains(super::composer::CONTEXT) {
            Some("composer")
        } else {
            None
        }
    });
    Some(field.unwrap_or("text field"))
}

/// Whether what has focus takes digits and Enter itself: a text field,
/// a menu, or the prompt rail's list.
fn keys_taken(window: &Window, cx: &App) -> bool {
    typing(window, cx).is_some()
        || key_contexts(window, cx)
            .iter()
            .any(|c| c.contains("Menu") || c.contains(super::minimap::LIST_CONTEXT))
}

/// A form question's number, in its own column, as wide as a key cap.
fn number_col(qi: usize) -> Div {
    div()
        .flex_none()
        .w(style::r(17.))
        .flex()
        .items_center()
        .justify_center()
        .ty(style::ty::CAPTION.mono())
        .font_weight(FontWeight::MEDIUM)
        .text_color(style::faint())
        .child(SharedString::from((qi + 1).to_string()))
}

/// A multiple-choice option's box, checked once picked.
fn checkbox(on: bool) -> Div {
    div()
        .flex_none()
        .mt(style::r(3.))
        .size(style::r(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R4)
        .map(|d| {
            if on {
                d.bg(style::ask())
                    .child(icon(Icon::Check, style::r(10.)).text_color(style::on_accent()))
            } else {
                d.border(px(1.5)).border_color(style::edge())
            }
        })
}

/// What a form's keys do, or how to have them back from a text field.
fn form_keys(n: usize, typing: Option<&'static str>) -> Div {
    if let Some(field) = typing {
        return keys_off(field);
    }
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(style::space::S5)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child("Press")
        .child(kbd("1", Cap::Outline))
        .when(n > 1, |d| {
            d.child("–")
                .child(kbd(SharedString::from(n.to_string()), Cap::Outline))
        })
        .child("to pick,")
        .child(kbd("↵", Cap::Outline))
        .child("for the next question")
}

/// What a question card's keys say while the text field `field` has
/// them.
fn keys_off(field: &str) -> Div {
    div()
        .debug_selector(|| "keys-off".to_owned())
        .flex()
        .flex_wrap()
        .items_center()
        .gap(style::space::S5)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(SharedString::from(format!("Typing in the {field}. Press")))
        .child(kbd("esc", Cap::Outline))
        .child("to pick with keys")
}

/// "Press 1–N to pick" for the question keys pick for, or how to have the
/// keys back from a text field.
pub(super) fn key_hint(n: usize, typing: Option<&'static str>) -> Div {
    if let Some(field) = typing {
        return keys_off(field);
    }
    hint_line().child("Press").child(digits(n)).child("to pick")
}

/// "Press `key` then 1–N to pick": the text field that has focus gives
/// the keys up on `key`.
pub(super) fn key_hint_after(key: &'static str, n: usize) -> Div {
    hint_line()
        .debug_selector(|| "key-hint-after".to_owned())
        .child("Press")
        .child(kbd(key, Cap::Outline))
        .child("then")
        .child(digits(n))
        .child("to pick")
}

fn hint_line() -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
}

/// The caps of the digits 1 to `n`.
fn digits(n: usize) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .child(kbd("1", Cap::Outline))
        .when(n > 1, |d| {
            d.child("–")
                .child(kbd(SharedString::from(n.to_string()), Cap::Outline))
        })
}

/// What the button that allows more than one call says.
#[derive(Debug, PartialEq)]
struct AlwaysLabel {
    action: String,
    /// What it grants, each part by its name.
    grants: Vec<String>,
    /// Whether `grants` are commands, paths and tools.
    code: bool,
    /// The same in words, and for how long.
    tip: Option<SharedString>,
}

/// The label for what `req` offers besides allowing it once. `None` if it
/// offers nothing, or no rules, which chasmd would refuse. An option in
/// the agent's own words keeps them.
fn always_label(req: &Request) -> Option<AlwaysLabel> {
    if let Some(grant) = SessionGrant::offered(req) {
        return Some(AlwaysLabel {
            action: ALLOW_FOR_SESSION.to_owned(),
            tip: Some(grant.tip().into()),
            code: grant.code,
            grants: grant.grants.into_iter().map(|g| g.name).collect(),
        });
    }
    match req {
        Request::Approval {
            always: Some(AlwaysOffer::Option { label, .. }),
            ..
        } => {
            let (action, grant) = super::rows::always_option_label(label);
            Some(AlwaysLabel {
                action: action.to_owned(),
                grants: grant.into_iter().collect(),
                code: true,
                tip: None,
            })
        }
        _ => None,
    }
}

fn prefixed(prefix: &str, text: &str) -> String {
    text.lines()
        .map(|l| format!("{prefix}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What an approval would allow, in a well, selectable; a shell command
/// follows a faint `$`.
fn well(request: &impl std::fmt::Debug, shell: bool, text: String) -> Div {
    div()
        .debug_selector(|| "approval-text".into())
        .flex_none()
        .flex()
        .gap(style::space::S9)
        .px(style::r(11.))
        .py(style::space::S8)
        .rounded(style::radius::R6)
        .bg(style::well())
        .border_1()
        .border_color(style::border())
        .ty(style::ty::CODE)
        .text_color(style::text())
        .when(shell, |d| {
            d.child(div().flex_none().text_color(style::faint()).child("$"))
        })
        .child(chasm_ui::selectable::SelectableText::new(
            gpui::ElementId::Name(format!("approval-{request:?}").into()),
            text,
        ))
}

/// The edge of a cap whose option is picked.
fn on_edge() -> gpui::Rgba {
    style::mix(style::ask(), 0.6, style::edge())
}

/// An option's row in a docked card: its cap, a checkbox for a multiple
/// choice (`boxed`, ticked or not), then its label over its description.
/// A picked row is tinted, unless it has a box, which says so itself.
#[allow(clippy::too_many_arguments)]
fn choice(
    id: String,
    number: usize,
    label: &str,
    description: Option<&str>,
    rich: bool,
    on: bool,
    boxed: Option<bool>,
    enabled: bool,
    busy: bool,
) -> Stateful<Div> {
    let group = SharedString::from(format!("{id}-group"));
    let cap = if on {
        div().flex_none().mt(px(1.5)).child(
            kbd(SharedString::from(number.to_string()), Cap::Outline)
                .border_color(on_edge())
                .text_color(style::text()),
        )
    } else {
        ui::option_cap(number.to_string(), &group, enabled)
    };
    ui::option_row(id, &group, enabled)
        .when(on && boxed.is_none(), |d| d.bg(ui::option_lit()))
        .when(busy, |d| d.opacity(0.6))
        .child(cap)
        .children(boxed.map(checkbox))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .when(rich, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .text_color(if on || rich {
                            style::strong()
                        } else {
                            style::text()
                        })
                        .when(enabled && !on && !rich, |d| {
                            d.group_hover(group, |s| s.text_color(style::strong()))
                        })
                        .child(SharedString::from(label.to_owned())),
                )
                .children(description.map(|d| {
                    div()
                        .mt(px(1.))
                        .ty(style::ty::LABEL)
                        .text_color(style::muted())
                        .child(SharedString::from(d.to_owned()))
                })),
        )
}

#[test]
fn an_approval_names_the_subagent_that_asks_and_reads_as_before_otherwise() {
    let said = |tool: &str, who: Option<&str>| {
        let (verb, _) = approval_text(tool, &serde_json::json!({}), &[]);
        (approval_heading(tool, verb, who).into_iter())
            .map(|w| match w {
                // The asker in braces, as marked.
                Heading::Text { mut text, who } => {
                    if let Some(at) = who {
                        text.insert(at.end, '}');
                        text.insert(at.start, '{');
                    }
                    text
                }
                Heading::Tool(tool) => format!("[{tool}]"),
                Heading::ToolAsked(tool) => format!("[{tool}]?"),
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(said("Bash", None), "Allow [Bash] to run this command?");
    assert_eq!(
        said("mcp__db__query", None),
        "Allow [mcp__db__query] to run?"
    );
    assert_eq!(
        said("Bash", Some("Sonnet 5.5")),
        "Allow {Sonnet 5.5} to run this command?"
    );
    assert_eq!(
        said("Write", Some("Agent")),
        "Allow {Agent} to write this file?"
    );
    assert_eq!(
        said("mcp__db__query", Some("Haiku 4.5")),
        "Allow {Haiku 4.5} to run [mcp__db__query]?"
    );
}

#[test]
fn approval_buttons_name_the_agents_option_or_what_the_session_is_granted() {
    let label = |always| {
        always_label(&Request::Approval {
            tool: "Bash".into(),
            input: serde_json::json!({"command": "git push"}),
            item: None,
            always: Some(always),
            options: None,
            subagent: None,
            flagged: None,
        })
    };
    let option = |id: &str, label: &str| AlwaysOffer::Option {
        option_id: id.into(),
        label: label.into(),
        warning: None,
    };
    // An agent's own option keeps its words, whatever they are.
    for own in ["Allow for this session", "Always allow", "Always"] {
        let said = label(option("id", own)).unwrap();
        assert_eq!((said.action.as_str(), said.grants.len()), (own, 0));
        assert_eq!(said.tip, None);
    }
    let said = label(option("id", "Always allow `git` commands")).unwrap();
    assert_eq!((said.action.as_str(), said.tip), ("Always allow", None));
    assert_eq!(said.grants, ["git commands"]);
    // Codex's says what it covers, also one recorded under another label.
    let said = label(option(
        chasm_model::CODEX_ACCEPT_FOR_SESSION,
        "Allow for this session",
    ))
    .unwrap();
    assert_eq!(said.action, "Allow for session");
    assert_eq!(said.grants, ["this command"]);
    assert!(!said.code);
    let rule = |tool: &str, content: Option<&str>| chasm_model::PermissionRule {
        tool: tool.into(),
        content: content.map(Into::into),
    };
    let rules = vec![
        rule("Bash", Some("git *")),
        rule("Bash", Some("git status")),
        rule("Read", None),
    ];
    let said = label(AlwaysOffer::Rules { rules }).unwrap();
    assert_eq!(said.action, "Allow for session");
    assert_eq!(said.grants, ["git …", "git status", "any Read"]);
    assert!(said.tip.unwrap().starts_with("Any command starting with"));
    assert_eq!(label(AlwaysOffer::Rules { rules: vec![] }), None);
}

#[test]
fn an_answered_card_holds_then_fades_out_and_goes() {
    let at = |ms| leave_opacity(Duration::from_millis(ms));
    assert_eq!(at(0), Some(1.));
    assert_eq!(at(399), Some(1.));
    let mid = at(450).unwrap();
    assert!((mid - 0.5).abs() < 0.01, "{mid}");
    assert_eq!(at(500), None);
}

#[cfg(test)]
mod rate_limit_tests {
    use super::*;
    use crate::chat::find::tests::frames;
    use crate::chat::tests::{live, mount_split, renders, serve_live};
    use chasm_model::{RateLimitEpisode, RunSeq};
    use chrono::{Local, TimeZone};

    fn wait(now: i64) -> chasm_model::RetryWait {
        chasm_model::RetryWait {
            retry: chasm_model::ProviderRetry {
                attempt: Some(2),
                max_attempts: Some(5),
                delay_ms: Some(8000),
                reason: Some(" overloaded\n".into()),
            },
            at_ms: now,
            pos: chasm_model::SpoolPos {
                run: RunSeq(1),
                file: chasm_model::SpoolFile::Out,
                offset: 1,
                len: 1,
            },
        }
    }

    #[test]
    fn retry_countdown_expires_without_claiming_recovery() {
        let w = wait(1000);
        assert_eq!(
            retry_status(&w, 1100),
            ("Retrying (2/5) in 8s: overloaded".into(), Some(2000))
        );
        assert_eq!(
            retry_status(&w, 9000),
            ("Retrying (2/5): overloaded".into(), None)
        );
        assert_eq!(
            retry_text(&w.retry, "Retried", None),
            "Retried (2/5): overloaded"
        );
        assert_eq!(
            retry_text(&Default::default(), "Retrying", None),
            "Retrying"
        );
    }

    #[gpui::test]
    fn retry_and_quota_share_one_line(cx: &mut gpui::TestAppContext) {
        let (_chats, cx) = mount_split(cx);
        let now = crate::sidebar::now_ms();
        let mut snapshot = live(1, "");
        snapshot.state = limited(now, Some(now + 60_000));
        snapshot.state.provider_retry = Some(wait(now));
        serve_live(
            cx,
            vec![(1, snapshot.clone()), (2, live(1, "")), (3, live(1, ""))],
            0,
        );
        frames(cx);
        assert!(cx.debug_bounds("provider-retry").is_some());
        assert!(cx.debug_bounds("rate-limit").is_none());
        snapshot.state.provider_retry = None;
        serve_live(cx, vec![(1, snapshot)], 1);
        frames(cx);
        assert!(cx.debug_bounds("provider-retry").is_none());
        assert!(cx.debug_bounds("rate-limit").is_some());
    }

    fn limited(now: i64, reset: Option<i64>) -> LiveState {
        let run = RunSeq(1);
        LiveState {
            run: RunState::Running { run },
            rate_limit_rejection: Some(RateLimitEpisode {
                run,
                offset: 7,
                since_ms: now,
                resets_at_ms: reset,
            }),
            ..LiveState::default()
        }
    }

    #[test]
    fn the_usage_limit_line_promises_to_continue_only_as_the_index_says() {
        let at = |day| {
            Local
                .with_ymd_and_hms(2026, 12, day, 14, 30, 0)
                .unwrap()
                .timestamp_millis()
        };
        let now = at(11);
        let reset = at(12);
        let state = limited(now, Some(reset));
        let line = |state: &LiveState, indexed, now| {
            usage_limit(state, indexed, now).map(|(l, next)| (l.sentence(now), next))
        };
        assert_eq!(
            line(&state, None, now),
            Some(("Usage limit · resets Dec 12 14:30".into(), Some(reset)))
        );
        assert_eq!(
            line(&state, None, reset - 1),
            Some(("Usage limit · resets 14:30".into(), Some(reset)))
        );
        assert_eq!(line(&state, None, reset), None);
        // Once the agent has ended, only the index tells of it.
        let mut ended = state.clone();
        ended.run = RunState::Ended {
            run: RunSeq(1),
            outcome: chasm_model::RunOutcome::Exited {
                status: Some(0),
                signal: None,
            },
            at_ms: now,
            cut_turn: None,
            cut_tasks: false,
        };
        assert_eq!(line(&ended, None, now), None);
        let waits = Limit {
            resets_at_ms: Some(reset),
            continues: true,
            needs_you: false,
        };
        assert!(line(&ended, Some(waits), now).is_some());
        for unknown in [None, Some(i64::MAX)] {
            assert_eq!(
                line(&limited(now, unknown), None, now),
                Some(("Usage limit".into(), None))
            );
        }
        let continues = Limit {
            resets_at_ms: Some(reset),
            continues: true,
            needs_you: false,
        };
        assert_eq!(
            line(&state, Some(continues), reset - 1),
            Some((
                "Usage limit · resets 14:30, then continues by itself".into(),
                Some(reset)
            ))
        );
        assert_eq!(
            line(&state, Some(Limit::needing(Some(reset))), reset),
            Some((
                "Usage limit reset · send a message to continue".into(),
                None
            ))
        );
    }

    #[gpui::test]
    fn rate_limit_appears_without_a_heartbeat_and_clears_on_allow(cx: &mut gpui::TestAppContext) {
        let (chats, cx) = mount_split(cx);
        let now = crate::sidebar::now_ms();
        let mut snapshot = live(1, "");
        snapshot.state = limited(now, Some(now + 60_000));
        serve_live(
            cx,
            vec![(1, snapshot.clone()), (2, live(1, "")), (3, live(1, ""))],
            0,
        );
        frames(cx);
        assert!(cx.debug_bounds("rate-limit").is_some());

        // GPUI's timer advances independently of the provider's wall clock.
        // Reaching the deadline must make the cached chat check it again.
        let before = renders(&chats[0]);
        cx.executor().advance_clock(Duration::from_secs(60));
        frames(cx);
        assert!(renders(&chats[0]) > before);

        snapshot.state.rate_limit_rejection = None;
        serve_live(cx, vec![(1, snapshot)], 1);
        frames(cx);
        assert!(cx.debug_bounds("rate-limit").is_none());
        assert!(chats[0].read_with(cx, |chat, _| chat.provider_wait_timer.is_none()));
    }
}

#[cfg(test)]
mod running_tasks_tests {
    use super::*;
    use crate::chat::find::tests::{command, frames, prompt};
    use crate::chat::tests::{live, mount_split, reply, serve_live, serve_timeline};
    use chasm_model::{ItemId, ItemStatus, RunSeq, TaskId, TaskKind, TaskState, TurnId};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    /// The strip lists the agent's own commands; a subagent's own, which
    /// the header and sidebar don't count either, is left to its pane.
    #[gpui::test]
    fn a_subagents_own_command_is_not_in_the_leads_strip(cx: &mut gpui::TestAppContext) {
        let (_chats, cx) = mount_split(cx);
        let bash = |id: &str, parent: Option<&str>| TaskState {
            backgrounded: true,
            parent: parent.map(|p| TaskId(p.into())),
            ..TaskState::started(TaskId(id.into()), TaskKind::Bash, "cargo test")
        };
        let mut snapshot = live(1, "");
        snapshot.state.run = RunState::Running { run: RunSeq(1) };
        snapshot.state.tasks = vec![
            TaskState::started(TaskId("a1".into()), TaskKind::Subagent, "explore"),
            bash("sh1", Some("a1")),
        ];
        let mut own = snapshot.clone();
        own.state.tasks.push(bash("sh0", None));
        serve_live(cx, vec![(1, snapshot)], 0);
        frames(cx);
        assert!(cx.debug_bounds("running-tasks").is_none());
        serve_live(cx, vec![(1, own)], 1);
        frames(cx);
        assert!(cx.debug_bounds("running-tasks").is_some());
    }

    /// The first chat, whose latest turn is over but left the command of
    /// the call returned running. A notice splits the turn's work in two
    /// folds, the command in the second after some prose.
    fn left_running(cx: &mut TestAppContext) -> (Entity<ChatView>, ItemId, &mut VisualTestContext) {
        let (chats, cx) = mount_split(cx);
        chats[0].update(cx, |c, _| c.glide.borrow_mut().enabled = true);
        let turn = |n| Some(TurnId { run: RunSeq(1), n });
        let mut rows = Vec::new();
        for n in 0..10 {
            let mut asked = prompt(2 * n, "and then?");
            let mut said = reply(1 + 2 * n, "a reply that takes a line", ItemStatus::Complete);
            asked.item.turn = turn(1 + n as u32);
            said.item.turn = asked.item.turn;
            rows.extend([asked, said]);
        }
        let mut notice = reply(25, "", ItemStatus::Complete);
        notice.item.body = ItemBody::Notice {
            notice: chasm_model::Notice::Error {
                message: "it moved".into(),
            },
        };
        let long = "A paragraph of the report.\n\n".repeat(20);
        let work = [
            prompt(20, "Yes"),
            reply(21, "Writing the notes.", ItemStatus::Complete),
            command(22, "git log", "a\nb", false),
            command(23, "git commit", "a\nb", false),
            notice,
            reply(26, "Next is the check.", ItemStatus::Complete),
            command(27, "make check\nmake follow", "Started.", false),
            command(28, "make status", "running", false),
            reply(29, "While that goes, the build.", ItemStatus::Complete),
            command(30, "make tools", "ok", false),
            reply(31, &long, ItemStatus::Complete),
        ];
        rows.extend(work.into_iter().map(|mut row| {
            row.item.turn = turn(11);
            row
        }));
        let item = rows[26].item.id.clone();
        let mut snapshot = live(1, "");
        snapshot.state.run = RunState::Running { run: RunSeq(1) };
        snapshot.state.tasks = vec![TaskState {
            backgrounded: true,
            item: Some(item.clone()),
            ..TaskState::started(TaskId("sh0".into()), TaskKind::Bash, "Follow the steps")
        }];
        serve_live(cx, vec![(1, snapshot)], 0);
        serve_timeline(cx, 1, rows);
        frames(cx);
        (chats[0].clone(), item, cx)
    }

    #[gpui::test]
    fn a_click_opens_the_closed_fold_and_goes_to_the_command(cx: &mut TestAppContext) {
        let (chat, item, cx) = left_running(cx);
        assert!(!shows(&chat, &item, cx));
        click_strip(cx);
        assert!(shows(&chat, &item, cx));
    }

    #[gpui::test]
    fn a_click_goes_to_the_command_in_an_open_fold(cx: &mut TestAppContext) {
        let (chat, item, cx) = left_running(cx);
        open_fold(&chat, &item, cx);
        chat.update(cx, |c, cx| c.jump_to_bottom(cx));
        frames(cx);
        assert!(!shows(&chat, &item, cx));
        click_strip(cx);
        assert!(shows(&chat, &item, cx));
    }

    /// The tooltip would cover the call the click opened, so it stays away
    /// until the pointer has left the row.
    #[gpui::test]
    fn a_click_hides_the_tooltip_until_the_pointer_leaves(cx: &mut TestAppContext) {
        let (_chat, _, cx) = left_running(cx);
        let on = cx
            .debug_bounds("running-tasks")
            .expect("the strip")
            .center();
        let rest = |at: gpui::Point<gpui::Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            frames(cx);
            cx.executor().advance_clock(Duration::from_secs(1));
            frames(cx);
            cx.update(|window, _| window.refresh());
            frames(cx);
            cx.debug_bounds("task-tip").is_some()
        };
        let near = on + gpui::point(px(3.), px(1.));
        assert!(rest(on, cx));
        click_strip(cx);
        assert!(!rest(near, cx));
        assert!(!rest(on, cx));
        assert!(!rest(gpui::point(px(5.), px(5.)), cx));
        assert!(rest(on, cx));
    }

    fn click_strip(cx: &mut VisualTestContext) {
        let strip = cx.debug_bounds("running-tasks").expect("the strip");
        cx.simulate_click(strip.center(), gpui::Modifiers::none());
        frames(cx);
    }

    /// Whether `item`'s card is open, its header in view.
    fn shows(chat: &Entity<ChatView>, item: &ItemId, cx: &mut VisualTestContext) -> bool {
        let key = RowKey::Item(ScopeId::Main {}, item.clone());
        chat.read_with(cx, |c, _| {
            let view = c.list.viewport_bounds();
            let top = c.glide.borrow().top(&key);
            c.model.is_open(&key)
                && top.is_some_and(|top| {
                    top >= view.top()
                        && top + style::height::H28.to_pixels(px(16.)) <= view.bottom()
                })
        })
    }

    fn open_fold(chat: &Entity<ChatView>, item: &ItemId, cx: &mut VisualTestContext) {
        chat.update(cx, |c, cx| {
            let fold = c.rows.iter().find(|r| r.members.contains(item));
            let fold = fold.expect("the fold").key.clone();
            c.toggle(fold, cx);
        });
        frames(cx);
    }

    /// The call that started a background command is over at once; its
    /// row says so only once the command is over too.
    #[gpui::test]
    fn a_commands_row_says_running_until_the_command_ends(cx: &mut TestAppContext) {
        let (chat, item, cx) = left_running(cx);
        click_strip(cx);
        assert!(cx.debug_bounds("tool-left-running").is_some());
        let mut over = live(1, "");
        over.state.run = RunState::Running { run: RunSeq(1) };
        serve_live(cx, vec![(1, over)], 1);
        frames(cx);
        assert!(shows(&chat, &item, cx));
        assert!(cx.debug_bounds("tool-left-running").is_none());
    }
}

#[cfg(test)]
mod first_line_tests {
    use super::first_line;

    #[test]
    fn a_multi_line_command_shows_its_first_line() {
        assert_eq!(first_line("cd /repo\ngit worktree list"), "cd /repo");
        assert_eq!(first_line("\n  ls -la\r\npwd"), "ls -la");
        assert_eq!(first_line(""), "");
    }
}

#[cfg(test)]
mod task_tests {
    use super::*;

    #[test]
    fn a_background_result_names_its_output_file() {
        let said = "Command running in background with ID: b1. Output is being written to: \
                    /tmp/claude/tasks/b1.output. You will be notified when it completes. To \
                    check interim output, use Read on that file path.";
        assert_eq!(
            output_path(said).as_deref(),
            Some("/tmp/claude/tasks/b1.output")
        );
        assert_eq!(
            output_path("Command running in background with ID: b1."),
            None
        );
    }

    #[test]
    fn the_tail_is_the_last_lines_without_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out");
        std::fs::write(&path, "one\n\x1b[32mtwo\x1b[0m\r\nthree\n").unwrap();
        let path = path.to_str().unwrap();
        assert_eq!(tail(path, 2).as_deref(), Some("two\nthree"));
        assert_eq!(tail(path, 9).as_deref(), Some("one\ntwo\nthree"));
        assert_eq!(tail("/nonexistent/chasm-tail", 2), None);
        assert_eq!(
            markup::terminal::plain_output(
                "50%\r100%\n\x1b]8;;https://x\x07link\x1b]8;;\x07 \x1b[3~ok\r\n"
            ),
            "100%\nlink ok\n"
        );
    }
}

#[cfg(test)]
mod asked_tests {
    use super::*;
    use crate::chat::find::tests::frames;
    use crate::chat::tests::{
        ask_id, asking, live, mount_split, picks, reply, serve_live, serve_timeline,
    };
    use chasm_model::ItemStatus;
    use gpui::{ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point};

    /// Forty replies, then the request `live` asks.
    fn transcript(live: &LiveSnapshot) -> Vec<chasm_protocol::TimelineRow> {
        let mut request = reply(41, "", ItemStatus::Complete);
        request.item.body = ItemBody::Request {
            id: ask_id(),
            req: live.state.open_requests[0].req.clone(),
            resolution: None,
        };
        (1..=40)
            .map(|n| reply(n, "a reply that takes a line", ItemStatus::Complete))
            .chain([request])
            .collect()
    }

    /// The first chat, active with its composer focused, showing `live`
    /// over `rows`.
    fn shown(
        cx: &mut TestAppContext,
        live: LiveSnapshot,
        rows: Vec<chasm_protocol::TimelineRow>,
    ) -> (gpui::Entity<ChatView>, &mut VisualTestContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(
            cx,
            vec![(1, live), (2, self::live(1, "")), (3, self::live(1, ""))],
            0,
        );
        serve_timeline(cx, 1, rows);
        for n in 2..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        let chat = chats[0].clone();
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        frames(cx);
        (chat, cx)
    }

    fn docked(chat: &gpui::Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
        chat.update_in(cx, |chat, window, cx| chat.dock(window, cx).is_some())
    }

    fn scroll(chat: &gpui::Entity<ChatView>, cx: &mut VisualTestContext, dy: f32) {
        let over = chat.read_with(cx, |chat, _| chat.list.viewport_bounds().center());
        cx.simulate_event(ScrollEvent {
            position: over,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        });
        frames(cx);
    }

    /// An open question is answered in its own row at the transcript's
    /// end: the dock leaves it, and digits pick its options as before.
    #[gpui::test]
    fn an_open_question_is_answered_in_the_transcript(cx: &mut TestAppContext) {
        let live = asking(&[(3, false)]);
        let (chat, cx) = shown(cx, live.clone(), transcript(&live));
        let asked_at = chat.read_with(cx, |chat, cx| chat.asked_rows(cx));
        let key = RowKey::Item(ScopeId::Main {}, chasm_model::ItemId::user("i41"));
        let row = chat.read_with(cx, |chat, _| chat.rows.iter().position(|r| r.key == key));
        assert_eq!(asked_at, vec![(row.unwrap(), ask_id())]);
        assert!(!docked(&chat, cx), "the question stayed in the dock");
        assert!(chat.read_with(cx, |chat, _| chat.list.is_following_tail()));
        cx.simulate_keystrokes("escape 2");
        assert_eq!(picks(&chat, cx), [vec!["o1".to_owned()]]);
    }

    /// A turn paused on `live`'s question: the call asking it, then the
    /// question's row if `asked_row`, or the other way round if
    /// `call_last`.
    fn paused(
        asked_row: bool,
        call_last: bool,
    ) -> (LiveSnapshot, Vec<chasm_protocol::TimelineRow>) {
        let turn = chasm_model::TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        };
        let mut live = asking(&[(2, false)]);
        live.state.turn = chasm_model::TurnState::Running {
            turn,
            cause: chasm_model::TurnCause::Prompt {
                action: None,
                message: None,
            },
            since_ms: 0,
            work: chasm_model::WorkClock::Paused { worked_ms: 2000 },
        };
        live.state.last_turn = Some(turn);
        let mut rows = transcript(&live);
        let mut request = rows.pop().unwrap();
        let mut call = reply(if call_last { 42 } else { 40 }, "", ItemStatus::Streaming);
        call.item.body = ItemBody::ToolCall {
            tool: chasm_model::ToolKind::Other,
            name: "AskUserQuestion".into(),
            input: serde_json::json!({"questions": [{"question": "q0", "options": []}]}),
            result: None,
            ended_ms: None,
            live_tail: None,
        };
        for row in [&mut request, &mut call] {
            row.item.turn = Some(turn);
        }
        if call_last {
            rows.extend(asked_row.then_some(request));
            rows.push(call);
        } else {
            *rows.last_mut().unwrap() = call;
            rows.extend(asked_row.then_some(request));
        }
        (live, rows)
    }

    /// Under a question's card, the turn waits on the user; the card says
    /// so, and what the call asks, without a line for either. A docked
    /// card is apart from the transcript, which keeps both.
    #[gpui::test]
    fn a_card_drawn_leaves_out_the_lines_that_repeat_it(cx: &mut TestAppContext) {
        for call_last in [false, true] {
            let (live, rows) = paused(true, call_last);
            let (_chat, cx) = shown(cx, live, rows);
            assert!(cx.debug_bounds("calls-row").is_none(), "{call_last}");
            assert!(cx.debug_bounds("status-row").is_none());
        }
    }

    #[gpui::test]
    fn a_docked_card_leaves_the_lines_in(cx: &mut TestAppContext) {
        for call_last in [false, true] {
            let (live, rows) = paused(false, call_last);
            let (chat, cx) = shown(cx, live, rows);
            assert!(docked(&chat, cx));
            assert!(cx.debug_bounds("calls-row").is_some(), "{call_last}");
            assert!(cx.debug_bounds("status-row").is_some());
        }
    }

    /// chasmd's change of `row` in the main transcript, its `seq`th.
    fn upsert(cx: &mut VisualTestContext, seq: u64, row: chasm_protocol::TimelineRow) {
        let op = chasm_protocol::Op::Upsert(Box::new(chasm_protocol::Row::Item(row)));
        crate::chat::tests::scope_delta(cx, 1, ScopeId::Main {}, 201, seq, op);
    }

    /// A question that comes below what the user reads isn't one they have
    /// read: a follow-up leaves it open until its card has shown.
    #[gpui::test]
    fn a_follow_up_leaves_a_question_out_of_view_open(cx: &mut TestAppContext) {
        let mut asks = asking(&[(2, false)]);
        asks.state.turn = crate::chat::tests::running_live().state.turn;
        let rows = transcript(&asks);
        let mut working = asks.clone();
        working.state.open_requests.clear();
        let (chat, cx) = shown(cx, working, rows);
        cx.simulate_resize(gpui::size(px(900.), px(500.)));
        frames(cx);
        scroll(&chat, cx, 4000.);
        serve_live(cx, vec![(1, asks)], 1);
        let read = |cx: &mut VisualTestContext| {
            // Out of view it is looked for as often, so twice as long.
            for _ in 0..2 {
                frames(cx);
                cx.executor().advance_clock(super::super::SETTLE);
                frames(cx);
            }
            chat.read_with(cx, |chat, cx| chat.on_send(cx).is_some())
        };
        assert!(!read(cx));
        chat.update(cx, |chat, cx| chat.jump_to_bottom(cx));
        frames(cx);
        assert!(read(cx));
        // Once read, it stays so however far up the reader goes.
        scroll(&chat, cx, 4000.);
        assert!(read(cx));
    }

    /// Answered, by its option's key or in the user's own words, a
    /// question's card waits in its row, taken, while chasmd's ack, the
    /// transcript's answer, `Live` and the call's result come in, in
    /// separate updates. Only `Live` closing it changes the transcript:
    /// the answer and the working turn take the card's place at once, and
    /// the call reads as done already, its result changing nothing.
    #[gpui::test]
    fn an_answered_question_leaves_in_one_step(cx: &mut TestAppContext) {
        use crate::chat::tests::KEY_PICK_TIME;
        for own in [false, true] {
            let (live, rows) = paused(true, false);
            let (chat, cx) = shown(cx, live.clone(), rows.clone());
            if own {
                cx.simulate_keystrokes("escape 3");
                cx.simulate_input("Redis");
                cx.simulate_keystrokes("enter");
            } else {
                cx.simulate_keystrokes("escape 1");
                cx.executor().advance_clock(KEY_PICK_TIME);
            }
            frames(cx);
            let answered = chasm_model::Resolution::Answered {
                action: None,
                answers: vec![if own { "Redis" } else { "o0" }.into()],
            };
            // The card in its row, taken, the turn's lines left out.
            let waits = |cx: &mut VisualTestContext, when: &str| {
                let taken = chat.read_with(cx, |chat, cx| {
                    (chat.asked_rows(cx).len(), chat.answer_taken(&ask_id(), cx))
                });
                assert_eq!(taken, (1, true), "{when} ({own})");
                assert!(!docked(&chat, cx), "{when} ({own})");
                assert!(cx.debug_bounds("status-row").is_none(), "{when} ({own})");
                assert!(cx.debug_bounds("calls-row").is_none(), "{when} ({own})");
                assert!(
                    chat.read_with(cx, |chat, cx| chat.can_pick(&ask_id(), cx))
                        .is_none()
                );
            };
            waits(cx, "sent");
            let hub = cx.update(|_, cx| crate::sync::SyncHub::global(cx));
            let action_id = hub.read_with(cx, |hub, _| {
                (hub.acted().iter())
                    .find(|(_, a)| matches!(a, Action::Answer { .. }))
                    .map(|(id, _)| *id)
                    .expect("no answer sent")
            });
            hub.update(cx, |hub, cx| {
                let result = chasm_protocol::ActResult::Done {
                    created: None,
                    draft_rev: None,
                };
                hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx)
            });
            frames(cx);
            waits(cx, "acked");
            // The transcript has the answer before `Live` closes it.
            let mut rows = rows;
            let request = rows.last_mut().unwrap();
            let ItemBody::Request { resolution, .. } = &mut request.item.body else {
                unreachable!("the question's row is last");
            };
            *resolution = Some(answered);
            request.rev.n += 1;
            upsert(cx, 1, request.clone());
            frames(cx);
            waits(cx, "in the transcript");
            // `Live` closes it and the turn works again.
            let mut working = live;
            working.state.open_requests.clear();
            if let chasm_model::TurnState::Running { work, .. } = &mut working.state.turn {
                *work = chasm_model::WorkClock::Running {
                    since_ms: 0,
                    prior_ms: 2000,
                };
            }
            serve_live(cx, vec![(1, working)], 1);
            frames(cx);
            let gone = chat.read_with(cx, |chat, cx| chat.asked_rows(cx).is_empty());
            assert!(gone && !docked(&chat, cx), "{own}");
            assert!(cx.debug_bounds("asked-heading-0").is_some(), "{own}");
            assert!(cx.debug_bounds("status-row").is_some(), "{own}");
            assert!(cx.debug_bounds("calls-row").is_some(), "{own}");
            assert!(cx.debug_bounds("run-working").is_none(), "{own}");
            let call_row = cx.debug_bounds("calls-row");
            // The call's result comes in last, and moves nothing.
            let call = rows.iter_mut().rev().nth(1).unwrap();
            let ItemBody::ToolCall { result, .. } = &mut call.item.body else {
                unreachable!("the call is before the question");
            };
            *result = Some(chasm_model::ToolResult {
                outcome: chasm_model::ToolOutcome::Success,
                preview: "The user answered".into(),
                full: None,
                exit_code: None,
                patch: Vec::new(),
                images: Vec::new(),
            });
            call.item.status = ItemStatus::Complete;
            call.rev.n += 1;
            upsert(cx, 2, call.clone());
            frames(cx);
            assert_eq!(cx.debug_bounds("calls-row"), call_row, "{own}");
            assert!(cx.debug_bounds("run-working").is_none(), "{own}");
        }
    }

    /// Read from above, the question is one click away: the pill back to
    /// the end names it, and its click goes back to the transcript's end,
    /// where it waits.
    #[gpui::test]
    fn a_question_below_the_reader_is_one_click_away(cx: &mut TestAppContext) {
        let live = asking(&[(2, false)]);
        let (chat, cx) = shown(cx, live.clone(), transcript(&live));
        cx.simulate_resize(gpui::size(px(900.), px(500.)));
        frames(cx);
        assert!(cx.debug_bounds("question-waiting").is_none());
        scroll(&chat, cx, 4000.);
        assert!(!chat.read_with(cx, |chat, _| chat.list.is_following_tail()));
        cx.executor()
            .advance_clock(super::super::follow::PILL_DELAY);
        cx.run_until_parked();
        let jump = cx
            .debug_bounds("question-waiting")
            .expect("no sign of the question below");
        cx.simulate_click(jump.center(), gpui::Modifiers::none());
        frames(cx);
        assert!(chat.read_with(cx, |chat, _| chat.list.is_following_tail()));
        assert!(cx.debug_bounds("question-waiting").is_none());
        // Answered, it is a line of the transcript and leaves nothing to
        // jump to.
        scroll(&chat, cx, 4000.);
        let mut answered = live.clone();
        answered.state.open_requests.clear();
        serve_live(cx, vec![(1, answered)], 1);
        frames(cx);
        assert!(
            chat.read_with(cx, |chat, cx| chat.asked_rows(cx))
                .is_empty()
        );
        cx.executor()
            .advance_clock(super::super::follow::PILL_DELAY);
        cx.run_until_parked();
        assert!(cx.debug_bounds("question-waiting").is_none());
        // The pill back to the end stays, plain.
        assert!(cx.debug_bounds("jump-to-bottom").is_some());
        assert!(!docked(&chat, cx));
    }
}

/// What the queued prompts wait for: what `setup`, the worktree operation
/// that holds them, is at, else the user's answer (`asking`) or the
/// running turn.
fn queue_waits(setup: Option<&WorktreeOpRow>, running: bool, asking: bool) -> (String, gpui::Rgba) {
    let Some(row) = setup else {
        let why = match (asking, running) {
            (true, _) => "waits for your answer",
            (false, true) => "runs after this turn",
            (false, false) => "",
        };
        return (why.into(), style::muted());
    };
    let to_move = still_to_move(row);
    let only_moves = row.kind == WorktreeOpKind::Move;
    let (why, tone) = match &row.state {
        WorktreeOpState::Waiting {} => {
            let to = crate::shell::moves_to(row);
            return (format!("runs in {to} after this turn"), style::muted());
        }
        // One that stopped short holds the queue until the user retries it,
        // continues it or gives it up.
        WorktreeOpState::Failed { .. } => {
            let why = match (to_move, only_moves) {
                (true, true) => "held: the session didn't move",
                (true, false) => "held: the worktree wasn't created",
                (false, _) if row.placed => "held: the branch didn't open",
                (false, _) => "held: setup failed",
            };
            (why, style::fail())
        }
        WorktreeOpState::Interrupted {} if to_move => {
            ("held: the move was interrupted", style::wait())
        }
        WorktreeOpState::Interrupted {} => ("held: setup interrupted", style::wait()),
        _ if to_move && only_moves => ("sends once the session has moved", style::muted()),
        _ => ("sends when the branch is ready", style::muted()),
    };
    (why.into(), tone)
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{SessionMove, WorktreeFailure, WorktreeStage};

    use super::*;

    #[test]
    fn the_queue_says_what_it_waits_for() {
        let says = |state, kind, moved: Option<bool>| {
            let id = "01JEB6Q8Z3M4N5P6Q7R8S9T0VX".parse().unwrap();
            let row = WorktreeOpRow {
                kind,
                moves: moved.map(|moved| SessionMove {
                    from: "main".into(),
                    from_path: "/repo".into(),
                    moved,
                    with_changes: false,
                }),
                ..crate::sidebar::model::tests::setup_row(id, "/new", state)
            };
            queue_waits(Some(&row), true, false).0
        };
        let failed = || WorktreeOpState::Failed {
            failure: WorktreeFailure {
                stage: WorktreeStage::Create,
                message: "No space left on device".into(),
                exit_code: None,
                output: String::new(),
                truncated: false,
            },
        };
        use WorktreeOpKind::{Create, Move};
        let waiting = WorktreeOpState::Waiting {};
        assert_eq!(
            says(waiting, Create, Some(false)),
            "runs in new after this turn"
        );
        let ready = "sends when the branch is ready";
        for moved in [None, Some(false), Some(true)] {
            assert_eq!(says(WorktreeOpState::Running {}, Create, moved), ready);
        }
        assert_eq!(
            says(failed(), Create, Some(false)),
            "held: the worktree wasn't created"
        );
        assert_eq!(
            says(failed(), Move, Some(false)),
            "held: the session didn't move"
        );
        assert_eq!(says(failed(), Create, Some(true)), "held: setup failed");
        assert_eq!(queue_waits(None, true, false).0, "runs after this turn");
        assert_eq!(queue_waits(None, true, true).0, "waits for your answer");
        assert_eq!(queue_waits(None, false, false).0, "");
    }
}
