//! A local file a chat links to opens in the changes panel, which takes
//! the keys; Esc closes it.

use gpui::TestAppContext;

use super::*;

#[gpui::test]
fn a_viewed_file_keeps_the_keys_after_the_click_and_esc_closes_it(cx: &mut TestAppContext) {
    cx.update(crate::changes::init);
    let (shell, cx) = super::subagent_tests::shown(cx);
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("run.log");
    let text: String = (1..=40).map(|n| format!("line {n}\n")).collect();
    std::fs::write(&log, text).unwrap();
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().unwrap().clone());
    shell.update(cx, |shell, cx| {
        // The click on the link selected the pane it is in, as it went.
        shell.focus_selected = true;
        cx.notify();
        chat.update(cx, |_, cx| {
            cx.emit(crate::chat::ViewFile {
                worktree: None,
                path: log.clone(),
                line: Some(11),
            })
        });
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let panel = shell.read_with(cx, |shell, _| shell.shown_changes().cloned().unwrap());
    assert!(cx.update(|window, cx| panel.focus_handle(cx).contains_focused(window, cx)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.shown_changes().is_none()));
}
