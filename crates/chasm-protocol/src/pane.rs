//! A worktree read for scripts and the same projection in placement receipts.
use crate::layout::{Axis, Binding, Focus, Node, Ratio, Side, WorktreeLayout};
use crate::{TerminalLifecycle, WorktreeRef};
use chasm_model::{Harness, PaneId, RunSeq, SessionId, TerminalId, WindowId};
use serde::{Deserialize, Serialize};

pub const FALLBACKS: [Harness; 5] = [
    Harness::Claude,
    Harness::Codex,
    Harness::Pi,
    Harness::Agy,
    Harness::OpenCode,
];

/// What a new session runs when nothing else chooses, of those `ready`
/// says can run: `last`, its project's last harness, if `order` offers
/// it, else the first `order` offers, else the first of [`FALLBACKS`].
/// `order` is `agents.order`; `None` offers every harness in
/// [`FALLBACKS`] order. A harness it leaves out is picked only when none
/// it offers can run.
pub fn ready_harness(
    last: Option<Harness>,
    order: Option<&[Harness]>,
    ready: impl Fn(Harness) -> bool,
) -> Option<Harness> {
    let offered = |h: &Harness| order.is_none_or(|o| o.contains(h));
    last.filter(offered)
        .into_iter()
        .chain(order.unwrap_or(&FALLBACKS).iter().copied())
        .chain(FALLBACKS)
        .find(|h| ready(*h))
}

/// The harness `ready_harness` would pick if every one could run.
pub fn first_harness(last: Option<Harness>, order: Option<&[Harness]>) -> Harness {
    ready_harness(last, order, |_| true).unwrap_or(FALLBACKS[0])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub layout: WorktreeLayout,
    pub focus: Focus,
    pub active: bool,
    pub terminals: Vec<Run>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub terminal: TerminalId,
    pub run: RunSeq,
    pub command: bool,
    pub lifecycle: TerminalLifecycle,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub axis: Axis,
    pub side: Side,
    pub ratio: Ratio,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub worktree: WorktreeRef,
    pub window: WindowId,
    pub pane: PaneId,
    pub name: Option<String>,
    pub session: Option<SessionId>,
    pub terminal: Option<Run>,
    pub selected: bool,
    pub active_tab: bool,
    pub active_worktree: bool,
    pub zoomed: bool,
    pub path: Vec<Step>,
    pub parked: Option<(PaneId, WindowId)>,
}

impl Row {
    pub fn project(
        layout: &WorktreeLayout,
        pane: PaneId,
        active: bool,
        terminals: &[Run],
    ) -> Option<Self> {
        let w = layout.containing(pane).ok()?;
        let mut path = vec![];
        let mut node = &w.root;
        while let Node::Split {
            axis,
            ratio,
            first,
            second,
            ..
        } = node
        {
            let side = if first.binding(pane).is_some() {
                node = first;
                Side::Before
            } else {
                node = second;
                Side::After
            };
            path.push(Step {
                axis: *axis,
                side,
                ratio: *ratio,
            });
        }
        let (session, terminal) = match node.binding(pane)? {
            Binding::Agent { session } => (Some(*session), None),
            Binding::Terminal { terminal } => (
                None,
                Some(terminals.iter().find(|t| t.terminal == *terminal)?.clone()),
            ),
        };
        Some(Self {
            worktree: layout.worktree.clone(),
            window: w.id,
            pane,
            name: node.pane_name(pane).map(str::to_owned),
            session,
            terminal,
            selected: w.selected == pane,
            active_tab: layout.active == Some(w.id),
            active_worktree: active,
            zoomed: w.zoomed,
            path,
            parked: None,
        })
    }
}

/// A private caller credential. Debug output must never include it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token(pub String);
impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    pub name: String,
    pub expected: chasm_model::config::Script,
    pub worktree: WorktreeRef,
    pub window: WindowId,
    pub pane: PaneId,
    pub binding: Binding,
    pub profile: String,
}
