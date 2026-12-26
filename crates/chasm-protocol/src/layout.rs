//! Window layouts: each worktree's numbered tabs and their split trees, as
//! chasmd stores them and publishes them on the `Workspace` topic, and the
//! layout actions that edit them.
//!
//! A worktree's [`WorktreeLayout`] lists its windows (tabs) in order; a
//! tab's number is its position from 1. Each [`Window`] holds a binary tree
//! of [`Node`]s whose leaves bind an agent session or a terminal. A binding
//! appears at most once in the whole workspace. Removing a leaf promotes its
//! sibling, and removing a window's last leaf removes the window.
//!
//! The operations here are pure and check everything they need before they
//! change anything, so an edit that fails leaves the layout as it was.
//! Callers allocate IDs and pass them in; uniqueness across worktrees,
//! revisions and what a binding refers to are the caller's to check
//! ([`validate_workspace`] checks the first).

use std::collections::HashSet;
use std::fmt;

use chasm_model::{DividerId, Harness, PaneId, RunSeq, SessionId, TerminalId, WindowId};
use serde::{Deserialize, Serialize};

use crate::index::WorktreeRef;

/// Splits on the way from a window's root to any leaf. It keeps rectangle
/// arithmetic exact (see [`Rect`]) and a published tree far inside the JSON
/// decoder's nesting limit.
pub const MAX_DEPTH: usize = 12;
/// Leaves in one window.
pub const MAX_PANES: usize = 32;
/// Windows in one worktree.
pub const MAX_WINDOWS: usize = 64;
/// Bytes in a window's name.
pub const MAX_NAME: usize = 200;

/// A layout record's revision. chasmd raises it with every committed change
/// to the record and never reuses one for the same key, even after the
/// record is removed and made again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LayoutRev(pub u64);

/// The first child's share of a split, in permille, within
/// [`Ratio::MIN`]`..=`[`Ratio::MAX`]. Decoding rejects a value outside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct Ratio(u16);

impl Ratio {
    pub const MIN: Ratio = Ratio(100);
    pub const MAX: Ratio = Ratio(900);
    /// A new split's ratio.
    pub const HALF: Ratio = Ratio(500);
    /// One resize step.
    pub const STEP: i32 = 40;

    pub const fn new(permille: u16) -> Option<Ratio> {
        if permille >= Self::MIN.0 && permille <= Self::MAX.0 {
            Some(Ratio(permille))
        } else {
            None
        }
    }

    /// The nearest ratio to `permille`.
    pub fn clamped(permille: i32) -> Ratio {
        Ratio(permille.clamp(i32::from(Self::MIN.0), i32::from(Self::MAX.0)) as u16)
    }

    /// This ratio moved by `delta` permille, clamped.
    pub fn moved(self, delta: i32) -> Ratio {
        Self::clamped(i32::from(self.0).saturating_add(delta))
    }

    /// The first child's share given the share of the child at `side`.
    pub fn first(self, side: Side) -> Self {
        match side {
            Side::Before => self,
            Side::After => Self(1000 - self.0),
        }
    }

    pub const fn get(self) -> u16 {
        self.0
    }
}

impl TryFrom<u16> for Ratio {
    type Error = String;
    fn try_from(permille: u16) -> Result<Self, String> {
        Ratio::new(permille).ok_or_else(|| format!("ratio {permille} is outside 100..=900"))
    }
}

impl From<Ratio> for u16 {
    fn from(r: Ratio) -> u16 {
        r.0
    }
}

/// How a split divides its space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Axis {
    /// The first child is left of the second.
    LeftRight,
    /// The first child is above the second.
    TopBottom,
}

/// Where a split puts the new leaf beside the one it splits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    /// Left of or above it: the new leaf is the first child.
    Before,
    /// Right of or below it: the new leaf is the second child.
    After,
}

/// A direction to split a pane or move the selection in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    /// The axis a divider must have to move this way.
    pub fn axis(self) -> Axis {
        match self {
            Direction::Left | Direction::Right => Axis::LeftRight,
            Direction::Up | Direction::Down => Axis::TopBottom,
        }
    }
}

/// What a leaf shows. Bindings are unique across the workspace; an agent's
/// state and a terminal's current run come from the `Index` topic, which
/// may arrive before or after the layout that names them.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Binding {
    Agent { session: SessionId },
    Terminal { terminal: TerminalId },
}

/// A window's split tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Node {
    Leaf {
        pane: PaneId,
        binding: Binding,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Split {
        divider: DividerId,
        axis: Axis,
        ratio: Ratio,
        first: Box<Node>,
        second: Box<Node>,
    },
}

/// A tree without its panes and shares. Splits of one axis nested in each
/// other are one row, so three equal columns are the same however they
/// were split.
#[derive(PartialEq, Eq)]
enum Arrangement {
    Pane,
    Row(Axis, Vec<Arrangement>),
}

/// The first pane's share of the tab in the main-left and main-top presets.
const MAIN_SHARE: Ratio = Ratio(600);

/// Joins `parts` along `axis` in equal shares, taking a divider for each
/// split. Halving keeps the tree shallow and every ratio in range.
fn evenly(
    axis: Axis,
    mut parts: Vec<Node>,
    dividers: &mut impl Iterator<Item = DividerId>,
) -> Node {
    let n = parts.len();
    if n == 1 {
        return parts.remove(0);
    }
    let rest = parts.split_off(n / 2);
    Node::Split {
        divider: dividers.next().expect("one divider fewer than leaves"),
        axis,
        ratio: Ratio::clamped((n / 2 * 1000 / n) as i32),
        first: Box::new(evenly(axis, parts, dividers)),
        second: Box::new(evenly(axis, rest, dividers)),
    }
}

/// The presets [`WorktreeLayout::next_layout`] goes through, for two or
/// more `leaves` and one divider fewer: side by side, stacked, main left,
/// main top and grid, without those that come out as an earlier one.
fn presets(leaves: &[Node], dividers: &[DividerId]) -> Vec<Node> {
    use Axis::{LeftRight, TopBottom};
    let even = |axis| evenly(axis, leaves.to_vec(), &mut dividers.iter().copied());
    let main = |axis, others| {
        let mut dividers = dividers.iter().copied();
        Node::Split {
            divider: dividers.next().expect("two leaves have a divider"),
            axis,
            ratio: MAIN_SHARE,
            first: Box::new(leaves[0].clone()),
            second: Box::new(evenly(others, leaves[1..].to_vec(), &mut dividers)),
        }
    };
    let grid = || {
        // At least as many columns as rows, and the first rows are the
        // fuller ones.
        let n = leaves.len();
        let columns = (1..).find(|c| c * c >= n).expect("some square is larger");
        let rows = n.div_ceil(columns);
        let mut dividers = dividers.iter().copied();
        let mut left = leaves;
        let rows = (0..rows)
            .map(|row| {
                let (these, rest) = left.split_at(left.len().div_ceil(rows - row));
                left = rest;
                evenly(LeftRight, these.to_vec(), &mut dividers)
            })
            .collect();
        evenly(TopBottom, rows, &mut dividers)
    };
    let mut out: Vec<Node> = Vec::new();
    for preset in [
        even(LeftRight),
        even(TopBottom),
        main(LeftRight, TopBottom),
        main(TopBottom, LeftRight),
        grid(),
    ] {
        let arrangement = preset.arrangement();
        if out.iter().all(|p| p.arrangement() != arrangement) {
            out.push(preset);
        }
    }
    out
}

/// A window's place in a logical square of side [`Rect::UNIT`]. Every split
/// cuts its rectangle at an exact integer, both children share the cut, and
/// the leaves of a tree tile the square.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x0: u128,
    pub y0: u128,
    pub x1: u128,
    pub y1: u128,
}

impl Rect {
    /// 1000^[`MAX_DEPTH`]: a side cut by at most `MAX_DEPTH` permille ratios
    /// stays a whole number.
    pub const UNIT: u128 = 1_000_000_000_000_000_000_000_000_000_000_000_000;

    pub const WHOLE: Rect = Rect {
        x0: 0,
        y0: 0,
        x1: Self::UNIT,
        y1: Self::UNIT,
    };

    fn cut(self, axis: Axis, ratio: Ratio) -> (Rect, Rect) {
        let r = u128::from(ratio.get());
        match axis {
            Axis::LeftRight => {
                let at = self.x0 + (self.x1 - self.x0) / 1000 * r;
                (Rect { x1: at, ..self }, Rect { x0: at, ..self })
            }
            Axis::TopBottom => {
                let at = self.y0 + (self.y1 - self.y0) / 1000 * r;
                (Rect { y1: at, ..self }, Rect { y0: at, ..self })
            }
        }
    }
}

/// The outcome of taking a leaf out of a subtree.
enum Taken {
    /// The leaf isn't in it; here it is back.
    Absent(Node),
    Removed {
        /// The subtree without the leaf; `None` if it was the leaf.
        rest: Option<Node>,
        binding: Binding,
        /// The leaf that took its place in leaf order: the nearest leaf of
        /// the promoted sibling. `None` while `rest` is.
        next: Option<PaneId>,
    },
}

impl Node {
    pub fn leaf(pane: PaneId, binding: Binding) -> Node {
        Node::Leaf {
            pane,
            binding,
            name: None,
        }
    }

    /// The leaves in order, first child before second: the cycle order.
    pub fn leaves(&self) -> Vec<(PaneId, &Binding)> {
        let mut out = Vec::new();
        self.visit(&mut |leaf| {
            if let Node::Leaf { pane, binding, .. } = leaf {
                out.push((*pane, binding));
            }
        });
        out
    }

    /// Rewrites the leaves, in leaf order, with `f`'s reordering of them;
    /// the splits, their dividers and ratios stay where they are.
    fn permute_leaves(&mut self, f: impl FnOnce(&mut [Node])) {
        let mut leaves = Vec::new();
        self.visit(&mut |leaf| leaves.push(leaf.clone()));
        f(&mut leaves);
        self.put_leaves(&mut leaves.into_iter());
    }

    fn put_leaves(&mut self, leaves: &mut impl Iterator<Item = Node>) {
        match self {
            Node::Leaf { .. } => *self = leaves.next().expect("one leaf per position"),
            Node::Split { first, second, .. } => {
                first.put_leaves(leaves);
                second.put_leaves(leaves);
            }
        }
    }

    fn visit<'a>(&'a self, f: &mut impl FnMut(&'a Node)) {
        match self {
            Node::Leaf { .. } => f(self),
            Node::Split { first, second, .. } => {
                first.visit(f);
                second.visit(f);
            }
        }
    }

    pub fn pane_name(&self, id: PaneId) -> Option<&str> {
        match self {
            Node::Leaf { pane, name, .. } => name.as_deref().filter(|_| *pane == id),
            Node::Split { first, second, .. } => {
                first.pane_name(id).or_else(|| second.pane_name(id))
            }
        }
    }

    fn each_divider(&self, f: &mut impl FnMut(DividerId)) {
        if let Node::Split {
            divider,
            first,
            second,
            ..
        } = self
        {
            f(*divider);
            first.each_divider(f);
            second.each_divider(f);
        }
    }

    pub fn binding(&self, pane: PaneId) -> Option<&Binding> {
        match self {
            Node::Leaf {
                pane: p, binding, ..
            } => (*p == pane).then_some(binding),
            Node::Split { first, second, .. } => {
                first.binding(pane).or_else(|| second.binding(pane))
            }
        }
    }

    /// How the splits arrange the leaves, whichever panes, shares and
    /// nesting they have.
    fn arrangement(&self) -> Arrangement {
        let Node::Split {
            axis,
            first,
            second,
            ..
        } = self
        else {
            return Arrangement::Pane;
        };
        let mut parts = Vec::new();
        for half in [first, second] {
            match half.arrangement() {
                Arrangement::Row(a, inner) if a == *axis => parts.extend(inner),
                part => parts.push(part),
            }
        }
        Arrangement::Row(*axis, parts)
    }

    /// Splits on the longest way from here to a leaf.
    pub fn depth(&self) -> usize {
        match self {
            Node::Leaf { .. } => 0,
            Node::Split { first, second, .. } => 1 + first.depth().max(second.depth()),
        }
    }

    /// Splits on the way from here to `pane`.
    fn depth_of(&self, pane: PaneId) -> Option<usize> {
        match self {
            Node::Leaf { pane: p, .. } => (*p == pane).then_some(0),
            Node::Split { first, second, .. } => first
                .depth_of(pane)
                .or_else(|| second.depth_of(pane))
                .map(|d| d + 1),
        }
    }

    fn first_leaf(&self) -> PaneId {
        match self {
            Node::Leaf { pane, .. } => *pane,
            Node::Split { first, .. } => first.first_leaf(),
        }
    }

    fn last_leaf(&self) -> PaneId {
        match self {
            Node::Leaf { pane, .. } => *pane,
            Node::Split { second, .. } => second.last_leaf(),
        }
    }

    fn leaf_mut(&mut self, pane: PaneId) -> Option<&mut Node> {
        match self {
            Node::Leaf { pane: p, .. } if *p == pane => Some(self),
            Node::Leaf { .. } => None,
            Node::Split { first, second, .. } => match first.leaf_mut(pane) {
                Some(n) => Some(n),
                None => second.leaf_mut(pane),
            },
        }
    }

    fn ratio_mut(&mut self, id: DividerId) -> Option<&mut Ratio> {
        match self {
            Node::Leaf { .. } => None,
            Node::Split {
                divider,
                ratio,
                first,
                second,
                ..
            } => {
                if *divider == id {
                    Some(ratio)
                } else {
                    match first.ratio_mut(id) {
                        Some(r) => Some(r),
                        None => second.ratio_mut(id),
                    }
                }
            }
        }
    }

    /// Replaces leaf `pane` by a split of it and a new leaf at `side`, at
    /// [`Ratio::HALF`]. Unchecked: the caller checks IDs and limits.
    fn split_leaf(&mut self, pane: PaneId, new: Node, divider: DividerId, axis: Axis, side: Side) {
        let leaf = self.leaf_mut(pane).expect("the caller found the leaf");
        let old = std::mem::replace(leaf, new.clone());
        let (first, second) = match side {
            Side::Before => (new, old),
            Side::After => (old, new),
        };
        *leaf = Node::Split {
            divider,
            axis,
            ratio: Ratio::HALF,
            first: Box::new(first),
            second: Box::new(second),
        };
    }

    fn take(self, pane: PaneId) -> Taken {
        match self {
            Node::Leaf {
                pane: p, binding, ..
            } if p == pane => Taken::Removed {
                rest: None,
                binding,
                next: None,
            },
            leaf @ Node::Leaf { .. } => Taken::Absent(leaf),
            Node::Split {
                divider,
                axis,
                ratio,
                first,
                second,
            } => {
                let split = |first, second| Node::Split {
                    divider,
                    axis,
                    ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                };
                match first.take(pane) {
                    Taken::Removed {
                        rest: None,
                        binding,
                        ..
                    } => Taken::Removed {
                        next: Some(second.first_leaf()),
                        rest: Some(*second),
                        binding,
                    },
                    Taken::Removed {
                        rest: Some(first),
                        binding,
                        next,
                    } => Taken::Removed {
                        rest: Some(split(first, *second)),
                        binding,
                        next,
                    },
                    Taken::Absent(first) => match second.take(pane) {
                        Taken::Removed {
                            rest: None,
                            binding,
                            ..
                        } => Taken::Removed {
                            next: Some(first.last_leaf()),
                            rest: Some(first),
                            binding,
                        },
                        Taken::Removed {
                            rest: Some(second),
                            binding,
                            next,
                        } => Taken::Removed {
                            rest: Some(split(first, second)),
                            binding,
                            next,
                        },
                        Taken::Absent(second) => Taken::Absent(split(first, second)),
                    },
                }
            }
        }
    }

    /// Each leaf's rectangle within [`Rect::WHOLE`], in leaf order.
    pub fn rects(&self) -> Vec<(PaneId, Rect)> {
        let mut out = Vec::new();
        self.collect_rects(Rect::WHOLE, &mut out);
        out
    }

    fn collect_rects(&self, area: Rect, out: &mut Vec<(PaneId, Rect)>) {
        match self {
            Node::Leaf { pane, .. } => out.push((*pane, area)),
            Node::Split {
                axis,
                ratio,
                first,
                second,
                ..
            } => {
                let (a, b) = area.cut(*axis, *ratio);
                first.collect_rects(a, out);
                second.collect_rects(b, out);
            }
        }
    }

    /// The leaf next to `from` in direction `dir`, if any; it doesn't wrap.
    /// Of the leaves beyond `from`'s edge that share some of its span, the
    /// nearest wins, then the one sharing more, then the earlier in leaf
    /// order. In a tiled window the nearest touch the edge.
    pub fn neighbour(&self, from: PaneId, dir: Direction) -> Option<PaneId> {
        let rects = self.rects();
        let src = rects.iter().find(|(p, _)| *p == from)?.1;
        let shared = |a0: u128, a1: u128, b0: u128, b1: u128| a1.min(b1).saturating_sub(a0.max(b0));
        rects
            .iter()
            .enumerate()
            .filter(|(_, (p, _))| *p != from)
            .filter_map(|(ix, (pane, r))| {
                let (gap, overlap) = match dir {
                    Direction::Right => (
                        r.x0.checked_sub(src.x1)?,
                        shared(src.y0, src.y1, r.y0, r.y1),
                    ),
                    Direction::Left => (
                        src.x0.checked_sub(r.x1)?,
                        shared(src.y0, src.y1, r.y0, r.y1),
                    ),
                    Direction::Down => (
                        r.y0.checked_sub(src.y1)?,
                        shared(src.x0, src.x1, r.x0, r.x1),
                    ),
                    Direction::Up => (
                        src.y0.checked_sub(r.y1)?,
                        shared(src.x0, src.x1, r.x0, r.x1),
                    ),
                };
                (overlap > 0).then_some(((gap, std::cmp::Reverse(overlap), ix), *pane))
            })
            .min_by_key(|(key, _)| *key)
            .map(|(_, pane)| pane)
    }

    /// The leaf after (or before) `from` in leaf order, wrapping.
    pub fn cycle(&self, from: PaneId, forward: bool) -> Option<PaneId> {
        let leaves = self.leaves();
        let ix = leaves.iter().position(|(p, _)| *p == from)?;
        let n = leaves.len();
        let to = if forward {
            (ix + 1) % n
        } else {
            (ix + n - 1) % n
        };
        Some(leaves[to].0)
    }

    /// The divider a resize of `pane` along `axis` moves: its nearest
    /// ancestor split with that axis, and that split's ratio.
    pub fn resize_target(&self, pane: PaneId, axis: Axis) -> Option<(DividerId, Ratio)> {
        match self {
            Node::Leaf { .. } => None,
            Node::Split {
                divider,
                axis: a,
                ratio,
                first,
                second,
            } => {
                let child = if first.binding(pane).is_some() {
                    first
                } else if second.binding(pane).is_some() {
                    second
                } else {
                    return None;
                };
                child
                    .resize_target(pane, axis)
                    .or_else(|| (*a == axis).then_some((*divider, *ratio)))
            }
        }
    }
}

/// One tab of a worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub id: WindowId,
    /// The user's name for it; without one, the app names it after its
    /// first agent or terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub root: Node,
    /// The selected leaf.
    pub selected: PaneId,
    /// Only the selected leaf shows, full size; the tree and its ratios stay.
    /// Never set on a window of one leaf.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zoomed: bool,
}

/// A worktree's windows: the `Workspace` topic's row for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeLayout {
    pub worktree: WorktreeRef,
    pub rev: LayoutRev,
    /// In tab order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<Window>,
    /// The selected window; set exactly when there are windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<WindowId>,
    /// The window selected before the active one, if it is still open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<WindowId>,
}

/// The channel's restored selection: which worktree the app shows. The
/// `Workspace` topic's single row of this kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSelection {
    pub rev: LayoutRev,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeRef>,
}

/// Why a layout operation or check failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutError {
    /// A window, pane or divider it names isn't there.
    NotFound,
    /// An ID or binding it adds is already in use.
    Duplicate,
    /// It would pass one of the size limits.
    Limit,
    /// The layout breaks an invariant.
    Invalid(String),
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::NotFound => f.write_str("no such window, pane or divider"),
            LayoutError::Duplicate => f.write_str("the ID or binding is already in use"),
            LayoutError::Limit => f.write_str("the layout would be too large"),
            LayoutError::Invalid(why) => write!(f, "invalid layout: {why}"),
        }
    }
}

impl std::error::Error for LayoutError {}

type Result<T, E = LayoutError> = std::result::Result<T, E>;

fn invalid<T>(why: impl Into<String>) -> Result<T> {
    Err(LayoutError::Invalid(why.into()))
}

/// IDs and bindings seen so far, for uniqueness checks.
#[derive(Default)]
struct Seen<'a> {
    windows: HashSet<WindowId>,
    panes: HashSet<PaneId>,
    dividers: HashSet<DividerId>,
    bindings: HashSet<&'a Binding>,
}

impl<'a> Seen<'a> {
    fn add(&mut self, layout: &'a WorktreeLayout) -> Result<()> {
        for w in &layout.windows {
            let mut fresh = self.windows.insert(w.id);
            for (pane, binding) in w.root.leaves() {
                fresh &= self.panes.insert(pane);
                fresh &= self.bindings.insert(binding);
            }
            w.root
                .each_divider(&mut |d| fresh &= self.dividers.insert(d));
            if !fresh {
                return Err(LayoutError::Duplicate);
            }
        }
        Ok(())
    }
}

/// Normalizes a window name: surrounding space trimmed, empty as none.
pub fn clean_name(name: Option<String>) -> Result<Option<String>> {
    let name = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    if name.as_ref().is_some_and(|n| n.len() > MAX_NAME) {
        return Err(LayoutError::Limit);
    }
    Ok(name)
}

impl WorktreeLayout {
    /// A worktree with no windows.
    pub fn new(worktree: WorktreeRef, rev: LayoutRev) -> Self {
        WorktreeLayout {
            worktree,
            rev,
            windows: Vec::new(),
            active: None,
            previous: None,
        }
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    fn window_mut(&mut self, id: WindowId) -> Result<&mut Window> {
        self.windows
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or(LayoutError::NotFound)
    }

    /// The window's tab number, from 1.
    pub fn number(&self, id: WindowId) -> Option<usize> {
        self.windows
            .iter()
            .position(|w| w.id == id)
            .map(|ix| ix + 1)
    }

    /// The window with tab number `n`, from 1.
    pub fn numbered(&self, n: usize) -> Option<&Window> {
        n.checked_sub(1).and_then(|ix| self.windows.get(ix))
    }

    /// Where `binding` is shown, if it is.
    pub fn find(&self, binding: &Binding) -> Option<(WindowId, PaneId)> {
        self.windows.iter().find_map(|w| {
            w.root
                .leaves()
                .into_iter()
                .find(|(_, b)| *b == binding)
                .map(|(pane, _)| (w.id, pane))
        })
    }

    /// Every binding, in tab and leaf order.
    pub fn bindings(&self) -> Vec<&Binding> {
        self.windows
            .iter()
            .flat_map(|w| w.root.leaves().into_iter().map(|(_, b)| b))
            .collect()
    }

    fn in_use(&self, binding: &Binding, ids: &[Id]) -> Result<()> {
        let mut seen = Seen::default();
        seen.add(self)?;
        let taken = ids.iter().any(|id| match id {
            Id::Window(w) => seen.windows.contains(w),
            Id::Pane(p) => seen.panes.contains(p),
            Id::Divider(d) => seen.dividers.contains(d),
        });
        if taken || seen.bindings.contains(binding) {
            return Err(LayoutError::Duplicate);
        }
        Ok(())
    }

    fn activate(&mut self, id: WindowId) {
        if self.active != Some(id) {
            self.previous = self.active;
            self.active = Some(id);
        }
    }

    /// Appends a window of one leaf, named `name`. It becomes the active
    /// window if `activate` or if it is the only one.
    pub fn open_window(
        &mut self,
        id: WindowId,
        pane: PaneId,
        binding: Binding,
        name: Option<String>,
        activate: bool,
    ) -> Result<()> {
        if self.windows.len() >= MAX_WINDOWS {
            return Err(LayoutError::Limit);
        }
        self.in_use(&binding, &[Id::Window(id), Id::Pane(pane)])?;
        let name = clean_name(name)?;
        self.windows.push(Window {
            id,
            name,
            root: Node::leaf(pane, binding),
            selected: pane,
            zoomed: false,
        });
        if activate || self.active.is_none() {
            self.activate(id);
        }
        Ok(())
    }

    /// Splits leaf `pane` of `window`, putting a new leaf `new_pane` at
    /// `side` and selecting it. Unzooms the window.
    #[allow(clippy::too_many_arguments)]
    pub fn split(
        &mut self,
        window: WindowId,
        pane: PaneId,
        new_pane: PaneId,
        divider: DividerId,
        binding: Binding,
        axis: Axis,
        side: Side,
    ) -> Result<()> {
        self.split_background(window, pane, new_pane, divider, binding, axis, side)?;
        let w = self.window_mut(window)?;
        w.selected = new_pane;
        w.zoomed = false;
        Ok(())
    }

    /// Splits a leaf without changing the window's selection or zoom.
    #[allow(clippy::too_many_arguments)]
    pub fn split_background(
        &mut self,
        window: WindowId,
        pane: PaneId,
        new_pane: PaneId,
        divider: DividerId,
        binding: Binding,
        axis: Axis,
        side: Side,
    ) -> Result<()> {
        let w = self.window(window).ok_or(LayoutError::NotFound)?;
        let depth = w.root.depth_of(pane).ok_or(LayoutError::NotFound)?;
        if depth + 1 > MAX_DEPTH || w.root.leaves().len() >= MAX_PANES {
            return Err(LayoutError::Limit);
        }
        self.in_use(&binding, &[Id::Pane(new_pane), Id::Divider(divider)])?;
        let w = self.window_mut(window)?;
        w.root
            .split_leaf(pane, Node::leaf(new_pane, binding), divider, axis, side);
        Ok(())
    }

    /// Removes leaf `pane` of `window`, promoting its sibling, or the
    /// window if it is its last leaf. Returns the removed binding.
    pub fn close_pane(&mut self, window: WindowId, pane: PaneId) -> Result<Binding> {
        let w = self.window(window).ok_or(LayoutError::NotFound)?;
        let stand_in = Node::leaf(
            pane,
            w.root.binding(pane).ok_or(LayoutError::NotFound)?.clone(),
        );
        if matches!(w.root, Node::Leaf { .. }) {
            let mut gone = self.close_window(window)?;
            return Ok(gone.remove(0));
        }
        let w = self.window_mut(window)?;
        let root = std::mem::replace(&mut w.root, stand_in);
        let Taken::Removed {
            rest: Some(rest),
            binding,
            next: Some(next),
        } = root.take(pane)
        else {
            unreachable!("a split holding the leaf keeps a sibling");
        };
        w.root = rest;
        if w.selected == pane {
            w.selected = next;
        }
        if matches!(w.root, Node::Leaf { .. }) {
            w.zoomed = false;
        }
        Ok(binding)
    }

    /// Removes `window` and returns its bindings in leaf order. If it was
    /// active, the previous window takes over, else the one now at its
    /// place, else the one before it.
    pub fn close_window(&mut self, window: WindowId) -> Result<Vec<Binding>> {
        let ix = self
            .windows
            .iter()
            .position(|w| w.id == window)
            .ok_or(LayoutError::NotFound)?;
        let removed = self.windows.remove(ix);
        if self.previous == Some(window) {
            self.previous = None;
        }
        if self.active == Some(window) {
            self.active = self
                .previous
                .take()
                .or_else(|| self.windows.get(ix).map(|w| w.id))
                .or_else(|| {
                    ix.checked_sub(1)
                        .and_then(|i| self.windows.get(i))
                        .map(|w| w.id)
                });
        }
        Ok(removed
            .root
            .leaves()
            .into_iter()
            .map(|(_, b)| b.clone())
            .collect())
    }

    pub fn containing(&self, pane: PaneId) -> Result<&Window> {
        self.windows
            .iter()
            .find(|w| w.root.binding(pane).is_some())
            .ok_or(LayoutError::NotFound)
    }

    pub fn name_pane(&mut self, pane: PaneId, value: Option<String>) -> Result<()> {
        let Some(Node::Leaf { name, .. }) =
            self.windows.iter_mut().find_map(|w| w.root.leaf_mut(pane))
        else {
            return Err(LayoutError::NotFound);
        };
        *name = clean_name(value)?;
        Ok(())
    }

    /// Insert a background leaf beside another or in a new tab.
    pub fn insert_pane(
        &mut self,
        pane: PaneId,
        binding: Binding,
        beside: Option<Beside>,
        name: Option<String>,
        window: WindowId,
        divider: DividerId,
    ) -> Result<WindowId> {
        let name = clean_name(name)?;
        let dest = if let Some(Beside {
            anchor,
            axis,
            side,
            share,
        }) = beside
        {
            let id = self.containing(anchor)?.id;
            self.split_background(id, anchor, pane, divider, binding, axis, side)?;
            self.set_ratio(id, divider, share.first(side))?;
            id
        } else {
            self.open_window(window, pane, binding, None, false)?;
            window
        };
        self.name_pane(pane, name)?;
        Ok(dest)
    }

    /// Stage removal and insertion together so even a failed insertion keeps the source intact.
    pub fn move_pane(
        &mut self,
        pane: PaneId,
        beside: Option<Beside>,
        window: WindowId,
        divider: DividerId,
    ) -> Result<WindowId> {
        let source = self.containing(pane)?;
        let name = source.root.pane_name(pane).map(str::to_owned);
        let mut next = self.clone();
        let binding = next.close_pane(source.id, pane)?;
        let dest = next.insert_pane(pane, binding, beside, name, window, divider)?;
        if dest == source.id {
            let w = next.window_mut(dest)?;
            w.selected = source.selected;
            w.zoomed = source.zoomed;
        }
        next.validate()?;
        *self = next;
        Ok(dest)
    }

    /// Park the original shell in its own tab without ending its run.
    pub fn replace_shell(
        &mut self,
        shell: PaneId,
        new: PaneId,
        session: SessionId,
        parked: WindowId,
    ) -> Result<WindowId> {
        let id = self.containing(shell)?.id;
        let mut next = self.clone();
        let w = next.window_mut(id)?;
        let leaf = w.root.leaf_mut(shell).ok_or(LayoutError::NotFound)?;
        if !matches!(
            leaf,
            Node::Leaf {
                binding: Binding::Terminal { .. },
                ..
            }
        ) {
            return invalid("expected an interactive shell");
        }
        let root = std::mem::replace(leaf, Node::leaf(new, Binding::Agent { session }));
        if w.selected == shell {
            w.selected = new;
        }
        if next.windows.len() >= MAX_WINDOWS {
            return Err(LayoutError::Limit);
        }
        next.windows.push(Window {
            id: parked,
            name: None,
            root,
            selected: shell,
            zoomed: false,
        });
        next.validate()?;
        *self = next;
        Ok(id)
    }

    /// Sets or, with `None` or a blank name, clears the window's name.
    pub fn rename(&mut self, window: WindowId, name: Option<String>) -> Result<()> {
        let name = clean_name(name)?;
        self.window_mut(window)?.name = name;
        Ok(())
    }

    /// Makes `window` the active window.
    pub fn select_window(&mut self, window: WindowId) -> Result<()> {
        self.window(window).ok_or(LayoutError::NotFound)?;
        self.activate(window);
        Ok(())
    }

    /// Selects leaf `pane` and makes its window the active one. Selecting
    /// another pane of a zoomed window unzooms it, as tmux's `select-pane`
    /// does, so the newly selected pane shows among the others.
    pub fn select_pane(&mut self, window: WindowId, pane: PaneId) -> Result<()> {
        let w = self.window_mut(window)?;
        if w.root.binding(pane).is_none() {
            return Err(LayoutError::NotFound);
        }
        if w.selected != pane {
            w.zoomed = false;
        }
        w.selected = pane;
        self.activate(window);
        Ok(())
    }

    /// Zooms or unzooms `window`. A window of one leaf doesn't zoom.
    pub fn set_zoom(&mut self, window: WindowId, zoomed: bool) -> Result<()> {
        let w = self.window_mut(window)?;
        w.zoomed = zoomed && matches!(w.root, Node::Split { .. });
        Ok(())
    }

    /// Swaps the places of leaves `a` and `b` of `window`: each keeps its
    /// pane and binding, the splits and their ratios stay with the places.
    /// The selection stays on its pane, wherever it now is; a swap of two
    /// panes unzooms the window, so the move shows.
    pub fn swap_panes(&mut self, window: WindowId, a: PaneId, b: PaneId) -> Result<()> {
        let w = self.window_mut(window)?;
        let leaves = w.root.leaves();
        let at = |pane| leaves.iter().position(|(p, _)| *p == pane);
        let (Some(ia), Some(ib)) = (at(a), at(b)) else {
            return Err(LayoutError::NotFound);
        };
        if ia != ib {
            w.root.permute_leaves(|l| l.swap(ia, ib));
            w.zoomed = false;
        }
        Ok(())
    }

    /// Moves every leaf of `window` one place on in leaf order, the last to
    /// the first place (`forward`), or one place back. As
    /// [`swap_panes`](Self::swap_panes), the splits stay, the selection
    /// stays on its pane and the window unzooms.
    pub fn rotate_panes(&mut self, window: WindowId, forward: bool) -> Result<()> {
        let w = self.window_mut(window)?;
        if matches!(w.root, Node::Split { .. }) {
            w.root.permute_leaves(|l| {
                if forward {
                    l.rotate_right(1)
                } else {
                    l.rotate_left(1)
                }
            });
            w.zoomed = false;
        }
        Ok(())
    }

    /// Rearranges all of `window`'s panes as the preset after the one they
    /// are in, wrapping: side by side, stacked, main left, main top, then
    /// grid. Presets that look the same for the number of panes count
    /// once, so two panes only alternate between the first two. The preset
    /// they are in is told by how the splits lie, whatever the shares;
    /// panes in none go to the first. Leaf order and the selection stay,
    /// two panes keep their shares, and the window unzooms.
    pub fn next_layout(&mut self, window: WindowId) -> Result<()> {
        let w = self.window_mut(window)?;
        let Node::Split { ratio, .. } = w.root else {
            return Ok(());
        };
        let mut leaves = Vec::new();
        w.root.visit(&mut |leaf| leaves.push(leaf.clone()));
        let mut dividers = Vec::new();
        w.root.each_divider(&mut |d| dividers.push(d));
        let mut presets = presets(&leaves, &dividers);
        let now = w.root.arrangement();
        let next = (presets.iter())
            .position(|p| p.arrangement() == now)
            .map_or(0, |at| (at + 1) % presets.len());
        w.root = presets.swap_remove(next);
        if leaves.len() == 2
            && let Node::Split { ratio: r, .. } = &mut w.root
        {
            *r = ratio;
        }
        w.zoomed = false;
        Ok(())
    }

    pub fn set_ratio(&mut self, window: WindowId, divider: DividerId, ratio: Ratio) -> Result<()> {
        let w = self.window_mut(window)?;
        *w.root.ratio_mut(divider).ok_or(LayoutError::NotFound)? = ratio;
        Ok(())
    }

    /// Moves `window` in front of `before`, or to the end.
    pub fn move_window(&mut self, window: WindowId, before: Option<WindowId>) -> Result<()> {
        let from = self
            .windows
            .iter()
            .position(|w| w.id == window)
            .ok_or(LayoutError::NotFound)?;
        if before.is_some_and(|b| self.window(b).is_none()) {
            return Err(LayoutError::NotFound);
        }
        if before == Some(window) {
            return Ok(());
        }
        let w = self.windows.remove(from);
        let to = before
            .and_then(|b| self.windows.iter().position(|w| w.id == b))
            .unwrap_or(self.windows.len());
        self.windows.insert(to, w);
        Ok(())
    }

    /// Checks the record's invariants: IDs and bindings unique, selection
    /// and history pointing at open windows and leaves, sizes in limits.
    pub fn validate(&self) -> Result<()> {
        if self.windows.len() > MAX_WINDOWS {
            return invalid("too many windows");
        }
        Seen::default()
            .add(self)
            .map_err(|_| LayoutError::Invalid("an ID or binding appears twice".into()))?;
        match self.active {
            None if !self.windows.is_empty() => return invalid("no active window"),
            Some(a) if self.window(a).is_none() => return invalid("the active window isn't open"),
            _ => {}
        }
        if let Some(p) = self.previous
            && (Some(p) == self.active || self.window(p).is_none())
        {
            return invalid("the previous window isn't another open window");
        }
        for w in &self.windows {
            if w.root.depth() > MAX_DEPTH {
                return invalid("a tree is too deep");
            }
            if w.root.leaves().len() > MAX_PANES {
                return invalid("a window has too many panes");
            }
            if w.root.binding(w.selected).is_none() {
                return invalid("a window's selected pane isn't in it");
            }
            if w.zoomed && matches!(w.root, Node::Leaf { .. }) {
                return invalid("a window of one pane is zoomed");
            }
            for (pane, _) in w.root.leaves() {
                if let Some(name) = w.root.pane_name(pane)
                    && clean_name(Some(name.to_owned()))?.as_deref() != Some(name)
                {
                    return invalid("a pane name is blank or untrimmed");
                }
            }
            if w.name.is_some() && clean_name(w.name.clone())? != w.name {
                return invalid("a window name is blank or untrimmed");
            }
        }
        Ok(())
    }
}

/// Checks every layout and that no ID or binding is in two of them.
pub fn validate_workspace<'a>(layouts: impl IntoIterator<Item = &'a WorktreeLayout>) -> Result<()> {
    let mut seen = Seen::default();
    for layout in layouts {
        layout.validate()?;
        seen.add(layout)
            .map_err(|_| LayoutError::Invalid("an ID or binding is in two worktrees".into()))?;
    }
    Ok(())
}

enum Id {
    Window(WindowId),
    Pane(PaneId),
    Divider(DividerId),
}

/// The record a layout action is checked against: the worktree's layout at
/// revision `base_rev`, or, with `None`, a worktree that has no layout yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutTarget {
    pub worktree: WorktreeRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_rev: Option<LayoutRev>,
}

/// An edit of the layout. Each names the record it expects and the exact
/// windows, panes and dividers it acts on; chasmd rejects it if the record
/// moved on or one of them is gone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum LayoutAction {
    Pane {
        target: LayoutTarget,
        pane: PaneId,
        edit: PaneEdit,
    },
    /// Creates a resource and places it, in one transaction with the
    /// receipt; `Done` names both with [`Created::Placed`].
    ///
    /// [`Created::Placed`]: crate::Created::Placed
    Place {
        target: LayoutTarget,
        resource: PlaceResource,
        at: Placement,
    },
    /// Shows a session: selects its pane if it has one, else opens it in a
    /// new active window. `Done` names the pane with [`Created::Placed`].
    ///
    /// [`Created::Placed`]: crate::Created::Placed
    OpenAgent {
        target: LayoutTarget,
        session: SessionId,
    },
    /// Removes the pane; a terminal it showed ends, an agent session keeps
    /// running with its draft. A session placed as a new agent
    /// ([`PlaceResource::Agent`]) that was never sent anything and holds
    /// no draft goes with it.
    ClosePane {
        target: LayoutTarget,
        window: WindowId,
        pane: PaneId,
    },
    /// Removes the window, as `ClosePane` does each of its panes.
    CloseTab {
        target: LayoutTarget,
        window: WindowId,
    },
    /// Names the window; `None` goes back to its automatic name.
    RenameTab {
        target: LayoutTarget,
        window: WindowId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    SelectTab {
        target: LayoutTarget,
        window: WindowId,
    },
    /// Selects the pane and makes its window active.
    SelectPane {
        target: LayoutTarget,
        window: WindowId,
        pane: PaneId,
    },
    /// Sets the channel's selected worktree if the selection is still at
    /// `base_rev` (`None`: there is no selection yet).
    SelectWorktree {
        worktree: WorktreeRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_rev: Option<LayoutRev>,
    },
    SetZoom {
        target: LayoutTarget,
        window: WindowId,
        zoomed: bool,
    },
    SetRatio {
        target: LayoutTarget,
        window: WindowId,
        divider: DividerId,
        ratio: Ratio,
    },
    /// Swaps the places of two panes of the window; see
    /// [`WorktreeLayout::swap_panes`].
    SwapPanes {
        target: LayoutTarget,
        window: WindowId,
        a: PaneId,
        b: PaneId,
    },
    /// Moves every pane of the window one place on, or back, in leaf
    /// order; see [`WorktreeLayout::rotate_panes`].
    RotatePanes {
        target: LayoutTarget,
        window: WindowId,
        forward: bool,
    },
    /// Rearranges the window's panes as the next preset layout; see
    /// [`WorktreeLayout::next_layout`].
    NextLayout {
        target: LayoutTarget,
        window: WindowId,
    },
    /// Moves the window in front of `before`, or to the end.
    MoveTab {
        target: LayoutTarget,
        window: WindowId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<WindowId>,
    },
}

/// What a `Place` shows: a resource it creates, or one that exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaceResource {
    /// A new agent session: a blank tab's, which goes, if it was never sent
    /// anything and holds no draft, once its pane closes or it is archived.
    Agent {
        /// Where it runs; the worktree's root without one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// The agent it runs.
        #[serde(default = "claude", skip_serializing_if = "is_claude")]
        harness: Harness,
        /// Its agent asks before it runs a tool, as for
        /// [`Action::NewSession`](crate::Action::NewSession).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ask_approvals: bool,
        /// It starts with the model and effort the user last picked, as for
        /// [`Action::NewSession`](crate::Action::NewSession).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        last_picked: bool,
    },
    /// A new interactive shell.
    Shell {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    /// A new terminal running `command`, one `-c` argument to the user's
    /// shell. It never runs again by itself. When it exits its pane
    /// closes, unless `remain_on_exit` keeps it to show how it ended.
    Command {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remain_on_exit: bool,
        /// Added to the command's environment, by names that start with
        /// `CHASM_`: values the command reads, such as a file's path,
        /// rather than words of it the shell parses.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        env: Vec<(String, String)>,
    },
    /// An open session or shell of the target worktree that no pane shows
    /// yet. A popup shell stays outside the layout.
    Existing { binding: Binding },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Beside {
    pub anchor: PaneId,
    pub axis: Axis,
    pub side: Side,
    pub share: Ratio,
}

/// The active profile and selection revision at invocation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Focus {
    pub profile: String,
    pub rev: Option<LayoutRev>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaneEdit {
    Focus {
        expected: Focus,
        zoom: bool,
    },
    Move {
        beside: Option<Beside>,
        focus: Option<Focus>,
    },
    Rename {
        name: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellOrigin {
    pub pane: PaneId,
    pub terminal: TerminalId,
    pub run: RunSeq,
}

/// Where a `Place` puts its resource.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Placement {
    Pane {
        beside: Option<Beside>,
        name: Option<String>,
        focus: Option<Focus>,
        auto_harness: bool,
    },
    Replace {
        shell: ShellOrigin,
        auto_harness: bool,
    },
    /// A new window at the end of the tabs, active if `activate` or if it is
    /// the worktree's only one.
    NewTab {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        activate: bool,
    },
    /// A split of `pane`, with the new pane at `side`, selected.
    Split {
        window: WindowId,
        pane: PaneId,
        axis: Axis,
        side: Side,
    },
    /// A command beside the pane showing `session`, preserving selection
    /// and zoom. The name belongs to the command, not the window.
    BesideAgent {
        session: SessionId,
        axis: Axis,
        side: Side,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
}

fn claude() -> Harness {
    Harness::Claude
}

fn is_claude(harness: &Harness) -> bool {
    *harness == Harness::Claude
}

/// What a `Place` or `OpenAgent` shows in the pane it names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Placed {
    Agent {
        session: SessionId,
    },
    /// The terminal and the run reserved for it.
    Terminal {
        terminal: TerminalId,
        run: RunSeq,
    },
}
