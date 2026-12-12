//! Nonblocking question cards live beside the message explaining them.
//! The transcript, including on replay, determines which can still be answered.

use std::collections::HashSet;

use chasm_client::TimelineView;
use chasm_codex::async_questions::{replies, reply};
use chasm_editor::{EditorEvent, EditorStyle};
use chasm_model::{AsyncQuestion, ItemBody, ScopeId};
use chasm_protocol::SendMode;
use chasm_ui::selectable::Select;
use gpui::{App, Context, Div, SharedString, div, prelude::*, px};

use super::model::{Row, RowKey, rehash};
use super::{ChatView, Mode, composer::Turn, dock::card_heading, rows::plain, ui};
use crate::actions::Busy;
use crate::style::{self, Typed as _};

/// A normal follow-up moves the conversation on. A structured answer
/// settles just its question, leaving siblings available across turns.
fn unanswered(view: &TimelineView) -> HashSet<String> {
    let mut open = HashSet::new();
    let mut answered = HashSet::new();
    for row in view.rows.values().rev() {
        match &row.item.body {
            ItemBody::UserMessage { text, .. } => {
                let Some(batch) = replies(text) else { break };
                answered.extend(batch.into_iter().map(|r| r.id));
            }
            ItemBody::AsyncQuestions { questions, .. } => {
                for q in questions {
                    if !answered.contains(&q.id) {
                        open.insert(q.id.clone());
                    }
                }
            }
            _ => {}
        }
    }
    open
}

impl ChatView {
    pub(super) fn sync_async_questions(&mut self, rows: &mut [Row], cx: &mut Context<Self>) {
        let hub = self.hub.clone();
        let Some(view) = self.view(hub.read(cx), &ScopeId::Main {}) else {
            return;
        };
        let open = unanswered(view);
        self.async_answers.retain(|id, _| open.contains(id));
        if open.is_empty() {
            return;
        }
        for id in open {
            self.async_answers.entry(id).or_insert_with(|| {
                let editor = cx.new(|cx| {
                    chasm_ui::theme::editor(
                        "",
                        |_| EditorStyle {
                            grow_rows: Some((1, 5)),
                            padding_x: px(8.),
                            padding_top: px(5.),
                            padding_bottom: px(5.),
                            ..chasm_ui::theme::Palette::dark().inline_editor_style(style::ty::BODY)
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
                if self.can_answer_async(q, cx) {
                    row.ver = rehash(
                        row.ver,
                        (q.id.as_str(), self.async_answers[&q.id].read(cx).text()),
                    );
                }
            }
        }
    }

    fn can_answer_async(&self, q: &AsyncQuestion, cx: &App) -> bool {
        let Some(live) = self.live_ref(cx) else {
            return false;
        };
        if self.mode != Mode::Active
            || !self.async_answers.contains_key(&q.id)
            || !live.state.open_requests.is_empty()
        {
            return false;
        }
        // The user message may still be on its way, including through a
        // reconnect. Keep the editor draft until the transcript catches up.
        let actions = self.actions.read(cx);
        let mut pending = actions
            .prompts
            .all(self.session)
            .map(|p| p.text.as_str())
            .chain(live.queued.iter().map(|p| p.text.as_str()))
            .chain(live.outbox.iter().filter_map(|r| r.text.as_deref()));
        !pending.any(|text| replies(text).is_some_and(|rs| rs.iter().any(|r| r.id == q.id)))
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
        self.actions
            .update(cx, |a, cx| a.send_prompt(what, text, mode, cx));
    }

    pub(super) fn async_question(
        &self,
        q: &AsyncQuestion,
        select: &Select,
        cx: &mut Context<Self>,
    ) -> Div {
        let active = self.can_answer_async(q, cx);
        let enabled = active && self.hub.read(cx).state().can_act();
        let mut card = div()
            .flex()
            .flex_col()
            .gap(style::space::S6)
            .p(style::space::S12)
            .rounded(style::radius::R8)
            .border_1()
            .border_color(if active {
                style::mix(style::ask(), 0.38, style::bg())
            } else {
                style::border()
            })
            .bg(style::panel())
            .child(
                card_heading(if active { style::ask() } else { style::faint() }).child(
                    div()
                        .min_w_0()
                        .child(plain(q.title.clone()).selectable(Some(select.clone()))),
                ),
            );
        let q = std::rc::Rc::new(q.clone());
        for (i, label) in q.options.iter().enumerate() {
            let label = plain(label.clone())
                .selectable(Some(Select {
                    key: (select.key.0, select.key.1 + i + 1),
                    ..select.clone()
                }))
                .when(enabled, |text| text.inherit_cursor());
            let option = div()
                .id(SharedString::from(format!("async-{}-{i}", q.id)))
                .debug_selector(|| "async-option".to_owned())
                .ty(style::ty::BODY)
                .text_color(if active {
                    style::text()
                } else {
                    style::muted()
                })
                .px(style::space::S10)
                .py(style::space::S6)
                .rounded(style::radius::R8)
                .border_1()
                .border_color(style::border())
                .bg(style::bg())
                .child(label)
                .when(enabled, |d| {
                    let q = q.clone();
                    d.cursor_pointer()
                        .hover(|s| s.border_color(style::accent()).bg(style::hover()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.dragged(cx) {
                                this.answer_async(&q, Some(i), cx);
                            }
                        }))
                });
            card = card.child(option);
        }
        if active {
            let editor = self.async_answers[&q.id].clone();
            let blank = editor.read(cx).text().is_empty();
            let send = enabled && !editor.read(cx).text().trim().is_empty();
            let typed = q.clone();
            let clicked = q.clone();
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .bg(style::bg())
                            .border_1()
                            .border_color(style::edge())
                            .debug_selector(|| "async-answer".to_owned())
                            // The surrounding transcript takes focus for selection.
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                            .rounded(style::radius::R6)
                            .key_context("AsyncAnswer")
                            .on_action(cx.listener(
                                move |this, _: &super::composer::Send, _, cx| {
                                    this.answer_async(&typed, None, cx);
                                },
                            ))
                            .child(editor)
                            .when(blank, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .top(style::space::S5)
                                        .left(style::space::S8)
                                        .right(style::space::S8)
                                        .truncate()
                                        .ty(style::ty::BODY)
                                        .text_color(style::faint())
                                        .child("Type your own answer"),
                                )
                            }),
                    )
                    .child(
                        ui::button(
                            format!("answer-{}", q.id),
                            "Send answer",
                            ui::Tone::Secondary,
                            send,
                        )
                        .when(send, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_async(&clicked, None, cx)
                            }))
                        }),
                    ),
            );
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{
        find::tests::frames,
        tests::{live, mount_split, reply as row, serve_live, serve_timeline},
    };
    use chasm_model::ItemStatus;
    use gpui::{
        Entity, InputEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
        TestAppContext, VisualTestContext, point,
    };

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
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, "draft"))).collect(), 0);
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
        let start = row.origin + point(px(12.), px(15.));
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
    fn freeform_keeps_the_draft_and_sends_only_once(cx: &mut TestAppContext) {
        let q = question("q");
        let (chat, cx) = mount_question(&q, cx);
        let at = cx.debug_bounds("async-answer").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.update(|window, cx| assert!(chat.read(cx).transcript_focused(window, cx)));
        cx.simulate_keystrokes("r e d enter");
        frames(cx);
        chat.update(cx, |chat, cx| {
            chat.answer_async(&q, Some(0), cx);
            assert_eq!(chat.editor.read(cx).text(), "draft");
            let prompts = &chat.actions.read(cx).prompts;
            let sent = prompts.all(chat.session).collect::<Vec<_>>();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].mode, SendMode::Queue);
            assert_eq!(sent[0].text, reply(&q, "red"));
        });
    }

    #[test]
    fn replay_settles_answers_individually_until_a_regular_follow_up() {
        let mut view = TimelineView::default();
        let mut ask = row(1, "", ItemStatus::Complete);
        let first = question("a");
        ask.item.body = ItemBody::AsyncQuestions {
            context: String::new(),
            questions: vec![first.clone(), question("b")],
        };
        view.rows.insert(ask.pos, ask);
        let prompt = |pos, text| {
            let mut r = row(pos, "", ItemStatus::Complete);
            r.item.body = ItemBody::UserMessage {
                text,
                attachments: vec![],
                action: None,
                source: None,
            };
            r
        };
        let answer = prompt(2, reply(&first, "Blue"));
        view.rows.insert(answer.pos, answer);
        assert_eq!(unanswered(&view), HashSet::from(["b".into()]));
        let follow = prompt(3, "Move on".into());
        view.rows.insert(follow.pos, follow);
        assert!(unanswered(&view).is_empty());
    }
}
