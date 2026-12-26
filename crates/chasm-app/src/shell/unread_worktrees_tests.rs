//! What the window keeps while a chasmd that started has yet to read its
//! projects' worktrees, and what it leaves once they are known to be gone.

use chasm_client::Event;
use chasm_protocol::layout::{WorkspaceSelection, WorktreeLayout};
use chasm_protocol::{FetchReq, Op, ServerMsg, SessionStatus, SubId, TerminalKind};
use gpui::{TestAppContext, VisualTestContext};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{ack, acted, id, serve_chats, workspace_events};
use super::*;
use crate::sidebar::model::tests::{project, session, terminal as shell_row, worktree};
use crate::sidebar::project_icon::Shown;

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
    assert_eq!(shown(&shell, cx), (Some(at("p", "/p")), false));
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
    // `q`, not read again yet, is still listed as it was.
    assert_eq!(selects(cx, from), [at("q", "/q")]);
}

/// All chasmd lists once it has read `p` and `q`: `/branch`, with an agent
/// in a tab and a shell in none, among it if it is `there`.
fn known(there: bool) -> Vec<Row> {
    let mut rows = projects(|p| p);
    rows.push(worktree("p", "/p", Some("main"), true));
    if there {
        rows.push(worktree("p", "/branch", Some("branch"), false));
    }
    rows.extend(work(there));
    rows.push(of_q());
    rows
}

/// The agent and the shell in `/branch`: chasmd says where the agent is
/// only once it has read that `/branch` is `there`.
fn work(there: bool) -> [Row; 2] {
    let mut agent = session(1, "/branch", None, SessionStatus::Idle {});
    if let Row::Session(s) = &mut agent
        && there
    {
        s.project = Some(ProjectId("p".into()));
        s.worktree = Some(at("p", "/branch"));
    }
    [agent, shell_row(2, "p", "/branch", TerminalKind::Shell)]
}

/// What a chasmd lists that has read no worktrees yet.
fn started() -> Vec<Row> {
    let mut rows = projects(unread);
    rows.extend(work(false));
    rows
}

/// The worktrees of each project with how many agents and shells each
/// has, and how many of the project are in none.
type Listed = Vec<(String, Vec<(String, usize, usize)>, usize)>;

fn listed(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Listed {
    let of = |p: &crate::sidebar::model::ProjectGroup| {
        let worktrees = (p.worktrees.iter())
            .map(|w| (w.path.clone(), w.agents.len(), w.shells.len()))
            .collect();
        (
            p.name.clone(),
            worktrees,
            p.loose.len() + p.loose_shells.len(),
        )
    };
    shell.read_with(cx, |s, _| s.model.projects.iter().map(of).collect())
}

/// The sidebar's cards of worktrees not listed, and whether each says why.
fn former(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<(String, bool)> {
    shell.read_with(cx, |s, cx| {
        (s.focus_model(cx).projects.iter())
            .flat_map(|p| &p.former)
            .map(|c| (c.worktree.path.clone(), !c.unread))
            .collect()
    })
}

#[gpui::test]
fn the_sidebar_keeps_its_worktrees_and_what_is_in_them_until_they_are_read(
    cx: &mut TestAppContext,
) {
    let (shell, cx) = mount(cx);
    let branch = at("p", "/branch");
    connect(cx, known(true), &branch);
    let before = listed(&shell, cx);
    assert_eq!(before[0].1[1], ("/branch".to_owned(), 1, 1));
    assert_eq!(former(&shell, cx), []);

    connect(cx, started(), &branch);
    assert_eq!(listed(&shell, cx), before);
    assert_eq!(former(&shell, cx), []);

    // The agent's row changes meanwhile, still without its worktree.
    let mut busy = work(false).to_vec();
    if let Row::Session(s) = &mut busy[0] {
        s.title = Some("renamed".into());
    }
    index_delta(cx, 1, upsert(busy));
    assert_eq!(listed(&shell, cx), before);

    // Another project is read first, then this one.
    index_delta(cx, 2, upsert(vec![project("q", "Two", "/q"), of_q()]));
    assert_eq!(listed(&shell, cx), before);
    let mut read = vec![project("p", "One", "/p")];
    read.extend(known(true).into_iter().filter(|r| {
        matches!(r, Row::Worktree(w) if w.project.0 == "p") || matches!(r, Row::Session(_))
    }));
    index_delta(cx, 3, upsert(read));
    assert_eq!(listed(&shell, cx), before);
    assert_eq!(former(&shell, cx), []);
}

#[gpui::test]
fn a_worktree_removed_meanwhile_goes_from_the_sidebar_once_read(cx: &mut TestAppContext) {
    let (shell, cx) = mount(cx);
    let branch = at("p", "/branch");
    connect(cx, known(true), &branch);
    connect(cx, started(), &branch);
    // chasmd says nothing more of the agent, which it still finds nowhere.
    let read = vec![
        project("p", "One", "/p"),
        worktree("p", "/p", Some("main"), true),
    ];
    index_delta(cx, 1, upsert(read));
    let worktrees = |cx: &mut VisualTestContext| listed(&shell, cx)[0].1.clone();
    assert_eq!(worktrees(cx), [("/p".to_owned(), 0, 0)]);
    let agent = shell.read_with(cx, |s, _| s.model.agent(id(1)).unwrap().worktree.clone());
    assert_eq!(agent, None);
    assert_eq!(former(&shell, cx), [("/branch".to_owned(), true)]);

    // `q` can't be read, then is gone.
    index_delta(cx, 2, upsert(vec![project("q", "Two", "/q")]));
    assert_eq!(listed(&shell, cx)[1].1, []);
    connect(cx, known(true), &branch);
    connect(cx, started(), &branch);
    let gone = Key::Project {
        id: ProjectId("q".into()),
    };
    index_delta(cx, 1, vec![Op::Remove(gone)]);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.read_with(cx, |hub, _| {
        let of_q = |r: &&Row| matches!(r, Row::Worktree(w) if w.project.0 == "q");
        assert_eq!(hub.index().unwrap().values().filter(of_q).count(), 0);
    });
}

/// With nothing to keep, a card of a worktree not read yet doesn't call it
/// missing.
#[gpui::test]
fn a_window_that_opens_on_worktrees_not_read_yet_calls_none_missing(cx: &mut TestAppContext) {
    let (shell, cx) = mount(cx);
    connect(cx, started(), &at("p", "/branch"));
    assert_eq!(former(&shell, cx), [("/branch".to_owned(), false)]);
}

#[gpui::test]
fn history_of_a_project_is_searched_again_only_for_a_worktree_that_went(cx: &mut TestAppContext) {
    let (shell, cx) = mount(cx);
    // Not the one that goes: leaving it would close History.
    let main = at("p", "/p");
    connect(cx, known(true), &main);
    let place =
        crate::history::filter::Place::Project(Hosted::new(HostId::Local, ProjectId("p".into())));
    cx.update(|window, cx| shell.update(cx, |s, cx| s.open_history_of(place, window, cx)));
    cx.run_until_parked();
    let searches = |cx: &mut VisualTestContext| {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.read_with(cx, |hub, _| {
            let is = |r: &FetchReq| matches!(r, FetchReq::BrowseHistory { .. });
            hub.asked().iter().filter(|(_, r)| is(r)).count()
        })
    };
    let before = searches(cx);
    assert!(before > 0);
    connect(cx, started(), &main);
    index_delta(cx, 1, read_p(true));
    index_delta(cx, 2, upsert(vec![project("q", "Two", "/q"), of_q()]));
    assert_eq!(searches(cx), before);

    connect(cx, started(), &main);
    assert_eq!(searches(cx), before);
    index_delta(cx, 1, read_p(false));
    assert_eq!(searches(cx), before + 1);
}

#[gpui::test]
fn an_icon_stays_until_a_restarted_chasmd_has_looked_for_images(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(
        &path,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"32\">\
         <rect width=\"32\" height=\"32\" fill=\"red\"/></svg>",
    )
    .unwrap();
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = mount(cx);
    let of = |images: bool, images_unread: bool, worktrees_unread: bool| {
        let mut row = project("p", "One", "/p");
        if let Row::Project(p) = &mut row {
            p.images_unread = images_unread;
            p.worktrees_unread = worktrees_unread;
            p.images = (images.then(|| chasm_protocol::ProjectImage {
                path: path.to_string_lossy().into_owned(),
                dark: None,
                modified_ms: 1,
            }))
            .into_iter()
            .collect();
        }
        row
    };
    let tree = || worktree("p", "/p", Some("main"), true);
    let drawn = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, _| s.project_icons.drawn(&ProjectId("p".into())))
    };
    let main = at("p", "/p");
    connect(cx, vec![of(true, false, false), tree()], &main);
    let icon = drawn(cx);
    assert!(matches!(icon, Shown::Image { .. }), "{icon:?}");

    connect(cx, vec![of(false, true, true)], &main);
    assert_eq!(drawn(cx), icon);
    // Its worktrees are read before its images are.
    index_delta(cx, 1, upsert(vec![of(false, true, false), tree()]));
    assert_eq!(drawn(cx), icon);
    index_delta(cx, 2, upsert(vec![of(true, false, false)]));
    assert_eq!(drawn(cx), icon);

    connect(cx, vec![of(false, true, true)], &main);
    index_delta(cx, 1, upsert(vec![of(false, false, false), tree()]));
    assert_eq!(drawn(cx), Shown::Letter);
}

/// A launch that shows the last run's rows, connected to a chasmd that has
/// yet to read the worktrees.
fn dimmed(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    shell.update(cx, |shell, cx| shell.dim_for_test(&full(true), cx));
    connect(cx, projects(unread), &at("p", "/branch"));
    (shell, cx)
}

#[gpui::test]
fn a_launch_keeps_the_last_rows_until_the_worktrees_are_read(cx: &mut TestAppContext) {
    let (shell, cx) = dimmed(cx);
    assert!(shell.read_with(cx, |shell, _| shell.launch_holds()
        && shell.workspace_loaded));
    index_delta(cx, 1, read_p(true));
    assert!(
        shell.read_with(cx, |shell, _| shell.launch_holds()),
        "q is unread"
    );
    index_delta(cx, 2, upsert(vec![project("q", "Two", "/q"), of_q()]));
    assert!(!shell.read_with(cx, |shell, _| shell.launch_holds()));
}

#[gpui::test]
fn a_launch_stops_waiting_for_worktrees_that_take_long(cx: &mut TestAppContext) {
    let (shell, cx) = dimmed(cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(700));
    assert!(shell.read_with(cx, |shell, _| shell.launch_holds()));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    assert!(!shell.read_with(cx, |shell, _| shell.launch_holds()));
}
