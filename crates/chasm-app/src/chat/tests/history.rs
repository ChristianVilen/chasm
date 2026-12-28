use super::*;

#[gpui::test]
fn up_recalls_earlier_prompts_and_down_brings_back_the_draft(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    cx.simulate_input("my draft");
    cx.simulate_keystrokes("up");
    list_prompts(&chat, &["newest", "older\nsecond line", "oldest"], cx);
    assert_eq!(text(&chat, cx), "newest");
    // The recalled prompt previews: the draft saved is still the one
    // typed.
    assert_eq!(follow_up(cx), "my draft");
    cx.simulate_keystrokes("up");
    // A multi-line prompt shows with the caret at its start, so ↑
    // goes on walking back.
    assert_eq!(text(&chat, cx), "older\nsecond line");
    assert_eq!(caret(&chat, cx), 0);
    cx.simulate_keystrokes("up up");
    assert_eq!(text(&chat, cx), "oldest");
    // The oldest stays.
    cx.simulate_keystrokes("up");
    assert_eq!(text(&chat, cx), "oldest");
    cx.simulate_keystrokes("down");
    assert_eq!(text(&chat, cx), "older\nsecond line");
    // With the caret at its end, ↓ goes on walking forward.
    assert_eq!(caret(&chat, cx), "older\nsecond line".len());
    cx.simulate_keystrokes("down");
    assert_eq!(text(&chat, cx), "newest");
    cx.simulate_keystrokes("down");
    assert_eq!(text(&chat, cx), "my draft");
    // ↓ past the draft is the editor's again.
    cx.simulate_keystrokes("down");
    assert_eq!(text(&chat, cx), "my draft");
    assert!(!asked_prompts(&chat, cx));
}

#[gpui::test]
fn a_recalled_prompt_is_the_draft_once_edited_or_sent(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    cx.simulate_input("my draft");
    cx.simulate_keystrokes("up");
    list_prompts(&chat, &["newest", "older"], cx);
    // Undo takes the walk back to the draft.
    chat.update(cx, |chat, cx| {
        chat.editor.update(cx, |e, cx| assert!(e.undo(cx)))
    });
    cx.run_until_parked_with_frame();
    assert_eq!(text(&chat, cx), "my draft");
    chat.read_with(cx, |chat, _| assert!(!chat.recall.walking()));
    // An edit makes the recalled prompt the draft.
    cx.simulate_keystrokes("up");
    list_prompts(&chat, &["newest", "older"], cx);
    cx.simulate_keystrokes("end");
    cx.simulate_input("!");
    assert_eq!(follow_up(cx), "newest!");
    // Sending one unedited sends it, in place of the draft.
    chat.update(cx, |chat, cx| {
        chat.editor.update(cx, |e, cx| e.replace_all("", cx))
    });
    cx.simulate_input("other draft");
    cx.simulate_keystrokes("up");
    list_prompts(&chat, &["newest", "older"], cx);
    cx.simulate_keystrokes("up");
    assert_eq!(text(&chat, cx), "older");
    assert_eq!(follow_up(cx), "other draft");
    cx.simulate_keystrokes("enter");
    let sent: Vec<String> = cx.update(|_, cx| {
        let actions = Actions::global(cx).read(cx);
        actions
            .prompts
            .all(session(1))
            .map(|p| p.text.clone())
            .collect()
    });
    assert_eq!(sent, ["older"]);
}

#[gpui::test]
fn a_late_list_leaves_a_caret_that_moved_on(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    cx.simulate_input("first");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("second");
    cx.simulate_keystrokes("up up");
    assert!(asked_prompts(&chat, cx));
    // Down to the second line before the list comes.
    cx.simulate_keystrokes("down");
    list_prompts(&chat, &["earlier"], cx);
    assert_eq!(text(&chat, cx), "first\nsecond");
    // The list is kept: the next ↑ from the first line walks at once.
    cx.simulate_keystrokes("up up");
    assert!(!asked_prompts(&chat, cx));
    assert_eq!(text(&chat, cx), "earlier");
}
