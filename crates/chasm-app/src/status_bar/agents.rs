//! The bar's agents item, and the card it opens on hover: the agents that
//! need the user, work, or finished with nobody having read it. Which those
//! are, their icons and their times are the sidebar's to say.

use std::collections::HashMap;

use chasm_model::SessionId;
use chasm_protocol::{AttentionReason, PeekPreview, SessionStatus};
use gpui::{
    App, Context, Div, FontWeight, InteractiveElement as _, ParentElement as _, SharedString,
    Stateful, StatefulInteractiveElement as _, Styled as _, div, prelude::*,
};

use super::bar::{Asked, StatusBar};
use crate::icons::Icon;
use crate::sidebar::model::AgentRow;
use crate::sidebar::traversal::Key;
use crate::sidebar::{SidebarModel, agent_glyph_tone, clock, detail, status_label};
use crate::style::{self, GlyphTone, Typed as _};

/// The card's width, in design pixels.
const WIDTH: f32 = 330.;
/// The height its list of agents scrolls from, in design pixels.
const LIST: f32 = 400.;

/// What the item in the bar says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// The sessions not archived, with a process or not.
    pub sessions: usize,
    /// At least one of them needs the user.
    pub needs_you: bool,
}

impl Summary {
    pub fn of(model: &SidebarModel) -> Self {
        model.agents().fold(Self::default(), |all, row| Self {
            sessions: all.sessions + 1,
            needs_you: all.needs_you || matches!(Key::of(row), Some(Key::NeedsYou(..))),
        })
    }

    pub(super) fn text(self) -> String {
        match self.sessions {
            1 => "1 session".to_owned(),
            n => format!("{n} sessions"),
        }
    }
}

/// The item as the bar draws it.
pub(super) fn item(summary: Summary) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .text_color(style::text2())
        .when(summary.needs_you, |d| {
            d.child(
                div()
                    .debug_selector(|| "agents-need-you".to_owned())
                    .flex_none()
                    .size(style::r(6.))
                    .rounded_full()
                    .bg(style::wait()),
            )
        })
        .child(summary.text())
}

/// A group of the card, the most pressing first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    NeedsYou,
    Working,
    Finished,
}

impl Group {
    const ALL: [Self; 3] = [Self::NeedsYou, Self::Working, Self::Finished];

    /// The group of `row`; `None` for an idle one. One that finished while
    /// its subagents still work is at work, as its icon says.
    fn of(row: &AgentRow) -> Option<Self> {
        let works =
            agent_glyph_tone(Some(row)).0 == Icon::StatusRunning || !row.subagents.is_empty();
        match Key::of(row) {
            Some(Key::NeedsYou(..)) => Some(Self::NeedsYou),
            _ if works => Some(Self::Working),
            Some(Key::Unread(..)) => Some(Self::Finished),
            None => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Working => "Working",
            Self::Finished => "Finished, not read yet",
        }
    }
}

/// One agent in the card.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    pub id: SessionId,
    glyph: (Icon, GlyphTone),
    pub title: String,
    project: String,
    pub detail: Option<String>,
    age: Option<String>,
}

/// What the card shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Agents {
    pub groups: Vec<(Group, Vec<Line>)>,
    /// How many are in no group.
    pub idle: usize,
}

/// What agents' previews tell that the index doesn't: what a call to
/// approve acts on, and the reply a turn ended with. Each holds for as long
/// as the agent's cause for attention is the one it was fetched for.
#[derive(Debug, Default)]
pub(super) struct Told(HashMap<SessionId, (String, Option<String>)>);

impl Told {
    /// The cause of `row` a preview tells more of.
    fn cause(row: &AgentRow) -> Option<&str> {
        Group::of(row).filter(|g| *g != Group::Working)?;
        let cause = row.effective.as_ref()?;
        matches!(
            cause.reason,
            AttentionReason::Approval { .. } | AttentionReason::TurnCompleted {}
        )
        .then_some(cause.cause_id.as_str())
    }

    /// The next agent to fetch the preview of, and its cause.
    pub fn missing(&self, model: &SidebarModel) -> Option<(SessionId, String)> {
        model.agents().find_map(|row| {
            let cause = Self::cause(row)?;
            let known = self.0.get(&row.id).is_some_and(|(of, _)| of == cause);
            (!known).then(|| (row.id, cause.to_owned()))
        })
    }

    pub fn hear(&mut self, id: SessionId, cause: String, preview: Option<&PeekPreview>) {
        let text = preview.and_then(|p| match (&p.reason, &p.assistant) {
            (Some(reason), _) => Some(chasm_model::one_line(reason)),
            (None, Some(reply)) => {
                let text = chasm_model::one_line(&reply.text);
                let more = if reply.truncated { "…" } else { "" };
                (!text.is_empty()).then(|| format!("“{text}{more}”"))
            }
            (None, None) => None,
        });
        self.0.insert(id, (cause, text));
    }

    /// Forgets the agents a preview tells no more of.
    pub fn prune(&mut self, model: &SidebarModel) {
        self.0
            .retain(|id, _| model.agent(*id).and_then(Self::cause).is_some());
    }

    fn of(&self, row: &AgentRow) -> Option<&str> {
        let (cause, text) = self.0.get(&row.id)?;
        (Self::cause(row) == Some(cause.as_str())).then_some(text.as_deref())?
    }
}

/// What `row` wants or does, where that is known.
fn says(row: &AgentRow, group: Group, told: &Told) -> Option<String> {
    let text = match group {
        Group::NeedsYou => match row.effective.as_ref().map(|c| &c.reason) {
            // The index names only the tool.
            Some(AttentionReason::Approval { tool }) => {
                let line = told.of(row).or(row.open_request.as_deref());
                let call = line
                    .and_then(|l| l.strip_prefix("approve "))
                    .unwrap_or(tool);
                Some(format!("Approve {call}"))
            }
            _ => detail(row),
        },
        // Its group says as much as "Working" does.
        Group::Working
            if row.status == SessionStatus::Working {}
                && row.setup.is_none()
                && row.stop.is_none()
                && row.subagents.is_empty() =>
        {
            None
        }
        Group::Working => Some(status_label(Some(row), true, None).text),
        Group::Finished => told.of(row).map(str::to_owned),
    };
    text.map(|t| chasm_model::one_line(&t))
        .filter(|t| !t.is_empty())
}

/// Where `row` works: its project, or its directory outside every one.
fn project(row: &AgentRow, model: &SidebarModel) -> String {
    let elsewhere = || row.elsewhere.as_ref().map(|(project, _)| project.clone());
    (model.place(row).map(|(project, ..)| project.to_owned()))
        .or_else(elsewhere)
        .unwrap_or_else(|| {
            let name = row.cwd.trim_end_matches('/').rsplit('/').next();
            name.unwrap_or_default().to_owned()
        })
}

impl Agents {
    /// What the card shows of `model` at `now_ms`, and when its times next
    /// read differently.
    pub fn of(model: &SidebarModel, told: &Told, now_ms: i64) -> (Self, Option<i64>) {
        let mut rows: Vec<(Group, &AgentRow)> = Vec::new();
        let mut idle = 0;
        for row in model.agents() {
            match Group::of(row) {
                Some(group) => rows.push((group, row)),
                None => idle += 1,
            }
        }
        // In the order the next-attention key goes; those at work have no
        // key and stay in the sidebar's order.
        rows.sort_by_key(|(group, row)| Key::of(row).filter(|_| *group != Group::Working));
        let next = (rows.iter())
            .filter_map(|(_, row)| clock::next_change(row, now_ms))
            .min();
        let line = |group, row: &AgentRow| Line {
            id: row.id,
            glyph: agent_glyph_tone(Some(row)),
            title: row.title.clone(),
            project: project(row, model),
            detail: says(row, group, told),
            age: clock::slot(row, now_ms).map(|slot| slot.text),
        };
        let groups = Group::ALL.into_iter().filter_map(|group| {
            let lines: Vec<Line> = (rows.iter())
                .filter(|(of, _)| *of == group)
                .map(|(_, row)| line(group, row))
                .collect();
            (!lines.is_empty()).then_some((group, lines))
        });
        let groups = groups.collect();
        (Self { groups, idle }, next)
    }

    /// The card's contents.
    pub fn render(&self, cx: &mut Context<StatusBar>) -> Div {
        let mut list = div()
            .id("status-agents-list")
            .min_h_0()
            .max_h(style::r(LIST))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(style::space::S5);
        for (group, lines) in &self.groups {
            list = list
                .child(
                    div()
                        .flex_none()
                        .px(style::space::S8)
                        .pt(style::space::S6)
                        .pb(style::space::S2)
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(group.name()),
                )
                .children(lines.iter().map(|line| line.render(cx)));
        }
        if self.groups.is_empty() {
            list = list.child(
                div()
                    .debug_selector(|| "status-agents-quiet".to_owned())
                    .px(style::space::S8)
                    .py(style::space::S4)
                    .text_color(style::muted())
                    .child("Nothing is running or waiting for you."),
            );
        }
        div()
            .w(style::r(WIDTH))
            .min_h_0()
            .flex()
            .flex_col()
            .child(chasm_ui::scroll_edges::shaded(list))
            .when(self.idle > 0, |d| {
                d.child(
                    div()
                        .debug_selector(|| "status-agents-idle".to_owned())
                        .flex_none()
                        .px(style::space::S12)
                        .py(style::space::S8)
                        .border_t_1()
                        .border_color(style::border())
                        .text_color(style::muted())
                        .child(format!("{} idle", self.idle)),
                )
            })
    }
}

impl Line {
    fn render(&self, cx: &mut Context<StatusBar>) -> Stateful<Div> {
        let id = SharedString::from(format!("status-agent-{}", self.id));
        let (selector, target, session) = (id.to_string(), id.clone(), self.id);
        let (icon, tone) = self.glyph;
        let second = match &self.detail {
            Some(detail) => format!("{} · {detail}", self.project),
            None => self.project.clone(),
        };
        let line = |cx: &App| {
            div()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .child(div().flex_none().child(crate::status_fade::status_glyph(
                    self.id,
                    "status-bar",
                    icon,
                    style::icon::I14,
                    tone.color(),
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(style::text())
                        .font_weight(FontWeight::MEDIUM)
                        .child(SharedString::from(self.title.clone())),
                )
                .children(self.age.clone().map(|age| {
                    div()
                        .flex_none()
                        .ty_beside(style::ty::CAPTION, style::ty::LABEL, cx)
                        .text_color(style::faint())
                        .child(age)
                }))
        };
        div()
            .id(id)
            .debug_selector(move || selector)
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .px(style::space::S8)
            .py(style::space::S4)
            .rounded(style::radius::R4)
            .cursor_pointer()
            .hover(|s| s.bg(style::hover()))
            .active(|s| s.bg(style::press()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.close();
                cx.emit(Asked::Open(session));
                cx.notify();
            }))
            .child(line(cx))
            .child(
                div()
                    .pl(style::icon::I14 + style::space::S8)
                    .truncate()
                    .ty(style::ty::CAPTION)
                    .text_color(style::muted())
                    .child(SharedString::from(second)),
            )
            .children(crate::dev_control::maybe_target(|| target))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use chasm_protocol::{
        AttentionRank, Disposition, EffectiveAttention, Excerpt, Row, SnoozeUntil,
    };

    use super::*;
    use crate::sidebar::model::tests::{id, project, session, worktree};

    /// Agent `n` of the project acme, titled "agent n", needing the user
    /// for `reason` since `cause_ms`.
    pub(crate) fn agent(
        n: u8,
        status: SessionStatus,
        cause: Option<(AttentionReason, i64)>,
    ) -> Row {
        let Row::Session(mut s) = session(n, "/acme", Some("p"), status) else {
            unreachable!()
        };
        s.title = Some(format!("agent {n}"));
        s.effective_attention = cause.map(|(reason, cause_ms)| EffectiveAttention {
            rank: match reason {
                AttentionReason::TurnCompleted {} => AttentionRank::FinishedUnread,
                _ => AttentionRank::NeedsYou,
            },
            reason,
            cause_id: format!("cause {n}"),
            cause_ms,
        });
        Row::Session(s)
    }

    pub(crate) fn asks() -> AttentionReason {
        AttentionReason::Question {}
    }

    pub(crate) fn done() -> AttentionReason {
        AttentionReason::TurnCompleted {}
    }

    const IDLE: SessionStatus = SessionStatus::Idle {};
    const WORKING: SessionStatus = SessionStatus::Working {};

    fn model(agents: Vec<Row>) -> SidebarModel {
        let mut rows = vec![
            project("p", "acme", "/acme"),
            worktree("p", "/acme", Some("main"), true),
        ];
        rows.extend(agents);
        SidebarModel::build_placed(&rows)
    }

    fn change(row: Row, f: impl FnOnce(&mut chasm_protocol::SessionSummary)) -> Row {
        let Row::Session(mut s) = row else {
            unreachable!()
        };
        f(&mut s);
        Row::Session(s)
    }

    fn snoozed(row: Row) -> Row {
        change(row, |s| {
            s.disposition = Some(Disposition::Snoozed {
                since_ms: 0,
                until: SnoozeUntil::UntilWoken {},
            });
        })
    }

    fn groups(model: &SidebarModel) -> (Vec<(Group, Vec<SessionId>)>, usize) {
        let (agents, _) = Agents::of(model, &Told::default(), 100_000);
        let groups = (agents.groups.iter())
            .map(|(group, lines)| (*group, lines.iter().map(|l| l.id).collect()))
            .collect();
        (groups, agents.idle)
    }

    #[test]
    fn the_item_counts_every_session_and_marks_that_one_needs_the_user() {
        let summary = |agents| Summary::of(&model(agents));
        let none = summary(vec![]);
        assert_eq!(
            (none.text().as_str(), none.needs_you),
            ("0 sessions", false)
        );
        let one = summary(vec![agent(1, WORKING, None)]);
        assert_eq!((one.text().as_str(), one.needs_you), ("1 session", false));
        // An unread turn, or one that waits but is snoozed, gets no dot.
        let calm = vec![
            agent(1, IDLE, Some((done(), 5))),
            snoozed(agent(2, IDLE, Some((asks(), 5)))),
        ];
        let calm = summary(calm);
        assert_eq!(
            (calm.text().as_str(), calm.needs_you),
            ("2 sessions", false)
        );
        let asking = summary(vec![
            agent(1, IDLE, None),
            agent(2, IDLE, Some((asks(), 5))),
        ]);
        assert!(asking.needs_you);
    }

    #[test]
    fn the_card_groups_agents_and_puts_the_most_pressing_first() {
        let model = model(vec![
            agent(1, IDLE, Some((done(), 10))),
            agent(2, WORKING, None),
            agent(3, IDLE, Some((asks(), 30))),
            agent(4, IDLE, None),
            agent(5, IDLE, Some((done(), 50))),
            // It has a question and works on.
            agent(6, WORKING, Some((asks(), 20))),
            agent(7, WORKING, None),
            snoozed(agent(8, IDLE, Some((asks(), 1)))),
            agent(9, crate::sidebar::model::ended_status(), None),
        ]);
        let expected = vec![
            // The longest waiting first.
            (Group::NeedsYou, vec![id(6), id(3)]),
            (Group::Working, vec![id(2), id(7)]),
            // The newest first.
            (Group::Finished, vec![id(5), id(1)]),
        ];
        assert_eq!(groups(&model), (expected, 3));
    }

    #[test]
    fn a_finished_agent_with_a_prompt_to_run_works() {
        let queued = change(agent(1, IDLE, Some((done(), 10))), |s| s.queued = 1);
        let model = model(vec![queued]);
        assert_eq!(groups(&model).0, [(Group::Working, vec![id(1)])]);
        let (agents, _) = Agents::of(&model, &Told::default(), 100_000);
        let detail = agents.groups[0].1[0].detail.as_deref();
        assert_eq!(detail, Some("Prompt queued"));
    }

    #[test]
    fn with_nothing_going_on_the_card_has_only_idle_agents() {
        let quiet = model(vec![agent(1, IDLE, None), agent(2, IDLE, None)]);
        assert_eq!(groups(&quiet), (vec![], 2));
    }

    #[test]
    fn a_line_says_what_is_known_of_what_its_agent_wants() {
        let approval = AttentionReason::Approval {
            tool: "Bash".into(),
        };
        let asking = change(agent(2, IDLE, Some((asks(), 20))), |s| {
            s.open_request = Some("Per user\nor per key?".into());
        });
        let model = model(vec![
            agent(1, SessionStatus::Blocked {}, Some((approval, 10))),
            asking,
            agent(3, WORKING, None),
            agent(4, IDLE, Some((done(), 40))),
        ]);
        let details = |told: &Told| {
            let (agents, _) = Agents::of(&model, told, 100_000);
            let lines = agents.groups.into_iter().flat_map(|(_, lines)| lines);
            lines.map(|l| l.detail).collect::<Vec<_>>()
        };
        let some = |text: &str| Some(text.to_owned());
        let mut told = Told::default();
        assert_eq!(
            details(&told),
            [
                some("Approve Bash"),
                some("Per user or per key?"),
                None,
                None
            ]
        );

        // The previews tell of the call and of the reply, one after another.
        let (first, cause) = told.missing(&model).unwrap();
        assert_eq!(first, id(1));
        let preview = PeekPreview {
            reason: some("approve Bash: npm run migrate"),
            ..PeekPreview::default()
        };
        told.hear(first, cause, Some(&preview));
        let (second, cause) = told.missing(&model).unwrap();
        assert_eq!(second, id(4));
        let preview = PeekPreview {
            assistant: Some(Excerpt {
                text: "Fixed:\nrounded twice".into(),
                truncated: true,
                at_ms: 1,
                source: None,
            }),
            ..PeekPreview::default()
        };
        told.hear(second, cause, Some(&preview));
        assert_eq!(told.missing(&model), None);
        let known = details(&told);
        assert_eq!(known[0], some("Approve Bash: npm run migrate"));
        assert_eq!(known[3], some("“Fixed: rounded twice…”"));

        // A new cause is told of anew.
        told.hear(id(4), "an older turn".into(), Some(&preview));
        assert_eq!(details(&told)[3], None);
        assert!(told.missing(&model).is_some());
    }
}
