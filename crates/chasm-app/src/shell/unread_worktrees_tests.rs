//! What the window keeps while a chasmd that started has yet to read its
//! projects' worktrees, and what it leaves once they are known to be gone.

use chasm_client::Event;
use chasm_protocol::layout::{WorkspaceSelection, WorktreeLayout};
use chasm_protocol::{Op, ServerMsg, SessionStatus, SubId};
use gpui::{TestAppContext, VisualTestContext};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{ack, acted, id, serve_chats, workspace_events};
use super::*;
use crate::sidebar::model::tests::{project, session, worktree};

fn at(project: &str, path: &str) -> WorktreeRef {
    WorktreeRef {
        project: ProjectId(project.into()),
        path: path.into(),
    }
}

fn unread(mut row: Row) -> Row {
    if let Row::Project(p) = &mut row {
        p.worktrees_unread = true;
    }
    row
}

fn projects(as_read: fn(Row) -> Row) -> Vec<Row> {
    vec![
        as_read(project("p", "One", "/p")),
        as_read(project("q", "Two", "/q")),
    ]
}

/// `p`'s worktrees, `/branch` among them if it is `there`.
fn of_p(there: bool) -> Vec<Row> {
    let mut rows = vec![worktree("p", "/p", Some("main"), true)];
    if there {
        rows.push(worktree("p", "/branch", Some("branch"), false));
        rows.push(session(1, "/branch", Some("p"), SessionStatus::Idle {}));
    }
    rows
}

fn of_q() -> Row {
    worktree("q", "/q", Some("main"), true)
}

fn full(there: bool) -> Vec<Row> {
    let mut rows = projects(|p| p);
    rows.extend(of_p(there));
    rows.push(of_q());
    rows
}

thread_local! {
    /// The connections made on this thread.
    static CONNECTIONS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// `events` under the subscriptions of the current connection: a client
/// ignores those of an earlier one.
fn renewed(mut events: Vec<Event>) -> Vec<Event> {
    let renew = |sub: &mut SubId| sub.0 += CONNECTIONS.get() * 1000;
    for event in &mut events {
        match event {
            Event::Resubscribed { sub, .. } => renew(sub),
            Event::Topic {
                msg: ServerMsg::Snapshot { sub, .. } | ServerMsg::Delta { sub, .. },
                ..
            } => renew(sub),
            _ => {}
        }
    }
    events
}

/// The app connects to a chasmd whose first index is `rows` and which has
/// `selected` selected, with a tab in `/branch`.
fn connect(cx: &mut VisualTestContext, rows: Vec<Row>, selected: &WorktreeRef) {
    CONNECTIONS.set(CONNECTIONS.get() + 1);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
    hub.update(cx, |hub, cx| {
        hub.apply_events(renewed(index_events(index, true, 0, rows)), cx)
    });
    cx.run_until_parked();
    let mut layout = WorktreeLayout::new(at("p", "/branch"), LayoutRev(1));
    let agent = Binding::Agent { session: id(1) };
    layout
        .open_window(id(1), id(11), agent, None, true)
        .unwrap();
    let rows = vec![
        Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(1),
            worktree: Some(selected.clone()),
        }),
        Row::WorktreeLayout(layout),
    ];
    let events = workspace_events(cx, 0, rows);
    hub.update(cx, |hub, cx| hub.apply_events(renewed(events), cx));
    cx.run_until_parked();
    serve_chats(cx);
    assert!(can_act(cx));
}

/// Applies `ops` to the index, as chasmd's delta `seq` does.
fn index_delta(cx: &mut VisualTestContext, seq: u64, ops: Vec<Op>) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let handle = hub.handle(&Topic::Index {}).unwrap();
        let sub = SubId(1);
        let msg = ServerMsg::Delta { sub, seq, ops };
        hub.apply_events(renewed(vec![Event::Topic { handle, msg }]), cx);
    });
    cx.run_until_parked();
}

/// The worktrees the app asked chasmd to select since `from` actions.
fn selects(cx: &mut VisualTestContext, from: usize) -> Vec<WorktreeRef> {
    let of = |(_, action)| match action {
        Action::Layout(LayoutAction::SelectWorktree { worktree, .. }) => Some(worktree),
        _ => None,
    };
    acted(cx).into_iter().skip(from).filter_map(of).collect()
}

fn upsert(rows: Vec<Row>) -> Vec<Op> {
    (rows.into_iter())
        .map(|row| Op::Upsert(Box::new(row)))
        .collect()
}

/// `p` as chasmd tells of it once read.
fn read_p(there: bool) -> Vec<Op> {
    let mut rows = vec![project("p", "One", "/p")];
    rows.extend(of_p(there));
    upsert(rows)
}

/// chasmd does all the app asked for, which lets the next select go.
fn settle(cx: &mut VisualTestContext) {
    for (action, _) in acted(cx) {
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        ack(cx, action, done);
    }
}

fn can_act(cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| SyncHub::global(cx).read(cx).state().can_act())
}

fn shown(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (Option<WorktreeRef>, bool) {
    shell.read_with(cx, |shell, _| (shell.worktree.clone(), shell.tab.is_some()))
}

#[gpui::test]
fn a_restarted_chasmd_that_has_yet_to_read_worktrees_keeps_the_selection(cx: &mut TestAppContext) {
    let (shell, cx) = mount(cx);
    let branch = at("p", "/branch");
    connect(cx, full(true), &branch);
    assert_eq!(shown(&shell, cx), (Some(branch.clone()), true));
    let from = acted(cx).len();

    // Another project, where the selection could go, is read already.
    let first = vec![
        unread(project("p", "One", "/p")),
        project("q", "Two", "/q"),
        of_q(),
    ];
    connect(cx, first, &branch);
    assert_eq!(shown(&shell, cx), (Some(branch.clone()), true));
    index_delta(cx, 1, read_p(true));
    assert_eq!(shown(&shell, cx), (Some(branch), true));
    assert_eq!(selects(cx, from), []);
}

#[gpui::test]
fn a_window_that_opens_on_worktrees_not_read_yet_keeps_the_selection(cx: &mut TestAppContext) {
    let (shell, cx) = mount(cx);
    let branch = at("p", "/branch");
    connect(cx, projects(unread), &branch);
    index_delta(cx, 1, read_p(true));
    assert_eq!(shown(&shell, cx), (Some(branch), true));
    assert_eq!(selects(cx, 0), []);
}

#[gpui::test]
fn a_worktree_removed_while_connected_is_left(cx: &mut TestAppContext) {
    let (shell, cx) = mount(cx);
    connect(cx, full(true), &at("p", "/branch"));
    let gone = Op::Remove(Key::Worktree {
        project: ProjectId("p".into()),
        path: "/branch".into(),
    });
    index_delta(cx, 1, vec![gone]);
    assert_eq!(shown(&shell, cx), (None, false));
    assert_eq!(selects(cx, 0), [at("p", "/p")]);
}

#[gpui::test]
fn a_worktree_removed_while_chasmd_was_down_is_left_once_read(cx: &mut TestAppContext) {
    let (_, cx) = mount(cx);
    let branch = at("p", "/branch");
    connect(cx, full(true), &branch);
    connect(cx, projects(unread), &branch);
    assert_eq!(selects(cx, 0), []);
    index_delta(cx, 1, read_p(false));
    assert_eq!(selects(cx, 0), [at("p", "/p")]);
}

/// All is read before the app connects, so nothing changes after the
/// index it gets before it may act.
#[gpui::test]
fn a_worktree_missing_from_a_whole_first_index_is_left(cx: &mut TestAppContext) {
    let (_, cx) = mount(cx);
    let branch = at("p", "/branch");
    connect(cx, full(true), &branch);
    connect(cx, full(false), &branch);
    assert_eq!(selects(cx, 0), [at("p", "/p")]);
}

/// A worktree back in the list can go again, as one whose folder was away
/// for a while.
#[gpui::test]
fn a_worktree_that_came_back_is_left_when_it_goes_again(cx: &mut TestAppContext) {
    let (_, cx) = mount(cx);
    let branch = at("p", "/branch");
    connect(cx, full(false), &branch);
    assert_eq!(selects(cx, 0), [at("p", "/p")]);
    settle(cx);
    connect(cx, full(true), &branch);
    connect(cx, full(false), &branch);
    assert_eq!(selects(cx, 0), [at("p", "/p"), at("p", "/p")]);
}

#[gpui::test]
fn a_project_that_is_gone_or_unreadable_is_left_once_another_is_read(cx: &mut TestAppContext) {
    let (_, cx) = mount(cx);
    // `p`'s folder can't be read: chasmd says so, listing no worktree.
    connect(cx, projects(unread), &at("p", "/branch"));
    index_delta(cx, 1, upsert(vec![project("p", "One", "/p")]));
    assert_eq!(selects(cx, 0), [], "there is nowhere to go yet");
    index_delta(cx, 2, upsert(vec![project("q", "Two", "/q"), of_q()]));
    assert_eq!(selects(cx, 0), [at("q", "/q")]);

    // One chasmd no longer has isn't waited for.
    settle(cx);
    let from = acted(cx).len();
    connect(cx, projects(unread), &at("gone", "/gone"));
    index_delta(cx, 1, read_p(false));
    assert_eq!(selects(cx, from), [at("p", "/p")]);
}
