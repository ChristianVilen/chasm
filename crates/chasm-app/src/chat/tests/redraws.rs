use super::*;

#[gpui::test]
fn a_keystroke_draws_only_its_own_chat(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let before = all_renders(&chats);
    assert!(
        before.iter().all(|&n| n > 0),
        "a chat never drew: {before:?}"
    );

    let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
    for (at, key) in "abc".char_indices() {
        editor.update(cx, |editor, cx| {
            editor.replace_range(at..at, &key.to_string(), cx)
        });
        cx.run_until_parked();
    }
    let after = all_renders(&chats);
    assert!(after[0] >= before[0] + 3, "typing didn't draw its chat");
    assert_eq!(after[1..], before[1..], "typing drew the other chats");
}
