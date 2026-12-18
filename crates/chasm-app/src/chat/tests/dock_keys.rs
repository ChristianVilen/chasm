use super::*;

#[gpui::test]
fn a_long_approval_keeps_its_actions_in_view(cx: &mut TestAppContext) {
    let mut snapshot = live(1, "");
    let command = format!("echo {}\necho last", "wrapped text ".repeat(150));
    snapshot.state.open_requests = vec![approval("long", &command)];
    let (chat, cx) = asked(cx, snapshot);
    // The host gives the active chat a third of the width.
    for (width, height, wrapped) in [(2700., 600., false), (915., 350., true)] {
        cx.simulate_resize(gpui::size(px(width), px(height)));
        find::tests::frames(cx);
        let edge = chat.read_with(cx, |chat, _| chat.composer_edge.get().unwrap().top());
        let buttons = cx.debug_bounds("approval-buttons-long").unwrap();
        let review = cx.debug_bounds("approval-review").unwrap();
        assert!(review.size.height > px(30.) && review.bottom() <= buttons.top());
        assert!(buttons.bottom() < edge, "{buttons:?} below {edge:?}");
        // One row of buttons in its band is about 43 px tall.
        assert_eq!(buttons.size.height > px(60.), wrapped);
        let text = cx.debug_bounds("approval-text").unwrap();
        assert!(text.bottom() > review.bottom());
        cx.simulate_event(gpui::ScrollEvent {
            position: review.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-10000.))),
            ..Default::default()
        });
        find::tests::frames(cx);
        let end = cx.debug_bounds("approval-text").unwrap().bottom();
        assert!(
            end > review.top() && end <= review.bottom(),
            "{end:?} in {review:?}"
        );
        assert_eq!(cx.debug_bounds("approval-buttons-long"), Some(buttons));
    }
}

#[gpui::test]
fn short_approvals_stay_compact_and_the_stack_scrolls(cx: &mut TestAppContext) {
    let mut snapshot = live(1, "");
    snapshot.state.open_requests = (0..5)
        .map(|n| approval(&n.to_string(), "echo ok"))
        .collect();
    let (chat, cx) = asked(cx, snapshot);
    cx.simulate_resize(gpui::size(px(2700.), px(600.)));
    find::tests::frames(cx);
    let edge = chat.read_with(cx, |chat, _| chat.composer_edge.get().unwrap().top());
    let first = cx.debug_bounds("approval-buttons-0").unwrap();
    assert!(first.bottom() < edge - px(100.));
    assert!(cx.debug_bounds("approval-buttons-4").unwrap().bottom() > edge);
    cx.simulate_event(gpui::ScrollEvent {
        position: first.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-10000.))),
        ..Default::default()
    });
    find::tests::frames(cx);
    let last = cx.debug_bounds("approval-buttons-4").unwrap();
    assert!(last.bottom() < edge && last.top() > first.top());
}

#[gpui::test]
fn a_digit_picks_a_lone_question_s_option_then_answers(cx: &mut TestAppContext) {
    let mut live = asking(&[(3, false)]);
    live.state.commands = commanding().state.commands;
    let (chat, cx) = asked(cx, live);
    cx.simulate_keystrokes("escape");
    // With a modifier, it picks nothing.
    cx.simulate_keystrokes("cmd-2");
    assert!(picks(&chat, cx).is_empty());
    cx.simulate_keystrokes("2");
    assert_eq!(picks(&chat, cx), [vec!["o1".to_owned()]]);
    assert!(!answering(cx), "answered before the pick showed");
    cx.executor().advance_clock(KEY_PICK_TIME);
    cx.run_until_parked();
    assert!(answering(cx));
    // The composer took none of it.
    chat.read_with(cx, |chat, cx| assert_eq!(chat.editor.read(cx).text(), ""));
}

/// The image viewer takes the keys: a digit picks nothing under it.
#[gpui::test]
fn a_digit_picks_nothing_under_the_image_viewer(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, asking(&[(3, false)]));
    let image = chasm_model::Attachment::Image {
        blob: "a".repeat(64).parse().unwrap(),
        media_type: "image/png".into(),
        width: 800,
        height: 600,
        bytes: 1,
        name: Some("shot.png".into()),
        layout: None,
        callouts: None,
    };
    chat.update_in(cx, |c, window, cx| c.open_image(image, window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("2 enter");
    assert!(picks(&chat, cx).is_empty());
    assert!(chat.read_with(cx, |c, _| c.viewer.is_some()));
    cx.simulate_keystrokes("escape");
    assert!(chat.read_with(cx, |c, _| c.viewer.is_none()));
    cx.run_until_parked();
    cx.simulate_keystrokes("escape 2");
    assert_eq!(picks(&chat, cx), [vec!["o1".to_owned()]]);
}

#[gpui::test]
fn digits_pick_through_several_questions(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, asking(&[(2, false), (3, true)]));
    cx.simulate_keystrokes("escape 2 1 3");
    assert_eq!(
        picks(&chat, cx),
        [
            vec!["o1".to_owned()],
            vec!["o0".to_owned(), "o2".to_owned()]
        ]
    );
    // The last question's pick toggles; Answer sends.
    cx.simulate_keystrokes("3");
    assert_eq!(picks(&chat, cx)[1], ["o0"]);
    cx.executor().advance_clock(KEY_PICK_TIME);
    cx.run_until_parked();
    assert!(!answering(cx));
}

#[gpui::test]
fn digits_type_while_a_text_field_has_focus_and_pick_after_esc(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, asking(&[(3, false)]));
    // An empty composer takes a digit as text.
    cx.simulate_keystrokes("1");
    assert!(picks(&chat, cx).is_empty());
    assert_eq!(text(&chat, cx), "1");
    // Esc leaves the composer, its text kept, rather than stopping
    // the turn; a digit past the options and the own answer picks
    // nothing.
    cx.simulate_keystrokes("escape 5");
    assert!(picks(&chat, cx).is_empty());
    assert_eq!(text(&chat, cx), "1");
    cx.simulate_keystrokes("2");
    assert_eq!(picks(&chat, cx), [vec!["o1".to_owned()]]);
}

#[gpui::test]
fn a_held_digit_picks_once(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, asking(&[(3, true)]));
    cx.simulate_keystrokes("escape 2");
    for _ in 0..3 {
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse("2").unwrap(),
            is_held: true,
            prefer_character_input: false,
        });
    }
    // Its repeats don't toggle it back and forth.
    assert_eq!(picks(&chat, cx), [vec!["o1".to_owned()]]);
}

#[gpui::test]
fn digits_answer_the_first_of_two_open_questions(cx: &mut TestAppContext) {
    let mut live = asking(&[(2, true)]);
    let mut second = live.state.open_requests[0].clone();
    second.id.provider = "ask-2".into();
    live.state.open_requests.push(second.clone());
    let (chat, cx) = asked(cx, live);
    cx.simulate_keystrokes("escape 1");
    assert_eq!(picks(&chat, cx), [vec!["o0".to_owned()]]);
    chat.read_with(cx, |chat, _| assert!(!chat.picks.contains_key(&second.id)));
}
