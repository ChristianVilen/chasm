//! The layout model: random edit sequences keep every layout valid and
//! leave a layout untouched when they fail; split and close undo each
//! other; directional navigation agrees with a brute-force rectangle
//! oracle; and pinned cases for navigation, cycling, resizing, swapping,
//! rotating and closing.

use chasm_protocol::layout::{
    Axis, Binding, Direction, LayoutError, LayoutRev, MAX_DEPTH, MAX_NAME, MAX_PANES, MAX_WINDOWS,
    Node, Ratio, Rect, Side, WorktreeLayout, validate_workspace,
};
use chasm_protocol::{DividerId, PaneId, ProjectId, SessionId, TerminalId, WindowId, WorktreeRef};
use proptest::prelude::*;
use ulid::Ulid;

fn worktree(n: usize) -> WorktreeRef {
    WorktreeRef {
        project: ProjectId("p".into()),
        path: format!("/w{n}"),
    }
}

#[test]
fn stored_leaves_gain_names_without_losing_bindings_and_moves_are_atomic() {
    use chasm_protocol::layout::Beside;
    let (mut l, w) = window_of(split(1, Axis::LeftRight, 300, leaf(A), leaf(B)), A);
    let old = serde_json::to_string(&l).unwrap();
    assert!(!old.contains("name"));
    l = serde_json::from_str(&old).unwrap();
    assert_eq!(l.bindings(), [&binding(1), &binding(2)]);
    l.name_pane(pane(A), Some(" shell ".into())).unwrap();
    l.set_zoom(w, true).unwrap();
    let beside = Beside {
        anchor: pane(B),
        axis: Axis::TopBottom,
        side: Side::After,
        share: Ratio::HALF,
    };
    l.move_pane(pane(A), Some(beside), WindowId(id(202)), DividerId(id(203)))
        .unwrap();
    assert!(l.windows[0].zoomed);
    assert_eq!(l.windows[0].selected, pane(A));
    l.swap_panes(w, pane(A), pane(B)).unwrap();
    l.rotate_panes(w, true).unwrap();
    let encoded = serde_json::to_vec(&l).unwrap();
    let mut l: WorktreeLayout = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(l.windows[0].root.pane_name(pane(A)), Some("shell"));
    for n in 1..MAX_WINDOWS as u128 {
        l.open_window(
            WindowId(id(300 + n)),
            pane(300 + n),
            Binding::Agent {
                session: SessionId(id(500 + n)),
            },
            None,
            false,
        )
        .unwrap();
    }
    let before = l.clone();
    assert_eq!(
        l.move_pane(pane(A), None, WindowId(id(1000)), DividerId(id(1001))),
        Err(LayoutError::Limit)
    );
    assert_eq!(l, before);
    assert_eq!(
        l.replace_shell(pane(A), pane(1002), SessionId(id(1003)), WindowId(id(1004))),
        Err(LayoutError::Limit)
    );
    assert_eq!(l, before);
}

/// Binding `n` of a small pool, so picks often collide.
fn binding(n: u8) -> Binding {
    let n = n % 24;
    if n.is_multiple_of(2) {
        Binding::Agent {
            session: SessionId(Ulid(0x0100 + u128::from(n))),
        }
    } else {
        Binding::Terminal {
            terminal: TerminalId(Ulid(0x0200 + u128::from(n))),
        }
    }
}

/// Fresh IDs, never reused.
#[derive(Default)]
struct Ids(u128);

impl Ids {
    fn next(&mut self) -> Ulid {
        self.0 += 1;
        Ulid(0x1_0000 + self.0)
    }
}

/// One random edit. Picks are reduced modulo what exists; `stale` aims it
/// at an ID that was never allocated.
#[derive(Clone, Debug)]
enum Edit {
    Open {
        wt: usize,
        binding: u8,
        activate: bool,
    },
    Split {
        wt: usize,
        win: usize,
        pane: usize,
        binding: u8,
        axis: bool,
        side: bool,
        stale: bool,
    },
    ClosePane {
        wt: usize,
        win: usize,
        pane: usize,
        stale: bool,
    },
    CloseWindow {
        wt: usize,
        win: usize,
    },
    Rename {
        wt: usize,
        win: usize,
        name: u8,
    },
    SelectWindow {
        wt: usize,
        win: usize,
    },
    SelectPane {
        wt: usize,
        win: usize,
        pane: usize,
    },
    Zoom {
        wt: usize,
        win: usize,
        on: bool,
    },
    Resize {
        wt: usize,
        win: usize,
        dir: u8,
        grow: bool,
    },
    SetRatio {
        wt: usize,
        win: usize,
        div: usize,
        ratio: u16,
        stale: bool,
    },
    Move {
        wt: usize,
        win: usize,
        before: Option<usize>,
    },
    Navigate {
        wt: usize,
        win: usize,
        dir: u8,
        cycle: bool,
    },
    Swap {
        wt: usize,
        win: usize,
        a: usize,
        b: usize,
    },
    Rotate {
        wt: usize,
        win: usize,
        forward: bool,
    },
    NextLayout {
        wt: usize,
        win: usize,
    },
}

fn edit() -> impl Strategy<Value = Edit> {
    let wt = 0..2usize;
    let ix = any::<usize>;
    prop_oneof![
        3 => (wt.clone(), any::<u8>(), any::<bool>())
            .prop_map(|(wt, binding, activate)| Edit::Open { wt, binding, activate }),
        6 => (wt.clone(), ix(), ix(), any::<u8>(), any::<bool>(), any::<bool>(), prop::bool::weighted(0.05))
            .prop_map(|(wt, win, pane, binding, axis, side, stale)| Edit::Split {
                wt, win, pane, binding, axis, side, stale
            }),
        3 => (wt.clone(), ix(), ix(), prop::bool::weighted(0.05))
            .prop_map(|(wt, win, pane, stale)| Edit::ClosePane { wt, win, pane, stale }),
        1 => (wt.clone(), ix()).prop_map(|(wt, win)| Edit::CloseWindow { wt, win }),
        1 => (wt.clone(), ix(), any::<u8>()).prop_map(|(wt, win, name)| Edit::Rename { wt, win, name }),
        1 => (wt.clone(), ix()).prop_map(|(wt, win)| Edit::SelectWindow { wt, win }),
        2 => (wt.clone(), ix(), ix()).prop_map(|(wt, win, pane)| Edit::SelectPane { wt, win, pane }),
        1 => (wt.clone(), ix(), any::<bool>()).prop_map(|(wt, win, on)| Edit::Zoom { wt, win, on }),
        2 => (wt.clone(), ix(), any::<u8>(), any::<bool>())
            .prop_map(|(wt, win, dir, grow)| Edit::Resize { wt, win, dir, grow }),
        2 => (wt.clone(), ix(), ix(), 0..1000u16, prop::bool::weighted(0.05))
            .prop_map(|(wt, win, div, ratio, stale)| Edit::SetRatio { wt, win, div, ratio, stale }),
        1 => (wt.clone(), ix(), prop::option::of(ix()))
            .prop_map(|(wt, win, before)| Edit::Move { wt, win, before }),
        2 => (wt.clone(), ix(), any::<u8>(), any::<bool>())
            .prop_map(|(wt, win, dir, cycle)| Edit::Navigate { wt, win, dir, cycle }),
        2 => (wt.clone(), ix(), ix(), ix()).prop_map(|(wt, win, a, b)| Edit::Swap { wt, win, a, b }),
        1 => (wt.clone(), ix(), any::<bool>())
            .prop_map(|(wt, win, forward)| Edit::Rotate { wt, win, forward }),
        1 => (wt, ix()).prop_map(|(wt, win)| Edit::NextLayout { wt, win }),
    ]
}

fn direction(n: u8) -> Direction {
    [
        Direction::Left,
        Direction::Right,
        Direction::Up,
        Direction::Down,
    ][usize::from(n % 4)]
}

fn dividers(node: &Node) -> Vec<DividerId> {
    match node {
        Node::Leaf { .. } => Vec::new(),
        Node::Split {
            divider,
            first,
            second,
            ..
        } => {
            let mut out = vec![*divider];
            out.extend(dividers(first));
            out.extend(dividers(second));
            out
        }
    }
}

/// The window and pane IDs an edit picks in `layout`, if it has windows.
fn pick(layout: &WorktreeLayout, win: usize, pane: usize) -> Option<(WindowId, PaneId)> {
    let w = layout.windows.get(win % layout.windows.len().max(1))?;
    let leaves = w.root.leaves();
    Some((w.id, leaves[pane % leaves.len()].0))
}

/// `r` after checking it is `Ok`, or the error `expected`.
fn expect(r: Result<(), LayoutError>, expected: Option<LayoutError>) -> Result<(), LayoutError> {
    match (&r, &expected) {
        (Ok(()), None) => {}
        (Err(e), Some(x)) if e == x => {}
        _ => panic!("got {r:?}, expected {expected:?}"),
    }
    r
}

/// Applies `edit` as chasmd would: a binding bound in another worktree is
/// refused before the model sees it. Checks the outcome the edit should
/// have.
fn apply(
    layouts: &mut [WorktreeLayout],
    ids: &mut Ids,
    edit: &Edit,
) -> Option<Result<(), LayoutError>> {
    let bound_elsewhere = |layouts: &[WorktreeLayout], wt: usize, b: &Binding| {
        layouts
            .iter()
            .enumerate()
            .any(|(i, l)| i != wt && l.find(b).is_some())
    };
    Some(match *edit {
        Edit::Open {
            wt,
            binding: b,
            activate,
        } => {
            let b = binding(b);
            if bound_elsewhere(layouts, wt, &b) {
                return None;
            }
            let expected = if layouts[wt].find(&b).is_some() {
                Some(LayoutError::Duplicate)
            } else if layouts[wt].windows.len() >= MAX_WINDOWS {
                Some(LayoutError::Limit)
            } else {
                None
            };
            let (w, p) = (WindowId(ids.next()), PaneId(ids.next()));
            expect(layouts[wt].open_window(w, p, b, None, activate), expected)
        }
        Edit::Split {
            wt,
            win,
            pane,
            binding: b,
            axis,
            side,
            stale,
        } => {
            let b = binding(b);
            if bound_elsewhere(layouts, wt, &b) {
                return None;
            }
            let (w, mut p) = pick(&layouts[wt], win, pane)?;
            if stale {
                p = PaneId(ids.next());
            }
            let axis = if axis {
                Axis::LeftRight
            } else {
                Axis::TopBottom
            };
            let side = if side { Side::Before } else { Side::After };
            let (new, div) = (PaneId(ids.next()), DividerId(ids.next()));
            let full = {
                let root = &layouts[wt].window(w).unwrap().root;
                root.leaves().len() >= MAX_PANES
                    || depth_of(root, p).is_some_and(|d| d >= MAX_DEPTH)
            };
            let expected = if stale {
                Some(LayoutError::NotFound)
            } else if full {
                Some(LayoutError::Limit)
            } else if layouts[wt].find(&b).is_some() {
                Some(LayoutError::Duplicate)
            } else {
                None
            };
            let r = expect(layouts[wt].split(w, p, new, div, b, axis, side), expected);
            if r.is_ok() {
                let w = layouts[wt].window(w).unwrap();
                assert_eq!(w.selected, new);
                assert!(!w.zoomed);
            }
            r
        }
        Edit::ClosePane {
            wt,
            win,
            pane,
            stale,
        } => {
            let (w, mut p) = pick(&layouts[wt], win, pane)?;
            if stale {
                p = PaneId(ids.next());
            }
            let expected = layouts[wt].window(w).unwrap().root.binding(p).cloned();
            let r = layouts[wt].close_pane(w, p);
            assert_eq!(r.is_err(), stale, "{r:?}");
            if let Ok(b) = &r {
                assert_eq!(Some(b), expected.as_ref());
                assert!(layouts[wt].find(b).is_none());
            }
            r.map(drop)
        }
        Edit::CloseWindow { wt, win } => {
            let (w, _) = pick(&layouts[wt], win, 0)?;
            let before = layouts[wt].window(w).unwrap().root.leaves().len();
            let r = layouts[wt].close_window(w);
            assert!(r.is_ok());
            if let Ok(gone) = &r {
                assert_eq!(gone.len(), before);
                assert!(layouts[wt].window(w).is_none());
            }
            r.map(drop)
        }
        Edit::Rename { wt, win, name } => {
            let (w, _) = pick(&layouts[wt], win, 0)?;
            let name = match name % 4 {
                0 => None,
                1 => Some("  ".into()),
                2 => Some(" tab ".into()),
                _ => Some("x".repeat(usize::from(name))),
            };
            let expected = name
                .as_ref()
                .is_some_and(|n| n.len() > MAX_NAME)
                .then_some(LayoutError::Limit);
            expect(layouts[wt].rename(w, name), expected)
        }
        Edit::SelectWindow { wt, win } => {
            let (w, _) = pick(&layouts[wt], win, 0)?;
            let r = expect(layouts[wt].select_window(w), None);
            assert_eq!(layouts[wt].active, Some(w));
            r
        }
        Edit::SelectPane { wt, win, pane } => {
            let (w, p) = pick(&layouts[wt], win, pane)?;
            let before = layouts[wt].window(w).unwrap().clone();
            let r = expect(layouts[wt].select_pane(w, p), None);
            let after = layouts[wt].window(w).unwrap();
            assert_eq!(after.selected, p);
            assert_eq!(after.zoomed, before.zoomed && before.selected == p);
            assert_eq!(layouts[wt].active, Some(w));
            r
        }
        Edit::Zoom { wt, win, on } => {
            let (w, _) = pick(&layouts[wt], win, 0)?;
            let r = expect(layouts[wt].set_zoom(w, on), None);
            let window = layouts[wt].window(w).unwrap();
            assert_eq!(window.zoomed, on && window.root.leaves().len() > 1);
            r
        }
        Edit::Resize { wt, win, dir, grow } => {
            let (w, _) = pick(&layouts[wt], win, 0)?;
            let window = layouts[wt].window(w).unwrap();
            let axis = direction(dir).axis();
            let (div, ratio) = window.root.resize_target(window.selected, axis)?;
            let delta = if grow { Ratio::STEP } else { -Ratio::STEP };
            let r = expect(layouts[wt].set_ratio(w, div, ratio.moved(delta)), None);
            let root = &layouts[wt].window(w).unwrap().root;
            assert_eq!(ratio_of(root, div), Some(ratio.moved(delta)));
            r
        }
        Edit::SetRatio {
            wt,
            win,
            div,
            ratio,
            stale,
        } => {
            let (w, _) = pick(&layouts[wt], win, 0)?;
            let all = dividers(&layouts[wt].window(w).unwrap().root);
            let missing = stale || all.is_empty();
            let d = if missing {
                DividerId(ids.next())
            } else {
                all[div % all.len()]
            };
            let ratio = Ratio::clamped(i32::from(ratio));
            let r = expect(
                layouts[wt].set_ratio(w, d, ratio),
                missing.then_some(LayoutError::NotFound),
            );
            if r.is_ok() {
                assert_eq!(
                    ratio_of(&layouts[wt].window(w).unwrap().root, d),
                    Some(ratio)
                );
            }
            r
        }
        Edit::Move { wt, win, before } => {
            let (w, _) = pick(&layouts[wt], win, 0)?;
            let before = before
                .and_then(|b| pick(&layouts[wt], b, 0))
                .map(|(b, _)| b);
            let r = expect(layouts[wt].move_window(w, before), None);
            if let Some(b) = before.filter(|b| *b != w) {
                let l = &layouts[wt];
                assert_eq!(l.number(w).unwrap() + 1, l.number(b).unwrap());
            }
            r
        }
        Edit::Navigate {
            wt,
            win,
            dir,
            cycle,
        } => {
            let (w, _) = pick(&layouts[wt], win, 0)?;
            let window = layouts[wt].window(w).unwrap();
            let to = if cycle {
                window.root.cycle(window.selected, dir.is_multiple_of(2))
            } else {
                window.root.neighbour(window.selected, direction(dir))
            };
            expect(layouts[wt].select_pane(w, to?), None)
        }
        Edit::Swap { wt, win, a, b } => {
            let (w, a) = pick(&layouts[wt], win, a)?;
            let (_, b) = pick(&layouts[wt], win, b)?;
            let before = layouts[wt].window(w).unwrap().clone();
            let r = expect(layouts[wt].swap_panes(w, a, b), None);
            let after = layouts[wt].window(w).unwrap();
            assert_eq!(dividers(&after.root), dividers(&before.root));
            // The places, and so every split's ratio, stay as they were.
            assert_eq!(places(&after.root), places(&before.root));
            assert_eq!(after.root.binding(a), before.root.binding(a));
            assert_eq!(after.root.binding(b), before.root.binding(b));
            assert_eq!(after.selected, before.selected);
            assert_eq!(after.zoomed, before.zoomed && a == b);
            r
        }
        Edit::Rotate { wt, win, forward } => {
            let (w, _) = pick(&layouts[wt], win, 0)?;
            let before = layouts[wt].window(w).unwrap().clone();
            let r = expect(layouts[wt].rotate_panes(w, forward), None);
            let after = layouts[wt].window(w).unwrap();
            assert_eq!(dividers(&after.root), dividers(&before.root));
            assert_eq!(places(&after.root), places(&before.root));
            let mut moved = after.root.leaves();
            moved.sort();
            let mut was = before.root.leaves();
            was.sort();
            assert_eq!(moved, was, "every pane keeps its binding");
            assert_eq!(after.selected, before.selected);
            assert!(!after.zoomed);
            r
        }
        Edit::NextLayout { wt, win } => {
            let (w, _) = pick(&layouts[wt], win, 0)?;
            let before = layouts[wt].window(w).unwrap().clone();
            let r = expect(layouts[wt].next_layout(w), None);
            let after = layouts[wt].window(w).unwrap();
            assert_eq!(after.root.leaves(), before.root.leaves());
            let (mut now, mut was) = (dividers(&after.root), dividers(&before.root));
            now.sort();
            was.sort();
            assert_eq!(now, was);
            assert_eq!(after.root == before.root, was.is_empty());
            assert_eq!(after.selected, before.selected);
            assert!(!after.zoomed);
            r
        }
    })
}

/// The leaves' places in leaf order, whichever panes are in them.
fn places(node: &Node) -> Vec<Rect> {
    node.rects().into_iter().map(|(_, r)| r).collect()
}

fn depth_of(node: &Node, pane: PaneId) -> Option<usize> {
    match node {
        Node::Leaf { pane: p, .. } => (*p == pane).then_some(0),
        Node::Split { first, second, .. } => depth_of(first, pane)
            .or_else(|| depth_of(second, pane))
            .map(|d| d + 1),
    }
}

fn ratio_of(node: &Node, id: DividerId) -> Option<Ratio> {
    match node {
        Node::Leaf { .. } => None,
        Node::Split {
            divider,
            ratio,
            first,
            second,
            ..
        } => {
            if *divider == id {
                Some(*ratio)
            } else {
                ratio_of(first, id).or_else(|| ratio_of(second, id))
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn random_edits_keep_layouts_valid(edits in prop::collection::vec(edit(), 1..120)) {
        let mut layouts = vec![
            WorktreeLayout::new(worktree(0), LayoutRev(1)),
            WorktreeLayout::new(worktree(1), LayoutRev(1)),
        ];
        let mut ids = Ids::default();
        for edit in &edits {
            let before = layouts.clone();
            match apply(&mut layouts, &mut ids, edit) {
                Some(Err(_)) | None => prop_assert_eq!(&layouts, &before, "{:?}", edit),
                Some(Ok(())) => {}
            }
            if let Err(e) = validate_workspace(&layouts) {
                prop_assert!(false, "{edit:?} left {e}: {layouts:#?}");
            }
            for l in &layouts {
                prop_assert!(l.windows.len() <= MAX_WINDOWS);
            }
        }
    }

    /// Splitting a leaf and closing the new one gives the tree back.
    #[test]
    fn split_then_close_restores_the_tree(
        shape in prop::collection::vec((any::<usize>(), any::<bool>(), any::<bool>(), 100..=900u16), 0..12),
        target in any::<usize>(),
        axis in any::<bool>(),
        side in any::<bool>(),
    ) {
        let (mut l, w, mut ids) = tree(&shape);
        let original = l.window(w).unwrap().root.clone();
        let leaves = original.leaves();
        let pane = leaves[target % leaves.len()].0;
        let new = PaneId(ids.next());
        let axis = if axis { Axis::LeftRight } else { Axis::TopBottom };
        let side = if side { Side::Before } else { Side::After };
        l.split(w, pane, new, DividerId(ids.next()), binding(23), axis, side).unwrap();
        prop_assert_eq!(l.close_pane(w, new).unwrap(), binding(23));
        prop_assert_eq!(&l.window(w).unwrap().root, &original);
        prop_assert_eq!(l.window(w).unwrap().selected, pane);
    }

    /// Closing a leaf whose sibling is a leaf, then splitting that sibling
    /// the same way again, gives the tree back.
    #[test]
    fn close_then_split_restores_the_tree(
        shape in prop::collection::vec((any::<usize>(), any::<bool>(), any::<bool>(), 100..=900u16), 1..12),
        target in any::<usize>(),
    ) {
        let (mut l, w, _) = tree(&shape);
        let original = l.window(w).unwrap().root.clone();
        let pairs = leaf_pairs(&original);
        let (divider, axis, ratio, gone, gone_binding, kept, side) = pairs[target % pairs.len()].clone();
        l.close_pane(w, gone).unwrap();
        prop_assert!(!dividers(&l.window(w).unwrap().root).contains(&divider));
        l.split(w, kept, gone, divider, gone_binding, axis, side).unwrap();
        l.set_ratio(w, divider, ratio).unwrap();
        prop_assert_eq!(&l.window(w).unwrap().root, &original);
    }

    #[test]
    fn neighbours_match_the_rectangle_oracle(shape in shape()) {
        let root = &node(&shape, &mut Ids::default());
        let rects = oracle_rects(root);
        prop_assert!(root.depth() <= MAX_DEPTH);
        for &(pane, _) in &rects {
            for dir in [Direction::Left, Direction::Right, Direction::Up, Direction::Down] {
                prop_assert_eq!(root.neighbour(pane, dir), oracle_neighbour(&rects, pane, dir),
                    "{:?} {:?} in {:#?}", pane, dir, root);
            }
        }
    }
}

/// A split tree's shape: axis, ratio and children of each split.
#[derive(Clone, Debug)]
enum Shape {
    Leaf,
    Split(bool, u16, Box<Shape>, Box<Shape>),
}

/// Trees up to [`MAX_DEPTH`] deep, with few distinct ratios so equal
/// overlaps and aligned edges are common.
fn shape() -> impl Strategy<Value = Shape> {
    Just(Shape::Leaf).prop_recursive(MAX_DEPTH as u32, 40, 2, |inner| {
        (
            any::<bool>(),
            prop::sample::select(vec![100u16, 250, 500, 750, 900]),
            inner.clone(),
            inner,
        )
            .prop_map(|(axis, ratio, a, b)| Shape::Split(axis, ratio, Box::new(a), Box::new(b)))
    })
}

/// The tree of `shape`, built directly with fresh IDs.
fn node(shape: &Shape, ids: &mut Ids) -> Node {
    match shape {
        Shape::Leaf => Node::leaf(
            PaneId(ids.next()),
            Binding::Terminal {
                terminal: TerminalId(ids.next()),
            },
        ),
        Shape::Split(axis, ratio, a, b) => Node::Split {
            divider: DividerId(ids.next()),
            axis: if *axis {
                Axis::LeftRight
            } else {
                Axis::TopBottom
            },
            ratio: Ratio::new(*ratio).unwrap(),
            first: Box::new(node(a, ids)),
            second: Box::new(node(b, ids)),
        },
    }
}

/// A one-window layout grown by splitting picked leaves, with set ratios.
fn tree(shape: &[(usize, bool, bool, u16)]) -> (WorktreeLayout, WindowId, Ids) {
    let mut ids = Ids::default();
    let mut l = WorktreeLayout::new(worktree(0), LayoutRev(1));
    let w = WindowId(ids.next());
    l.open_window(w, PaneId(ids.next()), binding(0), None, true)
        .unwrap();
    for (n, &(pick, axis, side, ratio)) in shape.iter().enumerate() {
        let leaves = l.window(w).unwrap().root.leaves();
        let pane = leaves[pick % leaves.len()].0;
        let div = DividerId(ids.next());
        let axis = if axis {
            Axis::LeftRight
        } else {
            Axis::TopBottom
        };
        let side = if side { Side::Before } else { Side::After };
        let new = PaneId(ids.next());
        // Bindings 1..=22 are unique here; the depth limit may refuse some.
        if l.split(w, pane, new, div, binding(n as u8 + 1), axis, side)
            .is_ok()
        {
            l.set_ratio(w, div, Ratio::new(ratio).unwrap()).unwrap();
        }
    }
    (l, w, ids)
}

type Pair = (DividerId, Axis, Ratio, PaneId, Binding, PaneId, Side);

/// Every split of two leaves, once per leaf to close: the divider, its
/// axis and ratio, the closed leaf, its binding, the kept leaf, and the
/// side the closed leaf was on.
fn leaf_pairs(node: &Node) -> Vec<Pair> {
    let Node::Split {
        divider,
        axis,
        ratio,
        first,
        second,
    } = node
    else {
        return Vec::new();
    };
    let mut out = leaf_pairs(first);
    out.extend(leaf_pairs(second));
    if let (
        Node::Leaf {
            pane: a,
            binding: ab,
            ..
        },
        Node::Leaf {
            pane: b,
            binding: bb,
            ..
        },
    ) = (&**first, &**second)
    {
        out.push((*divider, *axis, *ratio, *a, ab.clone(), *b, Side::Before));
        out.push((*divider, *axis, *ratio, *b, bb.clone(), *a, Side::After));
    }
    out
}

/// Leaf rectangles as exact fractions of the window, computed apart from
/// the model: each split scales its children's coordinates by 1000 and the
/// result is brought to a common denominator.
fn oracle_rects(root: &Node) -> Vec<(PaneId, [u128; 4])> {
    fn walk(
        node: &Node,
        [x0, y0, x1, y1]: [u128; 4],
        depth: u32,
        out: &mut Vec<(PaneId, [u128; 4], u32)>,
    ) {
        match node {
            Node::Leaf { pane, .. } => out.push((*pane, [x0, y0, x1, y1], depth)),
            Node::Split {
                axis,
                ratio,
                first,
                second,
                ..
            } => {
                let r = u128::from(ratio.get());
                let s = |v: u128| v * 1000;
                let [x0, y0, x1, y1] = [s(x0), s(y0), s(x1), s(y1)];
                let (a, b) = match axis {
                    Axis::LeftRight => {
                        let cut = x0 + (x1 - x0) / 1000 * r;
                        ([x0, y0, cut, y1], [cut, y0, x1, y1])
                    }
                    Axis::TopBottom => {
                        let cut = y0 + (y1 - y0) / 1000 * r;
                        ([x0, y0, x1, cut], [x0, cut, x1, y1])
                    }
                };
                walk(first, a, depth + 1, out);
                walk(second, b, depth + 1, out);
            }
        }
    }
    let mut raw = Vec::new();
    walk(root, [0, 0, 1, 1], 0, &mut raw);
    let deepest = raw.iter().map(|r| r.2).max().unwrap_or(0);
    raw.into_iter()
        .map(|(p, c, d)| (p, c.map(|v| v * 1000u128.pow(deepest - d))))
        .collect()
}

/// The touching leaf beyond `from`'s edge sharing the most of it, the
/// earliest in leaf order on a tie.
fn oracle_neighbour(rects: &[(PaneId, [u128; 4])], from: PaneId, dir: Direction) -> Option<PaneId> {
    let [fx0, fy0, fx1, fy1] = rects.iter().find(|r| r.0 == from)?.1;
    let mut best: Option<(u128, PaneId)> = None;
    for &(pane, [x0, y0, x1, y1]) in rects {
        let (touch, lo, hi, plo, phi) = match dir {
            Direction::Right => (x0 == fx1, fy0, fy1, y0, y1),
            Direction::Left => (x1 == fx0, fy0, fy1, y0, y1),
            Direction::Down => (y0 == fy1, fx0, fx1, x0, x1),
            Direction::Up => (y1 == fy0, fx0, fx1, x0, x1),
        };
        let shared = hi.min(phi).saturating_sub(lo.max(plo));
        if pane != from && touch && shared > 0 && best.is_none_or(|(s, _)| shared > s) {
            best = Some((shared, pane));
        }
    }
    best.map(|(_, p)| p)
}

// Pinned cases. Panes A..D, built by hand.

fn id(n: u128) -> Ulid {
    Ulid(0x5000 + n)
}

fn pane(n: u128) -> PaneId {
    PaneId(id(n))
}

fn leaf(n: u128) -> Node {
    Node::leaf(pane(n), binding(n as u8))
}

fn split(d: u128, axis: Axis, ratio: u16, first: Node, second: Node) -> Node {
    Node::Split {
        divider: DividerId(id(100 + d)),
        axis,
        ratio: Ratio::new(ratio).unwrap(),
        first: Box::new(first),
        second: Box::new(second),
    }
}

const A: u128 = 1;
const B: u128 = 2;
const C: u128 = 3;
const D: u128 = 4;

#[test]
fn neighbours_share_an_edge_not_a_corner() {
    use Direction::*;
    // A spans the top 30% on the left, C the top 70% on the right.
    let t = split(
        1,
        Axis::LeftRight,
        500,
        split(2, Axis::TopBottom, 300, leaf(A), leaf(B)),
        split(3, Axis::TopBottom, 700, leaf(C), leaf(D)),
    );
    assert_eq!(t.neighbour(pane(A), Right), Some(pane(C)));
    // B shares 40% with C and 30% with D.
    assert_eq!(t.neighbour(pane(B), Right), Some(pane(C)));
    // D touches only B.
    assert_eq!(t.neighbour(pane(D), Left), Some(pane(B)));
    // Two equal candidates: the earlier leaf.
    let t = split(
        1,
        Axis::LeftRight,
        500,
        split(2, Axis::TopBottom, 500, leaf(A), leaf(B)),
        leaf(C),
    );
    assert_eq!(t.neighbour(pane(C), Left), Some(pane(A)));
    // Diagonal only: nothing.
    let t = split(
        1,
        Axis::LeftRight,
        500,
        split(2, Axis::TopBottom, 500, leaf(A), leaf(B)),
        split(3, Axis::TopBottom, 500, leaf(C), leaf(D)),
    );
    assert_ne!(t.neighbour(pane(A), Right), Some(pane(D)));
}

#[test]
fn rects_tile_the_window() {
    let t = split(
        1,
        Axis::LeftRight,
        333,
        leaf(A),
        split(2, Axis::TopBottom, 777, leaf(B), leaf(C)),
    );
    let r = t.rects();
    let u = Rect::UNIT;
    assert_eq!(
        r[0].1,
        Rect {
            x0: 0,
            y0: 0,
            x1: u / 1000 * 333,
            y1: u
        }
    );
    assert_eq!(r[1].1.x0, r[0].1.x1);
    assert_eq!(r[1].1.y1, r[2].1.y0);
    assert_eq!(r[2].1.y1, u);
}

#[test]
fn cycling_wraps_in_leaf_order() {
    let t = split(
        1,
        Axis::LeftRight,
        500,
        split(2, Axis::TopBottom, 500, leaf(A), leaf(B)),
        leaf(C),
    );
    assert_eq!(t.cycle(pane(A), true), Some(pane(B)));
    assert_eq!(t.cycle(pane(C), true), Some(pane(A)));
    assert_eq!(t.cycle(pane(A), false), Some(pane(C)));
    assert_eq!(leaf(A).cycle(pane(A), true), Some(pane(A)));
}

#[test]
fn resizing_moves_the_nearest_matching_divider() {
    // (A / B) | C
    let t = split(
        1,
        Axis::LeftRight,
        500,
        split(2, Axis::TopBottom, 300, leaf(A), leaf(B)),
        leaf(C),
    );
    let d = |n: u128| DividerId(id(100 + n));
    assert_eq!(
        t.resize_target(pane(A), Axis::LeftRight),
        Some((d(1), Ratio::HALF))
    );
    assert_eq!(
        t.resize_target(pane(B), Axis::TopBottom),
        Some((d(2), Ratio::new(300).unwrap()))
    );
    assert_eq!(t.resize_target(pane(C), Axis::TopBottom), None);
    assert_eq!(leaf(A).resize_target(pane(A), Axis::LeftRight), None);
    assert_eq!(Ratio::MAX.moved(Ratio::STEP), Ratio::MAX);
    assert_eq!(Ratio::MIN.moved(-Ratio::STEP), Ratio::MIN);
    assert_eq!(Ratio::HALF.moved(Ratio::STEP).get(), 540);
}

/// A layout of one window with `root`, `selected` selected.
#[test]
fn selecting_another_pane_of_a_zoomed_window_unzooms_it() {
    let (mut l, w) = window_of(split(1, Axis::LeftRight, 500, leaf(A), leaf(B)), A);
    l.set_zoom(w, true).unwrap();
    l.select_pane(w, pane(A)).unwrap();
    assert!(l.window(w).unwrap().zoomed, "the shown pane stays zoomed");
    l.select_pane(w, pane(B)).unwrap();
    let win = l.window(w).unwrap();
    assert_eq!(win.selected, pane(B));
    assert!(
        !win.zoomed,
        "the newly selected pane shows among the others"
    );
}

fn window_of(root: Node, selected: u128) -> (WorktreeLayout, WindowId) {
    let mut l = WorktreeLayout::new(worktree(0), LayoutRev(1));
    let w = WindowId(id(200));
    l.open_window(w, pane(A), binding(1), None, true).unwrap();
    l.windows[0].root = root;
    l.windows[0].selected = pane(selected);
    l.validate().unwrap();
    (l, w)
}

#[test]
fn swapping_moves_panes_and_leaves_the_splits() {
    // A | (B / (C | D)), with uneven ratios that must stay put.
    let before = split(
        1,
        Axis::LeftRight,
        300,
        leaf(A),
        split(
            2,
            Axis::TopBottom,
            700,
            leaf(B),
            split(3, Axis::LeftRight, 400, leaf(C), leaf(D)),
        ),
    );
    let (mut l, w) = window_of(before.clone(), A);
    l.set_zoom(w, true).unwrap();
    l.swap_panes(w, pane(A), pane(D)).unwrap();
    let win = l.window(w).unwrap();
    assert_eq!(
        win.root,
        split(
            1,
            Axis::LeftRight,
            300,
            leaf(D),
            split(
                2,
                Axis::TopBottom,
                700,
                leaf(B),
                split(3, Axis::LeftRight, 400, leaf(C), leaf(A)),
            ),
        )
    );
    assert_eq!(win.selected, pane(A), "the selection follows its pane");
    assert!(!win.zoomed, "a swap shows: it unzooms");
    l.validate().unwrap();

    // Swapping back restores the tree; a pane with itself changes nothing.
    l.swap_panes(w, pane(D), pane(A)).unwrap();
    assert_eq!(l.window(w).unwrap().root, before);
    l.set_zoom(w, true).unwrap();
    let same = l.clone();
    l.swap_panes(w, pane(B), pane(B)).unwrap();
    assert_eq!(l, same);

    // An unknown pane or window is refused and changes nothing.
    assert_eq!(
        l.swap_panes(w, pane(A), pane(9)),
        Err(LayoutError::NotFound)
    );
    assert_eq!(
        l.swap_panes(WindowId(id(201)), pane(A), pane(B)),
        Err(LayoutError::NotFound)
    );
    assert_eq!(l, same);
}

#[test]
fn rotating_moves_every_pane_one_place() {
    // A | (B / C)
    let t = split(
        1,
        Axis::LeftRight,
        300,
        leaf(A),
        split(2, Axis::TopBottom, 700, leaf(B), leaf(C)),
    );
    let (mut l, w) = window_of(t.clone(), B);
    l.set_zoom(w, true).unwrap();
    l.rotate_panes(w, true).unwrap();
    let win = l.window(w).unwrap();
    assert_eq!(
        win.root,
        split(
            1,
            Axis::LeftRight,
            300,
            leaf(C),
            split(2, Axis::TopBottom, 700, leaf(A), leaf(B)),
        )
    );
    assert_eq!(win.selected, pane(B));
    assert!(!win.zoomed);
    l.rotate_panes(w, false).unwrap();
    assert_eq!(l.window(w).unwrap().root, t);
    l.rotate_panes(w, true).unwrap();
    l.rotate_panes(w, true).unwrap();
    l.rotate_panes(w, true).unwrap();
    assert_eq!(l.window(w).unwrap().root, t, "three places go round");

    // A window of one pane has nothing to rotate.
    let (mut l, w) = window_of(leaf(A), A);
    let same = l.clone();
    l.rotate_panes(w, true).unwrap();
    assert_eq!(l, same);
}

/// The tree as text: `|` beside, `/` stacked.
fn drawn(node: &Node) -> String {
    match node {
        Node::Leaf { pane: p, .. } => (1..=9)
            .find(|n| pane(*n) == *p)
            .map_or("?".into(), |n| n.to_string()),
        Node::Split {
            axis,
            first,
            second,
            ..
        } => {
            let line = match axis {
                Axis::LeftRight => '|',
                Axis::TopBottom => '/',
            };
            format!("({}{line}{})", drawn(first), drawn(second))
        }
    }
}

fn steps(l: &mut WorktreeLayout, w: WindowId, n: usize) -> Vec<String> {
    (0..n)
        .map(|_| {
            l.next_layout(w).unwrap();
            l.validate().unwrap();
            drawn(&l.window(w).unwrap().root)
        })
        .collect()
}

/// Every pane beside the ones before it, each split half of the last.
fn columns(n: u128) -> Node {
    (1..n).rev().fold(leaf(n), |rest, at| {
        split(at, Axis::LeftRight, 500, leaf(at), rest)
    })
}

#[test]
fn next_layout_goes_through_the_presets_and_round() {
    let cycles: [(u128, &[&str]); 4] = [
        (2, &["(1/2)", "(1|2)"]),
        (
            3,
            &[
                "(1/(2/3))",
                "(1|(2/3))",
                "(1/(2|3))",
                "((1|2)/3)",
                "(1|(2|3))",
            ],
        ),
        (
            4,
            &[
                "((1/2)/(3/4))",
                "(1|(2/(3/4)))",
                "(1/(2|(3|4)))",
                "((1|2)/(3|4))",
                "((1|2)|(3|4))",
            ],
        ),
        (
            5,
            &[
                "((1/2)/(3/(4/5)))",
                "(1|((2/3)/(4/5)))",
                "(1/((2|3)|(4|5)))",
                "((1|(2|3))/(4|5))",
                "((1|2)|(3|(4|5)))",
            ],
        ),
    ];
    for (n, cycle) in cycles {
        let (mut l, w) = window_of(columns(n), B);
        let before = l.window(w).unwrap().clone();
        assert_eq!(steps(&mut l, w, cycle.len()), cycle, "{n} panes");
        let once = l.window(w).unwrap().clone();
        assert_eq!(steps(&mut l, w, cycle.len()), cycle, "{n} panes again");
        let after = l.window(w).unwrap();
        assert_eq!(after.root.rects(), once.root.rects(), "the same shares");
        assert_eq!(after.root.leaves(), before.root.leaves());
        assert_eq!(after.selected, pane(B));
        let mut distinct = cycle.to_vec();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), cycle.len());
    }
}

#[test]
fn layout_presets_share_the_tab() {
    // In percent of the tab.
    let sizes = |l: &WorktreeLayout, w| -> Vec<(u128, u128)> {
        let part = |a, b| (b - a) * 100 / Rect::UNIT;
        (l.window(w).unwrap().root.rects().into_iter())
            .map(|(_, r)| (part(r.x0, r.x1), part(r.y0, r.y1)))
            .collect()
    };
    let (mut l, w) = window_of(columns(4), A);
    for expected in [
        [(100, 25); 4],
        [(60, 100), (40, 33), (40, 33), (40, 33)],
        [(100, 60), (33, 40), (33, 40), (33, 40)],
        [(50, 50); 4],
        [(25, 100); 4],
    ] {
        l.next_layout(w).unwrap();
        assert_eq!(sizes(&l, w), expected);
    }
}

#[test]
fn next_layout_keeps_two_panes_shares() {
    for (was, now) in [
        (Axis::TopBottom, Axis::LeftRight),
        (Axis::LeftRight, Axis::TopBottom),
    ] {
        let (mut l, w) = window_of(split(1, was, 300, leaf(A), leaf(B)), B);
        l.set_zoom(w, true).unwrap();
        l.next_layout(w).unwrap();
        let win = l.window(w).unwrap();
        assert_eq!(win.root, split(1, now, 300, leaf(A), leaf(B)));
        assert_eq!(win.selected, pane(B));
        assert!(!win.zoomed, "as a swap, so the change shows");
    }
}

#[test]
fn next_layout_reads_the_tree_and_not_its_shares() {
    // Main left with both dividers dragged goes on to main top.
    let right = split(2, Axis::TopBottom, 800, leaf(B), leaf(C));
    let (mut l, w) = window_of(split(1, Axis::LeftRight, 200, leaf(A), right), A);
    assert_eq!(steps(&mut l, w, 1), ["(1/(2|3))"]);

    // A | (B / (C | D)) is no preset.
    let inner = split(3, Axis::LeftRight, 500, leaf(C), leaf(D));
    let right = split(2, Axis::TopBottom, 500, leaf(B), inner);
    let (mut l, w) = window_of(split(1, Axis::LeftRight, 500, leaf(A), right), C);
    assert_eq!(steps(&mut l, w, 1), ["((1|2)|(3|4))"]);
    assert_eq!(l.window(w).unwrap().selected, pane(C));

    let (mut l, w) = window_of(leaf(A), A);
    let same = l.clone();
    l.next_layout(w).unwrap();
    assert_eq!(l, same, "one pane has nothing to arrange");
}

fn three_tabs() -> (WorktreeLayout, [WindowId; 3]) {
    let mut l = WorktreeLayout::new(worktree(0), LayoutRev(1));
    let w = [WindowId(id(201)), WindowId(id(202)), WindowId(id(203))];
    for (n, w) in w.iter().enumerate() {
        l.open_window(*w, pane(n as u128 + 1), binding(n as u8 + 1), None, true)
            .unwrap();
    }
    (l, w)
}

#[test]
fn tabs_number_in_order_and_close_to_the_previous() {
    let (mut l, w) = three_tabs();
    assert_eq!(l.active, Some(w[2]));
    assert_eq!(l.previous, Some(w[1]));
    assert_eq!(l.number(w[0]), Some(1));
    assert_eq!(l.numbered(3).map(|x| x.id), Some(w[2]));
    assert!(l.numbered(0).is_none() && l.numbered(4).is_none());

    l.select_window(w[0]).unwrap();
    l.close_window(w[0]).unwrap();
    // The previous tab takes over, and the history it left is cleared.
    assert_eq!((l.active, l.previous), (Some(w[2]), None));
    assert_eq!(l.number(w[1]), Some(1));

    // Without history, the tab now in its place, else the one before.
    let (mut l, w) = three_tabs();
    l.select_window(w[1]).unwrap();
    l.close_window(w[2]).unwrap();
    assert_eq!(l.active, Some(w[1]));
    l.close_window(w[1]).unwrap();
    assert_eq!((l.active, l.previous), (Some(w[0]), None));
    l.close_window(w[0]).unwrap();
    assert_eq!((l.active, l.previous), (None, None));
    l.validate().unwrap();
}

#[test]
fn a_background_tab_keeps_the_selection() {
    let (mut l, w) = three_tabs();
    let bg = WindowId(id(300));
    l.open_window(bg, pane(30), binding(30), Some(" cmd ".into()), false)
        .unwrap();
    assert_eq!((l.active, l.previous), (Some(w[2]), Some(w[1])));
    assert_eq!(l.window(bg).unwrap().name.as_deref(), Some("cmd"));
    l.move_window(bg, Some(w[0])).unwrap();
    assert_eq!(l.number(bg), Some(1));
    l.move_window(bg, None).unwrap();
    assert_eq!(l.number(bg), Some(4));
}

#[test]
fn closing_the_last_pane_closes_the_tab() {
    let (mut l, w) = three_tabs();
    assert_eq!(l.close_pane(w[1], pane(2)), Ok(binding(2)));
    assert!(l.window(w[1]).is_none());
    assert_eq!(l.close_pane(w[1], pane(2)), Err(LayoutError::NotFound));
}

#[test]
fn closing_the_selected_pane_selects_its_neighbour_and_unzooms_a_lone_leaf() {
    let mut l = WorktreeLayout::new(worktree(0), LayoutRev(1));
    let w = WindowId(id(200));
    l.open_window(w, pane(A), binding(1), None, true).unwrap();
    let div = |n: u128| DividerId(id(100 + n));
    l.split(
        w,
        pane(A),
        pane(B),
        div(1),
        binding(2),
        Axis::LeftRight,
        Side::After,
    )
    .unwrap();
    l.split(
        w,
        pane(B),
        pane(C),
        div(2),
        binding(3),
        Axis::TopBottom,
        Side::After,
    )
    .unwrap();
    // A | (B / C), C selected.
    l.set_zoom(w, true).unwrap();
    l.close_pane(w, pane(C)).unwrap();
    let win = l.window(w).unwrap();
    assert_eq!(win.selected, pane(B));
    assert!(win.zoomed, "two leaves left: still zoomed");
    l.close_pane(w, pane(B)).unwrap();
    let win = l.window(w).unwrap();
    assert_eq!(win.selected, pane(A));
    assert!(!win.zoomed);
    l.set_zoom(w, true).unwrap();
    assert!(!l.window(w).unwrap().zoomed);

    // A first child gives way to the first leaf of its sibling.
    l.split(
        w,
        pane(A),
        pane(B),
        div(3),
        binding(2),
        Axis::LeftRight,
        Side::After,
    )
    .unwrap();
    l.split(
        w,
        pane(B),
        pane(C),
        div(4),
        binding(3),
        Axis::TopBottom,
        Side::After,
    )
    .unwrap();
    l.select_pane(w, pane(A)).unwrap();
    l.close_pane(w, pane(A)).unwrap();
    assert_eq!(l.window(w).unwrap().selected, pane(B));
}

#[test]
fn edits_refuse_duplicates_and_limits() {
    let (mut l, w) = three_tabs();
    // A binding already shown.
    assert_eq!(
        l.split(
            w[0],
            pane(1),
            pane(9),
            DividerId(id(109)),
            binding(2),
            Axis::LeftRight,
            Side::After
        ),
        Err(LayoutError::Duplicate)
    );
    // A pane ID already used.
    assert_eq!(
        l.split(
            w[0],
            pane(1),
            pane(2),
            DividerId(id(109)),
            binding(9),
            Axis::LeftRight,
            Side::After
        ),
        Err(LayoutError::Duplicate)
    );
    assert_eq!(
        l.open_window(w[0], pane(9), binding(9), None, true),
        Err(LayoutError::Duplicate)
    );
    assert_eq!(
        l.rename(w[0], Some("x".repeat(201))),
        Err(LayoutError::Limit)
    );
    // Depth: a chain of splits stops at MAX_DEPTH.
    let mut ids = Ids::default();
    let mut l = WorktreeLayout::new(worktree(0), LayoutRev(1));
    let win = WindowId(ids.next());
    let mut last = PaneId(ids.next());
    l.open_window(win, last, binding(0), None, true).unwrap();
    let mut made = 0;
    for n in 1..20u8 {
        let new = PaneId(ids.next());
        match l.split(
            win,
            last,
            new,
            DividerId(ids.next()),
            binding(n),
            Axis::LeftRight,
            Side::After,
        ) {
            Ok(()) => made += 1,
            Err(e) => {
                assert_eq!(e, LayoutError::Limit);
                break;
            }
        }
        last = new;
    }
    assert_eq!(made, chasm_protocol::layout::MAX_DEPTH);
    l.validate().unwrap();
}

#[test]
fn validation_catches_broken_records() {
    let (l, _) = three_tabs();
    let mut bad = l.clone();
    bad.previous = bad.active;
    assert!(bad.validate().is_err());
    let mut bad = l.clone();
    bad.active = None;
    assert!(bad.validate().is_err());
    let mut bad = l.clone();
    bad.windows[0].selected = pane(9);
    assert!(bad.validate().is_err());
    let mut bad = l.clone();
    bad.windows[0].zoomed = true;
    assert!(bad.validate().is_err());
    let mut bad = l.clone();
    bad.windows[1].root = Node::leaf(pane(2), binding(1));
    assert!(bad.validate().is_err());
    // The same binding in two worktrees.
    let mut other = WorktreeLayout::new(worktree(1), LayoutRev(1));
    other
        .open_window(WindowId(id(400)), pane(40), binding(1), None, true)
        .unwrap();
    assert!(validate_workspace([&l, &other]).is_err());
}

/// Every direction from every pane of the three-pane layouts and the
/// 2×2 grids, at even and uneven splits.
#[test]
fn every_direction_from_every_pane_of_small_layouts() {
    use Direction::*;
    let dirs = [Left, Down, Up, Right];
    // What each of A, B, C, D reaches going left, down, up and right.
    let check = |t: &Node, expected: &[(u128, [Option<u128>; 4])]| {
        for (from, want) in expected {
            for (dir, want) in dirs.into_iter().zip(want) {
                assert_eq!(
                    t.neighbour(pane(*from), dir),
                    want.map(pane),
                    "from {from} going {dir:?} in {t:?}"
                );
            }
        }
    };
    for ratio in [100, 300, 500, 700, 900] {
        for inner in [100, 500, 900] {
            // Into a split side, the pane sharing more of the edge; at
            // an even split, the first.
            let more = |first, second| Some(if inner < 500 { second } else { first });
            // A | B over C: a chat beside two stacked terminals.
            let t = split(
                1,
                Axis::LeftRight,
                ratio,
                leaf(A),
                split(2, Axis::TopBottom, inner, leaf(B), leaf(C)),
            );
            check(
                &t,
                &[
                    (A, [None, None, None, more(B, C)]),
                    (B, [Some(A), Some(C), None, None]),
                    (C, [Some(A), None, Some(B), None]),
                ],
            );
            // A over B, beside C.
            let t = split(
                1,
                Axis::LeftRight,
                ratio,
                split(2, Axis::TopBottom, inner, leaf(A), leaf(B)),
                leaf(C),
            );
            check(
                &t,
                &[
                    (A, [None, Some(B), None, Some(C)]),
                    (B, [None, None, Some(A), Some(C)]),
                    (C, [more(A, B), None, None, None]),
                ],
            );
            // A above B | C.
            let t = split(
                1,
                Axis::TopBottom,
                ratio,
                leaf(A),
                split(2, Axis::LeftRight, inner, leaf(B), leaf(C)),
            );
            check(
                &t,
                &[
                    (A, [None, more(B, C), None, None]),
                    (B, [None, None, Some(A), Some(C)]),
                    (C, [Some(B), None, Some(A), None]),
                ],
            );
            // A | B above C.
            let t = split(
                1,
                Axis::TopBottom,
                ratio,
                split(2, Axis::LeftRight, inner, leaf(A), leaf(B)),
                leaf(C),
            );
            check(
                &t,
                &[
                    (A, [None, Some(C), None, Some(B)]),
                    (B, [Some(A), Some(C), None, None]),
                    (C, [None, None, more(A, B), None]),
                ],
            );
        }
        // 2×2, as columns of rows and as rows of columns:
        // A | C
        // B | D
        let cols = split(
            1,
            Axis::LeftRight,
            ratio,
            split(2, Axis::TopBottom, 500, leaf(A), leaf(B)),
            split(3, Axis::TopBottom, 500, leaf(C), leaf(D)),
        );
        let rows = split(
            1,
            Axis::TopBottom,
            500,
            split(2, Axis::LeftRight, ratio, leaf(A), leaf(C)),
            split(3, Axis::LeftRight, ratio, leaf(B), leaf(D)),
        );
        for t in [cols, rows] {
            check(
                &t,
                &[
                    (A, [None, Some(B), None, Some(C)]),
                    (B, [None, None, Some(A), Some(D)]),
                    (C, [Some(A), Some(D), None, None]),
                    (D, [Some(B), None, Some(C), None]),
                ],
            );
        }
    }
}
