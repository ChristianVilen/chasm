//! The bar's agents item, and the card it opens on hover: the agents and
//! automations' runs that need the user, work, or finished with nobody
//! having read it. Which those
//! are, their icons and their times are the sidebar's to say.

use std::collections::HashMap;
use std::rc::Rc;

use chasm_model::SessionId;
use chasm_protocol::{
    AttentionRank, AttentionReason, AutomationRunRow, PeekPreview, SessionStatus,
};
use gpui::{
    App, Context, Div, FontWeight, InteractiveElement as _, ParentElement as _, SharedString,
    Stateful, StatefulInteractiveElement as _, Styled as _, div, prelude::*,
};

use super::bar::{Asked, StatusBar};
use crate::hosts::{HostId, Hosted};
use crate::icons::Icon;
use crate::sidebar::attention::{RunAttention, Why};
use crate::sidebar::automations as words;
use crate::sidebar::model::AgentRow;
use crate::sidebar::traversal::Key;
use crate::sidebar::{SidebarModel, agent_glyph_tone, clock, detail, status_label};
use crate::style::{self, GlyphTone, Typed as _};
use crate::workspace::Selection;

/// The card's width, in design pixels.
const WIDTH: f32 = 330.;
/// The height its list of agents scrolls from, in design pixels.
const LIST: f32 = 400.;

/// A connected machine whose agents the bar counts and lists.
#[derive(Clone)]
pub struct Machine {
    pub host: HostId,
    /// What its agents' lines call it; `None` for the one the app is on.
    pub name: Option<SharedString>,
    /// Its index as the sidebar has it.
    pub model: Rc<SidebarModel>,
}

impl PartialEq for Machine {
    fn eq(&self, other: &Self) -> bool {
        (&self.host, &self.name) == (&other.host, &other.name)
            && Rc::ptr_eq(&self.model, &other.model)
    }
}

/// What the item in the bar says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// The sessions not archived, with a process or not.
    pub sessions: usize,
    /// At least one of them needs the user.
    pub needs_you: bool,
}

impl Summary {
    /// Of all `machines`; unknown before any has an index.
    pub fn of(machines: &[Machine]) -> Option<Self> {
        let agents = machines.iter().flat_map(|m| m.model.agents());
        (!machines.is_empty())
            .then(|| {
                agents.fold(Self::default(), |all, row| Self {
                    sessions: all.sessions + 1,
                    needs_you: all.needs_you || matches!(Key::of(row), Some(Key::NeedsYou(..))),
                })
            })
            .map(|all| Self {
                needs_you: all.needs_you
                    || (machines.iter().flat_map(|m| m.model.runs_counted()))
                        .any(|run| run.rank == AttentionRank::NeedsYou),
                ..all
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

/// One agent or run in the card.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    host: HostId,
    pub opens: Selection,
    glyph: (Icon, GlyphTone),
    pub title: String,
    /// The server it is on.
    pub server: Option<SharedString>,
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
pub(super) struct Told(HashMap<(HostId, SessionId), (String, Option<String>)>);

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
    pub fn missing(&self, machine: &Machine) -> Option<(SessionId, String)> {
        listed(&machine.model).find_map(|row| {
            let cause = Self::cause(row)?;
            let known = self.0.get(&(machine.host.clone(), row.id));
            (!known.is_some_and(|(of, _)| of == cause)).then(|| (row.id, cause.to_owned()))
        })
    }

    pub fn hear(
        &mut self,
        (host, id): (HostId, SessionId),
        cause: String,
        preview: Option<&PeekPreview>,
    ) {
        let text = preview.and_then(|p| match (&p.reason, &p.assistant) {
            (Some(reason), _) => Some(chasm_model::one_line(reason)),
            (None, Some(reply)) => {
                let text = chasm_model::one_line(&reply.text);
                let more = if reply.truncated { "…" } else { "" };
                (!text.is_empty()).then(|| format!("“{text}{more}”"))
            }
            (None, None) => None,
        });
        self.0.insert((host, id), (cause, text));
    }

    /// Forgets the agents a preview tells no more of.
    pub fn prune(&mut self, machines: &[Machine]) {
        self.0.retain(|(host, id), _| {
            let machine = machines.iter().find(|m| m.host == *host);
            let row = machine.and_then(|m| m.model.agent(*id));
            row.and_then(Self::cause).is_some()
        });
    }

    fn of(&self, host: &HostId, row: &AgentRow) -> Option<&str> {
        let (cause, text) = self.0.get(&(host.clone(), row.id))?;
        (Self::cause(row) == Some(cause.as_str())).then_some(text.as_deref())?
    }
}

/// What `row` wants or does, where that is known.
fn says(host: &HostId, row: &AgentRow, group: Group, told: &Told) -> Option<String> {
    let text = match group {
        Group::NeedsYou => match row.effective.as_ref().map(|c| &c.reason) {
            Some(AttentionReason::Approval { tool }) => {
                let line = told.of(host, row).or(row.open_request.as_deref());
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
        Group::Finished => told.of(host, row).map(str::to_owned),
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

/// The agents of `model` and the chats of its automations' runs.
fn listed(model: &SidebarModel) -> impl Iterator<Item = &AgentRow> {
    (model.agents()).chain(model.run_chats().map(|(chat, _)| chat))
}

/// What a line of the card tells of.
enum Entry<'a> {
    Agent(&'a AgentRow),
    /// How a run ended.
    Run(RunAttention<'a>, Option<&'a AutomationRunRow>),
}

impl Agents {
    /// What the card shows of `machines` at `now_ms`, and when its times
    /// next read differently.
    pub fn of(machines: &[Machine], told: &Told, now_ms: i64) -> (Self, Option<i64>) {
        let mut rows: Vec<(Group, Option<Key>, &Machine, Entry<'_>)> = Vec::new();
        let mut idle = 0;
        for machine in machines {
            let runs: Vec<_> = machine.model.runs_counted().collect();
            // Listed for how it ended, which its chat would repeat.
            let ended = |row: &AgentRow| {
                let shown = machine.model.shown_as(Selection::Agent(row.id));
                (runs.iter()).any(|run| run.opens == shown && matches!(run.why, Why::Ended(_)))
            };
            for row in listed(&machine.model) {
                if row.run_of.is_some() && ended(row) {
                    continue;
                }
                match Group::of(row) {
                    // Those at work have no key and stay in the sidebar's
                    // order.
                    Some(group) => {
                        let key = Key::of(row).filter(|_| group != Group::Working);
                        rows.push((group, key, machine, Entry::Agent(row)));
                    }
                    None if row.run_of.is_none() => idle += 1,
                    None => {}
                }
            }
            for run in runs {
                if let Why::Ended(ended) = run.why {
                    let group = match run.rank {
                        AttentionRank::NeedsYou => Group::NeedsYou,
                        AttentionRank::FinishedUnread => Group::Finished,
                    };
                    let key = Some(Key::of_run(&run));
                    rows.push((group, key, machine, Entry::Run(run, ended)));
                }
            }
        }
        // In the order the next-attention key goes.
        rows.sort_by_key(|(_, key, ..)| *key);
        let next = (rows.iter())
            .filter_map(|(.., entry)| match entry {
                Entry::Agent(row) => clock::next_change(row, now_ms),
                Entry::Run(run, _) => Some(now_ms + 60_000 - (now_ms - run.at_ms).max(0) % 60_000),
            })
            .min();
        let line = |group, machine: &Machine, entry: &Entry<'_>| match entry {
            Entry::Agent(row) => Line {
                host: machine.host.clone(),
                opens: Selection::Agent(row.id),
                glyph: agent_glyph_tone(Some(row)),
                title: row.title.clone(),
                server: machine.name.clone(),
                project: project(row, &machine.model),
                detail: says(&machine.host, row, group, told),
                age: clock::slot(row, now_ms).map(|slot| slot.text),
            },
            Entry::Run(run, ended) => Line {
                host: machine.host.clone(),
                opens: run.opens,
                glyph: match group {
                    _ if run.waits => (Icon::Dot, GlyphTone::Accent),
                    Group::NeedsYou => (Icon::StatusFailed, GlyphTone::Fail),
                    _ => (Icon::Dot, GlyphTone::Accent),
                },
                title: run.automation.name.clone(),
                server: machine.name.clone(),
                project: words::project_name(run.automation, &machine.model)
                    .unwrap_or_default()
                    .to_owned(),
                detail: words::folder_gone(run.automation, &machine.model)
                    .filter(|_| group == Group::NeedsYou)
                    .or_else(|| words::result(ended.as_ref()?))
                    .map(|text| match run.waits {
                        true => format!("To merge: {text}"),
                        false => text,
                    }),
                age: Some(crate::sidebar::ago(run.at_ms, now_ms)),
            },
        };
        let groups = Group::ALL.into_iter().filter_map(|group| {
            let lines: Vec<Line> = (rows.iter())
                .filter(|(of, ..)| *of == group)
                .map(|(_, _, machine, entry)| line(group, machine, entry))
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
        let of = match self.opens {
            Selection::Agent(id) => id.to_string(),
            Selection::Terminal(id) => id.to_string(),
            Selection::Automation { id, run } => match run {
                Some(run) => run.id().0,
                None => id.id().0,
            },
        };
        let id = SharedString::from(match &self.host {
            HostId::Local => format!("status-agent-{of}"),
            HostId::Remote(server) => format!("status-agent-{}-{of}", server.as_str()),
        });
        let (selector, target) = (id.to_string(), id.clone());
        let opens = Hosted::new(self.host.clone(), self.opens);
        let (icon, tone) = self.glyph;
        let second = (self.server.iter().map(|s| s.as_ref()))
            .chain([self.project.as_str()])
            .chain(self.detail.as_deref())
            .collect::<Vec<_>>()
            .join(" · ");
        let line = |cx: &App| {
            div()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .child(
                    div().flex_none().child(match self.opens {
                        Selection::Agent(id) => crate::status_fade::status_glyph_for(
                            &self.host,
                            id,
                            "status-bar",
                            icon,
                            style::icon::I14,
                            tone.color(),
                        )
                        .into_any_element(),
                        _ => crate::icons::status_icon(icon, style::icon::I14, tone.color())
                            .into_any_element(),
                    }),
                )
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
                cx.emit(Asked::Open(opens.clone()));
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

    fn model(agents: Vec<Row>) -> [Machine; 1] {
        [on(HostId::Local, None, agents)]
    }

    fn on(host: HostId, name: Option<&'static str>, agents: Vec<Row>) -> Machine {
        let mut rows = vec![
            project("p", "acme", "/acme"),
            worktree("p", "/acme", Some("main"), true),
        ];
        rows.extend(agents);
        Machine {
            host,
            name: name.map(SharedString::from),
            model: Rc::new(SidebarModel::build_placed(&rows)),
        }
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

    fn groups(model: &[Machine]) -> (Vec<(Group, Vec<SessionId>)>, usize) {
        let (agents, _) = Agents::of(model, &Told::default(), 100_000);
        let groups = (agents.groups.iter())
            .map(|(group, lines)| {
                (
                    *group,
                    lines.iter().map(|l| l.opens.agent().unwrap()).collect(),
                )
            })
            .collect();
        (groups, agents.idle)
    }

    #[test]
    fn the_item_counts_every_session_and_marks_that_one_needs_the_user() {
        let summary = |agents| Summary::of(&model(agents)).unwrap();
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
        let (first, cause) = told.missing(&model[0]).unwrap();
        assert_eq!(first, id(1));
        let preview = PeekPreview {
            reason: some("approve Bash: npm run migrate"),
            ..PeekPreview::default()
        };
        told.hear((HostId::Local, first), cause, Some(&preview));
        let (second, cause) = told.missing(&model[0]).unwrap();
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
        told.hear((HostId::Local, second), cause, Some(&preview));
        assert_eq!(told.missing(&model[0]), None);
        let known = details(&told);
        assert_eq!(known[0], some("Approve Bash: npm run migrate"));
        assert_eq!(known[3], some("“Fixed: rounded twice…”"));

        // A new cause is told of anew.
        told.hear(
            (HostId::Local, id(4)),
            "an older turn".into(),
            Some(&preview),
        );
        assert_eq!(details(&told)[3], None);
        assert!(told.missing(&model[0]).is_some());
    }

    #[test]
    fn a_servers_agents_are_listed_among_this_machines_under_its_name() {
        let build = HostId::Remote(crate::hosts::ServerId::parse("srv-build").unwrap());
        let machines = [
            on(
                HostId::Local,
                None,
                vec![
                    agent(1, IDLE, Some((asks(), 30))),
                    agent(2, WORKING, None),
                    agent(3, IDLE, None),
                ],
            ),
            on(
                build.clone(),
                Some("build"),
                vec![
                    agent(1, IDLE, Some((asks(), 10))),
                    agent(5, IDLE, Some((done(), 40))),
                    agent(6, IDLE, None),
                ],
            ),
        ];
        let summary = Summary::of(&machines).unwrap();
        assert_eq!((summary.sessions, summary.needs_you), (6, true));
        assert_eq!(Summary::of(&[]), None);

        let mut told = Told::default();
        let preview = PeekPreview {
            reason: Some("approve this".into()),
            ..PeekPreview::default()
        };
        told.hear((build.clone(), id(5)), "cause 5".into(), Some(&preview));
        let (agents, _) = Agents::of(&machines, &told, 100_000);
        let lines = |group: usize| {
            let of = |l: &Line| {
                (
                    l.server.as_ref().map(|s| s.to_string()),
                    l.opens.agent().unwrap(),
                )
            };
            agents.groups[group].1.iter().map(of).collect::<Vec<_>>()
        };
        let there = Some("build".to_owned());
        assert_eq!(lines(0), [(there.clone(), id(1)), (None, id(1))]);
        assert_eq!(lines(1), [(None, id(2))]);
        assert_eq!(lines(2), [(there, id(5))]);
        assert_eq!(
            agents.groups[2].1[0].detail.as_deref(),
            Some("approve this")
        );
        assert_eq!(agents.idle, 2);
        told.prune(&machines[..1]);
        assert!(told.missing(&machines[1]).is_some());
    }
}
