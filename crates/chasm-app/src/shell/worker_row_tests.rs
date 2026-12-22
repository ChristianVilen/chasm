//! The buttons a worker's row under its lead shows while hovered: those of
//! any session's line, over its time and diff stats but clear of what a
//! merge, a setup or a question says there.

use chasm_protocol::{
    Action, AttentionReason, DiffStat, EffectiveAttention, FetchReq, Row, SessionStatus,
};
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{acted, workspace_events};
use super::*;
use crate::sidebar::model::tests::{id, project, session, setup_row, worktree};

const BRANCH: &str = "a-worker-branch-too-long-for-the-narrowest-sidebar";

/// A lead, agent 1, and its worker, agent 2, in a worktree of its own,
/// after `change` to the worker's rows and with `more` rows.
fn shown(
    cx: &mut TestAppContext,
    status: SessionStatus,
    change: impl Fn(&mut Row),
    more: Vec<Row>,
) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    // Placed in its worktree, as chasmd does.
    let agent = |n, path: &str, status, parent| {
        let mut row = session(n, path, Some("p"), status);
        if let Row::Session(s) = &mut row {
            s.parent = parent;
            s.worktree = Some(WorktreeRef {
                project: ProjectId("p".into()),
                path: path.into(),
            });
        }
        row
    };
    let mut worker = agent(2, "/w", status, Some(id(1)));
    let mut checkout = worktree("p", "/w", Some(BRANCH), false);
    change(&mut worker);
    change(&mut checkout);
    let mut rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
        worktree("p", "/lead", Some("lead"), false),
        checkout,
        agent(1, "/lead", SessionStatus::Idle {}, None),
        worker,
    ];
    rows.extend(more);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let workspace = workspace_events(cx, 0, vec![]);
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    assert!(
        part(cx, "worker-branch").is_some(),
        "the worker isn't nested"
    );
    (shell, cx)
}

/// Where the worker's `part` is drawn, if it is.
fn part(cx: &mut VisualTestContext, part: &str) -> Option<Bounds<Pixels>> {
    let selector = format!("{part}-{}", id(2));
    cx.debug_bounds(Box::leak(selector.into_boxed_str()))
}

fn hover(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
}

/// Rests the pointer on the start of the worker's row.
fn hover_row(cx: &mut VisualTestContext) {
    let row = part(cx, "agent").expect("the worker has a row");
    hover(cx, point(row.left() + px(6.), row.center().y));
}

fn asks(row: &mut Row) {
    if let Row::Session(s) = row {
        let reason = AttentionReason::Question {};
        s.effective_attention = Some(EffectiveAttention {
            rank: reason.rank(),
            reason,
            cause_id: "q".into(),
            cause_ms: 1,
        });
    }
}

fn changed(row: &mut Row) {
    if let Row::Worktree(w) = row {
        w.uncommitted = Some(DiffStat {
            files: 1,
            added: 2,
            deleted: 1,
        });
    }
}

#[gpui::test]
fn a_hovered_worker_offers_its_menu_and_archive(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, SessionStatus::Idle {}, |_| {}, vec![]);
    assert_eq!((part(cx, "menu"), part(cx, "archive")), (None, None));
    hover_row(cx);
    let menu = part(cx, "menu").expect("no menu button");
    let archive = part(cx, "archive").expect("no Archive button");
    assert!(menu.right() <= archive.left());
    cx.simulate_click(archive.center(), Modifiers::none());
    cx.run_until_parked();
    let archived = acted(cx)
        .into_iter()
        .any(|(_, a)| matches!(a, Action::Archive { session, .. } if session == id(2)));
    assert!(archived, "{:?}", acted(cx));
}

#[gpui::test]
fn a_working_worker_offers_only_its_menu(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, SessionStatus::Working {}, |_| {}, vec![]);
    hover_row(cx);
    assert_eq!(part(cx, "archive"), None);
    let menu = part(cx, "menu").expect("no menu button").center();
    cx.simulate_click(menu, Modifiers::none());
    cx.run_until_parked();
    let selected = shell.read_with(cx, |s, _| s.selected());
    assert_ne!(selected, Some(Selection::Agent(id(2))), "the row took it");
}

#[gpui::test]
fn the_buttons_cover_the_time_and_the_diff_and_move_nothing(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    for change in [|_: &mut Row| {}, changed] {
        for zoom in [1., 22. / 14.] {
            let (_, cx) = shown(cx, SessionStatus::Idle {}, change, vec![]);
            cx.update(|_, cx| chasm_ui::theme::set_zoom(zoom, cx));
            cx.run_until_parked();
            let at_rest = (part(cx, "worker-branch"), part(cx, "worker-end"));
            hover_row(cx);
            let hovered = (part(cx, "worker-branch"), part(cx, "worker-end"));
            assert_eq!(at_rest, hovered);
            let archive = part(cx, "archive").expect("no Archive button");
            let row = part(cx, "agent").unwrap();
            assert!(archive.right() <= row.right());
            if let Some(end) = hovered.1 {
                assert!(archive.intersects(&end));
            }
        }
    }
}

#[gpui::test]
fn the_buttons_stand_before_a_setup_and_a_question(cx: &mut TestAppContext) {
    cx.update(chasm_ui::theme::init);
    let op = "01JEB6Q8Z3M4N5P6Q7R8S9T0VX".parse().unwrap();
    let setup = || setup_row(op, "/w", chasm_protocol::WorktreeOpState::Running {});
    let quiet: fn(&mut Row) = |_| {};
    let asking: fn(&mut Row) = asks;
    for (change, more) in [
        (quiet, vec![Row::WorktreeOp(Box::new(setup()))]),
        (asking, vec![]),
    ] {
        for zoom in [1., 22. / 14.] {
            let (_, cx) = shown(cx, SessionStatus::Idle {}, change, more.clone());
            cx.update(|_, cx| chasm_ui::theme::set_zoom(zoom, cx));
            cx.run_until_parked();
            let end = part(cx, "worker-end").expect("the row says nothing");
            hover_row(cx);
            assert_eq!(part(cx, "worker-end"), Some(end));
            let archive = part(cx, "archive").expect("no Archive button");
            assert!(archive.right() <= end.left());
            // Past the row's number and status.
            let (row, menu) = (part(cx, "agent").unwrap(), part(cx, "menu").unwrap());
            assert!(menu.left() >= row.left() + px(38. * zoom), "{menu:?}");
        }
    }
}

#[gpui::test]
fn resting_on_the_buttons_opens_no_hover_card(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, SessionStatus::Idle {}, |_| {}, vec![]);
    let peeks = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(crate::sidebar::peek::DWELL * 2);
        cx.run_until_parked();
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.read_with(cx, |hub, _| {
            (hub.asked().iter())
                .filter(
                    |(_, req)| matches!(req, FetchReq::Peek { session, .. } if *session == id(2)),
                )
                .count()
        })
    };
    hover_row(cx);
    let archive = part(cx, "archive").unwrap().center();
    hover(cx, archive);
    assert_eq!(peeks(cx), 0);
    hover_row(cx);
    assert_eq!(peeks(cx), 1);
}
