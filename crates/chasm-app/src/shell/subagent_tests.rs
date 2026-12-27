//! Opening a session's subagent from outside its chat: the session shows,
//! then its chat opens the agent.

use chasm_model::TaskId;
use chasm_protocol::layout::WorkspaceSelection;
use chasm_protocol::{DaemonPhase, DaemonRow, SessionStatus};
use gpui::{TestAppContext, VisualTestContext};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{id, serve_chats, workspace_events_for_profile};
use super::*;
use crate::sidebar::model::tests::{of, profile_row, project, session, worktree};
use crate::subagents::OpenSubagent;

/// Agents 0 and 1 in one worktree, agent 0 shown by itself.
pub(super) fn shown(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    shown_at("/repo", cx)
}

/// [`shown`], the project's folder being `root`.
pub(super) fn shown_at<'a>(
    root: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    shown_with(cx, root, Vec::new())
}

/// [`shown`], with agent 1's `subagents` at work.
fn shown_with<'a>(
    cx: &'a mut TestAppContext,
    root: &str,
    subagents: Vec<chasm_protocol::SubagentSummary>,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let (shell, cx) = mount(cx);
    let mut second = session(1, root, Some("p"), SessionStatus::Idle {});
    if let Row::Session(s) = &mut second {
        s.subagents = subagents;
    }
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let rows = vec![
        Row::Daemon(DaemonRow {
            profiles: vec![profile_row("work", "Work")],
            phase: DaemonPhase::Ready {},
            harnesses: vec![],
            usage: vec![],
            plugin_problem: None,
            disk_full: false,
        }),
        of("work", project("p", "Repo", root)),
        worktree("p", root, Some("main"), true),
        of("work", session(0, root, Some("p"), SessionStatus::Idle {})),
        of("work", second),
    ];
    let selected = Row::WorkspaceSelection(WorkspaceSelection {
        rev: LayoutRev(1),
        worktree: Some(WorktreeRef {
            project: ProjectId("p".into()),
            path: root.into(),
        }),
    });
    let workspace = workspace_events_for_profile(cx, 0, vec![selected], Some("work".into()));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    show_loose(&shell, cx, 0);
    (shell, cx)
}

pub(super) fn show_loose(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8) {
    shell.update(cx, |shell, cx| {
        shell.show_loose(Selection::Agent(id(n)), cx)
    });
    cx.run_until_parked();
    serve_chats(cx);
}

fn open(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8, task: &str) {
    let open = OpenSubagent {
        session: id(n),
        task: TaskId(task.into()),
    };
    shell.update(cx, |shell, cx| {
        shell.sidebar_event(SidebarEvent::OpenSubagent(open), cx)
    });
    cx.run_until_parked();
}

/// The selected chat's session and the subagent open in it.
fn selected(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (SessionId, Option<TaskId>) {
    shell.read_with(cx, |shell, cx| {
        let chat = shell.selected_chat().unwrap().read(cx);
        (chat.session(), chat.subagent_open().cloned())
    })
}

#[gpui::test]
fn another_sessions_agent_shows_that_session_with_it_open(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    open(&shell, cx, 1, "t1");
    assert_eq!(selected(&shell, cx), (id(1), Some(TaskId("t1".into()))));
    // Its own session's chat took it; the one shown before didn't.
    show_loose(&shell, cx, 0);
    assert_eq!(selected(&shell, cx), (id(0), None));
}

#[gpui::test]
fn a_sidebar_row_of_an_unopened_sessions_agent_opens_it(cx: &mut TestAppContext) {
    let agent = chasm_protocol::SubagentSummary {
        task: TaskId("t1".into()),
        title: "Implement redesigned question cards".into(),
        model: Some("sonnet".into()),
        needs_approval: false,
        started_ms: Some(0),
        item: Some(chasm_model::ItemId::tool(chasm_model::RunSeq(1), "launch")),
    };
    let (shell, cx) = shown_with(cx, "/repo", vec![agent]);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let row = format!("subagent-{}-t1", id::<SessionId>(1));
    let at = cx
        .debug_bounds(row.leak())
        .expect("the subagent's row")
        .center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
    serve_chats(cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(selected(&shell, cx), (id(1), Some(TaskId("t1".into()))));
}

/// An open on its way to session `n`, as one waits while its chat isn't
/// shown yet.
fn waiting(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8) {
    shell.update(cx, |shell, cx| {
        shell.pending_subagent = Some(OpenSubagent {
            session: id(n),
            task: TaskId("t1".into()),
        });
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn an_open_waits_for_its_own_sessions_chat(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    waiting(&shell, cx, 1);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(selected(&shell, cx), (id(0), None));
    show_loose(&shell, cx, 1);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(selected(&shell, cx), (id(1), Some(TaskId("t1".into()))));
}

#[gpui::test]
fn showing_something_else_drops_the_open_on_its_way(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    waiting(&shell, cx, 1);
    shell.update(cx, |shell, cx| shell.show(Selection::Agent(id(0)), cx));
    cx.run_until_parked();
    show_loose(&shell, cx, 1);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(selected(&shell, cx), (id(1), None));
}

#[gpui::test]
fn another_profiles_agent_opens_once_its_profile_shows(cx: &mut TestAppContext) {
    let (shell, cx) = mount(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let rows = vec![
        Row::Daemon(DaemonRow {
            profiles: vec![profile_row("home", "Home"), profile_row("work", "Work")],
            phase: DaemonPhase::Ready {},
            harnesses: vec![],
            usage: vec![],
            plugin_problem: None,
            disk_full: false,
        }),
        of("home", session(0, "/a", None, SessionStatus::Idle {})),
        of("work", session(1, "/b", None, SessionStatus::Idle {})),
    ];
    let workspace = workspace_events_for_profile(cx, 0, vec![], Some("home".into()));
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
        hub.apply_events(workspace, cx);
    });
    cx.run_until_parked();
    open(&shell, cx, 1, "t1");
    // The switch to work is on its way, the open with it.
    shell.read_with(cx, |shell, _| {
        assert!(shell.pending_jump.is_some());
        assert!(shell.pending_subagent.is_some());
    });
    let workspace = workspace_events_for_profile(cx, 1, vec![], Some("work".into()));
    hub.update(cx, |hub, cx| hub.apply_events(workspace, cx));
    cx.run_until_parked();
    serve_chats(cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(selected(&shell, cx), (id(1), Some(TaskId("t1".into()))));
}

#[gpui::test]
fn the_close_key_closes_the_open_subagents_tab_while_the_agent_pane_has_the_keys(
    cx: &mut TestAppContext,
) {
    let (shell, cx) = shown(cx);
    open(&shell, cx, 0, "t1");
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let run = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.update_in(cx, |shell, window, cx| {
            shell.run(prefix::Cmd::ClosePane, window, cx)
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    };
    // The keys elsewhere: the pane stays.
    run(&shell, cx);
    assert_eq!(selected(&shell, cx), (id(0), Some(TaskId("t1".into()))));
    // With the keys, the pane's tab closes: its last, so the pane goes.
    shell.update_in(cx, |shell, window, cx| {
        let focus = shell.selected_chat().unwrap().read(cx).agent_pane_focus(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    run(&shell, cx);
    assert_eq!(selected(&shell, cx), (id(0), None));
}
