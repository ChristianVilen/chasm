//! How each kind of row draws, after the HTML prototype's chat column.

use chasm_model::{
    InterruptReason, Item, ItemBody, ItemStatus, Notice, PermissionRule, Request, ResetCause,
    Resolution, RunOutcome, ScopeId, TodoStatus, ToolKind, ToolOutcome, ToolResult,
};
use chasm_protocol::TimelineRow;
use chasm_ui::fade::Hover;
use chasm_ui::tip::Beside as _;
use gpui::{
    AnimationExt, AnyElement, App, ClickEvent, Context, Div, ElementId, FontWeight, HighlightStyle,
    Rgba, ScrollEvent, ScrollHandle, SharedString, Stateful, StyledText, WeakEntity, Window, div,
    prelude::*, px, relative,
};

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use super::ChatView;
use super::asked::{self, Detail};
use super::diff::Edit;
use super::model::{Gap, Outcome, Row, RowKey, Status};
use super::output::{CopyOf, Copying};
use super::patch::Patch;
use super::ui;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
use chasm_markup_view::{MarkupStyle, SelectBody};
use chasm_ui::inline_text::{Fade, InlineText, Segment};
use chasm_ui::selectable::Select;

/// The tallest a tool's well grows before it scrolls (`.tool pre`).
const WELL_MAX: f32 = 280.;

/// Avoid flashing a well for output that arrives just before completion.
const LIVE_TAIL_DELAY: Duration = Duration::from_millis(300);

/// The height of a reply's actions.
const REPLY_ACTIONS_H: f32 = 20.;
/// Lines of a user message shown before it folds.
const USER_LINES: usize = 12;
/// Where a browser note's layout sits among its row's second body's
/// paragraphs, counted from the prompt's attachments: past every paragraph
/// a skill line under the same prompt takes.
const LAYOUT_PARAGRAPH: usize = 64;

/// What follows the last part of a reply the row carries only the start of:
/// that, and a button to read the rest.
fn cut_note(
    item: &chasm_model::ItemId,
    total: u64,
    loading: bool,
    failed: bool,
    me: &WeakEntity<ChatView>,
) -> Div {
    let ask = |label: &'static str| {
        let (id, me) = (item.clone(), me.clone());
        div()
            .id("load-text")
            .debug_selector(|| "load-text".to_owned())
            .px(style::r(7.))
            .rounded(style::radius::R5)
            .text_color(style::muted())
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()).text_color(style::text()))
            .on_click(move |_, _, cx| {
                let id = id.clone();
                me.update(cx, |this, cx| {
                    this.load_output(id, super::output::whole_text(total), cx)
                })
                .ok();
            })
            .child(label)
    };
    let note = div()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .py(style::space::S5)
        .ty(style::ty::CAPTION)
        .text_color(style::faint());
    match (loading, failed) {
        (true, _) => note.child("Loading the rest of the reply…"),
        (_, true) => note
            .child("Couldn't load the rest of the reply")
            .child(ask("Try again")),
        _ => note
            .child("Later text not shown")
            .child(ask("Show the rest")),
    }
}

impl ChatView {
    pub(super) fn render_row(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = self.rows.get(ix).cloned() else {
            return div().into_any_element();
        };
        self.render_row_of(row, ix, window, cx)
    }

    /// `row`, drawn as item `ix` of the list it is in: the transcript's,
    /// or the agent pane's while that draws.
    pub(super) fn render_row_of(
        &mut self,
        row: Row,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let me = cx.entity().downgrade();
        // A prompt drawn here sets the text it was typed as.
        (self.row_selection()).update(cx, |s, _| s.set_source(ix * 2, None));
        let content = match &row.key {
            RowKey::Older(ScopeId::Main {}) => {
                // Drawn means measured or near the viewport; the page loads
                // once the row is in view.
                cx.defer_in(window, |this, _, cx| this.load_older_in_view(cx));
                faint_line("Loading earlier messages…").into_any_element()
            }
            // The agent pane's scope.
            RowKey::Older(_) => {
                cx.defer_in(window, |this, _, cx| this.load_pane_older_in_view(cx));
                faint_line("Loading earlier messages…").into_any_element()
            }
            RowKey::Pending(_) => faint_line("Loading messages…").into_any_element(),
            RowKey::Files(turn) => self.files_card(&row.key, *turn, &row.members, ix, cx),
            // Drawn in its prompt's row.
            RowKey::Skill(..) => div().into_any_element(),
            RowKey::Status => match self.status {
                Some(status) => div()
                    .debug_selector(|| "status-row".to_owned())
                    .child(self.foot(&row, status, &me, cx))
                    .into_any_element(),
                None => div().into_any_element(),
            },
            RowKey::Part(scope, id, n) => {
                let hub = self.hub.clone();
                let hub = hub.read(cx);
                match self.view(hub, scope).and_then(|v| v.get(id)) {
                    Some(TimelineRow {
                        item:
                            item @ Item {
                                body: ItemBody::AssistantText { text, .. },
                                ..
                            },
                        text_total,
                        ..
                    }) => self.text_part(item, text, *text_total, *n, row.ends_turn, ix, &me, cx),
                    _ => div().into_any_element(),
                }
            }
            RowKey::Item(scope, id)
            | RowKey::Run(scope, id)
            | RowKey::Explored(scope, id)
            | RowKey::Live(scope, id) => {
                let hub = self.hub.clone();
                let hub = hub.read(cx);
                let view = self.view(hub, scope);
                // A prompt on its way draws as the user message it becomes,
                // with room for what that offers, until it arrives.
                if let RowKey::Item(ScopeId::Main {}, id) = &row.key
                    && view.is_none_or(|v| v.get(id).is_none())
                    && let Some(p) = self
                        .sent
                        .iter()
                        .find(|p| chasm_model::ItemId::for_action(p.id) == *id)
                        .cloned()
                {
                    let open = self.model.is_open(&row.key);
                    let user = self.user(
                        &row.key,
                        &p.text,
                        &p.attachments,
                        None,
                        None,
                        open,
                        None,
                        ix,
                        window,
                        cx,
                    );
                    return frame(&row, user);
                }
                let Some(view) = view else {
                    return div().into_any_element();
                };
                // A reply draws from its parse, without a copy of its text.
                if let RowKey::Item(..) = &row.key
                    && let Some(TimelineRow {
                        item:
                            item @ Item {
                                body: ItemBody::AssistantText { text, .. },
                                ..
                            },
                        text_total,
                        ..
                    }) = view.get(id)
                {
                    return frame(
                        &row,
                        self.text_part(item, text, *text_total, 0, row.ends_turn, ix, &me, cx),
                    );
                }
                let members = || -> Vec<TimelineRow> {
                    (row.members.iter().filter_map(|m| view.get(m)))
                        .cloned()
                        .collect()
                };
                let items: Vec<TimelineRow> = match &row.key {
                    RowKey::Run(..) | RowKey::Explored(..) | RowKey::Live(..) => members(),
                    // A thought's row in an open run shows the thoughts
                    // after it too.
                    _ => match view.get(id) {
                        Some(
                            one @ TimelineRow {
                                item:
                                    Item {
                                        body: ItemBody::Reasoning { .. },
                                        ..
                                    },
                                ..
                            },
                        ) => std::iter::once(one.clone()).chain(members()).collect(),
                        one => one.cloned().into_iter().collect(),
                    },
                };
                let calls = items.iter().filter(|m| is_call(m)).count();
                match (&row.key, items.as_slice()) {
                    (_, []) => div().into_any_element(),
                    (RowKey::Live(scope, _), [call, thought @ ..]) => {
                        self.live(scope, call, thought.first(), ix, cx)
                    }
                    (_, thoughts)
                        if calls == 0 && row.fold.is_none() && is_thought(&thoughts[0]) =>
                    {
                        let refs: Vec<&TimelineRow> = thoughts.iter().collect();
                        self.thoughts(&row.key, &refs, ix, cx)
                    }
                    // A patch card already has the run's summary and status.
                    (RowKey::Run(..), [one])
                        if row.inline_card() && Patch::of(&one.item.body).is_some() =>
                    {
                        self.tool(&row.key, one, ix, false, cx)
                    }
                    // A lone call reads as a run of one; open, its card
                    // follows, open.
                    (RowKey::Run(..), [one]) if row.inline_card() => {
                        let header = self.run(&row.key, &[one], row.worked, cx);
                        if self.model.is_open(&row.key) {
                            let card = self.tool(&row.key, one, ix, true, cx);
                            div()
                                .flex()
                                .flex_col()
                                .child(header)
                                .child(card)
                                .into_any_element()
                        } else {
                            header
                        }
                    }
                    (RowKey::Explored(..), members) => {
                        let refs: Vec<&TimelineRow> = members.iter().collect();
                        self.run(&row.key, &refs, None, cx)
                    }
                    (RowKey::Run(..), members) => {
                        let refs: Vec<&TimelineRow> = members.iter().collect();
                        self.run(&row.key, &refs, row.worked, cx)
                    }
                    (_, [one, ..]) => {
                        let member = row.members.first().and_then(|m| view.get(m)).cloned();
                        self.item(&row.key, one, member.as_ref(), ix, window, cx)
                    }
                }
            }
        };
        frame(&row, content)
    }

    /// Item `item` of row `ix`, its text selectable as that row's, with
    /// its skill instructions or the restart a rewind includes, if any.
    fn item(
        &mut self,
        key: &RowKey,
        row: &TimelineRow,
        member: Option<&TimelineRow>,
        ix: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = &row.item;
        let open = self.model.is_open(key);
        match &item.body {
            ItemBody::UserMessage {
                text,
                attachments,
                source,
                action,
            } => self.render_user_message(
                key,
                item,
                action.is_some(),
                source.as_ref(),
                text,
                attachments,
                open,
                member,
                ix,
                window,
                cx,
            ),
            ItemBody::AssistantText { text, .. } => {
                let me = cx.entity().downgrade();
                self.text_part(item, text, row.text_total, 0, false, ix, &me, cx)
            }
            ItemBody::AsyncQuestions { context, questions } => {
                let mut body = div().flex().flex_col().gap(style::space::S10);
                if !context.is_empty() {
                    body = body.child(self.markdown(item, context, ix));
                }
                // The introduction uses the first selection body. The
                // second holds each title followed by its option labels.
                let mut select = self.select_at(ix, 1);
                select.key.0 += 1;
                for q in questions {
                    body = body.child(self.async_question(q, &select, window, cx));
                    select.key.1 += 1 + q.options.len();
                }
                body.into_any_element()
            }
            ItemBody::Reasoning { .. } => self.thoughts(key, &[row], ix, cx),
            ItemBody::ToolCall {
                tool: ToolKind::Skill,
                ..
            } => match super::skill::Skill::of_call(row, member) {
                Some(mut skill) => {
                    if self.calls_cut() && skill.state == super::skill::State::Loading {
                        skill.state = super::skill::State::Interrupted;
                    }
                    let select = self.select_at(ix, 0);
                    self.skill_line(&skill, key, key, select, cx)
                }
                None => div().into_any_element(),
            },
            ItemBody::ToolCall { .. } => {
                match super::heartbeats::wake_up_set(&item.body)
                    .and_then(|id| self.wake_up_row(id, cx))
                {
                    Some(row) => row,
                    None => self.tool(key, row, ix, false, cx),
                }
            }
            ItemBody::Subagent { .. } => self.subagent_handoff(key, row, open, ix, cx),
            ItemBody::TodoList { todos } => Self::render_todo_list(todos),
            ItemBody::Plan { markdown } => {
                let answer = member.and_then(|request| match &request.item.body {
                    ItemBody::Request { resolution, .. } => Some(resolution.as_ref()),
                    _ => None,
                });
                self.render_plan(item, markdown, answer, ix)
            }
            ItemBody::Request {
                req,
                resolution: Some(Resolution::Refused {}),
                ..
            } => refused_row(req, self.harness()).into_any_element(),
            ItemBody::Request {
                req, resolution, ..
            } => {
                // A subagent's open request sits in the lead's transcript;
                // it names the subagent that waits.
                let asker =
                    (req.subagent())
                        .filter(|_| resolution.is_none())
                        .map(|task| match self.find_subagent(task, cx) {
                            Some(agent) => agent.name(),
                            None => crate::subagents::FALLBACK_NAME.to_owned(),
                        });
                self.request_row(key, req, resolution.as_ref(), asker, open, ix, cx)
            }
            ItemBody::Notice {
                notice: Notice::SignedOut {},
            } => self.signed_out(&item.id, cx),
            ItemBody::Notice {
                notice: notice @ Notice::Rewound { rewind, .. },
            } => {
                let rules = member
                    .and_then(super::model::restart_rules)
                    .unwrap_or_default();
                self.render_rewound(item, notice, *rewind, rules, ix, cx)
            }
            ItemBody::Notice {
                notice: notice @ Notice::HandedOver { from, .. },
            } => self.render_handed_over(notice, *from, ix, cx),
            ItemBody::Notice {
                notice:
                    Notice::SideChat {
                        from,
                        title,
                        mid_turn,
                        no_reply,
                    },
            } => self.render_side_chat(*from, title.as_deref(), *mid_turn, *no_reply, ix, cx),
            ItemBody::Notice {
                notice: notice @ Notice::Published { url, .. },
            } => self.render_published(notice, url, ix),
            ItemBody::Notice {
                notice:
                    notice @ Notice::Note {
                        detail: Some(detail),
                        ..
                    },
            } => self.render_note(key, notice, detail, open, ix, cx),
            ItemBody::Notice { notice } if notice.is_context() => {
                context_row(notice, item.status, item.at_ms, self.select_at(ix, 0))
            }
            ItemBody::Notice { notice } => notice_row(notice, None, self.select_at(ix, 0)),
            ItemBody::Raw { preview, .. } => self.render_raw(preview, ix),
            ItemBody::SubagentReport { .. } => self.subagent_report(row, ix, cx),
            // Drawn with the call, prompt or files card it belongs to.
            ItemBody::SkillInstructions { .. } | ItemBody::TurnDiff { .. } => {
                div().into_any_element()
            }
        }
    }

    /// A prompt the user or Chasm sent.
    #[allow(clippy::too_many_arguments)]
    fn render_user_message(
        &mut self,
        key: &RowKey,
        item: &Item,
        has_action: bool,
        source: Option<&chasm_model::PromptSource>,
        text: &str,
        attachments: &[chasm_model::Attachment],
        open: bool,
        instructions: Option<&TimelineRow>,
        ix: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A prompt Chasm sent to the main conversation can be rewound to.
        // Its actions show in the chat that takes input, beside the
        // bubble, so they take no room.
        let rewindable = has_action
            && !self.is_side_chat()
            && item.status == ItemStatus::Complete
            && item.scope == (ScopeId::Main {});
        // The agent pane only reads.
        let actions =
            (self.mode == super::Mode::Active && !self.agent_pane_drawing() && !text.is_empty())
                .then(|| {
                    let rewind = rewindable.then(|| item.id.clone());
                    self.prompt_actions(item, rewind, text, &group_name("prompt", key), cx)
                });
        let sender = source.map(|source| match source {
            chasm_model::PromptSource::Agent { session } => Sender::Agent(*session),
            chasm_model::PromptSource::Chasm { reason } => Sender::Chasm(reason.clone()),
        });
        self.user(
            key,
            text,
            attachments,
            sender,
            actions,
            open,
            instructions,
            ix,
            window,
            cx,
        )
    }

    /// Thoughts in a row as one, folded unless opened. Open, they read as
    /// Markdown in a well of their own, which follows the thought while
    /// it streams and a long one scrolls in.
    fn thoughts(
        &mut self,
        key: &RowKey,
        thoughts: &[&TimelineRow],
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.model.is_open(key);
        let streaming = (thoughts.last()).is_some_and(|t| t.item.status == ItemStatus::Streaming);
        let shown: Vec<(&chasm_model::ItemId, &str)> = (thoughts.iter())
            .filter_map(|t| match &t.item.body {
                ItemBody::Reasoning { text } => Some((&t.item.id, text.trim())),
                _ => None,
            })
            .filter(|(_, t)| !t.is_empty())
            .collect();
        // The first thought's item keys the Markdown the thoughts join in.
        let id = shown.first().map(|(id, _)| (*id).clone());
        let text = shown
            .iter()
            .map(|(_, t)| *t)
            .collect::<Vec<_>>()
            .join("\n\n");
        // A thought still being had shows a shimmering label by its
        // icon in place of the chevron; a click folds it once it has
        // text to show.
        let header = if streaming {
            fold_row(icon(Icon::Brain, style::icon::I12).text_color(style::faint()))
                .child(ui::shimmer("Thinking…"))
        } else {
            fold_row(ui::chevron(open, style::icon::I12)).child(div().child("Thought"))
        };
        let mut col = div().flex().flex_col();
        col = match id {
            Some(_) => col.child(foldable(header, cx.listener(toggle(key)))),
            None => col.child(header),
        };
        if let (true, Some(id)) = (open, id) {
            // Where the well is already scrolled to the end it stays
            // there as the thought grows; scrolled up, it stays put.
            if streaming
                && let Some(handle) = self.wells.get(&(key.clone(), Well::Thought))
                && handle.offset().y <= -handle.max_offset().y + px(2.)
            {
                handle.scroll_to_bottom();
            }
            let styles = (
                self.markup_thought.clone(),
                self.markup_thought_plain.clone(),
            );
            let body = self.markdown_body(&id, streaming, &text, ix, styles);
            let well = div().pl(style::r(22.)).pt(style::r(2.)).child(body);
            col = col.child(self.capped(key, Well::Thought, well, streaming, cx));
        }
        col.into_any_element()
    }

    /// The card of subagent launch `item` on row `key`, as row `ix`, where
    /// its subagent is detached and works on in its own records (agy's);
    /// `None` for any other, whose handoff card stands for it.
    pub(super) fn detached_subagent(
        &mut self,
        key: &RowKey,
        item: &Item,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ItemBody::Subagent { agent, .. } = &item.body else {
            return None;
        };
        let child = (agent.call.as_deref()).and_then(|call| {
            let live = self.live_ref(cx)?;
            (live.state.children.iter())
                .find(|c| c.call == call)
                .cloned()
        });
        (agent.detached || child.is_some()).then(|| self.render_detached(key, item, child, ix, cx))
    }

    /// The card of a subagent its call only started, which works on in its
    /// own conversation: one line of what it does or found, and its task,
    /// its steps and what it sent back, each opened on its own.
    fn render_detached(
        &mut self,
        key: &RowKey,
        item: &Item,
        child: Option<chasm_model::ChildWork>,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ItemBody::Subagent {
            description,
            prompt,
            agent,
            ..
        } = &item.body
        else {
            return div().into_any_element();
        };
        let child = child.as_ref();
        let status = detached_status(item, child);
        let group = group_name("subagent", key);
        // The model it ran on, else the one its call chose.
        let (model, effort) = match child.and_then(|c| c.model.as_deref()) {
            Some(id) => {
                let options = self.live_ref(cx).map_or(&[][..], |l| l.models());
                let (name, effort) = crate::subagents::model_variant(id, options);
                (Some(name), effort.or_else(|| agent.effort.clone()))
            }
            None => (
                agent.model.as_deref().map(chasm_model::model_short_name),
                agent.effort.clone(),
            ),
        };
        let header = subagent_header(&group, description, model, effort).child(
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(status.color())
                .child(status.element(&item.id)),
        );
        let dirs = self.dirs();
        let opened = [Disclosure::Prompt, Disclosure::Activity, Disclosure::Report]
            .map(|part| (part, self.disclosed.contains(&(key.clone(), part))));
        let is_open = |part: Disclosure| opened.contains(&(part, true));
        let prompt = prompt.trim();
        let steps = child.map_or(&[][..], |c| c.steps.as_slice());
        let working = child.is_some_and(|c| c.status == chasm_model::ChildStatus::Working);
        let sent = child.map_or(&[][..], |c| c.messages.as_slice());
        let link = |part: Disclosure, label: &'static str| {
            let key = key.clone();
            div()
                .id(ElementId::Name(format!("disclose-{part:?}").into()))
                .flex_none()
                .cursor_pointer()
                .text_color(style::accent())
                .hover(|s| s.text_color(style::text2()))
                .child(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if !this.dragged(cx) {
                        this.toggle_disclosure(key.clone(), part, cx)
                    }
                }))
        };
        let mut links = Vec::new();
        if !prompt.is_empty() {
            let open = is_open(Disclosure::Prompt);
            links.push(link(
                Disclosure::Prompt,
                if open { "Hide prompt" } else { "Show prompt" },
            ));
        }
        if !steps.is_empty() {
            let open = is_open(Disclosure::Activity);
            links.push(link(
                Disclosure::Activity,
                if open { "Hide activity" } else { "Activity" },
            ));
        }
        if !sent.is_empty() {
            let open = is_open(Disclosure::Report);
            links.push(link(
                Disclosure::Report,
                match (open, working) {
                    (false, false) => "View report",
                    (false, true) => "View message",
                    (true, false) => "Hide report",
                    (true, true) => "Hide message",
                },
            ));
        }
        // One line however it goes, so the card keeps its height.
        let preview = child_preview(child);
        let line = match preview {
            Preview::Step {
                tool,
                name,
                input,
                done,
            } => {
                let verb = if done {
                    done_verb(tool, &name, false)
                } else {
                    tool_verb(tool)
                };
                step_line(verb, call_arg(tool, &name, &input, &dirs))
                    .flex_1()
                    .text_color(style::muted())
            }
            Preview::Said { lead, text } => div()
                .flex()
                .items_center()
                .gap(style::space::S5)
                .flex_1()
                .min_w_0()
                .children(lead.map(|l| div().flex_none().text_color(style::faint()).child(l)))
                .child(ellipsis(text).text_color(style::muted())),
            Preview::Note(note) => div()
                .flex_1()
                .min_w_0()
                .text_color(style::faint())
                .child(ellipsis(note.to_owned())),
            Preview::Failed(why) => div()
                .flex_1()
                .min_w_0()
                .text_color(style::fail())
                .child(ellipsis(why)),
        };
        let preview_row = div()
            .flex()
            .items_center()
            .gap(style::space::S10)
            .h(style::height::H30)
            .px(style::space::S10)
            .border_t_1()
            .border_color(style::border())
            .ty(style::ty::CAPTION)
            .child(line)
            .children(links);
        let shown_prompt = (is_open(Disclosure::Prompt) && !prompt.is_empty()).then(|| {
            let well = card_section()
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .child(plain(prompt.to_owned()));
            self.capped(key, Well::Prompt, well, false, cx)
        });
        let shown_activity = (is_open(Disclosure::Activity) && !steps.is_empty()).then(|| {
            let earlier = child
                .map_or(0, |c| c.step_count as usize)
                .saturating_sub(steps.len());
            let last = steps.len() - 1;
            let lines = steps.iter().enumerate().map(|(i, step)| {
                let done = step.outcome.is_some() || !working || i < last;
                let failed = step.outcome == Some(ToolOutcome::Error);
                let verb = if done {
                    done_verb(step.tool, &step.name, failed)
                } else {
                    tool_verb(step.tool)
                };
                step_line(verb, call_arg(step.tool, &step.name, &step.input, &dirs))
                    .when(failed, |d| d.text_color(style::fail()))
            });
            let well = card_section()
                .flex()
                .flex_col()
                .gap(style::space::S4)
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .when(earlier > 0, |d| {
                    d.child(div().text_color(style::faint()).child(format!(
                        "{earlier} earlier {}",
                        if earlier == 1 { "step" } else { "steps" }
                    )))
                })
                .children(lines);
            self.capped(key, Well::Activity, well, true, cx)
        });
        let shown_report = (is_open(Disclosure::Report) && !sent.is_empty()).then(|| {
            let text = (sent.iter().map(|m| m.text.trim()))
                .collect::<Vec<_>>()
                .join("\n\n---\n\n");
            let markdown = self.markdown(item, &text, ix);
            let well = card_section().child(markdown);
            self.capped(key, Well::Report, well, false, cx)
        });
        subagent_card()
            .child(header)
            .child(preview_row)
            .children(shown_prompt)
            .children(shown_activity)
            .children(shown_report)
            .into_any_element()
    }

    /// A call managing the agent's subagents, as one quiet line: what it
    /// does to which of them, and for how long. Its input copies as JSON.
    fn agents_line(
        &mut self,
        key: &RowKey,
        row: &TimelineRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = &row.item;
        let ItemBody::ToolCall {
            name,
            input,
            result,
            ended_ms,
            ..
        } = &item.body
        else {
            return div().into_any_element();
        };
        let state = self.call_state(item.status, result.as_ref());
        let running = state == ToolState::Running;
        let outcome = match state {
            ToolState::Failed => Some(
                icon(Icon::X, style::icon::I11)
                    .text_color(style::fail())
                    .into_any_element(),
            ),
            ToolState::Interrupted => Some(
                icon(Icon::Square, style::icon::I12)
                    .text_color(style::wait())
                    .into_any_element(),
            ),
            ToolState::Running | ToolState::Done => Some(
                icon(Icon::Agent, style::icon::I12)
                    .text_color(style::faint())
                    .into_any_element(),
            ),
        };
        let slot = self.glyph_slot(&item.id, running, outcome, cx);
        let time = match ended_ms {
            _ if running => ticking(
                ElementId::Name(format!("agents-time-{}", item.id).into()),
                item.at_ms,
                |ms| {
                    if ms < 2000 {
                        String::new()
                    } else {
                        whole_secs(ms)
                    }
                },
            ),
            Some(end) => div().child(whole_secs(*end - item.at_ms)),
            None => div(),
        };
        let group = group_name("agents-call", key);
        let (id, json) = (item.id.clone(), input_json(input));
        let copy = self.copy_button(
            "copy-input",
            &group,
            CopyOf::Input(item.id.clone()),
            move |this, cx| this.copied(CopyOf::Input(id.clone()), json.clone(), cx),
            cx,
        );
        fold_row(slot)
            .group(group.clone())
            .child(Hover::probe(group.clone()))
            .child(ellipsis(agents_call(name, input, running)).min_w_0())
            .child(
                time.flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint()),
            )
            .child(div().flex_1())
            .child(Hover::revealed(copy, &group))
            .into_any_element()
    }

    /// The checklist of an agent's tasks.
    fn render_todo_list(todos: &[chasm_model::Todo]) -> AnyElement {
        let done = todos
            .iter()
            .filter(|t| t.status == TodoStatus::Completed)
            .count();
        div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .ty(style::ty::LABEL)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S9)
                    .min_h(style::height::H24)
                    .pl(style::space::S2)
                    .text_color(style::muted())
                    .child("Tasks")
                    .child(
                        div()
                            .ty(style::ty::CAPTION)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if done == todos.len() {
                                style::run()
                            } else {
                                style::faint()
                            })
                            .child(format!("{done}/{}", todos.len())),
                    ),
            )
            .children(todos.iter().map(|t| {
                let (glyph, color, glyph_color) = match t.status {
                    TodoStatus::Completed => (Icon::Check, style::text2(), style::muted()),
                    TodoStatus::InProgress => (Icon::Dot, style::strong(), style::run()),
                    TodoStatus::Pending => (Icon::Circle, style::text2(), style::faint()),
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(style::height::H22)
                    .pl(style::space::S2)
                    .text_color(color)
                    .child(icon(glyph, style::icon::I12).text_color(glyph_color))
                    .child(ellipsis(t.content.clone()))
            }))
            .into_any_element()
    }

    /// A plan, with how it was answered when the agent asked to carry it
    /// out: `answer` is its request's resolution, `None` while open.
    fn render_plan(
        &mut self,
        item: &Item,
        markdown: &str,
        answer: Option<Option<&Resolution>>,
        ix: usize,
    ) -> AnyElement {
        let status = answer.map(plan_status);
        let feedback = match answer {
            Some(Some(Resolution::Denied {
                message: Some(message),
                ..
            })) if message.trim() != chasm_model::DENIED_WITHOUT_MESSAGE => Some(message.clone()),
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p(style::r(12.))
            .border_1()
            .border_color(style::border())
            .rounded(style::radius::R8)
            .bg(style::panel())
            .debug_selector(|| "plan-card".into())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .ty(style::ty::CAPTION)
                    .child(div().text_color(style::faint()).child("Plan"))
                    .child(div().flex_1())
                    .children(status.map(|(glyph, tone, label)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(tone)
                            .debug_selector(|| "plan-status".into())
                            .child(glyph)
                            .child(label)
                    })),
            )
            .child(self.markdown(item, markdown, ix))
            .children(feedback.map(|feedback| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt(style::space::S8)
                    .border_t_1()
                    .border_color(style::border())
                    .child(
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child("Feedback"),
                    )
                    .child(div().text_color(style::soft()).child(feedback))
            }))
            .into_any_element()
    }

    /// The notice that a conversation was rewound, with its Undo.
    fn render_rewound(
        &self,
        item: &Item,
        notice: &Notice,
        rewind: chasm_model::ActionId,
        rules: &[PermissionRule],
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Only the chat that takes input undoes; another keeps the
        // button's room, so its rows are as tall whichever pane has
        // focus.
        let active = self.mode == super::Mode::Active;
        let undo = self.undoable(&item.id, cx).then(|| {
            let (session, rewind) = (self.session, rewind);
            let button = ui::text_button("undo-rewind", "Undo", true);
            if !active {
                return button.invisible().into_any_element();
            }
            button
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.actions.update(cx, |a, cx| {
                        a.act(
                            crate::actions::Busy::Rewind(session),
                            chasm_protocol::Action::UndoRewind { session, rewind },
                            cx,
                        )
                    });
                }))
                .into_any_element()
        });
        notice_with_rules(notice, undo, self.select_at(ix, 0), rules)
    }

    /// The notice that a conversation was handed over, linking the one it came from.
    fn render_handed_over(
        &self,
        notice: &Notice,
        from: chasm_model::SessionId,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = ui::text_button("handed-over-from", "Open", true)
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.emit(super::ShowSession(from));
            }))
            .into_any_element();
        notice_row(notice, Some(open), self.select_at(ix, 0))
    }

    /// The rule heading a side chat: "Context from" its parent, whose name
    /// shows the parent, over what its start left out.
    fn render_side_chat(
        &self,
        from: chasm_model::SessionId,
        title: Option<&str>,
        mid_turn: bool,
        no_reply: bool,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let parent = ui::text_button(
            "side-chat-parent",
            title.map_or_else(|| "another session".to_owned(), |t| format!("“{t}”")),
            true,
        )
        .debug_selector(|| "side-chat-parent".to_owned())
        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
            cx.emit(super::ShowSession(from));
        }))
        .into_any_element();
        let glyph = icon(Icon::Messages, style::icon::I12)
            .text_color(style::faint())
            .into_any_element();
        let rule = divider(
            "Context from".to_owned(),
            style::faint(),
            Some(glyph),
            Some(parent),
            self.select_at(ix, 0),
            None,
        );
        // With no finished reply there is no conversation to continue,
        // but the agent still got a digest of what the parent had done.
        let note = match (no_reply, mid_turn) {
            (true, true) => Some(
                "It had no finished reply and its turn was running: this chat got a summary of it so far instead of its conversation",
            ),
            (true, false) => Some(
                "It had no finished reply: this chat got a summary of its activity instead of its conversation",
            ),
            (false, true) => Some("Its turn was running: this chat got a summary of it so far"),
            (false, false) => None,
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(style::space::S4)
            .child(div().w_full().child(rule))
            .children(note.map(|note| {
                div()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(plain(note.to_owned()).selectable(Some(self.select_at(ix, 1))))
            }))
            .into_any_element()
    }

    /// The notice that something was published, linking to it.
    fn render_published(&self, notice: &Notice, url: &str, ix: usize) -> AnyElement {
        let url = url.to_owned();
        let link = ui::text_button("published-open", "Open", true)
            .on_click(move |_: &ClickEvent, _, cx| crate::dev_control::open_url(&url, cx))
            .into_any_element();
        notice_row(notice, Some(link), self.select_at(ix, 0))
    }

    /// A note with details to show on request.
    fn render_note(
        &mut self,
        key: &RowKey,
        notice: &Notice,
        detail: &str,
        open: bool,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if open { "Hide" } else { "Details" };
        let button = ui::text_button("note-details", label, true)
            .on_click(cx.listener(toggle(key)))
            .into_any_element();
        let row = notice_row(notice, Some(button), self.select_at(ix, 0));
        if !open {
            return row;
        }
        let scroll = (self.wells.entry((key.clone(), Well::Detail)))
            .or_default()
            .clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row)
            .child(
                div()
                    .id("note-detail")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .px(style::space::S10)
                    .py(style::space::S8)
                    .rounded(style::radius::R8)
                    .border_1()
                    .border_color(style::border())
                    .bg(style::panel())
                    .ty(style::ty::CAPTION.mono())
                    .text_color(style::muted())
                    .child(plain(detail.to_owned()).selectable(Some(self.select_at(ix, 1))))
                    .child(chasm_ui::scroll_edges::scroll_edges(&scroll).rounded(style::radius::R8)),
            )
            .into_any_element()
    }

    /// An event the harness sent that Chasm doesn't recognize.
    fn render_raw(&self, preview: &str, ix: usize) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .border_1()
            .border_dashed()
            .border_color(style::edge())
            .rounded(style::radius::R8)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(style::r(28.))
                    .px(style::r(10.))
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child("Unrecognized event"),
            )
            .child(
                pre(last_lines(preview, 12).1, self.select_at(ix, 0))
                    .pl(style::r(10.))
                    .pb(style::r(9.))
                    .text_color(style::faint()),
            )
            .into_any_element()
    }

    /// The turn the harness refused to start because it is signed out:
    /// what to do about it, and Try again once it is.
    fn signed_out(&self, notice: &chasm_model::ItemId, cx: &mut Context<Self>) -> AnyElement {
        let harness = self.harness();
        let name = harness.as_str();
        let can_act = self.mode == super::Mode::Active && self.hub.read(cx).state().can_act();
        let where_ = self
            .facts
            .as_ref()
            .and_then(|f| f.worktree.clone().map(|(w, _)| (w, f.cwd.clone())));
        let retry = self.retry_prompt(notice, cx).filter(|_| can_act);
        // Shown, as Try again is, in a chat that can't act on it too: the
        // notice is as tall whichever pane has focus.
        let open = where_.map(|(worktree, cwd)| {
            ui::button(
                "open-agy",
                format!("Open a terminal running {name}"),
                ui::Tone::Secondary,
                can_act,
            )
            .when(can_act, |b| {
                b.on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(super::OpenCommand {
                        worktree: worktree.clone(),
                        cwd: cwd.clone(),
                        command: Some(harness.as_str().to_owned()),
                    })
                }))
            })
        });
        let again = ui::text_button("retry", "Try again", retry.is_some()).when_some(
            retry,
            |b, (text, attachments)| {
                b.on_click(
                    cx.listener(move |this, _, _, cx| this.retry(&text, attachments.clone(), cx)),
                )
            },
        );
        div()
            .flex()
            .flex_col()
            .gap(style::space::S8)
            .pt(style::r(11.))
            .px(style::space::S14)
            .pb(style::space::S12)
            .border_1()
            .border_color(style::mix(style::fail(), 0.35, style::border()))
            .rounded(style::radius::R10)
            .bg(style::mix(style::fail(), 0.04, style::panel()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .ty(style::ty::UI)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::strong())
                    .child(icon(Icon::Warn, style::icon::I13).text_color(style::fail()))
                    .child(format!("{name} is signed out")),
            )
            .child(
                div()
                    .pl(style::r(21.))
                    .ty(style::ty::LABEL)
                    .text_color(style::text2())
                    .child(format!(
                        "The turn didn't start. Run {name} in a terminal once to sign in, then \
                         try again."
                    )),
            )
            .child(
                div()
                    .pl(style::r(21.))
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .children(open)
                    .child(again),
            )
            .into_any_element()
    }

    /// The prompt the agent refused at `notice` for being signed out, while
    /// no prompt followed it and the composer is empty.
    fn retry_prompt(
        &self,
        notice: &chasm_model::ItemId,
        cx: &App,
    ) -> Option<(String, Vec<chasm_model::Attachment>)> {
        let actions = self.actions.read(cx);
        // A retry goes out through the follow-up, set aside while
        // answering.
        if self.answering.is_some() || actions.draft(self.session).is_some_and(|d| !d.is_blank()) {
            return None;
        }
        let hub = self.hub.read(cx);
        let view = self.view(hub, &ScopeId::Main {})?;
        let mut prompt = None;
        let mut seen = false;
        for r in view.rows.values() {
            match &r.item.body {
                ItemBody::UserMessage { .. } if seen => return None,
                ItemBody::UserMessage {
                    text, attachments, ..
                } => prompt = Some((text.clone(), attachments.clone())),
                _ if r.item.id == *notice => seen = true,
                _ => {}
            }
        }
        prompt.filter(|_| seen)
    }

    fn retry(
        &mut self,
        text: &str,
        attachments: Vec<chasm_model::Attachment>,
        cx: &mut Context<Self>,
    ) {
        let session = self.session;
        self.editor
            .update(cx, |editor, cx| editor.set_text(text, cx));
        self.actions.update(cx, |a, cx| {
            a.edited(session, text, cx);
            a.set_attachments(session, attachments, cx);
            a.send(session, chasm_protocol::SendMode::Queue, cx);
        });
    }

    /// A prompt; one another agent sent is outlined in the accent colour
    /// under a link to the sender, and one Chasm sent is labelled so.
    #[allow(clippy::too_many_arguments)]
    fn user(
        &mut self,
        key: &RowKey,
        text: &str,
        attachments: &[chasm_model::Attachment],
        from: Option<Sender>,
        actions: Option<AnyElement>,
        open: bool,
        instructions: Option<&TimelineRow>,
        ix: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let me = cx.entity().downgrade();
        let opened = |i: usize| self.pasted.contains_key(&(key.clone(), i));
        let toggled = key.clone();
        let (viewed, shown) = (me.clone(), attachments.to_vec());
        let thumbnails = super::attachments::thumbnails(
            attachments,
            &opened,
            move |i, cx| {
                me.update(cx, |this, cx| {
                    if !this.dragged(cx) {
                        this.toggle_pasted(toggled.clone(), i, cx)
                    }
                })
                .ok();
            },
            move |i, window, cx| {
                viewed
                    .update(cx, |this, cx| {
                        if !this.dragged(cx) {
                            this.open_image(shown[i].clone(), window, cx)
                        }
                    })
                    .ok();
            },
            window,
            cx,
        );
        let pasted = self.pasted_panels(key, attachments, ix, cx);
        // A heartbeat's prompt shows the agent's own words as the body,
        // between the line that says which wake it is and the one that says
        // how to end it.
        let reply = chasm_model::async_questions::display(text);
        let text = reply.as_deref().unwrap_or(text);
        // A browser note shows its comment. The layout sent with each crop
        // opens from a line under the bubble. One sent with the layout in
        // its text shows the same.
        let mut layouts: Vec<(usize, String)> = (attachments.iter().filter(|a| a.is_image()))
            .enumerate()
            .filter_map(|(i, a)| Some((i + 1, a.layout()?.to_owned())))
            .collect();
        let note = layouts
            .is_empty()
            .then(|| chasm_model::browser_note::parse(text))
            .flatten();
        let text = match note {
            Some(note) => {
                layouts = (note.layouts.iter())
                    .map(|(image, layout)| (*image, (*layout).to_owned()))
                    .collect();
                note.comment
            }
            None => text,
        };
        let full = text;
        let (head, text, foot) = match &from {
            Some(Sender::Chasm(chasm_model::ChasmSource::Heartbeat { .. })) => {
                let (head, body, foot) = super::heartbeats::wake_parts(text);
                (Some(head), body, foot)
            }
            // The sender's label says who sent it, which the header the
            // agent got with it says again.
            Some(Sender::Agent(_)) => (None, chasm_model::without_agent_header(text), None),
            _ => (None, text, None),
        };
        let lines = text.lines().count();
        let folded = folded_prompt(text);
        let long = folded.is_some();
        let shown = match folded.filter(|_| !open) {
            Some(shown) => shown,
            None => text.to_owned(),
        };
        let body = (!full.is_empty()).then(|| {
            // Copying the whole prompt copies it as typed.
            let source = SharedString::from(shown.clone());
            (self.row_selection()).update(cx, |s, _| s.set_source(ix * 2, Some(source)));
            let doc = self.prompt_docs.get(&shown);
            let decorations = self.prompt_decorations(&doc, cx);
            chasm_markup_view::render_decorated(
                &doc,
                &self.markup_prompt,
                ElementId::Name("prompt".into()),
                Some(self.select_body(ix, 0)),
                &|text: &str| decorations.get(&text.as_ptr()).cloned(),
            )
        });
        let kind = match &from {
            Some(Sender::Agent(_)) => Bubble::Agent,
            Some(Sender::Chasm(_)) => Bubble::Chasm,
            None => Bubble::User,
        };
        let aside = |text: &str, top: bool| {
            let line = div()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(text.to_owned()));
            match top {
                true => line.mb(style::r(6.)),
                false => line.mt(style::r(6.)),
            }
        };
        let waiting = matches!(key, RowKey::Item(ScopeId::Main {}, id) if self.steer_clocks.get(id).is_some_and(Option::is_none));
        let clock = || {
            div()
                .id("steer-clock")
                .debug_selector(|| "steer-clock".to_owned())
                .absolute()
                .left(style::r(-23.))
                .bottom(style::r(11.))
                .size(style::icon::I14)
                .child(icon(Icon::Clock, style::icon::I14).text_color(style::muted()))
                .tooltip_beside(|_, cx| crate::tooltip::text("Waiting for Codex", cx))
        };
        let bubble = prompt_bubble(kind)
            .debug_selector(|| "prompt-bubble".to_owned())
            .relative()
            .children(waiting.then(clock))
            .children(head.map(|head| aside(head, true)))
            .children(body)
            .children(foot.map(|foot| aside(foot, false)))
            .children(long.then(|| {
                div()
                    .id("more")
                    .mt(style::r(3.))
                    .ty(style::ty::LABEL)
                    .text_color(style::accent())
                    .cursor_pointer()
                    .on_click(cx.listener(toggle(key)))
                    .child(if open {
                        "Show less".to_owned()
                    } else {
                        format!("Show more · {lines} lines")
                    })
            }));
        // The actions go in the room beside the bubble, by its last line.
        let bubble = (!full.is_empty()).then(|| {
            div()
                .flex()
                .w_full()
                .justify_end()
                .items_end()
                .gap(style::space::S4)
                .children(actions)
                .child(bubble)
        });
        let sender = from.map(|from| match from {
            Sender::Agent(session) => div()
                .id("from")
                .ty(style::ty::LABEL)
                .text_color(style::accent())
                .cursor_pointer()
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(super::ShowSession(session));
                }))
                .child(format!("from {}", self.sender_name(session, cx))),
            Sender::Chasm(reason) => {
                let (glyph, label) = match reason {
                    chasm_model::ChasmSource::RateLimit {} => (
                        Icon::Refresh,
                        "Continued after the rate limit".into_any_element(),
                    ),
                    chasm_model::ChasmSource::Heartbeat {
                        name, once, run, ..
                    } => match (once, name) {
                        (true, _) => (Icon::Clock, "Wake-up".into_any_element()),
                        (false, name) => (
                            Icon::Loop,
                            div()
                                .flex()
                                .items_center()
                                .gap(style::space::S4)
                                .child("Heartbeat")
                                .children(name.map(|name| {
                                    div()
                                        .ty(style::ty::CAPTION.mono())
                                        .text_color(style::text2())
                                        .child(SharedString::from(name))
                                }))
                                .child(format!("· run {run}"))
                                .into_any_element(),
                        ),
                    },
                    chasm_model::ChasmSource::Report { session } => (
                        Icon::Agent,
                        format!("Report on {}", self.sender_name(session, cx)).into_any_element(),
                    ),
                };
                div()
                    .id("from")
                    .flex()
                    .items_center()
                    .gap(style::space::S5)
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child(
                        div()
                            .px(style::space::S5)
                            .rounded(style::radius::R4)
                            .border_1()
                            .border_color(style::border())
                            .bg(style::panel2())
                            .ty(style::ty::CAPTION)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(style::text2())
                            .child("Chasm"),
                    )
                    .child(icon(glyph, style::icon::I11).text_color(style::muted()))
                    .child(label)
            }
        });
        // A typed skill says it loaded under the prompt, with what the
        // agent received with it.
        let skill = self.typed_skill_line(key, full, attachments.len(), instructions, ix, cx);
        let mut paragraph = attachments.len() + LAYOUT_PARAGRAPH;
        // Numbered as the agent got them, where the prompt has more images
        // than the one crop.
        let numbered = attachments.iter().filter(|a| a.is_image()).count() > 1
            || layouts.iter().any(|(image, _)| *image != 1);
        let last = layouts.len().saturating_sub(1);
        let layout: Vec<AnyElement> = (layouts.iter().enumerate())
            .map(|(i, (image, layout))| {
                let body = self.select_body(ix, 1);
                let select = Select {
                    state: body.state,
                    // Past the pasted texts', the skill line's and the
                    // layouts' before it paragraphs.
                    key: (body.body, paragraph),
                    color: body.color,
                    registry: None,
                };
                if i < last {
                    paragraph += super::browser_note::paragraphs(layout);
                }
                self.layout_line(key, *image, numbered, layout, select, cx)
            })
            .collect();
        let prompt_group = group_name("prompt", key);
        div()
            .group(prompt_group.clone())
            .child(Hover::probe(prompt_group))
            .flex()
            .flex_col()
            .items_end()
            .gap(style::space::S6)
            .children(sender)
            .children(thumbnails.map(|chips| {
                if waiting && full.is_empty() {
                    div()
                        .relative()
                        .child(chips)
                        .child(clock())
                        .into_any_element()
                } else {
                    chips
                }
            }))
            .children(pasted)
            .children(bubble)
            .children(skill)
            .children(layout)
            .into_any_element()
    }

    /// The skill line under prompt `text` on row `key`, if it starts a
    /// skill: its text is paragraphs of the row's second body, after the
    /// prompt's `pasted` texts.
    fn typed_skill_line(
        &mut self,
        key: &RowKey,
        text: &str,
        pasted: usize,
        instructions: Option<&TimelineRow>,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let RowKey::Item(scope, id) = key else {
            return None;
        };
        // A prompt on its way hasn't started anything yet.
        if self
            .sent
            .iter()
            .any(|p| chasm_model::ItemId::for_action(p.id) == *id)
        {
            return None;
        }
        let typed = self.model.typed_skill(text)?;
        let skill = super::skill::Skill {
            // Past the `/` or `$` it is typed with.
            name: &typed[1..],
            args: None,
            state: super::skill::State::Typed,
            instructions,
        };
        let body = self.select_body(ix, 1);
        let select = Select {
            state: body.state,
            key: (body.body, pasted),
            color: body.color,
            registry: None,
        };
        let open = RowKey::Skill(scope.clone(), id.clone());
        Some(self.skill_line(&skill, &open, key, select, cx))
    }

    /// The contents of the prompt's pasted texts that are open, each under
    /// the chips, its text paragraph of body 1 of row `ix`.
    fn pasted_panels(
        &mut self,
        key: &RowKey,
        attachments: &[chasm_model::Attachment],
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        for (i, a) in attachments.iter().enumerate() {
            let (Some(slot), Some(blob)) = (self.pasted.get_mut(&(key.clone(), i)), a.blob())
            else {
                continue;
            };
            let shown = super::attachments::TextPreview::for_chip(slot, blob, cx);
            let body = self.select_body(ix, 1);
            let select = Select {
                state: body.state,
                key: (body.body, i),
                color: body.color,
                registry: None,
            };
            let text = super::attachments::pasted_body(&shown, Some(select));
            let text = self.capped(key, Well::Pasted(i), text, false, cx);
            out.push(
                super::attachments::pasted_panel(
                    format!("pasted-copy-{i}").into(),
                    blob,
                    &shown,
                    text,
                    None,
                )
                .into_any_element(),
            );
        }
        out
    }

    /// What can be done with prompt `item`, shown while the pointer is on
    /// its row's `group` or while its Copy says it copied: copy its `text`,
    /// rewind to before it if `rewind`, which sends it back to the
    /// composer; then when it was sent. chasmd rewinds only between turns,
    /// so while one runs or waits on the user, Edit from here is dimmed and
    /// says so.
    fn prompt_actions(
        &self,
        item: &Item,
        rewind: Option<chasm_model::ItemId>,
        text: &str,
        group: &SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let of = CopyOf::Prompt(item.id.clone());
        let copied = self.copying(&of).is_some();
        let attachments = match &item.body {
            ItemBody::UserMessage { attachments, .. } => attachments.as_slice(),
            _ => &[],
        };
        let source = chasm_model::async_questions::display(text)
            .unwrap_or_else(|| chasm_model::browser_note::shown_with(text, attachments).to_owned());
        let copy = action_button(
            "copy-prompt",
            if copied { Icon::Check } else { Icon::Copy },
            copied,
        )
        .tooltip_beside(move |_, cx| {
            crate::tooltip::text(if copied { "Copied" } else { "Copy prompt" }, cx)
        })
        .on_click(cx.listener(move |this, _, _, cx| this.copied(of.clone(), source.clone(), cx)));
        let busy = matches!(
            self.status,
            Some(super::model::Status::Working { .. } | super::model::Status::Waiting)
        );
        let edit = rewind.map(|to| {
            let tip = if busy {
                "Edit from here: available when the agent is idle"
            } else {
                "Edit from here: go back to before this prompt and edit it"
            };
            action_button("rewind", Icon::Pencil, false)
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
                .when(busy, |d| d.opacity(0.45).cursor_default())
                .when(!busy, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        this.open_rewind(Some(to.clone()), window, cx)
                    }))
                })
        });
        // With an ID, it keeps its hover state and is drawn again as
        // the pointer comes and goes.
        div()
            .id("prompt-actions")
            .flex()
            .flex_none()
            .items_center()
            .gap(style::r(2.))
            .mb(style::r(2.))
            .when(!copied, |d| Hover::revealed(d, group))
            .child(copy)
            .children(edit)
            // The clock occupies the timestamp's space without moving the actions.
            .child(action_time(item.at_ms).when(
                self.steer_clocks.get(&item.id).is_some_and(Option::is_none),
                |d| d.invisible(),
            ))
            .into_any_element()
    }

    /// Whether the rewind `notice` shows can be undone: nothing was sent
    /// since and no later rewind followed it.
    fn undoable(&self, notice: &chasm_model::ItemId, cx: &App) -> bool {
        let hub = self.hub.read(cx);
        let Some(view) = self.view(hub, &ScopeId::Main {}) else {
            return false;
        };
        let mut seen = false;
        for r in view.rows.values() {
            match &r.item.body {
                _ if r.item.id == *notice => seen = true,
                ItemBody::UserMessage { .. }
                | ItemBody::Notice {
                    notice: Notice::Rewound { .. },
                } if seen => return false,
                _ => {}
            }
        }
        seen
    }

    /// How the runs of plain text in prompt `doc` that mention files or
    /// commands show, by the address of their text in `doc`, which tells
    /// apart runs that read the same.
    pub(super) fn prompt_decorations(
        &self,
        doc: &markup::Document,
        cx: &mut Context<Self>,
    ) -> HashMap<*const u8, Vec<Segment>> {
        let mut runs = Vec::new();
        super::markdown::plain_runs(&doc.blocks, &mut runs);
        // A command is only one at the start of the prompt.
        let first = match doc.blocks.first() {
            Some(markup::Block::Paragraph(spans)) => spans.first().map(|s| s.text.as_ptr()),
            _ => None,
        };
        let mut out = HashMap::new();
        for run in runs {
            let command = first == Some(run.as_ptr());
            if !super::mentions::tokens(run).is_empty() {
                out.insert(run.as_ptr(), self.prompt_segments(run, command, cx));
            }
        }
        out
    }

    /// A sent prompt's text: a mention of a file or folder as a chip
    /// naming it, which opens it, and a command the agent has in its
    /// color.
    /// Without `command`, the text isn't the prompt's start, where a
    /// command would be.
    fn prompt_segments(&self, text: &str, command: bool, cx: &mut Context<Self>) -> Vec<Segment> {
        use super::mentions::{self, Token};
        let mut found = mentions::tokens(text);
        found.retain(|t| command || !matches!(t.kind, Token::Command(_)));
        if found.is_empty() {
            return vec![Segment {
                text: SharedString::from(text.to_owned()),
                ..Segment::default()
            }];
        }
        let listing = self.files_root().and_then(|(root, inside)| {
            let index = crate::files::FileIndex::global(cx);
            Some((index.update(cx, |i, cx| i.paths(&root, cx))?, inside))
        });
        let harness = self.harness();
        let commands: Vec<_> = self.prompt_commands(cx).cloned().collect();
        let commands = &commands[..];
        let plain = |s: &str| Segment {
            text: SharedString::from(s.to_owned()),
            ..Segment::default()
        };
        let mut out = Vec::new();
        let mut at = 0;
        for token in found {
            let segment = match &token.kind {
                Token::Command(typed)
                    if let Some(command) = mentions::command(commands, typed, harness) =>
                {
                    vec![command_chip(
                        &text[token.range.clone()],
                        command.kind == chasm_model::CommandKind::Skill,
                        self.zoom,
                    )]
                }
                Token::Path(path) => {
                    let Some(segments) = self.mention_segments(path, listing.as_ref(), cx) else {
                        continue;
                    };
                    segments
                }
                _ => continue,
            };
            out.push(plain(&text[at..token.range.start]));
            out.extend(segment);
            at = token.range.end;
        }
        out.push(plain(&text[at..]));
        out.retain(|s| !s.text.is_empty());
        out
    }

    /// Mention `path`'s chip in a sent prompt. A click shows a file of
    /// the worktree's `listing` in the changes panel, and opens anything
    /// else in the editor or the file manager.
    fn mention_segments(
        &self,
        path: &str,
        listing: Option<&(crate::files::Paths, String)>,
        cx: &mut Context<Self>,
    ) -> Option<Vec<Segment>> {
        use super::file_mention;
        let facts = self.facts.as_ref()?;
        let home = crate::paths::home_dir();
        let m = file_mention::resolve(path, std::path::Path::new(&facts.cwd), home.as_deref())?;
        let kind = file_mention::kind(&m.path, cx);
        let in_worktree = facts
            .worktree
            .as_ref()
            .zip(listing)
            .and_then(|((w, _), (l, inside))| {
                let rel = super::completion::mentioned(path, inside);
                (!rel.ends_with('/') && l.contains(&rel)).then(|| (w.clone(), rel))
            });
        let me = cx.weak_entity();
        let target = m.path.clone();
        let open: chasm_ui::inline_text::OpenLink = Box::new(move |window, cx| match &in_worktree {
            Some((worktree, rel)) => {
                let open = super::OpenFile {
                    worktree: worktree.clone(),
                    path: rel.clone(),
                    line: None,
                };
                me.update(cx, |_, cx| cx.emit(open)).ok();
            }
            None => {
                window.dispatch_action(Box::new(file_mention::OpenMentioned(target.clone())), cx)
            }
        });
        Some(file_mention::segments(&m, kind, self.zoom, open))
    }

    /// The directories this session runs in, its cwd and its worktree's
    /// root: a `cd` into one of them says nothing a card needs.
    pub(super) fn dirs(&self) -> Vec<String> {
        let Some(facts) = &self.facts else {
            return Vec::new();
        };
        let mut dirs = vec![facts.cwd.clone()];
        dirs.extend(facts.worktree.as_ref().map(|(w, _)| w.path.clone()));
        dirs
    }

    /// How a prompt names the agent that sent it: its worktree's directory
    /// name, else its title.
    fn sender_name(&self, session: chasm_model::SessionId, cx: &App) -> String {
        let Some((super::View::Index(rows), _)) = self.hub.read(cx).view(&self.index.lease) else {
            return "another agent".to_owned();
        };
        let worktree = super::facts::Facts::of(rows, session).and_then(|f| f.worktree);
        let dir = worktree.and_then(|(w, _)| {
            std::path::Path::new(&w.path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        });
        let title = || {
            rows.values().find_map(|r| match r {
                chasm_protocol::Row::Session(s) if s.id == session => s.title.clone(),
                _ => None,
            })
        };
        dir.or_else(title)
            .unwrap_or_else(|| "another agent".to_owned())
    }

    /// Body `part` of row `ix` of the transcript's selection, numbered so
    /// bodies key in reading order.
    pub(super) fn select_body(&self, ix: usize, part: usize) -> SelectBody {
        SelectBody {
            state: self.row_selection().clone(),
            body: ix * 2 + part,
            color: chasm_ui::theme::Palette::dark().selection,
            registry: None,
        }
    }

    /// Paragraph `n` of row `ix`'s first body in the transcript's selection.
    pub(super) fn select_at(&self, ix: usize, n: usize) -> Select {
        let body = self.select_body(ix, 0);
        Select {
            state: body.state,
            key: (body.body, n),
            color: body.color,
            registry: None,
        }
    }

    /// Whether the press now ending was a drag, which a click on a header
    /// then doesn't fold.
    pub(super) fn dragged(&self, cx: &App) -> bool {
        self.pressed_selection().read(cx).moved()
    }

    pub(super) fn markdown(&mut self, item: &Item, text: &str, ix: usize) -> AnyElement {
        let streaming = item.status == ItemStatus::Streaming;
        let styles = (self.markup.clone(), self.markup_plain.clone());
        let body = self.markdown_body(&item.id, streaming, text, ix, styles);
        text_end(body, item.status, true).into_any_element()
    }

    /// `text` as Markdown under cache key `id`, styled `(settled, tail)`:
    /// the settled blocks, then, while `streaming`, the last chunk as the
    /// tail, which is still being written.
    pub(super) fn markdown_body(
        &mut self,
        id: &chasm_model::ItemId,
        streaming: bool,
        text: &str,
        ix: usize,
        (settled, plain): (Rc<MarkupStyle>, Rc<MarkupStyle>),
    ) -> Div {
        let parsed = self.markdown.get(id, text, streaming);
        let mut body = div().flex().flex_col().w_full();
        if !parsed.settled.blocks.is_empty() {
            body = body.child(chasm_markup_view::render(
                &parsed.settled,
                &settled,
                ElementId::Name("md".into()),
                Some(self.select_body(ix, 0)),
            ));
        }
        if let Some(tail) = &parsed.tail {
            // The gap the whole document would have between these blocks.
            let gap = match tail.blocks.first() {
                Some(next) => {
                    settled.gap_before(next, parsed.settled.blocks.last(), settled.block_gap)
                }
                None => px(0.),
            };
            body = body.child(div().pt(gap).child(chasm_markup_view::render(
                tail,
                &plain,
                ElementId::Name("md-tail".into()),
                Some(self.select_body(ix, 1)),
            )));
        }
        body
    }

    /// Part `n` of reply `item`'s `text`, as row `ix`; the last has the
    /// caret, or the note on a reply cut off, under it, or, if the reply
    /// `ends_turn`, its actions. Where the row carries only the
    /// start of the reply, `total` bytes long whole, the last part is
    /// followed by a button that reads the rest, and once read all of it
    /// is drawn.
    #[allow(clippy::too_many_arguments)]
    fn text_part(
        &mut self,
        item: &Item,
        text: &str,
        total: Option<u64>,
        n: usize,
        ends_turn: bool,
        ix: usize,
        me: &WeakEntity<ChatView>,
        cx: &App,
    ) -> AnyElement {
        let (text, cut) = self.outputs.reply_text(&item.id, text, total);
        // As much of it as is let out yet.
        let shown = self.reveals.shown(&item.id, text, item.status);
        let (text, status) = (shown.text, shown.status);
        let streaming = status == ItemStatus::Streaming;
        // Parsed as the rows were projected, unless dropped since.
        let parsed = (self.markdown.peek(&item.id))
            .unwrap_or_else(|| self.markdown.get(&item.id, text, streaming));
        let parts = &parsed.parts;
        let last = n + 1 >= parts.len();
        let fade = (streaming && !cx.reduce_motion())
            .then(|| self.reveals.fade(&item.id, text, self.frame_at))
            .flatten()
            .and_then(|alphas| {
                // The characters of the parts after this one, as far back
                // as the fade reaches.
                let mut after = 0;
                for part in parts.iter().skip(n + 1).rev() {
                    if after >= alphas.len() {
                        break;
                    }
                    after += (chasm_markup_view::part_texts(parsed.block(part), part.part).iter())
                        .map(|t| t.chars().count())
                        .sum::<usize>();
                }
                Fade { alphas, after: 0 }.before(after)
            });
        #[cfg(test)]
        if last && streaming {
            self.last_fade = fade
                .as_ref()
                .map(|fade| (fade.alphas[0], self.reveals.caret()));
        }
        let mut body = div().flex().flex_col().w_full();
        // While it streams, the caret follows the last part's last word.
        let mut caret_inline = false;
        if let Some(part) = parts.get(n) {
            caret_inline = streaming
                && last
                && self.reveals.caret()
                && chasm_markup_view::ends_in_text(parsed.block(part), part.part);
            // The tail may still change, so it isn't highlighted yet.
            let style = if part.tail {
                &self.markup_plain
            } else {
                &self.markup
            };
            body = body.child(chasm_markup_view::render_part(
                parsed.block(part),
                parsed.prev(part),
                part.part,
                style,
                ElementId::Name("md".into()),
                Some(self.select_body(ix, 0)),
                caret_inline.then(|| ui::inline_caret(self.zoom)),
                fade,
            ));
        }
        if last {
            body = text_end(body, status, !caret_inline && self.reveals.caret());
            if let Some((total, loading, failed)) = cut {
                body = body.child(cut_note(&item.id, total, loading, failed, me));
            }
            let latest = self.latest_reply.as_ref() == Some(&item.id);
            // Without turns to tell which reply ends one, the latest does.
            let ends_turn = ends_turn || (latest && item.turn.is_none());
            if ends_turn
                && status == ItemStatus::Complete
                && let Some(actions) = self.reply_actions(item, total, None, !latest, me)
            {
                // Every turn's reply keeps its actions' room, shown or
                // not, and in a chat that doesn't take input, so no reply
                // changes height once its turn is over. The latest shows
                // them; an earlier one, under the pointer.
                let active = self.mode == super::Mode::Active;
                let actions = match active && (latest || self.actions_shown(&item.id)) {
                    true => actions,
                    false => div().h(style::r(REPLY_ACTIONS_H)),
                };
                body = body.child(actions.mt(style::space::S4).ml(style::r(-4.)));
                if active {
                    return div()
                        .id("reply")
                        .when(latest, |d| d.debug_selector(|| "latest-reply".to_owned()))
                        .on_hover(self.reply_hover(item, me))
                        .child(body)
                        .into_any_element();
                }
            }
        }
        body.into_any_element()
    }

    /// The status row, `row`, below everything else: what the running
    /// turn is doing; once it is over, what the reply that ends it offers,
    /// then how it ended, unless its fold says so. It keeps one height
    /// from a prompt's send to the next, so a turn's end moves nothing.
    fn foot(
        &self,
        row: &Row,
        status: Status,
        me: &WeakEntity<ChatView>,
        cx: &gpui::App,
    ) -> AnyElement {
        let (outcome, ms) = match status {
            Status::Working { since_ms, prior_ms } => {
                return working_line(since_ms, prior_ms).into_any_element();
            }
            Status::Waiting => return status_row().child("Waiting for you").into_any_element(),
            Status::Ended { outcome, ms, .. } => (outcome, ms),
        };
        let ended = match outcome {
            Outcome::Completed => row.worked.map(|ms| ended_text(outcome, Some(ms))),
            _ => Some(ended_text(outcome, ms)),
        };
        // In a chat that doesn't take input, the reply offers nothing.
        let active = self.mode == super::Mode::Active;
        let hub = self.hub.read(cx);
        let actions = (row.members.first())
            .filter(|_| active)
            .and_then(|id| self.view(hub, &ScopeId::Main {})?.get(id))
            .and_then(|reply| {
                self.reply_actions(&reply.item, reply.text_total, ended.clone(), true, me)
            });
        match actions {
            Some(actions) => status_row()
                .pl_0()
                .child(actions.ml(style::r(-4.)))
                .into_any_element(),
            None => status_row()
                .text_color(style::faint())
                .children(ended)
                .into_any_element(),
        }
    }

    /// Whether an earlier reply's actions show: while the pointer is on
    /// the reply, while the session forks from it, or while its Copy says
    /// it copied.
    fn actions_shown(&self, id: &chasm_model::ItemId) -> bool {
        [&self.reply_hovered, &self.forking]
            .iter()
            .any(|h| h.as_ref() == Some(id))
            || self.copying(&CopyOf::Reply(id.clone())).is_some()
    }

    /// Notes the pointer entering or leaving reply `item`.
    fn reply_hover(
        &self,
        item: &Item,
        me: &WeakEntity<ChatView>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        let (me, id) = (me.clone(), item.id.clone());
        move |hovered: &bool, _: &mut Window, cx: &mut App| {
            me.update(cx, |this, cx| {
                let slot = &mut this.reply_hovered;
                if *hovered {
                    *slot = Some(id.clone());
                } else if slot.as_ref() == Some(&id) {
                    *slot = None;
                } else {
                    return;
                }
                cx.notify();
            })
            .ok();
        }
    }

    /// What can be done with a complete reply, in a row
    /// [`REPLY_ACTIONS_H`] high, scaled with the text: copy its Markdown
    /// source, fork the session from it in the main conversation where the
    /// agent can continue from there, and quote it in the draft; then when
    /// it came, and `after` it, if given.
    fn reply_actions(
        &self,
        item: &Item,
        total: Option<u64>,
        after: Option<String>,
        fade: bool,
        me: &WeakEntity<ChatView>,
    ) -> Option<Div> {
        let ItemBody::AssistantText { text, resume_at } = &item.body else {
            return None;
        };
        if item.status != ItemStatus::Complete || text.trim().is_empty() {
            return None;
        }
        // Where the row has only the start of the reply, copying reads the
        // whole first.
        let of = match total {
            Some(_) => CopyOf::Output(item.id.clone()),
            None => CopyOf::Reply(item.id.clone()),
        };
        let copied = self.copying(&of).is_some();
        let (source, copier) = (text.clone(), me.clone());
        let copy = action_button(
            "copy-reply",
            if copied { Icon::Check } else { Icon::Copy },
            copied,
        )
        .debug_selector(|| "copy-reply".to_owned())
        .tooltip_beside(move |_, cx| {
            crate::tooltip::text(if copied { "Copied" } else { "Copy reply" }, cx)
        })
        .on_click(move |_, _, cx| {
            let (of, source) = (of.clone(), source.clone());
            copier
                .update(cx, |this, cx| match (&of, total) {
                    (CopyOf::Output(id), Some(total)) => {
                        let whole = super::output::whole_text(total);
                        this.copy_output(id.clone(), Some(whole), &source, cx)
                    }
                    _ => this.copied(of, source, cx),
                })
                .ok();
        });
        let fork = (resume_at.is_some() && item.scope == (ScopeId::Main {})).then(|| {
            let (id, me) = (item.id.clone(), me.clone());
            action_button("fork", Icon::Fork, false)
                .tooltip_beside(|_, cx| {
                    crate::tooltip::text(
                        "Fork from here: start a new session with the conversation up to here",
                        cx,
                    )
                })
                .on_click(move |_, _, cx| {
                    me.update(cx, |_, cx| cx.emit(super::ForkRequested { at: id.clone() }))
                        .ok();
                })
        });
        let (quoted, quoter) = (text.clone(), me.clone());
        let quote = action_button("quote-reply", Icon::Quote, false)
            .tooltip_beside(|_, cx| crate::tooltip::text("Quote in reply", cx))
            .on_click(move |_, window, cx| {
                quoter
                    .update(cx, |this, cx| {
                        let quote = markup::quote::blockquote(quoted.trim());
                        this.append_quote(&quote, window, cx)
                    })
                    .ok();
            });
        let row = div()
            .flex()
            .items_center()
            .gap(style::r(2.))
            .child(copy)
            .children(fork)
            .child(quote)
            .child(action_time(item.at_ms))
            .children(after.map(|after| {
                // The row's gap and this make the dot's space before it.
                dotted(after, style::faint())
                    .flex_none()
                    .ml(style::r(2.))
                    .ty(style::ty::CAPTION)
            }));
        // The latest reply's actions are already visible in the status
        // row when a send moves them onto the reply.
        Some(row.when(fade, |row| {
            let shown = SharedString::from(format!("reply-actions-{:?}", item.id));
            Hover::appearing(row.child(Hover::appearance(shown.clone())), &shown)
        }))
    }

    /// Time from the first printable output, even if the card is open or
    /// offscreen. Dropping a finished call's entry cancels its timer.
    pub(super) fn sync_live_tails(&mut self, cx: &Context<Self>) {
        self.live_tails
            .retain(|id, _| self.model.streaming_calls.contains_key(id));
        for (id, scope) in &self.model.streaming_calls {
            if self.live_tails.contains_key(id) {
                continue;
            }
            let Some(row) = self.view(self.hub.read(cx), scope).and_then(|v| v.get(id)) else {
                continue;
            };
            if let ItemBody::ToolCall {
                live_tail: Some(tail),
                ..
            } = &row.item.body
                && !markup::terminal::plain_output(tail).trim().is_empty()
            {
                let wait = cx.background_executor().timer(LIVE_TAIL_DELAY);
                let call = id.clone();
                let task = cx.spawn(async move |this, cx| {
                    wait.await;
                    this.update(cx, |this, cx| this.reveal_live_tail(call, cx))
                        .ok();
                });
                self.live_tails.insert(id.clone(), Some(task));
            }
        }
    }

    fn reveal_live_tail(&mut self, call: chasm_model::ItemId, cx: &mut Context<Self>) {
        let Some(timer) = self.live_tails.get_mut(&call) else {
            return;
        };
        *timer = None;
        // The item revision hasn't changed. Find the card anew: a live
        // row keeps its key as its first member changes.
        if let Some(ix) = self.rows.iter().position(|row| match &row.key {
            RowKey::Live(..) => row.members.first() == Some(&call),
            RowKey::Item(_, id) => *id == call,
            _ => false,
        }) {
            self.list.remeasure_items(ix..ix + 1);
            cx.notify();
        } else if self.agent_pane_remeasure(&call) {
            cx.notify();
        }
    }

    /// A tool call's card; open, its header's argument and its wells are
    /// paragraphs of row `ix`'s selection.
    fn tool(
        &mut self,
        key: &RowKey,
        row: &TimelineRow,
        ix: usize,
        under_run: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = &row.item;
        let ItemBody::ToolCall {
            tool,
            name,
            input,
            result,
            live_tail,
            ended_ms,
        } = &item.body
        else {
            return div().into_any_element();
        };
        if *tool == ToolKind::Agents {
            return self.agents_line(key, row, cx);
        }
        let dirs = self.dirs();
        let state = self.call_state(item.status, result.as_ref());
        let patch = Patch::of(&item.body);
        let summary = patch.as_ref().map(|p| p.summary(state));
        // Its input still streams in, so it hasn't started running.
        let pending = state == ToolState::Running && item.status == ItemStatus::Streaming;
        let still = !opens(*tool, state, result.as_ref());
        let open = self.model.is_open(key) && !still;
        // Opened under its own run's row, a command's header leaves its
        // text to that row and the well.
        let hides_command = under_run && open && *tool == ToolKind::Bash;
        // Under its own run's row, an MCP call's header leaves its name to
        // that row.
        let hides_name = under_run && *tool == ToolKind::Mcp;
        let edit = Edit {
            id: &item.id,
            rev: row.rev,
            cumulative: None,
            tool: *tool,
            input,
            result: result.as_ref(),
        };
        let text = |text: String, color: Rgba| div().text_color(color).child(text);
        let diffed = match tool {
            ToolKind::Edit | ToolKind::Write => self.diffs.counts(&edit),
            _ => None,
        };
        // Status reads in gray; only the slot's icon is coloured.
        let took = |what: String| match ended_ms {
            Some(end) => format!("{what}{DOT}{}", whole_secs(*end - item.at_ms)),
            None => what,
        };
        let annotation = match state {
            ToolState::Running if pending => text("Preparing".to_owned(), style::faint()),
            ToolState::Running => ticking(
                ElementId::Name(format!("tool-time-{}", item.id).into()),
                item.at_ms,
                |ms| match ms {
                    ..2000 => "Running".to_owned(),
                    _ => format!("Running{DOT}{}", whole_secs(ms)),
                },
            ),
            ToolState::Interrupted => text(took("Interrupted".to_owned()), style::faint()),
            ToolState::Failed => {
                let what = match result.as_ref().and_then(|r| r.exit_code) {
                    Some(code) if code != 0 => format!("Exit {code}"),
                    _ => "Failed".to_owned(),
                };
                text(took(what), style::faint())
            }
            // An edit shows what it changed: "+3 −1", or "+3".
            ToolState::Done if let Some((added, removed)) = diffed => div()
                .flex()
                .gap(style::space::S4)
                .child(text(format!("+{added}"), style::run()))
                .when(removed > 0, |d| {
                    d.child(text(format!("−{removed}"), style::fail()))
                }),
            ToolState::Done if patch.is_some() => div(),
            ToolState::Done if still => text(took("No output".to_owned()), style::faint()),
            // A tool search says what it found.
            ToolState::Done if name == TOOL_SEARCH => {
                let found = result.as_ref().map_or(0, |r| {
                    let none = r.preview.starts_with("No matching");
                    if none { 0 } else { printed(&r.preview).len() }
                });
                let what = match found {
                    0 => "No match".to_owned(),
                    1 => "1 tool".to_owned(),
                    n => format!("{n} tools"),
                };
                text(what, style::faint())
            }
            ToolState::Done => {
                let n = result.as_ref().map_or(0, |r| printed(&r.preview).len());
                let lines = format!("{n} line{}", if n == 1 { "" } else { "s" });
                // A command says how long it took.
                let lines = if *tool == ToolKind::Bash {
                    took(lines)
                } else {
                    lines
                };
                text(lines, style::faint())
            }
        };
        let outcome = match state {
            ToolState::Running | ToolState::Done => None,
            ToolState::Failed => Some(
                icon(Icon::X, style::icon::I11)
                    .text_color(style::fail())
                    .into_any_element(),
            ),
            ToolState::Interrupted => Some(
                icon(Icon::Square, style::icon::I12)
                    .text_color(style::wait())
                    .into_any_element(),
            ),
        };
        let slot = self.glyph_slot(&item.id, state == ToolState::Running, outcome, cx);
        let head_group = group_name("tool-head", key);
        // A command copies as it was run, lines and all.
        let command = (*tool == ToolKind::Bash)
            .then(|| input.get("command").and_then(|c| c.as_str()))
            .flatten()
            .filter(|c| !c.is_empty())
            .map(|command| {
                let (id, command) = (item.id.clone(), command.to_owned());
                self.copy_button(
                    "copy-command",
                    &head_group,
                    CopyOf::Command(item.id.clone()),
                    move |this, cx| this.copied(CopyOf::Command(id.clone()), command.clone(), cx),
                    cx,
                )
            });
        let header = div()
            .id("tool")
            .debug_selector(|| "tool-head".to_owned())
            .group(head_group.clone())
            .child(Hover::probe(head_group.clone()))
            .flex()
            .items_center()
            .gap_2()
            .h(style::height::H28)
            .px(style::space::S10)
            .when(!still, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(style::panel()))
                    .on_click(cx.listener(toggle(key)))
            })
            .when(open, |d| d.bg(style::panel()))
            // A row that doesn't open keeps the chevron's width, so its
            // command lines up with the rows around it.
            .child(if still {
                div().flex_none().size(style::icon::I12).into_any_element()
            } else {
                ui::chevron(open, style::icon::I12).into_any_element()
            })
            .child(slot)
            // A card that doesn't open has nothing below its header to
            // open for, so its header is selectable as an open one's.
            .when(!hides_name, |d| {
                let name = summary.as_deref().unwrap_or(name);
                d.child(if open || still {
                    selectable_tool_name(*tool, name, self.select_at(ix, 0))
                } else {
                    tool_name(*tool, name)
                })
            })
            .child(if hides_command || patch.is_some() {
                // The header already names the work. Its details are below.
                div().flex_1()
            } else if open || still {
                selectable_tool_summary(*tool, input, &dirs, self.select_at(ix, 1))
            } else {
                tool_summary(*tool, input, &dirs)
            })
            .children(command)
            .child(annotation.flex_none().ty(style::ty::CAPTION));
        let mut card = div()
            .flex()
            .flex_col()
            .border_1()
            .border_color(style::border())
            .rounded(style::radius::R8)
            .overflow_hidden()
            .child(header);
        if open {
            let live = live_tail.as_deref().filter(|_| state == ToolState::Running);
            card = card.children(self.tool_details(
                key,
                name,
                &edit,
                patch.as_ref(),
                state,
                pending,
                live,
                ix,
                cx,
            ));
        } else if state == ToolState::Running
            && matches!(self.live_tails.get(&item.id), Some(None))
            && let Some(tail) = live_tail.as_deref().map(|t| last_printed(t, 2))
            && !tail.is_empty()
        {
            card = card.child(live_tail_well(tail));
        }
        card.into_any_element()
    }

    /// A run's latest call while its turn runs, as its card, with the
    /// thought after it, if any, as a line below.
    fn live(
        &mut self,
        scope: &ScopeId,
        call: &TimelineRow,
        thought: Option<&TimelineRow>,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The card opens as the call does wherever else it shows.
        let key = RowKey::Item(scope.clone(), call.item.id.clone());
        let card = self.tool(&key, call, ix, false, cx);
        let Some(Item {
            id: thought_id,
            body: ItemBody::Reasoning { text },
            status,
            ..
        }) = thought.map(|t| &t.item)
        else {
            return card;
        };
        let words = thought_line(text);
        let brain = icon(Icon::Brain, style::icon::I12)
            .text_color(style::faint())
            .into_any_element();
        let streaming = *status == ItemStatus::Streaming;
        let glyph = self.glyph_slot(thought_id, streaming, Some(brain), cx);
        div()
            .flex()
            .flex_col()
            .child(card)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(style::height::H24)
                    .mt(style::space::S2)
                    .ml(style::r(7.))
                    .pl(style::r(14.))
                    .border_l_1()
                    .border_color(style::border())
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(glyph)
                    .child(ellipsis(words).italic()),
            )
            .into_any_element()
    }

    /// An item's status glyph in one fixed slot, so what follows stays put:
    /// a spinner while it runs, then `outcome`, if any. A spinner this view
    /// sees appear fades in, and one it sees end fades into `outcome`.
    pub(super) fn glyph_slot(
        &mut self,
        id: &chasm_model::ItemId,
        running: bool,
        outcome: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let changed = match self.glyphs.get(id) {
            Some(&(was, at)) if was == running => Some(at),
            Some(_) => {
                let now = std::time::Instant::now();
                self.glyphs.insert(id.clone(), (running, now));
                Some(now)
            }
            None if running => {
                let now = std::time::Instant::now();
                self.glyphs.insert(id.clone(), (true, now));
                Some(now)
            }
            // It ended before this view drew it.
            None => None,
        };
        let changed =
            changed.filter(|at| !cx.reduce_motion() && at.elapsed() < style::motion::GLYPH);
        let slot = div().flex_none().relative().size(style::icon::I12);
        // Spinners are drawn by the view's spinner layer, so they fade
        // only through an ink frame, not a div's opacity.
        let layer = |glyph: AnyElement, opacity: f32| {
            div().absolute().inset_0().child(crate::icons::ink_frame(
                opacity,
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(glyph),
            ))
        };
        let spinner = || ui::spinner(style::icon::I10, style::run());
        let Some(at) = changed else {
            let glyph = if running { Some(spinner()) } else { outcome };
            return slot
                .children(glyph.map(|g| layer(g, 1.)))
                .into_any_element();
        };
        let t = ui::ease_out(at.elapsed().as_secs_f32() / style::motion::GLYPH.as_secs_f32());
        let layers = if running {
            vec![layer(spinner(), t)]
        } else {
            let mut layers = vec![layer(spinner(), 1. - t)];
            layers.extend(outcome.map(|o| layer(o, t)));
            layers
        };
        // The animation only asks for frames: each draws the fade as far
        // along as the clock is.
        slot.children(layers)
            .with_animation(
                ElementId::Name(format!("glyph-{id}-{running}").into()),
                gpui::Animation::new(style::motion::GLYPH),
                |el, _| el,
            )
            .into_any_element()
    }

    /// Several tool calls as one sentence; open, the calls follow as rows.
    /// While any runs, the header names it instead, with how long it has
    /// run and how many are done, and its last line shows below.
    fn run(
        &mut self,
        key: &RowKey,
        members: &[&TimelineRow],
        worked: Option<i64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.model.is_open(key);
        let dirs = self.dirs();
        // A fold sums up the subagents it holds too.
        let sentence = run_sentence(members, self.harness(), self.calls_cut());
        let denied = crate::dev_control::targets_enabled()
            && members.iter().any(|m| {
                matches!(
                    m.item.body,
                    ItemBody::Request {
                        req: Request::Approval { .. },
                        resolution: Some(Resolution::Denied { .. }),
                        ..
                    }
                )
            });
        // Thoughts in the run show only when it opens.
        let members: Vec<&TimelineRow> = (members.iter().copied())
            .filter(|m| matches!(m.item.body, ItemBody::ToolCall { .. }))
            .collect();
        let members = members.as_slice();
        let states: Vec<ToolState> = members
            .iter()
            .map(|m| match &m.item.body {
                ItemBody::ToolCall { result, .. } => {
                    self.call_state(m.item.status, result.as_ref())
                }
                _ => ToolState::Done,
            })
            .collect();
        let count = |state| states.iter().filter(|s| **s == state).count();
        let interrupted = count(ToolState::Interrupted);
        let running: Vec<&Item> = members
            .iter()
            .zip(&states)
            .filter(|(_, s)| **s == ToolState::Running)
            .map(|(m, _)| &m.item)
            .collect();
        let counts =
            |line: Div| {
                line.children((interrupted > 0).then(|| {
                    dotted(format!("{interrupted} interrupted"), style::wait()).flex_none()
                }))
            };
        let Some(first) = running.first() else {
            let line = div().flex().items_center().min_w_0();
            // A finished turn says how long it worked, then what it ran;
            // one call names what it did, as a run's sentence would only
            // count it.
            let line = match (worked, members) {
                (Some(ms), _) => line
                    .child(
                        div()
                            .flex_none()
                            .child(format!("Worked for {}", super::dock::duration(ms / 1000))),
                    )
                    .child(dotted(ellipsis(lowercase_first(&sentence)), style::faint()).min_w_0()),
                (None, [one]) => line.child(what_call_did(one, states[0], &dirs)),
                (None, _) => line.child(ellipsis(sentence)),
            };
            return fold_header(open, cx.listener(toggle(key)))
                .child(counts(line))
                .when(denied && !open, |d| {
                    d.child(crate::dev_control::target("approval-fold"))
                })
                .into_any_element();
        };
        let done = count(ToolState::Done);
        let since_ms = running.iter().map(|i| i.at_ms).min().unwrap_or(first.at_ms);
        let what = match running.as_slice() {
            [one] => {
                let ItemBody::ToolCall {
                    tool, name, input, ..
                } = &one.body
                else {
                    unreachable!("a run holds tool calls");
                };
                if let Some(patch) = Patch::of(&one.body) {
                    div().child(patch.summary(ToolState::Running))
                } else if *tool == ToolKind::Agents {
                    div()
                        .min_w_0()
                        .child(ellipsis(agents_call(name, input, true)))
                } else {
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S5)
                        .min_w_0()
                        .child(div().flex_none().child(tool_verb(*tool)))
                        .child(
                            ellipsis(match tool {
                                ToolKind::Mcp => tool_title(name),
                                _ => tool_arg(*tool, input, &dirs),
                            })
                            .ty(style::ty::CAPTION.mono())
                            .text_color(style::soft()),
                        )
                }
            }
            many => {
                let commands = many.iter().all(|i| {
                    matches!(
                        i.body,
                        ItemBody::ToolCall {
                            tool: ToolKind::Bash,
                            ..
                        }
                    )
                });
                let what = if commands { "commands" } else { "tools" };
                div()
                    .min_w_0()
                    .child(format!("Running {} {what}", many.len()))
            }
        };
        // The time shows from two seconds, taking no room before.
        let time = div().flex_none().text_color(style::run()).with_animation(
            ElementId::Name(format!("run-time-{}", first.id).into()),
            gpui::Animation::new(std::time::Duration::from_secs(1))
                .repeat()
                .with_max_fps(1.),
            move |el, _| match crate::sidebar::now_ms() - since_ms {
                ms @ 2000.. => el.ml(style::space::S8).child(whole_secs(ms)),
                _ => el,
            },
        );
        let spinner = ui::spinner(style::icon::I11, style::run());
        let header = foldable(fold_row(spinner), cx.listener(toggle(key))).child(counts(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .child(what)
                .child(time)
                .children(
                    (done > 0).then(|| dotted(format!("{done} done"), style::faint()).flex_none()),
                ),
        ));
        // One line under the header: what the call printed last, or the
        // commands when several run.
        let lines: Vec<String> = match running.as_slice() {
            [one] => match &one.body {
                ItemBody::ToolCall {
                    live_tail: Some(tail),
                    ..
                } => last_printed(tail, 1),
                _ => Vec::new(),
            },
            many => many
                .iter()
                .filter_map(|i| match &i.body {
                    body if let Some(patch) = Patch::of(body) => {
                        Some(patch.summary(ToolState::Running))
                    }
                    ItemBody::ToolCall {
                        tool: ToolKind::Bash,
                        input,
                        ..
                    } => Some(format!("$ {}", tool_arg(ToolKind::Bash, input, &dirs))),
                    ItemBody::ToolCall {
                        tool: ToolKind::Agents,
                        name,
                        input,
                        ..
                    } => Some(agents_call(name, input, true)),
                    ItemBody::ToolCall {
                        tool, name, input, ..
                    } => Some(format!(
                        "{} {}",
                        tool_verb(*tool),
                        match tool {
                            ToolKind::Mcp => tool_title(name),
                            _ => tool_arg(*tool, input, &dirs),
                        }
                    )),
                    _ => None,
                })
                .collect(),
        };
        div()
            .flex()
            .flex_col()
            .child(header)
            .when(!open && !lines.is_empty(), |d| {
                d.child(
                    div()
                        .my(style::space::S2)
                        .ml(style::r(7.))
                        .pl(style::r(14.))
                        .border_l_1()
                        .border_color(style::border())
                        .ty(style::ty::CAPTION.code())
                        .text_color(style::muted())
                        .children(lines.into_iter().map(ellipsis)),
                )
            })
            .into_any_element()
    }
}

/// The name of a hover group of `row`, `what` it is: unique among those on
/// screen, as a fade needs, which a name shared by every row isn't.
fn group_name(what: &str, row: &RowKey) -> SharedString {
    format!("{what}-{row:?}").into()
}

fn is_call(row: &TimelineRow) -> bool {
    matches!(row.item.body, ItemBody::ToolCall { .. })
}

fn is_thought(row: &TimelineRow) -> bool {
    matches!(row.item.body, ItemBody::Reasoning { .. })
}

/// What separates a call's status from its time.
pub(super) const DOT: &str = " · ";

/// `ms` in whole seconds, as `9s` or `3m 05s`; under half a second, `<1s`.
pub(super) fn whole_secs(ms: i64) -> String {
    match (ms.max(0) + 500) / 1000 {
        0 => "<1s".to_owned(),
        secs => super::dock::duration(secs),
    }
}

/// `label` of the time since `since_ms`, gray, kept current each second.
pub(super) fn ticking(
    id: ElementId,
    since_ms: i64,
    label: impl Fn(i64) -> String + 'static,
) -> Div {
    div().child(
        div().flex_none().text_color(style::faint()).with_animation(
            id,
            gpui::Animation::new(std::time::Duration::from_secs(1))
                .repeat()
                .with_max_fps(1.),
            move |el, _| el.child(label(crate::sidebar::now_ms() - since_ms)),
        ),
    )
}

/// What a finished call did, as a run of it alone names it: a verb, then
/// its argument in code.
fn what_call_did(row: &TimelineRow, state: ToolState, dirs: &[String]) -> Div {
    let ItemBody::ToolCall {
        tool, name, input, ..
    } = &row.item.body
    else {
        return div();
    };
    let failed = row.item.status == ItemStatus::Interrupted
        || matches!(state, ToolState::Failed | ToolState::Interrupted);
    if *tool == ToolKind::Agents {
        return div()
            .min_w_0()
            .child(ellipsis(agents_call(name, input, false)));
    }
    if let Some(patch) = Patch::of(&row.item.body) {
        return div().child(patch.summary(state));
    }
    step_line(
        done_verb(*tool, name, failed),
        call_arg(*tool, name, input, dirs),
    )
}

/// What a finished call of `tool` named `name` did, as a past-tense verb.
fn done_verb(tool: ToolKind, name: &str, failed: bool) -> &'static str {
    match tool {
        ToolKind::Agents => "Managed",
        ToolKind::Other if name == TOOL_SEARCH => "Looked up",
        ToolKind::Bash => "Ran",
        ToolKind::Read => "Read",
        ToolKind::Edit | ToolKind::Write if failed => "Tried to edit",
        ToolKind::Edit | ToolKind::Write => "Edited",
        ToolKind::Glob | ToolKind::Grep | ToolKind::WebSearch => "Searched",
        ToolKind::WebFetch => "Fetched",
        ToolKind::Skill => "Used",
        ToolKind::Mcp | ToolKind::Other => "Called",
    }
}

/// A call as one line: what it does or did, then what on.
fn step_line(verb: &'static str, arg: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .min_w_0()
        .child(div().flex_none().child(verb))
        .child(
            ellipsis(arg)
                .ty(style::ty::CAPTION.mono())
                .text_color(style::soft()),
        )
}

/// What a running call of `tool` is doing, as a folded run names it.
fn tool_verb(tool: ToolKind) -> &'static str {
    match tool {
        ToolKind::Bash => "Running",
        ToolKind::Read => "Reading",
        ToolKind::Edit => "Editing",
        ToolKind::Write => "Writing",
        ToolKind::Glob | ToolKind::Grep | ToolKind::WebSearch => "Searching",
        ToolKind::WebFetch => "Fetching",
        ToolKind::Skill => "Loading",
        ToolKind::Mcp => "Calling",
        ToolKind::Agents => "Managing",
        ToolKind::Other => "Working on",
    }
}

/// What a run's row names a call by: the tool of an MCP call or another
/// tool Chasm doesn't know, else what the call works on.
fn call_arg(tool: ToolKind, name: &str, input: &serde_json::Value, dirs: &[String]) -> String {
    match tool {
        ToolKind::Mcp => tool_title(name),
        ToolKind::Other if name != TOOL_SEARCH => name.to_owned(),
        _ => tool_arg(tool, input, dirs),
    }
}

/// The lines of `output` that print something, as a terminal shows them:
/// each line as last drawn, without escape sequences, trimmed.
fn printed(output: &str) -> Vec<String> {
    markup::terminal::plain_output(output)
        .lines()
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

/// The last `n` lines `output` printed.
fn last_printed(output: &str, n: usize) -> Vec<String> {
    let lines = printed(output);
    lines[lines.len().saturating_sub(n)..].to_vec()
}

/// A running call's last two lines (`.ttail`), in a well two lines high
/// however many it has, so it doesn't grow line by line.
fn live_tail_well(lines: Vec<String>) -> Div {
    let line = style::ty::CAPTION.code().line;
    div()
        .debug_selector(|| "live-tail".to_owned())
        .flex()
        .flex_col()
        .h(gpui::Rems(line.0 * 2. + style::r(9.).0))
        .pt(style::space::S4)
        .px(style::space::S10)
        .border_t_1()
        .border_color(style::border())
        .bg(style::well())
        .ty(style::ty::CAPTION.code())
        .text_color(style::muted())
        .children(lines.into_iter().map(ellipsis))
}

/// A tool call's name, as its header shows it: Claude's `ToolSearch` by
/// what it does.
pub(crate) fn tool_name(tool: ToolKind, name: &str) -> Div {
    tool_name_box().child(SharedString::from(tool_call_title(tool, name)))
}

/// [`tool_name`] selectable as `select`.
fn selectable_tool_name(tool: ToolKind, name: &str, select: Select) -> Div {
    tool_name_box().child(plain(tool_call_title(tool, name)).selectable(Some(select)))
}

pub(super) fn tool_name_box() -> Div {
    div()
        .flex_none()
        .font_weight(FontWeight::SEMIBOLD)
        .ty(style::ty::LABEL)
        .text_color(style::soft())
}

/// A recognized built-in tool's stable label, independent of its harness.
pub(super) fn tool_call_title(tool: ToolKind, name: &str) -> String {
    match tool {
        ToolKind::Bash => "Bash".to_owned(),
        ToolKind::Read => "Read".to_owned(),
        ToolKind::Edit => "Edit".to_owned(),
        ToolKind::Write => "Write".to_owned(),
        ToolKind::Glob if matches!(name, "ls" | "List") => "List".to_owned(),
        ToolKind::Glob => "Glob".to_owned(),
        ToolKind::Grep => "Grep".to_owned(),
        ToolKind::WebFetch => "WebFetch".to_owned(),
        ToolKind::WebSearch => "WebSearch".to_owned(),
        _ => tool_title(name),
    }
}

/// A tool's name as its card's header shows it: an MCP tool's as its
/// server and tool, "github · list issues".
pub(super) fn tool_title(name: &str) -> String {
    match name {
        TOOL_SEARCH => "tool search".to_owned(),
        _ => mcp_title(name).unwrap_or_else(|| name.to_owned()),
    }
}

/// The server and tool an MCP tool `name` names, in words: Claude's and
/// Codex's `mcp__<server>__<tool>`, or agy's and Pi's `mcp_<tool>`, which
/// may run the server into the tool. `None` for a tool not from MCP.
pub(super) fn mcp_title(name: &str) -> Option<String> {
    let words = |s: &str| s.replace(['_', '-'], " ").trim().to_owned();
    if let Some(rest) = name.strip_prefix("mcp__") {
        let (server, tool) = rest.split_once("__")?;
        // Claude names a claude.ai connector's server `claude_ai_<name>`.
        let server = server.strip_prefix("claude_ai_").unwrap_or(server);
        let (server, tool) = (words(server), words(tool));
        return (!server.is_empty() && !tool.is_empty()).then(|| format!("{server}{DOT}{tool}"));
    }
    let tool = words(name.strip_prefix("mcp_")?);
    (!tool.is_empty()).then_some(tool)
}

/// Claude's tool that loads the tools it holds back, by a `query` of
/// `select:Name` or keywords.
const TOOL_SEARCH: &str = "ToolSearch";

/// What a tool search (its input, `query` and `max_results`) looks for: the
/// tools its `select:` names, or its keywords.
fn tool_search(input: &serde_json::Value) -> Option<String> {
    let input = input.as_object()?;
    if !input.keys().all(|k| k == "query" || k == "max_results") {
        return None;
    }
    let query = input.get("query")?.as_str()?;
    Some(query.strip_prefix("select:").unwrap_or(query).to_owned())
}

/// What a tool call works on, as its header shows it, filling the rest of
/// the line.
pub(crate) fn tool_summary(tool: ToolKind, input: &serde_json::Value, dirs: &[String]) -> Div {
    ellipsis(tool_arg(tool, input, dirs))
        .flex_1()
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
}

/// [`tool_summary`] selectable as `select`: clipped rather than
/// ellipsized, as selectable text is.
pub(crate) fn selectable_tool_summary(
    tool: ToolKind,
    input: &serde_json::Value,
    dirs: &[String],
    select: Select,
) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
        .child(plain(tool_arg(tool, input, dirs)).selectable(Some(select)))
}

/// The text of a prompt from `source` its bubble draws: a heartbeat's
/// own words, an agent's without the header that names it, as the
/// bubble's label does.
pub(super) fn bubble_text<'a>(text: &'a str, source: Option<&chasm_model::PromptSource>) -> &'a str {
    match source {
        Some(chasm_model::PromptSource::Chasm {
            reason: chasm_model::ChasmSource::Heartbeat { .. },
        }) => super::heartbeats::wake_parts(text).1,
        Some(chasm_model::PromptSource::Agent { .. }) => chasm_model::without_agent_header(text),
        _ => text,
    }
}

/// Who sent a prompt the user didn't.
#[derive(Clone)]
enum Sender {
    /// The agent of this Chasm session.
    Agent(chasm_model::SessionId),
    /// Chasm itself, for this reason.
    Chasm(chasm_model::ChasmSource),
}

/// How a prompt's bubble stands out from the user's own.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bubble {
    /// The user's: filled.
    User,
    /// Another agent's: outlined in the accent colour.
    Agent,
    /// chasm's: unfilled and dashed, never a person's words.
    Chasm,
}

/// The bubble a prompt's text sits in.
pub(crate) fn prompt_bubble(kind: Bubble) -> Div {
    let bubble = div()
        .max_w(relative(0.8))
        .px(style::r(13.))
        .py(style::r(8.))
        .border_1()
        .border_color(match kind {
            Bubble::Agent => style::accent(),
            Bubble::User => style::border(),
            Bubble::Chasm => style::edge(),
        });
    let bubble = match kind {
        Bubble::Chasm => bubble.border_dashed().text_color(style::text2()),
        _ => bubble.bg(style::panel2()),
    };
    bubble
        .rounded_tl(px(12.))
        .rounded_tr(px(12.))
        .rounded_bl(px(12.))
        .rounded_br(px(4.))
        .ty(style::ty::BODY)
}

/// What a prompt too long to show whole shows while folded.
/// It is the start of the text, so offsets in it are the text's.
pub(crate) fn folded_prompt(text: &str) -> Option<String> {
    if text.lines().count() <= USER_LINES {
        return None;
    }
    let end = (text.match_indices('\n').nth(USER_LINES - 1)).map_or(text.len(), |(i, _)| i);
    Some(text[..end].trim_end_matches('\r').to_owned())
}

/// `body` with the caret under it while `item` streams, unless `caret` is
/// unset because the text draws it, or a note if it was cut off.
fn text_end(mut body: Div, status: ItemStatus, caret: bool) -> Div {
    if caret && status == ItemStatus::Streaming {
        body = body.child(div().mt(style::space::S4).child(ui::caret()));
    }
    if status == ItemStatus::Interrupted {
        body = body.child(
            div()
                .mt(style::r(4.))
                .ty(style::ty::CAPTION)
                .text_color(style::wait())
                .child("The reply was cut off when the turn ended."),
        );
    }
    body
}

/// The handler that opens or closes `key`.
pub(super) fn toggle(
    key: &RowKey,
) -> impl Fn(&mut ChatView, &ClickEvent, &mut Window, &mut Context<ChatView>) + 'static {
    let key = key.clone();
    move |this, _, _, cx| {
        if !this.dragged(cx) {
            this.toggle(key.clone(), cx)
        }
    }
}

/// The space a row keeps above its content, inside the row.
pub(super) fn row_gap(gap: Gap) -> gpui::Rems {
    match gap {
        Gap::None => gpui::Rems::ZERO,
        Gap::Top => style::space::S16 + style::space::S8,
        Gap::Tight => style::space::S6,
        Gap::Normal => style::space::S14,
        // `.col > * + .uwrap { margin-top: 10px }` on the column's gap.
        Gap::Turn => style::space::S14 + style::space::S10,
    }
}

/// A row placed in the centered column, indented under its subagents.
fn frame(row: &Row, content: AnyElement) -> AnyElement {
    let gap = row_gap(row.gap);
    let mut inner = column();
    // Inside a subagent the gap is part of the indent, so its rule runs on.
    inner = if row.depth > 0 {
        inner.child(
            div()
                .ml(style::r(7. + 16. * f32::from(row.depth - 1)))
                .pl(style::r(14.))
                .pt(gap)
                .border_l_1()
                .border_color(style::border())
                .child(content),
        )
    } else {
        inner.pt(gap).child(content)
    };
    centered(inner).id(row_id(&row.key)).into_any_element()
}

/// The readable column a transcript's rows share: as wide as its pane
/// allows, up to the cap. Place it with [`centered`].
pub(super) fn column() -> Div {
    // The viewport and cap determine the width. An automatic flex minimum
    // would also measure the entire row at its min-content width.
    div().w_full().min_w_0().max_w(style::column::MAX_WIDTH)
}

/// `column` centered in its pane, inside the gutters.
pub(super) fn centered(column: impl IntoElement) -> Div {
    div()
        .w_full()
        .flex()
        .justify_center()
        .px(style::column::GUTTER)
        .child(column)
}

/// The status row's line: one height whatever it shows, so the rows
/// above stay where they are as it changes.
fn status_row() -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .h(style::height::H24)
        .pl(style::space::S2)
        .ty(style::ty::LABEL)
        .text_color(style::muted())
}

/// What the running turn is doing, with how long it has run.
fn working_line(since_ms: i64, prior_ms: i64) -> Div {
    let elapsed = div()
        .flex_none()
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .with_animation(
            "working-for",
            gpui::Animation::new(std::time::Duration::from_secs(1))
                .repeat()
                .with_max_fps(1.),
            move |el, _| {
                let now = crate::sidebar::now_ms();
                el.child(format!(
                    "Working for {}",
                    super::dock::duration((prior_ms + (now - since_ms).max(0)) / 1000)
                ))
            },
        );
    status_row()
        .child(ui::spinner(style::icon::I11, style::run()))
        .child(ui::shimmer("Working"))
        .child(div().flex_1())
        .child(elapsed)
}

/// How a turn ended, after `ms` of work if known.
fn ended_text(outcome: Outcome, ms: Option<i64>) -> String {
    let what = match outcome {
        Outcome::Completed => "Worked",
        Outcome::Interrupted => "Stopped",
        Outcome::Failed => "Failed",
    };
    match (ms, outcome) {
        (None, _) => what.to_owned(),
        (Some(ms), Outcome::Completed) => {
            format!("{what} for {}", super::dock::duration(ms / 1000))
        }
        (Some(ms), _) => format!("{what} after {}", super::dock::duration(ms / 1000)),
    }
}

/// The id that scopes a row's element state, the same wherever it moves.
fn row_id(key: &RowKey) -> ElementId {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    ElementId::NamedInteger("row".into(), h.finish())
}

fn faint_line(text: &'static str) -> Div {
    div()
        .flex()
        .justify_center()
        .h(style::r(24.))
        .items_center()
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(text)
}

/// A one-line row of the transcript's column (`.tfold`): a 12 px glyph
/// at 2 px, then what the caller adds.
fn fold_row(glyph: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_h(style::height::H24)
        .pl(style::space::S2)
        .max_w_full()
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(glyph)
}

/// A one-line clickable row: chevron, then what the caller adds.
pub(crate) fn fold_header(
    open: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    foldable(fold_row(ui::chevron(open, style::icon::I12)), on_click)
}

/// `row` as a header that folds what it heads on a click.
fn foldable(
    row: Div,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    row.id("fold")
        .cursor_pointer()
        .hover(|s| s.text_color(style::text()))
        .on_click(on_click)
}

fn chip(text: &'static str) -> Div {
    div()
        .flex_none()
        .px(style::r(5.))
        .rounded(style::radius::R4)
        .bg(style::panel2())
        .ty(style::ty::MICRO.mono())
        .text_color(style::muted())
        .child(text)
}

pub(crate) fn ellipsis(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .child(text.into())
}

/// Tool text in code type, selectable as `select`.
fn pre(text: impl Into<SharedString>, select: Select) -> Div {
    div()
        .ty(style::ty::CAPTION.code())
        .child(plain(text).selectable(Some(select)))
}

/// `text` as one paragraph in the surrounding style.
pub(super) fn plain(text: impl Into<SharedString>) -> InlineText {
    InlineText::new(vec![Segment {
        text: text.into(),
        ..Segment::default()
    }])
}

/// The last `n` lines of `text`, and how many came before them.
fn last_lines(text: &str, n: usize) -> (usize, String) {
    let lines: Vec<&str> = text.trim_end_matches('\n').lines().collect();
    let cut = lines.len().saturating_sub(n);
    (cut, lines[cut..].join("\n"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolState {
    Running,
    Done,
    Failed,
    /// The run ended before a result arrived, or the user stopped it.
    Interrupted,
}

pub(super) fn tool_state(status: ItemStatus, result: Option<&ToolResult>) -> ToolState {
    match result.map(|r| r.outcome) {
        Some(ToolOutcome::Success) => ToolState::Done,
        Some(ToolOutcome::Error) => ToolState::Failed,
        Some(ToolOutcome::Interrupted) => ToolState::Interrupted,
        None if status == ItemStatus::Interrupted => ToolState::Interrupted,
        None => ToolState::Running,
    }
}

/// What a call works on, for its one-line header.
pub(crate) fn tool_arg(tool: ToolKind, input: &serde_json::Value, dirs: &[String]) -> String {
    let field = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    let arg = match tool {
        ToolKind::Bash => field("command").map(|c| shown_command(&c, dirs)),
        ToolKind::Read => field("file_path").map(|path| {
            format!(
                "{}{}",
                crate::paths::shown_path(&path, dirs),
                read_range(input)
            )
        }),
        ToolKind::Edit | ToolKind::Write => {
            field("file_path").map(|path| crate::paths::shown_path(&path, dirs))
        }
        // A search by what it looks for, a listing by where.
        ToolKind::Glob | ToolKind::Grep => field("pattern")
            .or_else(|| field("path").map(|path| crate::paths::shown_path(&path, dirs))),
        ToolKind::WebFetch => field("url"),
        ToolKind::WebSearch => field("query"),
        ToolKind::Skill => field("skill").map(|skill| match field("args") {
            Some(args) if !args.trim().is_empty() => format!("{skill} {args}"),
            _ => skill,
        }),
        ToolKind::Agents => Some(agent_names(input).join(", ")),
        ToolKind::Mcp | ToolKind::Other => tool_questions(input)
            .map(|qs| questions_summary(qs.iter().map(|q| q.text.as_str())))
            .or_else(|| tool_search(input))
            .or_else(|| main_arg(input)),
    };
    let arg = arg.unwrap_or_else(|| {
        if no_input(input) {
            return String::new();
        }
        let json = input.to_string();
        if json.len() > 200 {
            format!("{}…", &json[..json.floor_char_boundary(200)])
        } else {
            json
        }
    });
    // Only the first line fits the header.
    crate::paths::tilde_in(arg.lines().next().unwrap_or(""))
}

/// The lines a read read, as `:801–1200` after its path, from its input's
/// `offset` (the first line, from 1) and `limit` (how many); nothing for
/// a read of the whole file.
fn read_range(input: &serde_json::Value) -> String {
    let number = |k: &str| {
        let v = input.get(k)?;
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    };
    let start = number("offset").filter(|n| *n > 0);
    match (start, number("limit").filter(|n| *n > 0)) {
        (start, Some(limit)) => {
            let start = start.unwrap_or(1);
            format!(":{start}–{}", start.saturating_add(limit - 1))
        }
        (Some(start), None) if start > 1 => format!(":{start}–"),
        _ => String::new(),
    }
}

/// Input keys whose value says what a call works on, first first.
const MAIN_KEYS: &[&str] = &[
    "query",
    "url",
    "path",
    "file_path",
    "command",
    "commands",
    "title",
    "name",
];

/// The longest argument [`main_arg`] picks for not being under a main key.
const SHORT_ARG: usize = 80;

/// The argument that says most of what a call of a tool Chasm doesn't know
/// works on, its first line that isn't blank: a lone argument's value; a
/// string under one of [`MAIN_KEYS`]; else the first short string.
fn main_arg(input: &serde_json::Value) -> Option<String> {
    let map = input.as_object()?;
    let first_line = |s: &str| s.lines().find(|l| !l.trim().is_empty()).map(str::to_owned);
    if let [(_, value)] = map.iter().collect::<Vec<_>>().as_slice() {
        return match value {
            serde_json::Value::String(s) => first_line(s),
            serde_json::Value::Null => None,
            value => Some(value.to_string()),
        };
    }
    let text = |v: &serde_json::Value| v.as_str().and_then(first_line);
    MAIN_KEYS
        .iter()
        .find_map(|k| map.get(*k).and_then(text))
        .or_else(|| {
            map.values()
                .filter_map(|v| v.as_str())
                .find(|s| {
                    !s.trim().is_empty() && !s.contains('\n') && s.chars().count() <= SHORT_ARG
                })
                .map(|s| s.trim().to_owned())
        })
}

/// A command as a card shows it: without a `cd` into the session's own
/// directory, which only repeats where it runs.
pub(super) fn shown_command(command: &str, dirs: &[String]) -> String {
    crate::paths::without_cd(command, dirs).trim().to_owned()
}

/// Each question of a question tool as its card shows it: the question,
/// numbered when there are several, and its options on a line, empty if
/// it has none.
fn question_lines(questions: &[ToolQuestion]) -> impl Iterator<Item = (String, String)> + '_ {
    let numbered = questions.len() > 1;
    questions.iter().enumerate().map(move |(i, q)| {
        let text = match numbered {
            true => format!("{}. {}", i + 1, q.text),
            false => q.text.clone(),
        };
        let mut options = q.options.join(" · ");
        if q.multi {
            options = match options.is_empty() {
                true => "Pick any".to_owned(),
                false => format!("{options} · pick any"),
            };
        }
        (text, options)
    })
}

/// One question a question tool asks: its text, its options' labels and
/// whether it takes any number of them.
struct ToolQuestion {
    text: String,
    options: Vec<String>,
    multi: bool,
}

/// The questions of a question tool's input, `{"questions": [{"question",
/// "options", …}]}`, its options labels or `{"label"}`s (agy's
/// `ask_question`, Claude's `AskUserQuestion`); `None` for other input,
/// including input with more than its questions.
fn tool_questions(input: &serde_json::Value) -> Option<Vec<ToolQuestion>> {
    let input = input.as_object().filter(|o| o.len() == 1)?;
    let questions = input.get("questions")?.as_array()?;
    let questions = questions
        .iter()
        .map(|q| {
            Some(ToolQuestion {
                text: q.get("question")?.as_str()?.to_owned(),
                options: q
                    .get("options")
                    .and_then(|o| o.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|o| o.as_str().or_else(|| o.get("label")?.as_str()))
                    .map(str::to_owned)
                    .collect(),
                multi: ["is_multi_select", "multiSelect"]
                    .iter()
                    .any(|k| q.get(k).and_then(|v| v.as_bool()) == Some(true)),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    (!questions.is_empty()).then_some(questions)
}

/// A one-line summary of questions: the question, or how many there are
/// and the first.
fn questions_summary<'a>(questions: impl IntoIterator<Item = &'a str>) -> String {
    let questions: Vec<&str> = questions.into_iter().collect();
    match questions.as_slice() {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [first, ..] => format!("{} questions · {first}", questions.len()),
    }
}

/// A question tool's questions, numbered when there are several, each
/// with its options.
/// Each question and each line of options is a paragraph of `select`'s
/// body, two per question from its key on.
fn questions_list(questions: &[ToolQuestion], select: &Select) -> Div {
    let at = |n: usize| Select {
        key: (select.key.0, select.key.1 + n),
        ..select.clone()
    };
    div()
        .flex()
        .flex_col()
        .gap(style::space::S6)
        .ty(style::ty::LABEL)
        .children(
            question_lines(questions)
                .enumerate()
                .map(|(i, (text, options))| {
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_color(style::soft())
                                .child(plain(text).selectable(Some(at(2 * i)))),
                        )
                        .when(!options.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_color(style::muted())
                                    .child(plain(options).selectable(Some(at(2 * i + 1)))),
                            )
                        })
                }),
        )
}

impl ChatView {
    /// What an open tool card shows below its header: its input where it
    /// tells more than the header, then its output, each in a well that
    /// scrolls past [`WELL_MAX`].
    #[allow(clippy::too_many_arguments)]
    fn tool_details(
        &mut self,
        key: &RowKey,
        name: &str,
        edit: &Edit,
        patch: Option<&Patch>,
        state: ToolState,
        pending: bool,
        live: Option<&str>,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (tool, input, result) = (edit.tool, edit.input, edit.result);
        let dirs = self.dirs();
        // An edit is drawn as a diff if it has one; one with nothing to
        // diff, as a notebook edit, shows its input and output instead.
        let diffed = match tool {
            ToolKind::Edit | ToolKind::Write => self.diffs.counts(edit).is_some(),
            _ => false,
        };
        let mut out = Vec::new();
        let bare = || {
            div()
                .border_t_1()
                .border_color(style::border())
                .bg(style::well())
        };
        let well = || {
            bare()
                .pt(style::space::S8)
                .pb(style::space::S9)
                .pl(style::space::S10)
                .pr(style::space::S12)
        };
        // The header's name and argument are paragraphs 0 and 1; the
        // input's paragraphs follow, then the output's. Find searches them
        // as numbered here (`Self::tool_paragraphs`).
        let mut next = 2;
        let input_well = match tool {
            _ if let Some(patch) = patch => {
                let select = self.select_at(ix, next);
                next += 1;
                Some(well().child(pre(patch.text(&dirs), select).text_color(style::soft())))
            }
            _ if diffed => {
                let rows = self.diff_rows(edit, Some(&self.select_at(ix, next)), cx);
                next += rows.len();
                Some(super::diff::well(rows))
            }
            // The whole command, as the header only has its first line.
            ToolKind::Bash => match input.get("command").and_then(|c| c.as_str()) {
                Some(command) if !command.trim().is_empty() => {
                    let command = crate::paths::tilde_in(&shown_command(command, &dirs));
                    let select = self.select_at(ix, next);
                    next += 1;
                    Some(
                        well()
                            .flex()
                            .gap(style::space::S6)
                            .child(
                                div()
                                    .flex_none()
                                    .ty(style::ty::CAPTION.code())
                                    .text_color(style::faint())
                                    .child("$"),
                            )
                            .child(
                                pre(command, select)
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(style::soft()),
                            ),
                    )
                }
                _ => None,
            },
            _ if !input_well_shown(tool, name, input) => None,
            _ => match tool_questions(input) {
                Some(questions) => {
                    let list = questions_list(&questions, &self.select_at(ix, next));
                    next += 2 * questions.len();
                    Some(well().child(list))
                }
                None => match input_fields(input) {
                    Some(fields) => {
                        let list = fields_list(&fields, &self.select_at(ix, next));
                        next += 2 * fields.len();
                        Some(well().child(list))
                    }
                    None => {
                        let json = input_json(input);
                        let select = self.select_at(ix, next);
                        next += 1;
                        Some(well().child(pre(json, select).text_color(style::muted())))
                    }
                },
            },
        };
        if let Some(input_well) = input_well {
            let capped = self.capped(key, Well::Input, input_well, false, cx);
            // A list of the arguments copies as the JSON the tool got.
            if input.as_object().is_some_and(|fields| !fields.is_empty()) {
                let (id, json) = (edit.id.clone(), input_json(input));
                let input_group = group_name("tool-input", key);
                let copy = self.copy_button(
                    "copy-input",
                    &input_group,
                    CopyOf::Input(edit.id.clone()),
                    move |this, cx| this.copied(CopyOf::Input(id.clone()), json.clone(), cx),
                    cx,
                );
                out.push(
                    div()
                        .relative()
                        .group(input_group.clone())
                        .child(Hover::probe(input_group))
                        .child(capped)
                        .child(
                            copy.absolute()
                                .top(style::space::S10)
                                .right(style::space::S10),
                        )
                        .into_any_element(),
                );
            } else {
                out.push(capped);
            }
        }
        // A preview cut short is the start of the output; a whole one opens
        // at its end, as a terminal would show it.
        // A successful edit's diff is its result.
        let output = !(diffed && state == ToolState::Done);
        let full = result.and_then(|r| r.full.as_ref()).filter(|_| output);
        let read = full.and_then(|pos| self.outputs.get(edit.id, pos));
        let loading = matches!(read, Some(super::output::Output::Loading));
        let failed = matches!(read, Some(super::output::Output::Failed));
        let OutputText { text, partial } = self.output_text(edit, live, patch);
        let note = |text: &'static str, color| {
            well()
                .ty(style::ty::CAPTION)
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        match state {
            _ if !output => {}
            _ if !text.is_empty() => {
                let color = if state == ToolState::Failed {
                    style::fail()
                } else {
                    style::muted()
                };
                let pre = pre(text, self.select_at(ix, next));
                let output = well().child(pre.text_color(color));
                let output = self.capped(key, Well::Output, output, !partial, cx);
                // Copies all of it, read first where the well shows a part.
                let (id, full) = (edit.id.clone(), full.cloned());
                let preview = result
                    .map(|r| r.preview.as_str())
                    .or(live)
                    .unwrap_or_default()
                    .to_owned();
                let output_group = group_name("tool-output", key);
                let copy = self.copy_button(
                    "copy-output",
                    &output_group,
                    CopyOf::Output(edit.id.clone()),
                    move |this, cx| this.copy_output(id.clone(), full.clone(), &preview, cx),
                    cx,
                );
                let larger = self.larger_button(key, edit.id, &output_group, cx);
                out.push(
                    div()
                        .relative()
                        .debug_selector(|| "tool-output".to_owned())
                        .group(output_group.clone())
                        .child(Hover::probe(output_group))
                        .child(output)
                        // Inset as far as the header's text is from the card's edge, on
                        // both sides of the corner.
                        .child(
                            div()
                                .absolute()
                                .top(style::space::S10)
                                .right(style::space::S10)
                                .flex()
                                .gap(style::space::S4)
                                .child(larger)
                                .child(copy),
                        )
                        .into_any_element(),
                );
            }
            ToolState::Interrupted => out.push(note(
                "No result: the run ended or was stopped first. The tool may have finished outside Chasm's view.",
                style::wait(),
            )),
            _ if patch.is_some() => {}
            // A call yet to run has no output to wait for.
            ToolState::Running if pending => {}
            ToolState::Running => out.push(note("No output yet.", style::faint())),
            ToolState::Done | ToolState::Failed => {
                out.push(note("No output.", style::faint()))
            }
        }
        if let Some(pos) = full.filter(|_| partial) {
            let ask = |label: &'static str| {
                let (id, pos) = (edit.id.clone(), pos.clone());
                div()
                    .id("load-output")
                    .px(style::r(7.))
                    .rounded(style::radius::R5)
                    .text_color(style::muted())
                    .cursor_pointer()
                    .hover(|s| s.bg(style::hover()).text_color(style::text()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.load_output(id.clone(), pos.clone(), cx)
                    }))
                    .child(label)
            };
            let row = bare()
                .flex()
                .items_center()
                .gap(style::space::S5)
                .px(style::space::S10)
                .py(style::space::S5)
                .ty(style::ty::CAPTION)
                .text_color(style::faint());
            out.push(
                match (loading, failed) {
                    (true, _) => row.child("Loading the full output…"),
                    (_, true) => row
                        .child("Couldn't load the full output")
                        .child(ask("Try again")),
                    _ => row
                        .child("Later output not shown")
                        .child(ask("Show full output")),
                }
                .into_any_element(),
            );
        }
        out
    }

    /// The text an open tool card draws as selectable paragraphs, each
    /// numbered as its key in the row's first body, as [`Self::tool`] and
    /// [`Self::tool_details`] number them, with the well it is in; of an
    /// edit drawn as a diff, the diff's aren't. And whether the output is
    /// the start of one not read whole.
    pub(super) fn tool_paragraphs(
        &mut self,
        name: &str,
        edit: &Edit,
        state: ToolState,
        live: Option<&str>,
        under_run: bool,
    ) -> (Vec<(usize, Option<Well>, String)>, bool) {
        let (tool, input) = (edit.tool, edit.input);
        let dirs = self.dirs();
        let mut paras = Vec::new();
        let patch = match tool {
            ToolKind::Other => Patch::parse(name, input),
            _ => None,
        };
        if let Some(patch) = &patch {
            paras.push((0, None, patch.summary(state)));
        } else {
            // A run's own row already names the MCP tool or command.
            if !(under_run && tool == ToolKind::Mcp) {
                paras.push((0, None, tool_call_title(tool, name)));
            }
            if !(under_run && tool == ToolKind::Bash && opens(tool, state, edit.result)) {
                paras.push((1, None, tool_arg(tool, input, &dirs)));
            }
        }
        let diffed =
            matches!(tool, ToolKind::Edit | ToolKind::Write) && self.diffs.counts(edit).is_some();
        let mut next = 2;
        if let Some(patch) = &patch {
            paras.push((next, Some(Well::Input), patch.text(&dirs)));
            next += 1;
        } else if diffed {
            next += self.diffs.row_count(edit);
            // A successful edit's diff is its result.
            if state == ToolState::Done {
                return (paras, false);
            }
        } else if tool == ToolKind::Bash {
            // A command with nothing to open has no card, and no well.
            if opens(tool, state, edit.result)
                && let Some(command) = input.get("command").and_then(|c| c.as_str())
                && !command.trim().is_empty()
            {
                let command = crate::paths::tilde_in(&shown_command(command, &dirs));
                paras.push((next, Some(Well::Input), command));
                next += 1;
            }
        } else if input_well_shown(tool, name, input) {
            match tool_questions(input) {
                Some(questions) => {
                    for (i, (text, options)) in question_lines(&questions).enumerate() {
                        paras.push((next + 2 * i, Some(Well::Input), text));
                        paras.push((next + 2 * i + 1, Some(Well::Input), options));
                    }
                    next += 2 * questions.len();
                }
                None => match input_fields(input) {
                    Some(fields) => {
                        let n = fields.len();
                        for (i, (key, value)) in fields.into_iter().enumerate() {
                            paras.push((next + 2 * i, Some(Well::Input), key));
                            paras.push((next + 2 * i + 1, Some(Well::Input), value));
                        }
                        next += 2 * n;
                    }
                    None => {
                        paras.push((next, Some(Well::Input), input_json(input)));
                        next += 1;
                    }
                },
            }
        }
        let live = live.filter(|_| state == ToolState::Running);
        let output = self.output_text(edit, live, patch.as_ref());
        paras.push((next, Some(Well::Output), output.text));
        paras.retain(|(_, _, text)| !text.is_empty());
        (paras, output.partial)
    }

    /// What a tool card's output well shows: the whole output once read,
    /// else its preview, or what a running call printed so far.
    pub(super) fn output_text(
        &self,
        edit: &Edit,
        live: Option<&str>,
        patch: Option<&Patch>,
    ) -> OutputText {
        let result = edit.result;
        let full = result.and_then(|r| r.full.as_ref());
        let whole = match full.and_then(|pos| self.outputs.get(edit.id, pos)) {
            Some(super::output::Output::Loaded(text)) => Some(text),
            _ => None,
        };
        let shown = whole
            .or_else(|| result.map(|r| r.preview.as_str()))
            .or(live)
            .unwrap_or_default();
        let partial = full.is_some() && whole.is_none();
        let echo = !partial && patch.is_some_and(|p| p.echoes_paths(shown));
        OutputText {
            text: if echo {
                String::new()
            } else {
                shown.trim_end_matches('\n').to_owned()
            },
            partial,
        }
    }

    /// An edit's rows, highlighted in the chat's code colours, their code
    /// paragraphs of `select`'s body from its key on.
    pub(super) fn diff_rows(
        &mut self,
        edit: &Edit,
        select: Option<&Select>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let view = cx.entity_id();
        let colors = self.markup.syntax.clone();
        self.diffs.rows(edit, colors.as_ref(), view, select, cx)
    }

    /// A tool card's copy button, `id`, doing `copy`: shown while the
    /// pointer is on `group`, or while it says how its copy of `of` went.
    fn copy_button(
        &self,
        id: &'static str,
        group: &SharedString,
        of: CopyOf,
        copy: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let idle = self.copying(&of).is_none();
        self.copy_control(id, "Copy", of, copy, cx)
            .when(idle, |d| Hover::revealed(d, group))
    }

    /// A button `id`, labelled `label`, doing `copy`, which says how its
    /// copy of `of` went.
    pub(super) fn copy_control(
        &self,
        id: &'static str,
        label: &'static str,
        of: CopyOf,
        copy: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let copying = self.copying(&of);
        let (glyph, label, color) = match copying {
            None => (Some(Icon::Copy), label, style::muted()),
            Some(Copying::Loading(_)) => (None, "Loading…", style::muted()),
            Some(Copying::Copied) => (Some(Icon::Check), "Copied", style::run()),
            Some(Copying::Failed) => (None, "Couldn't load the output", style::fail()),
        };
        let tip = match of {
            CopyOf::Output(_) => "Copy the whole output",
            CopyOf::Command(_) => "Copy the command",
            CopyOf::Input(_) => "Copy the input as JSON",
            CopyOf::Reply(_) => "Copy the reply as Markdown",
            CopyOf::Prompt(_) => "Copy the prompt",
            CopyOf::Layout(..) => "Copy the layout as JSON",
            CopyOf::Path(..) => "Copy path",
        };
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .group(id)
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S5)
            .h(style::r(REPLY_ACTIONS_H))
            .px(style::r(7.))
            .rounded(style::radius::R5)
            .bg(style::panel())
            .ty(style::ty::CAPTION)
            .text_color(color)
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()).text_color(style::text()))
            .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                // Not a click on the header, which opens or closes it.
                cx.stop_propagation();
                copy(this, cx);
            }))
            .children(glyph.map(|glyph| {
                icon(glyph, style::icon::I11)
                    .text_color(color)
                    .group_hover(id, |s| s.text_color(style::text()))
            }))
            .child(label)
    }

    /// The button beside an output well's Copy that opens the output of
    /// call `item`, whose card is at `key`, in the view over the window;
    /// shown while the pointer is on `group`.
    fn larger_button(
        &self,
        key: &RowKey,
        item: &chasm_model::ItemId,
        group: &SharedString,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        const ID: &str = "open-output";
        let (key, item) = (key.clone(), item.clone());
        let button = div()
            .id(ID)
            .debug_selector(|| ID.to_owned())
            .group(ID)
            .role(gpui::Role::Button)
            .aria_label("Open in a larger view")
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(style::r(REPLY_ACTIONS_H))
            .rounded(style::radius::R5)
            .bg(style::panel())
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            // The pointer rests on it under the view it opened, where a
            // tooltip waiting to show would show over that.
            .when(!self.overlaid(), |b| {
                b.tooltip_beside(|_, cx| crate::tooltip::text("Open in a larger view", cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                // Not a click on the header, which opens or closes it.
                cx.stop_propagation();
                this.open_output(&key, item.clone(), window, cx);
            }))
            .child(
                icon(Icon::Maximise, style::icon::I11)
                    .text_color(style::muted())
                    .group_hover(ID, |s| s.text_color(style::text())),
            )
            .children(crate::dev_control::maybe_target(|| ID));
        Hover::revealed(button, group)
    }

    /// `well` at most [`WELL_MAX`] tall, scrolled by the wheel over it, at
    /// its end first if `bottom`, and sideways if wider than the card. The
    /// wheel moves it along the axis it moves most on; the transcript
    /// takes the wheel once the well can't move further that way.
    pub(super) fn capped(
        &mut self,
        key: &RowKey,
        which: Well,
        well: Div,
        bottom: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handle = self
            .wells
            .entry((key.clone(), which))
            .or_insert_with(|| {
                let handle = ScrollHandle::new();
                if bottom {
                    handle.scroll_to_bottom();
                }
                handle
            })
            .clone();
        let wheel = handle.clone();
        let capture_latch = self.latch.clone();
        let capture_handle = handle.clone();
        let capture_key = (key.clone(), which);
        let bounce = self.bounce.clone();
        // The latch goes by where the pointer is, whatever is drawn over
        // the well: under the image or output view it takes no wheel.
        let covered = self.overlaid();
        well.id(ElementId::Name(format!("well-{which:?}").into()))
            .max_h(style::r(WELL_MAX))
            // Hidden, not scrolled: the wheel is handled here, so it
            // reaches the transcript only at an end.
            .overflow_hidden()
            .track_scroll(&handle)
            // The gesture latch sees events before the transcript does,
            // wherever the pointer is.
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        if covered {
                            return;
                        }
                        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                            if phase != gpui::DispatchPhase::Capture {
                                return;
                            }
                            if let Some(moved) =
                                capture_latch.capture(&capture_key, &capture_handle, event, window)
                            {
                                cx.stop_propagation();
                                // The transcript caught its edge as the
                                // gesture began and won't see it end.
                                let released = bounce.borrow_mut().release();
                                if moved || released {
                                    window.refresh();
                                }
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
            .child(chasm_ui::scroll_edges::scroll_edges(&handle))
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
                if this.latch.held_by_transcript(event) {
                    return;
                }
                let delta = event.delta.pixel_delta(window.line_height());
                if super::latch::scroll(&wheel, delta) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .into_any_element()
    }
}

/// What a tool card's output well shows.
pub(super) struct OutputText {
    pub text: String,
    /// It is the start of an output whose rest isn't read.
    pub partial: bool,
}

/// Whether a call's card opens: a finished command that printed nothing
/// has nothing to open.
fn opens(tool: ToolKind, state: ToolState, result: Option<&ToolResult>) -> bool {
    let still = tool == ToolKind::Bash
        && state == ToolState::Done
        && result.is_some_and(|r| r.full.is_none() && r.preview.trim().is_empty());
    !still
}

/// Whether an open card shows a call's input in a well of its own, rather
/// than its header saying all of it.
fn input_well_shown(tool: ToolKind, name: &str, input: &serde_json::Value) -> bool {
    let told = matches!(
        tool,
        ToolKind::Bash
            | ToolKind::Read
            | ToolKind::Glob
            | ToolKind::Grep
            | ToolKind::WebFetch
            | ToolKind::WebSearch
    );
    // A tool search's header says what it looked for.
    !told && name != TOOL_SEARCH && !no_input(input)
}

/// Whether a call has no input to show: none has streamed in yet, or it
/// takes none.
fn no_input(input: &serde_json::Value) -> bool {
    match input {
        serde_json::Value::Null => true,
        serde_json::Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

/// An MCP call's or another unknown tool's input as its card lists it:
/// each argument's key and value, a string as it is, lines and all, and
/// anything else as JSON on a line. `None` for input that isn't an object
/// with keys.
pub(super) fn input_fields(input: &serde_json::Value) -> Option<Vec<(String, String)>> {
    fields_with(input, |key, value| {
        Some((
            key.to_owned(),
            field_value(value, |s| s.trim_end().to_owned()),
        ))
    })
}

pub(super) fn fields_with(
    input: &serde_json::Value,
    mut field: impl FnMut(&str, &serde_json::Value) -> Option<(String, String)>,
) -> Option<Vec<(String, String)>> {
    let map = input.as_object().filter(|m| !m.is_empty())?;
    Some(
        map.iter()
            .filter_map(|(key, value)| field(key, value))
            .collect(),
    )
}

pub(super) fn field_value(
    value: &serde_json::Value,
    string: impl FnOnce(&str) -> String,
) -> String {
    match value {
        serde_json::Value::String(s) => string(s),
        value => value.to_string(),
    }
}

/// [`input_fields`] as a list, each key over its value, selectable as
/// paragraphs from `select`'s on, two to a field.
pub(super) fn fields_list(fields: &[(String, String)], select: &Select) -> Div {
    let at = |n: usize| Select {
        key: (select.key.0, select.key.1 + n),
        ..select.clone()
    };
    div()
        .flex()
        .flex_col()
        .gap(style::space::S6)
        .children(fields.iter().enumerate().map(|(i, (key, value))| {
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(plain(key.clone()).selectable(Some(at(2 * i)))),
                )
                .child(pre(value.clone(), at(2 * i + 1)).text_color(style::soft()))
        }))
}

/// A tool call's input as its card shows it.
pub(super) fn input_json(input: &serde_json::Value) -> String {
    serde_json::to_string_pretty(input).unwrap_or_default()
}

/// A tool card's wells, each scrolled on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Well {
    Input,
    Output,
    /// A sent prompt's pasted text, by its index among the attachments.
    Pasted(usize),
    /// A file of a files row, by its path's hash.
    File(u64),
    /// The instructions a skill gave.
    Instructions,
    /// A note's details.
    Detail,
    /// A subagent's report.
    Report,
    /// The task a subagent was given.
    Prompt,
    /// A subagent's steps.
    Activity,
    /// The thoughts of a row.
    Thought,
    /// The layout sent with a browser note's crop, by the image's number.
    Layout(usize),
}

/// "Read 2 files, searched once and ran 3 commands", for a session of
/// `harness`.
/// `cut` where the calls still open will never finish, their agent
/// having ended.
pub(super) fn run_sentence(
    members: &[&TimelineRow],
    harness: chasm_model::Harness,
    cut: bool,
) -> String {
    let agents: Vec<&str> = (members.iter())
        .filter_map(|m| match &m.item.body {
            ItemBody::Subagent { description, .. } => Some(description.as_str()),
            _ => None,
        })
        .collect();
    // A Codex subagent, or one its call only launched, goes on past the
    // call that started it.
    let started =
        harness == chasm_model::Harness::Codex || members.iter().any(|m| m.item.subagent_launched());
    let calls = members.iter().filter_map(|m| {
        let ItemBody::ToolCall {
            tool,
            name,
            input,
            result,
            ..
        } = &m.item.body
        else {
            return None;
        };
        // An edit that failed or was cancelled changed nothing.
        let failed = m.item.status == ItemStatus::Interrupted
            || result
                .as_ref()
                .map_or(cut, |r| r.outcome != ToolOutcome::Success);
        Some((*tool, name.as_str(), input, failed))
    });
    work_sentence(calls, &agents, started)
}

/// An icon button among a reply's or a prompt's actions, its tooltip
/// saying what it does; `done` once it did it, as a Copy that copied.
fn action_button(id: &'static str, glyph: Icon, done: bool) -> Stateful<Div> {
    let color = if done { style::run() } else { style::faint() };
    div()
        .id(id)
        .group(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(style::r(REPLY_ACTIONS_H))
        .rounded(style::radius::R5)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .child(
            icon(glyph, style::icon::I12)
                .text_color(color)
                .when(!done, |i| {
                    i.group_hover(id, |s| s.text_color(style::text()))
                }),
        )
}

/// When a reply or a prompt came, as the local time of day, after its
/// actions.
fn action_time(at_ms: i64) -> Div {
    div()
        .flex_none()
        .pl(style::space::S4)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(super::heartbeats::clock(at_ms, crate::sidebar::now_ms()))
}

/// `piece` of a header after a `·`, both in `color`, the dot as far from
/// what comes before it as from `piece`.
fn dotted(piece: impl IntoElement, color: Rgba) -> Div {
    div()
        .ml(style::space::S4)
        .flex()
        .items_center()
        .gap(style::space::S4)
        .text_color(color)
        .child(div().flex_none().child("·"))
        .child(piece)
}

/// `text` with its first letter lower case, to follow other words.
fn lowercase_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The names of the subagents a call managing them is for.
fn agent_names(input: &serde_json::Value) -> Vec<String> {
    (input["names"].as_array().into_iter().flatten())
        .filter_map(|n| n.as_str())
        .map(str::to_owned)
        .collect()
}

/// What call `name` managing subagents does, by the names it gives them:
/// "Waiting for explore", "Closed docs", "Waited for 3 subagents".
fn agents_call(name: &str, input: &serde_json::Value, running: bool) -> String {
    let names = agent_names(input);
    let who = match names.as_slice() {
        [] => "subagents".to_owned(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        many => format!("{} subagents", many.len()),
    };
    let (doing, done) = match name {
        "wait" => ("Waiting for", "Waited for"),
        "send" => ("Sending input to", "Sent input to"),
        "close" => ("Closing", "Closed"),
        "resume" => ("Resuming", "Resumed"),
        "interrupt" => ("Interrupting", "Interrupted"),
        _ => ("Managing", "Managed"),
    };
    format!("{} {who}", if running { doing } else { done })
}

/// Tool calls as one sentence ("Read 2 files and ran 3 commands"), each
/// call its tool, its name, its input and whether it failed.
pub(crate) fn calls_sentence<'a>(
    calls: impl IntoIterator<Item = (ToolKind, &'a str, &'a serde_json::Value, bool)>,
) -> String {
    work_sentence(calls, &[], false)
}

/// [`calls_sentence`], then the subagents `agents` it ran, if any, or,
/// if they go on on their own, `started`.
fn work_sentence<'a>(
    calls: impl IntoIterator<Item = (ToolKind, &'a str, &'a serde_json::Value, bool)>,
    agents: &[&str],
    started: bool,
) -> String {
    struct Group {
        verb: &'static str,
        noun: &'static str,
        calls: usize,
        args: Vec<String>,
    }
    let mut groups: Vec<Group> = Vec::new();
    for (tool, name, input, failed) in calls {
        if tool == ToolKind::Agents {
            // Counted by the subagents it is for.
            let verb = match name {
                "wait" => "waited for",
                "send" => "sent input to",
                "close" => "closed",
                "resume" => "resumed",
                "interrupt" => "interrupted",
                _ => "managed",
            };
            let names = agent_names(input);
            match groups.iter_mut().find(|g| g.verb == verb) {
                Some(g) => {
                    g.calls += 1;
                    for name in names {
                        if !g.args.contains(&name) {
                            g.args.push(name);
                        }
                    }
                }
                None => groups.push(Group {
                    verb,
                    noun: "subagent",
                    calls: 1,
                    args: names,
                }),
            }
            continue;
        }
        let (verb, noun) = match tool {
            ToolKind::Agents => unreachable!("counted above"),
            ToolKind::Other if name == TOOL_SEARCH => ("looked up", "tool"),
            ToolKind::Read => ("read", "file"),
            ToolKind::Grep | ToolKind::Glob | ToolKind::WebSearch => ("searched", "time"),
            ToolKind::Edit | ToolKind::Write if failed => ("tried to edit", "file"),
            ToolKind::Edit | ToolKind::Write => ("edited", "file"),
            ToolKind::Bash => ("ran", "command"),
            ToolKind::WebFetch => ("fetched", "page"),
            ToolKind::Skill => ("used", "skill"),
            ToolKind::Mcp => ("called", "MCP tool"),
            ToolKind::Other => ("performed", "other action"),
        };
        // A file read or edited in parts counts once, by its full path.
        let arg = match tool {
            ToolKind::Read | ToolKind::Edit | ToolKind::Write => input
                .get("file_path")
                .and_then(|p| p.as_str())
                .map_or_else(String::new, str::to_owned),
            _ => tool_arg(tool, input, &[]),
        };
        match groups.iter_mut().find(|g| g.verb == verb) {
            Some(g) => {
                g.calls += 1;
                if !g.args.contains(&arg) {
                    g.args.push(arg);
                }
            }
            None => groups.push(Group {
                verb,
                noun,
                calls: 1,
                args: vec![arg],
            }),
        }
    }
    let agents_part = match (agents, started) {
        ([], _) => None,
        ([one], true) => Some(format!("started subagent {one}")),
        (many, true) => Some(format!("started {} subagents", many.len())),
        (many, false) => Some(format!(
            "ran {} agent{}",
            many.len(),
            if many.len() == 1 { "" } else { "s" }
        )),
    };
    // Subagents that go on on their own were started before the calls
    // managing them.
    let (first, last) = if started {
        (agents_part, None)
    } else {
        (None, agents_part)
    };
    let parts: Vec<String> = first
        .into_iter()
        .chain(groups.iter().map(|g| {
            let n = if matches!(g.noun, "file" | "subagent") {
                g.args.len()
            } else {
                g.calls
            };
            if let ("subagent", [one]) = (g.noun, g.args.as_slice()) {
                format!("{} {one}", g.verb)
            } else if g.verb == "searched" {
                match n {
                    1 => "searched once".to_owned(),
                    2 => "searched twice".to_owned(),
                    n => format!("searched {n} times"),
                }
            } else {
                format!("{} {n} {}{}", g.verb, g.noun, if n == 1 { "" } else { "s" })
            }
        }))
        .chain(last)
        .collect();
    let text = match parts.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    };
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

/// A request the agent made that Chasm doesn't serve, and answered with an
/// error unseen, as a dashed line (`.refused`).
fn refused_row(req: &Request, harness: chasm_model::Harness) -> Stateful<Div> {
    let method = match req {
        Request::Unsupported { subtype, .. } => subtype.clone(),
        Request::Approval { tool, .. } => tool.clone(),
        Request::Interactive {} => "Private request".to_owned(),
        Request::Question { .. } => "question".to_owned(),
    };
    let what = match method.as_str() {
        "fs/read_text_file" => "asked Chasm to read a file for it",
        "fs/write_text_file" => "asked Chasm to write a file for it",
        m if m.starts_with("terminal/") => "asked Chasm to run a terminal for it",
        _ => "asked Chasm for something it doesn't serve",
    };
    div()
        .id(SharedString::from(format!("refused-{method}")))
        .flex()
        .items_center()
        .gap_2()
        .h(style::r(28.))
        .px(style::r(10.))
        .border_1()
        .border_dashed()
        .border_color(style::edge())
        .rounded(style::radius::R8)
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(icon(Icon::Info, style::icon::I13).text_color(style::faint()))
        .child(ellipsis(format!("{} {what}", harness.as_str())))
        .child(
            div()
                .flex_none()
                .px(style::r(5.))
                .rounded(style::radius::R4)
                .bg(style::panel2())
                .ty(style::ty::CAPTION.mono())
                .text_color(style::soft())
                .child(SharedString::from(method.clone())),
        )
        .child(div().flex_1())
        .child(
            div()
                .id("refused-why")
                .flex_none()
                .text_color(style::faint())
                .tooltip_beside(|_, cx| {
                    crate::tooltip::text(
                        "Chasm answers requests it doesn't serve with an error, and the agent \
                         carries on",
                        cx,
                    )
                })
                .child("Refused automatically"),
        )
}

impl ChatView {
    /// A request's row: its line, and under it, once opened, the whole of
    /// a detail too long for the line.
    #[allow(clippy::too_many_arguments)]
    fn request_row(
        &mut self,
        key: &RowKey,
        req: &Request,
        resolution: Option<&Resolution>,
        asker: Option<String>,
        open: bool,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let details: Vec<Detail> = (asked::receipts(req, resolution).into_iter())
            .filter_map(|receipt| receipt.asked.detail)
            .collect();
        let folds = details.iter().any(Detail::folds);
        let fold = folds.then(|| {
            ui::text_button(
                "request-details",
                if open { "Hide" } else { "Details" },
                true,
            )
            .debug_selector(|| "request-details".into())
            .on_click(cx.listener(toggle(key)))
            .into_any_element()
        });
        let line = request_line(
            req,
            resolution,
            asker,
            self.select_at(ix, 0),
            self.is_claude(),
            fold,
        );
        if !(folds && open) {
            return line.into_any_element();
        }
        let scroll = (self.wells.entry((key.clone(), Well::Detail)))
            .or_default()
            .clone();
        // The line's own selectable text is paragraph 0.
        let mut paragraph = 1;
        let details = details.iter().map(|detail| {
            let select = self.select_at(ix, paragraph);
            match detail.fields() {
                Ok(fields) => {
                    paragraph += 2 * fields.len();
                    fields_list(&fields, &select)
                }
                Err(text) => {
                    paragraph += 1;
                    pre(text.to_owned(), select).text_color(style::soft())
                }
            }
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(line)
            .child(
                div()
                    .id("request-detail")
                    .debug_selector(|| "request-detail".into())
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    // Under the line's words, past its glyph.
                    .ml(style::space::S2 + style::icon::I13 + style::space::S8)
                    .px(style::space::S10)
                    .py(style::space::S8)
                    .rounded(style::radius::R8)
                    .border_1()
                    .border_color(style::border())
                    .bg(style::panel())
                    .flex()
                    .flex_col()
                    .gap(style::space::S10)
                    .children(details)
                    .child(chasm_ui::scroll_edges::scroll_edges(&scroll).rounded(style::radius::R8)),
            )
            .into_any_element()
    }
}

/// How a plan the agent asked to carry out was answered, `None` while
/// open, as its card's status: a glyph, its tone and a label.
fn plan_status(answer: Option<&Resolution>) -> (AnyElement, Rgba, &'static str) {
    let glyph = |glyph, tone| {
        icon(glyph, style::icon::I13)
            .text_color(tone)
            .into_any_element()
    };
    match answer {
        None => (
            div()
                .flex_none()
                .w(style::icon::I13)
                .flex()
                .justify_center()
                .child(ui::halo_dot(style::wait()))
                .into_any_element(),
            style::wait(),
            "Waiting for approval",
        ),
        Some(Resolution::Approved {
            mode: Some(chasm_model::AgentMode::AcceptEdits),
            ..
        }) => (
            glyph(Icon::Check, style::run()),
            style::run(),
            "Approved, auto-accepting edits",
        ),
        Some(Resolution::Approved {
            mode: None | Some(chasm_model::AgentMode::Default),
            ..
        }) => (
            glyph(Icon::Check, style::run()),
            style::run(),
            "Approved, asking for edits",
        ),
        Some(Resolution::Approved { .. }) => {
            (glyph(Icon::Check, style::run()), style::run(), "Approved")
        }
        Some(Resolution::Denied { .. }) => (
            glyph(Icon::X, style::soft()),
            style::soft(),
            "Kept planning",
        ),
        Some(Resolution::Cancelled {}) => {
            (glyph(Icon::X, style::faint()), style::faint(), "Withdrawn")
        }
        Some(_) => (glyph(Icon::X, style::faint()), style::faint(), "Unanswered"),
    }
}

/// What a request's line is about.
enum What {
    /// A command, a path or a tool, in code type.
    Code(String),
    /// A question, with what was answered where that is known.
    Asked(asked::Receipt),
}

/// A request's line in the transcript: waiting, or how it was answered,
/// a line for each question answered. The card to answer it is in the
/// dock while it is open.
/// A request and how it was answered; a denial's message is selectable as
/// `select`. `asker` names the subagent that asks, where one does. A
/// question reads as its heading, then the option picked where the answer
/// says, then one line of its detail; `fold` opens the rest of the detail.
fn request_line(
    req: &Request,
    resolution: Option<&Resolution>,
    asker: Option<String>,
    select: Select,
    claude: bool,
    fold: Option<AnyElement>,
) -> Div {
    let what = match req {
        Request::Approval { tool, input, .. } if claude && tool == "ExitPlanMode" => input
            .get("planFilePath")
            .and_then(|path| path.as_str())
            .filter(|path| !path.trim().is_empty())
            .map_or_else(|| "Plan".to_owned(), |path| format!("Plan {path}")),
        Request::Approval { tool, input, .. } => {
            let arg = input
                .get("command")
                .or_else(|| input.get("file_path"))
                .and_then(|v| v.as_str())
                .map(|s| s.lines().next().unwrap_or("").to_owned());
            let title = tool_title(tool);
            if let Some(a) = arg {
                format!("{title} {a}")
            } else {
                title
            }
        }
        Request::Question { .. } => String::new(),
        Request::Interactive {} => "Private request".to_owned(),
        Request::Unsupported { subtype, .. } => subtype.clone(),
    };
    // An answer that allowed calls like it from then on: what it granted,
    // under the name its option goes by.
    let always = match (req, resolution) {
        (
            Request::Approval { always: offer, .. },
            Some(Resolution::Approved {
                always: true,
                rules,
                ..
            }),
        ) => Some(always_receipt(offer.as_ref(), rules)),
        _ => None,
    };
    let mut receipts = asked::receipts(req, resolution);
    let answered = matches!(resolution, Some(Resolution::Answered { .. }));
    let whats: Vec<What> = match (&always, receipts.len()) {
        (Some((_, granted)), _) => vec![What::Code(granted.clone().unwrap_or(what))],
        (None, 0) => vec![What::Code(what)],
        // Several questions still open, or over unanswered, are one line.
        (None, 2..) if !answered => {
            let headings = receipts.iter().map(|r| r.asked.heading.as_str());
            let heading = questions_summary(headings);
            receipts.truncate(1);
            receipts[0].asked = asked::Asked {
                heading,
                detail: None,
            };
            receipts.into_iter().map(What::Asked).collect()
        }
        (None, _) => receipts.into_iter().map(What::Asked).collect(),
    };
    let question = matches!(req, Request::Question { .. } | Request::Interactive {});
    let glyph = |declined: bool| -> (AnyElement, _) {
        match resolution {
            None => {
                let (tone, label) = match (question, &asker) {
                    (true, _) => (style::ask(), "Waiting for an answer".into()),
                    (false, Some(asker)) => {
                        (style::wait(), format!("{asker} waiting for approval"))
                    }
                    (false, None) => (style::wait(), "Waiting for approval".into()),
                };
                (
                    div()
                        .flex_none()
                        .w(style::icon::I13)
                        .flex()
                        .justify_center()
                        .child(ui::halo_dot(tone))
                        .into_any_element(),
                    SharedString::from(label),
                )
            }
            Some(r) => {
                let (glyph, tone, label) = match r {
                    Resolution::Approved { .. } => (
                        Icon::Shield,
                        style::run(),
                        always
                            .as_ref()
                            .map_or(SharedString::from("Allowed"), |(label, _)| {
                                label.clone().into()
                            }),
                    ),
                    Resolution::Denied { .. } => (Icon::ShieldX, style::fail(), "Denied".into()),
                    Resolution::Answered { .. } if declined => {
                        (Icon::X, style::fail(), "Answered".into())
                    }
                    Resolution::Answered { .. } => (Icon::Check, style::run(), "Answered".into()),
                    Resolution::Cancelled {} => (Icon::X, style::faint(), "Withdrawn".into()),
                    Resolution::Expired {} => (
                        Icon::X,
                        style::faint(),
                        "Unanswered when the run ended".into(),
                    ),
                    Resolution::Refused {} => {
                        (Icon::X, style::faint(), "Refused automatically".into())
                    }
                };
                (
                    icon(glyph, style::icon::I13)
                        .text_color(tone)
                        .into_any_element(),
                    label,
                )
            }
        }
    };
    let message = match resolution {
        Some(Resolution::Denied {
            message: Some(m), ..
        }) => Some(m.clone()),
        _ => None,
    };
    let line = |what: What| {
        let declined = matches!(&what, What::Asked(receipt) if receipt.declined);
        let (glyph, label) = glyph(declined);
        // A long subagent name gives way before the line's subject does.
        let label = ellipsis(label)
            .flex_none()
            .max_w(relative(0.6))
            .text_color(style::faint());
        let row = div().flex().items_center().gap_2().min_w_0().child(glyph);
        match what {
            What::Code(what) => row.child(label).child(
                ellipsis(what)
                    .ty(style::ty::CAPTION.mono())
                    .text_color(style::soft()),
            ),
            What::Asked(receipt) => {
                let asked::Receipt { asked, answer, .. } = receipt;
                // A heading of several lines reads on as one.
                let heading = asked.heading.lines().collect::<Vec<_>>().join(" ");
                // The heading keeps its place before what follows it does.
                let heading = if answer.is_some() || asked.detail.is_some() {
                    ellipsis(heading).flex_none().max_w(relative(0.55))
                } else {
                    ellipsis(heading)
                };
                let row = match answer {
                    // The answer says the question was answered.
                    Some(answer) => row
                        .child(heading)
                        .child(div().flex_none().text_color(style::faint()).child("→"))
                        .child(
                            ellipsis(answer)
                                .flex_none()
                                .max_w(relative(0.25))
                                .text_color(style::text()),
                        ),
                    None => row.child(label).child(heading.text_color(style::soft())),
                };
                row.children(asked.detail.as_ref().map(detail_line))
            }
        }
    };
    let mut lines: Vec<Div> = whats.into_iter().map(line).collect();
    if let Some(m) = message
        && let Some(last) = lines.pop()
    {
        // Clipped rather than ellipsized, as selectable text is.
        lines.push(
            last.child(
                div()
                    .min_w_0()
                    .flex()
                    .gap(style::space::S4)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(style::faint())
                    .child(div().flex_none().child("·"))
                    .child(plain(m).selectable(Some(select))),
            ),
        );
    }
    if let Some(fold) = fold
        && let Some(last) = lines.pop()
    {
        lines.push(last.child(fold));
    }
    div()
        .flex()
        .flex_col()
        .gap(style::space::S4)
        .min_w_0()
        .pl(style::space::S2)
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .children(lines)
        .when(crate::dev_control::targets_enabled(), |d| {
            match (req, resolution) {
                (Request::Approval { .. }, Some(Resolution::Denied { .. })) => {
                    d.child(crate::dev_control::target("approval-denied"))
                }
                _ => d,
            }
        })
}

/// One line of a question's detail, in code type: each argument's key
/// fainter than its value.
fn detail_line(detail: &Detail) -> Div {
    let (line, keys) = detail.line();
    let faint = HighlightStyle {
        color: Some(style::faint().into()),
        ..Default::default()
    };
    div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
        .child(StyledText::new(line).with_highlights(keys.into_iter().map(|key| (key, faint))))
}

const ALWAYS: &str = "Always allow";

/// A provider option is a complete action. Only a label that starts
/// with "Always allow" has a grant to set separately in code type.
pub(super) fn always_option_label(label: &str) -> (&str, Option<String>) {
    match label.strip_prefix(ALWAYS) {
        Some(rest) => {
            let grant = rest.replace('`', "");
            (
                ALWAYS,
                Some(grant.trim().to_owned()).filter(|s| !s.is_empty()),
            )
        }
        None if label.trim().is_empty() => (ALWAYS, None),
        None => (label, None),
    }
}

/// How an answer that allowed calls like it from then on reads: "Always
/// allow" and the rules it added, else those `offer` named; for an option
/// labelled "Always allow …", the rest of its label; for another option,
/// such as one allowing for the session, its own label. With no grant
/// named, the line names the request.
fn always_receipt(
    offer: Option<&chasm_model::AlwaysOffer>,
    granted: &[chasm_model::PermissionRule],
) -> (String, Option<String>) {
    let named = |rules: &[chasm_model::PermissionRule]| {
        (!rules.is_empty()).then(|| rules.iter().map(rule_text).collect::<Vec<_>>().join(", "))
    };
    if let Some(rules) = named(granted) {
        return (ALWAYS.to_owned(), Some(rules));
    }
    match offer {
        Some(chasm_model::AlwaysOffer::Rules { rules }) => (ALWAYS.to_owned(), named(rules)),
        Some(chasm_model::AlwaysOffer::Option { label, .. }) => {
            let (action, grant) = always_option_label(label);
            (action.to_owned(), grant)
        }
        None => (ALWAYS.to_owned(), None),
    }
}

/// A rule as the agent writes it: `Bash(git *)` for one over some of a
/// tool's calls, the tool for one over all of them.
fn rule_text(rule: &chasm_model::PermissionRule) -> String {
    match rule.content.as_deref() {
        None => rule.tool.clone(),
        Some(content) => match content.strip_suffix(":*") {
            Some("") => format!("{}(*)", rule.tool),
            Some(prefix) => format!("{}({prefix} *)", rule.tool),
            None => format!("{}({content})", rule.tool),
        },
    }
}

/// A mention of `path` in a sent prompt (`.umen`): its icon, and the path
/// in a chip, at text zoom `zoom`.
/// A sent prompt's command (`.uchip`), as typed: a chip in the ask
/// colour, with a book if it starts a skill.
fn command_chip(typed: &str, skill: bool, zoom: f32) -> Segment {
    Segment {
        text: SharedString::from(typed.to_owned()),
        family: Some(style::mono()),
        features: Some(chasm_ui::tokens::font::code()),
        scale: Some(style::ty::CODE.size.0 / style::ty::BODY.size.0),
        color: Some(style::accent().into()),
        chip: Some(
            chasm_ui::inline_text::Chip {
                background: style::mix(style::accent(), 0.13, style::panel2()).into(),
                border: Some(style::mix(style::accent(), 0.28, style::border()).into()),
                radius: style::radius::R5,
                pad_x: px(5.5),
                pad_top: px(1.),
                pad_bottom: px(1.),
                icon: skill.then(|| chasm_ui::inline_text::Icon {
                    path: Icon::Book.path().into(),
                    size: px(11.),
                    gap: px(4.),
                    color: Some(style::accent().into()),
                }),
                joins_next: false,
            }
            .zoomed(zoom),
        ),
        ..Segment::default()
    }
}

/// A subagent card's header, without its status: its role, and the name
/// of the model it runs and its effort, where the harness says.
fn subagent_header(
    group: &SharedString,
    description: &str,
    model: Option<String>,
    effort: Option<String>,
) -> Stateful<Div> {
    let runs_on = [model, effort]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(DOT);
    div()
        .id("subagent")
        .group(group.clone())
        .child(Hover::probe(group.clone()))
        .relative()
        .flex()
        .items_center()
        .gap_2()
        .h(style::height::H30)
        .px(style::space::S10)
        .ty(style::ty::LABEL)
        .text_color(style::text2())
        .child(icon(Icon::Agent, style::icon::I13).text_color(style::faint()))
        .child(chip("agent"))
        .child(
            ellipsis(description.to_owned())
                .flex_shrink_0()
                .max_w(style::r(240.)),
        )
        .child(
            ellipsis(runs_on)
                .flex_1()
                .ty(style::ty::CAPTION)
                .text_color(style::faint()),
        )
}

/// A subagent card's frame.
fn subagent_card() -> Div {
    div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(style::border())
        .rounded(style::radius::R8)
        .overflow_hidden()
}

/// A part of a subagent's card below its header.
fn card_section() -> Div {
    div()
        .border_t_1()
        .border_color(style::border())
        .px(style::space::S10)
        .py(style::space::S8)
}

/// A part of a row that opens below it on its own: those of a detached
/// subagent's card, and a browser note's layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Disclosure {
    /// The task a subagent was given.
    Prompt,
    /// Its steps.
    Activity,
    /// What it sent back.
    Report,
    /// The layout sent with a browser note's crop, by the image's number.
    Layout(usize),
}

impl Disclosure {
    /// The well it shows in.
    pub(super) fn well(self) -> Well {
        match self {
            Self::Prompt => Well::Prompt,
            Self::Activity => Well::Activity,
            Self::Report => Well::Report,
            Self::Layout(image) => Well::Layout(image),
        }
    }
}

/// What of a detached subagent's work its card's open parts grow with.
pub(super) fn child_extent(child: &chasm_model::ChildWork) -> impl Hash {
    (
        child.step_count,
        child.steps.len(),
        child.messages.len(),
        child.messages.last().map(|m| m.text.len()),
    )
}

/// Where a detached subagent is, by its own records once it has any.
fn detached_status(item: &Item, child: Option<&chasm_model::ChildWork>) -> SubagentStatus {
    use chasm_model::ChildStatus;
    let Some(child) = child else {
        return if item.subagent_launched() {
            SubagentStatus::Launched
        } else {
            subagent_status(item)
        };
    };
    let took_ms = child.started_ms.zip(child.ended_ms).map(|(s, e)| e - s);
    let finished = |word, color| SubagentStatus::Finished {
        word,
        took_ms,
        color,
    };
    match child.status {
        ChildStatus::Working => SubagentStatus::Running {
            word: "working for",
            since_ms: child.started_ms.unwrap_or(item.at_ms),
        },
        ChildStatus::Idle => finished("done", style::faint()),
        ChildStatus::Failed { .. } => finished("failed", style::fail()),
        ChildStatus::Stopped => finished("stopped", style::wait()),
    }
}

/// The one line a detached subagent's card shows of its work.
#[derive(Clone, Debug, PartialEq)]
enum Preview {
    /// Its latest step, running unless `done`.
    Step {
        tool: ToolKind,
        name: String,
        input: serde_json::Value,
        done: bool,
    },
    /// What it sent back, summed up, after `lead` if it may not be a
    /// report.
    Said {
        lead: Option<&'static str>,
        text: String,
    },
    Note(&'static str),
    Failed(String),
}

fn child_preview(child: Option<&chasm_model::ChildWork>) -> Preview {
    use chasm_model::ChildStatus;
    let Some(child) = child else {
        return Preview::Note("Waiting for it to start");
    };
    let step = child.steps.last();
    let message = child.messages.last();
    let said = |lead| {
        let text = message.and_then(|m| report_summary(&m.text));
        match (lead, text) {
            (_, Some(text)) => Preview::Said { lead, text },
            (lead, None) => Preview::Note(lead.unwrap_or("Message received")),
        }
    };
    let stepped = |done| {
        step.map(|s| Preview::Step {
            tool: s.tool,
            name: s.name.clone(),
            input: s.input.clone(),
            done: done || s.outcome.is_some(),
        })
    };
    match &child.status {
        ChildStatus::Failed { message } => {
            Preview::Failed(message.clone().unwrap_or_else(|| "It failed".to_owned()))
        }
        ChildStatus::Working => {
            // A message after its latest step may be progress or a report.
            let newer = message.is_some_and(|m| {
                step.is_none_or(|s| m.at_ms.zip(s.at_ms).is_some_and(|(m, s)| m >= s))
            });
            if newer {
                said(Some("Message received"))
            } else {
                stepped(false).unwrap_or(Preview::Note("Starting"))
            }
        }
        ChildStatus::Idle | ChildStatus::Stopped if message.is_some() => said(None),
        ChildStatus::Idle => stepped(true).unwrap_or(Preview::Note("Finished without a report")),
        ChildStatus::Stopped => stepped(true).unwrap_or(Preview::Note("Stopped")),
    }
}

/// The first thing `report` says, as a line of plain text: its first
/// finding or sentence, past headings, rules, code, tables and the lines
/// that introduce a list. `None` if it says nothing in prose.
fn report_summary(report: &str) -> Option<String> {
    let mut fenced = false;
    for line in report.lines() {
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        let rule = line.len() >= 3
            && (line.chars().all(|c| c == '-' || c == ' ')
                || line.chars().all(|c| c == '*' || c == ' ')
                || line.chars().all(|c| c == '_' || c == ' '));
        if fenced
            || line.is_empty()
            || rule
            || line.starts_with('#')
            || line.starts_with('|')
            || line.ends_with(':')
        {
            continue;
        }
        let text = inline_plain(list_item(line.trim_start_matches('>').trim()));
        let text = first_sentence(text.trim());
        if !text.is_empty() {
            return Some(text.to_owned());
        }
    }
    None
}

/// `line` without the marker of a list item it starts.
fn list_item(line: &str) -> &str {
    for bullet in ["- [ ] ", "- [x] ", "- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(bullet) {
            return rest;
        }
    }
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits > 0
        && let Some(rest) = line[digits..]
            .strip_prefix(". ")
            .or_else(|| line[digits..].strip_prefix(") "))
    {
        return rest;
    }
    line
}

/// Markdown's inline `text` as plain text: without emphasis or code
/// marks, its links as their text.
fn inline_plain(text: &str) -> String {
    let text = text.replace("**", "").replace("__", "").replace('`', "");
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|close| {
            let target = &after[close + 2..];
            Some((close, target.find(')')?))
        });
        let Some((close, end)) = link else {
            out.push_str(&rest[..=open]);
            rest = after;
            continue;
        };
        out.push_str(&rest[..open]);
        out.push_str(&after[..close]);
        rest = &after[close + 2 + end + 1..];
    }
    out.push_str(rest);
    out
}

/// A thought as one line. A summary in sections that each open with a
/// bold title, as OpenAI models write them, shows its latest finished
/// title without its markers; other text shows its words.
fn thought_line(text: &str) -> String {
    if !text.trim_start().starts_with("**") {
        return text.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    fn title(line: &str) -> Option<&str> {
        let inner = line.trim().strip_prefix("**")?.strip_suffix("**")?.trim();
        (!inner.is_empty() && !inner.contains("**")).then_some(inner)
    }
    // A title still streaming has no closing markers yet, so the one
    // before it shows until it closes.
    text.lines()
        .rev()
        .find_map(title)
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// `text` up to the end of its first sentence.
fn first_sentence(text: &str) -> &str {
    let bytes = text.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if matches!(b, b'.' | b'!' | b'?') && bytes.get(i + 1) == Some(&b' ') {
            return &text[..=i];
        }
    }
    text
}

/// Where a subagent is: started and not yet at work, running since its
/// start, or finished, with how long it took when its end is known.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SubagentStatus {
    Launched,
    Running {
        /// What it is said to do, before for how long: `running for`.
        word: &'static str,
        since_ms: i64,
    },
    Finished {
        word: &'static str,
        took_ms: Option<i64>,
        color: Rgba,
    },
}

fn subagent_status(item: &Item) -> SubagentStatus {
    let ItemBody::Subagent {
        result,
        ended_ms,
        agent,
        ..
    } = &item.body
    else {
        unreachable!("only a subagent has a subagent's status");
    };
    let took_ms = ended_ms.map(|end| end - item.at_ms);
    let finished = |word, color| SubagentStatus::Finished {
        word,
        took_ms,
        color,
    };
    match result.as_ref() {
        Some(_) if agent.closed => finished("closed", style::wait()),
        _ if item.status == ItemStatus::Interrupted => finished("interrupted", style::wait()),
        Some(r) if r.outcome == ToolOutcome::Interrupted => finished("interrupted", style::wait()),
        Some(r) if r.outcome == ToolOutcome::Error => finished("failed", style::fail()),
        _ if item.subagent_runs() => SubagentStatus::Running {
            word: "running for",
            since_ms: item.at_ms,
        },
        _ => finished("done", style::faint()),
    }
}

impl SubagentStatus {
    fn color(&self) -> Rgba {
        match self {
            Self::Launched => style::faint(),
            Self::Running { .. } => style::run(),
            Self::Finished { color, .. } => *color,
        }
    }

    /// `launched`, `done in 41.0s`, `failed after 3m 05s`, or, at
    /// `now_ms`, `running for 12s`.
    fn label(&self, now_ms: i64) -> String {
        match *self {
            Self::Launched => "launched".to_owned(),
            Self::Running { word, since_ms } => format!(
                "{word} {}",
                super::dock::duration((now_ms - since_ms) / 1000)
            ),
            Self::Finished {
                word,
                took_ms: Some(ms),
                ..
            } => {
                let joint = if word == "done" { "in" } else { "after" };
                format!("{word} {joint} {}", super::dock::duration_ms(ms))
            }
            Self::Finished { word, .. } => word.to_owned(),
        }
    }

    /// [`Self::label`], counting up each second while it runs.
    fn element(self, id: &chasm_model::ItemId) -> AnyElement {
        if !matches!(self, Self::Running { .. }) {
            return div().child(self.label(0)).into_any_element();
        }
        div()
            .with_animation(
                ElementId::Name(format!("subagent-for-{id}").into()),
                gpui::Animation::new(std::time::Duration::from_secs(1))
                    .repeat()
                    .with_max_fps(1.),
                move |el, _| {
                    let now = crate::sidebar::now_ms();
                    el.child(self.label(now))
                },
            )
            .into_any_element()
    }
}

/// A notice across the transcript, its text selectable as `select`.
fn notice_row(notice: &Notice, action: Option<AnyElement>, select: Select) -> AnyElement {
    let rules = match notice {
        Notice::Restarted { rules } => rules.as_slice(),
        _ => &[],
    };
    notice_with_rules(notice, action, select, rules)
}

fn notice_with_rules(
    notice: &Notice,
    action: Option<AnyElement>,
    select: Select,
    rules: &[PermissionRule],
) -> AnyElement {
    let (text, color) = notice_text(notice);
    divider(
        with_kept_rules(text, rules),
        color,
        notice_glyph(notice),
        action,
        select,
        kept_rules_tip(rules),
    )
}

/// A change to the agent's context, its text selectable as `select`: a
/// compaction while it runs and once it ended, or a reset. Hovered, it
/// tells when it happened.
pub(crate) fn context_row(
    notice: &Notice,
    status: ItemStatus,
    at_ms: i64,
    select: Select,
) -> AnyElement {
    let (text, color) = context_text(notice, status);
    let glyph = match (notice, status) {
        (Notice::Compacting {}, ItemStatus::Streaming) => {
            Some(super::ui::spinner(style::icon::I12, style::faint()))
        }
        _ => notice_glyph(notice),
    };
    let when = super::heartbeats::clock(at_ms, crate::sidebar::now_ms());
    let tip = (!when.is_empty()).then(|| SharedString::from(when));
    divider(text, color, glyph, None, select, tip)
}

/// What a [`context_row`] says, and in what color: a compaction no
/// longer running says it stopped.
pub(crate) fn context_text(notice: &Notice, status: ItemStatus) -> (String, Rgba) {
    match (notice, status) {
        (Notice::Compacting {}, status) if status != ItemStatus::Streaming => {
            ("Compaction stopped".to_owned(), style::wait())
        }
        _ => notice_text(notice),
    }
}

/// What a notice's divider says, and in what color.
fn notice_text(notice: &Notice) -> (String, Rgba) {
    match notice {
        Notice::ProviderRetry { retry } => (
            super::dock::retry_text(retry, "Retried", None),
            style::wait(),
        ),
        Notice::Compacted {
            pre_tokens,
            post_tokens,
        } => {
            let k = |n: u64| format!("{}k", (n + 500) / 1000);
            let text = match (pre_tokens, post_tokens) {
                (Some(a), Some(b)) => format!("Context compacted · {} → {} tokens", k(*a), k(*b)),
                _ => "Context compacted".to_owned(),
            };
            (text, style::faint())
        }
        Notice::Compacting {} => ("Compacting context…".to_owned(), style::faint()),
        Notice::CompactFailed { message } => (
            match message {
                Some(message) => format!("Couldn't compact context · {message}"),
                None => "Couldn't compact context".to_owned(),
            },
            style::fail(),
        ),
        Notice::ContextReset { cause } => (reset_text(*cause).to_owned(), style::faint()),
        Notice::Interrupted {} => ("Interrupted".to_owned(), style::wait()),
        Notice::Vcs { kind, branch, .. } => (vcs_text(kind, branch.as_deref()), style::faint()),
        Notice::Published {
            provider,
            identifier,
            action,
            ..
        } => (
            published_text(provider, identifier, action.as_deref()),
            style::faint(),
        ),
        Notice::Note { text, warn, .. } => (
            text.clone(),
            if *warn { style::wait() } else { style::faint() },
        ),
        Notice::ModelChanged { model } => (
            format!("Model changed to {}", chasm_model::model_short_name(model)),
            style::faint(),
        ),
        Notice::Goal { objective, status } => super::goal::notice_text(objective, *status),
        Notice::RunEnded { outcome } => (run_ended(outcome), style::faint()),
        Notice::Restarted { .. } => ("Started the agent again".to_owned(), style::faint()),
        Notice::Error { message } => (format!("Error · {message}"), style::fail()),
        Notice::SignedOut {} => ("Signed out".to_owned(), style::fail()),
        Notice::Forked { title, .. } => (
            match title {
                Some(title) => format!("Forked from “{title}”"),
                None => "Forked from another session".to_owned(),
            },
            style::faint(),
        ),
        Notice::SideChat { title, .. } => (
            match title {
                Some(title) => format!("Context from “{title}”"),
                None => "Context from another session".to_owned(),
            },
            style::faint(),
        ),
        Notice::HandedOver { harness, title, .. } => (
            match title {
                Some(title) => format!(
                    "Handed over from {} · “{title}”",
                    crate::harness::short_name(*harness)
                ),
                None => format!("Handed over from {}", crate::harness::short_name(*harness)),
            },
            style::faint(),
        ),
        Notice::Imported { omitted, .. } => (
            match omitted {
                0 => "Earlier, outside Chasm".to_owned(),
                1 => "Earlier, outside Chasm · 1 earlier prompt not shown".to_owned(),
                n => format!("Earlier, outside Chasm · {n} earlier prompts not shown"),
            },
            style::faint(),
        ),
        Notice::Rewound {
            prompt,
            files,
            context,
            ..
        } => (rewound(prompt, files, *context), style::faint()),
    }
}

/// What a context reset's divider says, by what caused it.
fn reset_text(cause: ResetCause) -> &'static str {
    match cause {
        ResetCause::Clear | ResetCause::Other => "Context cleared",
        ResetCause::PlanExit => "Context cleared to carry out the plan",
        ResetCause::FreshSession => "Context cleared for a fresh session",
        ResetCause::Onboarding => "Context cleared after onboarding",
    }
}

/// The glyph before a notice's text, for those that have one.
fn notice_glyph(notice: &Notice) -> Option<AnyElement> {
    let faint = |glyph| {
        Some(
            icon(glyph, style::icon::I12)
                .text_color(style::faint())
                .into_any_element(),
        )
    };
    match notice {
        Notice::Compacting {} | Notice::Compacted { .. } | Notice::CompactFailed { .. } => {
            faint(Icon::Compact)
        }
        Notice::Forked { .. } => faint(Icon::Fork),
        Notice::Goal { .. } => faint(Icon::Target),
        Notice::SideChat { .. } => faint(Icon::Messages),
        Notice::Rewound { .. } => faint(Icon::Undo),
        Notice::HandedOver { harness, .. } | Notice::Imported { harness, .. } => Some(
            crate::harness::mark(*harness, style::icon::I12, style::faint(), 0.8)
                .into_any_element(),
        ),
        _ => None,
    }
}

/// A hairline across the transcript with `text` in `color` at its middle,
/// after `glyph` and before `action`; hovering the text shows `tip`.
fn divider(
    text: String,
    color: Rgba,
    glyph: Option<AnyElement>,
    action: Option<AnyElement>,
    select: Select,
    tip: Option<SharedString>,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_3()
        .ty(style::ty::CAPTION)
        .text_color(color)
        .child(
            div()
                .flex_1()
                .h(style::border::HAIRLINE)
                .bg(style::border()),
        )
        .children(glyph)
        .child(
            div()
                .id("notice-text")
                .flex_none()
                .max_w(relative(0.8))
                .child(plain(text).selectable(Some(select)))
                .when_some(tip, |d, tip| {
                    d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                }),
        )
        .children(action)
        .child(
            div()
                .flex_1()
                .h(style::border::HAIRLINE)
                .bg(style::border()),
        )
        .into_any_element()
}

/// What the agent's git command did: "Pushed main".
fn vcs_text(kind: &str, branch: Option<&str>) -> String {
    let on = |word: &str, joint: &str| match branch {
        Some(b) => format!("{word}{joint}{b}"),
        None => word.to_owned(),
    };
    match kind {
        "commit" => on("Committed", " on "),
        "push" => on("Pushed", " "),
        "checkout" => on("Switched branch", " to "),
        "pull" => on("Pulled", " into "),
        "merge" => on("Merged", " into "),
        "rebase" => on("Rebased", " "),
        other => on(&format!("Changed the repository ({other})"), " on "),
    }
}

/// What the agent did with a pull request: "Opened PR #12".
fn published_text(provider: &str, identifier: &str, action: Option<&str>) -> String {
    let change = match provider {
        "gitlab" => format!("MR !{identifier}"),
        "gerrit" => format!("change {identifier}"),
        _ => format!("PR #{identifier}"),
    };
    match action {
        Some("created") => format!("Opened {change}"),
        Some("edited") => format!("Edited {change}"),
        Some("merged") => format!("Merged {change}"),
        Some("commented") => format!("Commented on {change}"),
        Some("closed") => format!("Closed {change}"),
        Some("reopened") => format!("Reopened {change}"),
        Some("ready") => format!("Marked {change} ready for review"),
        Some("draft") => format!("Marked {change} as a draft"),
        Some("auto-merge-enabled") => format!("Turned on auto-merge for {change}"),
        Some("auto-merge-disabled") => format!("Turned off auto-merge for {change}"),
        Some("pushed") => format!("Pushed to {change}"),
        Some("checked-out") => format!("Checked out {change}"),
        Some("started") => format!("Working on {change}"),
        _ => format!("Updated {change}"),
    }
}

fn run_ended(outcome: &RunOutcome) -> String {
    match outcome {
        RunOutcome::Exited {
            status: Some(0), ..
        } => "Agent exited".to_owned(),
        RunOutcome::Exited {
            status: Some(s), ..
        } => format!("Agent exited with status {s}"),
        RunOutcome::Exited {
            signal: Some(9), ..
        } => "Agent was killed".to_owned(),
        RunOutcome::Exited {
            signal: Some(s), ..
        } => format!("Agent ended by signal {s}"),
        RunOutcome::Exited { .. } => "Agent exited".to_owned(),
        RunOutcome::Restarted {} => {
            "Agent stopped to restart with the new approvals mode".to_owned()
        }
        RunOutcome::IdleStopped {} => "Agent stopped while idle".to_owned(),
        RunOutcome::Interrupted {
            reason: InterruptReason::HostRestart,
        } => "Run lost when the machine restarted".to_owned(),
        RunOutcome::Interrupted {
            reason: InterruptReason::ShimCrash,
        } => "Run lost: its chasm-shim crashed".to_owned(),
        RunOutcome::SpawnFailed { message } => format!("The agent didn't start: {message}"),
        RunOutcome::Rewound {
            prompt,
            files,
            context,
            ..
        } => rewound(prompt, files, *context),
    }
}

/// The name a kept rule goes by: what it allows of its tool, else the
/// tool.
fn rule_name(rule: &PermissionRule) -> &str {
    rule.content.as_deref().unwrap_or(&rule.tool)
}

/// Name the one rule kept, or count several, which [`kept_rules_tip`] lists.
fn with_kept_rules(text: String, rules: &[PermissionRule]) -> String {
    match rules {
        [] => text,
        [rule] => format!("{text} · kept your “always allow {}” rule", rule_name(rule)),
        rules => format!("{text} · kept your {} always-allow rules", rules.len()),
    }
}

/// The rules the divider counts, one per line, for its tooltip.
fn kept_rules_tip(rules: &[PermissionRule]) -> Option<SharedString> {
    (rules.len() > 1).then(|| {
        rules
            .iter()
            .map(|r| format!("Always allow {}", rule_name(r)))
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    })
}

/// A rewind's notice: where it went back to, what became of the files, and
/// whether the agent gets the conversation kept as context.
fn rewound(prompt: &str, files: &chasm_model::RewoundFiles, context: bool) -> String {
    let files = match files {
        chasm_model::RewoundFiles::Kept {} => String::new(),
        chasm_model::RewoundFiles::Restored { paths: 1 } => " · 1 file restored".to_owned(),
        chasm_model::RewoundFiles::Restored { paths } => format!(" · {paths} files restored"),
        chasm_model::RewoundFiles::Failed { message } => {
            format!(" · files not restored: {message}")
        }
    };
    let context = match context {
        true => " · the agent gets the earlier conversation with the next prompt",
        false => "",
    };
    format!("Rewound to before “{prompt}”{files}{context}")
}

#[cfg(test)]
mod tests {
    use chasm_model::{ItemId, ScopeId};
    use chasm_protocol::{ItemRev, TimelinePos};

    use super::*;

    #[test]
    fn a_rewind_lists_kept_rules_alongside_the_file_and_context_outcomes() {
        let rules = ["Read", "Write"].map(|tool| PermissionRule {
            tool: tool.into(),
            content: None,
        });
        let restored = chasm_model::RewoundFiles::Restored { paths: 1 };
        assert_eq!(
            with_kept_rules(rewound("edit", &restored, false), &rules[..1]),
            "Rewound to before “edit” · 1 file restored · kept your “always allow Read” rule"
        );
        let failed = chasm_model::RewoundFiles::Failed {
            message: "busy".into(),
        };
        assert_eq!(
            with_kept_rules(rewound("edit", &failed, true), &rules),
            "Rewound to before “edit” · files not restored: busy · the agent gets the earlier \
             conversation with the next prompt · kept your 2 always-allow rules"
        );
        assert_eq!(
            kept_rules_tip(&rules).as_deref(),
            Some("Always allow Read\nAlways allow Write")
        );
    }

    #[test]
    fn a_tail_shows_the_last_lines_a_terminal_would() {
        let out =
            "  Compiling a\n\n\u{1b}[1;32m   Compiling\u{1b}[0m b\nprogress 10%\rprogress 90%\r\n";
        assert_eq!(last_printed(out, 2), ["Compiling b", "progress 90%"]);
        assert_eq!(last_printed(out, 1), ["progress 90%"]);
        assert_eq!(printed(out).len(), 3);
        // A progress bar mid-redraw shows its last state.
        assert_eq!(last_printed("10%\r50%\r", 1), ["50%"]);
        let link = "\u{1b}]8;;file:///a.rs\u{7}a.rs\u{1b}]8;;\u{1b}\\ \u{1b}[?25lok";
        assert_eq!(last_printed(link, 1), ["a.rs ok"]);
        assert!(last_printed("\n  \n", 2).is_empty());
    }

    #[test]
    fn a_titled_summary_shows_its_latest_title_as_its_line() {
        // OpenAI summaries: sections of a bold title, often alone.
        let titles = "**Reviewing alias mapping tests**\n\n**Running app clippy check**\n\n";
        assert_eq!(thought_line(titles), "Running app clippy check");
        let bodied =
            "**Checking tests**\n\nThe tests cover\nboth cases.\n\n**Running  checks**\n\nNext.";
        assert_eq!(thought_line(bodied), "Running checks");
        // A title still streaming leaves the one before it.
        assert_eq!(
            thought_line(&format!("{titles}**Running app pa")),
            "Running app clippy check"
        );
        assert_eq!(thought_line("**Runn"), "");
        // Other thinking reads as its words.
        assert_eq!(
            thought_line("I should **check**\n\nthe tests"),
            "I should **check** the tests"
        );
    }

    #[test]
    fn always_allow_names_what_it_granted() {
        let rule = |tool: &str, content: Option<&str>| chasm_model::PermissionRule {
            tool: tool.into(),
            content: content.map(Into::into),
        };
        let offer = |rules| chasm_model::AlwaysOffer::Rules { rules };
        let option = |label: &str| chasm_model::AlwaysOffer::Option {
            option_id: "o".into(),
            label: label.into(),
            warning: None,
        };
        let receipt = |offer: Option<&chasm_model::AlwaysOffer>, granted: &[_]| {
            let (label, granted) = always_receipt(offer, granted);
            (label, granted.unwrap_or_default())
        };
        let s = |label: &str, granted: &str| (label.to_owned(), granted.to_owned());
        // What the answer added wins over what was offered.
        assert_eq!(
            receipt(
                Some(&offer(vec![rule("Bash", Some("ls"))])),
                &[rule("Bash", Some("git:*")), rule("Read", None)]
            ),
            s("Always allow", "Bash(git *), Read")
        );
        assert_eq!(
            receipt(Some(&offer(vec![rule("Bash", Some("cargo test"))])), &[]),
            s("Always allow", "Bash(cargo test)")
        );
        assert_eq!(
            receipt(None, &[rule("Bash", Some(":*"))]),
            s("Always allow", "Bash(*)")
        );
        assert_eq!(
            receipt(Some(&option("Always allow `git` commands")), &[]),
            s("Always allow", "git commands")
        );
        assert_eq!(
            receipt(Some(&option("Allow for this session")), &[]),
            s("Allow for this session", "")
        );
        assert_eq!(
            receipt(Some(&option("Always allow")), &[]),
            s("Always allow", "")
        );
        assert_eq!(receipt(None, &[]), s("Always allow", ""));
    }

    /// A subagent its call only started, as agy's are.
    fn launched(at_ms: i64) -> Item {
        Item {
            id: ItemId::tool(chasm_model::RunSeq(1), "call_1"),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms,
            body: ItemBody::Subagent {
                task: None,
                description: "Neon Code Reviewer".to_owned(),
                prompt: "Review the diff.".to_owned(),
                result: Some(ToolResult {
                    outcome: ToolOutcome::Success,
                    preview: String::new(),
                    full: None,
                    patch: Vec::new(),
                    exit_code: None,
                }),
                ended_ms: None,
                agent: chasm_model::AgentInfo {
                    call: Some("call_1".to_owned()),
                    detached: true,
                    ..Default::default()
                },
            },
        }
    }

    fn child(status: chasm_model::ChildStatus) -> chasm_model::ChildWork {
        chasm_model::ChildWork {
            call: "call_1".to_owned(),
            status,
            started_ms: Some(1_000),
            ended_ms: None,
            model: Some("gemini-4-neon-medium".to_owned()),
            steps: Vec::new(),
            step_count: 0,
            messages: Vec::new(),
        }
    }

    fn step(at_ms: i64, outcome: Option<ToolOutcome>) -> chasm_model::ChildStep {
        chasm_model::ChildStep {
            tool: ToolKind::Read,
            name: "view_file".to_owned(),
            input: serde_json::json!({"file_path": "/w/harness.rs"}),
            at_ms: Some(at_ms),
            outcome,
        }
    }

    fn message(at_ms: i64, text: &str) -> chasm_model::ChildMessage {
        chasm_model::ChildMessage {
            id: format!("m{at_ms}"),
            at_ms: Some(at_ms),
            text: text.to_owned(),
        }
    }

    /// A detached subagent reads as launched until its records show it at
    /// work, then counts from its first assignment, and once settled
    /// tells how long it took by its own clock, not its call's.
    #[test]
    fn a_detached_subagent_is_timed_by_its_own_work() {
        use chasm_model::ChildStatus;
        let item = launched(500);
        assert_eq!(detached_status(&item, None), SubagentStatus::Launched);
        assert_eq!(detached_status(&item, None).label(0), "launched");
        let working = child(ChildStatus::Working);
        assert_eq!(
            detached_status(&item, Some(&working)).label(13_500),
            "working for 12s"
        );
        let mut done = child(ChildStatus::Idle);
        done.started_ms = Some(1_000);
        done.ended_ms = Some(156_403);
        assert_eq!(
            detached_status(&item, Some(&done)).label(0),
            "done in 2m 35s"
        );
        let mut stopped = child(ChildStatus::Stopped);
        stopped.ended_ms = Some(4_000);
        assert_eq!(
            detached_status(&item, Some(&stopped)).label(0),
            "stopped after 3.0s"
        );
        let failed = child(ChildStatus::Failed { message: None });
        assert_eq!(detached_status(&item, Some(&failed)).label(0), "failed");
        // A launch the turn cut off never started one.
        let mut cut = launched(500);
        cut.status = ItemStatus::Interrupted;
        assert_eq!(detached_status(&cut, None).label(0), "interrupted");
    }

    /// The card's one line: the latest step while it works, in the past
    /// tense once that step is done; a message that came after it, which
    /// may be progress; and once settled, what it sent back.
    #[test]
    fn a_detached_subagent_previews_its_latest_work() {
        use chasm_model::ChildStatus;
        assert_eq!(
            child_preview(None),
            Preview::Note("Waiting for it to start")
        );
        let mut work = child(ChildStatus::Working);
        assert_eq!(child_preview(Some(&work)), Preview::Note("Starting"));
        work.steps.push(step(2_000, None));
        let Preview::Step { done, tool, .. } = child_preview(Some(&work)) else {
            panic!("a step");
        };
        assert!(!done);
        assert_eq!(tool, ToolKind::Read);
        work.steps[0].outcome = Some(ToolOutcome::Success);
        assert!(matches!(
            child_preview(Some(&work)),
            Preview::Step { done: true, .. }
        ));
        work.messages
            .push(message(3_000, "Halfway: **no bugs** so far."));
        assert_eq!(
            child_preview(Some(&work)),
            Preview::Said {
                lead: Some("Message received"),
                text: "Halfway: no bugs so far.".to_owned()
            }
        );
        // More work after it shows instead.
        work.steps.push(step(4_000, None));
        assert!(matches!(
            child_preview(Some(&work)),
            Preview::Step { done: false, .. }
        ));
        let mut done = work.clone();
        done.status = ChildStatus::Idle;
        done.messages.push(message(5_000, "Looks good. Ship it."));
        assert_eq!(
            child_preview(Some(&done)),
            Preview::Said {
                lead: None,
                text: "Looks good.".to_owned()
            }
        );
        done.messages.clear();
        assert!(matches!(
            child_preview(Some(&done)),
            Preview::Step { done: true, .. }
        ));
        done.steps.clear();
        assert_eq!(
            child_preview(Some(&done)),
            Preview::Note("Finished without a report")
        );
        let failed = child(ChildStatus::Failed {
            message: Some("quota exceeded".to_owned()),
        });
        assert_eq!(
            child_preview(Some(&failed)),
            Preview::Failed("quota exceeded".to_owned())
        );
        // A message of nothing but structure is still a message.
        let mut bare = child(ChildStatus::Idle);
        bare.messages.push(message(1, "## Findings\n\n---\n"));
        assert_eq!(
            child_preview(Some(&bare)),
            Preview::Note("Message received")
        );
    }

    /// A subagent's model reads as the session's list names it, with the
    /// effort its ID names apart.
    #[test]
    fn a_model_variant_reads_as_its_model_and_effort() {
        use crate::subagents::model_variant;
        let neon = chasm_model::ModelOption {
            id: "gemini-4-neon".to_owned(),
            name: "Gemini 4 Neon".to_owned(),
            efforts: vec!["low".to_owned(), "medium".to_owned()],
            provider: None,
            default: false,
            default_effort: None,
            speeds: Vec::new(),
        };
        let options = [neon];
        assert_eq!(
            model_variant("gemini-4-neon-medium", &options),
            ("Gemini 4 Neon".to_owned(), Some("medium".to_owned()))
        );
        assert_eq!(
            model_variant("gemini-4-neon", &options),
            ("Gemini 4 Neon".to_owned(), None)
        );
        // A level the session didn't list is still one.
        assert_eq!(
            model_variant("gemini-4-neon-xhigh", &options).1.as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            model_variant("gemini-4-neon-pro-x", &options).0,
            "gemini-4-neon-pro-x"
        );
    }

    /// A report sums up as its first finding, past its headings and the
    /// line that introduces the list, as plain text.
    #[test]
    fn a_report_sums_up_as_its_first_finding() {
        let review = "Read-only review of the uncommitted changes in `/w`:\n\n\
            ### Findings (prioritized)\n\n\
            1. **Bug (Medium): Live `config.yaml` edits do not retarget the poller**\n   \
            - `crates/chasm-daemon/src/pub.rs`\n";
        assert_eq!(
            report_summary(review).as_deref(),
            Some("Bug (Medium): Live config.yaml edits do not retarget the poller")
        );
        assert_eq!(
            report_summary("All clear. Nothing to fix.").as_deref(),
            Some("All clear.")
        );
        assert_eq!(
            report_summary("```\nfn x() {}\n```\n- See [the docs](https://x.io) first").as_deref(),
            Some("See the docs first")
        );
        assert_eq!(
            report_summary("| a | b |\n|---|---|\n> Quoted point.").as_deref(),
            Some("Quoted point.")
        );
        assert_eq!(report_summary("# Title\n\n***\n"), None);
        assert_eq!(list_item("12) twelfth"), "twelfth");
        assert_eq!(list_item("- [x] done"), "done");
        assert_eq!(inline_plain("a [b] c"), "a [b] c");
    }

    /// A question tool's header names its questions rather than showing
    /// its input, for agy's options as labels and Claude's as objects.
    #[test]
    fn a_question_tool_is_summarised_by_its_questions() {
        let agy = serde_json::json!({"questions": [
            {"is_multi_select": false, "options": ["Red", "Blue"], "question": "Red or blue?"},
            {"is_multi_select": true, "options": ["Cats", "Dogs"], "question": "Which pets?"},
        ]});
        assert_eq!(
            tool_arg(ToolKind::Other, &agy, &[]),
            "2 questions · Red or blue?"
        );
        let questions = tool_questions(&agy).unwrap();
        assert_eq!(questions[1].options, ["Cats", "Dogs"]);
        assert!(questions[1].multi);
        let claude = serde_json::json!({"questions": [{"question": "Ship it?",
            "header": "Ship", "multiSelect": false,
            "options": [{"label": "Yes", "description": "now"}, {"label": "No"}]}]});
        assert_eq!(tool_arg(ToolKind::Other, &claude, &[]), "Ship it?");
        assert_eq!(tool_questions(&claude).unwrap()[0].options, ["Yes", "No"]);
        // Anything else shows as its other tools' input does.
        let other = serde_json::json!({"questions": "none"});
        assert_eq!(tool_arg(ToolKind::Other, &other, &[]), "none");
        let more = serde_json::json!({"questions": [{"question": "Ship?"}], "publish": true});
        assert_eq!(tool_arg(ToolKind::Other, &more, &[]), more.to_string());
        let search = serde_json::json!({"query": "select:AskUserQuestion", "max_results": 1});
        assert_eq!(tool_arg(ToolKind::Other, &search, &[]), "AskUserQuestion");
    }

    #[test]
    fn built_in_tool_labels_are_consistent_across_harnesses() {
        for (tool, names, title) in [
            (ToolKind::Bash, ["bash", "Bash"], "Bash"),
            (ToolKind::Read, ["read", "Read"], "Read"),
            (ToolKind::Edit, ["edit", "Edit"], "Edit"),
            (ToolKind::Write, ["write", "Write"], "Write"),
            (ToolKind::Grep, ["grep", "Grep"], "Grep"),
            (ToolKind::WebFetch, ["web_fetch", "WebFetch"], "WebFetch"),
            (
                ToolKind::WebSearch,
                ["web_search", "WebSearch"],
                "WebSearch",
            ),
        ] {
            for name in names {
                assert_eq!(tool_call_title(tool, name), title, "{name}");
            }
        }
        assert_eq!(tool_call_title(ToolKind::Glob, "find"), "Glob");
        assert_eq!(tool_call_title(ToolKind::Glob, "ls"), "List");
        assert_eq!(tool_call_title(ToolKind::Other, "bash"), "bash");
    }

    /// An MCP call's card lists its arguments, a string's lines as lines
    /// and anything else as JSON on one.
    #[test]
    fn an_mcp_call_lists_its_arguments() {
        let input = serde_json::json!({"commands": "a\nb\n", "n": 2, "opts": {"k": [1]}});
        // In the input's order, which serde_json may sort.
        let mut fields = input_fields(&input).unwrap();
        fields.sort();
        assert_eq!(
            fields,
            [
                ("commands".to_owned(), "a\nb".to_owned()),
                ("n".to_owned(), "2".to_owned()),
                ("opts".to_owned(), r#"{"k":[1]}"#.to_owned()),
            ]
        );
        assert_eq!(input_fields(&serde_json::json!({})), None);
        assert_eq!(input_fields(&serde_json::json!("text")), None);
    }

    /// A call whose input hasn't streamed in (null, `{}`, or missing its
    /// field) never prints "null" on its card.
    #[test]
    fn a_call_without_its_input_has_a_blank_summary() {
        for tool in [
            ToolKind::Bash,
            ToolKind::Read,
            ToolKind::Grep,
            ToolKind::Other,
        ] {
            assert_eq!(tool_arg(tool, &serde_json::Value::Null, &[]), "");
            assert_eq!(tool_arg(tool, &serde_json::json!({}), &[]), "");
        }
        let command = serde_json::json!({"command": "ls"});
        assert_eq!(tool_arg(ToolKind::Bash, &command, &[]), "ls");
        // Nor in its body: such a call has no input well.
        assert!(no_input(&serde_json::Value::Null));
        assert!(no_input(&serde_json::json!({})));
        assert!(!no_input(&command));
    }

    #[test]
    fn read_ranges_saturate_at_the_last_line_number() {
        for (offset, limit) in [(1, u64::MAX), (u64::MAX, 1), (u64::MAX, 2)] {
            let input = serde_json::json!({"file_path": "a.rs", "offset": offset, "limit": limit});
            assert_eq!(
                tool_arg(ToolKind::Read, &input, &[]),
                format!("a.rs:{offset}–{}", u64::MAX)
            );
        }
    }

    /// A path reads from the session's directory, and a read in part says
    /// which lines.
    #[test]
    fn a_call_s_path_is_the_session_s_and_a_read_says_its_lines() {
        let dirs = ["/w/wt-1".to_owned()];
        let read = |input: serde_json::Value| tool_arg(ToolKind::Read, &input, &dirs);
        let path = "/w/wt-1/crates/app/src/rewind.rs";
        assert_eq!(
            read(serde_json::json!({"file_path": path})),
            "crates/app/src/rewind.rs"
        );
        assert_eq!(
            read(serde_json::json!({"file_path": path, "offset": 801, "limit": 400})),
            "crates/app/src/rewind.rs:801–1200"
        );
        assert_eq!(
            read(serde_json::json!({"file_path": path, "offset": 801})),
            "crates/app/src/rewind.rs:801–"
        );
        assert_eq!(
            read(serde_json::json!({"file_path": path, "limit": 50})),
            "crates/app/src/rewind.rs:1–50"
        );
        assert_eq!(
            read(serde_json::json!({"file_path": path, "offset": 1})),
            "crates/app/src/rewind.rs"
        );
        assert_eq!(
            read(serde_json::json!({"file_path": "/elsewhere/a.rs"})),
            "/elsewhere/a.rs"
        );
        let edit = serde_json::json!({"file_path": "/w/wt-1/docs/ui.md"});
        assert_eq!(tool_arg(ToolKind::Edit, &edit, &dirs), "docs/ui.md");
        let listing = serde_json::json!({"path": "/w/wt-1/crates"});
        assert_eq!(tool_arg(ToolKind::Glob, &listing, &dirs), "crates");
        // Parts of one file are one file read.
        let parts = [
            serde_json::json!({"file_path": path, "offset": 1, "limit": 10}),
            serde_json::json!({"file_path": path, "offset": 11, "limit": 10}),
        ];
        assert_eq!(
            calls_sentence(parts.iter().map(|i| (ToolKind::Read, "Read", i, false))),
            "Read 1 file"
        );
    }

    fn call(tool: ToolKind, name: &str, arg: &str) -> TimelineRow {
        let key = match tool {
            ToolKind::Bash => "command",
            ToolKind::Grep => "pattern",
            _ => "file_path",
        };
        TimelineRow {
            pos: TimelinePos(0),
            rev: ItemRev { epoch: 1, n: 1 },
            item: Item {
                id: ItemId::user(arg),
                scope: ScopeId::Main {},
                parent: None,
                turn: None,
                status: ItemStatus::Complete,
                at_ms: 0,
                body: ItemBody::ToolCall {
                    tool,
                    name: name.into(),
                    input: serde_json::json!({ key: arg }),
                    result: None,
                    ended_ms: None,
                    live_tail: None,
                },
            },
            text_total: None,
        }
    }

    #[test]
    fn run_sentences_count_files_and_calls() {
        let rows = [
            call(ToolKind::Read, "Read", "a.rs"),
            call(ToolKind::Grep, "Grep", "x"),
            call(ToolKind::Read, "Read", "b.rs"),
            call(ToolKind::Read, "Read", "a.rs"),
            call(ToolKind::Bash, "Bash", "cargo test"),
            call(ToolKind::Bash, "Bash", "cargo test"),
        ];
        let refs: Vec<&TimelineRow> = rows.iter().collect();
        assert_eq!(
            run_sentence(&refs, chasm_model::Harness::Claude, false),
            "Read 2 files, searched once and ran 2 commands"
        );
    }

    #[test]
    fn the_fold_counts_distinct_files_across_patch_calls() {
        let rows = [
            call(ToolKind::Edit, "Edit", "/other/AGENTS.md"),
            call(ToolKind::Edit, "Edit", "/other/docs/AGENTS.md"),
            call(ToolKind::Edit, "Edit", "/other/docs/AGENTS.md"),
        ];
        let refs: Vec<_> = rows.iter().collect();
        assert_eq!(
            run_sentence(&refs, chasm_model::Harness::Codex, false),
            "Edited 2 files"
        );
    }

    #[test]
    fn a_failed_edit_changed_no_file() {
        let fail = |mut row: TimelineRow, outcome| {
            if let ItemBody::ToolCall { result, .. } = &mut row.item.body {
                *result = Some(ToolResult {
                    outcome,
                    preview: String::new(),
                    full: None,
                    patch: Vec::new(),
                    exit_code: None,
                });
            }
            row
        };
        let rows = [
            fail(call(ToolKind::Edit, "Edit", "a.rs"), ToolOutcome::Success),
            fail(call(ToolKind::Edit, "Edit", "b.rs"), ToolOutcome::Error),
            fail(
                call(ToolKind::Write, "Write", "c.rs"),
                ToolOutcome::Interrupted,
            ),
        ];
        let refs: Vec<&TimelineRow> = rows.iter().collect();
        assert_eq!(
            run_sentence(&refs, chasm_model::Harness::Claude, false),
            "Edited 1 file and tried to edit 2 files"
        );
    }
}
