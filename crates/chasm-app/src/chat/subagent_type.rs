//! A kind of subagent the agent defined, as one line of the transcript:
//! agy's `define_subagent` call, which names a type of worker that later
//! `invoke_subagent` calls start by its name. The line says which type
//! and what it is for; opened, what its workers may do and the system
//! prompt they start with.

use chasm_model::ItemBody;
use chasm_protocol::TimelineRow;
use chasm_ui::fade::Hover;
use chasm_ui::selectable::Select;
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*};

use super::ChatView;
use super::model::RowKey;
use super::rows::{DOT, ToolState, Well, ellipsis, plain, toggle, tool_state};
use super::ui;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// agy's tool that defines a subagent type.
const DEFINE_SUBAGENT: &str = "define_subagent";

/// Whether `body` is a call defining a subagent type, which shows as a
/// line of its own rather than a card.
pub(super) fn defines_subagent(body: &ItemBody) -> bool {
    matches!(body, ItemBody::ToolCall { name, .. } if name == DEFINE_SUBAGENT)
}

/// What a defined subagent's line shows.
#[derive(Debug, PartialEq)]
pub(super) struct SubagentType<'a> {
    pub name: &'a str,
    /// What it is for.
    pub description: Option<&'a str>,
    /// The prompt its workers start with.
    pub prompt: Option<&'a str>,
    /// What its workers may do, in words: "Can edit files · No MCP".
    pub access: String,
    pub state: State,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum State {
    Defining,
    Defined,
    /// The call failed, with this output.
    Failed(String),
    Interrupted,
}

impl<'a> SubagentType<'a> {
    /// A `define_subagent` call's line, from its input of `Name`,
    /// `Description`, `SystemPrompt` and the `Enable…Tools` flags.
    pub fn of_call(row: &'a TimelineRow) -> Option<Self> {
        let ItemBody::ToolCall { input, result, .. } = &row.item.body else {
            return None;
        };
        let text = |key| {
            input
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
        };
        let flag = |key| match input.get(key)? {
            serde_json::Value::Bool(b) => Some(*b),
            serde_json::Value::String(s) => s.parse().ok(),
            _ => None,
        };
        let access = [
            ("EnableWriteTools", "Can edit files", "Read-only"),
            ("EnableMCPTools", "Can use MCP", "No MCP"),
            ("EnableSubagentTools", "Can start subagents", "No subagents"),
        ]
        .iter()
        .filter_map(|(key, yes, no)| flag(key).map(|on| if on { *yes } else { *no }))
        .collect::<Vec<_>>()
        .join(DOT);
        let state = match tool_state(row.item.status, result.as_ref()) {
            ToolState::Running => State::Defining,
            ToolState::Done => State::Defined,
            ToolState::Interrupted => State::Interrupted,
            ToolState::Failed => {
                State::Failed(result.as_ref().map_or("", |r| r.preview.trim()).to_owned())
            }
        };
        Some(Self {
            name: text("Name").unwrap_or_default(),
            description: text("Description"),
            prompt: text("SystemPrompt"),
            access,
            state,
        })
    }
}

impl ChatView {
    /// The line of `agent`, opened by and keyed by `key`; its text is the
    /// paragraphs of `select` from its first key on.
    pub(super) fn subagent_type_line(
        &mut self,
        agent: &SubagentType,
        key: &RowKey,
        select: Select,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let failed = matches!(agent.state, State::Failed(_));
        let opens = agent.description.is_some()
            || agent.prompt.is_some()
            || !agent.access.is_empty()
            || matches!(&agent.state, State::Failed(e) if !e.is_empty());
        let is_open = opens && self.model.is_open(key);
        let glyph = match &agent.state {
            State::Defining => ui::spinner(style::icon::I10, style::working()),
            State::Defined => icon(Icon::Agent, style::icon::I13)
                .text_color(style::faint())
                .into_any_element(),
            State::Failed(_) => icon(Icon::X, style::icon::I12)
                .text_color(style::fail())
                .into_any_element(),
            State::Interrupted => icon(Icon::Square, style::icon::I12)
                .text_color(style::wait())
                .into_any_element(),
        };
        let verb = match agent.state {
            State::Defining => "Defining subagent",
            State::Defined => "Defined subagent",
            State::Failed(_) => "Couldn't define subagent",
            State::Interrupted => "Didn't finish defining subagent",
        };
        // The description reads as the line's gist, until it opens to
        // show it whole.
        let gist = agent.description.filter(|_| !is_open).map(|d| {
            ellipsis(d.lines().next().unwrap_or_default().to_owned())
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
        });
        let group = SharedString::from(format!("subagent-type-{key:?}"));
        let header = div()
            .id("subagent-type")
            .debug_selector(|| "subagent-type".to_owned())
            .group(group.clone())
            .child(Hover::probe(group.clone()))
            .flex()
            .items_center()
            .gap_2()
            .min_h(style::height::H24)
            .pl(style::space::S2)
            .max_w_full()
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .when(opens, |d| {
                d.cursor_pointer()
                    .hover(|s| s.text_color(style::text()))
                    .on_click(cx.listener(toggle(key)))
            })
            .child(glyph)
            .child(div().flex_none().whitespace_nowrap().child(verb))
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if failed {
                        style::text()
                    } else {
                        style::strong()
                    })
                    .child(SharedString::from(agent.name.to_owned())),
            )
            .children(gist)
            .when(opens, |d| {
                d.child(
                    div()
                        .flex_none()
                        .when(!is_open, |d| Hover::revealed(d, &group))
                        .child(ui::chevron(is_open, style::icon::I12)),
                )
            });
        let mut line = div().flex().flex_col().w_full().child(header);
        if is_open {
            line = line.child(self.subagent_type_panel(agent, key, select, cx));
        }
        line.into_any_element()
    }

    /// What an open line shows: the error its call failed with, or the
    /// type's description, what its workers may do and their prompt.
    fn subagent_type_panel(
        &mut self,
        agent: &SubagentType,
        key: &RowKey,
        select: Select,
        cx: &mut Context<Self>,
    ) -> Div {
        let at = |n: usize| Select {
            key: (select.key.0, select.key.1 + n),
            ..select.clone()
        };
        let panel = div()
            .flex()
            .flex_col()
            .gap(style::space::S6)
            .mt(style::space::S4)
            .ml(style::space::S7)
            .pl(style::space::S14)
            .py(style::space::S2)
            .border_l_1()
            .border_color(style::border());
        if let State::Failed(error) = &agent.state {
            return panel.child(
                div()
                    .ty(style::ty::CAPTION.code())
                    .text_color(style::fail())
                    .child(plain(error.clone()).selectable(Some(at(0)))),
            );
        }
        let description = agent.description.map(|d| {
            div()
                .ty(style::ty::LABEL)
                .text_color(style::text2())
                .child(plain(d.to_owned()).selectable(Some(at(0))))
        });
        let access = (!agent.access.is_empty()).then(|| {
            div()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(plain(agent.access.clone()).selectable(Some(at(1))))
        });
        let prompt = agent.prompt.map(|prompt| {
            let well = div()
                .bg(style::well())
                .pt(style::space::S8)
                .pb(style::space::S9)
                .pl(style::space::S10)
                .pr(style::space::S12)
                .ty(style::ty::CAPTION.code())
                .text_color(style::muted())
                .child(plain(prompt.to_owned()).selectable(Some(at(2))));
            div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(style::border())
                .rounded(style::radius::R8)
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(style::height::H26)
                        .px(style::space::S10)
                        .border_b_1()
                        .border_color(style::border())
                        .ty(style::ty::CAPTION)
                        .text_color(style::muted())
                        .child(icon(Icon::Doc, style::icon::I12).text_color(style::faint()))
                        .child("System prompt"),
                )
                .child(self.capped(key, Well::SystemPrompt, well, false, cx))
        });
        panel
            .children(description)
            .children(access)
            .children(prompt)
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{Item, ItemId, ItemStatus, ScopeId, ToolKind, ToolOutcome, ToolResult};
    use chasm_protocol::{ItemRev, TimelinePos};

    use super::*;

    fn call(input: serde_json::Value, result: Option<ToolResult>) -> TimelineRow {
        TimelineRow {
            pos: TimelinePos(1),
            rev: ItemRev { epoch: 1, n: 1 },
            item: Item {
                id: ItemId::user("c"),
                scope: ScopeId::Main {},
                parent: None,
                turn: None,
                status: ItemStatus::Complete,
                at_ms: 0,
                body: ItemBody::ToolCall {
                    tool: ToolKind::Other,
                    name: DEFINE_SUBAGENT.into(),
                    input,
                    result,
                    ended_ms: None,
                    live_tail: None,
                },
            },
            text_total: None,
        }
    }

    fn done(outcome: ToolOutcome, preview: &str) -> Option<ToolResult> {
        Some(ToolResult {
            outcome,
            preview: preview.into(),
            full: None,
            exit_code: None,
            patch: Vec::new(),
            images: Vec::new(),
        })
    }

    /// A defined type reads as its name and description, with its tool
    /// flags in words rather than as booleans.
    #[test]
    fn a_defined_type_says_what_its_workers_may_do() {
        let input = serde_json::json!({
            "Name": "proto-worker",
            "Description": "Focused prototype worker.",
            "SystemPrompt": "You are a focused frontend engineer.\n\nRules:",
            "EnableWriteTools": true,
            "EnableMCPTools": false,
            "EnableSubagentTools": false,
        });
        let row = call(input, done(ToolOutcome::Success, ""));
        let agent = SubagentType::of_call(&row).unwrap();
        assert!(defines_subagent(&row.item.body));
        assert_eq!(agent.name, "proto-worker");
        assert_eq!(agent.description, Some("Focused prototype worker."));
        assert_eq!(
            agent.prompt,
            Some("You are a focused frontend engineer.\n\nRules:")
        );
        assert_eq!(agent.access, "Can edit files · No MCP · No subagents");
        assert_eq!(agent.state, State::Defined);

        // Flags it leaves out go unsaid; a running call is defining.
        let mut row = call(
            serde_json::json!({"Name": "r", "EnableWriteTools": "false"}),
            None,
        );
        row.item.status = ItemStatus::Streaming;
        let agent = SubagentType::of_call(&row).unwrap();
        assert_eq!(agent.access, "Read-only");
        assert_eq!(agent.description, None);
        assert_eq!(agent.state, State::Defining);

        let failed = call(
            serde_json::json!({"Name": "r"}),
            done(ToolOutcome::Error, " name taken\n"),
        );
        assert_eq!(
            SubagentType::of_call(&failed).unwrap().state,
            State::Failed("name taken".into())
        );
    }
}
