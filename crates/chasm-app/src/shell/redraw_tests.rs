//! What a frame changes after it drew, or decided, what goes by it: it must
//! show without waiting for something else to draw the window. No test here
//! runs the callbacks of a next frame, which an animation would ask for.

use gpui::{TestAppContext, VisualTestContext};

use super::subagent_tests::shown;
use super::tests::id;
use super::*;

fn composer_focused(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.update_in(cx, |shell, window, cx| {
        let chat = shell.selected_chat().expect("a chat").read(cx);
        chat.composer_focus(cx).expect("active").is_focused(window)
    })
}

#[gpui::test]
fn a_menu_that_loses_its_target_gives_the_keys_back(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    cx.run_until_parked();
    assert!(composer_focused(&shell, cx));
    shell.update(cx, |shell, cx| {
        shell.open_menu_at(MenuTarget::Session(id(1)), Default::default(), cx)
    });
    cx.run_until_parked();
    assert!(!composer_focused(&shell, cx));
    // What it chose from changed under it.
    shell.update(cx, |shell, cx| {
        shell.menu.as_mut().expect("open").picks = Some(Vec::new());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.menu.is_none()));
    assert!(composer_focused(&shell, cx));
}

#[gpui::test]
fn processes_of_a_worktree_that_goes_give_the_keys_back(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    cx.run_until_parked();
    shell.update_in(cx, |shell, window, cx| {
        shell.open_processes(None, window, cx)
    });
    cx.run_until_parked();
    assert!(!composer_focused(&shell, cx));
    shell.update(cx, |shell, cx| {
        shell.processes.as_mut().expect("open").scope = Some(WorktreeRef {
            project: ProjectId("p".into()),
            path: "/gone".into(),
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.processes.is_none()));
    assert!(composer_focused(&shell, cx));
}

#[gpui::test]
fn a_rename_left_by_focus_shows_the_name_again(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    cx.run_until_parked();
    cx.update(|window, _| window.activate_window());
    shell.update(cx, |shell, cx| shell.start_session_rename(id(0), cx));
    cx.run_until_parked();
    let frames = || super::tests::FRAMES.with(|n| n.get());
    let before = frames();
    assert!(shell.read_with(cx, |shell, _| shell.renaming.is_some()));
    let focus = shell.read_with(cx, |shell, _| shell.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.renaming.is_none()));
    // One in which focus moved, one without the field.
    assert!(frames() >= before + 2, "{before} {}", frames());
}

#[gpui::test]
fn a_prefix_left_by_focus_takes_its_strip_away(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    cx.run_until_parked();
    cx.update(|window, _| window.activate_window());
    shell.update_in(cx, |shell, window, cx| shell.arm_prefix(window, cx));
    cx.run_until_parked();
    let frames = || super::tests::FRAMES.with(|n| n.get());
    let before = frames();
    let focus = shell.read_with(cx, |shell, _| shell.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| !shell.prefix.is_armed()));
    // One in which focus moved, one without the strip.
    assert!(frames() >= before + 2, "{before} {}", frames());
}

/// A cached chat draws what the shell tells it in the same frame.
#[gpui::test]
fn a_chat_covered_and_uncovered_is_drawn_so(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx);
    cx.run_until_parked();
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().cloned().unwrap());
    let renders = || crate::chat::tests::renders(&chat);
    let mode = |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.mode());
    let was = mode(cx);
    let before = renders();
    shell.update(cx, |shell, cx| {
        shell.pending_sheet = Some(PendingSheet::RecentlyRemoved(ProjectId("p".into())));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.sheet.is_some()));
    assert_ne!(mode(cx), was);
    assert!(renders() > before, "drawn as it was before it was covered");
    let before = renders();
    shell.update(cx, |shell, cx| {
        shell.sheet = None;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(mode(cx), was);
    assert!(renders() > before, "drawn as it was while covered");
}
