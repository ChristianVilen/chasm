use super::*;

/// PageUp and PageDown in a draft that fits page the transcript: up
/// leaves its end and stops following it, and down back to the end
/// follows it again. A draft that scrolls keeps the keys.
#[gpui::test]
fn page_keys_in_the_composer_page_the_transcript(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let rows = (1..200)
        .map(|n| {
            reply(
                n,
                "a reply\n\nwith lines",
                chasm_model::ItemStatus::Complete,
            )
        })
        .collect();
    serve_timeline(cx, 1, rows);
    for n in 2..=3 {
        serve_timeline(cx, n, Vec::new());
    }
    let chat = chats[0].clone();
    cx.update(|window, cx| {
        let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    find::tests::frames(cx);
    let top = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| {
            let top = chat.list.logical_scroll_top();
            (top.item_ix, top.offset_in_item)
        })
    };
    let following =
        |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.list.is_following_tail());
    assert!(following(cx));
    let end = top(cx);

    cx.simulate_input("short draft");
    cx.simulate_keystrokes("pageup");
    find::tests::frames(cx);
    assert!(!following(cx));
    let up = top(cx);
    assert!(up < end, "{up:?} from {end:?}");
    assert_eq!(text(&chat, cx), "short draft");
    cx.simulate_keystrokes("pageup");
    find::tests::frames(cx);
    assert!(top(cx) < up);

    cx.simulate_keystrokes("pagedown pagedown");
    find::tests::frames(cx);
    assert!(following(cx));

    // A draft taller than the composer pages itself.
    cx.simulate_keystrokes("pageup");
    find::tests::frames(cx);
    let read_at = top(cx);
    chat.update(cx, |chat, cx| {
        chat.editor
            .update(cx, |e, cx| e.set_text(&"line\n".repeat(60), cx));
    });
    find::tests::frames(cx);
    assert!(chat.read_with(cx, |chat, cx| chat.editor.read(cx).overflows()));
    let at = caret(&chat, cx);
    cx.simulate_keystrokes("pagedown");
    find::tests::frames(cx);
    assert_ne!(caret(&chat, cx), at);
    assert_eq!(top(cx), read_at);
    assert!(!following(cx));
}

/// With the completion menu open, the page keys page its choices and
/// leave the transcript where it is.
#[gpui::test]
fn page_keys_page_an_open_completion_menu(cx: &mut TestAppContext) {
    use chasm_model::{AgentCommand, CommandKind};
    let mut l = commanding();
    l.state.commands = (0..40)
        .map(|n| AgentCommand {
            kind: CommandKind::Command,
            name: format!("cmd{n:02}"),
            description: None,
            argument_hint: None,
            source: None,
        })
        .collect();
    let rows = (1..200)
        .map(|n| {
            reply(
                n,
                "a reply\n\nwith lines",
                chasm_model::ItemStatus::Complete,
            )
        })
        .collect();
    let (chat, cx) = transcript(cx, l, rows);
    let following =
        |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.list.is_following_tail());
    let selected =
        |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.completing.selected);
    cx.simulate_input("/cmd");
    find::tests::frames(cx);
    assert_eq!(selected(cx), 0);
    cx.simulate_keystrokes("pagedown");
    find::tests::frames(cx);
    let page = selected(cx);
    assert!(page > 1 && page < 39, "paged to {page}");
    assert!(following(cx));
    cx.simulate_keystrokes("pagedown pagedown pagedown pagedown pagedown");
    find::tests::frames(cx);
    // Paging stops at the ends rather than wrapping.
    assert_eq!(selected(cx), 39);
    cx.simulate_keystrokes("pageup");
    find::tests::frames(cx);
    let up = selected(cx);
    assert!(up > 0 && up < 38, "paged up to {up}");
    cx.simulate_keystrokes("pageup pageup pageup pageup pageup");
    find::tests::frames(cx);
    assert_eq!(selected(cx), 0);
    assert!(following(cx));
    assert_eq!(text(&chat, cx), "/cmd");
}

#[gpui::test]
fn up_recalls_earlier_prompts_and_down_brings_back_the_draft(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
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
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("my draft");
    cx.simulate_keystrokes("up");
    list_prompts(&chat, &["newest", "older"], cx);
    // Undo takes the walk back to the draft.
    chat.update(cx, |chat, cx| {
        chat.editor.update(cx, |e, cx| assert!(e.undo(cx)))
    });
    cx.run_until_parked();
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
fn up_and_down_move_in_a_multi_line_draft_first(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("first");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("second");
    assert_eq!(text(&chat, cx), "first\nsecond");
    // From the last line, ↑ moves the caret up a line.
    cx.simulate_keystrokes("up");
    assert!(!asked_prompts(&chat, cx));
    assert!(caret(&chat, cx) <= "first".len());
    // From the first, it recalls.
    cx.simulate_keystrokes("up");
    list_prompts(&chat, &["earlier"], cx);
    assert_eq!(text(&chat, cx), "earlier");
    cx.simulate_keystrokes("down");
    assert_eq!(text(&chat, cx), "first\nsecond");
}

#[gpui::test]
fn a_late_list_leaves_a_caret_that_moved_on(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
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

#[gpui::test]
fn up_and_down_stay_in_an_open_menu(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("/com");
    assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
    cx.simulate_keystrokes("down");
    assert_eq!(menu(&chat, cx), ["/commit", "[/compact]"]);
    cx.simulate_keystrokes("up");
    assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
    assert!(!asked_prompts(&chat, cx));
    assert_eq!(text(&chat, cx), "/com");
    // A recalled command opens no menu, so ↑ walks on.
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("up");
    list_prompts(&chat, &["/compact now", "/commit"], cx);
    assert_eq!(text(&chat, cx), "/compact now");
    assert_eq!(menu(&chat, cx), Vec::<String>::new());
    cx.simulate_keystrokes("up");
    assert_eq!(text(&chat, cx), "/commit");
    // Editing it ends the walk, and the menu answers it again.
    cx.simulate_keystrokes(chasm_editor::by_platform!("cmd-right", "end"));
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&chat, cx), "/commi");
    chat.read_with(cx, |chat, _| assert!(!chat.recall.walking()));
    assert_eq!(menu(&chat, cx), ["[/commit]"]);
}
