//! The keys that answer an approval: which agent in view they go to, and
//! that they answer from a composer and a terminal alike.

use chasm_protocol::SessionStatus;
use chasm_protocol::layout::{Axis, Binding, Node, Ratio, WorkspaceSelection, WorktreeLayout};
use gpui::{KeyDownEvent, Keystroke, TestAppContext, VisualTestContext};

use super::sidebar_view::tests::{index_events, mount};
use super::tests::{acted, id, serve_chats, workspace_events};
use super::watch_tests::serve_live;
use super::*;
use crate::chat::fixtures::approval;
use crate::fixtures::live;
use crate::fixtures::{project, session, worktree};

/// Agents 0 and 1 beside a terminal, in panes 1 to 3; `selected` selected.
fn layout(rev: u64, selected: u8, zoomed: bool) -> Vec<Row> {
    let at = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/repo".into(),
    };
    let agent = |pane, n| Node::leaf(id(pane), Binding::Agent { session: id(n) });
    let split = |divider, first, second| Node::Split {
        divider: id(divider),
        axis: Axis::LeftRight,
        ratio: Ratio::HALF,
        first: Box::new(first),
        second: Box::new(second),
    };
    let terminal = Node::leaf(id(3), Binding::Terminal { terminal: id(9) });
    let mut layout = WorktreeLayout::new(at.clone(), LayoutRev(rev));
    layout.windows.push(chasm_protocol::layout::Window {
        id: id(50),
        name: None,
        root: split(100, split(101, agent(1, 0), agent(2, 1)), terminal),
        selected: id(selected),
        zoomed,
    });
    layout.active = Some(id(50));
    vec![
        Row::WorktreeLayout(layout),
        Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(rev),
            worktree: Some(at),
        }),
    ]
}

/// The terminal selected beside agent 1 alone.
pub(super) fn beside_one_agent(cx: &mut VisualTestContext, seq: u64) {
    let mut rows = layout(seq + 1, 3, false);
    if let Row::WorktreeLayout(layout) = &mut rows[0]
        && let Node::Split { first, .. } = &mut layout.windows[0].root
    {
        **first = Node::leaf(id(2), Binding::Agent { session: id(1) });
    }
    let events = workspace_events(cx, seq, rows);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.run_until_parked_with_frame();
}

pub(super) fn select(cx: &mut VisualTestContext, seq: u64, pane: u8, zoomed: bool) {
    let events = workspace_events(cx, seq, layout(seq + 1, pane, zoomed));
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    cx.run_until_parked_with_frame();
}

/// The shell with pane `selected` selected, the agents `waiting` each
/// waiting on an approval named after it, drawn long enough to answer.
pub(super) fn shown(
    cx: &mut TestAppContext,
    selected: u8,
    waiting: &[u8],
) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window_cx) = mount(cx);
    let cx = &mut window_cx;
    cx.update(|_, cx| crate::shell::init(cx));
    cx.simulate_resize(gpui::size(px(2400.), px(1000.)));
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let rows = vec![
        project("p", "Repo", "/repo"),
        worktree("p", "/repo", Some("main"), true),
        session(0, "/repo", Some("p"), SessionStatus::Idle {}),
        session(1, "/repo", Some("p"), SessionStatus::Idle {}),
    ];
    hub.update(cx, |hub, cx| {
        let index = hub.handle(&Topic::Index {}).unwrap();
        hub.apply_events(index_events(index, true, 0, rows), cx);
    });
    select(cx, 0, selected, false);
    serve_chats(cx);
    for n in waiting {
        let mut live = live(2, "");
        live.state.open_requests = vec![approval(&format!("of-{n}"), "ls")];
        serve_live(cx, *n, live, u32::from(*n));
    }
    settle(cx);
    (shell, window_cx)
}

pub(super) fn settle(cx: &mut VisualTestContext) {
    cx.advance_clock(crate::chat::SETTLE);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
}

fn release(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
}

/// Presses the prefix, then `key`, letting go of each.
pub(super) fn press(cx: &mut VisualTestContext, key: &'static str) {
    cx.simulate_keystrokes("ctrl-f");
    release(cx, "ctrl-f");
    cx.simulate_keystrokes(key);
    release(cx, key);
    cx.run_until_parked_with_frame();
}

/// The approvals answered, each with whether it was allowed.
fn answers(cx: &mut VisualTestContext) -> Vec<(String, bool)> {
    (acted(cx).into_iter())
        .filter_map(|(_, action)| match action {
            Action::Approve { request, .. } => Some((request.provider.to_string(), true)),
            Action::Deny { request, .. } => Some((request.provider.to_string(), false)),
            _ => None,
        })
        .collect()
}

fn answer(of: u8, allowed: bool) -> (String, bool) {
    (format!("of-{of}"), allowed)
}

#[gpui::test]
fn the_selected_agents_request_is_answered_from_its_composer(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx, 1, &[0, 1]);
    let cx = &mut cx;
    let chat = shell.read_with(cx, |shell, _| shell.slots[&id(1)].chat.clone().unwrap());
    cx.update(|window, cx| {
        let focus = chat.read(cx).composer_focus(cx).expect("an active chat");
        window.focus(&focus, cx);
    });
    // Alone they are typed.
    cx.simulate_keystrokes("y u");
    assert_eq!(answers(cx), []);
    press(cx, "y");
    assert_eq!(answers(cx), [answer(0, true)]);
    chat.read_with(cx, |chat, cx| {
        assert_eq!(chat.composer_editor().read(cx).text(), "yu")
    });
}

#[gpui::test]
fn an_agent_not_selected_isnt_answered_for_the_one_that_is(cx: &mut TestAppContext) {
    let (_shell, mut cx) = shown(cx, 1, &[1]);
    let cx = &mut cx;
    press(cx, "y");
    assert_eq!(answers(cx), []);
}

#[gpui::test]
fn from_a_terminal_the_only_agent_waiting_in_view_is_answered(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx, 3, &[1]);
    let cx = &mut cx;
    assert!(cx.debug_bounds("approve-keys").is_some());
    press(cx, "u");
    assert_eq!(answers(cx), [answer(1, false)]);
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.selected(), Some(Selection::Terminal(id(9))))
    });
}

#[gpui::test]
fn from_a_terminal_several_agents_waiting_are_left_alone(cx: &mut TestAppContext) {
    let (_shell, mut cx) = shown(cx, 3, &[0, 1]);
    let cx = &mut cx;
    assert!(cx.debug_bounds("approve-keys").is_none());
    press(cx, "y");
    assert_eq!(answers(cx), []);
}

#[gpui::test]
fn an_agent_a_zoomed_terminal_hides_isnt_answered(cx: &mut TestAppContext) {
    let (_shell, mut cx) = shown(cx, 3, &[1]);
    let cx = &mut cx;
    select(cx, 1, 3, true);
    settle(cx);
    press(cx, "y");
    assert_eq!(answers(cx), []);
    // Back in view, once it was shown again.
    select(cx, 2, 3, false);
    press(cx, "y");
    assert_eq!(answers(cx), []);
    settle(cx);
    press(cx, "y");
    assert_eq!(answers(cx), [answer(1, true)]);
}

/// A chord bound without the prefix answers once however long it is held.
#[gpui::test]
fn a_held_chord_answers_one_request(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx, 1, &[]);
    let cx = &mut cx;
    let mut live = live(2, "");
    live.state.open_requests = vec![approval("a", "ls"), approval("b", "pwd")];
    serve_live(cx, 0, live, 7);
    settle(cx);
    let chord = "ctrl-alt-cmd-y";
    let yaml = format!("keys:\n  direct:\n    {chord}: approve-request\n");
    let config = chasm_config::parse(&yaml, "", std::path::Path::new("/")).config;
    let keymap = crate::keymap::Keymap::new(&chasm_protocol::Interaction {
        keys: config.unwrap().keys,
        ..Default::default()
    });
    cx.update(|_, cx| crate::keymap::apply(&keymap, cx));
    shell.update(cx, |_, cx| cx.notify());
    cx.run_until_parked_with_frame();
    crate::chat::fixtures::hold(cx, chord);
    settle(cx);
    cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse(chord).unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
    cx.run_until_parked_with_frame();
    assert_eq!(answers(cx), [("a".to_owned(), true)]);
}
