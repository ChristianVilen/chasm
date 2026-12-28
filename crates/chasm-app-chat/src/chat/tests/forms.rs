use super::*;

#[gpui::test]
fn a_form_is_answered_in_its_own_drafts_and_gives_the_follow_up_back(cx: &mut TestAppContext) {
    let (chat, mut cx) = form_over(cx, "half-written follow-up");
    let cx = &mut cx;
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
    cx.run_until_parked_with_frame();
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
fn a_form_submits_with_its_attachment_while_the_follow_up_imports(cx: &mut TestAppContext) {
    let (chat, mut cx) = form_over(cx, "follow-up");
    let cx = &mut cx;
    let (_home, paths) = store(cx);
    cx.simulate_input("first");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("second");
    chat.update(cx, |chat, _| {
        chat.own_mut(&ask_id(), 1).imports.begin(1);
    });
    cx.simulate_keystrokes("enter alt-enter");
    assert!(!answering(cx));
    assert_eq!(text(&chat, cx), "second");

    let file = attachments::import(&paths, attachments::Pending::Text("details".into())).unwrap();
    let path = chasm_core::attachments::path(&paths, file.blob().unwrap().as_str());
    chat.update(cx, |chat, cx| {
        let own = chat.own_mut(&ask_id(), 1);
        own.imports = Default::default();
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

#[gpui::test]
fn a_claude_follow_up_answers_its_question(cx: &mut TestAppContext) {
    follow_up_answers(cx, chasm_model::Harness::Claude);
}

#[gpui::test]
fn a_pi_follow_up_answers_its_text_dialog(cx: &mut TestAppContext) {
    follow_up_answers(cx, chasm_model::Harness::Pi);
}

/// A question that takes only its options, as Pi's selection does,
/// offers no own answer: a follow-up declines it and goes as a prompt.
#[gpui::test]
fn a_follow_up_declines_a_question_without_an_own_answer(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked_of(cx, chasm_model::Harness::Pi, asking(&[(2, false)]), "no");
    let cx = &mut cx;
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

/// `session(1)` of Claude's, its turn waiting on three questions, the last
/// taking several answers.
fn asking_three(draft: &str) -> chasm_protocol::LiveSnapshot {
    let mut live = asking(&[(2, false), (2, false), (2, true)]);
    live.state.turn = running_live().state.turn;
    live.draft.text = draft.into();
    live
}

fn answers(cx: &mut VisualTestContext) -> Vec<Vec<chasm_protocol::QuestionAnswer>> {
    (acted(cx).into_iter())
        .filter_map(|action| match action {
            chasm_protocol::Action::Answer { answers, .. } => Some(answers),
            _ => None,
        })
        .collect()
}

/// A message sent beside a card of several questions is a message: it goes
/// to chasmd at once and is no question's answer.
#[gpui::test]
fn a_message_beside_several_questions_is_sent_and_answers_none(cx: &mut TestAppContext) {
    let message = "> Compatibility: six months.\n\nNot sure about this";
    let (chat, mut cx) = asked_of(
        cx,
        chasm_model::Harness::Claude,
        asking_three(message),
        message,
    );
    let cx = &mut cx;
    cx.simulate_keystrokes("enter");
    let sends: Vec<_> = (acted(cx).into_iter())
        .filter_map(|action| match action {
            chasm_protocol::Action::Send { text, mode, .. } => Some((text, mode)),
            _ => None,
        })
        .collect();
    assert_eq!(
        sends,
        [(message.to_owned(), chasm_protocol::SendMode::Steer)]
    );
    assert_eq!(follow_up(cx), "");
    assert!(cx.debug_bounds("prompt-bubble").is_some());
    assert!(cx.debug_bounds("steer-clock").is_some(), "it waits");
    for qi in 0..3 {
        assert_eq!(own(&chat, qi, cx), "");
        chat.read_with(cx, |chat, _| assert!(!chat.answered(&ask_id(), qi)));
    }
    cx.simulate_keystrokes("escape 1 2 1");
    chat.update(cx, |chat, cx| {
        let questions = chat.can_pick(&ask_id(), cx).unwrap();
        chat.advance(&ask_id(), &questions, cx);
    });
    let sent = answers(cx);
    assert_eq!(sent.len(), 1);
    let labels: Vec<_> = sent[0].iter().map(|a| a.labels.join(",")).collect();
    assert_eq!(labels, ["o0", "o1", "o0"]);
    assert!(sent[0].iter().all(|a| a.text.is_none()));
}

/// chasmd's result for the latest action that `pick`s.
fn settle(
    cx: &mut VisualTestContext,
    pick: impl Fn(&chasm_protocol::Action) -> bool,
    result: chasm_protocol::ActResult,
) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let action_id = (hub.acted().iter().rev())
            .find(|(_, a)| pick(a))
            .expect("the action")
            .0;
        hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx);
    });
    cx.run_until_parked_with_frame();
}

fn done() -> chasm_protocol::ActResult {
    chasm_protocol::ActResult::Done {
        created: None,
        draft_rev: None,
    }
}

fn refused() -> chasm_protocol::ActResult {
    chasm_protocol::ActResult::Rejected {
        reason: chasm_protocol::Rejection::AlreadyResolved {},
    }
}

fn is_answer(a: &chasm_protocol::Action) -> bool {
    matches!(a, chasm_protocol::Action::Answer { .. })
}

fn is_deny(a: &chasm_protocol::Action) -> bool {
    matches!(a, chasm_protocol::Action::Deny { .. })
}

/// The texts put with the stashed drafts.
fn stashed(cx: &mut VisualTestContext) -> Vec<String> {
    (acted(cx).into_iter())
        .filter_map(|action| match action {
            chasm_protocol::Action::StashDraft { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// `session(1)`'s request closed, its draft in chasmd `draft`.
fn close_request(cx: &mut VisualTestContext, draft: &str, sub: u64) {
    serve_live(cx, vec![(1, live(1, draft))], sub);
}

/// The own answer an option was picked over comes back with "Something
/// else", in place of the pick.
#[gpui::test]
fn something_else_brings_back_the_answer_a_pick_replaced(cx: &mut TestAppContext) {
    for harness in [chasm_model::Harness::Claude, chasm_model::Harness::Codex] {
        let live = asking(&[(2, false), (2, false)]);
        let (chat, mut cx) = asked_of(cx, harness, live, "");
        let cx = &mut cx;
        cx.simulate_keystrokes("escape 3");
        cx.simulate_input("mine");
        cx.simulate_keystrokes("escape 1");
        assert_eq!(picks(&chat, cx)[0], ["o0"]);
        assert_eq!(own(&chat, 0, cx), "");
        chat.update_in(cx, |chat, window, cx| {
            chat.write_own(&ask_id(), 0, window, cx)
        });
        cx.run_until_parked_with_frame();
        assert_eq!(text(&chat, cx), "mine");
        assert!(picks(&chat, cx)[0].is_empty());
        assert!(stashed(cx).is_empty());
    }
}

/// An option picked over the own answer of a lone question answers alone,
/// from a click as from a key; the text is stashed once chasmd took it.
#[gpui::test]
fn a_pick_that_answers_stashes_the_answer_it_replaced(cx: &mut TestAppContext) {
    for click in [true, false] {
        let (chat, mut cx) = asked_of(cx, chasm_model::Harness::Claude, asking(&[(2, false)]), "");
        let cx = &mut cx;
        cx.simulate_keystrokes("escape 3");
        cx.simulate_input("mine");
        if click {
            chat.update(cx, |chat, cx| {
                let questions = chat.can_pick(&ask_id(), cx).unwrap();
                chat.pick(&ask_id(), &questions, 0, "o0".into(), false, cx);
            });
        } else {
            cx.simulate_keystrokes("escape 1");
            cx.advance_clock(KEY_PICK_TIME);
            cx.run_until_parked_with_frame();
        }
        let sent = answers(cx);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0][0].labels, ["o0"]);
        assert_eq!(sent[0][0].text, None);
        // The request can close before the result comes.
        close_request(cx, "", 1);
        assert!(stashed(cx).is_empty());
        settle(cx, is_answer, done());
        assert_eq!(stashed(cx), ["mine"]);
        assert_eq!(follow_up(cx), "");
    }
}

/// A question that closes as its answer is typed leaves the text in the
/// composer, or with the stashed drafts over a follow-up.
#[gpui::test]
fn text_typed_for_a_question_that_closes_is_kept(cx: &mut TestAppContext) {
    for draft in ["", "follow-up"] {
        let live = asking(&[(2, false), (2, false)]);
        let (chat, mut cx) = asked_of(cx, chasm_model::Harness::Claude, live, draft);
        let cx = &mut cx;
        cx.simulate_keystrokes("escape 3");
        cx.simulate_input("mine");
        close_request(cx, draft, 1);
        if draft.is_empty() {
            assert_eq!(text(&chat, cx), "mine");
            assert_eq!(follow_up(cx), "mine");
            assert!(stashed(cx).is_empty());
        } else {
            assert_eq!(text(&chat, cx), draft);
            assert_eq!(stashed(cx), ["mine"]);
        }
    }
}

/// An answer chasmd took goes nowhere else; one it refused, as another
/// client answered first, is given back.
#[gpui::test]
fn a_refused_answer_is_given_back(cx: &mut TestAppContext) {
    for (result, left) in [(done(), ""), (refused(), "mine")] {
        let live = asking(&[(2, false)]);
        let (chat, mut cx) = asked_of(cx, chasm_model::Harness::Claude, live, "mine");
        let cx = &mut cx;
        cx.simulate_keystrokes("enter");
        assert_eq!(answers(cx)[0][0].text.as_deref(), Some("mine"));
        close_request(cx, "", 1);
        assert_eq!(text(&chat, cx), "");
        settle(cx, is_answer, result);
        assert_eq!(text(&chat, cx), left);
        assert_eq!(follow_up(cx), left);
        assert!(stashed(cx).is_empty());
    }
}

/// Text that denied an approval as its feedback is given back if chasmd
/// refuses the denial.
#[gpui::test]
fn a_refused_denial_gives_its_feedback_back(cx: &mut TestAppContext) {
    for (result, left) in [(done(), ""), (refused(), "use cargo clean")] {
        let mut asking = live(1, "");
        asking.state.open_requests = vec![approval("ask-1", "rm -rf build")];
        let harness = chasm_model::Harness::Claude;
        let (chat, mut cx) = asked_of(cx, harness, asking, "use cargo clean");
        let cx = &mut cx;
        cx.simulate_keystrokes("enter");
        assert_eq!(follow_up(cx), "");
        settle(cx, is_deny, result);
        assert_eq!(text(&chat, cx), left);
        close_request(cx, left, 1);
        assert_eq!(text(&chat, cx), left);
        assert!(stashed(cx).is_empty());
    }
}

/// Feedback being typed in an approval's card stays when the approval is
/// answered elsewhere.
#[gpui::test]
fn feedback_typed_for_an_approval_that_closes_is_kept(cx: &mut TestAppContext) {
    let mut asking = live(1, "");
    asking.state.open_requests = vec![approval("ask-1", "rm -rf build")];
    let (chat, mut cx) = asked_of(cx, chasm_model::Harness::Claude, asking, "");
    let cx = &mut cx;
    chat.update_in(cx, |chat, window, cx| {
        chat.open_feedback(&ask_id(), window, cx)
    });
    cx.run_until_parked_with_frame();
    cx.simulate_input("use cargo clean");
    close_request(cx, "", 1);
    assert_eq!(text(&chat, cx), "use cargo clean");
}

/// Offline, a follow-up to a question stays in the composer.
#[gpui::test]
fn a_follow_up_stays_while_nothing_can_be_sent(cx: &mut TestAppContext) {
    let live = asking(&[(2, false)]);
    let (chat, mut cx) = asked_of(cx, chasm_model::Harness::Claude, live, "mine");
    let cx = &mut cx;
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        hub.apply_events(
            vec![chasm_client::Event::State(
                chasm_client::ConnState::Disconnected,
            )],
            cx,
        )
    });
    cx.run_until_parked_with_frame();
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&chat, cx), "mine");
    assert_eq!(follow_up(cx), "mine");
    assert_eq!(own(&chat, 0, cx), "");
}

/// A chat closed with a half-written answer, as by switching sessions,
/// leaves it for the session's next chat.
#[gpui::test]
fn a_closed_chat_leaves_its_answers_for_the_next(cx: &mut TestAppContext) {
    let live = asking(&[(2, false), (2, false)]);
    let (chat, mut cx) = asked_of(cx, chasm_model::Harness::Claude, live, "");
    let cx = &mut cx;
    #[derive(Default)]
    struct Left(Vec<(SessionId, KeptAnswers)>);
    impl gpui::Global for Left {}
    cx.update(|_, cx| {
        cx.set_global(AnswerStore {
            take: |session, cx| {
                let left = &mut cx.default_global::<Left>().0;
                let at = left.iter().position(|(s, _)| *s == session)?;
                Some(left.remove(at).1)
            },
            leave: |session, answers, cx| {
                cx.default_global::<Left>().0.push((session, answers));
            },
        });
    });
    cx.simulate_keystrokes("escape 1 3");
    cx.simulate_input("mine");
    let kept = chat.read_with(cx, |chat, cx| chat.kept_answers(cx));
    chat.update(cx, |chat, cx| chat.leave_answers(cx));
    let next =
        cx.update(|window, cx| cx.new(|cx| ChatView::new(session(1), Mode::Active, window, cx)));
    assert!(kept.is_some());
    assert_eq!(next.read_with(cx, |chat, cx| chat.kept_answers(cx)), kept);
    assert_eq!(own(&next, 1, cx), "mine");
    assert_eq!(picks(&next, cx)[0], ["o0"]);
}
