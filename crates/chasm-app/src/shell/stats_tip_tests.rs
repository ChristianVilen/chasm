//! What shows while the pointer rests on a worktree's diff stats: the
//! heading's hover card, or where there is none, the stats' tooltip.

use std::rc::Rc;
use std::time::Duration;

use chasm_protocol::{DiffStat, SessionStatus, TerminalKind};
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::workspace_events;
use super::*;
use crate::resources::{Latest, tests::snapshot};
use crate::sidebar::model::tests::{project, session, setup_row, terminal, worktree};

const CARD: &str = "worktree-hover-card";
const TIP: &str = "stats-tip-/w";

/// A worktree with changes, an agent if `staffed` and else a shell, once chasmd has
/// `sampled` its processes.
fn shown(
    cx: &mut TestAppContext,
    staffed: bool,
    sampled: bool,
    more: Vec<Row>,
) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    let mut checkout = worktree("p", "/w", Some("w"), false);
    if let Row::Worktree(w) = &mut checkout {
        let stat = |files, added, deleted| DiffStat {
            files,
            added,
            deleted,
        };
        w.base = Some("main".into());
        w.commits = 2;
        w.uncommitted = Some(stat(1, 2, 1));
        w.diff = Some(stat(5, 40, 9));
    }
    let mut rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
        checkout,
    ];
    if staffed {
        let mut agent = session(1, "/w", Some("p"), SessionStatus::Idle {});
        if let Row::Session(s) = &mut agent {
            s.worktree = Some(WorktreeRef {
                project: ProjectId("p".into()),
                path: "/w".into(),
            });
        }
        rows.push(agent);
    } else {
        // Its shell lists the worktree, and is no reason for a card.
        rows.push(terminal(3, "p", "/w", TerminalKind::Shell {}));
    }
    rows.extend(more);
    shell.update(cx, |shell, _| shell.window_visible = true);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let workspace = workspace_events(cx, 0, vec![]);
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    if sampled {
        sample(&shell, cx);
    }
    (shell, cx)
}

fn sample(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        let latest = Latest {
            jobs: Some(Rc::new(snapshot(vec![], None))),
            memory: Default::default(),
            model: shell.model.clone(),
        };
        Latest::set_for_host(shell.host.id(), latest, cx);
        cx.notify();
    });
    cx.run_until_parked();
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("no {selector}"))
}

/// Moves to `at` and rests there, checking all along that the card and
/// the tooltip never show together. Whether each shows in the end.
fn rest(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) -> (bool, bool) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    let mut seen = (false, false);
    for _ in 0..30 {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        seen = (
            cx.debug_bounds(CARD).is_some(),
            cx.debug_bounds(TIP).is_some(),
        );
        assert_ne!(seen, (true, true), "the tooltip and the card overlap");
        cx.executor().advance_clock(Duration::from_millis(50));
    }
    seen
}

#[gpui::test]
fn the_card_alone_shows_over_the_stats_and_stays_along_the_row(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, true, true, vec![]);
    for part in ["uncommitted-/w", "branch-/w"] {
        let at = bounds(cx, part).center();
        assert_eq!(rest(cx, at), (true, false), "{part}");
    }
    let card = bounds(cx, CARD);
    let row = bounds(cx, "worktree-/w");
    let name = point(row.left() + px(30.), row.center().y);
    assert_eq!(rest(cx, name), (true, false));
    let stats = bounds(cx, "branch-/w").center();
    assert_eq!(rest(cx, stats), (true, false));
    assert_eq!(bounds(cx, CARD), card);
}

#[gpui::test]
fn the_tooltip_alone_shows_where_there_is_no_card(cx: &mut TestAppContext) {
    // Nothing runs there, or chasmd hasn't sampled what does.
    for (staffed, sampled) in [(false, true), (true, false)] {
        let (_, cx) = shown(cx, staffed, sampled, vec![]);
        let at = bounds(cx, "branch-/w").center();
        assert_eq!(rest(cx, at), (false, true), "{staffed} {sampled}");
    }
}

#[gpui::test]
fn the_tooltip_gives_way_to_a_card_that_comes(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, true, false, vec![]);
    let at = bounds(cx, "branch-/w").center();
    assert_eq!(rest(cx, at), (false, true));
    sample(&shell, cx);
    assert_eq!(rest(cx, at), (true, false));
}

#[gpui::test]
fn a_pressed_heading_leaves_the_stats_their_tooltip(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, true, true, vec![]);
    let row = bounds(cx, "worktree-/w");
    let name = point(row.left() + px(30.), row.center().y);
    assert_eq!(rest(cx, name), (true, false));
    cx.simulate_click(name, Modifiers::none());
    let at = bounds(cx, "branch-/w").center();
    assert_eq!(rest(cx, at), (false, true));
}

#[gpui::test]
fn a_setup_s_tag_keeps_the_card_away(cx: &mut TestAppContext) {
    let op = "01JEB6Q8Z3M4N5P6Q7R8S9T0VX".parse().unwrap();
    let setup = setup_row(op, "/w", chasm_protocol::WorktreeOpState::Running {});
    let (_, cx) = shown(cx, true, true, vec![Row::WorktreeOp(Box::new(setup))]);
    let row = bounds(cx, "worktree-/w");
    let name = point(row.left() + px(30.), row.center().y);
    assert_eq!(rest(cx, name), (true, false));
    let tag = bounds(cx, "worktree-op-/w").center();
    assert_eq!(rest(cx, tag), (false, false));
}
