//! What a frame changes after it drew, or decided, what goes by it: it must
//! show without waiting for something else to draw the window. [`frames`]
//! brings only frames the window asked for.

use gpui::{TestAppContext, VisualTestContext};

use super::subagent_tests::shown;
use super::tests::id;
use super::*;

fn frames(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.run_until_parked_with_frame();
    }
}

fn composer_focused(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.update_in(cx, |shell, window, cx| {
        let chat = shell.selected_chat().expect("a chat").read(cx);
        chat.composer_focus(cx).expect("active").is_focused(window)
    })
}

#[gpui::test]
fn a_menu_that_loses_its_target_gives_the_keys_back(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    frames(cx);
    assert!(composer_focused(&shell, cx));
    shell.update(cx, |shell, cx| {
        shell.open_menu_at(MenuTarget::Session(id(1)), Default::default(), cx)
    });
    frames(cx);
    assert!(!composer_focused(&shell, cx));
    // What it chose from changed under it.
    shell.update(cx, |shell, cx| {
        shell.menu.as_mut().expect("open").picks = Some(Vec::new());
        cx.notify();
    });
    frames(cx);
    assert!(shell.read_with(cx, |shell, _| shell.menu.is_none()));
    assert!(composer_focused(&shell, cx));
}

#[gpui::test]
fn processes_of_a_worktree_that_goes_give_the_keys_back(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    frames(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.open_processes(None, window, cx)
    });
    frames(cx);
    assert!(!composer_focused(&shell, cx));
    shell.update(cx, |shell, cx| {
        shell.processes.as_mut().expect("open").scope = Some(WorktreeRef {
            project: ProjectId("p".into()),
            path: "/gone".into(),
        });
        cx.notify();
    });
    frames(cx);
    assert!(shell.read_with(cx, |shell, _| shell.processes.is_none()));
    assert!(composer_focused(&shell, cx));
}

#[gpui::test]
fn a_rename_left_by_focus_shows_the_name_again(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    frames(cx);
    cx.update(|window, _| window.activate_window());
    shell.update(cx, |shell, cx| shell.start_session_rename(id(0), cx));
    frames(cx);
    let drawn = || super::tests::FRAMES.with(|n| n.get());
    let before = drawn();
    assert!(shell.read_with(cx, |shell, _| shell.renaming.is_some()));
    let focus = shell.read_with(cx, |shell, _| shell.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    frames(cx);
    assert!(shell.read_with(cx, |shell, _| shell.renaming.is_none()));
    // One in which focus moved, one without the field.
    assert!(drawn() >= before + 2, "{before} {}", drawn());
}

/// A cached chat draws what the shell tells it in the same frame.
#[gpui::test]
fn a_chat_covered_and_uncovered_is_drawn_so(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    frames(cx);
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().cloned().unwrap());
    let renders = || crate::chat::fixtures::renders(&chat);
    let mode = |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.mode());
    let was = mode(cx);
    let before = renders();
    shell.update(cx, |shell, cx| {
        shell.pending_sheet = Some(PendingSheet::RecentlyRemoved(ProjectId("p".into())));
        cx.notify();
    });
    frames(cx);
    assert!(shell.read_with(cx, |shell, _| shell.sheet.is_some()));
    assert_ne!(mode(cx), was);
    assert!(renders() > before, "drawn as it was before it was covered");
    let before = renders();
    shell.update(cx, |shell, cx| {
        shell.sheet = None;
        cx.notify();
    });
    frames(cx);
    assert_eq!(mode(cx), was);
    assert!(renders() > before, "drawn as it was while covered");
}
