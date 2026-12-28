//! A skill the agent loaded, as one line of the transcript (`.sk`): a
//! skill call, which breaks the run of tool calls around it, or the skill
//! a typed prompt started, under the prompt. Opened, it says what the
//! skill is, what it was given and what the agent received with it.

use chasm_model::{ItemBody, ScopeId};
use chasm_protocol::TimelineRow;
use chasm_ui::fade::Hover;
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, Stateful, div, prelude::*};

use super::ChatView;
use super::model::RowKey;
use super::rows::{ToolState, Well, ellipsis, plain, toggle};
use super::ui;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use chasm_ui::selectable::Select;

/// What a skill line shows.
pub(super) struct Skill<'a> {
    /// The skill's name, as the agent knows it.
    pub name: &'a str,
    /// What it was given, if anything.
    pub args: Option<&'a str>,
    pub state: State,
    /// The item holding the instructions the agent received, if known.
    pub instructions: Option<&'a TimelineRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum State {
    /// The user is asked whether it may run.
    Waiting,
    /// The call runs.
    Loading,
    /// The agent called it.
    Used,
    /// The user typed it.
    Typed,
    /// The call failed, with this error.
    Failed(String),
    Interrupted,
}

impl<'a> Skill<'a> {
    /// A skill call (`ToolKind::Skill`) and its instructions.
    pub fn of_call(
        row: &'a TimelineRow,
        instructions: Option<&'a TimelineRow>,
        state: ToolState,
    ) -> Option<Self> {
        let ItemBody::ToolCall { input, result, .. } = &row.item.body else {
            return None;
        };
        let field = |key| input.get(key).and_then(|v| v.as_str());
        let state = match state {
            ToolState::Waiting | ToolState::Queued => State::Waiting,
            ToolState::Running => State::Loading,
            ToolState::Done => State::Used,
            ToolState::Interrupted => State::Interrupted,
            ToolState::Failed => {
                State::Failed(error(result.as_ref().map_or("", |r| r.preview.as_str())))
            }
        };
        Some(Self {
            name: field("skill").unwrap_or_default(),
            args: field("args").map(str::trim).filter(|a| !a.is_empty()),
            state,
            instructions,
        })
    }
}

/// A failed call's error without the tags Claude wraps it in.
fn error(output: &str) -> String {
    let output = output.trim();
    let output = output.strip_prefix("<tool_use_error>").unwrap_or(output);
    let output = output.strip_suffix("</tool_use_error>").unwrap_or(output);
    output.trim().to_owned()
}

/// Why a skill couldn't be used, in a few words: what Claude's error
/// says, or its first line.
fn reason(error: &str) -> String {
    if error.contains("disable-model-invocation") {
        "only you can start it".to_owned()
    } else if error.starts_with("Unknown skill") {
        "no such skill".to_owned()
    } else {
        error.lines().next().unwrap_or_default().to_owned()
    }
}

/// The head of a call's line that opens below it, as a skill's or a
/// subagent type's.
pub(super) struct LineHead<'a> {
    pub id: &'static str,
    /// The hover group of its chevron.
    pub group: SharedString,
    /// The row that opens it, and whether it is open; `None` if there is
    /// nothing to open.
    pub opens: Option<(&'a RowKey, bool)>,
    pub ty: style::ty::Type,
    pub glyph: AnyElement,
    /// What was done, before what it was done to.
    pub verb: &'static str,
    pub name: &'a str,
    pub failed: bool,
    pub tail: Option<AnyElement>,
}

impl LineHead<'_> {
    pub(super) fn render(self, cx: &mut Context<ChatView>) -> Stateful<Div> {
        let group = self.group;
        div()
            .id(self.id)
            .group(group.clone())
            .child(Hover::probe(group.clone()))
            .flex()
            .items_center()
            .gap_2()
            .min_h(style::height::H24)
            .pl(style::space::S2)
            .max_w_full()
            .ty(self.ty)
            .text_color(style::muted())
            .when_some(self.opens, |d, (key, _)| {
                d.cursor_pointer()
                    .hover(|s| s.text_color(style::text()))
                    .on_click(cx.listener(toggle(key)))
            })
            .child(self.glyph)
            .child(div().flex_none().whitespace_nowrap().child(self.verb))
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(match self.failed {
                        true => style::text(),
                        false => style::strong(),
                    })
                    .child(SharedString::from(self.name.to_owned())),
            )
            .children(self.tail)
            .when_some(self.opens, |d, (_, open)| {
                d.child(
                    div()
                        .flex_none()
                        .when(!open, |d| Hover::revealed(d, &group))
                        .child(ui::chevron(open, style::icon::I12)),
                )
            })
    }
}

/// What an open line shows is in this.
pub(super) fn line_panel() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(style::space::S6)
        .mt(style::space::S4)
        .ml(style::space::S7)
        .pl(style::space::S14)
        .py(style::space::S2)
        .border_l_1()
        .border_color(style::border())
}

/// The error that a line's call failed with.
pub(super) fn line_error(error: &str, select: Select) -> Div {
    div()
        .ty(style::ty::CAPTION.code())
        .text_color(style::fail())
        .child(plain(error.to_owned()).selectable(Some(select)))
}

impl ChatView {
    /// The line of `skill`, opened by `open`. Its instructions' well is
    /// keyed by the row it is drawn in, `row`; its text is the paragraphs
    /// of `select` from its first key on.
    pub(super) fn skill_line(
        &mut self,
        skill: &Skill,
        open: &RowKey,
        row: &RowKey,
        select: Select,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let typed = skill.state == State::Typed;
        let description = self.skill_description(skill.name, cx);
        // A line with nothing more to say doesn't open.
        let opens = matches!(skill.state, State::Failed(_))
            || description.is_some()
            || skill.args.is_some() && !typed
            || skill.instructions.is_some();
        let is_open = opens && self.model.is_open(open);
        let (glyph, verb) = match &skill.state {
            State::Waiting => (
                icon(Icon::StatusApproval, style::icon::I12)
                    .text_color(style::wait())
                    .into_any_element(),
                "Waiting to load skill",
            ),
            State::Loading => (
                ui::spinner(style::icon::I10, style::working()),
                "Loading skill",
            ),
            State::Used | State::Typed => (
                icon(Icon::Book, style::icon::I13)
                    .text_color(style::ask())
                    .into_any_element(),
                if typed { "Loaded skill" } else { "Used skill" },
            ),
            State::Failed(_) => (
                icon(Icon::X, style::icon::I12)
                    .text_color(style::fail())
                    .into_any_element(),
                "Couldn't use skill",
            ),
            State::Interrupted => (
                icon(Icon::Square, style::icon::I12)
                    .text_color(style::wait())
                    .into_any_element(),
                "Didn't finish loading skill",
            ),
        };
        let failed = matches!(skill.state, State::Failed(_));
        let tail = match &skill.state {
            State::Failed(error) => Some(
                ellipsis(format!("· {}", reason(error)))
                    .text_color(style::faint())
                    .beside(style::ty::CAPTION, style::ty::LABEL),
            ),
            _ => skill.args.filter(|_| !typed).map(|args| {
                ellipsis(args.lines().next().unwrap_or_default().to_owned())
                    .text_color(style::faint())
                    .beside(style::ty::CAPTION.mono(), style::ty::LABEL)
            }),
        };
        let header = LineHead {
            id: "skill",
            group: format!("skill-{row:?}").into(),
            opens: opens.then_some((open, is_open)),
            ty: match typed {
                true => style::ty::CAPTION,
                false => style::ty::LABEL,
            },
            glyph,
            verb,
            name: skill.name,
            failed,
            tail: tail.map(IntoElement::into_any_element),
        }
        .render(cx)
        // Under the prompt, at its right edge.
        .when(typed, |d| d.self_end());
        let mut line = div().flex().flex_col().w_full().child(header);
        if is_open {
            line = line.child(self.skill_panel(skill, description, row, select, cx));
        }
        line.into_any_element()
    }

    /// What an open skill line shows: the error it failed with, or what
    /// the skill is, its args and the instructions the agent received.
    fn skill_panel(
        &mut self,
        skill: &Skill,
        description: Option<String>,
        row: &RowKey,
        select: Select,
        cx: &mut Context<Self>,
    ) -> Div {
        let at = |n: usize| Select {
            key: (select.key.0, select.key.1 + n),
            ..select.clone()
        };
        let panel = line_panel();
        if let State::Failed(error) = &skill.state {
            return panel.child(line_error(error, at(0)));
        }
        let description = description.map(|d| {
            div()
                .ty(style::ty::LABEL)
                .text_color(style::text2())
                .child(plain(d).selectable(Some(at(0))))
        });
        let args = skill
            .args
            .filter(|_| skill.state != State::Typed)
            .map(|args| {
                div()
                    .flex()
                    .gap_2()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(div().flex_none().child("Args"))
                    .child(
                        div()
                            .min_w_0()
                            .ty(style::ty::CAPTION.mono())
                            .text_color(style::soft())
                            .child(plain(args.to_owned()).selectable(Some(at(1)))),
                    )
            });
        let instructions = skill
            .instructions
            .and_then(|row_| match &row_.item.body {
                ItemBody::SkillInstructions { text } => Some((row_, text.as_str())),
                _ => None,
            })
            .map(|(item, text)| self.instructions_fold(item, text, row, at(2), cx));
        panel
            .children(description)
            .children(args)
            .children(instructions)
    }

    /// The instructions the agent received, folded under a header that
    /// says how long they are.
    fn instructions_fold(
        &mut self,
        item: &TimelineRow,
        text: &str,
        row: &RowKey,
        select: Select,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scope = match row {
            RowKey::Item(scope, _) => scope.clone(),
            _ => ScopeId::Main {},
        };
        let key = RowKey::Item(scope, item.item.id.clone());
        let open = self.model.is_open(&key);
        let lines = text.trim_end().lines().count();
        let who = match self.harness() {
            chasm_model::Harness::Claude => "Claude",
            other => other.display_name(),
        };
        let header = div()
            .id("instructions")
            .flex()
            .items_center()
            .gap_2()
            .h(style::height::H26)
            .px(style::space::S10)
            .ty(style::ty::CAPTION)
            .text_color(style::muted())
            .cursor_pointer()
            .hover(|s| s.bg(style::panel()))
            .when(open, |d| d.bg(style::panel()))
            .on_click(cx.listener(toggle(&key)))
            .child(icon(Icon::Doc, style::icon::I12).text_color(style::faint()))
            .child(format!("Instructions {who} received"))
            .child(div().flex_1())
            .child(
                div()
                    .text_color(style::faint())
                    .child(format!("{lines} line{}", if lines == 1 { "" } else { "s" })),
            )
            .child(ui::chevron(open, style::icon::I12));
        let mut fold = div()
            .flex()
            .flex_col()
            .border_1()
            .border_color(style::border())
            .rounded(style::radius::R8)
            .overflow_hidden()
            .child(header);
        if open {
            let well = div()
                .border_t_1()
                .border_color(style::border())
                .bg(style::well())
                .pt(style::space::S8)
                .pb(style::space::S9)
                .pl(style::space::S10)
                .pr(style::space::S12)
                .ty(style::ty::CAPTION.code())
                .text_color(style::muted())
                .child(plain(text.trim_end().to_owned()).selectable(Some(select)));
            fold = fold.child(self.capped(row, Well::Instructions, well, false, cx));
        }
        fold.into_any_element()
    }

    /// What the agent's command list says skill `name` is for.
    fn skill_description(&self, name: &str, cx: &gpui::App) -> Option<String> {
        self.prompt_commands(cx)
            .find(|c| c.kind != chasm_model::CommandKind::Agent && c.name == name)?
            .description
            .clone()
            .filter(|d| !d.trim().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_says_why_in_a_few_words() {
        let denied = error(
            "<tool_use_error>Skill grill cannot be used with Skill tool due to \
             disable-model-invocation. Ask the user to run /grill.</tool_use_error>",
        );
        assert!(denied.starts_with("Skill grill cannot"));
        assert_eq!(reason(&denied), "only you can start it");
        assert_eq!(reason(&error("Unknown skill: x")), "no such skill");
        assert_eq!(reason("first\nsecond"), "first");
    }
}
