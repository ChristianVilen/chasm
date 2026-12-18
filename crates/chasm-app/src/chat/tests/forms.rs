use super::*;

#[gpui::test]
fn a_form_is_answered_in_its_own_drafts_and_gives_the_follow_up_back(cx: &mut TestAppContext) {
    let (chat, cx) = form_over(cx, "half-written follow-up");
    // The follow-up is set aside, not taken as the answer.
    assert_eq!(text(&chat, cx), "");
    // Enter on an empty answer does nothing.
    cx.simulate_keystrokes("enter");
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.answering, Some((ask_id(), 0)))
    });
    cx.simulate_input("mine");
    // ⇧↵ is a new line: it neither sends nor moves the form on.
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("two");
    assert_eq!(own(&chat, 0, cx), "mine\ntwo");
    assert_eq!(follow_up(cx), "half-written follow-up");
    assert_eq!(sent(cx), 0);
    // ↵ answers: on to the next question, with its own draft.
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&chat, cx), "");
    cx.simulate_input("other");
    assert_eq!(own(&chat, 1, cx), "other");
    // Back on the first, its draft shows again.
    chat.update(cx, |chat, cx| {
        chat.forms.get_mut(&ask_id()).unwrap().open = Some(0);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(text(&chat, cx), "mine\ntwo");
    // Picking an option of a single-choice question clears its own
    // answer; typing again clears the pick.
    cx.simulate_keystrokes("escape 1");
    assert_eq!(picks(&chat, cx)[0], ["o0"]);
    assert_eq!(own(&chat, 0, cx), "");
    assert!(!answering(cx));
    // The form closes: the follow-up is back, caret and all.
    serve_live(cx, vec![(1, live(1, "half-written follow-up"))], 2);
    assert_eq!(text(&chat, cx), "half-written follow-up");
    chat.read_with(cx, |chat, cx| {
        assert_eq!(chat.editor.read(cx).selected_range(), 4..4);
        assert!(chat.answering.is_none());
        assert_eq!(chat.restored, 1);
    });
    assert_eq!(sent(cx), 0);
}

#[gpui::test]
fn answer_does_nothing_until_the_question_has_an_answer(cx: &mut TestAppContext) {
    let (chat, cx) = form_over(cx, "follow-up");
    cx.simulate_keystrokes("enter");
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.answering, Some((ask_id(), 0)));
    });
    // Typed text replaces the question's pick.
    cx.simulate_keystrokes("escape 2");
    chat.update_in(cx, |chat, window, cx| {
        let focus = chat.editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    assert_eq!(picks(&chat, cx)[0], ["o1"]);
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.answering, Some((ask_id(), 1)));
        assert_eq!(chat.forms[&ask_id()].open, Some(1));
    });
    // The second question takes several: text joins the picks, and
    // the last answer submits the form.
    cx.simulate_input("also this");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(answering(cx));
    assert_eq!(follow_up(cx), "follow-up");
}

#[gpui::test]
fn an_answer_waits_on_the_files_it_attaches(cx: &mut TestAppContext) {
    let (chat, cx) = form_over(cx, "follow-up");
    cx.simulate_input("see this");
    chat.update(cx, |chat, _| chat.own_mut(&ask_id(), 0).importing = 1);
    for key in ["enter", "alt-enter", "escape enter"] {
        cx.simulate_keystrokes(key);
        chat.read_with(cx, |chat, _| {
            assert!(!chat.answered(&ask_id(), 0));
            assert_eq!(chat.answering, Some((ask_id(), 0)), "{key}");
        });
        assert!(!answering(cx));
        assert_eq!(sent(cx), 0);
        assert_eq!(text(&chat, cx), "see this");
        assert_eq!(own(&chat, 0, cx), "see this");
        assert_eq!(follow_up(cx), "follow-up");
    }
    chat.update(cx, |chat, _| chat.own_mut(&ask_id(), 0).importing = 0);
    cx.simulate_keystrokes("enter");
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.answering, Some((ask_id(), 1)))
    });
}

#[gpui::test]
fn backspace_removes_a_chip_of_the_own_answer(cx: &mut TestAppContext) {
    let (chat, cx) = form_over(cx, "follow-up");
    let (_home, paths) = store(cx);
    let file = attachments::import(&paths, attachments::Pending::Text("details".into())).unwrap();
    chat.update(cx, |chat, cx| {
        chat.own_mut(&ask_id(), 0).attachments.push(file);
        cx.notify();
    });
    let own_chips = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| chat.forms[&ask_id()].own[0].attachments.len())
    };
    cx.simulate_keystrokes("backspace");
    assert_eq!(picked(&chat, cx), Some(0));
    cx.simulate_keystrokes("backspace");
    assert_eq!(own_chips(cx), 0);
    assert_eq!(picked(&chat, cx), None);
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.answering, Some((ask_id(), 0)))
    });
}

#[gpui::test]
fn a_form_submits_with_its_attachment_while_the_follow_up_imports(cx: &mut TestAppContext) {
    let (chat, cx) = form_over(cx, "follow-up");
    let (_home, paths) = store(cx);
    cx.simulate_input("first");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("second");
    chat.update(cx, |chat, _| chat.own_mut(&ask_id(), 1).importing = 1);
    cx.simulate_keystrokes("enter alt-enter");
    assert!(!answering(cx));
    assert_eq!(text(&chat, cx), "second");

    let file = attachments::import(&paths, attachments::Pending::Text("details".into())).unwrap();
    let path = chasm_core::attachments::path(&paths, file.blob().unwrap().as_str());
    chat.update(cx, |chat, cx| {
        let own = chat.own_mut(&ask_id(), 1);
        own.importing = 0;
        own.attachments.push(file);
        chat.actions.update(cx, |a, _| a.hold_import(chat.session));
    });
    cx.simulate_keystrokes("alt-enter");
    cx.update(|_, cx| {
        let hub = SyncHub::global(cx);
        let answers: Vec<_> = hub
            .read(cx)
            .acted()
            .iter()
            .filter_map(|(_, action)| match action {
                chasm_protocol::Action::Answer { answers, .. } => Some(answers),
                _ => None,
            })
            .collect();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0][0].text.as_deref(), Some("first"));
        assert_eq!(
            answers[0][1].text,
            Some(format!("second\n{}", path.display()))
        );
    });
    assert_eq!(sent(cx), 0);
    assert_eq!(follow_up(cx), "follow-up");
}

/// A card's question takes the user's own words too: the number after
/// its options has the composer write them, the follow-up set aside,
/// and ↵ sends them as the answer.
#[gpui::test]
fn a_card_question_is_answered_in_the_users_own_words(cx: &mut TestAppContext) {
    let mut asking = asking(&[(2, false)]);
    asking.draft.text = "follow-up".into();
    let (chat, cx) = asked(cx, asking);
    assert_eq!(text(&chat, cx), "follow-up");
    chat.read_with(cx, |chat, _| assert!(chat.answering.is_none()));
    cx.simulate_keystrokes("escape 3");
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.answering, Some((ask_id(), 0)))
    });
    assert_eq!(text(&chat, cx), "");
    cx.simulate_input("Redis");
    assert_eq!(follow_up(cx), "follow-up");
    cx.simulate_keystrokes("enter");
    assert!(answering(cx));
    cx.update(|_, cx| {
        let hub = SyncHub::global(cx);
        let answers: Vec<_> = (hub.read(cx).acted().iter())
            .filter_map(|(_, action)| match action {
                chasm_protocol::Action::Answer { answers, .. } => Some(answers),
                _ => None,
            })
            .collect();
        assert_eq!(answers.len(), 1);
        assert!(answers[0][0].labels.is_empty());
        assert_eq!(answers[0][0].text.as_deref(), Some("Redis"));
    });
    assert_eq!(sent(cx), 0);
    assert_eq!(follow_up(cx), "follow-up");
}

#[gpui::test]
fn an_agy_follow_up_answers_its_question(cx: &mut TestAppContext) {
    follow_up_answers(cx, chasm_model::Harness::Agy);
}

#[gpui::test]
fn a_claude_follow_up_answers_its_question(cx: &mut TestAppContext) {
    follow_up_answers(cx, chasm_model::Harness::Claude);
}

#[gpui::test]
fn a_codex_follow_up_answers_its_question(cx: &mut TestAppContext) {
    follow_up_answers(cx, chasm_model::Harness::Codex);
}

#[gpui::test]
fn a_pi_follow_up_answers_its_text_dialog(cx: &mut TestAppContext) {
    follow_up_answers(cx, chasm_model::Harness::Pi);
}

/// A question that takes only its options, as Pi's selection does,
/// offers no own answer: a follow-up declines it and goes as a prompt.
#[gpui::test]
fn a_follow_up_declines_a_question_without_an_own_answer(cx: &mut TestAppContext) {
    let (chat, cx) = asked_of(cx, chasm_model::Harness::Pi, asking(&[(2, false)]), "no");
    cx.simulate_keystrokes("escape 3");
    assert!(!answering(cx), "the number after the options is no row");
    chat.update_in(cx, |chat, window, cx| {
        let focus = chat.editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("enter");
    let actions = acted(cx);
    assert!(
        (actions.iter()).any(|a| matches!(a, chasm_protocol::Action::Deny { message: None, .. })),
        "{actions:?}"
    );
    assert!(!(actions.iter()).any(|a| matches!(a, chasm_protocol::Action::Answer { .. })));
    assert_eq!(sent(cx), 1);
}

#[gpui::test]
fn a_claude_follow_up_denies_an_approval_with_feedback(cx: &mut TestAppContext) {
    follow_up_denies(cx, chasm_model::Harness::Claude);
}

#[gpui::test]
fn an_agy_follow_up_denies_an_approval_then_goes(cx: &mut TestAppContext) {
    follow_up_denies(cx, chasm_model::Harness::Agy);
}

#[gpui::test]
fn a_codex_follow_up_denies_an_approval_then_goes(cx: &mut TestAppContext) {
    follow_up_denies(cx, chasm_model::Harness::Codex);
}

/// Picking an option instead gives the follow-up back.
#[gpui::test]
fn a_pick_over_an_own_answer_gives_the_follow_up_back(cx: &mut TestAppContext) {
    let mut asking = asking(&[(2, false), (2, false)]);
    asking.draft.text = "follow-up".into();
    let (chat, cx) = asked(cx, asking);
    cx.simulate_keystrokes("escape 3");
    cx.simulate_input("mine");
    assert_eq!(own(&chat, 0, cx), "mine");
    cx.simulate_keystrokes("escape 1");
    assert_eq!(picks(&chat, cx)[0], ["o0"]);
    assert_eq!(own(&chat, 0, cx), "");
    assert_eq!(text(&chat, cx), "follow-up");
    chat.read_with(cx, |chat, _| assert!(chat.answering.is_none()));
}

#[gpui::test]
fn up_in_an_answer_recalls_no_prompt(cx: &mut TestAppContext) {
    let (chat, cx) = form_over(cx, "follow-up");
    cx.simulate_input("answer");
    cx.simulate_keystrokes("up");
    assert_eq!(text(&chat, cx), "answer");
    chat.read_with(cx, |chat, _| assert!(chat.recall.asked.is_none()));
    assert_eq!(follow_up(cx), "follow-up");
}
