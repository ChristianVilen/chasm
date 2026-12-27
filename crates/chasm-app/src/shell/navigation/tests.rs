use chasm_protocol::layout::{WorkspaceSelection, WorktreeLayout};
use chasm_protocol::{DaemonPhase, DaemonRow, SessionStatus, TerminalKind};
use gpui::{TestAppContext, VisualTestContext};

use super::super::sidebar_view::tests::{index_events, mount};
use super::super::tests::{ack, id, last_acted, serve_chats, workspace_events_for_profile};
use super::super::*;
use super::Destination;
use crate::chooser::{Chooser, Target};
use crate::sidebar::model::tests::{of, profile_row, project, session, terminal, worktree};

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
    step_in(cx, key, at, open, None);
}

fn step_in(cx: &mut VisualTestContext, key: &str, at: u8, open: bool, profile: Option<&str>) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let before = hub.read_with(cx, |hub, _| hub.acted().len());
    cx.simulate_keystrokes(key);
    let actions = acted_since(cx, before);
    settle(cx, &actions, at, open, profile);
}

/// Answers the pane and worktree selections that show `at`, and nothing
/// else, as chasmd would.
fn settle(
    cx: &mut VisualTestContext,
    actions: &[(ActionId, Action)],
    at: u8,
    open: bool,
    profile: Option<&str>,
) {
    let publish = |cx: &mut VisualTestContext, at| {
        publish_for(cx, at, open, profile.map(str::to_owned));
    };
    let window = if at == 2 { 5 } else { at };
    let [
        (
            pane_id,
            Action::Layout(LayoutAction::SelectPane {
                window: tab, pane, ..
            }),
        ),
        (worktree_id, Action::Layout(LayoutAction::SelectWorktree { worktree, .. })),
    ] = actions
    else {
        panic!("expected only selection actions, got {actions:?}");
    };
    assert_eq!((*tab, *pane), (id(window), id(window + 10)));
    assert_eq!(
        worktree.path,
        match at {
            1 => "/p",
            2 | 4 => "/branch",
            _ => "/q",
        }
    );
    let done = ActResult::Done {
        created: None,
        draft_rev: None,
    };
    if at == 2 {
        // The worktree selection arrives before its requested pane.
        publish(cx, 4);
    }
    ack(cx, *worktree_id, done.clone());
    publish(cx, at);
    ack(cx, *pane_id, done);
}

const BACK: &str = chasm_editor::by_platform!("cmd-[", "ctrl-pageup");
const FORWARD: &str = chasm_editor::by_platform!("cmd-]", "ctrl-pagedown");

#[gpui::test]
fn secondary_click_mentions_main_and_linked_checkouts_in_the_current_chat(cx: &mut TestAppContext) {
    let (shell, cx) = start(cx);
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    cx.simulate_input("compare!");
    cx.simulate_keystrokes("left");
    let secondary = cx.update(|_, cx| gpui::Modifiers::secondary_key(cx));
    for row in ["worktree-/p", "worktree-/branch"] {
        let at = cx.debug_bounds(row).unwrap().center();
        cx.simulate_click(at, secondary);
        cx.run_until_parked();
    }
    cx.simulate_input("here");
    assert!(
        last_acted(cx, |a| matches!(
            a,
            Action::Layout(LayoutAction::SelectWorktree { .. })
        ))
        .is_none()
    );
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.selected_chat(), Some(&chat));
        let editor = chat.read(cx).composer_editor().read(cx);
        assert_eq!(editor.chips().len(), 2);
        assert_eq!(
            editor.text(),
            concat!(
                r#"compare @worktree:{"project":"One","branch":"main","path":"/p"} "#,
                r#"@worktree:{"project":"One","branch":"branch","path":"/branch"} here!"#,
            )
        );
    });
}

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
        assert_eq!(placed(place).shows, Selection::Terminal(id(102)));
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
        // Back returns to the chat the jump left, not to the chat the
        // profile showed before the terminal did.
        let (_, to) = shell.navigation_target(false, cx).unwrap();
        assert!(matches!(to, Destination::Place(p) if p.shows == Selection::Agent(id(3))));
    });
}

/// Home holds project p, with chats 1 and 4 and the terminal; work holds
/// project q and chat 3. The window shows chat 1, then the terminal, in
/// home.
fn two_profiles(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(chasm_ui::theme::init);
    let (shell, cx) = mount(cx);
    let hub = cx.update(|_, cx| {
        crate::keymap::apply(&Keymap::default(), cx);
        SyncHub::global(cx)
    });
    let rows = vec![
        Row::Daemon(DaemonRow {
            profiles: vec![profile_row("work", "Work"), profile_row("home", "Home")],
            phase: DaemonPhase::Ready {},
            harnesses: vec![],
            usage: vec![],
            plugin_problem: None,
            disk_full: false,
        }),
        of("home", project("p", "One", "/p")),
        worktree("p", "/p", Some("main"), true),
        worktree("p", "/branch", Some("branch"), false),
        of("work", project("q", "Two", "/q")),
        worktree("q", "/q", Some("main"), true),
        of("home", session(1, "/p", Some("p"), SessionStatus::Idle {})),
        terminal(2, "p", "/branch", TerminalKind::Shell),
        of("work", session(3, "/q", Some("q"), SessionStatus::Idle {})),
        of(
            "home",
            session(4, "/branch", Some("p"), SessionStatus::Idle {}),
        ),
    ];
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
    });
    publish_for(cx, 1, true, Some("home".into()));
    publish_for(cx, 2, true, Some("home".into()));
    (shell, cx)
}

/// Switches profile as the profile switcher does, chasmd then showing
/// that profile's own selection, `at`.
fn switch(shell: &Entity<Shell>, cx: &mut VisualTestContext, profile: &str, at: u8) {
    shell.update(cx, |shell, cx| assert!(shell.switch_profile(profile, cx)));
    let (action, _) = last_acted(cx, |a| matches!(a, Action::SetActiveProfile { .. })).unwrap();
    publish_for(cx, at, true, Some(profile.into()));
    ack(
        cx,
        action,
        ActResult::Done {
            created: None,
            draft_rev: None,
        },
    );
}

/// Presses `key`, which switches to `profile`. chasmd shows that profile's
/// own selection, `arrives`, before the window shows the visit, `at`.
fn step_across(
    cx: &mut VisualTestContext,
    key: &str,
    profile: &str,
    arrives: u8,
    at: u8,
    open: bool,
) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let before = hub.read_with(cx, |hub, _| hub.acted().len());
    cx.simulate_keystrokes(key);
    let actions = acted_since(cx, before);
    let [(switch, Action::SetActiveProfile { profile: to })] = actions.as_slice() else {
        panic!("expected only a profile switch, got {actions:?}");
    };
    assert_eq!(to, profile);
    let before = hub.read_with(cx, |hub, _| hub.acted().len());
    publish_for(cx, arrives, open, Some(profile.into()));
    ack(
        cx,
        *switch,
        ActResult::Done {
            created: None,
            draft_rev: None,
        },
    );
    let actions = acted_since(cx, before);
    settle(cx, &actions, at, open, Some(profile));
}

/// The layout actions and profile switches sent since the first
/// `before`, not the stores of what the sidebar shows that go with them.
fn acted_since(cx: &mut VisualTestContext, before: usize) -> Vec<(ActionId, Action)> {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.read_with(cx, |hub, _| hub.acted()[before..].to_vec())
        .into_iter()
        .filter(|(_, a)| matches!(a, Action::Layout(_) | Action::SetActiveProfile { .. }))
        .collect()
}

fn shows(shell: &Entity<Shell>, cx: &mut VisualTestContext, profile: &str, selection: Selection) {
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.profile.as_deref(), Some(profile));
        assert_eq!(shell.selected(), Some(selection));
    });
}

#[gpui::test]
fn back_and_forward_follow_a_profile_switch(cx: &mut TestAppContext) {
    let (shell, cx) = two_profiles(cx);
    switch(&shell, cx, "work", 3);
    shows(&shell, cx, "work", Selection::Agent(id(3)));
    // Home shows chat 4 when it comes back, which Back doesn't record.
    step_across(cx, BACK, "home", 4, 2, true);
    shows(&shell, cx, "home", Selection::Terminal(id(102)));
    shell.read_with(cx, |shell, cx| {
        let (_, to) = shell.navigation_target(false, cx).unwrap();
        assert!(matches!(to, Destination::Place(p) if p.shows == Selection::Agent(id(1))));
        let (_, to) = shell.navigation_target(true, cx).unwrap();
        assert!(matches!(to, Destination::Profile(p) if p == "work"));
    });
    step_across(cx, FORWARD, "work", 3, 3, true);
    shows(&shell, cx, "work", Selection::Agent(id(3)));
    shell.read_with(cx, |shell, cx| {
        assert!(shell.navigation_target(true, cx).is_none())
    });
    step_across(cx, BACK, "home", 1, 2, true);
    step_in(cx, BACK, 1, true, Some("home"));
    shows(&shell, cx, "home", Selection::Agent(id(1)));
}

#[gpui::test]
fn back_skips_a_pane_closed_in_the_profile_it_returns_to(cx: &mut TestAppContext) {
    let (shell, cx) = two_profiles(cx);
    switch(&shell, cx, "work", 3);
    // The terminal's tab closed meanwhile; its row remains.
    step_across(cx, BACK, "home", 4, 1, false);
    shows(&shell, cx, "home", Selection::Agent(id(1)));
    shell.read_with(cx, |shell, cx| {
        assert!(shell.navigation_target(false, cx).is_none());
        let (_, to) = shell.navigation_target(true, cx).unwrap();
        assert!(matches!(to, Destination::Profile(p) if p == "work"));
    });
}

#[gpui::test]
fn back_skips_a_removed_profiles_visits(cx: &mut TestAppContext) {
    let (shell, cx) = two_profiles(cx);
    switch(&shell, cx, "work", 3);
    switch(&shell, cx, "home", 4);
    shows(&shell, cx, "home", Selection::Agent(id(4)));
    shell.update(cx, |shell, _| {
        Rc::make_mut(&mut shell.all)
            .profiles
            .retain(|p| p.id != "work");
    });
    step_in(cx, BACK, 2, true, Some("home"));
    step_in(cx, BACK, 1, true, Some("home"));
    step_in(cx, FORWARD, 2, true, Some("home"));
    step_in(cx, FORWARD, 4, true, Some("home"));
}

/// Whether the prefix key, then `key`, opens the project switcher, the
/// prefix key `prefix` or the default one.
fn switches_project(prefix: Option<&str>, key: &str, cx: &mut TestAppContext) -> bool {
    let (shell, cx) = start(cx);
    let mut keymap = Keymap::default();
    if let Some(prefix) = prefix {
        let yaml = format!("keys:\n  prefix_key: {prefix}\n");
        let config = chasm_config::parse(&yaml, "", std::path::Path::new("/"))
            .config
            .unwrap();
        keymap = Keymap::new(&chasm_protocol::Interaction {
            keys: config.keys,
            ..Default::default()
        });
        cx.update(|_, cx| crate::keymap::apply(&keymap, cx));
        shell.update(cx, |shell, _| shell.keymap = keymap.clone());
    }
    let prefix = keymap.prefix_key.clone().unwrap();
    cx.simulate_keystrokes(&format!("{prefix} {key}"));
    shell.read_with(cx, |shell, _| shell.chooser.is_some())
}

#[gpui::test]
fn the_prefix_then_ctrl_j_switches_project(cx: &mut TestAppContext) {
    assert!(switches_project(None, "ctrl-j", cx));
}

/// Ctrl+Shift+Space then Ctrl+J, with Shift still down from the prefix.
#[gpui::test]
fn a_modifier_still_held_from_the_prefix_is_ignored(cx: &mut TestAppContext) {
    assert!(switches_project(
        Some("ctrl-shift-space"),
        "ctrl-shift-j",
        cx
    ));
}

#[gpui::test]
fn the_chooser_keeps_its_keys(cx: &mut TestAppContext) {
    let (shell, cx) = start(cx);
    cx.simulate_keystrokes(chasm_editor::by_platform!(
        "cmd-p cmd-[",
        "ctrl-shift-space ctrl-pageup"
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
        assert_eq!(placed(place).shows, Selection::Agent(id(4)));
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

fn placed(to: Destination) -> crate::workspace::Place {
    match to {
        Destination::Place(place) => place,
        _ => panic!("expected a pane in the profile shown"),
    }
}

const CHOOSE_WINDOW: &str = chasm_editor::by_platform!("cmd-p", "ctrl-shift-space");

/// What the open window chooser lists, and whether it is every
/// profile's list.
fn chooser_lists(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (Vec<Target>, bool) {
    shell.read_with(cx, |shell, cx| {
        let open = shell.chooser.as_ref().expect("the chooser is open");
        let chooser = open.view.clone().downcast::<Chooser>().unwrap();
        let chooser = chooser.read(cx);
        (chooser.shown_targets(), chooser.everywhere())
    })
}

#[gpui::test]
fn the_window_chooser_s_key_again_lists_and_reaches_every_profile(cx: &mut TestAppContext) {
    let (shell, cx) = two_profiles(cx);
    let home = |path: &str| WorktreeRef {
        project: ProjectId("p".into()),
        path: path.into(),
    };
    let work = WorktreeRef {
        project: ProjectId("q".into()),
        path: "/q".into(),
    };
    cx.simulate_keystrokes(CHOOSE_WINDOW);
    let (local, everywhere) = chooser_lists(&shell, cx);
    assert!(!everywhere);
    assert!(local.contains(&Target::Worktree(home("/p"))));
    assert!(!local.contains(&Target::Worktree(work.clone())));
    // Pressed again, it lists work's windows after home's.
    cx.simulate_keystrokes(CHOOSE_WINDOW);
    let (global, everywhere) = chooser_lists(&shell, cx);
    assert!(everywhere);
    assert_eq!(global[..local.len()], local[..]);
    assert_eq!(
        global[local.len()..],
        [
            Target::Worktree(work.clone()),
            Target::Tab(work.clone(), id(3))
        ]
    );
    // And once more, home's alone.
    cx.simulate_keystrokes(CHOOSE_WINDOW);
    assert_eq!(chooser_lists(&shell, cx), (local, false));
    cx.simulate_keystrokes(CHOOSE_WINDOW);
    // A search finds work's tab, by its project's name.
    cx.simulate_input("two");
    let (found, _) = chooser_lists(&shell, cx);
    assert_eq!(found[1], Target::Tab(work.clone(), id(3)));
    // Choosing it switches to work, then shows the tab.
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let before = hub.read_with(cx, |hub, _| hub.acted().len());
    cx.simulate_keystrokes("down enter");
    let actions = acted_since(cx, before);
    let [(switch, Action::SetActiveProfile { profile })] = actions.as_slice() else {
        panic!("expected only a profile switch, got {actions:?}");
    };
    assert_eq!(profile, "work");
    shell.read_with(cx, |shell, _| assert!(shell.chooser.is_none()));
    let before = hub.read_with(cx, |hub, _| hub.acted().len());
    publish_for(cx, 3, true, Some("work".into()));
    ack(
        cx,
        *switch,
        ActResult::Done {
            created: None,
            draft_rev: None,
        },
    );
    let actions = acted_since(cx, before);
    let [
        (_, Action::Layout(LayoutAction::SelectTab { target, window })),
        (_, Action::Layout(LayoutAction::SelectWorktree { worktree, .. })),
    ] = actions.as_slice()
    else {
        panic!("expected the tab and its worktree selected, got {actions:?}");
    };
    assert_eq!((&target.worktree, *window), (&work, id(3)));
    assert_eq!(worktree, &work);
}
