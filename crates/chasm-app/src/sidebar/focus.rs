//! The Focus sidebar's worktree cards, without GPUI: the `Index` topic's
//! agents and shells joined by ID with the `Workspace` topic's tabs.
//!
//! A card lists its worktree's tabs in order: one line per agent pane, in
//! tree order, and one line per tab of terminals only. Agents with no
//! pane come last, oldest first. Where chasmd shows a session, its tab
//! decides its card, whatever its cwd. Order never follows attention, so
//! lines and their numbers stay put while agents work, unless the user
//! sorts by activity ([`Sorting::Activity`]).
//!
//! A project is listed while it has live work, a line: an agent neither
//! snoozed nor archived, a shell or a tab of terminals; and while the user
//! keeps it ([`Presentation::order`]), with live work or without. Kept
//! projects come in the user's order, then the others in the order their
//! live work began, so one that becomes live goes last.
//!
//! A project's cards follow the order the user arranged by dragging
//! ([`Folds::worktrees`]), the main worktree first and the worktrees it
//! doesn't name after those it does. Its quiet worktrees, which don't
//! drag, go the most recently active first in either sorting
//! ([`WorktreeGroup::recent_ms`]).
//!
//! Sorted by activity, each level within a project puts the most recently
//! active first: a card's lines, a tab's lines kept together, and a
//! project's cards with lines, the main worktree among them, by their
//! latest line. Projects keep their order. A line is as active as its
//! agent last changed state ([`agent_activity_ms`]) or as its tab or shell
//! is new, so output streaming in moves nothing, nor does the progress of
//! background work.
//!
//! A card never moves down because a line left it: archived, snoozed,
//! closed, moved or a worker's that went. It keeps the place that line gave
//! it until other cards are more active ([`Places`]).
//!
//! An agent never sent a prompt ([`AgentRow::unprompted`]) goes among its
//! card's lines as new as it is, but gives its card no activity: opening
//! or closing one leaves the cards where they are, and its first prompt
//! moves its card. A card of such agents alone goes where what else
//! happened in its worktree puts it ([`WorktreeGroup::earlier_ms`]).
//!
//! A worktree being created goes first from the start, before it has an
//! agent, and its agent then keeps it there by being the newest
//! ([`Creating`]).
//!
//! A snoozed agent leaves its card for the channel's Snoozed group, and an
//! archived one leaves the list, kept apart to be restored. A
//! project's quiet worktrees, with nothing open in them but tabs of such
//! agents ([`Card::quiet`]), go under a disclosure after everything else,
//! where only the one in view shows while it is closed. The main worktree
//! always shows. A folded project keeps its cards, for its summary, but
//! shows none.
//!
//! An agent's direct workers go under its line, a compact row each, when
//! it works in a linked worktree and each worker is the only line of
//! another linked worktree of the same project: see [`Workers`]. That
//! is one level deep, so an agent of the main checkout, a coordinator, has
//! the agents it started beside it, not under it, and a worker's own
//! workers stay in cards of their own.
//!
//! In focus mode only the project in view is listed, unfolded, with the
//! snoozed agents of that project alone; what waits on the user in the
//! others is kept as [`FocusModel::waiting_elsewhere`]. With no listed
//! project in view, every project is listed as usual.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chasm_client::WorkspaceView;
use chasm_model::{SessionId, TerminalId, WindowId};
use chasm_protocol::layout::{Binding, Window, WorktreeLayout};
use chasm_protocol::{
    AttentionRank, Disposition, GoneWorktree, ProjectId, TerminalLifecycle, TurnClock,
    WorktreeOpKind, WorktreeOpRow, WorktreeRef,
};

use super::folds::Folds;
use super::model::{AgentRow, ProjectGroup, ShellRow, SidebarModel, WorktreeGroup};
use super::traversal::{Key, lead};
use super::{Mark, WorktreeOp, agent_glyph_tone};
use crate::icons::Icon;
use crate::resources::Ports;
use crate::style::GlyphTone;
use crate::workspace::{self, Selection};

/// The lines with a shortcut number, from 1.
pub const SHORTCUTS: usize = 9;

/// The sessions being archived and the terminals being closed whose lines
/// are gone, though a topic may still tell of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gone {
    pub sessions: BTreeSet<SessionId>,
    pub terminals: BTreeSet<TerminalId>,
}

/// How the sidebar is presented besides its topics.
#[derive(Clone, Copy, Debug, Default)]
pub struct Presentation<'a> {
    pub folds: Option<&'a Folds>,
    /// The worktree in view: shown even when quiet.
    pub selected: Option<&'a WorktreeRef>,
    /// The project of the automation in view.
    pub automation: Option<&'a ProjectId>,
    /// The agent or shell in view: a snoozed session's row shows under
    /// the Snoozed group's heading even while the group is closed.
    pub showing: Option<Selection>,
    /// The worktrees processes Chasm didn't start run in, whose lines
    /// show them: never quiet.
    pub strays: &'a [WorktreeRef],
    /// The worktrees whose lines tell of a setup, merge or removal: never
    /// quiet.
    pub busy: &'a [WorktreeRef],
    /// Those of `busy` that merged or are being removed: one whose agent was
    /// a lead's worker is done once that is archived.
    pub ending: &'a [WorktreeRef],
    /// The removed worktrees such processes still run in, a card each.
    pub removed: &'a [GoneWorktree],
    /// The projects kept listed without live work, in the user's order.
    pub order: &'a [ProjectId],
    /// The order of worktrees the user arranged, by project, when not
    /// the one `folds` holds.
    pub worktrees: Option<&'a BTreeMap<ProjectId, Vec<String>>>,
    pub sorting: Sorting<'a>,
    pub places: Option<&'a Places>,
    pub gone: Option<&'a Gone>,
}

/// The latest activity each card has had, of lines that left it too, by
/// which it keeps its place. A card not in it yet goes by the sessions set
/// aside in its worktree instead ([`Card::activity_ms`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Places(HashMap<WorktreeRef, i64>);

impl Places {
    /// Takes in the cards of `focus`, which was built with these places and
    /// without folds. A worktree that went quiet or under a lead has no card
    /// to keep a place for. Those of projects not listed are kept.
    pub fn note(&mut self, focus: &FocusModel) {
        for p in &focus.projects {
            let carded: HashSet<_> = p.cards.iter().map(|c| &c.worktree).collect();
            let listed: HashSet<_> = p.group.worktrees.iter().map(|w| &*w.path).collect();
            self.0.retain(|w, _| {
                w.project != p.group.id || !listed.contains(&*w.path) || carded.contains(w)
            });
            for c in &p.cards {
                if let Some(at) = c.activity_ms() {
                    self.0.insert(c.worktree.clone(), at);
                }
            }
        }
    }
}

/// How a project's cards and the cards' lines are ordered.
#[derive(Clone, Copy, Debug, Default)]
pub enum Sorting<'a> {
    /// As the user arranged them.
    #[default]
    Manual,
    /// The most recently active first. While held, each line and card is
    /// as active as [`Held`] says it was, so what is listed keeps its order.
    /// A line that comes goes last in its card. A card that comes goes where
    /// its activity puts it, a new worktree so at the top, and keeps that
    /// place once [`Held::note`] took it in: the list keeps the row under
    /// the pointer where it is as it makes room (`sidebar::still`).
    Activity(Option<&'a Held>),
}

/// What the order went by when a hold of it began.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Held {
    /// Each line's activity.
    lines: HashMap<LineId, i64>,
    /// The lines that gave their cards none, as an agent's never prompted.
    idle: HashSet<LineId>,
    /// Each card's activity, which it keeps whatever comes to it or leaves.
    cards: HashMap<WorktreeRef, CardActivity>,
}

impl Held {
    /// Takes in the cards of `focus` that came since the hold began, for
    /// them to keep their places too. `true` if there are any.
    pub fn note(&mut self, focus: &FocusModel) -> bool {
        let came: Vec<_> = (focus.projects.iter().flat_map(|p| &p.cards))
            .filter(|c| !self.cards.contains_key(&c.worktree) && c.activity().is_some())
            .map(|c| (c.worktree.clone(), Activity(Some(self)).card(c)))
            .collect();
        let any = !came.is_empty();
        self.cards.extend(came);
        any
    }
}

/// How active a card is: whether it goes before those that aren't being
/// created, then when it last was.
type CardActivity = (bool, i64);

/// The create a worktree is made by, while that runs or once it stopped
/// short.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Creating {
    since_ms: i64,
    /// It waits for the user instead, who may leave it for long: its card
    /// goes by when it began.
    stopped: bool,
}

impl Creating {
    fn of(op: &WorktreeOpRow) -> Option<Self> {
        (op.kind == WorktreeOpKind::Create).then(|| Self {
            since_ms: op.started_ms,
            stopped: op.stopped(),
        })
    }
}

/// What sorting by activity goes by: the activity now, or as held.
#[derive(Clone, Copy)]
struct Activity<'a>(Option<&'a Held>);

impl Activity<'_> {
    fn line(self, line: &Line) -> i64 {
        match self.0 {
            Some(held) => held.lines.get(&line.id()).copied().unwrap_or(i64::MIN),
            None => line.activity_ms(),
        }
    }

    /// While held, a card keeps what it had. One that had none goes by
    /// those of its lines that were somewhere else then, else by what it has
    /// now.
    fn card(self, card: &Card) -> CardActivity {
        let Some(held) = self.0 else {
            return card.activity().unwrap_or((false, i64::MIN));
        };
        held.cards.get(&card.worktree).copied().unwrap_or_else(|| {
            if !(card.all_lines()).any(|l| held.lines.contains_key(&l.id())) {
                return card.activity().unwrap_or((false, i64::MIN));
            }
            let at = (card.all_lines())
                .filter(|l| !held.idle.contains(&l.id()))
                .map(|l| self.line(l))
                .max();
            (false, at.unwrap_or(i64::MIN))
        })
    }
}

/// What a line shows, which outlives a build of the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LineId {
    Agent(SessionId),
    Window(WindowId),
    Shell(TerminalId),
}

/// When `agent` last changed state, as the sidebar sorts by activity: the
/// start of its turn's work, or of its wait on the user, while it has
/// one; else the end of its last turn, or of the background work that
/// outlived it ([`AgentRow::changed_at_ms`]). Never before it was created.
pub fn agent_activity_ms(agent: &AgentRow) -> i64 {
    let at = match agent.clock {
        Some(TurnClock::Working { since_ms, .. } | TurnClock::Waiting { since_ms, .. }) => since_ms,
        _ => agent.changed_at_ms(),
    };
    at.max(agent.created_ms)
}

/// Puts `lines` in order of `activity`, the most recent first, a tab's
/// lines together as active as the most active of them.
fn sort_lines(lines: &mut [Line], activity: Activity) {
    let mut tabs: HashMap<WindowId, i64> = HashMap::new();
    for l in lines.iter() {
        if let Some(w) = l.window() {
            let at = tabs.entry(w).or_insert(i64::MIN);
            *at = (*at).max(activity.line(l));
        }
    }
    lines
        .sort_by_cached_key(|l| Reverse(l.window().map_or_else(|| activity.line(l), |w| tabs[&w])));
}

/// Puts `cards` in order of their activity, the most recent first.
fn sort_cards(cards: &mut [Card], activity: Activity) {
    cards.sort_by_cached_key(|c| Reverse(activity.card(c)));
}

/// A place line navigation stops at: a line, or a snoozed session's row.
#[derive(Clone, Copy, Debug)]
pub enum Stop<'l, 'a> {
    Line(&'l Line<'a>),
    Snoozed(&'a AgentRow),
}

impl Stop<'_, '_> {
    pub fn selection(&self) -> Selection {
        match self {
            Stop::Line(line) => line.selection(),
            Stop::Snoozed(a) => Selection::Agent(a.id),
        }
    }

    /// Whether it shows `selected`, as [`Line::shows`] tells.
    pub fn shows(&self, selected: Selection) -> bool {
        match self {
            Stop::Line(line) => line.shows(selected),
            Stop::Snoozed(a) => selected == Selection::Agent(a.id),
        }
    }
}

#[derive(Debug, Default)]
pub struct FocusModel<'a> {
    pub projects: Vec<FocusProject<'a>>,
    /// Lines outside every registered project.
    pub other: Vec<Line<'a>>,
    /// Snoozed sessions, the earliest snoozed first.
    pub snoozed: Vec<&'a AgentRow>,
    /// The Snoozed group shows its sessions, not only their count.
    pub snoozed_open: bool,
    /// The snoozed session in view, by its place in `snoozed`: its row
    /// shows while the group is closed.
    pub snoozed_showing: Option<usize>,
    /// Sessions available to restore.
    pub archived: super::model::Archived,
    /// Focus mode is on and lists only the project in view.
    pub focused: bool,
    /// While focused, the agents waiting on the user in the other
    /// projects, a group per project in list order.
    pub waiting_elsewhere: Vec<Waiting<'a>>,
    /// The attention of every agent of the profile, whether its project
    /// is folded, focused away or listed at all.
    pub attention: Summary,
}

/// A project's agents that wait on the user, the most pressing first;
/// or, named "Other", those outside every project.
#[derive(Debug)]
pub struct Waiting<'a> {
    pub name: &'a str,
    pub agents: Vec<&'a AgentRow>,
}

/// Those of `agents` that need the user, as a summary counts them, the
/// most pressing first.
fn waiting<'a>(agents: impl IntoIterator<Item = &'a AgentRow>) -> Vec<&'a AgentRow> {
    let mut waiting: Vec<_> = (agents.into_iter())
        .filter(|a| {
            a.needs_attention()
                && a.effective.as_ref().map(|e| e.rank) == Some(AttentionRank::NeedsYou)
        })
        .collect();
    waiting.sort_by_key(|a| Key::of(a));
    waiting
}

/// Whether `row` is at work, by its glyph: in a turn, starting, or with
/// subagents or a background command still running.
fn works(row: &AgentRow) -> bool {
    let (glyph, _) = agent_glyph_tone(Some(row));
    matches!(glyph, Icon::StatusRunning | Icon::StatusBackground) || !row.subagents.is_empty()
}

#[derive(Debug)]
pub struct FocusProject<'a> {
    pub group: &'a ProjectGroup,
    /// Shown as one line: its cards are kept but not shown.
    pub folded: bool,
    /// Its worktrees that aren't quiet, then the quiet ones it shows.
    pub cards: Vec<Card<'a>>,
    /// How many quiet worktrees it has, shown or not.
    pub quiet: usize,
    /// It has quiet worktrees and shows them all.
    pub quiet_open: bool,
    /// How many of its quiet worktrees have uncommitted changes.
    pub quiet_uncommitted: usize,
    /// Checkouts no longer listed, ordered by their paths.
    pub former: Vec<FormerCard<'a>>,
    /// Lines with no known checkout.
    pub elsewhere: Vec<Line<'a>>,
    pub attention: Summary,
    /// It has no live work: it is listed because the user keeps it.
    pub empty: bool,
}

/// An unlisted checkout identified by a tab, shell or outside process.
#[derive(Debug)]
pub struct FormerCard<'a> {
    pub worktree: WorktreeRef,
    pub lines: Vec<Line<'a>>,
    pub removed: Option<GoneWorktree>,
    pub origin: Option<&'a chasm_protocol::FormerCheckout>,
    pub branch: Option<String>,
    /// chasmd has yet to read the project's worktrees, so it may be there.
    pub unread: bool,
}

impl<'a> FocusProject<'a> {
    /// Its lines, folded workers' included.
    pub fn lines(&self) -> impl Iterator<Item = &Line<'a>> + Clone {
        self.cards
            .iter()
            .flat_map(Card::all_lines)
            .chain(self.former.iter().flat_map(|c| &c.lines))
            .chain(&self.elsewhere)
    }

    /// Its lines that show: not those of folded workers.
    pub fn shown_lines(&self) -> impl Iterator<Item = &Line<'a>> {
        self.cards
            .iter()
            .flat_map(Card::shown_lines)
            .chain(self.former.iter().flat_map(|c| &c.lines))
            .chain(&self.elsewhere)
    }

    /// It is its heading alone, with no live work and no worktree to
    /// list under it, so nothing to fold.
    pub fn bare(&self) -> bool {
        self.empty && self.cards.is_empty()
    }

    /// Whether its heading is dim: it is empty, or nothing in it runs or
    /// asks for the user. Its agents have all stopped calmly, its shells
    /// are at their prompts with nothing new to see, and no worktree of its
    /// merges or is being removed, or failed to.
    pub fn inactive(
        &self,
        ops: &HashMap<WorktreeRef, WorktreeOp>,
        ports: &Ports,
        mark: &dyn Fn(TerminalId) -> Mark,
    ) -> bool {
        let stopped = |a: &AgentLine| {
            agent_glyph_tone(a.row) == (Icon::StatusStopped, GlyphTone::Faint)
                && ports.agent(a.id, &[]).is_empty()
        };
        let at_rest = |s: &ShellRow| {
            !s.busy() && mark(s.id) == Mark::None && ports.window(&[s.id]).is_empty()
        };
        let strays =
            self.cards.iter().any(|c| c.strays) || self.former.iter().any(|c| c.removed.is_some());
        // Every shell, as one split beside an agent has no line.
        let mut shells = (self.group.worktrees.iter())
            .flat_map(|w| &w.shells)
            .chain(&self.group.loose_shells);
        self.empty
            || !strays
                && self.lines().all(|l| match &l.kind {
                    LineKind::Agent(a) => stopped(a),
                    LineKind::Window(_) | LineKind::Shell(_) => true,
                })
                && shells.all(at_rest)
                && !ops.keys().any(|w| w.project == self.group.id)
    }

    /// Its agents, each once, in line order, folded workers included.
    pub fn agents(&self) -> Vec<&'a AgentRow> {
        let mut seen = HashSet::new();
        self.lines()
            .filter_map(Line::agent)
            .filter(|a| seen.insert(a.id))
            .collect()
    }

    /// Its agents that need the user, as its summary counts them, the
    /// most pressing first.
    pub fn waiting(&self) -> Vec<&'a AgentRow> {
        waiting(self.agents())
    }

    /// Its lines of terminals only: tabs of them and shells in no tab.
    pub fn terminal_lines(&self) -> impl Iterator<Item = &Line<'a>> {
        self.lines()
            .filter(|l| !matches!(l.kind, LineKind::Agent(_)))
    }

    /// Whether it has live work, which is what shows it: an agent that is
    /// neither snoozed nor archived, a shell, or a tab of terminals, each
    /// with a line, or a process Chasm didn't start. A tab of snoozed
    /// agents alone has none.
    fn live(&self) -> bool {
        self.cards.iter().any(|c| !c.lines.is_empty() || c.strays)
            || !self.elsewhere.is_empty()
            || !self.former.is_empty()
    }

    /// When its live work began: the earliest creation of the agents and
    /// terminals its lines show. Projects are listed in this order, so one
    /// that becomes live goes last and moves none of the others.
    fn active_since(&self) -> i64 {
        self.lines()
            .filter_map(|l| match &l.kind {
                LineKind::Agent(a) => a.row.map(|r| r.created_ms),
                LineKind::Window(w) => w.shells.iter().map(|s| s.created_ms).min(),
                LineKind::Shell(s) => Some(s.created_ms),
            })
            .min()
            .unwrap_or(i64::MAX)
    }

    /// How many terminals its lines of terminals hold.
    pub fn terminals(&self) -> usize {
        self.terminal_lines()
            .map(|l| match &l.kind {
                LineKind::Window(w) => w.terminals.len(),
                _ => 1,
            })
            .sum()
    }
}

/// A listed worktree and its lines.
#[derive(Debug)]
pub struct Card<'a> {
    pub worktree: WorktreeRef,
    pub group: &'a WorktreeGroup,
    pub lines: Vec<Line<'a>>,
    /// It has a tab with more in it than agents set aside.
    pub open: bool,
    /// Processes Chasm didn't start run in it.
    pub strays: bool,
    /// Its line tells of a setup, merge or removal.
    pub busy: bool,
    pub creating: Option<Creating>,
    /// The agent that started the one it is about to have, or had until its
    /// removal archived it.
    starter: Option<SessionId>,
    /// The activity it has had, where [`Places`] has it.
    place_ms: Option<i64>,
    /// When the sessions snoozed or archived in it last changed state.
    aside_ms: Option<i64>,
    /// The workers of the agents of its lines that lead some, in line
    /// order.
    pub workers: Vec<Workers<'a>>,
}

impl<'a> Card<'a> {
    /// A linked worktree with nothing going on: no line, no tab but of
    /// agents set aside, no process Chasm didn't start, and no setup, merge
    /// or removal.
    pub(super) fn quiet(&self) -> bool {
        !(self.group.main || self.open || self.strays || self.busy) && self.lines.is_empty()
    }

    /// The latest activity its lines have given it, those that left it
    /// included. Of those that left before the app saw it, only sessions set
    /// aside tell. `None` where it has only lines that give it none.
    fn activity_ms(&self) -> Option<i64> {
        let lines = (self.all_lines().filter(|l| l.moves_card()))
            .map(Line::activity_ms)
            .max();
        let counts_aside = lines.is_some() || self.lines.is_empty();
        let left = (self.place_ms).or(self.aside_ms.filter(|_| counts_aside));
        lines.max(left)
    }

    /// What it goes by, unless the order is held.
    fn activity(&self) -> Option<CardActivity> {
        match self.activity_ms() {
            // An agent that moves to a new worktree was active before that.
            Some(at) => {
                let since = self.creating.map_or(i64::MIN, |c| c.since_ms);
                Some((false, at.max(since)))
            }
            None => self.idle_activity(),
        }
    }

    /// Its activity while none of its lines gives it any: what else
    /// happened in its worktree, or when its newest line was made if that
    /// isn't known. `None` without lines.
    fn earlier_ms(&self) -> Option<i64> {
        let newest = self.all_lines().map(Line::activity_ms).max()?;
        Some(self.group.earlier_ms().unwrap_or(newest))
    }

    /// What it goes by while none of its lines gives it activity.
    fn idle_activity(&self) -> Option<CardActivity> {
        let earlier = self.earlier_ms();
        match self.creating {
            Some(c) if !c.stopped => Some((true, c.since_ms)),
            Some(c) => Some((false, earlier.unwrap_or(i64::MIN).max(c.since_ms))),
            None => Some((false, earlier?)),
        }
    }

    /// Its agent, where that is all there is in it besides the agent's
    /// workers: the row that can stand for both.
    pub fn sole_agent(&self) -> Option<&AgentLine<'a>> {
        match &self.lines[..] {
            [
                Line {
                    kind: LineKind::Agent(a),
                    ..
                },
            ] if !self.strays && a.row.is_some() => Some(a),
            _ => None,
        }
    }

    /// The workers led by the agent of its line `k`.
    pub fn workers_at(&self, k: usize) -> Option<&Workers<'a>> {
        self.workers.iter().find(|w| w.at == k)
    }

    /// Its lines, each lead's followed by its workers', folded or not.
    pub fn all_lines(&self) -> impl Iterator<Item = &Line<'a>> + Clone {
        (self.lines.iter().enumerate()).flat_map(|(k, l)| {
            std::iter::once(l).chain(self.workers_at(k).into_iter().flat_map(Workers::lines))
        })
    }

    /// Its lines, each lead's followed by those of its workers that show.
    pub fn shown_lines(&self) -> impl Iterator<Item = &Line<'a>> {
        (self.lines.iter().enumerate()).flat_map(|(k, l)| {
            let workers = self.workers_at(k).filter(|w| !w.folded);
            std::iter::once(l).chain(workers.into_iter().flat_map(Workers::lines))
        })
    }

    fn shown_lines_mut(&mut self) -> impl Iterator<Item = &mut Line<'a>> {
        let mut workers = (self.workers.iter_mut()).filter(|w| !w.folded).peekable();
        let mut out = Vec::new();
        for (k, l) in self.lines.iter_mut().enumerate() {
            out.push(l);
            if let Some(w) = workers.next_if(|w| w.at == k) {
                out.extend(w.rows.iter_mut().map(|r| &mut r.line));
            }
        }
        out.into_iter()
    }
}

/// The agents a lead started, each either in a linked worktree of its own
/// (the only line there) or in the lead's own linked worktree: they go
/// under the lead's line.
#[derive(Debug)]
pub struct Workers<'a> {
    pub lead: SessionId,
    /// Which of its card's lines is the lead's.
    pub at: usize,
    /// Shown as a count, not row by row.
    pub folded: bool,
    /// Same-worktree workers in line order, then worktree workers in the
    /// order their cards would have been listed.
    pub rows: Vec<Worker<'a>>,
}

impl<'a> Workers<'a> {
    pub fn lines(&self) -> impl Iterator<Item = &Line<'a>> + Clone {
        self.rows.iter().map(|r| &r.line)
    }

    /// The agents that need the user, the most pressing first.
    pub fn waiting(&self) -> Vec<&'a AgentRow> {
        waiting(self.lines().filter_map(Line::agent))
    }

    /// The rows at work that don't need the user: their agent is, or
    /// `merging` says their own worktree is.
    pub fn working(&self, merging: impl Fn(&WorktreeRef) -> bool) -> usize {
        let waiting: HashSet<_> = self.waiting().iter().map(|a| a.id).collect();
        (self.rows.iter())
            .filter(|r| r.line.agent().is_none_or(|a| !waiting.contains(&a.id)))
            .filter(|r| {
                r.line.agent().is_some_and(works) || (r.own_worktree && merging(&r.worktree))
            })
            .count()
    }

    /// Whether one of its rows is in a worktree of its own that is in view
    /// or shows the selection.
    pub fn holds(&self, worktree: Option<&WorktreeRef>, selected: Option<Selection>) -> bool {
        (self.rows.iter()).any(|r| {
            (r.own_worktree && Some(&r.worktree) == worktree)
                || selected.is_some_and(|s| r.line.shows(s))
        })
    }
}

/// A worker under its lead's line: either a compact row standing for a
/// linked worktree of its own (`own_worktree`), or an agent line in the
/// lead's own worktree.
#[derive(Debug)]
pub struct Worker<'a> {
    pub worktree: WorktreeRef,
    pub group: &'a WorktreeGroup,
    /// The worker's agent line.
    pub line: Line<'a>,
    /// Where in its branch the part that tells it from its siblings starts,
    /// in bytes: what comes before is common to them. At 0 when no part of
    /// it is shared with another sibling, or for a same-worktree worker.
    pub tail: usize,
    /// True when the row stands for a linked worktree of its own; false
    /// when it shares the lead's worktree.
    pub own_worktree: bool,
}

#[derive(Debug)]
pub struct Line<'a> {
    /// Its number in the sidebar, for the first [`SHORTCUTS`] lines.
    pub shortcut: Option<usize>,
    pub kind: LineKind<'a>,
}

#[derive(Debug)]
pub enum LineKind<'a> {
    Agent(AgentLine<'a>),
    /// A tab of terminals only.
    Window(WindowLine<'a>),
    /// A shell in no tab, as before chasmd places it.
    Shell(&'a ShellRow),
}

#[derive(Debug)]
pub struct AgentLine<'a> {
    pub id: SessionId,
    /// `None` until the `Index` names the session.
    pub row: Option<&'a AgentRow>,
    /// The `Workspace` shows it in no tab.
    pub detached: bool,
    /// The terminals of its tab, on the tab's first agent line only:
    /// their runaways show on it.
    pub beside: Vec<TerminalId>,
    /// The tab it is in.
    pub window: Option<WindowId>,
}

#[derive(Debug)]
pub struct WindowLine<'a> {
    pub id: WindowId,
    pub name: String,
    /// What its selected pane shows, which a click selects.
    pub target: TerminalId,
    /// Its terminals in tree order.
    pub terminals: Vec<TerminalId>,
    /// The rows of those the `Index` names.
    pub shells: Vec<&'a ShellRow>,
}

impl WindowLine<'_> {
    /// How its terminals run, the liveliest first: running, starting,
    /// blocked or failed, then exited. `None` before the `Index` names one.
    pub fn lifecycle(&self) -> Option<&TerminalLifecycle> {
        let rank = |l: &TerminalLifecycle| match l {
            TerminalLifecycle::Running {} => 0,
            TerminalLifecycle::Waiting {} | TerminalLifecycle::Starting {} => 1,
            TerminalLifecycle::Blocked { .. } | TerminalLifecycle::Failed { .. } => 2,
            TerminalLifecycle::Exited { .. } => 3,
        };
        self.shells
            .iter()
            .map(|s| &s.lifecycle)
            .min_by_key(|l| rank(l))
    }
}

impl<'a> Line<'a> {
    pub fn id(&self) -> LineId {
        match &self.kind {
            LineKind::Agent(a) => LineId::Agent(a.id),
            LineKind::Window(w) => LineId::Window(w.id),
            LineKind::Shell(s) => LineId::Shell(s.id),
        }
    }

    /// When it last became active, as sorting by activity reads it: see
    /// [`agent_activity_ms`]; a tab of terminals or a shell when it was
    /// opened.
    pub fn activity_ms(&self) -> i64 {
        match &self.kind {
            LineKind::Agent(a) => a.row.map_or(i64::MIN, agent_activity_ms),
            LineKind::Window(w) => i64::try_from(w.id.0.timestamp_ms()).unwrap_or(i64::MAX),
            LineKind::Shell(s) => s.created_ms,
        }
    }

    /// Whether its activity is its card's too: not that of an agent never
    /// sent a prompt, nor of one the `Index` hasn't named.
    fn moves_card(&self) -> bool {
        match &self.kind {
            LineKind::Agent(a) => a.row.is_some_and(|r| !r.unprompted),
            LineKind::Window(_) | LineKind::Shell(_) => true,
        }
    }

    /// What a click on it selects.
    pub fn selection(&self) -> Selection {
        match &self.kind {
            LineKind::Agent(a) => Selection::Agent(a.id),
            LineKind::Window(w) => Selection::Terminal(w.target),
            LineKind::Shell(s) => Selection::Terminal(s.id),
        }
    }

    /// Whether it shows `selected`: an agent's line its agent, a tab's
    /// line any of its terminals.
    pub fn shows(&self, selected: Selection) -> bool {
        match (&self.kind, selected) {
            (LineKind::Agent(a), Selection::Agent(id)) => a.id == id,
            (LineKind::Window(w), Selection::Terminal(id)) => w.terminals.contains(&id),
            (LineKind::Shell(s), Selection::Terminal(id)) => s.id == id,
            _ => false,
        }
    }

    pub fn agent(&self) -> Option<&'a AgentRow> {
        match &self.kind {
            LineKind::Agent(a) => a.row,
            _ => None,
        }
    }

    /// The tab it is a line of, which a drag of it moves.
    pub fn window(&self) -> Option<WindowId> {
        match &self.kind {
            LineKind::Agent(a) => a.window,
            LineKind::Window(w) => Some(w.id),
            LineKind::Shell(_) => None,
        }
    }
}

/// The attention of a group of sessions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// The session whose cause is the most pressing.
    pub lead: Option<SessionId>,
    pub needs_you: usize,
    pub unread: usize,
}

fn summary<'a>(agents: impl IntoIterator<Item = &'a AgentRow> + Clone) -> Summary {
    let mut seen = HashSet::new();
    let mut s = Summary {
        lead: lead(agents.clone()).map(|a| a.id),
        ..Summary::default()
    };
    for a in agents {
        if !a.needs_attention() || !seen.insert(a.id) {
            continue;
        }
        match a.effective.as_ref().map(|e| e.rank) {
            Some(AttentionRank::NeedsYou) => s.needs_you += 1,
            Some(AttentionRank::FinishedUnread) => s.unread += 1,
            None => {}
        }
    }
    s
}

/// Where a resource in no listed worktree goes.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Bucket {
    Worktree(WorktreeRef),
    Elsewhere(ProjectId),
    Other,
}

fn former_card<'m, 'a>(
    groups: &'m mut HashMap<ProjectId, BTreeMap<String, FormerCard<'a>>>,
    worktree: &WorktreeRef,
) -> &'m mut FormerCard<'a> {
    groups
        .entry(worktree.project.clone())
        .or_default()
        .entry(worktree.path.clone())
        .or_insert_with(|| FormerCard {
            worktree: worktree.clone(),
            lines: Vec::new(),
            removed: None,
            origin: None,
            branch: None,
            unread: false,
        })
}

struct Join<'a, 'g> {
    agents: HashMap<SessionId, &'a AgentRow>,
    shells: HashMap<TerminalId, &'a ShellRow>,
    model: &'a SidebarModel,
    gone: &'g Gone,
}

impl<'a> Join<'a, '_> {
    /// A tab's lines: one per agent pane, else one for its terminals.
    /// Snoozed and archived agents have none, so a tab of them has none.
    fn window(&self, window: &Window, out: &mut Vec<Line<'a>>) {
        let leaves = window.root.leaves();
        // Another profile's agents aren't listed, only ordinary chats.
        let agents: Vec<SessionId> = leaves
            .iter()
            .filter_map(|(_, b)| match b {
                Binding::Agent { session } => Some(*session),
                Binding::Terminal { .. } => None,
            })
            .filter(|id| !self.model.hidden.sessions.contains(id))
            .filter(|id| self.model.agent(*id).is_none_or(|a| a.role.is_ordinary()))
            .collect();
        let mut terminals: Vec<TerminalId> = leaves
            .iter()
            .filter_map(|(_, b)| match b {
                Binding::Terminal { terminal } => Some(*terminal),
                Binding::Agent { .. } => None,
            })
            .filter(|id| !self.gone.terminals.contains(id))
            .collect();
        if !agents.is_empty() {
            let awake = agents
                .into_iter()
                .filter(|id| self.model.archived.get(*id).is_none())
                .filter(|id| !self.gone.sessions.contains(id))
                .filter(|id| !self.agents.get(id).is_some_and(|a| a.disposition.is_some()));
            out.extend(awake.map(|id| {
                line(LineKind::Agent(AgentLine {
                    id,
                    row: self.agents.get(&id).copied(),
                    detached: false,
                    beside: std::mem::take(&mut terminals),
                    window: Some(window.id),
                }))
            }));
            return;
        }
        if terminals.is_empty() {
            return;
        }
        let target = match window.root.binding(window.selected) {
            Some(Binding::Terminal { terminal }) => *terminal,
            _ => terminals[0],
        };
        out.push(line(LineKind::Window(WindowLine {
            id: window.id,
            name: workspace::tab_name(window, self.model),
            target,
            shells: terminals
                .iter()
                .filter_map(|t| self.shells.get(t).copied())
                .collect(),
            terminals,
        })));
    }

    /// Whether `window` holds more than agents set aside: snoozed ones,
    /// archived ones and their side chats.
    fn open(&self, window: &Window) -> bool {
        let aside = |id: SessionId| {
            self.gone.sessions.contains(&id)
                || self.model.archived.get(id).is_some()
                || (self.model.agent(id)).is_some_and(|a| a.disposition.is_some())
        };
        window.root.leaves().iter().any(|(_, b)| match b {
            Binding::Terminal { terminal } => !self.gone.terminals.contains(terminal),
            Binding::Agent { session } => {
                let parent = self
                    .model
                    .agent(*session)
                    .and_then(|a| a.role.side_chat_of());
                !aside(*session) && !parent.is_some_and(aside)
            }
        })
    }

    fn layout(&self, layout: Option<&WorktreeLayout>, out: &mut Vec<Line<'a>>) {
        for window in layout.into_iter().flat_map(|l| &l.windows) {
            self.window(window, out);
        }
    }
}

fn line(kind: LineKind<'_>) -> Line<'_> {
    Line {
        shortcut: None,
        kind,
    }
}

impl<'a> FocusModel<'a> {
    /// Whether it lists `worktree`'s project. A selection in a project it
    /// doesn't list, one with no live work or another profile's, has nothing
    /// on screen to point at, so it is neither shown nor acted on.
    pub fn lists(&self, worktree: &WorktreeRef) -> bool {
        (self.projects.iter()).any(|p| p.group.id == worktree.project)
    }

    /// The agents whose lines show: those of the unfolded projects and
    /// outside every project.
    pub fn shown_agents(&self) -> impl Iterator<Item = &'a AgentRow> + '_ {
        self.shown().filter_map(Line::agent)
    }

    /// The agents working in `worktree`, in the order of their lines,
    /// folded or not.
    pub fn agents_in(&self, worktree: &WorktreeRef) -> Vec<&'a AgentRow> {
        (self.projects.iter())
            .flat_map(|p| &p.cards)
            .flat_map(Card::all_lines)
            .filter_map(Line::agent)
            .filter(|a| a.worktree.as_ref() == Some(worktree))
            .collect()
    }

    /// The lead whose folded workers hide the line showing `selected`.
    pub fn folded_lead_of(&self, selected: Selection) -> Option<SessionId> {
        (self.projects.iter())
            .flat_map(|p| &p.cards)
            .flat_map(|c| &c.workers)
            .find(|w| w.folded && w.lines().any(|l| l.shows(selected)))
            .map(|w| w.lead)
    }

    /// Joins the `Index`'s model with the `Workspace`, if it is in yet:
    /// without it, every resource is listed where the `Index` puts it,
    /// none marked as in no tab.
    pub fn build(
        model: &'a SidebarModel,
        view: Option<&WorkspaceView>,
        shown: Presentation,
    ) -> Self {
        let none = Gone::default();
        let gone = shown.gone.unwrap_or(&none);
        let join = Join {
            gone,
            agents: model.agents().map(|a| (a.id, a)).collect(),
            shells: model.shells().map(|s| (s.id, s)).collect(),
            model,
        };
        // Another profile's tabs aren't listed.
        let hidden = &model.hidden;
        let layouts: Vec<&WorktreeLayout> = (view.map(|v| &v.layouts).into_iter())
            .flat_map(|l| l.values())
            .filter(|l| !hidden.projects.contains(&l.worktree.project))
            .collect();
        // The project of the tab each agent is in, which decides its place.
        let mut bound_agents: HashMap<SessionId, &ProjectId> = HashMap::new();
        let mut bound_terminals = HashSet::new();
        for layout in layouts.iter().copied() {
            for binding in layout.bindings() {
                match binding {
                    Binding::Agent { session } => {
                        bound_agents.insert(*session, &layout.worktree.project);
                    }
                    Binding::Terminal { terminal } => {
                        bound_terminals.insert(*terminal);
                    }
                }
            }
        }
        let bucket_of =
            |worktree: Option<&WorktreeRef>, project: Option<&ProjectId>| match (worktree, project)
            {
                (Some(w), _) => Bucket::Worktree(w.clone()),
                (None, Some(p)) if model.projects.iter().any(|g| g.id == *p) => {
                    Bucket::Elsewhere(p.clone())
                }
                _ => Bucket::Other,
            };
        let listed = |w: &WorktreeRef| model.worktree(w).is_some();

        // What no tab shows, by where it goes, in order.
        let mut unbound: HashMap<Bucket, Vec<Line<'a>>> = HashMap::new();
        let mut former: HashMap<ProjectId, BTreeMap<String, FormerCard>> = HashMap::new();
        // Tabs of worktrees no longer listed keep their lines.
        let mut orphans: Vec<&WorktreeLayout> = (layouts.iter().copied())
            .filter(|l| !listed(&l.worktree))
            .collect();
        orphans.sort_by_key(|l| (&l.worktree.path, &l.worktree.project));
        for layout in orphans {
            let w = &layout.worktree;
            match bucket_of(None, Some(&w.project)) {
                Bucket::Elsewhere(_) => {
                    join.layout(Some(layout), &mut former_card(&mut former, w).lines)
                }
                bucket => join.layout(Some(layout), unbound.entry(bucket).or_default()),
            }
        }
        for shell in model.shells() {
            if bound_terminals.contains(&shell.id) {
                continue;
            }
            let w = listed(&shell.worktree).then_some(&shell.worktree);
            let bucket = bucket_of(w, Some(&shell.worktree.project));
            let lines = match bucket {
                Bucket::Elsewhere(_) => &mut former_card(&mut former, &shell.worktree).lines,
                _ => unbound.entry(bucket).or_default(),
            };
            lines.push(line(LineKind::Shell(shell)));
        }
        let mut detached: Vec<&AgentRow> = join
            .agents
            .values()
            .copied()
            .filter(|a| !bound_agents.contains_key(&a.id) && a.disposition.is_none())
            .filter(|a| !gone.sessions.contains(&a.id))
            .collect();
        detached.sort_by_key(|a| (a.created_ms, a.id));
        for a in detached {
            let bucket = bucket_of(a.worktree.as_ref(), a.project.as_ref());
            let origin = match &bucket {
                Bucket::Elsewhere(id) => model.origins.get(&a.id).filter(|w| &w.project == id),
                _ => None,
            };
            let lines = match origin {
                Some(w) => &mut former_card(&mut former, w).lines,
                None => unbound.entry(bucket).or_default(),
            };
            lines.push(line(LineKind::Agent(AgentLine {
                id: a.id,
                row: Some(a),
                detached: view.is_some(),
                beside: Vec::new(),
                window: None,
            })));
        }

        for gone in shown.removed {
            if !listed(&gone.worktree) {
                former_card(&mut former, &gone.worktree).removed = Some(gone.clone());
            }
        }
        let arranged = shown.worktrees.or(shown.folds.map(|f| &f.worktrees));
        let by_activity = match shown.sorting {
            Sorting::Manual => None,
            Sorting::Activity(held) => Some(Activity(held)),
        };
        let mut projects: Vec<FocusProject> = model
            .projects
            .iter()
            .map(|group| {
                let mut worktrees: Vec<&WorktreeGroup> = group.worktrees.iter().collect();
                let order = (arranged.filter(|_| by_activity.is_none()))
                    .and_then(|a| a.get(&group.id))
                    .map(Vec::as_slice);
                super::folds::arrange(&mut worktrees, |w| (&w.path, w.main), order);
                let (mut cards, mut quiet): (Vec<Card>, Vec<Card>) = worktrees
                    .into_iter()
                    .map(|w| {
                        let worktree = WorktreeRef {
                            project: group.id.clone(),
                            path: w.path.clone(),
                        };
                        // A listed worktree is the profile shown's.
                        let layout = view.and_then(|v| v.layouts.get(&worktree));
                        let mut lines = Vec::new();
                        join.layout(layout, &mut lines);
                        lines.extend(
                            unbound
                                .remove(&Bucket::Worktree(worktree.clone()))
                                .unwrap_or_default(),
                        );
                        if let Some(activity) = by_activity {
                            sort_lines(&mut lines, activity);
                        }
                        let starter = match shown.ending.contains(&worktree) {
                            true => (model.archived.iter())
                                .filter(|a| a.worktree.as_ref() == Some(&worktree))
                                .max_by_key(|a| a.created_ms)
                                .and_then(|a| a.parent),
                            false => (model.setup_in(&worktree))
                                .filter(|op| !op.stopped())
                                .and_then(|op| op.lead),
                        };
                        Card {
                            starter: starter.filter(|_| Some(&worktree) != shown.selected),
                            open: layout.is_some_and(|l| l.windows.iter().any(|w| join.open(w))),
                            strays: shown.strays.contains(&worktree),
                            busy: shown.busy.contains(&worktree),
                            creating: model.setup_in(&worktree).and_then(Creating::of),
                            place_ms: (shown.places).and_then(|p| p.0.get(&worktree).copied()),
                            aside_ms: (w.agents.iter())
                                .filter(|a| a.snoozed() && !a.unprompted)
                                .map(agent_activity_ms)
                                .max()
                                .max(model.archived.changed_in(&worktree)),
                            worktree,
                            group: w,
                            lines,
                            workers: Vec::new(),
                        }
                    })
                    .partition(|c| !c.quiet());
                // The most recent first, in either sorting: the user's
                // order, kept for when they have lines again, breaks ties.
                quiet.sort_by_key(|c| Reverse(c.group.recent_ms()));
                // Before grouping too, which keeps the workers in their
                // cards' order.
                if let Some(activity) = by_activity {
                    sort_cards(&mut cards, activity);
                }
                let mut cards = group_workers(cards, shown.folds);
                if let Some(activity) = by_activity {
                    sort_cards(&mut cards, activity);
                }
                let quiet_total = quiet.len();
                let quiet_open = quiet_total > 0
                    && (shown.folds).is_some_and(|f| f.quiet_open.contains(&group.id));
                let quiet_uncommitted = (quiet.iter())
                    .filter(|c| c.group.uncommitted.is_some_and(|d| d.files > 0))
                    .count();
                quiet.retain(|c| quiet_open || Some(&c.worktree) == shown.selected);
                cards.extend(quiet);
                let elsewhere = unbound
                    .remove(&Bucket::Elsewhere(group.id.clone()))
                    .unwrap_or_default();
                let former = former
                    .remove(&group.id)
                    .unwrap_or_default()
                    .into_values()
                    .filter(|card| !card.lines.is_empty() || card.removed.is_some())
                    .map(|mut card| {
                        card.unread = group.worktrees_unread;
                        card.origin = group.former.iter().find(|f| f.path == card.worktree.path);
                        card.branch = card
                            .origin
                            .and_then(|f| f.branch.clone())
                            .or_else(|| card.removed.as_ref().and_then(|g| g.branch.clone()));
                        card
                    })
                    .collect();
                let mut project = FocusProject {
                    group,
                    folded: shown.folds.is_some_and(|f| f.folded.contains(&group.id)),
                    cards,
                    quiet: quiet_total,
                    quiet_open,
                    quiet_uncommitted,
                    elsewhere,
                    former,
                    attention: Summary::default(),
                    empty: false,
                };
                project.attention = summary(project.lines().filter_map(Line::agent));
                project
            })
            // A kept project with no live work lists its worktrees as one
            // with live work does, so they stay at hand to start work in.
            .map(|mut p| {
                p.empty = !p.live();
                p
            })
            .filter(|p| !p.empty || shown.order.contains(&p.group.id))
            .collect();
        // Kept projects in the user's order, then the others as their live
        // work began, however the rest is sorted.
        projects.sort_by_cached_key(|p| {
            (
                (shown.order.iter().position(|id| *id == p.group.id)).unwrap_or(usize::MAX),
                p.active_since(),
                p.group.name.to_lowercase(),
                p.group.id.clone(),
            )
        });
        // Focused on the project in view, while it is listed.
        let focused = (shown.folds.is_some_and(|f| f.focused))
            .then_some(shown.selected.map(|w| &w.project).or(shown.automation))
            .flatten()
            .filter(|id| projects.iter().any(|p| p.group.id == **id));
        let mut waiting_elsewhere = Vec::new();
        if let Some(id) = focused {
            waiting_elsewhere = (projects.iter())
                .filter(|p| p.group.id != *id)
                .map(|p| Waiting {
                    name: &p.group.name,
                    agents: p.waiting(),
                })
                .chain(unbound.remove(&Bucket::Other).map(|other| Waiting {
                    name: "Other",
                    agents: waiting(other.iter().filter_map(Line::agent)),
                }))
                .filter(|w| !w.agents.is_empty())
                .collect();
            projects.retain(|p| p.group.id == *id);
            for p in &mut projects {
                p.folded = false;
            }
        }
        let mut snoozed: Vec<&AgentRow> = join
            .agents
            .values()
            .copied()
            .filter(|a| a.snoozed())
            .filter(|a| {
                focused.is_none_or(|id| {
                    bound_agents.get(&a.id).copied().or(a.project.as_ref()) == Some(id)
                })
            })
            .collect();
        snoozed.sort_by_key(|a| {
            let since = match a.disposition {
                Some(Disposition::Snoozed { since_ms, .. }) => since_ms,
                _ => 0,
            };
            (since, a.id)
        });
        let snoozed_showing = snoozed
            .iter()
            .position(|a| shown.showing == Some(Selection::Agent(a.id)));
        let mut focus = Self {
            projects,
            other: unbound.remove(&Bucket::Other).unwrap_or_default(),
            snoozed,
            snoozed_showing,
            snoozed_open: shown.folds.is_some_and(|f| f.snoozed_open),
            archived: model.archived.clone(),
            focused: focused.is_some(),
            waiting_elsewhere,
            attention: summary(
                (model.agents())
                    .filter(|a| !gone.sessions.contains(&a.id))
                    .collect::<Vec<_>>(),
            ),
        };
        for run in model.runs_counted() {
            match run.rank {
                AttentionRank::NeedsYou => focus.attention.needs_you += 1,
                AttentionRank::FinishedUnread => focus.attention.unread += 1,
            }
        }
        // Numbers go to the lines on screen.
        for (n, line) in focus.lines_mut().enumerate().take(SHORTCUTS) {
            line.shortcut = Some(n + 1);
        }
        focus
    }

    /// What the order goes by, of folded and quiet lines too, to hold it
    /// at.
    pub fn held(&self) -> Held {
        let lines = || (self.projects.iter().flat_map(FocusProject::lines)).chain(&self.other);
        Held {
            lines: lines().map(|l| (l.id(), l.activity_ms())).collect(),
            idle: (lines().filter(|l| !l.moves_card()))
                .map(Line::id)
                .collect(),
            cards: (self.projects.iter().flat_map(|p| &p.cards))
                .filter_map(|c| Some((c.worktree.clone(), c.activity()?)))
                .collect(),
        }
    }

    /// The lines shown, in order: not those of folded projects.
    fn lines_mut(&mut self) -> impl Iterator<Item = &mut Line<'a>> {
        self.projects
            .iter_mut()
            .filter(|p| !p.folded)
            .flat_map(|p| {
                p.cards
                    .iter_mut()
                    .flat_map(Card::shown_lines_mut)
                    .chain(p.former.iter_mut().flat_map(|c| &mut c.lines))
                    .chain(p.elsewhere.iter_mut())
            })
            .chain(self.other.iter_mut())
    }

    /// The lines shown, in order: not those of folded projects.
    pub fn shown(&self) -> impl Iterator<Item = &Line<'a>> {
        self.projects
            .iter()
            .filter(|p| !p.folded)
            .flat_map(FocusProject::shown_lines)
            .chain(&self.other)
    }

    /// The worktrees whose branch rows show, in order: the cards of the
    /// projects not folded.
    pub fn shown_worktrees(&self) -> impl Iterator<Item = &WorktreeRef> {
        (self.projects.iter())
            .filter(|p| !p.folded)
            .flat_map(|p| &p.cards)
            .map(|c| &c.worktree)
    }

    /// The agents whose rows stand for their own worktrees under their
    /// lead's line, folded or not.
    pub fn workers(&self) -> impl Iterator<Item = SessionId> + '_ {
        (self.projects.iter().flat_map(|p| &p.cards))
            .flat_map(|c| &c.workers)
            .flat_map(|w| &w.rows)
            .filter(|r| r.own_worktree)
            .filter_map(|r| match &r.line.kind {
                LineKind::Agent(a) => Some(a.id),
                _ => None,
            })
    }

    /// The snoozed sessions whose rows show, by their place in
    /// `snoozed`: every one while the group is open, else the one in
    /// view, if it is snoozed.
    pub fn shown_snoozed(&self) -> impl Iterator<Item = (usize, &'a AgentRow)> + '_ {
        let range = match (self.snoozed_open, self.snoozed_showing) {
            (true, _) => 0..self.snoozed.len(),
            (false, Some(n)) => n..n + 1,
            (false, None) => 0..0,
        };
        range.map(|n| (n, self.snoozed[n]))
    }

    /// Where line navigation stops, in order: the lines shown, then the
    /// snoozed sessions whose rows show.
    pub fn stops(&self) -> impl Iterator<Item = Stop<'_, 'a>> {
        (self.shown().map(Stop::Line)).chain(self.shown_snoozed().map(|(_, a)| Stop::Snoozed(a)))
    }

    /// What the line numbered `number` selects, if one is.
    pub fn numbered(&self, number: usize) -> Option<Selection> {
        (self.shown())
            .find(|l| l.shortcut == Some(number))
            .map(Line::selection)
    }

    /// Every line, in order, folded workers' included.
    #[cfg(test)]
    pub fn lines(&self) -> impl Iterator<Item = &Line<'a>> {
        self.projects
            .iter()
            .flat_map(FocusProject::lines)
            .chain(&self.other)
    }
}

/// Moves each worker under its lead's line: see [`Workers`].
/// `cards` are a project's cards with lines, in order.
///
/// A lead is an agent of a linked worktree's card, whatever else the card
/// lists or runs: its workers go right under its line, before the card's
/// next. A worker is an agent it started that is either the only line of
/// another linked worktree with no process Chasm didn't start, or another
/// line of the lead's own linked worktree that doesn't share a split with
/// another chat, and whose lead could be no worker itself.
///
/// Anything else stays where it is: an agent whose starter isn't listed in
/// the project, is snoozed or archived, or is another profile's; one that
/// shares another worktree or shares a split with another chat; every agent
/// of a main checkout or a folder project; a worker's own workers; and
/// parent cycles.
///
/// The card of a worktree whose session is about to come and go under a lead
/// is left out until then, as is that of a worker that is archived while its
/// worktree is removed: it would show by itself for a moment only.
fn group_workers<'a>(cards: Vec<Card<'a>>, folds: Option<&Folds>) -> Vec<Card<'a>> {
    let linked = |c: &Card| !c.group.main && !c.group.folder;
    // The card of each potential lead on a linked worktree, by its session.
    let mut lead_card: HashMap<SessionId, usize> = HashMap::new();
    for (i, c) in cards.iter().enumerate().filter(|(_, c)| linked(c)) {
        for l in &c.lines {
            if let Some(a) = l.agent() {
                lead_card.entry(a.id).or_insert(i);
            }
        }
    }
    let shared_split = |c: &Card, l: &Line| {
        l.window()
            .is_some_and(|w| c.lines.iter().filter(|o| o.window() == Some(w)).count() > 1)
    };
    // Each session that could nest under a lead, whether in its own
    // worktree or in the lead's, with its lead's session.
    let mut candidates: HashMap<SessionId, (SessionId, bool)> = HashMap::new();
    for (i, c) in cards.iter().enumerate().filter(|(_, c)| linked(c)) {
        let sole = c.lines.len() == 1 && !c.strays;
        for l in &c.lines {
            let Some(a) = l.agent() else { continue };
            let Some(lead) = a.parent.filter(|lead| *lead != a.id) else {
                continue;
            };
            let Some(&parent_card) = lead_card.get(&lead) else {
                continue;
            };
            let own_worktree = if parent_card != i {
                if !sole {
                    continue;
                }
                true
            } else {
                if shared_split(c, l) {
                    continue;
                }
                false
            };
            candidates.entry(a.id).or_insert((lead, own_worktree));
        }
    }
    // Only one level deep; parent cycles have every member in `candidates`.
    let accepted = |id: SessionId| -> Option<(SessionId, bool)> {
        let &(lead, own_worktree) = candidates.get(&id)?;
        (!candidates.contains_key(&lead)).then_some((lead, own_worktree))
    };
    let is_of_lead = |c: &Card| {
        let lead = c.starter.filter(|_| linked(c));
        c.lines.is_empty()
            && !c.strays
            && lead.is_some_and(|l| lead_card.contains_key(&l) && !candidates.contains_key(&l))
    };
    let mut taken_cards: HashMap<SessionId, Vec<Card<'a>>> = HashMap::new();
    let mut kept = Vec::new();
    for card in cards {
        if is_of_lead(&card) {
            continue;
        }
        let take = (card.lines.len() == 1)
            .then(|| card.lines[0].agent().and_then(|a| accepted(a.id)))
            .flatten()
            .filter(|(_, own_worktree)| *own_worktree);
        match take {
            Some((lead, _)) => taken_cards.entry(lead).or_default().push(card),
            None => kept.push(card),
        }
    }
    for card in &mut kept {
        let mut taken_lines: HashMap<SessionId, Vec<Line<'a>>> = HashMap::new();
        let mut remaining = Vec::with_capacity(card.lines.len());
        for line in std::mem::take(&mut card.lines) {
            let take = line
                .agent()
                .and_then(|a| accepted(a.id))
                .filter(|(_, own_worktree)| !*own_worktree);
            match take {
                Some((lead, _)) => taken_lines.entry(lead).or_default().push(line),
                None => remaining.push(line),
            }
        }
        card.lines = remaining;
        for (k, l) in card.lines.iter().enumerate() {
            let Some(lead) = l.agent().map(|a| a.id) else {
                continue;
            };
            let same = taken_lines.remove(&lead).unwrap_or_default();
            let own = taken_cards.remove(&lead).unwrap_or_default();
            if same.is_empty() && own.is_empty() {
                continue;
            }
            let labels: Vec<&str> = own.iter().map(|c| c.group.label.as_str()).collect();
            let tails = tails(&labels);
            let mut rows = Vec::with_capacity(same.len() + own.len());
            rows.extend(same.into_iter().map(|line| Worker {
                worktree: card.worktree.clone(),
                group: card.group,
                line,
                tail: 0,
                own_worktree: false,
            }));
            rows.extend(own.into_iter().zip(tails).map(|(c, tail)| Worker {
                worktree: c.worktree,
                group: c.group,
                line: c.lines.into_iter().next().expect("a worker's line"),
                tail,
                own_worktree: true,
            }));
            card.workers.push(Workers {
                lead,
                at: k,
                folded: folds.is_some_and(|f| f.workers_folded.contains(&lead)),
                rows,
            });
        }
    }
    kept
}

/// Where the part of each of `labels` that tells it apart starts: after
/// the last `-`, `_`, `/` or `.` of what they all begin with, or after a
/// separator of its own right after that. Never at a label's end. Unless
/// at least two labels have a common part before their cut, every label
/// is told apart whole, at 0.
fn tails(labels: &[&str]) -> Vec<usize> {
    let Some(&first) = labels.first() else {
        return Vec::new();
    };
    let common = (labels.iter().skip(1)).fold(first.len(), |n, l| {
        (first.char_indices().zip(l.chars()))
            .take_while(|((_, a), b)| a == b)
            .last()
            .map_or(0, |((i, a), _)| (i + a.len_utf8()).min(n))
    });
    let base = first[..common]
        .rfind(['-', '_', '/', '.'])
        .map_or(0, |i| i + 1);
    // Every label begins with `first[..common]`, so both cuts fall on a
    // character boundary of each.
    let cuts: Vec<usize> = labels
        .iter()
        .map(|l| {
            let cut = match l.as_bytes().get(common) {
                Some(b'-' | b'_' | b'/' | b'.') => common + 1,
                _ => base,
            };
            if cut < l.len() { cut } else { 0 }
        })
        .collect();
    if cuts.iter().filter(|c| **c > 0).count() < 2 {
        return vec![0; labels.len()];
    }
    cuts
}

#[cfg(test)]
mod tests {

    use chasm_model::{PaneId, RunSeq};
    use chasm_protocol::layout::{Axis, LayoutRev, Node, Ratio};
    use chasm_protocol::{
        AttentionReason, Disposition, EffectiveAttention, ProjectRow, Row, SessionStatus,
        SessionSummary, SnoozeUntil, TerminalKind, TerminalRow, WorktreeOpState, WorktreeRow,
    };

    use super::*;
    use crate::fixtures::setup_row;
    use crate::sidebar::folds::Folds;

    fn ulid<T: std::str::FromStr>(n: u16) -> T
    where
        T::Err: std::fmt::Debug,
    {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    fn sid(n: u16) -> SessionId {
        ulid(n)
    }

    fn tid(n: u16) -> TerminalId {
        ulid(500 + n)
    }

    fn wt(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    fn project() -> Vec<Row> {
        vec![
            Row::Project(ProjectRow {
                former: Vec::new(),
                worktrees_unread: false,
                muted: false,
                env_hint_hidden: false,
                images_unread: false,
                profile: None,
                id: ProjectId("p".into()),
                name: "acme".into(),
                renamed: None,
                root: "/a".into(),
                common_git_dir: Some("/a/.git".into()),
                kind: Default::default(),
                last_harness: None,
                icon: None,
                images: Vec::new(),
                github: None,
            }),
            worktree("/a", Some("main"), true),
            worktree("/b", Some("feat"), false),
        ]
    }

    fn worktree(path: &str, branch: Option<&str>, main: bool) -> Row {
        Row::Worktree(WorktreeRow {
            project: ProjectId("p".into()),
            path: path.into(),
            branch: branch.map(Into::into),
            head: None,
            main,
            base: None,
            locked: false,
            prunable: false,
            diff: None,
            uncommitted: None,
            commits: 0,
            committed_ms: None,
            created_ms: None,
            pr: None,
            issue: None,
            upstream: None,
        })
    }

    fn summary(n: u16, cwd: &str, status: SessionStatus) -> SessionSummary {
        SessionSummary {
            parent: None,
            role: Default::default(),
            run_of: None,
            profile: String::new(),
            harness: chasm_protocol::Harness::Claude,
            approvals: Default::default(),
            model: None,
            mode: None,
            effort: None,
            defaults: None,
            run_approvals: None,
            id: sid(n),
            cwd: cwd.into(),
            project: Some(ProjectId("p".into())),
            worktree: None,
            title: Some(format!("agent {n}")),
            status,
            clock: None,
            effective_attention: None,
            disposition: None,
            usage_limit: None,
            unseen: false,
            completed: false,
            last_turn_failed: false,
            draft_preview: None,
            queued: 0,
            armed: None,
            unprompted: false,
            background: None,
            subagents: Vec::new(),
            open_request: None,
            open_request_ids: Vec::new(),
            stop: None,
            created_ms: 100 - i64::from(n),
            changed_ms: None,
            last_activity_ms: 1000 + i64::from(n),
        }
    }

    fn session(n: u16, cwd: &str, status: SessionStatus) -> Row {
        Row::Session(summary(n, cwd, status))
    }

    fn cause(reason: AttentionReason, ms: i64) -> Option<EffectiveAttention> {
        Some(EffectiveAttention {
            rank: reason.rank(),
            reason,
            cause_id: format!("c{ms}"),
            cause_ms: ms,
        })
    }

    fn approval(ms: i64) -> Option<EffectiveAttention> {
        cause(
            AttentionReason::Approval {
                tool: "Bash".into(),
            },
            ms,
        )
    }

    fn done(ms: i64) -> Option<EffectiveAttention> {
        cause(AttentionReason::TurnCompleted {}, ms)
    }

    fn terminal(n: u16, path: &str) -> Row {
        Row::Terminal(TerminalRow {
            id: tid(n),
            worktree: wt(path),
            kind: TerminalKind::Shell,
            profile: None,
            run: RunSeq(1),
            lifecycle: TerminalLifecycle::Running {},
            title: None,
            cwd: None,
            foreground: Some("zsh".into()),
            created_ms: i64::from(n),
            last_activity_ms: 5000 + i64::from(n),
            bell_seq: 0,
            last_command: None,
            command: None,
        })
    }

    fn agent(n: u16) -> Binding {
        Binding::Agent { session: sid(n) }
    }

    fn term(n: u16) -> Binding {
        Binding::Terminal { terminal: tid(n) }
    }

    /// A window of `leaves` split in turn; the last leaf is selected.
    fn window(id: u16, leaves: &[Binding]) -> Window {
        let pane = |i: usize| -> PaneId { ulid(300 + id * 10 + i as u16) };
        let (first, rest) = leaves.split_first().unwrap();
        let root =
            rest.iter()
                .enumerate()
                .fold(Node::leaf(pane(0), first.clone()), |node, (i, b)| {
                    Node::Split {
                        divider: ulid(400 + id * 10 + i as u16),
                        axis: Axis::LeftRight,
                        ratio: Ratio::HALF,
                        first: Box::new(node),
                        second: Box::new(Node::leaf(pane(i + 1), b.clone())),
                    }
                });
        Window {
            id: ulid(200 + id),
            name: None,
            root,
            selected: pane(leaves.len() - 1),
            zoomed: false,
        }
    }

    fn view(layouts: Vec<(&str, Vec<Window>)>) -> WorkspaceView {
        WorkspaceView {
            sidebar_projects: Vec::new(),
            profile: None,
            ui_state: None,
            display: None,
            config: None,
            layouts: layouts
                .into_iter()
                .map(|(path, windows)| {
                    let mut l = WorktreeLayout::new(wt(path), LayoutRev(1));
                    l.active = windows.first().map(|w| w.id);
                    l.windows = windows;
                    (l.worktree.clone(), l)
                })
                .collect(),
            selection: None,
        }
    }

    fn model(rows: &[Row]) -> SidebarModel {
        SidebarModel::build_placed(rows)
    }

    /// A line as its kind and ID.
    #[derive(Debug, PartialEq)]
    enum L {
        A(u16),
        /// Detached.
        D(u16),
        W(Vec<u16>),
        S(u16),
    }

    fn ls(lines: &[Line]) -> Vec<L> {
        let n = |id: &dyn ToString, base: u16| -> u16 {
            let s = id.to_string();
            s[s.len() - 3..].parse::<u16>().unwrap() - base
        };
        lines
            .iter()
            .map(|l| match &l.kind {
                LineKind::Agent(a) if a.detached => L::D(n(&a.id, 0)),
                LineKind::Agent(a) => L::A(n(&a.id, 0)),
                LineKind::Window(w) => L::W(w.terminals.iter().map(|t| n(t, 500)).collect()),
                LineKind::Shell(s) => L::S(n(&s.id, 500)),
            })
            .collect()
    }

    #[test]
    fn a_side_chat_beside_its_parent_has_no_line() {
        let mut rows = project();
        let mut side_chat = session(2, "/a", SessionStatus::Working {});
        if let Row::Session(s) = &mut side_chat {
            s.role = chasm_protocol::SessionRole::SideChat { of: sid(1) };
        }
        rows.extend([session(1, "/a", SessionStatus::Idle {}), side_chat]);
        let m = model(&rows);
        let v = view(vec![("/a", vec![window(1, &[agent(1), agent(2)])])]);
        let f = FocusModel::build(&m, Some(&v), Presentation::default());
        assert_eq!(ls(&f.projects[0].cards[0].lines), [L::A(1)]);
    }

    #[test]
    fn lists_tabs_in_order_then_agents_in_no_tab() {
        let mut rows = project();
        rows.extend([
            session(1, "/a", SessionStatus::Idle {}),
            session(2, "/a", SessionStatus::Working {}),
            session(3, "/a/src", SessionStatus::Idle {}),
            // Created before 3: n counts down.
            session(4, "/a", SessionStatus::Idle {}),
            // Its cwd is in /b, its tab in /a.
            session(5, "/b", SessionStatus::Idle {}),
            terminal(1, "/a"),
            terminal(2, "/a"),
            terminal(3, "/a"),
            // Not placed yet.
            terminal(4, "/a"),
        ]);
        let m = model(&rows);
        let v = view(vec![(
            "/a",
            vec![
                window(1, &[agent(2), term(1), agent(1)]),
                window(2, &[term(2), term(3)]),
                window(3, &[agent(5)]),
            ],
        )]);
        let f = FocusModel::build(&m, Some(&v), Presentation::default());
        let cards = &f.projects[0].cards;
        assert_eq!(
            ls(&cards[0].lines),
            [
                L::A(2),
                L::A(1),
                L::W(vec![2, 3]),
                L::A(5),
                L::S(4),
                L::D(4),
                L::D(3)
            ]
        );
        // Nothing runs in /b.
        assert_eq!((cards.len(), f.projects[0].quiet), (1, 1));
        // A two-terminal tab is one line, and selects its selected pane.
        let LineKind::Window(w) = &cards[0].lines[2].kind else {
            panic!()
        };
        assert_eq!(w.target, tid(3));
        assert_eq!(w.name, "zsh");
        assert!(cards[0].lines[2].shows(Selection::Terminal(tid(2))));
        assert_eq!(cards[0].lines[2].selection(), Selection::Terminal(tid(3)));
        // Numbers follow the lines.
        let numbers: Vec<_> = f.lines().map(|l| l.shortcut).collect();
        assert_eq!(numbers, (1..=7).map(Some).collect::<Vec<_>>());
        // The terminals of the lines of terminals only: a tab's two and an
        // unplaced shell, not the one in an agent's tab.
        assert_eq!(f.projects[0].terminals(), 3);
    }

    #[test]
    fn places_what_no_listed_worktree_holds() {
        let mut rows = project();
        rows.extend([
            session(1, "/elsewhere", SessionStatus::Idle {}),
            terminal(1, "/gone"),
            Row::Session(SessionSummary {
                project: None,
                ..summary(2, "/x", SessionStatus::Idle {})
            }),
        ]);
        let m = model(&rows);
        let v = view(vec![("/gone", vec![window(1, &[agent(3)])])]);
        let f = FocusModel::build(&m, Some(&v), Presentation::default());
        let p = &f.projects[0];
        assert_eq!(p.former.len(), 1);
        assert_eq!(p.former[0].worktree, wt("/gone"));
        assert_eq!(ls(&p.former[0].lines), [L::A(3), L::S(1)]);
        assert_eq!(ls(&p.elsewhere), [L::D(1)]);
        assert_eq!(ls(&f.other), [L::D(2)]);
    }

    #[test]
    fn missing_checkouts_keep_only_their_own_last_seen_branch() {
        let before = model(&project());
        let v = view(vec![("/b", vec![window(1, &[agent(1)])])]);
        let mut rows = project();
        rows.pop();
        rows.push(Row::Session(SessionSummary {
            project: None,
            profile: "work".into(),
            ..summary(1, "/b", SessionStatus::Idle {})
        }));
        let Row::Project(p) = &mut rows[0] else {
            unreachable!()
        };
        p.former.push(chasm_protocol::FormerCheckout {
            path: "/b".into(),
            branch: Some("feat".into()),
            removed: false,
            available: false,
            can_recreate: true,
            snapshot: None,
            sessions: vec![sid(1)],
        });
        rows.push(Row::Session(SessionSummary {
            project: None,
            profile: "work".into(),
            ..summary(2, "/b", SessionStatus::Idle {})
        }));
        let again = model(&rows);
        let detached = FocusModel::build(&again, None, Presentation::default());
        assert_eq!(ls(&detached.projects[0].former[0].lines), [L::A(1)]);
        assert!(again.other.iter().any(|a| a.id == sid(2)));
        let f = FocusModel::build(&again, Some(&v), Presentation::default());
        let card = &f.projects[0].former[0];
        assert_eq!(card.branch.as_deref(), Some("feat"));
        assert!(card.removed.is_none());
        let hidden = again.scoped("home");
        assert!(
            FocusModel::build(&hidden, Some(&v), Presentation::default())
                .projects
                .is_empty()
        );
        let restored = before;
        assert!(
            FocusModel::build(&restored, Some(&v), Presentation::default()).projects[0]
                .former
                .is_empty()
        );
    }

    fn snooze(n: u16, cwd: &str, since_ms: i64) -> Row {
        Row::Session(SessionSummary {
            disposition: Some(Disposition::Snoozed {
                until: SnoozeUntil::UntilNeeded {},
                since_ms,
            }),
            ..summary(n, cwd, SessionStatus::Idle {})
        })
    }

    fn card<'f, 'a>(f: &'f FocusModel<'a>, path: &str) -> &'f Card<'a> {
        f.projects[0]
            .cards
            .iter()
            .find(|c| c.worktree.path == path)
            .unwrap()
    }

    /// The paths of a project's cards, in order.
    fn paths(p: &FocusProject) -> Vec<String> {
        p.cards.iter().map(|c| c.worktree.path.clone()).collect()
    }

    #[test]
    fn processes_chasm_didn_t_start_list_their_worktree_and_removed_ones() {
        let rows = project();
        let m = model(&rows);
        let gone = chasm_protocol::GoneWorktree {
            worktree: wt("/old"),
            branch: Some("old".into()),
        };
        // Nothing live: the project isn't listed.
        let f = FocusModel::build(&m, None, Presentation::default());
        assert!(f.projects.is_empty());
        let strays = [wt("/b")];
        let removed = [gone.clone()];
        let shown = Presentation {
            strays: &strays,
            removed: &removed,
            ..Presentation::default()
        };
        let f = FocusModel::build(&m, None, shown);
        let p = &f.projects[0];
        // /b isn't quiet, its strays at its end.
        assert_eq!((paths(p), p.quiet), (vec!["/a".into(), "/b".into()], 0));
        assert!(p.cards[1].strays && !p.cards[1].quiet());
        assert_eq!(p.former[0].removed.as_ref(), Some(&gone));
        let keys: Vec<_> = crate::sidebar::items(&f)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert!(keys.contains(&crate::sidebar::ItemKey::Former(wt("/old"))));
    }

    /// The first project of `rows` as listed with `shown`: its cards'
    /// paths, how many quiet worktrees it has, and whether they all show.
    fn quiets(rows: &[Row], v: &WorkspaceView, shown: Presentation) -> (Vec<String>, usize, bool) {
        let m = model(rows);
        let p = FocusModel::build(&m, Some(v), shown).projects.remove(0);
        (paths(&p), p.quiet, p.quiet_open)
    }

    fn quiet_open() -> Folds {
        let mut folds = Folds::default();
        folds.toggle_quiet(&ProjectId("p".into()));
        folds
    }

    #[test]
    fn quiet_worktrees_show_only_in_view_or_with_their_fold_open() {
        let mut rows = project();
        rows.extend(["c", "d", "e"].map(|b| worktree(&format!("/{b}"), Some(b), false)));
        rows.push(session(1, "/c", SessionStatus::Idle {}));
        let v = view(vec![]);
        let folds = Folds::default();
        let shown = Presentation {
            folds: Some(&folds),
            ..Presentation::default()
        };
        // The main worktree has nothing open either, and keeps its row.
        let (cards, quiet, open) = quiets(&rows, &v, shown);
        assert_eq!(cards, ["/a", "/c"]);
        assert_eq!((quiet, open), (3, false));
        // The one in view shows until left, and still counts.
        let d = wt("/d");
        let in_view = Presentation {
            selected: Some(&d),
            ..shown
        };
        let (cards, quiet, _) = quiets(&rows, &v, in_view);
        assert_eq!(cards, ["/a", "/c", "/d"]);
        assert_eq!(quiet, 3);
        // One being set up, merged or removed isn't quiet.
        let busy = [wt("/e")];
        let working = Presentation {
            busy: &busy,
            ..shown
        };
        let (cards, quiet, _) = quiets(&rows, &v, working);
        assert_eq!(cards, ["/a", "/c", "/e"]);
        assert_eq!(quiet, 2);
        // Open, all of them show, after the rest.
        let folds = quiet_open();
        let shown = Presentation {
            folds: Some(&folds),
            ..Presentation::default()
        };
        let (cards, quiet, open) = quiets(&rows, &v, shown);
        assert_eq!(cards[..2], ["/a", "/c"]);
        assert_eq!((cards.len(), quiet, open), (5, 3, true));
        // An agent started in one takes it out for good.
        rows.push(session(2, "/d", SessionStatus::Idle {}));
        let folds = Folds::default();
        let shown = Presentation {
            folds: Some(&folds),
            ..Presentation::default()
        };
        assert_eq!(quiets(&rows, &v, shown).0, ["/a", "/c", "/d"]);
    }

    #[test]
    fn a_worktree_with_tabs_of_snoozed_agents_alone_is_quiet() {
        let quiet = |disposed: Row, leaves: &[Binding]| {
            let mut rows = project();
            rows.extend([session(1, "/a", SessionStatus::Idle {}), disposed]);
            if leaves.contains(&term(1)) {
                rows.push(terminal(1, "/b"));
            }
            let v = view(vec![("/b", vec![window(1, leaves)])]);
            quiets(&rows, &v, Presentation::default()).1 == 1
        };
        assert!(quiet(snooze(2, "/b", 1), &[agent(2)]));
        // A terminal beside it is still open.
        assert!(!quiet(snooze(2, "/b", 1), &[agent(2), term(1)]));
        // So is an agent only idle or stopped.
        assert!(!quiet(
            session(2, "/b", SessionStatus::Idle {}),
            &[agent(2)]
        ));
        let stopped = Row::Session(stopped(2));
        assert!(!quiet(stopped, &[agent(2)]));
    }

    #[test]
    fn the_fold_line_comes_after_the_rest_and_over_the_quiet_worktrees() {
        use crate::sidebar::{ItemKey, items};
        let mut rows = project();
        rows.extend(["c", "d"].map(|b| worktree(&format!("/{b}"), Some(b), false)));
        rows.push(session(1, "/c", SessionStatus::Idle {}));
        let m = model(&rows);
        let removed = [chasm_protocol::GoneWorktree {
            worktree: wt("/old"),
            branch: None,
        }];
        let keys = |folds: &Folds| -> Vec<ItemKey> {
            let shown = Presentation {
                folds: Some(folds),
                removed: &removed,
                ..Presentation::default()
            };
            let f = FocusModel::build(&m, None, shown);
            items(&f).into_iter().map(|(k, _)| k).skip(1).collect()
        };
        let mut listed = vec![
            ItemKey::Card(wt("/a")),
            ItemKey::Card(wt("/c")),
            ItemKey::Former(wt("/old")),
            ItemKey::Quiet(ProjectId("p".into())),
        ];
        assert_eq!(keys(&Folds::default()), listed);
        listed.extend(["/d", "/b"].map(|p| ItemKey::Card(wt(p))));
        assert_eq!(keys(&quiet_open()), listed);
        // Without a quiet one there is no line.
        let rows = [project(), vec![session(1, "/b", SessionStatus::Idle {})]].concat();
        let m = model(&rows);
        let f = FocusModel::build(&m, None, Presentation::default());
        assert!(
            !items(&f)
                .iter()
                .any(|(k, _)| matches!(k, ItemKey::Quiet(_)))
        );
    }

    fn zeta() -> Vec<Row> {
        vec![
            Row::Project(ProjectRow {
                former: Vec::new(),
                worktrees_unread: false,
                muted: false,
                env_hint_hidden: false,
                images_unread: false,
                profile: None,
                id: ProjectId("q".into()),
                name: "zeta".into(),
                renamed: None,
                root: "/z".into(),
                common_git_dir: Some("/z/.git".into()),
                kind: Default::default(),
                last_harness: None,
                icon: None,
                images: Vec::new(),
                github: None,
            }),
            Row::Worktree(WorktreeRow {
                project: ProjectId("q".into()),
                path: "/z".into(),
                branch: Some("main".into()),
                head: None,
                main: true,
                base: None,
                locked: false,
                prunable: false,
                diff: None,
                uncommitted: None,
                commits: 0,
                committed_ms: None,
                created_ms: None,
                pr: None,
                issue: None,
                upstream: None,
            }),
        ]
    }

    fn in_zeta(row: Row) -> Row {
        match row {
            Row::Session(s) => Row::Session(SessionSummary {
                project: Some(ProjectId("q".into())),
                ..s
            }),
            Row::Terminal(t) => Row::Terminal(TerminalRow {
                worktree: WorktreeRef {
                    project: ProjectId("q".into()),
                    path: t.worktree.path,
                },
                ..t
            }),
            r => r,
        }
    }

    fn names<'a>(f: &'a FocusModel) -> Vec<&'a str> {
        f.projects.iter().map(|p| p.group.name.as_str()).collect()
    }

    #[test]
    fn lists_only_projects_with_live_work() {
        let base: Vec<Row> = project().into_iter().chain(zeta()).collect();
        let build = |extra: &[Row], v: Option<&WorkspaceView>| -> Vec<String> {
            let rows: Vec<Row> = base.iter().cloned().chain(extra.iter().cloned()).collect();
            let m = model(&rows);
            let f = FocusModel::build(&m, v, Presentation::default());
            names(&f).into_iter().map(str::to_owned).collect()
        };
        // Registered but with nothing live: neither is listed.
        assert!(build(&[], None).is_empty());
        // An agent, working or idle, shows its project.
        assert_eq!(
            build(&[session(1, "/a", SessionStatus::Working {})], None),
            ["acme"]
        );
        // So does a shell, and a tab of terminals.
        assert_eq!(build(&[in_zeta(terminal(1, "/z"))], None), ["zeta"]);
        let tabbed = view(vec![("/b", vec![window(1, &[term(1)])])]);
        assert_eq!(build(&[], Some(&tabbed)), ["acme"]);
        // A finished agent the user hasn't archived keeps it, even ended.
        let ended = Row::Session(SessionSummary {
            effective_attention: done(5),
            ..summary(2, "/a", crate::sidebar::model::ended_status())
        });
        assert_eq!(build(&[ended], None), ["acme"]);
        // Archived and snoozed agents don't, even in a tab.
        let set_aside = [archive(3, SessionStatus::Idle {}, 10), snooze(4, "/b", 20)];
        let tabs = view(vec![
            ("/a", vec![window(1, &[agent(3)])]),
            ("/b", vec![window(2, &[agent(4)])]),
        ]);
        assert!(build(&set_aside, Some(&tabs)).is_empty());
        assert!(build(&set_aside, None).is_empty());
        // An agent without a process does, as it isn't set aside.
        assert_eq!(
            build(
                &[session(5, "/a", crate::sidebar::model::ended_status())],
                None
            ),
            ["acme"]
        );
    }

    #[test]
    fn a_kept_project_without_live_work_lists_its_main_worktree() {
        let rows = project();
        let m = model(&rows);
        let order = [ProjectId("p".into())];
        let shown = |folds: Option<&Folds>, order: &[ProjectId]| {
            let f = FocusModel::build(
                &m,
                None,
                Presentation {
                    folds,
                    order,
                    ..Default::default()
                },
            );
            (f.projects.first()).map(|p| {
                let paths: Vec<_> = p.cards.iter().map(|c| c.worktree.path.clone()).collect();
                (p.empty, p.bare(), p.folded, paths, p.quiet)
            })
        };
        let listed = |folded| Some((true, false, folded, vec!["/a".to_owned()], 1));
        assert_eq!(shown(None, &order), listed(false));
        let focus = Folds {
            focused: true,
            ..Default::default()
        };
        assert_eq!(shown(Some(&focus), &order), listed(false));
        // Folded, it keeps them to unfold to.
        let mut folds = Folds::default();
        folds.folded.insert(ProjectId("p".into()));
        assert_eq!(shown(Some(&folds), &order), listed(true));
        // Not kept, it has nothing to list it by.
        assert_eq!(shown(None, &[]), None);
    }

    /// What a test of [`FocusProject::inactive`] has besides rows.
    #[derive(Default)]
    struct Around {
        windows: Vec<Window>,
        strays: Vec<WorktreeRef>,
        ops: HashMap<WorktreeRef, WorktreeOp>,
        ports: Ports,
        mark: Mark,
    }

    /// Whether the project, kept and of `rows`, is inactive, which folding
    /// it doesn't change.
    fn inactive(rows: Vec<Row>, around: Around) -> bool {
        let m = model(&[project(), rows].concat());
        let v = view(vec![("/a", around.windows)]);
        let mut folded = Folds::default();
        folded.folded.insert(ProjectId("p".into()));
        let [open, folded] = [None, Some(&folded)].map(|folds| {
            let shown = Presentation {
                folds,
                order: &[ProjectId("p".into())],
                strays: &around.strays,
                ..Default::default()
            };
            FocusModel::build(&m, Some(&v), shown).projects[0].inactive(
                &around.ops,
                &around.ports,
                &|_| around.mark,
            )
        });
        assert_eq!(open, folded);
        open
    }

    fn stopped(n: u16) -> SessionSummary {
        summary(n, "/a", crate::sidebar::model::ended_status())
    }

    #[test]
    fn a_project_is_inactive_while_its_agents_are_all_stopped() {
        let with = |rows| inactive(rows, Around::default());
        let one = || Row::Session(stopped(1));
        assert!(with(vec![]));
        assert!(with(vec![one()]));
        assert!(with(vec![one(), Row::Session(stopped(2))]));

        // Beside any other agent it is active.
        let ended = |status, starting| SessionStatus::Ended {
            outcome: chasm_model::RunOutcome::Exited {
                status: Some(status),
                signal: None,
            },
            at_ms: 0,
            stopped: false,
            rebooted: false,
            starting,
            lost: false,
        };
        for status in [
            SessionStatus::New {},
            SessionStatus::Idle {},
            SessionStatus::Working {},
            SessionStatus::Blocked {},
            SessionStatus::Failed {
                message: "error".into(),
            },
            ended(0, true),
            ended(1, false),
        ] {
            let other = session(2, "/b", status.clone());
            assert!(!with(vec![one(), other]), "{status:?}");
        }
        for effective_attention in [
            done(1),
            approval(1),
            cause(AttentionReason::Question {}, 1),
            cause(AttentionReason::RunLost { interrupt: None }, 1),
        ] {
            let agent = SessionSummary {
                effective_attention,
                ..stopped(1)
            };
            assert!(!with(vec![Row::Session(agent.clone())]), "{agent:?}");
        }
        let failed = SessionSummary {
            last_turn_failed: true,
            ..stopped(1)
        };
        assert!(!with(vec![Row::Session(failed)]));
    }

    #[test]
    fn groups_snoozed_sessions_apart() {
        let mut rows = project();
        rows.extend([
            session(1, "/a", SessionStatus::Idle {}),
            snooze(2, "/a", 30),
            snooze(3, "/a", 10),
            // In no tab, ended, and with nothing else to keep it.
            Row::Session(SessionSummary {
                status: crate::sidebar::model::ended_status(),
                ..match snooze(4, "/b", 20) {
                    Row::Session(s) => s,
                    _ => unreachable!(),
                }
            }),
            terminal(1, "/a"),
        ]);
        let m = model(&rows);
        let v = view(vec![(
            "/a",
            vec![
                window(1, &[agent(1), agent(2)]),
                // Its agent snoozed, its terminal has no line of its own.
                window(2, &[agent(3), term(1)]),
            ],
        )]);
        let f = FocusModel::build(&m, Some(&v), Presentation::default());
        let cards = &f.projects[0].cards;
        assert_eq!(ls(&cards[0].lines), [L::A(1)]);
        // Nothing runs in /b.
        assert_eq!((cards.len(), f.projects[0].quiet), (1, 1));
        let snoozed: Vec<_> = f.snoozed.iter().map(|a| a.id).collect();
        assert_eq!(snoozed, [sid(3), sid(4), sid(2)]);
        assert_eq!(f.projects[0].agents().len(), 1);
        // Line navigation passes the snoozed sessions while they show,
        // after the lines; they have no numbers.
        let stops = |f: &FocusModel| f.stops().map(|s| s.selection()).collect::<Vec<_>>();
        assert_eq!(stops(&f), [Selection::Agent(sid(1))]);
        let folds = Folds {
            snoozed_open: true,
            ..Folds::default()
        };
        let shown = Presentation {
            folds: Some(&folds),
            ..Presentation::default()
        };
        let f = FocusModel::build(&m, Some(&v), shown);
        let agents = [1, 3, 4, 2].map(|n| Selection::Agent(sid(n)));
        assert_eq!(stops(&f), agents);
        assert!(f.stops().nth(1).unwrap().shows(agents[1]));
        assert_eq!(f.numbered(2), None);
    }

    fn archive(n: u16, status: SessionStatus, since_ms: i64) -> Row {
        Row::Session(SessionSummary {
            disposition: Some(Disposition::Archived { since_ms }),
            draft_preview: Some("kept".into()),
            ..summary(n, "/a", status)
        })
    }

    #[test]
    fn keeps_archived_sessions_apart_until_restored() {
        let mut rows = project();
        rows.extend([
            session(1, "/a", SessionStatus::Idle {}),
            // Still in its pane while the Workspace catches up, its run
            // stopping.
            archive(2, SessionStatus::Idle {}, 10),
            // Ended, with a draft that would otherwise keep a line.
            archive(3, crate::sidebar::model::ended_status(), 20),
            terminal(1, "/a"),
        ]);
        let m = model(&rows);
        let v = view(vec![(
            "/a",
            vec![
                window(1, &[agent(1)]),
                // Until chasmd's removal of its pane shows, the archived
                // agent's tab has no line.
                window(2, &[agent(2), term(1)]),
            ],
        )]);
        let f = FocusModel::build(&m, Some(&v), Presentation::default());
        assert_eq!(ls(&card(&f, "/a").lines), [L::A(1)]);
        let archived: Vec<_> = f.archived.recent(usize::MAX).iter().map(|a| a.id).collect();
        assert_eq!(archived, [sid(3), sid(2)]);
        assert!(f.snoozed.is_empty());

        // Restored, an ended session with its draft is back, in no pane.
        let mut rows = project();
        rows.push(Row::Session(SessionSummary {
            draft_preview: Some("kept".into()),
            ..summary(3, "/a", crate::sidebar::model::ended_status())
        }));
        let m = model(&rows);
        let v = view(vec![]);
        let f = FocusModel::build(&m, Some(&v), Presentation::default());
        assert_eq!(ls(&card(&f, "/a").lines), [L::D(3)]);
        assert!(f.archived.is_empty());
    }

    #[test]
    fn folds_keep_cards_and_attention_but_not_numbers() {
        let mut rows: Vec<Row> = project();
        rows.extend(zeta());
        rows.extend([
            session(1, "/a", SessionStatus::Idle {}),
            session(2, "/b", SessionStatus::Blocked {}),
            // Became live after acme, so listed after it.
            in_zeta(Row::Session(SessionSummary {
                created_ms: 200,
                ..summary(3, "/z", SessionStatus::Idle {})
            })),
        ]);
        let with_attention = |rows: &[Row], e: Option<EffectiveAttention>| -> Vec<Row> {
            rows.iter()
                .cloned()
                .map(|r| match r {
                    Row::Session(s) if s.id == sid(2) => Row::Session(SessionSummary {
                        effective_attention: e.clone(),
                        ..s
                    }),
                    r => r,
                })
                .collect()
        };
        let mut folds = Folds::default();
        folds.toggle_fold(&ProjectId("p".into()));
        let shown = Presentation {
            folds: Some(&folds),
            selected: None,
            ..Presentation::default()
        };
        let m = model(&with_attention(&rows, approval(5)));
        let f = FocusModel::build(&m, None, shown);
        let p = &f.projects[0];
        assert!(p.folded && !f.projects[1].folded);
        let agents: Vec<_> = p.agents().iter().map(|a| a.id).collect();
        assert_eq!(agents, [sid(1), sid(2)]);
        assert_eq!(p.attention.needs_you, 1);
        let waiting: Vec<_> = p.waiting().iter().map(|a| a.id).collect();
        assert_eq!(waiting, [sid(2)]);
        // The folded project's lines go without numbers.
        let numbers: Vec<_> = f.lines().map(|l| l.shortcut).collect();
        assert_eq!(numbers, [None, None, Some(1)]);
        // Attention moves no line and no number.
        let m2 = model(&with_attention(&rows, None));
        let unfolded = FocusModel::build(&m, None, Presentation::default());
        let calm = FocusModel::build(&m2, None, Presentation::default());
        let order = |f: &FocusModel| -> Vec<(Vec<L>, Vec<Option<usize>>)> {
            f.projects
                .iter()
                .flat_map(|p| &p.cards)
                .map(|c| (ls(&c.lines), c.lines.iter().map(|l| l.shortcut).collect()))
                .collect()
        };
        assert_eq!(order(&unfolded), order(&calm));
        assert_eq!(calm.projects[0].attention.needs_you, 0);
        assert!(calm.projects[0].waiting().is_empty());
    }

    /// A third project, "omega" at /o, with its main worktree.
    fn omega() -> Vec<Row> {
        match zeta().as_slice() {
            [Row::Project(p), Row::Worktree(w)] => vec![
                Row::Project(ProjectRow {
                    former: Vec::new(),
                    worktrees_unread: false,
                    muted: false,
                    env_hint_hidden: false,
                    images_unread: false,
                    id: ProjectId("r".into()),
                    name: "omega".into(),
                    root: "/o".into(),
                    common_git_dir: Some("/o/.git".into()),
                    kind: Default::default(),
                    ..p.clone()
                }),
                Row::Worktree(WorktreeRow {
                    project: ProjectId("r".into()),
                    path: "/o".into(),
                    ..w.clone()
                }),
            ],
            _ => unreachable!(),
        }
    }

    fn in_omega(row: Row) -> Row {
        match in_zeta(row) {
            Row::Session(s) => Row::Session(SessionSummary {
                project: Some(ProjectId("r".into())),
                ..s
            }),
            r => r,
        }
    }

    fn waiting(n: u16, cwd: &str, ms: i64) -> Row {
        Row::Session(SessionSummary {
            effective_attention: approval(ms),
            ..summary(n, cwd, SessionStatus::Blocked {})
        })
    }

    /// acme with three lines and a snoozed agent; zeta with two agents
    /// waiting, one finished and one snoozed; omega with one waiting;
    /// and two lines outside every project, one waiting.
    fn three_projects() -> Vec<Row> {
        let mut rows: Vec<Row> = project().into_iter().chain(zeta()).chain(omega()).collect();
        rows.extend([
            session(1, "/a", SessionStatus::Idle {}),
            waiting(2, "/a", 5),
            session(3, "/b", SessionStatus::Working {}),
            snooze(4, "/a", 10),
            in_zeta(waiting(11, "/z", 40)),
            in_zeta(waiting(12, "/z", 20)),
            in_zeta(Row::Session(SessionSummary {
                effective_attention: done(30),
                ..summary(13, "/z", SessionStatus::Idle {})
            })),
            in_zeta(snooze(14, "/z", 5)),
            in_omega(waiting(21, "/o", 50)),
            Row::Session(SessionSummary {
                project: None,
                ..summary(30, "/x", SessionStatus::Idle {})
            }),
            match waiting(31, "/x", 60) {
                Row::Session(s) => Row::Session(SessionSummary { project: None, ..s }),
                r => r,
            },
        ]);
        rows
    }

    #[test]
    fn the_attention_total_counts_the_whole_profile_but_snoozed_agents() {
        let mut rows = three_projects();
        // A snoozed agent that would need the user counts for nothing.
        for row in &mut rows {
            if let Row::Session(s) = row
                && s.id == sid(14)
            {
                s.effective_attention = approval(1);
            }
        }
        let m = model(&rows);
        let mut folds = Folds::default();
        folds.toggle_fold(&ProjectId("p".into()));
        let in_zeta = WorktreeRef {
            project: ProjectId("q".into()),
            path: "/z".into(),
        };
        let total = |folds: &Folds| {
            let shown = Presentation {
                folds: Some(folds),
                selected: Some(&in_zeta),
                ..Presentation::default()
            };
            let a = FocusModel::build(&m, None, shown).attention;
            (a.needs_you, a.unread)
        };
        // Acme folded, and the agents outside every project.
        assert_eq!(total(&folds), (5, 1));
        // Focused on zeta, the other projects still count.
        folds.focused = true;
        assert_eq!(total(&folds), (5, 1));
        // Nothing waits: the sidebar draws no line.
        let calm: Vec<Row> = (rows.into_iter())
            .map(|r| match r {
                Row::Session(s) => Row::Session(SessionSummary {
                    effective_attention: None,
                    ..s
                }),
                r => r,
            })
            .collect();
        let m = model(&calm);
        assert_eq!(
            FocusModel::build(&m, None, Presentation::default()).attention,
            Summary::default()
        );
    }

    fn numbers(f: &FocusModel) -> Vec<Option<usize>> {
        f.shown().map(|l| l.shortcut).collect()
    }

    #[test]
    fn focus_lists_only_the_project_in_view_and_follows_it() {
        let rows = three_projects();
        let m = model(&rows);
        let mut folds = Folds::default();
        // Folded, as the user left it: focus opens it without unfolding it.
        folds.toggle_fold(&ProjectId("q".into()));
        let build = |folds: &Folds, selected: Option<&WorktreeRef>| {
            let shown = Presentation {
                folds: Some(folds),
                selected,
                ..Presentation::default()
            };
            let f = FocusModel::build(&m, None, shown);
            let names: Vec<String> = names(&f).into_iter().map(str::to_owned).collect();
            (f.focused, names, f.projects.iter().any(|p| p.folded))
        };
        let in_acme = wt("/b");
        let in_zeta = WorktreeRef {
            project: ProjectId("q".into()),
            path: "/z".into(),
        };
        // Off, every live project is listed.
        let all = build(&folds, Some(&in_acme));
        assert_eq!((all.0, all.1.len()), (false, 3));
        folds.focused = true;
        assert_eq!(
            build(&folds, Some(&in_acme)),
            (true, vec!["acme".into()], false)
        );
        // Going to zeta takes the focus along, open though it is folded.
        assert_eq!(
            build(&folds, Some(&in_zeta)),
            (true, vec!["zeta".into()], false)
        );
        assert!(folds.folded.contains(&ProjectId("q".into())));
        // With no listed project in view, every project is listed.
        assert_eq!(build(&folds, None).1.len(), 3);
        let quiet = WorktreeRef {
            project: ProjectId("gone".into()),
            path: "/g".into(),
        };
        assert!(!build(&folds, Some(&quiet)).0);
    }

    #[test]
    fn focus_keeps_what_waits_elsewhere_by_project() {
        let rows = three_projects();
        let m = model(&rows);
        let folds = Folds {
            focused: true,
            ..Folds::default()
        };
        let selected = wt("/a");
        let shown = Presentation {
            folds: Some(&folds),
            selected: Some(&selected),
            ..Presentation::default()
        };
        let f = FocusModel::build(&m, None, shown);
        // Not acme's own, nor zeta's finished or snoozed ones; the most
        // pressing first in each, the projects in list order (omega's
        // agent is the oldest), then those outside every project.
        let groups: Vec<(&str, Vec<SessionId>)> = (f.waiting_elsewhere.iter())
            .map(|w| {
                let ids = w.agents.iter().map(|a| a.id).collect();
                (w.name, ids)
            })
            .collect();
        assert_eq!(
            groups,
            [
                ("omega", vec![sid(21)]),
                ("zeta", vec![sid(12), sid(11)]),
                ("Other", vec![sid(31)])
            ]
        );
        // Unfocused, nothing is kept apart.
        let f = FocusModel::build(&m, None, Presentation::default());
        assert!(f.waiting_elsewhere.is_empty());
    }

    /// A coordinator in the main checkout that started an audit lead and
    /// an overnight review, each in a linked worktree, and the lead's
    /// three workers in linked worktrees of their own.
    fn audit() -> Vec<Row> {
        let mut rows = project();
        rows.truncate(2);
        rows.extend([
            worktree("/lead", Some("refactor-cleanup-audit"), false),
            worktree("/w1", Some("cleanup-audit-daemon"), false),
            worktree("/w2", Some("cleanup-audit-shared"), false),
            worktree("/w3", Some("cleanup-audit-ui"), false),
            worktree("/night", Some("overnight-review"), false),
            session(1, "/a", SessionStatus::Idle {}),
            child(2, "/lead", 1),
            child(3, "/w1", 2),
            child(4, "/w2", 2),
            child(5, "/w3", 2),
            child(6, "/night", 1),
        ]);
        rows
    }

    fn child(n: u16, cwd: &str, parent: u16) -> Row {
        Row::Session(SessionSummary {
            parent: Some(sid(parent)),
            ..summary(n, cwd, SessionStatus::Idle {})
        })
    }

    /// The sessions of the lines shown, in order.
    fn shown_ids(f: &FocusModel) -> Vec<SessionId> {
        f.shown().filter_map(|l| l.agent().map(|a| a.id)).collect()
    }

    /// The worktrees of the workers under the card at `path`.
    fn worker_paths(f: &FocusModel, path: &str) -> Vec<String> {
        (f.projects[0].cards.iter())
            .filter(|c| c.worktree.path == path)
            .flat_map(|c| &c.workers)
            .flat_map(|w| &w.rows)
            .map(|r| r.worktree.path.clone())
            .collect()
    }

    #[test]
    fn a_worktree_made_for_a_worker_shows_once_it_can_go_under_its_lead() {
        let made = |lead, state| {
            let mut rows = audit();
            rows.push(worktree("/w4", Some("cleanup-audit-docs"), false));
            rows.push(Row::WorktreeOp(Box::new(WorktreeOpRow {
                lead: Some(sid(lead)),
                ..setup_row(ulid(900), "/w4", state)
            })));
            rows
        };
        let shows = |rows: &[Row]| {
            let m = model(rows);
            let busy: Vec<_> = m.setups.iter().map(WorktreeOpRow::worktree).collect();
            let f = FocusModel::build(
                &m,
                None,
                Presentation {
                    busy: &busy,
                    ..Presentation::default()
                },
            );
            let own = paths(&f.projects[0]).iter().any(|p| p == "/w4");
            (own, worker_paths(&f, "/lead").contains(&"/w4".to_owned()))
        };
        let running = || WorktreeOpState::Running {};
        assert_eq!(shows(&made(2, running())), (false, false));
        let mut rows = made(2, running());
        rows.push(child(7, "/w4", 2));
        assert_eq!(shows(&rows), (false, true));
        // One that stopped short waits for the user, and one whose agent
        // won't go under its starter keeps a card of its own.
        let stopped = WorktreeOpState::Interrupted {};
        assert_eq!(shows(&made(2, stopped)), (true, false));
        assert_eq!(shows(&made(1, running())), (true, false));
        assert_eq!(shows(&made(3, running())), (true, false));
    }

    #[test]
    fn a_worker_archived_as_its_worktree_goes_leaves_no_card_of_its_own() {
        let ended = |parent| {
            let mut rows = audit();
            rows.push(worktree("/w4", Some("cleanup-audit-docs"), false));
            rows.push(Row::Session(SessionSummary {
                parent: Some(sid(parent)),
                disposition: Some(Disposition::Archived { since_ms: 9_000 }),
                ..summary(7, "/w4", SessionStatus::Idle {})
            }));
            rows
        };
        let shows = |rows: &[Row], ending: bool| {
            let m = model(rows);
            let busy = [WorktreeRef {
                project: m.projects[0].id.clone(),
                path: "/w4".into(),
            }];
            let shown = Presentation {
                busy: &busy,
                ending: if ending { &busy } else { &[] },
                ..Presentation::default()
            };
            let f = FocusModel::build(&m, None, shown);
            paths(&f.projects[0]).iter().any(|p| p == "/w4")
        };
        assert!(!shows(&ended(2), true));
        // A merge or removal that failed has something to tell, and one that
        // was no worker has its card until it is gone.
        assert!(shows(&ended(2), false));
        assert!(shows(&ended(1), true));
    }

    #[test]
    fn a_leads_workers_go_under_it_and_its_starters_peers_stay() {
        let m = model(&audit());
        let f = FocusModel::build(&m, None, Presentation::default());
        let p = &f.projects[0];
        // The coordinator's agents keep cards of their own beside it.
        assert_eq!(paths(p), ["/a", "/night", "/lead"]);
        assert_eq!(worker_paths(&f, "/lead"), ["/w1", "/w2", "/w3"]);
        assert!(card(&f, "/a").workers.is_empty());
        assert!(card(&f, "/night").workers.is_empty());
        let [workers] = &card(&f, "/lead").workers[..] else {
            panic!("one lead")
        };
        assert_eq!((workers.lead, workers.at), (sid(2), 0));
        let tails: Vec<&str> = (workers.rows.iter())
            .map(|r| &r.group.label[r.tail..])
            .collect();
        assert_eq!(tails, ["daemon", "shared", "ui"]);
        // Numbers and navigation follow the rows on screen.
        assert_eq!(
            shown_ids(&f),
            [sid(1), sid(6), sid(2), sid(3), sid(4), sid(5)]
        );
        assert_eq!(numbers(&f), (1..=6).map(Some).collect::<Vec<_>>());
        assert_eq!(f.numbered(4), Some(Selection::Agent(sid(3))));
        assert_eq!(p.agents().len(), 6);
    }

    #[test]
    fn folded_workers_keep_their_count_and_attention_but_not_numbers() {
        let rows: Vec<Row> = audit()
            .into_iter()
            .map(|r| match r {
                Row::Session(s) if s.id == sid(4) => Row::Session(SessionSummary {
                    effective_attention: approval(5),
                    ..s
                }),
                r => r,
            })
            .collect();
        let m = model(&rows);
        let mut folds = Folds::default();
        folds.toggle_workers(sid(2));
        let selected = wt("/w2");
        let shown = Presentation {
            folds: Some(&folds),
            selected: Some(&selected),
            ..Presentation::default()
        };
        let f = FocusModel::build(&m, None, shown);
        let workers = &card(&f, "/lead").workers[0];
        assert!(workers.folded);
        assert!(workers.holds(Some(&selected), None));
        assert!(!workers.holds(Some(&wt("/a")), None));
        // A selection shown outside its worktree, as a loose one is.
        assert!(workers.holds(None, Some(Selection::Agent(sid(5)))));
        assert_eq!(f.folded_lead_of(Selection::Agent(sid(4))), Some(sid(2)));
        assert_eq!(f.folded_lead_of(Selection::Agent(sid(2))), None);
        assert!(
            f.shown_agents()
                .all(|a| ![sid(3), sid(4), sid(5)].contains(&a.id))
        );
        let waiting: Vec<_> = workers.waiting().iter().map(|a| a.id).collect();
        assert_eq!(waiting, [sid(4)]);
        assert_eq!(shown_ids(&f), [sid(1), sid(6), sid(2)]);
        assert_eq!(numbers(&f), [Some(1), Some(2), Some(3)]);
        assert_eq!(f.lines().count(), 6);
        let p = &f.projects[0];
        assert_eq!(p.attention.needs_you, 1);
        assert_eq!(p.attention.lead, Some(sid(4)));
        assert_eq!(p.agents().len(), 6);
    }

    #[test]
    fn workers_without_a_listed_lead_or_a_worktree_of_their_own_keep_cards() {
        let flat = |rows: &[Row], strays: &[WorktreeRef]| -> Vec<String> {
            let m = model(rows);
            let shown = Presentation {
                strays,
                ..Presentation::default()
            };
            let f = FocusModel::build(&m, None, shown);
            let workers = worker_paths(&f, "/lead");
            let mut cards = paths(&f.projects[0]);
            cards.retain(|p| p.starts_with("/w"));
            assert_eq!(cards.len() + workers.len(), 3, "{cards:?} {workers:?}");
            cards
        };
        assert!(flat(&audit(), &[]).is_empty());
        // A worktree shared with a shell, or with a process Chasm didn't
        // start, keeps its card.
        let mut rows = audit();
        rows.push(terminal(1, "/w1"));
        assert_eq!(flat(&rows, &[]), ["/w1"]);
        assert_eq!(flat(&audit(), &[wt("/w2")]), ["/w2"]);
        // So does each when the lead's line isn't listed: snoozed,
        // archived or unknown.
        let without_lead = |lead: Option<Row>| {
            let mut rows = audit();
            rows.retain(|r| !matches!(r, Row::Session(s) if s.id == sid(2)));
            rows.extend(lead);
            rows
        };
        let all = ["/w1", "/w2", "/w3"];
        assert_eq!(flat(&without_lead(Some(snooze(2, "/lead", 1))), &[]), all);
        let archived = Row::Session(SessionSummary {
            disposition: Some(Disposition::Archived { since_ms: 1 }),
            ..summary(2, "/lead", SessionStatus::Idle {})
        });
        assert_eq!(flat(&without_lead(Some(archived)), &[]), all);
        assert_eq!(flat(&without_lead(None), &[]), all);
        // A lead's card may run a process Chasm didn't start.
        assert!(flat(&audit(), &[wt("/lead")]).is_empty());
    }

    /// [`audit`] and `rows`, with the lead's worktree shared by agent 7
    /// and terminal 1 and laid out as `lead`; each worker in a tab of its
    /// own.
    fn shared_lead(lead: Vec<Window>, rows: &[Row]) -> (SidebarModel, WorkspaceView) {
        let mut all = audit();
        all.extend([
            session(7, "/lead", SessionStatus::Idle {}),
            terminal(1, "/lead"),
        ]);
        all.extend(rows.iter().cloned());
        let v = view(vec![
            ("/lead", lead),
            ("/w1", vec![window(3, &[agent(3)])]),
            ("/w2", vec![window(4, &[agent(4)])]),
            ("/w3", vec![window(5, &[agent(5)])]),
        ]);
        (model(&all), v)
    }

    #[test]
    fn two_leads_on_one_card_each_keep_their_own_workers() {
        // Agent 7 leads two workers of its own.
        let (m, v) = shared_lead(
            vec![window(1, &[agent(2), agent(7)]), window(2, &[term(1)])],
            &[
                worktree("/v1", Some("browser-engine"), false),
                worktree("/v2", Some("browser-controls"), false),
                child(8, "/v1", 7),
                child(9, "/v2", 7),
            ],
        );
        let f = FocusModel::build(&m, Some(&v), Presentation::default());
        let c = card(&f, "/lead");
        let leads: Vec<_> = c.workers.iter().map(|w| (w.lead, w.at)).collect();
        assert_eq!(leads, [(sid(2), 0), (sid(7), 1)]);
        let rows = |w: &Workers| -> Vec<String> {
            w.rows.iter().map(|r| r.worktree.path.clone()).collect()
        };
        assert_eq!(rows(&c.workers[0]), ["/w1", "/w2", "/w3"]);
        // In the order their cards would have been listed.
        assert_eq!(rows(&c.workers[1]), ["/v2", "/v1"]);
        let tails: Vec<&str> = (c.workers[1].rows.iter())
            .map(|r| &r.group.label[r.tail..])
            .collect();
        assert_eq!(tails, ["controls", "engine"]);
        assert_eq!(
            shown_ids(&f),
            [
                sid(1),
                sid(6),
                sid(2),
                sid(3),
                sid(4),
                sid(5),
                sid(7),
                sid(9),
                sid(8)
            ]
        );
        // Folding one lead hides its workers alone.
        let mut folds = Folds::default();
        folds.toggle_workers(sid(2));
        let shown = Presentation {
            folds: Some(&folds),
            ..Presentation::default()
        };
        let f = FocusModel::build(&m, Some(&v), shown);
        assert_eq!(
            shown_ids(&f),
            [sid(1), sid(6), sid(2), sid(7), sid(9), sid(8)]
        );
        assert_eq!(f.folded_lead_of(Selection::Agent(sid(3))), Some(sid(2)));
        assert_eq!(f.folded_lead_of(Selection::Agent(sid(8))), None);
        assert_eq!(f.numbered(5), Some(Selection::Agent(sid(9))));
    }

    #[test]
    fn workers_nest_one_level_and_cycles_stay_flat() {
        let mut rows = audit();
        rows.extend([
            worktree("/w1t", Some("cleanup-audit-daemon-tests"), false),
            child(7, "/w1t", 3),
            worktree("/x", Some("x"), false),
            worktree("/y", Some("y"), false),
            child(8, "/x", 9),
            child(9, "/y", 8),
        ]);
        let m = model(&rows);
        let f = FocusModel::build(&m, None, Presentation::default());
        assert_eq!(worker_paths(&f, "/lead"), ["/w1", "/w2", "/w3"]);
        let cards = paths(&f.projects[0]);
        for path in ["/w1t", "/x", "/y"] {
            assert!(cards.contains(&path.to_owned()), "{path} in {cards:?}");
        }
        assert!(
            f.projects[0]
                .cards
                .iter()
                .all(|c| c.workers.is_empty() || c.worktree.path == "/lead")
        );
        assert_eq!(f.lines().count(), 9);
        assert_eq!(f.shown().count(), 9);
    }

    #[test]
    fn same_worktree_workers_nest_in_linked_worktrees_only() {
        let mut rows = project();
        rows.truncate(2);
        rows.extend([
            worktree("/lead", Some("keyboard-scout"), false),
            worktree("/w1", Some("scout-keys"), false),
            worktree("/w2", Some("scout-nav"), false),
            // Coordinator and its child in the main checkout stay flat.
            session(1, "/a", SessionStatus::Idle {}),
            child(2, "/a", 1),
            // Lead in a linked worktree with same-worktree and worktree workers.
            child(3, "/lead", 1),
            Row::Session(SessionSummary {
                parent: Some(sid(3)),
                ..summary(4, "/lead", SessionStatus::Working {})
            }),
            Row::Session(SessionSummary {
                parent: Some(sid(3)),
                effective_attention: approval(5),
                ..summary(5, "/lead", SessionStatus::Idle {})
            }),
            child(6, "/lead", 3),
            child(7, "/w1", 3),
            child(8, "/w2", 3),
            // Grandchild in the same worktree stays flat (one level deep).
            child(9, "/lead", 4),
            // Cycle and self-parent in the same worktree stay flat.
            child(10, "/lead", 11),
            child(11, "/lead", 10),
            child(12, "/lead", 12),
        ]);
        let m = model(&rows);
        let f = FocusModel::build(&m, None, Presentation::default());
        assert!(card(&f, "/a").workers.is_empty());
        assert_eq!(ls(&card(&f, "/a").lines), [L::A(2), L::A(1)]);

        let lead_card = card(&f, "/lead");
        // One group and one chevron for both kinds; grandchild and cycles stay flat.
        assert_eq!(lead_card.workers.len(), 1);
        assert_eq!(
            ls(&lead_card.lines),
            [L::A(12), L::A(11), L::A(10), L::A(9), L::A(3)]
        );
        let w = &lead_card.workers[0];
        assert_eq!((w.lead, w.at), (sid(3), 4));
        let kind_ids: Vec<_> = w
            .rows
            .iter()
            .map(|r| (r.line.agent().unwrap().id, r.own_worktree))
            .collect();
        assert_eq!(
            kind_ids,
            [
                (sid(6), false),
                (sid(5), false),
                (sid(4), false),
                (sid(7), true),
                (sid(8), true),
            ]
        );
        // Same-worktree workers don't break the worktree workers' branch tails.
        let tails: Vec<&str> = w
            .rows
            .iter()
            .filter(|r| r.own_worktree)
            .map(|r| &r.group.label[r.tail..])
            .collect();
        assert_eq!(tails, ["keys", "nav"]);
        // Only own-worktree workers are reported as worktree-standing workers.
        let own: Vec<_> = f.workers().collect();
        assert_eq!(own, [sid(7), sid(8)]);
        // Merging the lead's worktree doesn't count idle same-worktree workers as working.
        assert_eq!(w.working(|wt| wt.path == "/lead"), 1);
        assert_eq!(w.working(|wt| wt.path == "/w1"), 2);
        assert_eq!(
            w.waiting().iter().map(|a| a.id).collect::<Vec<_>>(),
            [sid(5)]
        );

        // Folded: numbers and shown lines skip all 5 workers, attention keeps them.
        let mut folds = Folds::default();
        folds.toggle_workers(sid(3));
        let shown = Presentation {
            folds: Some(&folds),
            ..Presentation::default()
        };
        let f = FocusModel::build(&m, None, shown);
        let w = &card(&f, "/lead").workers[0];
        assert!(w.folded);
        // Viewing the lead's worktree isn't hidden by its folded same-worktree workers.
        assert!(!w.holds(Some(&wt("/lead")), Some(Selection::Agent(sid(3)))));
        assert!(w.holds(Some(&wt("/lead")), Some(Selection::Agent(sid(4)))));
        assert!(w.holds(Some(&wt("/w1")), None));
        assert_eq!(f.folded_lead_of(Selection::Agent(sid(4))), Some(sid(3)));
        assert_eq!(f.folded_lead_of(Selection::Agent(sid(7))), Some(sid(3)));
        assert_eq!(
            shown_ids(&f),
            [sid(2), sid(1), sid(12), sid(11), sid(10), sid(9), sid(3)]
        );
        assert_eq!(f.numbered(7), Some(Selection::Agent(sid(3))));
        assert_eq!(f.projects[0].attention.needs_you, 1);
    }

    #[test]
    fn same_worktree_worker_sharing_a_split_with_another_chat_stays_flat() {
        let mut rows = project();
        rows.truncate(2);
        rows.extend([
            worktree("/lead", Some("keyboard-scout"), false),
            session(1, "/lead", SessionStatus::Idle {}),
            child(2, "/lead", 1),
            child(3, "/lead", 1),
            child(4, "/lead", 1),
            terminal(1, "/lead"),
        ]);
        let v = view(vec![(
            "/lead",
            vec![
                // Agent 2 shares a split with the lead: stays flat.
                window(1, &[agent(1), agent(2)]),
                // Agent 3 shares a split with a terminal only: nests.
                window(2, &[agent(3), term(1)]),
                // Agent 4 is in its own tab: nests.
                window(3, &[agent(4)]),
            ],
        )]);
        let m = model(&rows);
        let f = FocusModel::build(&m, Some(&v), Presentation::default());
        let c = card(&f, "/lead");
        assert_eq!(ls(&c.lines), [L::A(1), L::A(2)]);
        assert_eq!(c.workers.len(), 1);
        let nested: Vec<_> = c.workers[0]
            .lines()
            .filter_map(|l| l.agent().map(|a| a.id))
            .collect();
        assert_eq!(nested, [sid(3), sid(4)]);
        assert_eq!(shown_ids(&f), [sid(1), sid(3), sid(4), sid(2)]);
    }

    #[test]
    fn a_workers_tail_follows_what_its_siblings_share() {
        let cut = |labels: &[&str]| -> Vec<String> {
            (labels.iter().zip(tails(labels)))
                .map(|(l, t)| l[t..].to_owned())
                .collect()
        };
        assert_eq!(cut(&["audit-a", "audit-b2", "audit-c"]), ["a", "b2", "c"]);
        // Only at a separator, not mid-word.
        assert_eq!(cut(&["fix-ab", "fix-ac"]), ["ab", "ac"]);
        assert_eq!(tails(&["fix-ab", "fix-ac"]), [4, 4]);
        // Nothing shared, nothing to tell apart.
        assert_eq!(tails(&["one", "two"]), [0, 0]);
        assert_eq!(tails(&["bp-note-review"]), [0]);
        assert_eq!(tails(&["feat/x-tests"]), [0]);
        assert_eq!(tails(&["fix-", "fix-"]), [0, 0]);
        assert_eq!(cut(&["été-a", "été-b"]), ["a", "b"]);
        // Some of three share only what none of the others shows.
        assert_eq!(tails(&["audit-a", "audit-b", "other"]), [0, 0, 0]);
        // A part shown by one alone tells nothing apart.
        assert_eq!(tails(&["foo-bar", "fooé"]), [0, 0]);
        assert_eq!(tails(&["fooé", "foo-bar"]), [0, 0]);
        assert_eq!(tails(&["foo-bar", "foobaz"]), [0, 0]);
        // Two that show it keep it; the third shows its own whole.
        assert_eq!(
            cut(&["foo-bar", "foobaz", "foo-qux"]),
            ["bar", "foobaz", "qux"]
        );
        assert_eq!(tails(&["foo-bar", "foobaz", "foo-qux"]), [4, 0, 4]);
    }

    /// An agent that last changed state at `at`, though its output may
    /// have streamed in since.
    fn active(n: u16, cwd: &str, at: i64, working: bool) -> Row {
        Row::Session(SessionSummary {
            clock: working.then_some(TurnClock::Working {
                since_ms: at,
                prior_ms: 0,
            }),
            last_activity_ms: if working { at + 50_000 } else { at },
            ..summary(
                n,
                cwd,
                match working {
                    true => SessionStatus::Working {},
                    false => SessionStatus::Idle {},
                },
            )
        })
    }

    fn by_activity(held: Option<&Held>) -> Presentation<'_> {
        Presentation {
            sorting: Sorting::Activity(held),
            ..Presentation::default()
        }
    }

    #[test]
    fn sorted_by_activity_the_latest_state_change_goes_first_within_a_project() {
        let mut rows: Vec<Row> = project().into_iter().chain(zeta()).collect();
        rows.extend([
            active(1, "/a", 2_000, false),
            // Started its turn before 1 ended, its output streaming since.
            active(2, "/b", 1_500, true),
            active(3, "/b", 3_000, false),
            in_zeta(active(4, "/z", 2_500, false)),
            // The oldest of the tab it shares with 1.
            active(5, "/a", 100, false),
            active(6, "/a", 2_200, false),
        ]);
        let v = view(vec![
            (
                "/a",
                vec![window(1, &[agent(1), agent(5)]), window(2, &[agent(6)])],
            ),
            ("/b", vec![window(3, &[agent(2)]), window(4, &[agent(3)])]),
        ]);
        let m = model(&rows);
        // Manual, as before: the main worktree first, lines in tab order.
        let f = FocusModel::build(&m, Some(&v), Presentation::default());
        assert_eq!(names(&f), ["acme", "zeta"]);
        assert_eq!(paths(&f.projects[0]), ["/a", "/b"]);
        assert_eq!(ls(&card(&f, "/b").lines), [L::A(2), L::A(3)]);

        let f = FocusModel::build(&m, Some(&v), by_activity(None));
        assert_eq!(names(&f), ["acme", "zeta"]);
        // The main worktree isn't pinned; streamed output moves nothing.
        assert_eq!(paths(&f.projects[0]), ["/b", "/a"]);
        assert_eq!(ls(&card(&f, "/b").lines), [L::A(3), L::A(2)]);
        // A tab's lines stay together, as active as the latest of them.
        assert_eq!(ls(&card(&f, "/a").lines), [L::A(6), L::A(1), L::A(5)]);
        // Numbers follow the order on screen.
        let first = f.lines().find(|l| l.shortcut == Some(1)).unwrap();
        assert_eq!(first.selection(), Selection::Agent(sid(3)));

        // 4's turn ends after them all: projects keep their order.
        rows.push(in_zeta(active(4, "/z", 4_000, false)));
        let m = model(&rows);
        let f = FocusModel::build(&m, Some(&v), by_activity(None));
        assert_eq!(names(&f), ["acme", "zeta"]);
    }

    #[test]
    fn background_work_moves_no_card_but_a_turn_s_end_does() {
        // A lead whose turn ended at `ended`, its subagent active at `at`.
        let lead = |n, cwd, ended, at| {
            Row::Session(SessionSummary {
                clock: Some(TurnClock::Ended { worked_ms: 1 }),
                background: Some("cargo build".into()),
                changed_ms: Some(ended),
                last_activity_ms: at,
                ..summary(n, cwd, SessionStatus::Idle {})
            })
        };
        let v = view(vec![
            ("/a", vec![window(1, &[agent(1)])]),
            ("/b", vec![window(2, &[agent(2)])]),
        ]);
        let order = |one: Row, two: Row| {
            let rows: Vec<Row> = project().into_iter().chain([one, two]).collect();
            let m = model(&rows);
            let f = FocusModel::build(&m, Some(&v), by_activity(None));
            paths(&f.projects[0]).join(" ")
        };
        for (one, two) in [(5_000, 4_000), (5_000, 6_000), (7_000, 6_000)] {
            let got = order(lead(1, "/a", 1_000, one), lead(2, "/b", 2_000, two));
            assert_eq!(got, "/b /a", "{one} {two}");
        }
        // 1 works again, then its turn ends.
        assert_eq!(
            order(active(1, "/a", 2_500, true), lead(2, "/b", 2_000, 9_000)),
            "/a /b"
        );
        assert_eq!(
            order(lead(1, "/a", 3_000, 3_000), lead(2, "/b", 2_000, 9_000)),
            "/a /b"
        );
    }

    /// [`active`], never sent a prompt, made at `at`.
    fn unprompted(n: u16, cwd: &str, at: i64) -> Row {
        Row::Session(SessionSummary {
            unprompted: true,
            created_ms: at,
            last_activity_ms: at,
            ..summary(n, cwd, SessionStatus::New {})
        })
    }

    /// Worktree /`name`, its HEAD committed at `committed` and checked
    /// out at `created`.
    fn dated(name: &str, committed: Option<i64>, created: Option<i64>) -> Row {
        let Row::Worktree(w) = worktree(&format!("/{name}"), Some(name), false) else {
            unreachable!()
        };
        Row::Worktree(WorktreeRow {
            committed_ms: committed,
            created_ms: created,
            ..w
        })
    }

    #[test]
    fn a_session_moves_its_card_only_once_prompted() {
        let mut rows = project();
        rows.extend([
            worktree("/c", Some("fix"), false),
            active(1, "/a", 1_000, false),
            active(2, "/b", 3_000, false),
            active(3, "/c", 2_000, false),
        ]);
        let mut tabs = vec![
            ("/a", vec![window(1, &[agent(1)])]),
            ("/b", vec![window(2, &[agent(2)])]),
            ("/c", vec![window(3, &[agent(3)])]),
        ];
        let shown = |rows: &[Row], tabs: &[(&str, Vec<Window>)], held: Option<&Held>| {
            let (m, v) = (model(rows), view(tabs.to_vec()));
            let f = FocusModel::build(&m, Some(&v), by_activity(held));
            let numbered: Vec<_> = (1..=SHORTCUTS).map_while(|n| f.numbered(n)).collect();
            let stops: Vec<_> = f.stops().map(|s| s.selection()).collect();
            assert_eq!(numbered, stops);
            (paths(&f.projects[0]), stops, f.held())
        };
        let order = |agents: &[u16]| -> Vec<Selection> {
            agents.iter().map(|n| Selection::Agent(sid(*n))).collect()
        };
        let before = shown(&rows, &tabs, None);
        assert_eq!(before.0, ["/b", "/c", "/a"]);

        // Its tab may show before the Index names it.
        tabs[2].1.push(window(4, &[agent(4)]));
        assert_eq!(shown(&rows, &tabs, None).0, before.0);
        // Opened, it is the first line of a card that stays.
        rows.push(unprompted(4, "/c", 9_000));
        let opened = shown(&rows, &tabs, None);
        assert_eq!(opened.0, before.0);
        assert_eq!(opened.1, order(&[2, 4, 3, 1]));

        // Its prompt, still queued, moves the card; not while held.
        rows.pop();
        rows.push(Row::Session(SessionSummary {
            queued: 1,
            created_ms: 9_000,
            last_activity_ms: 9_500,
            ..summary(4, "/c", SessionStatus::New {})
        }));
        assert_eq!(shown(&rows, &tabs, Some(&opened.2)).1, opened.1);
        let prompted = shown(&rows, &tabs, None);
        assert_eq!(prompted.0, ["/c", "/b", "/a"]);
        assert_eq!(prompted.1, order(&[4, 3, 2, 1]));

        // Opened while held, it goes last in a card that stays.
        rows.pop();
        rows.push(unprompted(4, "/c", 9_000));
        let held = shown(&rows, &tabs, Some(&before.2));
        assert_eq!((held.0, held.1), (before.0.clone(), order(&[2, 3, 4, 1])));

        // Closed, or archived, it leaves the cards alone too.
        rows.pop();
        tabs[2].1.pop();
        let closed = shown(&rows, &tabs, None);
        assert_eq!((closed.0, closed.1), (before.0, before.1));
    }

    #[test]
    fn a_card_of_unprompted_sessions_alone_goes_by_its_worktrees_past() {
        let mut rows = vec![project().remove(0)];
        rows.extend([
            dated("x", None, None),
            active(1, "/x", 5_000, false),
            dated("y", None, None),
            active(2, "/y", 3_000, false),
            // Committed to between the two, and long ago.
            dated("mid", Some(4_000), Some(100)),
            unprompted(3, "/mid", 9_000),
            dated("old", Some(1_000), Some(100)),
            unprompted(4, "/old", 9_100),
            // Just checked out from an old commit.
            dated("new", Some(1_000), Some(8_000)),
            unprompted(5, "/new", 9_200),
            // Nothing is known of its past.
            dated("bare", None, None),
            unprompted(6, "/bare", 9_300),
        ]);
        let m = model(&rows);
        let f = FocusModel::build(&m, None, by_activity(None));
        let order = ["/bare", "/new", "/x", "/mid", "/y", "/old"];
        assert_eq!(paths(&f.projects[0]), order);
        let held = f.held();
        let f = FocusModel::build(&m, None, by_activity(Some(&held)));
        assert_eq!(paths(&f.projects[0]), order);
        // A session archived since says when it was last worked in, unless
        // it was never prompted either.
        for (n, unprompted, first) in [(7, true, "/bare"), (8, false, "/old")] {
            rows.push(Row::Session(SessionSummary {
                disposition: Some(Disposition::Archived { since_ms: 9_900 }),
                unprompted,
                created_ms: 9_800,
                last_activity_ms: 9_800,
                ..summary(n, "/old", SessionStatus::New {})
            }));
            let m = model(&rows);
            let f = FocusModel::build(&m, None, by_activity(None));
            assert_eq!(paths(&f.projects[0])[0], first);
        }
    }

    #[test]
    fn a_card_keeps_its_place_as_its_lines_leave() {
        let archived = |row: Row| {
            let Row::Session(s) = row else { unreachable!() };
            Row::Session(SessionSummary {
                disposition: Some(Disposition::Archived { since_ms: 9_000 }),
                ..s
            })
        };
        let step = |sessions: &[Row], places: &mut Places, held: Option<&Held>| {
            let mut rows = project();
            rows.push(worktree("/c", Some("fix"), false));
            rows.extend_from_slice(sessions);
            let m = model(&rows);
            let build = |sorting| {
                let shown = Presentation {
                    places: Some(places),
                    sorting,
                    ..Presentation::default()
                };
                FocusModel::build(&m, None, shown)
            };
            let f = build(Sorting::Activity(held));
            let (order, held) = (paths(&f.projects[0]).join(" "), f.held());
            let mut noted = places.clone();
            noted.note(&build(Sorting::Manual));
            *places = noted;
            (order, held)
        };
        let top = active(1, "/a", 5_000, false);
        let rest = [
            active(2, "/a", 1_000, false),
            active(3, "/b", 4_000, false),
            active(4, "/c", 3_000, false),
        ];
        let with = |row: &Row| [&rest[..], std::slice::from_ref(row)].concat();
        let mut places = Places::default();
        let (order, held) = step(&with(&top), &mut places, None);
        assert_eq!(order, "/a /b /c");

        // Moved away or closed, nothing tells of it. A hold changes nothing,
        // nor does its end.
        let mut seen = places.clone();
        for held in [Some(&held), None, None] {
            assert_eq!(step(&rest, &mut seen, held).0, "/a /b /c");
        }
        // Moved to /c, it takes that card up and leaves /a above /b.
        let moved = active(1, "/c", 5_000, false);
        assert_eq!(step(&with(&moved), &mut seen, None).0, "/a /c /b");

        // Archived in the middle of a turn, whose end lifts nothing.
        let mut seen = places.clone();
        let busy = active(4, "/c", 6_000, false);
        let (order, _) = step(&[&with(&top)[..], &[busy]].concat(), &mut seen, None);
        assert_eq!(order, "/c /a /b");
        let ended = archived(active(1, "/a", 9_000, false));
        let busy = active(4, "/c", 6_000, false);
        let left = [&with(&ended)[..], &[busy]].concat();
        assert_eq!(step(&left, &mut seen, None).0, "/c /a /b");

        // An app that starts after it was archived goes by the archive.
        let gone = with(&archived(top.clone()));
        assert_eq!(step(&gone, &mut Places::default(), None).0, "/a /b /c");

        // Others pass it as they become more active, and Undo brings it
        // back where it was.
        step(&gone, &mut places, None);
        let passed = active(3, "/b", 7_000, false);
        for one in [archived(top.clone()), top] {
            let rows = [&with(&one)[..], std::slice::from_ref(&passed)].concat();
            assert_eq!(step(&rows, &mut places, None).0, "/b /a /c");
        }
    }

    /// Worktrees /a and /b, 1 and 2 at work in them, and /new, whose
    /// create began at `since` and is in `state` if it hasn't ended.
    fn creating(since: i64, state: Option<WorktreeOpState>) -> Vec<Row> {
        let mut rows = project();
        rows.extend([
            active(1, "/a", 2_000, false),
            active(2, "/b", 3_000, false),
            dated("new", Some(100), Some(since)),
        ]);
        rows.extend(state.map(|state| {
            Row::WorktreeOp(Box::new(WorktreeOpRow {
                started_ms: since,
                ..setup_row(ulid(900), "/new", state)
            }))
        }));
        rows
    }

    fn cards_of(rows: &[Row], held: Option<&Held>) -> (Vec<String>, Held) {
        let m = model(rows);
        let busy: Vec<_> = m.setups.iter().map(WorktreeOpRow::worktree).collect();
        let shown = Presentation {
            busy: &busy,
            ..by_activity(held)
        };
        let f = FocusModel::build(&m, None, shown);
        (paths(&f.projects[0]), f.held())
    }

    #[test]
    fn a_worktree_being_created_is_first_and_stays_as_its_agent_comes() {
        let running = Some(WorktreeOpState::Running {});
        let mut rows = creating(5_000, running.clone());
        let first = ["/new", "/b", "/a"];
        assert_eq!(cards_of(&rows, None).0, first);
        // Another agent starts a turn before it has its own.
        rows.push(active(1, "/a", 6_000, true));
        let (order, held) = cards_of(&rows, None);
        assert_eq!(order, ["/new", "/a", "/b"]);
        rows.push(active(3, "/new", 7_000, false));
        assert_eq!(cards_of(&rows, None).0, ["/new", "/a", "/b"]);
        // The pointer came over the rows in between.
        assert_eq!(cards_of(&rows, Some(&held)).0, ["/new", "/a", "/b"]);

        // One that comes while the order is held is first too, and stays
        // there once its creation is done and others are active.
        let (_, mut held) = cards_of(&creating(5_000, None), None);
        let rows = creating(5_000, running);
        assert_eq!(cards_of(&rows, Some(&held)).0, first);
        let m = model(&rows);
        let busy: Vec<_> = m.setups.iter().map(WorktreeOpRow::worktree).collect();
        let shown = Presentation {
            busy: &busy,
            ..by_activity(Some(&held))
        };
        let focus = FocusModel::build(&m, None, shown);
        let mut noted = held.clone();
        assert!(noted.note(&focus));
        assert!(!noted.note(&focus));
        held = noted;
        let mut rows = creating(5_000, None);
        rows.push(active(3, "/new", 7_000, false));
        rows.push(active(4, "/a", 9_000, true));
        assert_eq!(cards_of(&rows, Some(&held)).0, first);
    }

    #[test]
    fn a_selection_a_profile_switch_leaves_behind_is_not_in_the_sidebar() {
        use crate::fixtures::{project, terminal, worktree};
        let mut alpha = project("p1", "alpha", "/a");
        if let chasm_protocol::Row::Project(p) = &mut alpha {
            p.profile = Some("work".into());
        }
        let rows = [
            alpha,
            worktree("p1", "/a", Some("main"), true),
            terminal(1, "p1", "/a", chasm_protocol::TerminalKind::Shell),
        ];
        let all = SidebarModel::build_placed(&rows);
        let w = WorktreeRef {
            project: ProjectId("p1".into()),
            path: "/a".into(),
        };
        let work = all.scoped("work");
        assert!(FocusModel::build(&work, None, Presentation::default()).lists(&w));
        let personal = all.scoped("personal");
        assert!(!FocusModel::build(&personal, None, Presentation::default()).lists(&w));
    }
}
