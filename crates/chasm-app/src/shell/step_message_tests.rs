//! The keys between a chat's messages: they work from its composer, which
//! keeps the focus and its draft.

use gpui::TestAppContext;

use super::approval_tests::{settle, shown};
use super::last_command_tests::{prompt, reply, serve};
use super::tests::id;

#[gpui::test]
fn from_the_composer_the_keys_step_and_leave_the_draft(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 1, &[]);
    let long = "A paragraph.\n\n".repeat(200);
    let rows = vec![
        prompt(0, "first"),
        reply(1, &long),
        prompt(2, "second"),
        reply(3, &long),
    ];
    serve(cx, 0, rows, None);
    let chat = shell.read_with(cx, |shell, _| shell.slots[&id(1)].chat.clone().unwrap());
    let focus = chat.read_with(cx, |chat, cx| chat.composer_focus(cx).unwrap());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_input("a draft");
    settle(cx);
    let at = |cx: &mut gpui::VisualTestContext| chat.read_with(cx, |chat, _| chat.reading_at());
    assert_eq!(at(cx), None);
    cx.simulate_keystrokes("alt-pageup");
    settle(cx);
    let second = at(cx).expect("scrolled up");
    cx.simulate_keystrokes("alt-pageup");
    settle(cx);
    assert!(at(cx).expect("scrolled up") < second);
    cx.simulate_keystrokes("alt-pagedown");
    settle(cx);
    assert_eq!(at(cx), Some(second));
    cx.simulate_keystrokes("alt-pagedown");
    settle(cx);
    assert_eq!(at(cx), None);
    assert!(cx.update(|window, _| focus.is_focused(window)));
    let text = chat.read_with(cx, |chat, cx| {
        chat.composer_editor().read(cx).text().to_owned()
    });
    assert_eq!(text, "a draft");
}
