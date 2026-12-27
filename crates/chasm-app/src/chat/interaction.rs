//! Private prompt state lives only in the active chat. No composer drafts,
//! action receipts or replayable answer commands.
use super::{
    ChatView, Mode,
    approval::Review,
    ui::{self, Tone},
};
use crate::{
    icons::Icon,
    style::{self, Typed as _},
};
use chasm_editor::Editor;
use chasm_model::{Request, RequestId};
use chasm_protocol::{
    FetchBody, FetchId, FetchReq,
    interaction::{Decision, Field, Kind, Prompt},
};
use chasm_ui::tip::Beside as _;
use gpui::{App, Context, Div, Entity, Focusable, MouseButton, Window, div, prelude::*};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Card {
    pending: Option<FetchId>,
    prompt: Option<Box<Prompt>>,
    failed: bool,
    settled: bool,
    inputs: Vec<Input>,
}

enum Input {
    Text(Entity<Editor>),
    Pick(Option<Value>),
}

impl Input {
    fn new(field: &Field, cx: &mut Context<ChatView>) -> Self {
        let default = field.schema.get("default");
        if !field.options.is_empty() {
            return Self::Pick(default.cloned());
        }
        let text = match default {
            None => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
        };
        Self::Text(super::approval::card_editor(&text, cx))
    }

    fn value(&self, field: &Field, cx: &gpui::App) -> Option<Value> {
        match self {
            Self::Text(editor) => {
                let text = editor.read(cx).text();
                if text.is_empty() && !(field.required && field.schema["type"] == "string") {
                    return None;
                }
                if field.schema["type"] == "string" {
                    Some(Value::String(text.into()))
                } else {
                    Some(serde_json::from_str(text).unwrap_or(Value::Null))
                }
            }
            Self::Pick(None) if field.required && field.schema["type"] == "array" => {
                Some(Value::Array(Vec::new()))
            }
            Self::Pick(v) => v.clone(),
        }
    }

    fn control(
        &self,
        request: &RequestId,
        index: usize,
        field: &Field,
        enabled: bool,
        cx: &Context<ChatView>,
    ) -> Div {
        let mut row = div().flex().flex_col().gap(style::space::S6).flex_none();
        let kind = field.schema["format"]
            .as_str()
            .or_else(|| field.schema["type"].as_str())
            .unwrap_or_default();
        let mut label = field.title.clone();
        if !field.title.eq_ignore_ascii_case(&field.key) {
            label.push_str(&format!(" ({})", field.key));
        }
        let optional = if field.required { "" } else { " · optional" };
        match kind {
            "array" => label.push_str(" · select any that apply"),
            "boolean" | "string" => {}
            _ => label.push_str(&format!(" · {kind}")),
        }
        for (key, description) in [
            ("minLength", "min characters"),
            ("maxLength", "max characters"),
            ("minimum", "minimum"),
            ("maximum", "maximum"),
            ("minItems", "min choices"),
            ("maxItems", "max choices"),
        ] {
            if let Some(bound) = field.schema.get(key).filter(|v| v.is_number()) {
                label.push_str(&format!(" · {description} {bound}"));
            }
        }
        row = row.child(format!("{label}{optional}"));
        if !field.description.is_empty() {
            row = row.child(
                div()
                    .ty(style::ty::LABEL)
                    .text_color(style::faint())
                    .child(field.description.clone()),
            );
        }
        match self {
            Self::Text(editor) => {
                let focus = editor.focus_handle(cx);
                row = row.child(
                    div()
                        .debug_selector(|| format!("private-input-{index}"))
                        .cursor_text()
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            window.focus(&focus, cx);
                        })
                        .px(style::space::S8)
                        .py(style::space::S6)
                        .bg(style::well())
                        .rounded(style::radius::R6)
                        .border_1()
                        .border_color(style::edge())
                        .child(editor.clone()),
                )
            }
            Self::Pick(value) => {
                let multi = field.schema["type"] == "array";
                let mut options = ui::card_options(style::ask());
                for (n, (choice, label)) in field.options.iter().enumerate() {
                    let selected = value.as_ref().is_some_and(|v| {
                        v == choice || v.as_array().is_some_and(|a| a.contains(choice))
                    });
                    let id = gpui::SharedString::from(format!("{}-{index}-{n}", request.provider));
                    let choice = choice.clone();
                    let request = request.clone();
                    let display = if let Some(s) =
                        choice.as_str().filter(|s| !s.eq_ignore_ascii_case(label))
                    {
                        format!("{label} ({s})")
                    } else {
                        label.clone()
                    };
                    options = options.child(
                        ui::option_row(id.clone(), &id, enabled)
                            .child(if selected {
                                "✓"
                            } else if multi {
                                "□"
                            } else {
                                "○"
                            })
                            .child(display)
                            .when(enabled, |b| {
                                b.on_click(cx.listener(move |chat, _, _, cx| {
                                    if let Some(input) = chat
                                        .interactions
                                        .get_mut(&request)
                                        .and_then(|card| card.inputs.get_mut(index))
                                    {
                                        input.toggle(&choice, multi);
                                        cx.notify();
                                    }
                                }))
                            }),
                    );
                }
                row = row.child(options);
            }
        }
        if self.value(field, cx).is_some_and(|v| {
            v != "" && !v.as_array().is_some_and(Vec::is_empty) && !field.valid(&v)
        }) {
            row = row.child(
                div()
                    .ty(style::ty::LABEL)
                    .text_color(style::wait())
                    .debug_selector(|| format!("invalid-input-{index}"))
                    .child(format!("Check the {kind} value and its limits.")),
            );
        }
        row
    }

    fn toggle(&mut self, choice: &Value, multi: bool) {
        let Self::Pick(pick) = self else {
            return;
        };
        if multi {
            let mut selected = pick
                .take()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            if selected.contains(choice) {
                selected.retain(|v| v != choice);
            } else {
                selected.push(choice.clone());
            }
            *pick = (!selected.is_empty()).then_some(Value::Array(selected));
        } else {
            *pick = (pick.as_ref() != Some(choice)).then(|| choice.clone());
        }
    }
}

impl ChatView {
    pub(crate) fn interaction_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.secret_focused(window,cx) || self.interactions.values().flat_map(|card| &card.inputs).any(|input| {
            matches!(input, Input::Text(editor) if editor.focus_handle(cx).contains_focused(window, cx))
        })
    }

    pub(super) fn sync_interactions(&mut self, cx: &mut Context<Self>) {
        self.sync_secret(cx);
        let open: Vec<_> = self
            .live_ref(cx)
            .filter(|_| self.mode == Mode::Active)
            .into_iter()
            .flat_map(|live| &live.state.open_requests)
            .filter(|r| matches!(r.req, Request::Interactive {}))
            .map(|r| r.id.clone())
            .collect();
        self.interactions.retain(|id, _| open.contains(id));
        for id in open {
            if !self.interactions.contains_key(&id) {
                self.interactions.insert(id.clone(), Card::default());
                self.respond(id, Decision::Inspect, cx);
            }
        }
    }

    fn respond(&mut self, request: RequestId, decision: Decision, cx: &mut Context<Self>) {
        let Some(card) = self.interactions.get_mut(&request) else {
            return;
        };
        if card.pending.is_some() || card.settled {
            return;
        }
        card.failed = false;
        let opening = matches!(decision, Decision::Open);
        let req = FetchReq::Interaction {
            session: self.session,
            request: request.clone(),
            decision,
        };
        let me = cx.weak_entity();
        card.pending = Some(self.hub.update(cx, |hub, _| {
            hub.fetch_then(req, me, move |chat, id, body, cx| {
                let Some(card) = chat.interactions.get_mut(&request) else {
                    return;
                };
                if card.pending != Some(id) || chat.mode != Mode::Active {
                    return;
                }
                card.pending = None;
                match body {
                    Ok(FetchBody::Interaction {
                        prompt: Some(prompt),
                        ..
                    }) => {
                        if let Kind::Form(fields) = &prompt.kind {
                            card.inputs = fields.iter().map(|f| Input::new(f, cx)).collect();
                        }
                        card.prompt = Some(prompt);
                    }
                    Ok(FetchBody::Interaction {
                        browser: Some(url),
                        prompt: None,
                    }) if opening => {
                        if super::mcp::url_handoff(&url, cx) {
                            chat.respond(request, Decision::Opened(url), cx);
                        } else {
                            card.failed = true;
                        }
                    }
                    Ok(FetchBody::Interaction {
                        prompt: None,
                        browser: None,
                    }) => {
                        card.settled = true;
                        card.prompt = None;
                        card.inputs.clear();
                    }
                    _ => card.failed = true,
                }
                cx.notify();
            })
        }));
        cx.notify();
    }

    pub(super) fn interaction_card(
        &self,
        card: Div,
        id: &RequestId,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let state = self.interactions.get(id);
        let enabled = enabled && state.is_some_and(|s| s.pending.is_none() && !s.settled);
        let failed = state.is_some_and(|s| s.failed);
        let button = |label: &str, tone: Tone, decision: Decision| {
            let request = id.clone();
            ui::button(
                format!("{}-{label}", id.provider),
                label.to_owned(),
                tone,
                enabled,
            )
            .debug_selector(|| format!("private-{label}"))
            .when(enabled, |b| {
                b.on_click(cx.listener(move |chat, _, _, cx| {
                    chat.respond(request.clone(), decision.clone(), cx)
                }))
            })
        };
        let mut footer = ui::card_foot(true);
        if self.mode != Mode::Active {
            return card.child(footer.child("Open this chat to answer the private request."));
        }
        if failed {
            footer = footer.child("Request unavailable. Try again.");
        }
        let Some(prompt) = state.and_then(|s| s.prompt.as_ref()) else {
            if failed {
                footer = footer.child(button("Retry", Tone::Secondary, Decision::Inspect));
            } else {
                footer = footer.child(if state.is_some_and(|s| s.settled) {
                    "Answered"
                } else {
                    "Loading private request…"
                });
            }
            return card.child(footer.debug_selector(|| "private-loading".into()));
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(style::space::S8)
            .px(style::space::S14)
            .pb(style::space::S10);
        if !prompt.message.is_empty() {
            body = body.child(prompt.message.clone());
        }
        if let Some(review) = Review::new(&prompt.detail, None) {
            body = body.child(div().id(id.provider.clone()).child(review));
        }
        match &prompt.kind {
            Kind::Form(fields) => {
                let inputs = &state.expect("rendered prompt").inputs;
                let mut content = serde_json::Map::new();
                for (index, (field, input)) in fields.iter().zip(inputs).enumerate() {
                    body = body.child(input.control(id, index, field, enabled, cx));
                    if let Some(value) = input.value(field, cx) {
                        content.insert(field.key.clone(), value);
                    }
                }
                let content = Value::Object(content);
                let label = if fields.is_empty() {
                    "Accept"
                } else {
                    "Submit"
                };
                let submit = if chasm_protocol::interaction::valid(fields, &content) {
                    button(label, Tone::Primary, Decision::Submit(content))
                } else {
                    ui::button(
                        format!("{}-submit", id.provider),
                        label,
                        Tone::Primary,
                        false,
                    )
                };
                footer = footer
                    .child(submit)
                    .child(button("Decline", Tone::Secondary, Decision::Decline))
                    .child(button("Cancel", Tone::Secondary, Decision::Cancel));
            }
            Kind::Browser => {
                footer = footer
                    .child(button("Open in browser", Tone::Primary, Decision::Open))
                    .child(button("Decline", Tone::Secondary, Decision::Decline))
                    .child(button("Cancel", Tone::Secondary, Decision::Cancel));
            }
            Kind::Tool => {
                footer = footer
                    .child(button("Allow once", Tone::Primary, Decision::Allow))
                    .child(button("Deny", Tone::Secondary, Decision::Decline))
            }
            Kind::Permissions => {
                footer = footer
                    .child(button(
                        "Allow for this turn",
                        Tone::Primary,
                        Decision::Allow,
                    ))
                    .child(
                        button(
                            chasm_model::ALLOW_FOR_SESSION,
                            Tone::Secondary,
                            Decision::AllowSession,
                        )
                        .tooltip_beside(|_, cx| {
                            let until = chasm_model::UNTIL_CODEX_RESTARTS;
                            crate::tooltip::text(format!("These permissions, {until}"), cx)
                        }),
                    )
                    .child(button("Deny", Tone::Secondary, Decision::Decline))
            }
            Kind::Dialog(options) => {
                for (result, label) in options {
                    footer = footer.child(button(
                        label,
                        Tone::Secondary,
                        Decision::Choose(result.clone()),
                    ));
                }
                footer = footer.child(button("Cancel", Tone::Secondary, Decision::Cancel));
            }
            Kind::Invalid => {
                footer = footer.child(button("Cancel", Tone::Secondary, Decision::Cancel))
            }
        }
        card.child(
            ui::card_head(Icon::StatusApproval, style::wait())
                .child(ui::card_title().child(prompt.title.clone())),
        )
        .child(body)
        .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{
        find,
        tests::{ask_id, asked, running_live},
    };
    use serde_json::json;

    fn show(
        cx: &mut gpui::TestAppContext,
        prompt: Prompt,
    ) -> (Entity<ChatView>, &mut gpui::VisualTestContext) {
        let mut live = running_live();
        live.draft.text = "follow up".into();
        live.state.open_requests.push(chasm_model::OpenRequest {
            id: ask_id(),
            req: Request::Interactive {},
            opened_ms: 0,
        });
        let (chat, cx) = asked(cx, live);
        let (hub, id) = chat.update(cx, |chat, _| {
            (
                chat.hub.clone(),
                chat.interactions[&ask_id()].pending.unwrap(),
            )
        });
        hub.update(cx, |hub, cx| {
            hub.answer(
                id,
                Ok(FetchBody::Interaction {
                    prompt: Some(Box::new(prompt)),
                    browser: None,
                }),
                cx,
            )
        });
        find::tests::frames(cx);
        (chat, cx)
    }

    #[gpui::test]
    fn required_empty_fields_are_values(cx: &mut gpui::TestAppContext) {
        let fields=chasm_protocol::interaction::fields(&json!({"type":"object","properties":{"name":{"type":"string","default":""},"tags":{"type":"array","items":{"enum":["a"]}}},"required":["name","tags"]})).unwrap();
        let (chat, cx) = show(
            cx,
            Prompt {
                title: "Request".into(),
                message: "".into(),
                kind: Kind::Form(fields.clone()),
                detail: Value::Null,
            },
        );
        chat.read_with(cx, |chat, cx| {
            let inputs = &chat.interactions[&ask_id()].inputs;
            assert_eq!(inputs[0].value(&fields[0], cx), Some(json!("")));
            assert_eq!(inputs[1].value(&fields[1], cx), Some(json!([])));
        });
    }

    #[gpui::test]
    fn suspended_chat_never_claims_to_load_private_data(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = show(
            cx,
            Prompt {
                title: "Request".into(),
                message: "".into(),
                kind: Kind::Permissions,
                detail: Value::Null,
            },
        );
        chat.update(cx, |chat, cx| chat.set_mode(Mode::Suspended, cx));
        find::tests::frames(cx);
        assert!(cx.debug_bounds("private-loading").is_none());
    }

    #[gpui::test]
    fn reconnect_inspects_again_without_resubmitting(cx: &mut gpui::TestAppContext) {
        use chasm_client::{ConnState, Event};
        let (chat, cx) = show(
            cx,
            Prompt {
                title: "Request".into(),
                message: "".into(),
                kind: Kind::Permissions,
                detail: Value::Null,
            },
        );
        let hub = chat.read_with(cx, |chat, _| chat.hub.clone());
        hub.update(cx, |hub, cx| {
            hub.apply_events(vec![Event::State(ConnState::Disconnected)], cx)
        });
        find::tests::frames(cx);
        hub.update(cx, |hub, cx| {
            hub.apply_events(vec![Event::DaemonReady, Event::State(ConnState::Ready)], cx)
        });
        find::tests::frames(cx);
        chat.read_with(cx, |chat, cx| {
            if chat.live_ref(cx).is_none() {
                panic!("missing live")
            };
            assert!(
                chat.interactions
                    .get(&ask_id())
                    .is_some_and(|s| s.pending.is_some())
            );
        });
    }

    #[gpui::test]
    fn form_input_stays_out_of_the_draft_and_requires_submit(cx: &mut gpui::TestAppContext) {
        use crate::chat::tests::{sent, text};
        let fields = chasm_protocol::interaction::fields(&json!({
            "type":"object","properties":{"name":{"type":"string","minLength":3},"priority":{"type":"integer","default":2}},"required":["name","priority"]
        })).unwrap();
        let (chat, cx) = show(
            cx,
            Prompt {
                title: "Request".into(),
                message: "Name".into(),
                kind: Kind::Form(fields),
                detail: Value::Null,
            },
        );
        let hub = chat.read_with(cx, |chat, _| chat.hub.clone());
        assert!(cx.debug_bounds("invalid-input-0").is_none());
        let at = cx.debug_bounds("private-input-0").unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        find::tests::frames(cx);
        cx.update(|window, cx| assert!(chat.read(cx).interaction_field_focused(window, cx)));
        let submitted = |cx: &mut gpui::VisualTestContext| {
            hub.read_with(cx, |hub, _| {
                hub.asked().iter().find_map(|(_, req)| match req {
                    FetchReq::Interaction {
                        decision: Decision::Submit(v),
                        ..
                    } => Some(v.clone()),
                    _ => None,
                })
            })
        };
        cx.simulate_input("ab");
        find::tests::frames(cx);
        assert!(cx.debug_bounds("private-Submit").is_none());
        cx.simulate_input("c");
        find::tests::frames(cx);
        assert!(submitted(cx).is_none());
        let at = cx.debug_bounds("private-Submit").unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        find::tests::frames(cx);
        assert_eq!(submitted(cx), Some(json!({"name":"abc","priority":2})));
        assert_eq!(text(&chat, cx), "follow up");
        assert_eq!(sent(cx), 0);
    }

    #[gpui::test]
    fn browser_acceptance_requires_a_click_and_handoff(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = show(
            cx,
            Prompt {
                title: "Sign in".into(),
                message: "https://example.invalid".into(),
                kind: Kind::Browser,
                detail: Value::Null,
            },
        );
        let hub = chat.read_with(cx, |chat, _| chat.hub.clone());
        let decisions = |cx: &mut gpui::VisualTestContext| {
            hub.read_with(cx, |hub, _| {
                hub.asked()
                    .iter()
                    .filter_map(|(_, req)| match req {
                        FetchReq::Interaction { decision, .. } => Some(decision.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(decisions(cx), [Decision::Inspect]);
        let at = cx.debug_bounds("private-Open in browser").unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        find::tests::frames(cx);
        assert_eq!(decisions(cx), [Decision::Inspect, Decision::Open]);
        let id = chat.read_with(cx, |chat, _| chat.interactions[&ask_id()].pending.unwrap());
        let url = chasm_protocol::BrowserAuth::try_from(
            "https://example.invalid/login?state=fixture".to_owned(),
        )
        .unwrap();
        hub.update(cx, |hub, cx| {
            hub.answer(
                id,
                Ok(FetchBody::Interaction {
                    prompt: None,
                    browser: Some(url.clone()),
                }),
                cx,
            )
        });
        find::tests::frames(cx);
        assert_eq!(
            decisions(cx),
            [Decision::Inspect, Decision::Open, Decision::Opened(url)]
        );
    }

    #[gpui::test]
    fn permission_requires_explicit_click_and_cannot_be_submitted_twice(
        cx: &mut gpui::TestAppContext,
    ) {
        let (chat, cx) = show(
            cx,
            Prompt {
                title: "Allow additional permissions?".into(),
                message: "Check the repository".into(),
                kind: Kind::Permissions,
                detail: json!({"Permissions":{"network":{"enabled":true}}}),
            },
        );
        let hub = chat.read_with(cx, |chat, _| chat.hub.clone());
        assert!(cx.debug_bounds("private-Allow for this turn").is_some());
        let grants = |cx: &mut gpui::VisualTestContext| {
            hub.read_with(cx, |hub, _| {
                hub.asked()
                    .iter()
                    .filter(|(_, r)| {
                        matches!(
                            r,
                            FetchReq::Interaction {
                                decision: Decision::AllowSession,
                                ..
                            }
                        )
                    })
                    .count()
            })
        };
        assert_eq!(grants(cx), 0);
        let at = cx
            .debug_bounds("private-Allow for session")
            .unwrap()
            .center();
        for _ in 0..2 {
            cx.simulate_click(at, gpui::Modifiers::none());
            find::tests::frames(cx);
        }
        assert_eq!(grants(cx), 1);
    }
}
