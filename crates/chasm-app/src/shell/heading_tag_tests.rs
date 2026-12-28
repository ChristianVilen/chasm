//! The tag on a worktree's heading, of what landed on its branch or what
//! its merge or setup is at: it holds still under the pointer, clear of the
//! buttons a hover reveals at the heading's end.

use std::rc::Rc;
use std::time::Duration;

use chasm_protocol::{MergeState, Row, SessionStatus, WorktreeMergeRow};
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::workspace_events;
use super::*;
use crate::resources::{Latest, tests::snapshot};
use crate::sidebar::model::tests::{id, project, session, worktree};

const CARD: &str = "worktree-hover-card";
const HEADING: &str = "worktree-/w";
const LANDED: &str = "landed-/w";

/// The row that gives the heading of a branch its tag.
type Tag = fn(&str) -> Row;

/// A merge of `branch`, at `path`, into `into`.
fn merge(branch: &str, path: &str, into: &str, state: MergeState) -> Row {
    Row::WorktreeMerge(WorktreeMergeRow {
        worktree: WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        },
        branch: branch.into(),
        into: into.into(),
        ..crate::sidebar::merge::tests::merge(state).row
    })
}

/// What `branch` says once a merge landed on it.
fn landed(branch: &str) -> Row {
    let state = MergeState::Landed {
        head: None,
        commits: Some(1),
        removed: true,
        until_ms: None,
    };
    merge("topic", "/topic", branch, state)
}

/// A worktree on `branch` with an agent, which leads a worker in another
/// if `leads`, and what `tag` adds.
fn shown<'a>(
    cx: &'a mut TestAppContext,
    branch: &str,
    leads: bool,
    tag: Tag,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    let agent = |n, path: &str, parent| {
        let mut row = session(n, path, Some("p"), SessionStatus::Idle {});
        if let Row::Session(s) = &mut row {
            s.parent = parent;
            s.worktree = Some(WorktreeRef {
                project: ProjectId("p".into()),
                path: path.into(),
            });
        }
        row
    };
    let mut rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
        worktree("p", "/w", Some(branch), false),
        agent(1, "/w", None),
        tag(branch),
    ];
    if leads {
        rows.push(worktree("p", "/worker", Some("worker"), false));
        rows.push(agent(2, "/worker", Some(id(1))));
    }
    shell.update(cx, |shell, _| shell.window_visible = true);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let workspace = workspace_events(cx, 0, vec![]);
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    // The hover card shows only once chasmd has sampled the processes.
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
    (shell, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("no {selector}"))
}

fn hover(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
}

/// Rests the pointer at `at`. Whether the worktree's card shows then.
fn carded(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) -> bool {
    hover(cx, at);
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    cx.debug_bounds(CARD).is_some()
}

#[gpui::test]
fn what_landed_keeps_the_card_away(cx: &mut TestAppContext) {
    let (_, cx) = shown(cx, "dev", false, landed);
    let heading = bounds(cx, HEADING);
    let name = point(heading.left() + px(30.), heading.center().y);
    assert!(carded(cx, name));
    let tag = bounds(cx, LANDED).center();
    assert!(!carded(cx, tag));
}

/// One of the worktree's card and that of its pull request shows at a time,
/// and one takes the place of the other at once.
#[gpui::test]
fn the_pull_request_s_card_takes_the_heading_s_place(cx: &mut TestAppContext) {
    let with_pull = |branch: &str| {
        let mut row = worktree("p", "/w", Some(branch), false);
        if let Row::Worktree(w) = &mut row {
            w.pr = Some(chasm_protocol::PullRequest {
                number: 7,
                ..Default::default()
            });
        }
        row
    };
    let (_, cx) = shown(cx, "dev", false, with_pull);
    let step = Duration::from_millis(25);
    // Which show at each step of a second.
    let watch = |cx: &mut VisualTestContext| -> Vec<(bool, bool)> {
        (0..40)
            .map(|_| {
                cx.executor().advance_clock(step);
                cx.run_until_parked();
                let pull = cx.debug_bounds("pr-card").is_some();
                (cx.debug_bounds(CARD).is_some(), pull)
            })
            .collect()
    };
    let heading = bounds(cx, HEADING);
    let name = point(heading.left() + px(30.), heading.center().y);
    let badge = bounds(cx, "worktree-pr").center();

    // Straight onto the badge: the heading's card never shows.
    hover(cx, badge);
    let seen = watch(cx);
    assert!(seen.iter().all(|(heading, _)| !heading), "{seen:?}");
    assert_eq!(seen.last(), Some(&(false, true)));
    for (to, last) in [(name, (true, false)), (badge, (false, true))] {
        hover(cx, to);
        let seen = watch(cx);
        assert!(seen.iter().all(|(a, b)| a != b), "{seen:?}");
        assert_eq!(seen.last(), Some(&last));
    }
    // Back from the card, along the heading.
    let card = bounds(cx, "pr-card").center();
    hover(cx, card);
    assert_eq!(watch(cx).last(), Some(&(false, true)));
    for x in 0..12 {
        hover(cx, name + point(px(4. * x as f32), px(0.)));
        cx.executor().advance_clock(step * 2);
        cx.run_until_parked();
        let seen = [CARD, "pr-card"].map(|card| cx.debug_bounds(card).is_some());
        assert!(seen[0] != seen[1], "{x}: {seen:?}");
    }
    hover(cx, badge);
    watch(cx);
    // A press ends both until the pointer leaves the heading.
    cx.simulate_click(badge, Modifiers::none());
    assert_eq!(watch(cx).last(), Some(&(false, false)));
}

/// The main checkout beside a remote branch it is `behind`, or whose last
/// check failed.
fn main_beside(behind: Option<u64>) -> Row {
    let mut row = worktree("p", "/repo", Some("main"), true);
    if let Row::Worktree(w) = &mut row {
        w.upstream = Some(chasm_protocol::UpstreamRow {
            name: "origin/main".into(),
            behind,
            ahead: 0,
            failed: behind.is_none(),
            checked_ms: None,
        });
    }
    row
}

/// Nothing runs in the main checkout, which otherwise has no card.
#[gpui::test]
fn a_failed_check_has_a_card_even_where_nothing_runs(cx: &mut TestAppContext) {
    let failed: [(Tag, bool); 2] = [
        (|_| main_beside(None), true),
        (|_| main_beside(Some(0)), false),
    ];
    for (tag, shows) in failed {
        let (_, cx) = shown(cx, "dev", false, tag);
        let heading = bounds(cx, "worktree-/repo");
        let name = point(heading.left() + px(30.), heading.center().y);
        assert_eq!(carded(cx, name), shows);
    }
}

#[gpui::test]
fn a_merging_worktrees_card_keeps_its_diff(cx: &mut TestAppContext) {
    let queued = |branch: &str| {
        let ahead = vec!["other".into()];
        merge(branch, "/w", "main", MergeState::Queued { ahead })
    };
    let (_, cx) = shown(cx, "dev", false, queued);
    let mut changed = worktree("p", "/w", Some("dev"), false);
    if let Row::Worktree(w) = &mut changed {
        w.diff = Some(chasm_protocol::DiffStat {
            files: 3,
            added: 236,
            deleted: 292,
        });
    }
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, false, 1, vec![changed]), cx);
    });
    cx.run_until_parked();
    let heading = bounds(cx, HEADING);
    assert!(carded(
        cx,
        point(heading.left() + px(30.), heading.center().y)
    ));
    let diff = bounds(cx, "merge-diff-dev");
    assert!(bounds(cx, CARD).contains(&diff.center()));
}
