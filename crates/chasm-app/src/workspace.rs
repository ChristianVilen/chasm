//! The app's reading of the `Workspace` topic, without GPUI: which
//! worktree, tab and pane are selected, what a tab is called, and the
//! layout actions on their way to chasmd.
//!
//! chasmd owns the selection. The app keeps no copy of its own: what it
//! shows follows the topic, so an edit from `chasm ctl layout` shows up as
//! one from the app does. The one exception is what the user picks, which
//! shows picked while the pick is on its way: a server takes a while to
//! answer, and what is typed meanwhile is for what was picked.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use chasm_client::WorkspaceView;
use chasm_model::{ActionId, PaneId, SessionId, TerminalId, WindowId};
use chasm_protocol::layout::{
    Binding, LayoutAction, LayoutRev, LayoutTarget, Placed, Window, WorktreeLayout,
};
use chasm_protocol::{ActResult, Action, AttentionRank, Created, Rejection, WorktreeRef};

use crate::actions::draft::Readiness;
use crate::chat::attachments::SelectedText;
use crate::chat::launch::Prefill;
use crate::sidebar::Mark;
use crate::sidebar::model::{AgentRow, SidebarModel};

/// An [`AutomationId`](chasm_protocol::AutomationId), as small as a session's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AutomationKey(ulid::Ulid);

impl AutomationKey {
    pub fn of(id: &chasm_protocol::AutomationId) -> Option<Self> {
        Self::parse(&id.0)
    }

    pub fn parse(id: &str) -> Option<Self> {
        id.parse().ok().map(Self)
    }

    pub fn id(self) -> chasm_protocol::AutomationId {
        chasm_protocol::AutomationId(self.0.to_string())
    }
}

/// An [`AutomationRunId`](chasm_protocol::AutomationRunId), the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RunKey(ulid::Ulid);

impl RunKey {
    pub fn of(id: &chasm_protocol::AutomationRunId) -> Option<Self> {
        Self::parse(&id.0)
    }

    pub fn parse(id: &str) -> Option<Self> {
        id.parse().ok().map(Self)
    }

    pub fn id(self) -> chasm_protocol::AutomationRunId {
        chasm_protocol::AutomationRunId(self.0.to_string())
    }
}

/// What a pane, or the main area, shows: an agent's conversation or a
/// terminal, or, in the main area alone, an automation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Selection {
    Agent(SessionId),
    Terminal(TerminalId),
    /// Its run `run`; without one, an automation that never ran.
    Automation {
        id: AutomationKey,
        run: Option<RunKey>,
    },
}

impl Selection {
    pub fn agent(self) -> Option<SessionId> {
        match self {
            Self::Agent(id) => Some(id),
            Self::Terminal(_) | Self::Automation { .. } => None,
        }
    }

    pub fn terminal(self) -> Option<TerminalId> {
        match self {
            Self::Terminal(id) => Some(id),
            Self::Agent(_) | Self::Automation { .. } => None,
        }
    }

    /// What a saved tab holds for it: nothing for an automation.
    pub fn binding(self) -> Option<Binding> {
        match self {
            Self::Agent(session) => Some(Binding::Agent { session }),
            Self::Terminal(terminal) => Some(Binding::Terminal { terminal }),
            Self::Automation { .. } => None,
        }
    }
}

impl From<&Binding> for Selection {
    fn from(binding: &Binding) -> Self {
        match binding {
            Binding::Agent { session } => Self::Agent(*session),
            Binding::Terminal { terminal } => Self::Terminal(*terminal),
        }
    }
}

/// A pane of a worktree's tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub worktree: WorktreeRef,
    pub window: WindowId,
    pub pane: PaneId,
    pub shows: Selection,
}

/// The channel's selected worktree, if chasmd has one.
pub fn selected_worktree(view: &WorkspaceView) -> Option<&WorktreeRef> {
    view.selection.as_ref()?.worktree.as_ref()
}

/// Whether `model` lists `worktree` in the project it belongs to.
pub fn listed(model: &SidebarModel, worktree: &WorktreeRef) -> bool {
    model.worktree(worktree).is_some()
}

/// Whether `worktree` is known to be gone: `model` doesn't list it, though
/// chasmd has read its project's worktrees or has no such project.
pub fn gone(model: &SidebarModel, worktree: &WorktreeRef) -> bool {
    let project = model.projects.iter().find(|p| p.id == worktree.project);
    !listed(model, worktree) && project.is_none_or(|p| !p.worktrees_unread)
}

/// Whether the sidebar lists `worktree`'s project. A selection in a
/// project it doesn't list, one with no live work or another profile's,
/// has nothing on screen to point at, so it is neither shown nor acted on.
pub fn in_sidebar(focus: &crate::sidebar::focus::FocusModel, worktree: &WorktreeRef) -> bool {
    focus
        .projects
        .iter()
        .any(|p| p.group.id == worktree.project)
}

/// Where the selection goes when its worktree is no longer listed: the
/// project's main checkout, else its first listed worktree, else the first
/// listed worktree of any project.
pub fn fallback(model: &SidebarModel, gone: &WorktreeRef) -> Option<WorktreeRef> {
    let in_project = model.projects.iter().filter(|p| p.id == gone.project);
    let others = model.projects.iter().filter(|p| p.id != gone.project);
    in_project.chain(others).find_map(|p| {
        let w = p
            .worktrees
            .iter()
            .find(|w| w.main)
            .or(p.worktrees.first())?;
        Some(WorktreeRef {
            project: p.id.clone(),
            path: w.path.clone(),
        })
    })
}

/// The selected worktree's active tab's selected pane.
pub fn selected_place(view: &WorkspaceView) -> Option<Place> {
    let worktree = selected_worktree(view)?;
    let layout = view.layouts.get(worktree)?;
    let window = layout.window(layout.active?)?;
    Some(Place {
        worktree: worktree.clone(),
        window: window.id,
        pane: window.selected,
        shows: window.root.binding(window.selected)?.into(),
    })
}

/// The pane showing `selection`, in whichever worktree.
pub fn find(view: &WorkspaceView, selection: Selection) -> Option<Place> {
    let binding = selection.binding()?;
    view.layouts.values().find_map(|layout| {
        let (window, pane) = layout.find(&binding)?;
        Some(Place {
            worktree: layout.worktree.clone(),
            window,
            pane,
            shows: selection,
        })
    })
}

/// A tab as the strip shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub id: WindowId,
    /// Its place in the strip, from 1.
    pub number: usize,
    pub name: String,
    /// The user's name for it, if any.
    pub renamed: bool,
    pub active: bool,
    /// The most pressing attention of its agents, zoomed away or not.
    pub attention: Option<AttentionRank>,
    /// The agent that most needs the user, else the busiest, if it has
    /// agents the `Index` names.
    pub agent: Option<AgentRow>,
    /// A shell in it rang or finished a command while out of view.
    pub mark: Mark,
    pub panes: Vec<PaneId>,
}

/// The worktree's tabs, in order. `mark` tells a terminal's out-of-view
/// mark.
pub fn tabs(
    layout: &WorktreeLayout,
    model: &SidebarModel,
    mark: impl Fn(TerminalId) -> Mark,
) -> Vec<Tab> {
    layout
        .windows
        .iter()
        .enumerate()
        .map(|(i, window)| {
            let leaves = window.root.leaves();
            let agents: Vec<_> = leaves
                .iter()
                .filter_map(|(_, b)| Selection::from(*b).agent())
                .filter_map(|id| model.agent(id))
                .collect();
            // The agent that needs the user most, else the busiest.
            let lead = crate::sidebar::focus::lead(agents.iter().copied()).or_else(|| {
                agents.iter().copied().min_by_key(|a| {
                    use chasm_protocol::SessionStatus::*;
                    match a.status {
                        Failed { .. } => 0,
                        Working {} => 1,
                        _ => 2,
                    }
                })
            });
            let mark = leaves
                .iter()
                .filter_map(|(_, b)| Selection::from(*b).terminal())
                .map(&mark)
                .max()
                .unwrap_or_default();
            Tab {
                id: window.id,
                number: i + 1,
                name: tab_name(window, model),
                renamed: window.name.is_some(),
                active: layout.active == Some(window.id),
                attention: lead
                    .filter(|a| a.needs_attention())
                    .and_then(|a| a.effective.as_ref())
                    .map(|e| e.rank),
                agent: lead.cloned(),
                mark,
                panes: leaves.iter().map(|(p, _)| *p).collect(),
            }
        })
        .collect()
}

/// The leaves of `window` on screen when it is: the selected one alone
/// while zoomed.
pub fn shown_leaves(window: &Window) -> Vec<(PaneId, &Binding)> {
    let leaves = window.root.leaves().into_iter();
    leaves
        .filter(|(pane, _)| !window.zoomed || *pane == window.selected)
        .collect()
}

/// What covers the main area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
    None,
    /// A sheet or the chooser, over everything.
    Sheet,
    /// The popup shell, showing its terminal once it has one.
    Popup(Option<TerminalId>),
}

/// The leaves the user can see in the main area: those of the tab on
/// screen, `tab`, or the selection shown by itself, `loose`, under
/// `overlay`. Nothing shows while the window isn't `presented`: key and
/// visible on screen. An unselected split pane shows too, read-only.
pub fn visible_leaves(
    tab: Option<&Window>,
    loose: Option<Selection>,
    overlay: Overlay,
    presented: bool,
) -> Vec<Selection> {
    if !presented {
        return Vec::new();
    }
    match (overlay, loose, tab) {
        (Overlay::Sheet, ..) => Vec::new(),
        (Overlay::Popup(shown), ..) => shown.map(Selection::Terminal).into_iter().collect(),
        (Overlay::None, Some(loose), _) => vec![loose],
        (Overlay::None, None, Some(tab)) => shown_leaves(tab)
            .into_iter()
            .map(|(_, b)| Selection::from(b))
            .collect(),
        (Overlay::None, None, None) => Vec::new(),
    }
}

/// The agent a tab is named after: its first agent that isn't a side
/// chat, else its first.
pub fn tab_agent(window: &Window, model: &SidebarModel) -> Option<(PaneId, SessionId)> {
    let mut first = None;
    for (pane, binding) in window.root.leaves() {
        if let Binding::Agent { session } = binding {
            let agent = (pane, *session);
            if !model.agent(*session).is_some_and(|a| a.role.is_side_chat()) {
                return Some(agent);
            }
            first.get_or_insert(agent);
        }
    }
    first
}

/// An explicit tab name wins. Otherwise the representative chat or
/// selected terminal lends its pane name, falling back to its own title.
pub fn tab_name(window: &Window, model: &SidebarModel) -> String {
    if let Some(name) = &window.name {
        return name.clone();
    }
    if let Some((pane, session)) = tab_agent(window, model) {
        return window.root.pane_name(pane).map_or_else(
            || crate::sidebar::model::agent_name(model.agent(session)),
            str::to_owned,
        );
    }
    window
        .root
        .pane_name(window.selected)
        .or_else(|| {
            let terminal = Selection::from(window.root.binding(window.selected)?).terminal()?;
            Some(model.shell(terminal)?.name())
        })
        .unwrap_or("shell")
        .to_owned()
}

/// The record an action is checked against.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Record {
    Selection,
    Worktree(WorktreeRef),
}

fn record(action: &LayoutAction) -> Record {
    match action {
        LayoutAction::SelectWorktree { .. } => Record::Selection,
        LayoutAction::Pane { target, .. }
        | LayoutAction::Place { target, .. }
        | LayoutAction::OpenAgent { target, .. }
        | LayoutAction::ClosePane { target, .. }
        | LayoutAction::CloseTab { target, .. }
        | LayoutAction::RenameTab { target, .. }
        | LayoutAction::SelectTab { target, .. }
        | LayoutAction::SelectPane { target, .. }
        | LayoutAction::SetZoom { target, .. }
        | LayoutAction::SetRatio { target, .. }
        | LayoutAction::SwapPanes { target, .. }
        | LayoutAction::RotatePanes { target, .. }
        | LayoutAction::NextLayout { target, .. }
        | LayoutAction::MoveTab { target, .. } => Record::Worktree(target.worktree.clone()),
    }
}

/// The pane `action` closes, if it closes one.
fn closes(action: &LayoutAction) -> Option<(&WorktreeRef, WindowId, PaneId)> {
    match action {
        LayoutAction::ClosePane {
            target,
            window,
            pane,
        } => Some((&target.worktree, *window, *pane)),
        _ => None,
    }
}

/// The agent sessions the panes `action` closes show, as `view` has them.
fn closed_agents(view: &WorkspaceView, action: &LayoutAction) -> Vec<SessionId> {
    let (target, window, pane) = match action {
        LayoutAction::ClosePane {
            target,
            window,
            pane,
        } => (target, window, Some(*pane)),
        LayoutAction::CloseTab { target, window } => (target, window, None),
        _ => return Vec::new(),
    };
    let Some(window) = (view.layouts.get(&target.worktree)).and_then(|l| l.window(*window)) else {
        return Vec::new();
    };
    (window.root.leaves().into_iter())
        .filter(|(p, _)| pane.is_none_or(|pane| pane == *p))
        .filter_map(|(_, b)| match b {
            Binding::Agent { session } => Some(*session),
            Binding::Terminal { .. } => None,
        })
        .collect()
}

/// The readiness of drafts together: blocked if one is, else waiting if
/// one is.
fn worst(a: Readiness, b: Readiness) -> Readiness {
    match (a, b) {
        (Readiness::Blocked(why), _) | (_, Readiness::Blocked(why)) => Readiness::Blocked(why),
        (Readiness::Waiting, _) | (_, Readiness::Waiting) => Readiness::Waiting,
        _ => Readiness::Ready,
    }
}

fn set_base(action: &mut LayoutAction, rev: Option<LayoutRev>) {
    match action {
        LayoutAction::SelectWorktree { base_rev, .. } => *base_rev = rev,
        LayoutAction::Pane { target, .. }
        | LayoutAction::Place { target, .. }
        | LayoutAction::OpenAgent { target, .. }
        | LayoutAction::ClosePane { target, .. }
        | LayoutAction::CloseTab { target, .. }
        | LayoutAction::RenameTab { target, .. }
        | LayoutAction::SelectTab { target, .. }
        | LayoutAction::SelectPane { target, .. }
        | LayoutAction::SetZoom { target, .. }
        | LayoutAction::SetRatio { target, .. }
        | LayoutAction::SwapPanes { target, .. }
        | LayoutAction::RotatePanes { target, .. }
        | LayoutAction::NextLayout { target, .. }
        | LayoutAction::MoveTab { target, .. } => target.base_rev = rev,
    }
}

/// Whether the action only moves the selection, so a newer one of the
/// same record replaces it.
pub fn selects(action: &LayoutAction) -> bool {
    matches!(
        action,
        LayoutAction::SelectWorktree { .. }
            | LayoutAction::SelectTab { .. }
            | LayoutAction::SelectPane { .. }
    )
}

/// Whether `newer`, a selection, leaves nothing of the selection `older`.
/// Each tab keeps the pane picked in it, so a pick in another tab does.
fn replaces(newer: &LayoutAction, older: &LayoutAction) -> bool {
    match (newer, older) {
        (
            LayoutAction::SelectPane { window: newer, .. },
            LayoutAction::SelectPane { window: older, .. },
        ) => newer == older,
        _ => selects(newer) && std::mem::discriminant(newer) == std::mem::discriminant(older),
    }
}

/// An active placement can arrive separately from the worktree selection
/// that brings it on screen.
pub fn changes_selection(action: &LayoutAction) -> bool {
    use chasm_protocol::layout::Placement;
    selects(action)
        || matches!(
            action,
            LayoutAction::OpenAgent { .. }
                | LayoutAction::Place {
                    at: Placement::NewTab { activate: true, .. } | Placement::Split { .. },
                    ..
                }
        )
}

/// A layout target for `worktree`, its revision filled in when it is sent.
pub fn target(worktree: &WorktreeRef) -> LayoutTarget {
    LayoutTarget {
        worktree: worktree.clone(),
        base_rev: None,
    }
}

/// What to show in a newly created agent's composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentIntent {
    Chat,
    NewWorktree,
    /// Filled in with a prompt and where it starts.
    Prefill(Rc<Prefill>),
    /// With a terminal's output in its draft.
    Attach(Rc<SelectedText>),
    /// It continues a session a search found, and goes to the message it
    /// was found by, if one.
    Found(Option<Rc<crate::chat::FoundMessage>>),
    /// As [`Self::Found`], but a later result was opened: it isn't shown.
    Behind,
}

impl AgentIntent {
    /// Whether the agent starts with the model and effort last picked.
    pub fn last_picked(&self) -> bool {
        match self {
            Self::Chat | Self::NewWorktree | Self::Attach(_) => true,
            Self::Prefill(prefill) => prefill.last_picked,
            // It goes on with the session's own.
            Self::Found(_) | Self::Behind => false,
        }
    }
}

struct Queued {
    action: LayoutAction,
    intent: AgentIntent,
    /// It was rejected once for a revision that moved on.
    retried: bool,
    /// The panes its tab had when the user asked: it goes only while the
    /// tab still has just these.
    panes: Option<Vec<PaneId>>,
    /// The revision the user saw when asking: it goes against that one
    /// only, and not at all once its record moved on.
    pinned: Option<LayoutRev>,
    /// The agent or shell it brings into view, for showing it by itself
    /// if chasmd can't place it.
    shows: Option<Selection>,
    /// Which of the chats and terminals asked for it opens, if it opens one.
    opens: Option<OpensId>,
}

/// Names a chat or terminal that was asked for until chasmd gives it an ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpensId(pub u64);

impl Queued {
    fn new(action: LayoutAction, panes: Option<Vec<PaneId>>) -> Self {
        Self {
            action,
            intent: AgentIntent::Chat,
            retried: false,
            panes,
            pinned: None,
            shows: None,
            opens: None,
        }
    }

    /// Whether its tab's panes changed since the user asked; panes that
    /// only moved within it don't count.
    fn outdated(&self, view: &WorkspaceView) -> bool {
        let (Some(panes), LayoutAction::CloseTab { target, window }) = (&self.panes, &self.action)
        else {
            return false;
        };
        let now = view
            .layouts
            .get(&target.worktree)
            .and_then(|l| l.window(*window))
            .map(|w| {
                w.root
                    .leaves()
                    .into_iter()
                    .map(|(p, _)| p)
                    .collect::<std::collections::BTreeSet<_>>()
            });
        now != Some(panes.iter().copied().collect())
    }
}

/// Layout actions on their way to chasmd, one at a time per record.
///
/// Each names the revision of its record as the app last saw it, filled
/// in when it is sent, not when it is asked for. chasmd publishes an
/// edit's record before its result, so once a result is in the next
/// action of the record names the revision that edit made. A newer
/// selection of a record replaces a waiting one of the same kind, and a
/// selection that conflicts with a newer one waiting isn't sent again.
#[derive(Default)]
pub struct LayoutOps {
    queued: HashMap<Record, VecDeque<Queued>>,
    sent: HashMap<ActionId, (Record, Queued)>,
    /// Closes dropped since last asked, their tab changed.
    outdated: usize,
    /// Why the last close dropped since last asked for a draft that won't
    /// save went.
    blocked: Option<&'static str>,
}

/// What became of a layout action.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Done,
    OpenWorktreeForm(SessionId),
    Prefill(SessionId, Rc<Prefill>),
    Attach(SessionId, Rc<SelectedText>),
    /// Rejected. A `quiet` one only moved a selection, or a divider as it
    /// was when the user saw it: its target going away or moving on since
    /// isn't news.
    Rejected {
        reason: Rejection,
        quiet: bool,
        /// What the action was to bring into view, if anything.
        shows: Option<Selection>,
        /// The chat or terminal it was to open, if one.
        opens: Option<OpensId>,
        /// The action, when chasmd rejected it for its place having no
        /// profile: it can go again once one is chosen.
        unplaced: Option<(Box<LayoutAction>, AgentIntent)>,
    },
}

impl LayoutOps {
    #[cfg(test)]
    fn push(&mut self, action: LayoutAction) {
        self.push_with_intent(action, AgentIntent::Chat);
    }

    pub fn push_with_intent(&mut self, action: LayoutAction, intent: AgentIntent) {
        self.enqueue(Queued {
            intent,
            ..Queued::new(action, None)
        });
    }

    /// Asks for a new chat or terminal; the outcome names it by `opens`.
    pub fn push_opening(&mut self, action: LayoutAction, intent: AgentIntent, opens: OpensId) {
        self.enqueue(Queued {
            intent,
            opens: Some(opens),
            ..Queued::new(action, None)
        });
    }

    /// What the action `id` on its way opens, if it opens something asked
    /// for with [`Self::push_opening`] or [`Self::push_showing`].
    pub fn opens(&self, id: ActionId) -> Option<OpensId> {
        self.sent.get(&id)?.1.opens
    }

    /// Asks for an edit that brings `shows` into view; if chasmd refuses
    /// it as not found, the outcome names `shows`.
    pub fn push_showing(&mut self, action: LayoutAction, shows: Selection, opens: Option<OpensId>) {
        self.enqueue(Queued {
            shows: Some(shows),
            opens,
            ..Queued::new(action, None)
        });
    }

    /// Whether an edit that brings `shows` into view waits or is on its way.
    pub fn showing(&self, shows: Selection) -> bool {
        (self.sent.values().map(|(_, q)| q))
            .chain(self.queued.values().flatten())
            .any(|q| q.shows == Some(shows))
    }

    /// Asks for an edit of its worktree's record at revision `rev`, the
    /// one the user acted on. It is dropped if the record moved on before
    /// it goes, and not sent again if it moved on before chasmd took it: a
    /// late divider drag never moves a divider the user hasn't seen.
    pub fn push_pinned(&mut self, action: LayoutAction, rev: LayoutRev) {
        self.enqueue(Queued {
            pinned: Some(rev),
            ..Queued::new(action, None)
        });
    }

    /// Whether an edit of `worktree`'s record waits or is on its way: the
    /// record shown may not be the one it leaves.
    pub fn busy(&self, worktree: &WorktreeRef) -> bool {
        let record = Record::Worktree(worktree.clone());
        self.queued.contains_key(&record) || self.sent.values().any(|(r, _)| *r == record)
    }

    /// Placements whose blank chat may already be visible ahead of the result.
    pub fn worktree_form_requests(&self) -> impl Iterator<Item = ActionId> + '_ {
        self.sent
            .iter()
            .filter_map(|(&id, (_, q))| (q.intent == AgentIntent::NewWorktree).then_some(id))
    }

    /// The tab and pane the newest pane selection of `worktree` waiting
    /// or on its way picks: the app shows it before chasmd's record does.
    pub fn selecting_pane(&self, worktree: &WorktreeRef) -> Option<(WindowId, PaneId)> {
        let record = Record::Worktree(worktree.clone());
        let pick = |q: &Queued| match q.action {
            LayoutAction::SelectPane { window, pane, .. } => Some((window, pane)),
            _ => None,
        };
        let queued = self.queued.get(&record);
        (queued.and_then(|q| q.iter().rev().find_map(pick))).or_else(|| {
            (self.sent.values())
                .filter(|(r, _)| *r == record)
                .find_map(|(_, q)| pick(q))
        })
    }

    /// `layout` with the tab and pane picked in it that chasmd hasn't
    /// answered for yet. One that is gone from it stays unpicked.
    pub fn picked<'a>(&self, layout: &'a WorktreeLayout) -> Cow<'a, WorktreeLayout> {
        let mut shown = Cow::Borrowed(layout);
        for q in self.pending(&Record::Worktree(layout.worktree.clone())) {
            match q.action {
                LayoutAction::SelectTab { window, .. } if layout.window(window).is_some() => {
                    shown.to_mut().select_window(window).ok();
                }
                LayoutAction::SelectPane { window, pane, .. }
                    if (layout.window(window)).is_some_and(|w| w.root.binding(pane).is_some()) =>
                {
                    shown.to_mut().select_pane(window, pane).ok();
                }
                _ => {}
            }
        }
        shown
    }

    /// `view` with what is [`Self::picked`] in its layouts.
    pub fn picked_view<'a>(&self, view: &'a WorkspaceView) -> Cow<'a, WorkspaceView> {
        let mut shown = Cow::Borrowed(view);
        for (worktree, layout) in &view.layouts {
            if let Cow::Owned(picked) = self.picked(layout) {
                shown.to_mut().layouts.insert(worktree.clone(), picked);
            }
        }
        shown
    }

    /// The worktree picked that chasmd hasn't answered for yet. One still
    /// getting the tab it is to show isn't it: it shows with that.
    pub fn picked_worktree(&self) -> Option<&WorktreeRef> {
        let worktree = (self.pending(&Record::Selection))
            .filter_map(|q| match &q.action {
                LayoutAction::SelectWorktree { worktree, .. } => Some(worktree),
                _ => None,
            })
            .last()?;
        let placing = (self.pending(&Record::Worktree(worktree.clone())))
            .filter(|q| changes_selection(&q.action))
            .last()
            .is_some_and(|q| !selects(&q.action));
        (!placing).then_some(worktree)
    }

    /// What of `record` is on its way or waits, in the order asked for.
    fn pending<'a>(&'a self, record: &'a Record) -> impl Iterator<Item = &'a Queued> {
        (self.sent.values())
            .filter_map(move |(r, q)| (r == record).then_some(q))
            .chain(self.queued.get(record).into_iter().flatten())
    }

    /// Whether the action `id` on its way changes what is shown.
    pub fn moves_selection(&self, id: ActionId) -> bool {
        (self.sent.get(&id)).is_some_and(|(_, q)| changes_selection(&q.action))
    }

    /// A pane and its worktree can be selected in separate records.
    /// Until both settle, the window may show an intermediate selection.
    pub fn selecting(&self) -> bool {
        self.sent
            .values()
            .map(|(_, q)| q)
            .chain(self.queued.values().flatten())
            .any(|q| changes_selection(&q.action))
    }

    /// Drops the selections waiting to go, a newer pick having replaced
    /// them, and returns the IDs of those already on their way.
    pub fn supersede_selections(&mut self) -> Vec<ActionId> {
        for queue in self.queued.values_mut() {
            queue.retain(|q| !selects(&q.action));
        }
        self.queued.retain(|_, q| !q.is_empty());
        (self.sent.iter())
            .filter(|(_, (_, q))| selects(&q.action))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Asks to close a tab that has `panes`; it is dropped if the tab
    /// has others by the time it goes.
    pub fn push_close(&mut self, target: LayoutTarget, window: WindowId, panes: Vec<PaneId>) {
        self.enqueue(Queued::new(
            LayoutAction::CloseTab { target, window },
            Some(panes),
        ));
    }

    fn enqueue(&mut self, queued: Queued) {
        // A pane already being closed, as a held ⌘W asks again: the repeat
        // would only reach chasmd after the pane is gone and be refused.
        if let Some(pane) = closes(&queued.action) {
            let same = |q: &Queued| closes(&q.action) == Some(pane);
            let queued_already = (self.queued.values()).any(|queue| queue.iter().any(same));
            if queued_already || self.sent.values().any(|(_, q)| same(q)) {
                return;
            }
        }
        let queue = self.queued.entry(record(&queued.action)).or_default();
        if (queue.back()).is_some_and(|q| replaces(&queued.action, &q.action)) {
            queue.pop_back();
        }
        queue.push_back(queued);
    }

    /// Why the last close dropped since last asked for a draft that won't
    /// save went, if one did.
    pub fn take_blocked(&mut self) -> Option<&'static str> {
        self.blocked.take()
    }

    /// How many closes were dropped since last asked, their tab having
    /// changed.
    pub fn take_outdated(&mut self) -> usize {
        std::mem::take(&mut self.outdated)
    }

    /// The agent sessions the closes waiting to go would close: their
    /// drafts are saved first.
    pub fn closing(&self, view: &WorkspaceView) -> Vec<SessionId> {
        (self.queued.values().flatten())
            .flat_map(|q| closed_agents(view, &q.action))
            .collect()
    }

    /// Takes the actions to send now, with their IDs: each record's next
    /// one, if none of the record's is on its way. Worktree edits go
    /// before the worktree selection, so a worktree shows once it has
    /// what was asked of it. chasmd keeps or discards a blank tab's
    /// session by its draft, so a close waits while the draft of an agent
    /// it closes is on its way, as `readiness` tells, and is dropped if
    /// that draft won't save without the user.
    pub fn ready(
        &mut self,
        view: &WorkspaceView,
        readiness: impl Fn(SessionId) -> Readiness,
    ) -> Vec<(ActionId, Action)> {
        let mut out = Vec::new();
        let mut records: Vec<_> = self.queued.keys().cloned().collect();
        records.sort_by_key(|r| matches!(r, Record::Selection));
        for record in records {
            if self.sent.values().any(|(r, _)| *r == record) {
                continue;
            }
            let rev = match &record {
                Record::Selection => view.selection.as_ref().map(|s| s.rev),
                Record::Worktree(w) => view.layouts.get(w).map(|l| l.rev),
            };
            let queue = self.queued.get_mut(&record).expect("a queued record");
            let next = loop {
                match queue.pop_front() {
                    Some(q) if q.outdated(view) => self.outdated += 1,
                    // What the user saw moved on: they can do it again.
                    Some(q) if q.pinned.is_some_and(|pinned| rev != Some(pinned)) => {}
                    next => break next,
                }
            };
            let Some(mut next) = next else {
                continue;
            };
            let drafts = closed_agents(view, &next.action)
                .into_iter()
                .map(&readiness);
            match drafts.fold(Readiness::Ready, worst) {
                Readiness::Ready => {}
                Readiness::Waiting => {
                    queue.push_front(next);
                    continue;
                }
                Readiness::Blocked(why) => {
                    self.blocked = Some(why);
                    continue;
                }
            }
            set_base(&mut next.action, rev);
            let id = chasm_client::new_action_id();
            out.push((id, Action::Layout(next.action.clone())));
            self.sent.insert(id, (record, next));
        }
        self.queued.retain(|_, q| !q.is_empty());
        out
    }

    /// Takes an action's result. `None` if it isn't one of these, or it
    /// goes again: once, if its record moved on before it arrived.
    pub fn acked(&mut self, id: ActionId, result: &ActResult) -> Option<Outcome> {
        let (record, sent) = self.sent.remove(&id)?;
        match result {
            ActResult::Done {
                created:
                    Some(Created::Placed {
                        resource: Placed::Agent { session },
                        ..
                    }),
                ..
            } if sent.intent != AgentIntent::Chat => Some(match sent.intent {
                AgentIntent::Prefill(prefill) => Outcome::Prefill(*session, prefill),
                AgentIntent::Attach(text) => Outcome::Attach(*session, text),
                AgentIntent::NewWorktree => Outcome::OpenWorktreeForm(*session),
                _ => Outcome::Done,
            }),
            ActResult::Done { .. } => Some(Outcome::Done),
            ActResult::Rejected {
                reason: Rejection::LayoutConflict { .. },
            } if !sent.retried && sent.pinned.is_none() && !self.superseded(&record, &sent) => {
                self.queued.entry(record).or_default().push_front(Queued {
                    retried: true,
                    ..sent
                });
                None
            }
            ActResult::Rejected { reason } => Some(Outcome::Rejected {
                reason: reason.clone(),
                quiet: selects(&sent.action) || sent.pinned.is_some(),
                shows: sent.shows,
                opens: sent.opens,
                unplaced: matches!(reason, Rejection::ProfileRequired { .. })
                    .then(|| (Box::new(sent.action), sent.intent)),
            }),
        }
    }

    /// Whether a newer selection that replaces `sent` waits behind it.
    fn superseded(&self, record: &Record, sent: &Queued) -> bool {
        (self.queued.get(record))
            .is_some_and(|q| q.iter().any(|q| replaces(&q.action, &sent.action)))
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::layout::{Node, WorkspaceSelection};
    use chasm_protocol::{
        AttentionReason, EffectiveAttention, ProjectId, Row, SessionStatus, SessionSummary,
    };

    use super::*;

    fn wt(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    fn id<T: std::str::FromStr>(n: u8) -> T
    where
        T::Err: std::fmt::Debug,
    {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    fn session(n: u8) -> SessionId {
        id(n)
    }

    fn layout(
        path: &str,
        rev: u64,
        windows: &[(u8, &[(u8, Binding)])],
        active: u8,
    ) -> WorktreeLayout {
        let mut layout = WorktreeLayout::new(wt(path), LayoutRev(rev));
        for (w, leaves) in windows {
            let (first, rest) = leaves.split_first().unwrap();
            let root = rest.iter().fold(
                Node::leaf(id::<_>(first.0), first.1.clone()),
                |node, (p, b)| Node::Split {
                    divider: id::<_>(100 + p),
                    axis: chasm_protocol::layout::Axis::LeftRight,
                    ratio: chasm_protocol::layout::Ratio::HALF,
                    first: Box::new(node),
                    second: Box::new(Node::leaf(id::<_>(*p), b.clone())),
                },
            );
            layout.windows.push(Window {
                id: id::<_>(*w),
                name: None,
                root,
                selected: id::<_>(first.0),
                zoomed: false,
            });
        }
        layout.active = Some(id::<_>(active));
        layout
    }

    fn view(layouts: Vec<WorktreeLayout>, selected: Option<&str>) -> WorkspaceView {
        WorkspaceView {
            sidebar_projects: Vec::new(),
            profile: None,
            ui_state: None,
            display: None,
            config: None,
            layouts: layouts
                .into_iter()
                .map(|l| (l.worktree.clone(), l))
                .collect(),
            selection: Some(WorkspaceSelection {
                rev: LayoutRev(3),
                worktree: selected.map(wt),
            }),
        }
    }

    fn agent(n: u8) -> Binding {
        Binding::Agent {
            session: session(n),
        }
    }

    #[test]
    fn a_selection_no_longer_listed_falls_back_to_its_projects_main_checkout() {
        use crate::sidebar::model::tests::{project, worktree};
        let rows = [
            project("acme", "acme", "/work/acme"),
            worktree("acme", "/work/acme", Some("main"), true),
            worktree("acme", "/work/acme__worktrees/fix", Some("fix"), false),
            project("zed", "zed", "/work/zed"),
            worktree("zed", "/work/zed", Some("main"), true),
        ];
        let model = SidebarModel::build_placed(&rows);
        let at = |project: &str, path: &str| WorktreeRef {
            project: ProjectId(project.into()),
            path: path.into(),
        };
        let fix = at("acme", "/work/acme__worktrees/fix");
        let gone = at("acme", "/work/acme__worktrees/gone");
        assert!(listed(&model, &fix));
        assert!(!listed(&model, &gone));
        assert_eq!(fallback(&model, &gone), Some(at("acme", "/work/acme")));
        // A project that is gone too falls back to another's checkout.
        let lost = at("lost", "/work/lost");
        assert!(!listed(&model, &lost));
        assert_eq!(fallback(&model, &lost), Some(at("acme", "/work/acme")));
    }

    #[test]
    fn a_selection_is_in_the_sidebar_only_while_its_project_is_listed() {
        use crate::sidebar::focus::{FocusModel, Presentation};
        use crate::sidebar::model::tests::{project, terminal, worktree};
        let mut rows = vec![
            project("p1", "alpha", "/a"),
            worktree("p1", "/a", Some("main"), true),
            project("p2", "beta", "/b"),
            worktree("p2", "/b", Some("main"), true),
        ];
        let at = |project: &str, path: &str| WorktreeRef {
            project: ProjectId(project.into()),
            path: path.into(),
        };
        let listed_in = |model: &SidebarModel, w: &WorktreeRef| {
            in_sidebar(&FocusModel::build(model, None, Presentation::default()), w)
        };
        // Nothing runs: the sidebar lists no project.
        let model = SidebarModel::build_placed(&rows);
        assert!(!listed_in(&model, &at("p1", "/a")));
        // A shell in p1 lists p1 and not p2.
        rows.push(terminal(1, "p1", "/a", chasm_protocol::TerminalKind::Shell));
        let model = SidebarModel::build_placed(&rows);
        assert!(listed_in(&model, &at("p1", "/a")));
        assert!(!listed_in(&model, &at("p2", "/b")));
    }

    #[test]
    fn a_selection_a_profile_switch_leaves_behind_is_not_in_the_sidebar() {
        use crate::sidebar::focus::{FocusModel, Presentation};
        use crate::sidebar::model::tests::{project, terminal, worktree};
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
        assert!(in_sidebar(
            &FocusModel::build(&work, None, Presentation::default()),
            &w
        ));
        let personal = all.scoped("personal");
        assert!(!in_sidebar(
            &FocusModel::build(&personal, None, Presentation::default()),
            &w
        ));
    }

    #[test]
    fn follows_the_selection_down_to_a_pane() {
        let a = layout(
            "/a",
            1,
            &[(1, &[(1, agent(1))]), (2, &[(2, agent(2)), (3, agent(3))])],
            2,
        );
        let b = layout("/b", 4, &[(4, &[(4, agent(4))])], 4);
        let v = view(vec![a, b], Some("/a"));
        let place = selected_place(&v).unwrap();
        assert_eq!(place.worktree, wt("/a"));
        assert_eq!(place.window, id::<_>(2));
        assert_eq!(place.pane, id::<_>(2));
        assert_eq!(place.shows, Selection::Agent(session(2)));

        let found = find(&v, Selection::Agent(session(4))).unwrap();
        assert_eq!((found.worktree, found.pane), (wt("/b"), id::<_>(4)));
        assert_eq!(find(&v, Selection::Agent(session(9))), None);

        // A selected worktree without a layout, or no selection.
        assert_eq!(selected_place(&view(vec![], Some("/a"))), None);
        assert_eq!(
            selected_worktree(&view(vec![], Some("/a"))),
            Some(&wt("/a"))
        );
        assert_eq!(selected_place(&view(vec![], None)), None);
    }

    #[test]
    fn names_tabs_by_rename_then_first_agent() {
        let mut a = layout("/a", 1, &[(1, &[(1, agent(1))])], 1);
        let model = SidebarModel::default();
        // The Index hasn't named it yet.
        assert_eq!(
            tab_name(&a.windows[0], &model),
            crate::sidebar::model::UNTITLED
        );
        a.name_pane(id(1), Some("review".into())).unwrap();
        assert_eq!(tab_name(&a.windows[0], &model), "review");
        a.windows[0].name = Some("mine".into());
        let tabs = tabs(&a, &model, |_| Mark::None);
        assert_eq!(tabs[0].name, "mine");
        assert!(tabs[0].renamed && tabs[0].active);
        assert_eq!(tabs[0].number, 1);
        let shell = Binding::Terminal {
            terminal: id::<_>(50),
        };
        let mut t = layout("/a", 1, &[(1, &[(1, shell)])], 1);
        t.name_pane(id(1), Some("server".into())).unwrap();
        assert_eq!(tab_name(&t.windows[0], &model), "server");
        t.name_pane(id(1), None).unwrap();
        assert_eq!(tab_name(&t.windows[0], &model), "shell");
        let tabs = super::tabs(&t, &model, |_| Mark::Bell);
        assert_eq!(tabs[0].mark, Mark::Bell);
        assert_eq!(tabs[0].agent, None);
        assert_eq!(tabs[0].attention, None);
    }

    fn terminal(n: u8) -> Binding {
        Binding::Terminal { terminal: id(n) }
    }

    fn summary(n: u8, status: SessionStatus, cause: Option<(AttentionReason, i64)>) -> Row {
        Row::Session(SessionSummary {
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
            id: session(n),
            cwd: "/a".into(),
            project: None,
            worktree: None,
            title: Some(format!("agent {n}")),
            status,
            clock: None,
            effective_attention: cause.map(|(reason, cause_ms)| EffectiveAttention {
                rank: reason.rank(),
                reason,
                cause_id: format!("c{n}"),
                cause_ms,
            }),
            disposition: None,
            stop: None,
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
            created_ms: 0,
            changed_ms: None,
            last_activity_ms: 0,
        })
    }

    fn done() -> Option<(AttentionReason, i64)> {
        Some((AttentionReason::TurnCompleted {}, 50))
    }

    fn asks() -> Option<(AttentionReason, i64)> {
        Some((AttentionReason::Question {}, 10))
    }

    #[test]
    fn a_tab_takes_its_most_pressing_agent_hidden_or_not() {
        let idle = SessionStatus::Idle {};
        let rows = [
            summary(1, idle.clone(), done()),
            summary(2, SessionStatus::Blocked {}, asks()),
            summary(3, SessionStatus::Working {}, None),
            summary(4, idle.clone(), done()),
        ];
        let model = SidebarModel::build_placed(rows.iter());
        let mut a = layout(
            "/a",
            1,
            &[
                // An unread finish beside a question, in either order.
                (1, &[(1, agent(1)), (2, agent(2))]),
                (2, &[(3, agent(2)), (4, agent(1))]),
                // Work beside an unread finish.
                (3, &[(5, agent(3)), (6, agent(4))]),
                // Work, a finished command and a bell.
                (4, &[(7, agent(3)), (8, terminal(61)), (9, terminal(60))]),
            ],
            1,
        );
        // The question is zoomed away; the tab still shows it.
        a.windows[0].zoomed = true;
        let tabs = tabs(&a, &model, |t| match t {
            t if t == id(60) => Mark::Bell,
            t if t == id(61) => Mark::Command,
            _ => Mark::None,
        });
        let ranks: Vec<_> = tabs.iter().map(|t| t.attention).collect();
        use AttentionRank::*;
        assert_eq!(
            ranks,
            [Some(NeedsYou), Some(NeedsYou), Some(FinishedUnread), None]
        );
        let lead: Vec<_> = tabs.iter().map(|t| t.agent.as_ref().unwrap().id).collect();
        assert_eq!(lead, [session(2), session(2), session(4), session(3)]);
        assert_eq!(tabs[3].mark, Mark::Bell);
        assert_eq!(tabs[2].mark, Mark::None);
    }

    #[test]
    fn a_snoozed_agent_lends_its_tab_no_attention() {
        let mut row = summary(1, SessionStatus::Blocked {}, asks());
        if let Row::Session(s) = &mut row {
            s.disposition = Some(chasm_protocol::Disposition::Snoozed {
                until: chasm_protocol::SnoozeUntil::UntilNeeded {},
                since_ms: 0,
            });
        }
        let model = SidebarModel::build_placed([&row]);
        let a = layout("/a", 1, &[(1, &[(1, agent(1))])], 1);
        assert_eq!(tabs(&a, &model, |_| Mark::None)[0].attention, None);
    }

    #[test]
    fn visible_leaves_follow_the_split_zoom_and_overlays() {
        let a = layout(
            "/a",
            1,
            &[(1, &[(1, agent(1)), (2, terminal(60)), (3, agent(3))])],
            1,
        );
        let mut window = a.windows[0].clone();
        window.selected = id(2);
        let all = vec![
            Selection::Agent(session(1)),
            Selection::Terminal(id(60)),
            Selection::Agent(session(3)),
        ];
        // Read-only split panes show beside the selected one.
        assert_eq!(
            visible_leaves(Some(&window), None, Overlay::None, true),
            all
        );
        // Zoomed, only the selected pane.
        window.zoomed = true;
        assert_eq!(
            visible_leaves(Some(&window), None, Overlay::None, true),
            [Selection::Terminal(id(60))]
        );
        window.zoomed = false;
        // A window that isn't key, or is off screen, shows nothing.
        assert!(visible_leaves(Some(&window), None, Overlay::None, false).is_empty());
        // A sheet covers everything; the popup shows only its terminal,
        // once it has one.
        assert!(visible_leaves(Some(&window), None, Overlay::Sheet, true).is_empty());
        assert!(visible_leaves(Some(&window), None, Overlay::Popup(None), true).is_empty());
        assert_eq!(
            visible_leaves(Some(&window), None, Overlay::Popup(Some(id(61))), true),
            [Selection::Terminal(id(61))]
        );
        // What shows by itself hides the tab.
        let loose = Selection::Agent(session(9));
        assert_eq!(
            visible_leaves(Some(&window), Some(loose), Overlay::None, true),
            [loose]
        );
        assert!(visible_leaves(None, None, Overlay::None, true).is_empty());
    }

    fn select_tab(path: &str, w: u8) -> LayoutAction {
        LayoutAction::SelectTab {
            target: target(&wt(path)),
            window: id::<_>(w),
        }
    }

    #[test]
    fn sends_one_action_per_record_with_its_latest_revision() {
        let mut ops = LayoutOps::default();
        let a = layout("/a", 7, &[(1, &[(1, agent(1))])], 1);
        let mut v = view(vec![a], Some("/a"));
        ops.push(select_tab("/a", 1));
        ops.push(LayoutAction::SelectWorktree {
            worktree: wt("/a"),
            base_rev: None,
        });
        let sent = ops.ready(&v, |_| Readiness::Ready);
        assert_eq!(sent.len(), 2);
        let tab = sent
            .iter()
            .find(|(_, a)| matches!(a, Action::Layout(LayoutAction::SelectTab { .. })))
            .unwrap();
        let Action::Layout(LayoutAction::SelectTab { target, .. }) = &tab.1 else {
            unreachable!()
        };
        assert_eq!(target.base_rev, Some(LayoutRev(7)));
        let selection = sent
            .iter()
            .find(|(_, a)| matches!(a, Action::Layout(LayoutAction::SelectWorktree { .. })))
            .unwrap();
        let Action::Layout(LayoutAction::SelectWorktree { base_rev, .. }) = &selection.1 else {
            unreachable!()
        };
        assert_eq!(*base_rev, Some(LayoutRev(3)));

        // Two more selections of /a wait for the first; the newer wins.
        ops.push(select_tab("/a", 2));
        ops.push(select_tab("/a", 3));
        assert!(ops.ready(&v, |_| Readiness::Ready).is_empty());
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        assert_eq!(ops.acked(tab.0, &done), Some(Outcome::Done));
        v.layouts.get_mut(&wt("/a")).unwrap().rev = LayoutRev(8);
        let next = ops.ready(&v, |_| Readiness::Ready);
        assert_eq!(next.len(), 1);
        let Action::Layout(LayoutAction::SelectTab { target, window }) = &next[0].1 else {
            panic!("{next:?}")
        };
        assert_eq!((target.base_rev, *window), (Some(LayoutRev(8)), id::<_>(3)));

        // A conflict sends it again once, with the newer revision.
        let conflict = ActResult::Rejected {
            reason: Rejection::LayoutConflict {
                current: Some(LayoutRev(9)),
            },
        };
        assert_eq!(ops.acked(next[0].0, &conflict), None);
        v.layouts.get_mut(&wt("/a")).unwrap().rev = LayoutRev(9);
        let again = ops.ready(&v, |_| Readiness::Ready);
        let Action::Layout(LayoutAction::SelectTab { target, .. }) = &again[0].1 else {
            panic!()
        };
        assert_eq!(target.base_rev, Some(LayoutRev(9)));
        assert_eq!(
            ops.acked(again[0].0, &conflict),
            Some(Outcome::Rejected {
                reason: Rejection::LayoutConflict {
                    current: Some(LayoutRev(9))
                },
                quiet: true,
                shows: None,
                opens: None,
                unplaced: None,
            })
        );
        // Not one of these.
        assert_eq!(ops.acked(chasm_client::new_action_id(), &done), None);
    }

    #[test]
    fn a_refused_show_names_what_it_was_to_show() {
        // An agent no pane shows, in a worktree chasmd no longer finds.
        let mut ops = LayoutOps::default();
        let v = view(vec![], None);
        let open = LayoutAction::OpenAgent {
            target: target(&wt("/gone")),
            session: id::<_>(7),
        };
        ops.push_showing(open, Selection::Agent(id::<_>(7)), None);
        let sent = ops.ready(&v, |_| Readiness::Ready);
        let refused = ActResult::Rejected {
            reason: Rejection::NotFound {},
        };
        assert_eq!(
            ops.acked(sent[0].0, &refused),
            Some(Outcome::Rejected {
                reason: Rejection::NotFound {},
                quiet: false,
                shows: Some(Selection::Agent(id::<_>(7))),
                opens: None,
                unplaced: None,
            })
        );
    }

    #[test]
    fn edits_a_worktree_before_selecting_it() {
        let mut ops = LayoutOps::default();
        let v = view(vec![layout("/a", 1, &[(1, &[(1, agent(1))])], 1)], None);
        for _ in 0..8 {
            ops.push(LayoutAction::SelectWorktree {
                worktree: wt("/a"),
                base_rev: None,
            });
            ops.push(select_tab("/a", 1));
            let sent = ops.ready(&v, |_| Readiness::Ready);
            assert!(matches!(
                sent[1].1,
                Action::Layout(LayoutAction::SelectWorktree { .. })
            ));
            let done = ActResult::Done {
                created: None,
                draft_rev: None,
            };
            for (id, _) in sent {
                ops.acked(id, &done);
            }
        }
    }

    #[test]
    fn keeps_a_pane_selection_behind_a_tab_selection() {
        let mut ops = LayoutOps::default();
        let v = view(vec![layout("/a", 1, &[(1, &[(1, agent(1))])], 1)], None);
        ops.push(select_tab("/a", 1));
        let first = ops.ready(&v, |_| Readiness::Ready);
        ops.push(LayoutAction::SelectPane {
            target: target(&wt("/a")),
            window: id::<_>(2),
            pane: id::<_>(5),
        });
        ops.push(select_tab("/a", 3));
        let conflict = ActResult::Rejected {
            reason: Rejection::LayoutConflict { current: None },
        };
        // The first is outdated by the two waiting: it isn't sent again.
        assert!(matches!(
            ops.acked(first[0].0, &conflict),
            Some(Outcome::Rejected { quiet: true, .. })
        ));
        let pane = ops.ready(&v, |_| Readiness::Ready);
        assert!(matches!(
            pane[0].1,
            Action::Layout(LayoutAction::SelectPane { .. })
        ));
    }

    #[test]
    fn a_pane_selection_shows_until_chasmd_answers() {
        let mut ops = LayoutOps::default();
        let v = view(vec![layout("/a", 1, &[(1, &[(1, agent(1))])], 1)], None);
        let pick = |pane: u8| LayoutAction::SelectPane {
            target: target(&wt("/a")),
            window: id::<_>(1),
            pane: id::<_>(pane),
        };
        assert_eq!(ops.selecting_pane(&wt("/a")), None);
        ops.push(pick(2));
        let sent = ops.ready(&v, |_| Readiness::Ready);
        assert_eq!(ops.selecting_pane(&wt("/a")), Some((id(1), id(2))));
        assert_eq!(ops.selecting_pane(&wt("/b")), None);
        // The newest pick, waiting behind the one on its way, shows.
        ops.push(pick(3));
        assert_eq!(ops.selecting_pane(&wt("/a")), Some((id(1), id(3))));
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        ops.acked(sent[0].0, &done);
        let sent = ops.ready(&v, |_| Readiness::Ready);
        assert_eq!(ops.selecting_pane(&wt("/a")), Some((id(1), id(3))));
        let refused = ActResult::Rejected {
            reason: Rejection::NotFound {},
        };
        ops.acked(sent[0].0, &refused);
        assert_eq!(ops.selecting_pane(&wt("/a")), None);
    }

    #[test]
    fn a_tab_keeps_the_pane_picked_in_it_when_another_tabs_is_picked() {
        let mut ops = LayoutOps::default();
        let windows: &[(u8, &[(u8, Binding)])] =
            &[(1, &[(1, agent(1)), (2, agent(2))]), (2, &[(3, agent(3))])];
        let a = layout("/a", 1, windows, 2);
        let v = view(vec![a.clone()], None);
        let pick = |window: u8, pane: u8| LayoutAction::SelectPane {
            target: target(&wt("/a")),
            window: id::<_>(window),
            pane: id::<_>(pane),
        };
        ops.push(select_tab("/a", 1));
        ops.ready(&v, |_| Readiness::Ready);
        ops.push(pick(1, 2));
        ops.push(pick(2, 3));
        ops.push(select_tab("/a", 1));
        let shown = ops.picked(&a);
        assert_eq!(shown.active, Some(id::<_>(1)));
        assert_eq!(shown.window(id(1)).unwrap().selected, id(2));
        assert_eq!(ops.picked_view(&v).layouts[&wt("/a")], *shown);
    }

    #[test]
    fn a_picked_tab_and_worktree_show_until_chasmd_answers() {
        let mut ops = LayoutOps::default();
        let a = layout("/a", 1, &[(1, &[(1, agent(1))]), (2, &[(2, agent(2))])], 1);
        let v = view(vec![a.clone()], None);
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        ops.push(select_tab("/a", 2));
        let sent = ops.ready(&v, |_| Readiness::Ready);
        assert_eq!(ops.picked(&a).active, Some(id::<_>(2)));
        // The newest wins, and one that is gone picks nothing.
        ops.push(select_tab("/a", 1));
        assert_eq!(ops.picked(&a).active, Some(id::<_>(1)));
        ops.push(select_tab("/a", 9));
        assert_eq!(ops.picked(&a).active, Some(id::<_>(2)));
        ops.acked(sent[0].0, &done);
        assert_eq!(ops.picked(&a).active, a.active);

        // A worktree still getting an agent's tab shows once it has it.
        let mut ops = LayoutOps::default();
        ops.push(LayoutAction::OpenAgent {
            target: target(&wt("/a")),
            session: session(3),
        });
        ops.push(LayoutAction::SelectWorktree {
            worktree: wt("/a"),
            base_rev: None,
        });
        assert_eq!(ops.picked_worktree(), None);
        let sent = ops.ready(&v, |_| Readiness::Ready);
        assert_eq!(ops.picked_worktree(), None);
        assert!(ops.moves_selection(sent[0].0));
        ops.acked(sent[0].0, &done);
        assert_eq!(ops.picked_worktree(), Some(&wt("/a")));
        ops.acked(sent[1].0, &done);
        assert_eq!(ops.picked_worktree(), None);
    }

    #[test]
    fn drops_a_close_whose_tab_changed() {
        let mut ops = LayoutOps::default();
        let mut v = view(vec![layout("/a", 1, &[(1, &[(1, agent(1))])], 1)], None);
        ops.push(select_tab("/a", 1));
        let first = ops.ready(&v, |_| Readiness::Ready);
        ops.push_close(target(&wt("/a")), id::<_>(1), vec![id::<_>(1)]);
        // A pane split into the tab meanwhile.
        v = view(
            vec![layout("/a", 2, &[(1, &[(1, agent(1)), (2, agent(2))])], 1)],
            None,
        );
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        ops.acked(first[0].0, &done);
        assert!(ops.ready(&v, |_| Readiness::Ready).is_empty());
        assert_eq!(ops.take_outdated(), 1);
        assert_eq!(ops.take_outdated(), 0);

        // Panes that only swapped places are the same tab.
        ops.push_close(target(&wt("/a")), id::<_>(1), vec![id::<_>(2), id::<_>(1)]);
        assert_eq!(ops.ready(&v, |_| Readiness::Ready).len(), 1);
    }

    #[test]
    fn a_close_waits_for_the_drafts_of_the_agents_it_closes() {
        let mut ops = LayoutOps::default();
        let v = view(
            vec![layout("/a", 1, &[(1, &[(1, agent(1)), (2, agent(2))])], 1)],
            None,
        );
        let close_pane = |pane: u8| LayoutAction::ClosePane {
            target: target(&wt("/a")),
            window: id::<_>(1),
            pane: id::<_>(pane),
        };
        ops.push(close_pane(2));
        assert_eq!(ops.closing(&v), [session(2)]);
        // Another agent's draft doesn't hold it.
        let saving = |s: SessionId| {
            if s == session(1) {
                Readiness::Waiting
            } else {
                Readiness::Ready
            }
        };
        assert_eq!(ops.ready(&v, saving).len(), 1);

        ops.push_close(target(&wt("/a")), id::<_>(1), vec![id::<_>(1), id::<_>(2)]);
        assert_eq!(ops.closing(&v), [session(1), session(2)]);
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        let sent = ops.ready(&v, |_| Readiness::Ready);
        assert!(sent.is_empty(), "behind the pane's close");
        let (id, _) = ops.sent.iter().next().map(|(id, q)| (*id, q)).unwrap();
        ops.acked(id, &done);
        // Held while agent 1's draft is on its way, then sent.
        assert!(ops.ready(&v, saving).is_empty());
        assert!(ops.ready(&v, saving).is_empty());
        let sent = ops.ready(&v, |_| Readiness::Ready);
        assert!(matches!(
            &sent[..],
            [(_, Action::Layout(LayoutAction::CloseTab { .. }))]
        ));
        assert!(ops.closing(&v).is_empty());

        // A draft that won't save drops it, saying why.
        ops.acked(sent[0].0, &done);
        ops.push(close_pane(1));
        let blocked = |_| Readiness::Blocked("its draft couldn't be saved");
        assert!(ops.ready(&v, blocked).is_empty());
        assert_eq!(ops.take_blocked(), Some("its draft couldn't be saved"));
        assert!(ops.closing(&v).is_empty());
        assert_eq!(ops.take_blocked(), None);
    }

    #[test]
    fn a_newer_pick_drops_waiting_selections_and_names_those_sent() {
        let mut ops = LayoutOps::default();
        let v = view(
            vec![
                layout("/a", 1, &[(1, &[(1, agent(1))])], 1),
                layout("/b", 2, &[(2, &[(2, agent(2))])], 2),
            ],
            None,
        );
        ops.push(select_tab("/a", 1));
        let sent = ops.ready(&v, |_| Readiness::Ready);
        ops.push(select_tab("/a", 1));
        ops.push(select_tab("/b", 2));
        assert_eq!(ops.supersede_selections(), vec![sent[0].0]);
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        ops.acked(sent[0].0, &done);
        assert!(ops.ready(&v, |_| Readiness::Ready).is_empty());
        assert!(ops.supersede_selections().is_empty());
    }

    #[test]
    fn a_repeated_close_of_a_pane_goes_once() {
        let mut ops = LayoutOps::default();
        let v = view(
            vec![layout("/a", 1, &[(1, &[(1, agent(1)), (2, agent(2))])], 1)],
            None,
        );
        let close = |pane: u8| LayoutAction::ClosePane {
            target: target(&wt("/a")),
            window: id::<_>(1),
            pane: id::<_>(pane),
        };
        ops.push(close(1));
        let first = ops.ready(&v, |_| Readiness::Ready);
        assert_eq!(first.len(), 1);
        // Key repeats while it is on its way, and while it waits.
        ops.push(close(1));
        ops.push(close(2));
        ops.push(close(2));
        assert!(ops.ready(&v, |_| Readiness::Ready).is_empty());
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        ops.acked(first[0].0, &done);
        let next = ops.ready(&v, |_| Readiness::Ready);
        assert_eq!(next.len(), 1);
        assert!(matches!(
            &next[0].1,
            Action::Layout(LayoutAction::ClosePane { pane, .. }) if *pane == id::<_>(2)
        ));
        ops.acked(next[0].0, &done);
        assert!(ops.ready(&v, |_| Readiness::Ready).is_empty());
    }

    #[test]
    fn a_pinned_ratio_goes_only_against_the_revision_it_saw() {
        let mut ops = LayoutOps::default();
        let mut v = view(
            vec![layout("/a", 4, &[(1, &[(1, agent(1)), (2, agent(2))])], 1)],
            None,
        );
        let ratio = |permille| LayoutAction::SetRatio {
            target: target(&wt("/a")),
            window: id::<_>(1),
            divider: id::<_>(102),
            ratio: chasm_protocol::layout::Ratio::clamped(permille),
        };
        // Behind another edit of the record, which moves it on: dropped.
        ops.push(select_tab("/a", 1));
        let first = ops.ready(&v, |_| Readiness::Ready);
        ops.push_pinned(ratio(300), LayoutRev(4));
        assert!(ops.ready(&v, |_| Readiness::Ready).is_empty());
        v.layouts.get_mut(&wt("/a")).unwrap().rev = LayoutRev(5);
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        ops.acked(first[0].0, &done);
        assert!(ops.ready(&v, |_| Readiness::Ready).is_empty());
        assert_eq!(ops.take_outdated(), 0);

        // At its revision it goes with it, and a conflict isn't retried.
        ops.push_pinned(ratio(300), LayoutRev(5));
        let sent = ops.ready(&v, |_| Readiness::Ready);
        let Action::Layout(LayoutAction::SetRatio { target, .. }) = &sent[0].1 else {
            panic!("{sent:?}")
        };
        assert_eq!(target.base_rev, Some(LayoutRev(5)));
        assert!(ops.busy(&wt("/a")));
        assert!(!ops.busy(&wt("/b")));
        let conflict = ActResult::Rejected {
            reason: Rejection::LayoutConflict {
                current: Some(LayoutRev(6)),
            },
        };
        assert!(matches!(
            ops.acked(sent[0].0, &conflict),
            Some(Outcome::Rejected { quiet: true, .. })
        ));
        v.layouts.get_mut(&wt("/a")).unwrap().rev = LayoutRev(6);
        assert!(ops.ready(&v, |_| Readiness::Ready).is_empty());
        assert!(!ops.busy(&wt("/a")));
    }

    #[test]
    fn a_worktree_without_a_layout_is_named_without_a_revision() {
        let mut ops = LayoutOps::default();
        ops.push(LayoutAction::CloseTab {
            target: target(&wt("/gone")),
            window: id::<_>(1),
        });
        let sent = ops.ready(&view(vec![], None), |_| Readiness::Ready);
        let Action::Layout(LayoutAction::CloseTab { target, .. }) = &sent[0].1 else {
            panic!()
        };
        assert_eq!(target.base_rev, None);
    }
}
