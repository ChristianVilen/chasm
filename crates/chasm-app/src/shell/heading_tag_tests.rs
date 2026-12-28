//! The hover card of a worktree's heading that has a tag.

use std::rc::Rc;
use std::time::Duration;

use chasm_protocol::{
    HistoryCommit, Key, MergeState, Op, Row, ServerMsg, SessionStatus, SubId, WorktreeMergeRow,
};
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px};

use crate::chat::commit_links::CommitProbe;
use crate::sidebar::hover_card::{DWELL, GRACE};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::workspace_events;
use super::*;
use crate::resources::{Latest, tests::snapshot};
use crate::sidebar::model::tests::{id, project, session, worktree};

const CARD: &str = "worktree-hover-card";
const HEADING: &str = "worktree-/w";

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

/// Merges into the branch of `/w`, numbered as their commits are.
fn landed(n: std::ops::Range<usize>) -> Vec<Row> {
    n.map(|n| {
        let state = MergeState::Landed {
            head: Some(format!("{n:040x}")),
            commits: Some(1),
            removed: true,
            until_ms: Some(1),
        };
        let mut row = merge(&format!("b{n}"), "/gone", "dev", state);
        if let Row::WorktreeMerge(m) = &mut row {
            m.asked_ms = n as i64;
            if let MergeState::Landed { until_ms, .. } = &mut m.state {
                *until_ms = Some(crate::sidebar::now_ms() + 60_000);
            }
        }
        row
    })
    .collect()
}

fn index(cx: &mut VisualTestContext, seq: u64, ops: Vec<Op>) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let handle = hub.handle(&Topic::Index {}).unwrap();
        let sub = SubId(1);
        let msg = ServerMsg::Delta { sub, seq, ops };
        hub.apply_events(vec![chasm_client::Event::Topic { handle, msg }], cx);
    });
    cx.run_until_parked();
}

/// Newest first, each opening its commit in the changes panel on the
/// branch, but for one whose commit isn't found.
#[gpui::test]
fn the_count_of_merges_lists_them_and_stays_under_the_pointer(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, "dev", false, |_| landed(0..1).remove(0));
    let first = shell.read_with(cx, |s, _| s.model.merges.values().next().unwrap().id);
    let more = landed(1..3);
    let mut ids: Vec<_> = (more.iter())
        .map(|row| match row {
            Row::WorktreeMerge(m) => m.id,
            _ => unreachable!(),
        })
        .collect();
    ids.push(first);
    let ops = more.into_iter().map(|r| Op::Upsert(Box::new(r))).collect();
    index(cx, 1, ops);
    // Git knows the commits of the second and third.
    let commits = cx.update(|_, cx| CommitProbe::global(cx).read(cx).commits());
    let place = (
        crate::hosts::HostId::Local,
        WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w".into(),
        },
    );
    let oid = |n: usize| format!("{n:040x}");
    let commit = |n: usize| HistoryCommit {
        oid: oid(n),
        parents: vec![],
        subject: format!("subject {n}"),
        body: String::new(),
        body_cut: false,
        author: "A".into(),
        authored_ms: 0,
        committed_ms: 0,
        turn: None,
        pushed: false,
        cut_off: false,
    };
    let found = vec![None, Some(commit(1)), Some(commit(2))];
    commits.learn(vec![(
        place.clone(),
        vec![oid(0), oid(1), oid(2)],
        Some(found),
    )]);

    let open = |cx: &mut VisualTestContext| {
        let tag = bounds(cx, "landed-/w");
        hover(cx, tag.center());
        cx.executor().advance_clock(DWELL);
        cx.run_until_parked();
        bounds(cx, "merges-card")
    };
    let card = open(cx);
    assert!(card.contains(&bounds(cx, "merges-card-row-2").center()));

    // chasmd tells of them no more: neither goes from under the pointer,
    // on the count or on the card.
    let gone = |id| Op::Remove(Key::WorktreeMerge { id });
    index(cx, 2, ids.into_iter().map(gone).collect());
    bounds(cx, "landed-/w");
    let last = bounds(cx, "merges-card-row-2").center();
    hover(cx, last);
    cx.executor().advance_clock(GRACE * 3);
    cx.run_until_parked();
    bounds(cx, "landed-/w");

    // The oldest is last, and its commit isn't known.
    cx.simulate_click(last, Modifiers::none());
    cx.run_until_parked();
    bounds(cx, "merges-card");
    shell.read_with(cx, |s, _| assert!(s.shown_changes().is_none()));
    let newest = bounds(cx, "merges-card-row-0").center();
    cx.simulate_click(newest, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("merges-card").is_none());
    shell.read_with(cx, |s, cx| {
        let view = s.shown_changes().expect("the panel is open").read(cx);
        let (worktree, scope) = view.showing();
        assert_eq!(worktree, Some(&place.1));
        let scope = scope.clone();
        let (first, last) = (oid(2), oid(2));
        assert_eq!(scope, chasm_protocol::ChangeScope::Commits { first, last });
    });
}
