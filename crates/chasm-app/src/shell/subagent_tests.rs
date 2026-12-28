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
pub(super) fn shown(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    shown_at("/repo", cx)
}

/// [`shown`], the project's folder being `root`.
pub(super) fn shown_at(root: &str, cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window_cx) = mount(cx);
    let cx = &mut window_cx;
    let second = session(1, root, Some("p"), SessionStatus::Idle {});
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
    cx.run_until_parked_with_frame();
    show_loose(&shell, cx, 0);
    (shell, window_cx)
}

pub(super) fn show_loose(shell: &Entity<Shell>, cx: &mut VisualTestContext, n: u8) {
    shell.update(cx, |shell, cx| {
        shell.show_loose(Selection::Agent(id(n)), cx)
    });
    cx.run_until_parked_with_frame();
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
    cx.run_until_parked_with_frame();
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
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    open(&shell, cx, 1, "t1");
    assert_eq!(selected(&shell, cx), (id(1), Some(TaskId("t1".into()))));
    // Its own session's chat took it; the one shown before didn't.
    show_loose(&shell, cx, 0);
    assert_eq!(selected(&shell, cx), (id(0), None));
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
    cx.run_until_parked_with_frame();
}

#[gpui::test]
fn an_open_waits_for_its_own_sessions_chat(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    waiting(&shell, cx, 1);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
    assert_eq!(selected(&shell, cx), (id(0), None));
    show_loose(&shell, cx, 1);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
    assert_eq!(selected(&shell, cx), (id(1), Some(TaskId("t1".into()))));
}

#[gpui::test]
fn showing_something_else_drops_the_open_on_its_way(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    waiting(&shell, cx, 1);
    shell.update(cx, |shell, cx| shell.show(Selection::Agent(id(0)), cx));
    cx.run_until_parked_with_frame();
    show_loose(&shell, cx, 1);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
    assert_eq!(selected(&shell, cx), (id(1), None));
}

#[gpui::test]
fn the_close_key_closes_the_open_subagents_tab_while_the_agent_pane_has_the_keys(
    cx: &mut TestAppContext,
) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    open(&shell, cx, 0, "t1");
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
    let run = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.update_in(cx, |shell, window, cx| {
            shell.run(prefix::Cmd::ClosePane, window, cx)
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked_with_frame();
    };
    // The keys elsewhere: the pane stays.
    run(&shell, cx);
    assert_eq!(selected(&shell, cx), (id(0), Some(TaskId("t1".into()))));
    // With the keys, the pane's tab closes: its last, so the pane goes.
    shell.update_in(cx, |shell, window, cx| {
        let focus = shell.selected_chat().unwrap().read(cx).agent_pane_focus(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked_with_frame();
    run(&shell, cx);
    assert_eq!(selected(&shell, cx), (id(0), None));
}
