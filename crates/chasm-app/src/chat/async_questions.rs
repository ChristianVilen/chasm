//! Nonblocking question cards live beside the message explaining them.
//! The transcript, including on replay, determines which can still be answered.

use std::collections::HashMap;

use chasm_client::TimelineView;
use chasm_editor::{EditorEvent, EditorStyle};
use chasm_model::async_questions::{replies, reply};
use chasm_model::{AsyncQuestion, ItemBody, ItemId, ScopeId};
use chasm_protocol::SendMode;
use chasm_ui::inline_text::{InlineText, Segment};
use chasm_ui::selectable::Select;
use gpui::{
    App, Context, Div, Focusable as _, FontWeight, KeyBinding, Rgba, SharedString, Window, actions,
    div, prelude::*, px,
};

use super::dock::{key_hint, key_hint_after};
use super::model::{Row, RowKey, rehash};
use super::{ChatView, Mode, composer::Turn, rows::plain, ui};
use crate::actions::Busy;
use crate::icons::{Icon, icon};
use crate::style::{self, Typed as _};

actions!(async_answer, [LeaveAnswer, FocusQuestion]);

/// Binds the keys of an inline answer's field, and the composer's Tab,
/// which goes to the question. Esc can't: it stops the turn, and an inline
/// question stays open while the agent works.
pub(super) fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", LeaveAnswer, Some("AsyncAnswer > Editor")),
        KeyBinding::new("tab", FocusQuestion, Some("Composer > Editor")),
    ]);
}

/// Where a question stands.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum AsyncState {
    /// Waiting for an answer.
    Open,
    /// Answered, with the reply not yet in the transcript.
    Sending(String),
    /// The transcript shows the reply, locally or from the agent.
    Answered(String),
    /// A regular follow-up moved the conversation on first.
    Skipped,
}

/// The state of each question in the timeline, given the prompts on their
/// way that the transcript doesn't show yet (`on_the_way`), which follow
/// everything in it. A normal follow-up moves the conversation on, from
/// the moment it is sent. A structured answer settles just its question,
/// leaving siblings available across turns.
pub(super) fn states(view: &TimelineView, on_the_way: &[String]) -> HashMap<String, AsyncState> {
    let pending = answers(on_the_way);
    let mut out = HashMap::new();
    let mut answered = HashMap::new();
    let mut moved_on = on_the_way.iter().any(|t| replies(t).is_none());
    for row in view.rows.values().rev() {
        match &row.item.body {
            ItemBody::UserMessage { text, .. } => match replies(text) {
                Some(batch) => {
                    for r in batch {
                        answered.entry(r.id).or_insert(r.answer);
                    }
                }
                None => moved_on = true,
            },
            ItemBody::AsyncQuestions { questions, .. } => {
                for q in questions {
                    let state = if let Some(a) = answered.get(&q.id) {
                        AsyncState::Answered(a.clone())
                    } else if let Some(a) = pending.get(&q.id) {
                        AsyncState::Sending(a.clone())
                    } else if moved_on {
                        AsyncState::Skipped
                    } else {
                        AsyncState::Open
                    };
                    out.entry(q.id.clone()).or_insert(state);
                }
            }
            _ => {}
        }
    }
    out
}

/// The answers among `texts`, by question id.
fn answers(texts: &[String]) -> HashMap<String, String> {
    texts
        .iter()
        .filter_map(|t| replies(t))
        .flatten()
        .map(|r| (r.id, r.answer))
        .collect()
}

impl ChatView {
    pub(super) fn sync_async_questions(&mut self, rows: &mut [Row], cx: &mut Context<Self>) {
        let hub = self.hub.clone();
        let Some(view) = self.view(hub.read(cx), &ScopeId::Main {}) else {
            return;
        };
        let states = states(view, &self.on_the_way(view, cx));
        // The digit keys answer the first open question of the newest
        // message that has one.
        let newest = view
            .rows
            .values()
            .rev()
            .find_map(|row| match &row.item.body {
                ItemBody::AsyncQuestions { questions, .. } => questions
                    .iter()
                    .find(|q| states.get(&q.id) == Some(&AsyncState::Open))
                    .cloned(),
                _ => None,
            });
        let live = |s: &AsyncState| matches!(s, AsyncState::Open | AsyncState::Sending(_));
        self.async_answers
            .retain(|id, _| states.get(id).is_some_and(live));
        for id in states.iter().filter(|(_, s)| live(s)).map(|(id, _)| id) {
            let kept = &mut self.kept_inline;
            self.async_answers.entry(id.clone()).or_insert_with(|| {
                let text = kept.remove(id).unwrap_or_default();
                let editor = cx.new(|cx| {
                    chasm_ui::theme::editor(
                        &text,
                        |_| EditorStyle {
                            grow_rows: Some((1, 5)),
                            ..chasm_ui::theme::Palette::current().inline_editor_style(style::ty::UI)
                        },
                        cx,
                    )
                });
                cx.subscribe(&editor, |this, _, event: &EditorEvent, cx| {
                    if *event == EditorEvent::Edited {
                        this.dirty = true;
                        cx.notify();
                    }
                })
                .detach();
                editor
            });
        }
        self.async_states = states;
        self.async_keyed = newest.filter(|q| self.can_answer_async(q, cx));
        if self.async_states.is_empty() {
            return;
        }
        // Collapse with the local answer bubble. Only the echo retires the
        // editor above, so a rejection can reopen it with its draft intact.
        // Queued or recoverable prompts without a bubble stay in Sending.
        for reply in self.sent.iter().filter_map(|p| replies(&p.text)).flatten() {
            if let Some(state @ AsyncState::Sending(_)) = self.async_states.get_mut(&reply.id) {
                *state = AsyncState::Answered(reply.answer);
            }
        }
        let Some(view) = self.view(hub.read(cx), &ScopeId::Main {}) else {
            return;
        };
        for row in rows {
            let RowKey::Item(ScopeId::Main {}, id) = &row.key else {
                continue;
            };
            let Some(ItemBody::AsyncQuestions { questions, .. }) =
                view.get(id).map(|r| &r.item.body)
            else {
                continue;
            };
            for q in questions {
                let draft = self.async_answers.get(&q.id).map(|e| e.read(cx).text());
                let keyed = self.async_keyed.as_ref().is_some_and(|k| k.id == q.id);
                let focused = self.async_shown.1.as_ref() == Some(&q.id);
                row.ver = rehash(
                    row.ver,
                    (
                        q.id.as_str(),
                        self.async_states.get(&q.id),
                        draft,
                        self.can_answer_async(q, cx),
                        keyed.then_some(self.async_shown.0),
                        focused,
                    ),
                );
            }
        }
    }

    /// The prompts on their way that the transcript (`view`) doesn't show
    /// yet: chasmd may hold one back, and a reconnect may resend it. A
    /// context command never shows as a user message, so it is left out.
    fn on_the_way(&self, view: &TimelineView, cx: &App) -> Vec<String> {
        let actions = self.actions.read(cx);
        let live = self.live_ref(cx);
        let harness = self.harness();
        let prompts = (actions.prompts.all(self.session)).map(|p| (Some(p.id), p.text.as_str()));
        let queued = live
            .iter()
            .flat_map(|l| l.queued.iter().map(|p| (Some(p.action), p.text.as_str())));
        let outbox = live.iter().flat_map(|l| {
            l.outbox
                .iter()
                .filter_map(|r| Some((r.action, r.text.as_deref()?)))
        });
        prompts
            .chain(queued)
            .chain(outbox)
            .filter(|(id, _)| id.is_none_or(|id| view.get(&ItemId::for_action(id)).is_none()))
            .filter(|(_, text)| harness.context_command(text).is_none())
            .map(|(_, text)| text.to_owned())
            .collect()
    }

    /// The answers on their way to the transcript, by question id.
    fn pending_answers(&self, cx: &App) -> HashMap<String, String> {
        let hub = self.hub.read(cx);
        self.view(hub, &ScopeId::Main {})
            .map(|view| answers(&self.on_the_way(view, cx)))
            .unwrap_or_default()
    }

    fn can_answer_async(&self, q: &AsyncQuestion, cx: &App) -> bool {
        let Some(live) = self.live_ref(cx) else {
            return false;
        };
        // Keep the editor draft until the transcript catches up.
        self.mode == Mode::Active
            && self.async_answers.contains_key(&q.id)
            && live.state.open_requests.is_empty()
            && !self.pending_answers(cx).contains_key(&q.id)
    }

    /// The question the digit keys answer, while one can be: the first open
    /// one of the newest message, unless a docked request has the keys.
    pub(super) fn keyed_async(&self, cx: &App) -> Option<AsyncQuestion> {
        let q = self.async_keyed.as_ref()?;
        (self.async_states.get(&q.id) == Some(&AsyncState::Open)
            && self.can_answer_async(q, cx)
            && self.hub.read(cx).state().can_act())
        .then(|| q.clone())
    }

    /// Tab in the composer: the transcript takes the keys, so digits answer
    /// the keyed question. Without one, Tab is the editor's.
    pub(super) fn focus_question(
        &mut self,
        _: &FocusQuestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.keyed_async(cx).is_none() {
            cx.propagate();
            return;
        }
        let transcript = self.selection.focus_handle(cx);
        window.focus(&transcript, cx);
        cx.notify();
    }

    /// A digit key on the keyed question: an option answers it, and the
    /// number past the options focuses its own answer. A held key's
    /// repeats do nothing more.
    pub(super) fn pick_async(
        &mut self,
        n: usize,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(q) = self.keyed_async(cx) else {
            return;
        };
        if n > q.options.len() + 1 {
            return;
        }
        cx.stop_propagation();
        if held {
            return;
        }
        if n == q.options.len() + 1 {
            let focus = self.async_answers[&q.id].focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        } else {
            self.answer_async(&q, Some(n - 1), cx);
        }
    }

    fn answer_async(&mut self, q: &AsyncQuestion, option: Option<usize>, cx: &mut Context<Self>) {
        if !self.can_answer_async(q, cx) {
            return;
        }
        let answer = match option {
            Some(i) => &q.options[i],
            None => self.async_answers[&q.id].read(cx).text(),
        }
        .trim();
        if answer.is_empty() {
            return;
        }
        let text = reply(q, answer);
        let mode = if Turn::of(self.live_ref(cx)).running.is_some() {
            SendMode::Steer
        } else {
            SendMode::Queue
        };
        let what = Busy::AsyncAnswer(self.session, q.id.clone());
        if self
            .actions
            .update(cx, |a, cx| a.send_prompt(what, text, Vec::new(), mode, cx))
            .is_some()
        {
            self.dismiss_new();
        }
    }

    pub(super) fn async_question(
        &self,
        q: &AsyncQuestion,
        select: &Select,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let text = |s: &str, at: usize| {
            plain(s.to_owned()).selectable(Some(Select {
                key: (select.key.0, select.key.1 + at),
                ..select.clone()
            }))
        };
        let title = |body: Option<Rgba>| {
            title_text(&q.title, body)
                .selectable(Some(select.clone()))
                .blank_line(Some(style::r(10.).to_pixels(window.rem_size())))
        };
        let state = (self.async_states.get(&q.id))
            .cloned()
            .unwrap_or(AsyncState::Skipped);
        match &state {
            AsyncState::Answered(answer) => div()
                .flex()
                .items_start()
                .gap(style::space::S10)
                .px(style::space::S14)
                .pt(style::space::S8)
                .pb(style::space::S9)
                .rounded(style::radius::R10)
                .border_1()
                .border_color(style::border())
                .child(
                    div().flex_none().size(style::r(16.)).mt(px(1.)).child(
                        icon(Icon::Check, style::icon::I14)
                            .m(px(1.))
                            .text_color(style::run()),
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .ty(style::ty::LABEL)
                                .text_color(style::muted())
                                .child(text(&q.title, 0)),
                        )
                        .child(
                            div()
                                .mt(px(1.))
                                .ty(style::ty::UI)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(style::strong())
                                .child(text(answer, 1)),
                        ),
                ),
            AsyncState::Skipped => div()
                .flex()
                .flex_col()
                .pb(style::space::S8)
                .rounded(style::radius::R10)
                .border_1()
                .border_color(style::border())
                .child(
                    ui::card_head(Icon::StatusAsk, style::faint())
                        .child(
                            ui::card_title()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(style::muted())
                                .child(title(None)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .h(style::height::H22)
                                .flex()
                                .items_center()
                                .ty(style::ty::CAPTION)
                                .text_color(style::faint())
                                .child("Not answered"),
                        ),
                )
                .child(div().flex().flex_col().px(style::space::S4).children(
                    q.options.iter().enumerate().map(|(i, label)| {
                        div()
                            .flex()
                            .items_start()
                            .gap(style::space::S9)
                            .px(style::space::S10)
                            .py(style::space::S2)
                            .ty(style::ty::UI)
                            .text_color(style::faint())
                            .child(
                                div()
                                    .flex_none()
                                    .w(style::r(17.))
                                    .h(style::height::H20)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .ty(style::ty::CAPTION.mono())
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(SharedString::from((i + 1).to_string())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .debug_selector(|| "async-option".to_owned())
                                    .child(text(label, i + 1)),
                            )
                    }),
                )),
            AsyncState::Open | AsyncState::Sending(_) => {
                self.live_question(q, &state, title(Some(style::text2())), &text, cx)
            }
        }
    }

    /// An open question's card, or one whose answer is on its way.
    fn live_question(
        &self,
        q: &AsyncQuestion,
        state: &AsyncState,
        title: InlineText,
        text: &dyn Fn(&str, usize) -> InlineText,
        cx: &mut Context<Self>,
    ) -> Div {
        let sending = match state {
            AsyncState::Sending(answer) => Some(answer.trim()),
            _ => None,
        };
        let enabled = sending.is_none()
            && self.can_answer_async(q, cx)
            && self.hub.read(cx).state().can_act();
        // The option whose answer is on its way; none if it was typed.
        let picked = sending.map(|a| q.options.iter().position(|o| o.trim() == a));
        let keyed = enabled && self.async_keyed.as_ref().is_some_and(|k| k.id == q.id);
        let q = std::rc::Rc::new(q.clone());
        let ask = style::ask();
        let tail = || {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S7)
                .h(style::height::H20)
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .child(ui::spinner(style::r(12.), style::muted()))
                .child("Sending…")
        };
        let mut list = ui::card_options(ask);
        for (i, label) in q.options.iter().enumerate() {
            let group = SharedString::from(format!("async-{}-{i}", q.id));
            let is_picked = picked == Some(Some(i));
            let number = SharedString::from((i + 1).to_string());
            let cap = if is_picked {
                div().flex_none().mt(px(1.5)).child(
                    ui::kbd(number, ui::Cap::Outline)
                        .bg(ask)
                        .border_color(ask)
                        .text_color(style::on_accent()),
                )
            } else {
                ui::option_cap(number, &group, enabled)
            };
            let label = div()
                .flex_1()
                .min_w_0()
                .debug_selector(|| "async-option".to_owned())
                .text_color(if is_picked {
                    style::strong()
                } else {
                    style::text()
                })
                .when(enabled, |d| {
                    d.group_hover(group.clone(), |s| s.text_color(style::strong()))
                })
                .child(text(label, i + 1).when(enabled, |t| t.inherit_cursor()));
            let q = q.clone();
            list = list.child(
                ui::option_row(group.clone(), &group, enabled)
                    .when(is_picked, |r| r.bg(style::mix(ask, 0.14, style::panel())))
                    .when(sending.is_some() && !is_picked, |r| r.opacity(0.4))
                    .child(cap)
                    .child(label)
                    .when(is_picked, |r| r.child(tail()))
                    .when(enabled, |r| {
                        r.on_click(cx.listener(move |this, _, _, cx| {
                            if !this.dragged(cx) {
                                this.answer_async(&q, Some(i), cx);
                            }
                        }))
                    }),
            );
        }
        list = list.child(self.own_row(&q, sending, picked, enabled, tail(), cx));
        let n = (q.options.len() + 1).min(9);
        ui::card(ask)
            .child(ui::card_head(Icon::StatusAsk, ask).child(ui::card_title().child(title)))
            .child(list)
            .child(
                ui::card_foot(false)
                    // Only while the digits would answer, or would after
                    // the composer's Tab: other text fields keep their keys.
                    .children(match self.async_shown.0 {
                        _ if !keyed => None,
                        None => Some(key_hint(n, None)),
                        Some("composer") => Some(key_hint_after("tab", n)),
                        Some(_) => None,
                    })
                    .child(div().flex_1())
                    .child("A regular reply moves on without answering"),
            )
    }

    /// The last row of an open question's list: the user's own answer, in
    /// a field, with Send once it has text.
    fn own_row(
        &self,
        q: &std::rc::Rc<AsyncQuestion>,
        sending: Option<&str>,
        picked: Option<Option<usize>>,
        enabled: bool,
        tail: Div,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let ask = style::ask();
        let group = SharedString::from(format!("async-{}-own", q.id));
        let number = SharedString::from((q.options.len() + 1).to_string());
        let own_sent = picked == Some(None);
        let row = ui::option_row(group.clone(), &group, enabled).cursor_text();
        let Some(editor) = self.async_answers.get(&q.id).filter(|_| enabled) else {
            // Nothing to type into while the answer is on its way, or
            // while something else has the question.
            let cap = if own_sent {
                div().flex_none().mt(px(1.5)).child(
                    ui::kbd(number, ui::Cap::Outline)
                        .bg(ask)
                        .border_color(ask)
                        .text_color(style::on_accent()),
                )
            } else {
                ui::option_cap(number, &group, false)
            };
            return row
                .when(own_sent, |r| r.bg(style::mix(ask, 0.14, style::panel())))
                .when(sending.is_some() && !own_sent, |r| r.opacity(0.4))
                .child(cap)
                .child(div().flex_1().min_w_0().truncate().map(|d| {
                    match sending.filter(|_| own_sent) {
                        Some(answer) => d
                            .text_color(style::strong())
                            .child(SharedString::from(answer.to_owned())),
                        None => d.text_color(style::faint()).child("Type your own answer"),
                    }
                }))
                .when(own_sent, |r| r.child(tail))
                .into_any_element();
        };
        let editor = editor.clone();
        let focused = self.async_shown.1.as_ref() == Some(&q.id);
        let blank = editor.read(cx).text().is_empty();
        let send = !editor.read(cx).text().trim().is_empty();
        let (typed, clicked, focus) = (q.clone(), q.clone(), editor.clone());
        let number_cap = if focused {
            div()
                .flex_none()
                .mt(px(1.5))
                .child(ui::kbd(number, ui::Cap::Ask))
        } else {
            ui::option_cap(number, &group, true)
        };
        row.when(focused, |r| r.bg(ui::option_lit()))
            // The surrounding transcript takes focus for selection.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, _, window, cx| {
                let handle = focus.focus_handle(cx);
                window.focus(&handle, cx);
            }))
            .child(number_cap)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(|| "async-answer".to_owned())
                    .key_context("AsyncAnswer")
                    .on_action(cx.listener(move |this, _: &super::composer::Send, _, cx| {
                        this.answer_async(&typed, None, cx);
                    }))
                    .on_action(cx.listener(|this, _: &LeaveAnswer, window, cx| {
                        let transcript = this.selection.focus_handle(cx);
                        window.focus(&transcript, cx);
                    }))
                    .child(editor)
                    .when(blank, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .truncate()
                                .text_color(style::faint())
                                .child("Type your own answer"),
                        )
                    }),
            )
            .when(send, |r| {
                r.child(
                    ui::button(format!("answer-{}", q.id), "Send", ui::Tone::Primary, true)
                        .h(style::height::H22)
                        .px(style::space::S9)
                        .my(px(-1.))
                        .mr(px(-4.))
                        .child(ui::kbd("↵", ui::Cap::OnAccent))
                        .on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.answer_async(&clicked, None, cx)
                            }),
                        ),
                )
            })
            .into_any_element()
    }
}

/// A question's title as one paragraph: its first paragraph is the heading
/// and a last one ending in `?` the question, both in the card title's
/// weight; the paragraphs between explain, at regular weight and in `body`
/// if given. The text joins back to `title` unchanged.
fn title_text(title: &str, body: Option<Rgba>) -> InlineText {
    let segments: Vec<Segment> = title_parts(title)
        .into_iter()
        .map(|(range, lead)| Segment {
            text: SharedString::from(title[range].to_owned()),
            weight: (!lead).then_some(FontWeight::NORMAL),
            color: body.filter(|_| !lead).map(Into::into),
            ..Segment::default()
        })
        .collect();
    InlineText::new_joined(segments, SharedString::from(title.to_owned()))
}

/// `title`'s paragraphs as byte ranges that cover it, each with whether
/// it leads: the first, and a last one that asks.
fn title_parts(title: &str) -> Vec<(std::ops::Range<usize>, bool)> {
    // Where each paragraph starts: a line after a blank one.
    let mut starts = vec![0];
    let mut blank = false;
    let mut at = 0;
    for line in title.split_inclusive('\n') {
        let empty = line.trim().is_empty();
        if blank && !empty {
            starts.push(at);
        }
        blank = empty && at > 0;
        at += line.len();
    }
    let n = starts.len();
    let ask = n > 1 && title[starts[n - 1]..].trim_end().ends_with('?');
    (0..n)
        .map(|i| {
            let end = starts.get(i + 1).copied().unwrap_or(title.len());
            (starts[i]..end, i == 0 || (ask && i == n - 1))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{
        find::tests::frames,
        tests::{live, mount_split, reply as row, scope_delta, serve_live, serve_timeline},
    };
    use chasm_model::ItemStatus;
    use gpui::{
        Entity, InputEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
        TestAppContext, VisualTestContext, point,
    };

    #[test]
    fn a_title_leads_with_its_heading_and_question() {
        fn parts(t: &str) -> Vec<(&str, bool)> {
            title_parts(t)
                .into_iter()
                .map(|(r, lead)| (&t[r], lead))
                .collect()
        }
        assert_eq!(parts("Which colour?"), [("Which colour?", true)]);
        assert_eq!(
            parts("1. Colour\n\nThe header is grey.\n \nIt clashes.\n\nWhich one?\n"),
            [
                ("1. Colour\n\n", true),
                ("The header is grey.\n \n", false),
                ("It clashes.\n\n", false),
                ("Which one?\n", true),
            ]
        );
        assert_eq!(
            parts("Colour\nstill the heading\n\nNo question here."),
            [
                ("Colour\nstill the heading\n\n", true),
                ("No question here.", false)
            ]
        );
    }

    fn question(id: &str) -> AsyncQuestion {
        AsyncQuestion {
            id: id.into(),
            title: "Which colour?".into(),
            options: vec!["Blue".into()],
        }
    }

    fn mount_question<'a>(
        q: &AsyncQuestion,
        cx: &'a mut TestAppContext,
    ) -> (Entity<ChatView>, &'a mut VisualTestContext) {
        mount_question_with(q, live(1, "draft"), cx)
    }

    /// The question in a first chat whose session is as `first` has it.
    fn mount_question_with<'a>(
        q: &AsyncQuestion,
        first: chasm_protocol::LiveSnapshot,
        cx: &'a mut TestAppContext,
    ) -> (Entity<ChatView>, &'a mut VisualTestContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, vec![(1, first), (2, live(1, "")), (3, live(1, ""))], 0);
        let mut ask = row(1, "", ItemStatus::Complete);
        ask.item.body = ItemBody::AsyncQuestions {
            context: String::new(),
            questions: vec![q.clone()],
        };
        serve_timeline(cx, 1, vec![ask, row(2, "Waiting.", ItemStatus::Complete)]);
        for n in 2..=3 {
            serve_timeline(cx, n, vec![]);
        }
        frames(cx);
        (chats[0].clone(), cx)
    }

    #[gpui::test]
    fn dragging_a_wrapped_option_copies_text_and_only_a_click_answers(cx: &mut TestAppContext) {
        cx.update(chasm_ui::selectable::init);
        let mut q = question("q");
        q.options[0] = ["Blue for the header and the footer."; 4].join(" ");
        let (chat, cx) = mount_question(&q, cx);
        let row = cx.debug_bounds("async-option").unwrap();
        let start = row.origin + point(px(1.), px(10.));
        let end = point(row.right() - px(12.), row.bottom() - px(15.));
        // A quick drag can finish before the press gets a frame.
        cx.update(|window, cx| {
            let button = MouseButton::Left;
            let down = MouseDownEvent {
                position: start,
                button,
                click_count: 1,
                ..Default::default()
            };
            let drag = MouseMoveEvent {
                position: end,
                pressed_button: Some(button),
                ..Default::default()
            };
            let up = MouseUpEvent {
                position: end,
                button,
                click_count: 1,
                ..Default::default()
            };
            window.dispatch_event(down.to_platform_input(), cx);
            window.dispatch_event(drag.to_platform_input(), cx);
            window.dispatch_event(up.to_platform_input(), cx);
        });
        frames(cx);
        cx.simulate_keystrokes(chasm_editor::secondary!("c"));
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
        assert_eq!(copied.as_deref(), Some(q.options[0].as_str()));
        chat.read_with(cx, |chat, cx| {
            assert!(chat.selection.read(cx).selection_rects().len() > 1);
            assert_eq!(chat.actions.read(cx).prompts.all(chat.session).count(), 0);
        });

        cx.simulate_click(start, Modifiers::none());
        frames(cx);
        chat.read_with(cx, |chat, cx| {
            let mut sent = chat.actions.read(cx).prompts.all(chat.session);
            assert_eq!(sent.next().unwrap().text, reply(&q, &q.options[0]));
            assert!(sent.next().is_none());
        });
    }

    #[gpui::test]
    fn the_picker_collapses_with_the_answer_bubble_before_the_echo(cx: &mut TestAppContext) {
        let q = question("q");
        let (chat, cx) = mount_question(&q, cx);
        cx.update(|_, cx| cx.set_reduce_motion(true));
        let at = cx.debug_bounds("async-option").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        let bubble = cx.debug_bounds("prompt-bubble").unwrap();
        assert!(cx.debug_bounds("async-option").is_none());
        let id = chat.read_with(cx, |chat, _| chat.sent[0].id);

        echo(3, id, &reply(&q, "Blue"), cx);
        assert_eq!(cx.debug_bounds("prompt-bubble"), Some(bubble));
        assert!(cx.debug_bounds("async-option").is_none());
        chat.read_with(cx, |chat, _| assert!(!chat.async_answers.contains_key("q")));
    }

    fn echo(pos: u64, id: chasm_model::ActionId, text: &str, cx: &mut VisualTestContext) {
        let mut echo = prompt(pos, text.into());
        echo.item.id = chasm_model::ItemId::for_action(id);
        // The turn it starts, which `Live` doesn't have yet.
        echo.item.turn = Some(chasm_model::TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        });
        if let ItemBody::UserMessage { action, .. } = &mut echo.item.body {
            *action = Some(id);
        }
        let op = chasm_protocol::Op::Upsert(Box::new(chasm_protocol::Row::Item(echo)));
        scope_delta(cx, 1, ScopeId::Main {}, 201, 1, op);
        frames(cx);
    }

    #[gpui::test]
    fn a_regular_reply_skips_the_question_once_sent(cx: &mut TestAppContext) {
        let q = question("q");
        let (chat, cx) = mount_question(&q, cx);
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("enter");
        frames(cx);
        assert_eq!(sent(&chat, cx), ["draft"]);
        // Before the transcript has the message, as while chasmd holds it.
        let id = chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.async_states["q"], AsyncState::Skipped);
            assert!(chat.keyed_async(cx).is_none());
            chat.sent[0].id
        });
        assert!(cx.debug_bounds("async-answer").is_none());
        // Once the transcript has it, where it sits decides, though the
        // prompt is still followed until its turn ends: a question asked
        // in the turn it started stays open.
        echo(0, id, "draft", cx);
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.async_states["q"], AsyncState::Open);
        });
    }

    #[gpui::test]
    fn freeform_keeps_the_draft_and_sends_only_once(cx: &mut TestAppContext) {
        let q = question("q");
        let (chat, cx) = mount_question(&q, cx);
        let at = cx.debug_bounds("async-answer").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.update(|window, cx| assert!(chat.read(cx).transcript_focused(window, cx)));
        cx.simulate_keystrokes("r e d enter");
        frames(cx);
        assert!(cx.debug_bounds("async-answer").is_none());
        let id = chat.update(cx, |chat, cx| {
            chat.answer_async(&q, Some(0), cx);
            assert_eq!(chat.editor.read(cx).text(), "draft");
            let prompts = &chat.actions.read(cx).prompts;
            let sent = prompts.all(chat.session).collect::<Vec<_>>();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].mode, SendMode::Queue);
            assert_eq!(sent[0].text, reply(&q, "red"));
            sent[0].id
        });
        let hub = cx.update(|_, cx| crate::sync::SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            hub.apply_events(
                vec![chasm_client::Event::Ack {
                    action_id: id,
                    result: chasm_protocol::ActResult::Rejected {
                        reason: chasm_protocol::Rejection::RunUnavailable {},
                    },
                }],
                cx,
            );
        });
        frames(cx);
        assert!(cx.debug_bounds("prompt-bubble").is_none());
        assert!(cx.debug_bounds("async-answer").is_some());
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.async_answers["q"].read(cx).text(), "red");
            assert!(chat.can_answer_async(&q, cx));
        });
    }

    /// Answers being written pass through the file a restart keeps them in
    /// to the next process's chat, each back in its question's field.
    #[gpui::test]
    fn answers_come_back_after_a_restart(cx: &mut TestAppContext) {
        let q = question("q");
        let (chat, cx) = mount_question(&q, cx);
        let id: chasm_model::RequestId =
            serde_json::from_value(serde_json::json!({ "run": 1, "provider": "r" })).unwrap();
        let kept = chat.update(cx, |chat, cx| {
            chat.async_answers["q"].update(cx, |e, cx| e.set_text("red", cx));
            chat.picks.insert(id.clone(), vec![vec!["o1".to_owned()]]);
            let feedback = super::super::approval::card_editor("not yet", cx);
            chat.denial_feedback.insert(id.clone(), feedback);
            chat.kept_answers(cx).unwrap()
        });
        let json = serde_json::to_vec(&kept).unwrap();
        let read: super::super::KeptAnswers = serde_json::from_slice(&json).unwrap();
        assert_eq!(read, kept);

        chat.update(cx, |chat, cx| {
            chat.async_answers.clear();
            chat.picks.clear();
            chat.denial_feedback.clear();
            assert_eq!(chat.kept_answers(cx), None);
            chat.restore_answers(read, cx);
            // Kept again, should the app restart before its question shows.
            assert_eq!(chat.kept_answers(cx).as_ref(), Some(&kept));
            chat.dirty = true;
            cx.notify();
        });
        frames(cx);
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.async_answers["q"].read(cx).text(), "red");
        });
    }

    fn prompt(pos: u64, text: String) -> chasm_protocol::TimelineRow {
        let mut r = row(pos, "", ItemStatus::Complete);
        r.item.body = ItemBody::UserMessage {
            text,
            attachments: vec![],
            action: None,
            source: None,
            steers: None,
        };
        r
    }

    fn asked_pair() -> (TimelineView, AsyncQuestion) {
        let mut view = TimelineView::default();
        let mut ask = row(1, "", ItemStatus::Complete);
        let first = question("a");
        ask.item.body = ItemBody::AsyncQuestions {
            context: String::new(),
            questions: vec![first.clone(), question("b")],
        };
        view.rows.insert(ask.pos, ask);
        (view, first)
    }

    fn state_of(view: &TimelineView, on_the_way: &[(&str, &str)], id: &str) -> AsyncState {
        let texts: Vec<String> = on_the_way
            .iter()
            .map(|(id, a)| reply(&question(id), a))
            .collect();
        states(view, &texts).remove(id).unwrap()
    }

    #[test]
    fn a_question_is_open_until_answered_or_moved_on_from() {
        let (mut view, _) = asked_pair();
        assert_eq!(state_of(&view, &[], "a"), AsyncState::Open);
        // An answer on its way shows as sending, with what it says.
        assert_eq!(
            state_of(&view, &[("a", "Blue")], "a"),
            AsyncState::Sending("Blue".into())
        );
        assert_eq!(state_of(&view, &[("a", "Blue")], "b"), AsyncState::Open);
        let follow = prompt(2, "Move on".into());
        view.rows.insert(follow.pos, follow);
        assert_eq!(state_of(&view, &[], "a"), AsyncState::Skipped);
    }

    #[test]
    fn replay_settles_answers_individually_until_a_regular_follow_up() {
        let (mut view, first) = asked_pair();
        let answer = prompt(2, reply(&first, "Blue"));
        view.rows.insert(answer.pos, answer);
        assert_eq!(
            state_of(&view, &[], "a"),
            AsyncState::Answered("Blue".into())
        );
        assert_eq!(state_of(&view, &[], "b"), AsyncState::Open);
        // Once the answer is in the transcript, it is no longer sending.
        assert_eq!(
            state_of(&view, &[("a", "Blue")], "a"),
            AsyncState::Answered("Blue".into())
        );
        let follow = prompt(3, "Move on".into());
        view.rows.insert(follow.pos, follow);
        // The answer given before the follow-up keeps its receipt.
        assert_eq!(
            state_of(&view, &[], "a"),
            AsyncState::Answered("Blue".into())
        );
        assert_eq!(state_of(&view, &[], "b"), AsyncState::Skipped);
    }

    fn focus_transcript(chat: &Entity<ChatView>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let focus = chat.read(cx).selection.focus_handle(cx);
            window.focus(&focus, cx);
        });
    }

    fn sent(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<String> {
        chat.read_with(cx, |chat, cx| {
            let prompts = chat.actions.read(cx).prompts.all(chat.session);
            prompts.map(|p| p.text.clone()).collect()
        })
    }

    #[gpui::test]
    fn a_digit_answers_the_inline_question_and_the_next_number_opens_its_field(
        cx: &mut TestAppContext,
    ) {
        let mut q = question("q");
        q.options.push("Green".into());
        let (chat, cx) = mount_question(&q, cx);
        focus_transcript(&chat, cx);
        // Past the options and its own answer, a digit does nothing.
        cx.simulate_keystrokes("4");
        assert!(sent(&chat, cx).is_empty());
        // The number after the options is its own answer's.
        cx.simulate_keystrokes("3");
        frames(cx);
        assert!(sent(&chat, cx).is_empty());
        cx.update(|window, cx| {
            let field = chat.read(cx).async_answers["q"].focus_handle(cx);
            assert!(field.is_focused(window));
        });
        // Esc gives the keys back, and a digit picks.
        cx.simulate_keystrokes("escape 2");
        frames(cx);
        assert_eq!(sent(&chat, cx), [reply(&q, "Green")]);
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.async_states["q"], AsyncState::Answered("Green".into()));
        });
    }

    #[gpui::test]
    fn digits_type_into_the_composer_instead_of_answering(cx: &mut TestAppContext) {
        let q = question("q");
        let (chat, cx) = mount_question(&q, cx);
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("1");
        frames(cx);
        assert!(sent(&chat, cx).is_empty());
        chat.read_with(cx, |chat, cx| {
            assert!(chat.editor.read(cx).text().contains('1'));
        });
        // Esc stays the composer's and the turn's: an inline question
        // doesn't take it to hand the digits over. Tab does that.
        cx.simulate_keystrokes("escape 1");
        frames(cx);
        assert!(sent(&chat, cx).is_empty());
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.editor.read(cx).text().matches('1').count(), 2);
        });
    }

    fn focus_composer(chat: &Entity<ChatView>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        frames(cx);
    }

    #[gpui::test]
    fn tab_in_the_composer_hands_the_digits_to_the_question_and_back(cx: &mut TestAppContext) {
        let q = question("q");
        let (chat, cx) = mount_question(&q, cx);
        focus_composer(&chat, cx);
        assert!(cx.debug_bounds("key-hint-after").is_some());
        cx.simulate_keystrokes("tab");
        frames(cx);
        cx.update(|window, cx| {
            assert!(chat.read(cx).selection.focus_handle(cx).is_focused(window));
        });
        assert!(cx.debug_bounds("key-hint-after").is_none());
        // Tab again, or typing anything but a digit, is the composer's.
        cx.simulate_keystrokes("tab x tab y tab");
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.editor.read(cx).text(), "draftxy");
        });
        cx.simulate_keystrokes("1");
        frames(cx);
        assert_eq!(sent(&chat, cx), [reply(&q, "Blue")]);
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.editor.read(cx).text(), "draftxy", "the draft stays");
        });
    }

    #[gpui::test]
    fn tab_reaches_the_question_while_a_turn_runs_without_stopping_it(cx: &mut TestAppContext) {
        let q = question("q");
        let running = crate::chat::tests::running_live();
        let (chat, cx) = mount_question_with(&q, running, cx);
        focus_composer(&chat, cx);
        cx.simulate_keystrokes("tab 1");
        frames(cx);
        chat.read_with(cx, |chat, cx| {
            let mut sent = chat.actions.read(cx).prompts.all(chat.session);
            let prompt = sent.next().expect("the answer");
            assert_eq!(prompt.text, reply(&q, "Blue"));
            assert_eq!(prompt.mode, SendMode::Steer);
            let stop = crate::actions::Busy::Interrupt(chat.session);
            assert!(!chat.actions.read(cx).is_busy(&stop));
        });
    }

    #[gpui::test]
    fn tab_is_the_editor_s_once_no_question_is_open(cx: &mut TestAppContext) {
        let q = question("q");
        let (chat, cx) = mount_question(&q, cx);
        focus_composer(&chat, cx);
        cx.simulate_keystrokes("tab 1");
        frames(cx);
        focus_composer(&chat, cx);
        cx.simulate_keystrokes("tab");
        frames(cx);
        cx.update(|window, cx| {
            let chat = chat.read(cx);
            assert!(chat.editor.focus_handle(cx).is_focused(window));
            assert_ne!(chat.editor.read(cx).text(), "draft", "it indents");
        });
    }

    #[gpui::test]
    fn a_docked_request_takes_the_digits_before_an_inline_question(cx: &mut TestAppContext) {
        let q = question("q");
        let (chats, cx) = mount_split(cx);
        serve_live(
            cx,
            vec![
                (1, crate::chat::tests::asking(&[(2, false), (2, false)])),
                (2, live(1, "")),
                (3, live(1, "")),
            ],
            0,
        );
        let mut ask = row(1, "", ItemStatus::Complete);
        ask.item.body = ItemBody::AsyncQuestions {
            context: String::new(),
            questions: vec![q.clone()],
        };
        serve_timeline(cx, 1, vec![ask]);
        for n in 2..=3 {
            serve_timeline(cx, n, vec![]);
        }
        frames(cx);
        let chat = chats[0].clone();
        focus_transcript(&chat, cx);
        cx.simulate_keystrokes("1");
        frames(cx);
        assert!(sent(&chat, cx).is_empty());
        chat.read_with(cx, |chat, _| {
            let picks = chat.picks.values().next().expect("the docked pick");
            assert_eq!(picks[0], ["o0"]);
        });
    }
}
