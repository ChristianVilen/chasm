use chasm_protocol::layout::{WorkspaceSelection, WorktreeLayout};
use chasm_protocol::{SessionStatus, TerminalKind};
use gpui::{TestAppContext, VisualTestContext};

use super::super::sidebar_view::tests::{index_events, mount};
use super::super::tests::{ack, id, last_acted, serve_chats, workspace_events_for_profile};
use super::super::*;
use crate::sidebar::model::tests::{profile_row, project, session, terminal, worktree};

fn start(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = mount(cx);
    let hub = cx.update(|_, cx| {
        crate::keymap::apply(&Keymap::default(), cx);
        SyncHub::global(cx)
    });
    let rows = vec![
        project("p", "One", "/p"),
        worktree("p", "/p", Some("main"), true),
        worktree("p", "/branch", Some("branch"), false),
        project("q", "Two", "/q"),
        worktree("q", "/q", Some("main"), true),
        session(1, "/p", Some("p"), SessionStatus::Idle {}),
        terminal(2, "p", "/branch", TerminalKind::Shell),
        session(3, "/q", Some("q"), SessionStatus::Idle {}),
        session(4, "/branch", Some("p"), SessionStatus::Idle {}),
    ];
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
    });
    for at in 1..=3 {
        publish(cx, at, true);
    }
    (shell, cx)
}

// The terminal and chat 4 share a worktree. The terminal changes
// windows after its first visit, and can close while its row remains.
fn publish(cx: &mut VisualTestContext, at: u8, open: bool) {
    publish_for(cx, at, open, None);
}

fn publish_for(cx: &mut VisualTestContext, at: u8, open: bool, profile: Option<String>) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let seq = hub.read_with(cx, |hub, _| {
        hub.state()
            .snapshots(hub.handle(&Topic::Workspace {}).unwrap())
    });
    let rev = LayoutRev(seq + 1);
    let mut rows = vec![];
    for (n, project, path) in [(1, "p", "/p"), (2, "p", "/branch"), (3, "q", "/q")] {
        let w = WorktreeRef {
            project: ProjectId(project.into()),
            path: path.into(),
        };
        if n == at || (n == 2 && matches!(at, 4 | 5)) {
            rows.push(Row::WorkspaceSelection(WorkspaceSelection {
                rev,
                worktree: Some(w.clone()),
            }));
        }
        let mut layout = WorktreeLayout::new(w, rev);
        if n == 2 {
            layout
                .open_window(id(4), id(14), Binding::Agent { session: id(4) }, None, true)
                .unwrap();
            if at == 5 {
                use chasm_protocol::layout::{Axis, Side};
                layout
                    .split_background(
                        id(4),
                        id(14),
                        id(15),
                        id(16),
                        Binding::Terminal { terminal: id(102) },
                        Axis::LeftRight,
                        Side::After,
                    )
                    .unwrap();
            } else if open {
                let window = if seq <= 1 { 2 } else { 5 };
                layout
                    .open_window(
                        id(window),
                        id(window + 10),
                        Binding::Terminal { terminal: id(102) },
                        None,
                        at == 2,
                    )
                    .unwrap();
            }
        } else {
            layout
                .open_window(
                    id(n),
                    id(n + 10),
                    Binding::Agent { session: id(n) },
                    None,
                    true,
                )
                .unwrap();
        }
        rows.push(Row::WorktreeLayout(layout));
    }
    let events = workspace_events_for_profile(cx, seq, rows, profile);
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.run_until_parked();
    serve_chats(cx);
}

fn step(cx: &mut VisualTestContext, key: &str, at: u8, open: bool) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let before = hub.read_with(cx, |hub, _| hub.acted().len());
    cx.simulate_keystrokes(key);
    let actions = hub.read_with(cx, |hub, _| hub.acted()[before..].to_vec());
    let window = if at == 2 { 5 } else { at };
    let [
        (
            pane_id,
            Action::Layout(LayoutAction::SelectPane {
                window: tab, pane, ..
            }),
        ),
        (worktree_id, Action::Layout(LayoutAction::SelectWorktree { worktree, .. })),
    ] = actions.as_slice()
    else {
        panic!("expected only selection actions, got {actions:?}");
    };
    assert_eq!((*tab, *pane), (id(window), id(window + 10)));
    assert_eq!(
        worktree.path,
        match at {
            1 => "/p",
            2 => "/branch",
            _ => "/q",
        }
    );
    let done = ActResult::Done {
        created: None,
        draft_rev: None,
    };
    if at == 2 {
        // The worktree selection arrives before its requested pane.
        publish(cx, 4, open);
    }
    ack(cx, *worktree_id, done.clone());
    publish(cx, at, open);
    ack(cx, *pane_id, done);
}

const BACK: &str = chasm_editor::by_platform!("cmd-[", "ctrl-pageup");
const FORWARD: &str = chasm_editor::by_platform!("cmd-]", "ctrl-pagedown");

#[gpui::test]
fn navigation_keys_retrace_chats_and_terminals_across_projects(cx: &mut TestAppContext) {
    let (shell, cx) = start(cx);
    shell.update_in(cx, |shell, window, cx| {
        assert!(
            shell
                .selected_chat()
                .unwrap()
                .read(cx)
                .composer_focus(cx)
                .unwrap()
                .is_focused(window)
        );
    });
    step(cx, BACK, 2, true);
    shell.update_in(cx, |shell, window, cx| {
        assert!(shell.terminal_focused(window, cx))
    });
    step(cx, BACK, 1, true);
    step(cx, FORWARD, 2, true);
    step(cx, FORWARD, 3, true);
    step(cx, BACK, 2, true);
    publish(cx, 4, true);
    shell.read_with(cx, |shell, cx| {
        assert!(shell.navigation_target(true, cx).is_none())
    });
}

#[gpui::test]
fn closed_terminal_is_skipped_in_both_directions(cx: &mut TestAppContext) {
    let (_shell, cx) = start(cx);
    publish(cx, 3, false);
    step(cx, BACK, 1, false);
    step(cx, FORWARD, 3, false);
}

#[gpui::test]
fn repeated_back_steps_from_the_pending_target(cx: &mut TestAppContext) {
    let (shell, cx) = start(cx);
    cx.simulate_keystrokes(BACK);
    cx.simulate_keystrokes(BACK);
    publish(cx, 2, true);
    shell.read_with(cx, |shell, cx| {
        assert!(shell.navigation_target(false, cx).is_none());
        let (_, place) = shell.navigation_target(true, cx).unwrap();
        assert_eq!(place.unwrap().shows, Selection::Terminal(id(102)));
    });
    finish(
        cx,
        |l| matches!(l, LayoutAction::SelectPane {window,..} if *window == id(5)),
    );
    finish(cx, |l| matches!(l, LayoutAction::SelectWorktree { .. }));
    publish(cx, 1, true);
    finish(
        cx,
        |l| matches!(l, LayoutAction::SelectPane {window,..} if *window == id(1)),
    );
    finish(cx, |l| matches!(l, LayoutAction::SelectWorktree { .. }));
    step(cx, FORWARD, 2, true);
    step(cx, FORWARD, 3, true);
}

#[gpui::test]
fn profile_jump_skips_the_profiles_initial_selection(cx: &mut TestAppContext) {
    let (shell, cx) = start(cx);
    shell.update(cx, |shell, _| {
        let all = Rc::make_mut(&mut shell.all);
        all.profiles = vec![profile_row("work", "Work"), profile_row("home", "Home")];
        all.projects
            .iter_mut()
            .find(|p| p.id.0 == "p")
            .unwrap()
            .profile = Some("home".into());
    });
    publish_for(cx, 3, true, Some("work".into()));
    shell.update(cx, |shell, cx| shell.show(Selection::Terminal(id(102)), cx));
    publish_for(cx, 1, true, Some("home".into()));
    publish_for(cx, 2, true, Some("home".into()));
    finish(cx, |l| matches!(l, LayoutAction::SelectPane { .. }));
    finish(cx, |l| matches!(l, LayoutAction::SelectWorktree { .. }));
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.selected(), Some(Selection::Terminal(id(102))));
        assert!(shell.navigation_target(false, cx).is_none());
    });
}

#[gpui::test]
fn the_chooser_keeps_its_keys(cx: &mut TestAppContext) {
    let (shell, cx) = start(cx);
    cx.simulate_keystrokes(chasm_editor::by_platform!(
        "cmd-p cmd-[",
        "ctrl-shift-o ctrl-pageup"
    ));
    shell.read_with(cx, |shell, _| {
        assert!(shell.chooser.is_some());
        assert!(!shell.ops.selecting());
    });
}

#[gpui::test]
fn back_after_cycling_panes_before_the_daemon_replies(cx: &mut TestAppContext) {
    let (shell, cx) = start(cx);
    publish(cx, 5, true);
    cx.simulate_keystrokes(chasm_editor::by_platform!(
        "alt-cmd-]",
        "ctrl-shift-pagedown"
    ));
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.selected(), Some(Selection::Terminal(id(102))));
        let (_, place) = shell.navigation_target(false, cx).unwrap();
        assert_eq!(place.unwrap().shows, Selection::Agent(id(4)));
    });
}

fn finish(cx: &mut VisualTestContext, matches: impl Fn(&LayoutAction) -> bool) {
    let (action, _) = last_acted(cx, |a| matches!(a, Action::Layout(l) if matches(l))).unwrap();
    ack(
        cx,
        action,
        ActResult::Done {
            created: None,
            draft_rev: None,
        },
    );
}

#[gpui::test]
fn opening_a_shell_skips_the_worktrees_previous_tab(cx: &mut TestAppContext) {
    let (shell, cx) = start(cx);
    publish(cx, 3, false);
    shell.update(cx, |shell, cx| {
        shell.new_shell(
            WorktreeRef {
                project: ProjectId("p".into()),
                path: "/branch".into(),
            },
            cx,
        )
    });
    publish(cx, 4, false);
    finish(cx, |l| matches!(l, LayoutAction::SelectWorktree { .. }));
    publish(cx, 2, true);
    finish(cx, |l| matches!(l, LayoutAction::Place { .. }));
    step(cx, BACK, 3, true);
}

#[gpui::test]
fn a_pane_closed_during_back_does_not_add_its_sibling(cx: &mut TestAppContext) {
    let (_shell, cx) = start(cx);
    cx.simulate_keystrokes(BACK);
    let (pane, _) = last_acted(cx, |a| {
        matches!(a, Action::Layout(LayoutAction::SelectPane { .. }))
    })
    .unwrap();
    publish(cx, 4, false);
    finish(cx, |l| matches!(l, LayoutAction::SelectWorktree { .. }));
    ack(
        cx,
        pane,
        ActResult::Rejected {
            reason: Rejection::NotFound {},
        },
    );
    let (_, action) = last_acted(cx, |a| {
        matches!(a, Action::Layout(LayoutAction::SelectPane { .. }))
    })
    .unwrap();
    assert!(
        matches!(action, Action::Layout(LayoutAction::SelectPane { window, .. }) if window == id(1))
    );
    publish(cx, 1, false);
    finish(cx, |l| matches!(l, LayoutAction::SelectPane { .. }));
    finish(cx, |l| matches!(l, LayoutAction::SelectWorktree { .. }));
    step(cx, FORWARD, 3, false);
}
