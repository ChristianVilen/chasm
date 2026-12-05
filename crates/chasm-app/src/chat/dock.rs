//! Below the transcript: what the session's `Live` topic says is waiting
//! on the user or running now. Display only.

use chasm_client::View;
use chasm_model::{LiveState, OpenRequest, Request, TaskKind, TaskStatus, TurnState};
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*, px, relative};

use super::ChatView;
use crate::style;

/// Lines of an approval's command shown.
const COMMAND_LINES: usize = 8;

impl ChatView {
    pub(super) fn dock(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let hub = self.hub.read(cx);
        let (View::Live(Some(live)), _) = hub.view(&self.live.lease)? else {
            return None;
        };
        let state = &live.state;
        let cards: Vec<AnyElement> = state.open_requests.iter().map(request_card).collect();
        let tasks = running_tasks(state);
        let working = working_line(state);
        if cards.is_empty() && tasks.is_none() && working.is_none() {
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
                .pb(px(14.))
                .child(
                    div()
                        .w_full()
                        .max_w(px(800.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .children(working)
                        .children(tasks)
                        .children(cards),
                )
                .into_any_element(),
        )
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
            .text_size(px(12.5))
            .text_color(style::muted())
            .child(div().size(px(7.)).rounded_full().bg(style::run()))
            .child("Working…")
            .into_any_element(),
    )
}

/// Tasks other than subagents still running: background commands, and
/// commands in the foreground, which `Live` doesn't tell apart.
fn running_tasks(state: &LiveState) -> Option<AnyElement> {
    let running: Vec<_> = state
        .tasks
        .iter()
        .filter(|t| t.status == TaskStatus::Running && t.kind != TaskKind::Subagent)
        .collect();
    if running.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .border_1()
            .border_color(style::border())
            .rounded(px(8.))
            .bg(style::panel())
            .overflow_hidden()
            .children(running.into_iter().enumerate().map(|(i, task)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .px(px(10.))
                    .when(i > 0, |d| d.border_t_1().border_color(style::border()))
                    .text_size(px(12.))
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
                            .font_family(style::MONO)
                            .text_size(px(11.5))
                            .text_color(style::soft())
                            .child(SharedString::from(task.description.clone())),
                    )
            }))
            .into_any_element(),
    )
}

fn request_card(open: &OpenRequest) -> AnyElement {
    let card = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(12.))
        .border_1()
        .border_color(style::alpha(style::wait(), 0.45))
        .bg(style::alpha(style::wait(), 0.06))
        .rounded(px(10.))
        .text_size(px(13.))
        .text_color(style::text());
    match &open.req {
        Request::Approval { tool, input, .. } => {
            let (verb, body) = approval_text(tool, input);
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
            .child(hint(
                "Waiting for an answer from the terminal or another client.",
            ))
            .into_any_element()
        }
        Request::Question { questions } => card
            .children(questions.iter().map(|q| {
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
                                    .text_size(px(11.))
                                    .text_color(style::wait())
                                    .child(SharedString::from(h))
                            }))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(SharedString::from(q.question.clone())),
                            ),
                    )
                    .children(q.options.iter().map(|o| {
                        div()
                            .flex()
                            .flex_col()
                            .px(px(10.))
                            .py(px(6.))
                            .border_1()
                            .border_color(style::border())
                            .rounded(px(6.))
                            .bg(style::panel())
                            .child(
                                div()
                                    .text_color(style::strong())
                                    .child(SharedString::from(o.label.clone())),
                            )
                            .children(o.description.clone().map(|d| {
                                div()
                                    .text_size(px(12.))
                                    .text_color(style::muted())
                                    .child(SharedString::from(d))
                            }))
                    }))
                    .children(q.multi_select.then(|| hint("Several may be chosen.")))
            }))
            .child(hint(
                "Waiting for an answer from the terminal or another client.",
            ))
            .into_any_element(),
        Request::Unsupported { subtype, .. } => card
            .child(format!(
                "The agent asked something Chasm can't show ({subtype})."
            ))
            .into_any_element(),
    }
}

/// What the approval asks, after the tool name, and the input to show.
fn approval_text(tool: &str, input: &serde_json::Value) -> (String, Option<String>) {
    let field = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    match tool {
        "Bash" => (
            "to run this command?".into(),
            field("command").map(|c| format!("$ {}", head(&c))),
        ),
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => {
            ("to change this file?".into(), field("file_path"))
        }
        "WebFetch" => ("to fetch this page?".into(), field("url")),
        _ => (
            "to run?".into(),
            match input {
                serde_json::Value::Object(m) if m.is_empty() => None,
                _ => Some(head(
                    &serde_json::to_string_pretty(input).unwrap_or_default(),
                )),
            },
        ),
    }
}

fn head(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() > COMMAND_LINES {
        format!("{}\n…", lines[..COMMAND_LINES].join("\n"))
    } else {
        text.to_owned()
    }
}

fn code(text: String) -> Div {
    div()
        .px(px(4.))
        .rounded(px(4.))
        .bg(style::panel2())
        .font_family(style::MONO)
        .text_size(px(12.))
        .text_color(style::strong())
        .child(SharedString::from(text))
}

fn well(text: String) -> Div {
    div()
        .px(px(10.))
        .py(px(8.))
        .rounded(px(6.))
        .bg(style::well())
        .border_1()
        .border_color(style::border())
        .font_family(style::MONO)
        .text_size(px(11.5))
        .line_height(relative(1.55))
        .text_color(style::soft())
        .child(SharedString::from(text))
}

fn hint(text: &'static str) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(style::faint())
        .child(text)
}
