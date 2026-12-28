//! Selectable plan and argument reviews and optional denial feedback.

use std::rc::Rc;

use chasm_editor::{EditorEvent, EditorStyle};
use chasm_markup_view::{MarkupStyle, SelectBody};
use chasm_model::{Harness, RequestId};
use chasm_protocol::Action;
use chasm_ui::selectable::{self, Select, TextSelection};
use gpui::{
    App, Context, Div, Entity, Focusable, KeyBinding, Stateful, Window, actions, div, prelude::*,
};
use serde_json::Value;

use super::{ChatView, rows, ui};
use crate::actions::Busy;
use crate::style;

#[cfg(test)]
mod tests;

actions!(approval, [SendFeedback, CancelFeedback]);

pub(super) fn bind(cx: &mut App) {
    let field = Some("DenialFeedback > Editor");
    cx.bind_keys([
        KeyBinding::new("enter", SendFeedback, field),
        KeyBinding::new("escape", CancelFeedback, field),
    ]);
}

pub(super) fn card_editor(text: &str, cx: &mut Context<ChatView>) -> Entity<chasm_editor::Editor> {
    let editor = cx.new(|cx| {
        chasm_ui::theme::editor(
            text,
            |_| EditorStyle {
                grow_rows: Some((1, 3)),
                ..chasm_ui::theme::Palette::current().inline_editor_style(style::ty::UI)
            },
            cx,
        )
    });
    cx.subscribe(&editor, |_, _, event: &EditorEvent, cx| {
        if *event == EditorEvent::Edited {
            cx.notify();
        }
    })
    .detach();
    editor
}

/// The field for what the agent is told with a denial.
pub(super) fn feedback_editor(
    text: &str,
    cx: &mut Context<ChatView>,
) -> Entity<chasm_editor::Editor> {
    let editor = card_editor(text, cx);
    editor.update(cx, |editor, _| editor.continue_lists());
    editor
}

impl ChatView {
    // Other harnesses discard the denial message. Wait for the session
    // facts rather than relying on the composer's default harness.
    pub(super) fn is_claude(&self) -> bool {
        self.facts
            .as_ref()
            .is_some_and(|f| f.harness == Harness::Claude)
    }

    pub(super) fn deny(
        &mut self,
        request: &RequestId,
        message: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.pick_timer = None;
        let session = self.session;
        let reply = super::dock::Reply::Denial(message.clone());
        let action = Action::Deny {
            session,
            request: request.clone(),
            message,
            from: None,
            chat: None,
        };
        let sent = self
            .actions
            .update(cx, |a, cx| {
                a.act(Busy::Request(session, request.clone()), action, cx)
            })
            .is_some();
        if sent {
            self.replied.insert(request.clone(), reply);
            self.note_answer(request, super::dock::Outcome::Denied, cx);
        }
        sent
    }

    /// Whether a denial's feedback field has focus.
    pub fn feedback_focused(&self, window: &Window, cx: &App) -> bool {
        (self.denial_feedback.values())
            .any(|editor| editor.focus_handle(cx).contains_focused(window, cx))
    }

    /// Opens a field for the feedback a denial of `request` carries,
    /// with the keys.
    pub fn open_feedback(
        &mut self,
        request: &RequestId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = feedback_editor("", cx);
        window.focus(&editor.focus_handle(cx), cx);
        self.denial_feedback.insert(request.clone(), editor);
        cx.notify();
    }

    pub(super) fn feedback_button(
        &self,
        id: &RequestId,
        plan: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let request = id.clone();
        ui::text_button(
            format!("feedback-{}", id.provider),
            if plan {
                "Keep planning with feedback…"
            } else {
                "Deny with feedback…"
            },
            enabled,
        )
        .debug_selector(|| format!("feedback-{}", id.provider))
        .when(enabled, |button| {
            button.on_click(
                cx.listener(move |this, _, window, cx| this.open_feedback(&request, window, cx)),
            )
        })
    }

    fn finish_feedback(
        &mut self,
        request: &RequestId,
        send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if send {
            let Some(editor) = self.denial_feedback.get(request) else {
                return;
            };
            let text = editor.read(cx).text_to_send().trim();
            if text.is_empty()
                || !self.is_claude()
                || !self.deny(request, Some(text.to_owned()), cx)
            {
                return;
            }
        } else {
            self.denial_feedback.remove(request);
        }
        window.focus(&self.editor.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn feedback_form(
        &self,
        foot: Div,
        id: &RequestId,
        editor: &Entity<chasm_editor::Editor>,
        plan: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let enabled = enabled && !editor.read(cx).text().trim().is_empty();
        let send = id.clone();
        let cancel = id.clone();
        let submit = id.clone();
        let dismiss = id.clone();
        foot.child(
            div()
                .flex_1()
                .min_w(style::r(110.))
                .px(style::space::S8)
                .py(style::space::S6)
                .bg(style::well())
                .rounded(style::radius::R6)
                .border_1()
                .border_color(style::edge())
                .key_context("DenialFeedback")
                .on_action(cx.listener(move |this, _: &SendFeedback, window, cx| {
                    this.finish_feedback(&send, true, window, cx);
                }))
                .on_action(cx.listener(move |this, _: &CancelFeedback, window, cx| {
                    this.finish_feedback(&cancel, false, window, cx);
                }))
                .child(editor.clone()),
        )
        .child(
            ui::text_button(format!("cancel-{}", id.provider), "Cancel", true).on_click(
                cx.listener(move |this, _, window, cx| {
                    this.finish_feedback(&dismiss, false, window, cx);
                }),
            ),
        )
        .child(
            ui::button(
                format!("send-feedback-{}", id.provider),
                if plan {
                    "Keep planning"
                } else {
                    "Deny with feedback"
                },
                ui::Tone::Secondary,
                enabled,
            )
            .debug_selector(|| format!("submit-feedback-{}", id.provider))
            .when(enabled, |button| {
                button.on_click(cx.listener(move |this, _, window, cx| {
                    this.finish_feedback(&submit, true, window, cx);
                }))
            }),
        )
    }
}

#[derive(IntoElement)]
pub(super) struct Review {
    plan: Option<(String, Rc<MarkupStyle>)>,
    fields: Vec<(String, String)>,
}

impl Review {
    pub fn new(input: &Value, plan_style: Option<&Rc<MarkupStyle>>) -> Option<Self> {
        let mut plan = None;
        let fields = rows::fields_with(input, |key, value| {
            let label = match (plan_style, key, value) {
                (Some(style), "plan", Value::String(source)) => {
                    if !source.trim().is_empty() {
                        plan = Some((source.clone(), style.clone()));
                    }
                    return None;
                }
                (Some(_), "plan" | "planFilePath", Value::Null) => return None,
                (Some(_), "planFilePath", Value::String(path)) => {
                    if path.trim().is_empty() {
                        return None;
                    }
                    "Plan file"
                }
                _ => key,
            };
            // Keep prose multiline, but distinguish strings that would
            // otherwise look like another JSON value or a missing value.
            let shown = rows::field_value(value, |s| {
                if s.trim().is_empty() || serde_json::from_str::<Value>(s).is_ok() {
                    value.to_string()
                } else {
                    s.to_owned()
                }
            });
            Some((label.to_owned(), shown))
        })?;
        (plan.is_some() || !fields.is_empty()).then_some(Self { plan, fields })
    }
}

impl RenderOnce for Review {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The enclosing review is keyed by the full request id. Selection
        // belongs to this card, independently of the transcript's rows.
        let state = window.use_keyed_state("review-selection", cx, |_, cx| TextSelection::new(cx));
        let color = chasm_ui::theme::Palette::current().selection;
        let mut body = selectable::area(&state, cx)
            .debug_selector(|| "approval-rich".into())
            .flex_none()
            .flex()
            .flex_col()
            .gap(style::space::S10);
        if let Some((source, style)) = self.plan {
            let key = ("plan-document", super::model::rehash(0, &source));
            let doc = window.use_keyed_state(key, cx, |_, _| markup::github::parse_reply(&source));
            body = body.child(chasm_markup_view::render(
                doc.read(cx),
                &style,
                "approval-plan",
                Some(SelectBody {
                    state: state.clone(),
                    body: 0,
                    color,
                    registry: None,
                }),
            ));
        }
        if !self.fields.is_empty() {
            body = body.child(div().debug_selector(|| "approval-fields".into()).child(
                rows::fields_list(
                    &self.fields,
                    &Select {
                        state,
                        color,
                        key: (1, 0),
                        registry: None,
                    },
                ),
            ));
        }
        body
    }
}
