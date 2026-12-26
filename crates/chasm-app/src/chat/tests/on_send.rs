//! What sending the follow-up does to the request the agent waits on, and
//! that the composer says it.

use chasm_model::{Harness, OpenRequest, Request};
use chasm_protocol::Action;

use super::*;

const DENY: &str = "Deny and say what to do instead";
const FOLLOW_UP: &str = "Write a follow-up";

/// `session(1)`'s turn running with `requests` open.
fn waiting(requests: Vec<OpenRequest>) -> chasm_protocol::LiveSnapshot {
    let mut live = running_live();
    live.state.open_requests = requests;
    live
}

fn rm() -> OpenRequest {
    approval("perm-1", "rm -rf build")
}

/// `harness`'s chat, its turn running and nothing asked yet.
fn working(
    cx: &mut TestAppContext,
    harness: Harness,
) -> (Entity<ChatView>, &mut VisualTestContext) {
    asked_of(cx, harness, waiting(Vec::new()), "")
}

fn shows(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    find::tests::frames(cx);
    cx.debug_bounds(selector).is_some()
}

/// What was sent, in order: an answer, a denial with its reason, a prompt.
fn went(cx: &mut VisualTestContext) -> Vec<String> {
    (acted(cx).into_iter())
        .filter_map(|action| match action {
            Action::Answer { answers, .. } => {
                Some(format!("answer {}", answers[0].text.clone().unwrap()))
            }
            Action::Deny {
                request, message, ..
            } => Some(format!(
                "deny {} {}",
                request.provider,
                message.unwrap_or_default()
            )),
            Action::Send { text, mode, .. } => Some(format!("{mode:?} {text}")),
            _ => None,
        })
        .collect()
}

fn click_send(label: &'static str, cx: &mut VisualTestContext) {
    find::tests::frames(cx);
    let at = cx.debug_bounds(label).expect("the button").center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
}

/// An approval that arrives as a follow-up is written, however long
/// before Enter, stays open; the follow-up goes as it would have.
#[gpui::test]
#[ignore = "flaky"]
fn an_approval_arriving_mid_draft_stays_open(cx: &mut TestAppContext) {
    for harness in [Harness::Claude, Harness::Codex, Harness::Agy] {
        for long_ago in [false, true] {
            for by_key in ["enter", "alt-enter", "click"] {
                let (_, cx) = working(cx, harness);
                cx.simulate_input("also fix the docs");
                serve_live(cx, vec![(1, waiting(vec![rm()]))], 1);
                if long_ago {
                    read_request(cx);
                    assert!(shows("Steer", cx) && !shows("Deny", cx));
                    assert!(shows("approval-buttons-perm-1", cx));
                    // Going on with it doesn't make it an answer.
                    cx.simulate_input("!");
                }
                let bang = if long_ago { "!" } else { "" };
                let mode = match by_key {
                    "alt-enter" => "Queue",
                    _ => "Steer",
                };
                match by_key {
                    "click" => click_send("Steer", cx),
                    key => cx.simulate_keystrokes(key),
                }
                let case = format!("{harness:?}, {by_key}, long ago: {long_ago}");
                assert_eq!(
                    went(cx),
                    [format!("{mode} also fix the docs{bang}")],
                    "{case}"
                );
                assert_eq!(follow_up(cx), "", "{case}");
            }
        }
    }
}

/// One open before the first key is denied, and the composer says so
/// first: by its text while empty, then by its button.
#[gpui::test]
fn an_approval_read_first_is_denied_as_the_composer_says(cx: &mut TestAppContext) {
    for by_key in ["enter", "alt-enter", "click"] {
        for harness in [Harness::Claude, Harness::Codex] {
            let (_, cx) = working(cx, harness);
            assert!(shows(FOLLOW_UP, cx));
            serve_live(cx, vec![(1, waiting(vec![rm()]))], 1);
            // Just come, it isn't read yet.
            assert!(shows(FOLLOW_UP, cx) && !shows(DENY, cx));
            read_request(cx);
            assert!(shows(DENY, cx) && !shows(FOLLOW_UP, cx));
            cx.simulate_input("use clean");
            assert!(shows("Deny", cx) && !shows("Steer", cx));
            match by_key {
                "click" => click_send("Deny", cx),
                key => cx.simulate_keystrokes(key),
            }
            let mode = if by_key == "alt-enter" {
                "Queue"
            } else {
                "Steer"
            };
            match harness {
                Harness::Claude => assert_eq!(went(cx), ["deny perm-1 use clean"]),
                _ => assert_eq!(
                    went(cx),
                    ["deny perm-1 ".to_owned(), format!("{mode} use clean")]
                ),
            }
            // Denied, it is no longer what a follow-up is for.
            assert!(shows(FOLLOW_UP, cx) && !shows(DENY, cx));
        }
    }
}

/// A key pressed as the card appears was on its way before it.
#[gpui::test]
fn a_draft_begun_as_the_request_appears_is_not_its_answer(cx: &mut TestAppContext) {
    let (_, cx) = working(cx, Harness::Claude);
    serve_live(cx, vec![(1, waiting(vec![rm()]))], 1);
    find::tests::frames(cx);
    cx.executor().advance_clock(SETTLE / 2);
    cx.simulate_input("go on");
    read_request(cx);
    assert!(shows("Steer", cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(went(cx), ["Steer go on"]);
    // The next message answers it.
    assert!(shows(DENY, cx));
    cx.simulate_input("no");
    cx.simulate_keystrokes("enter");
    assert_eq!(went(cx)[1..], ["deny perm-1 no"]);
}

/// Emptied, the composer says a new text denies, and it does.
#[gpui::test]
fn an_emptied_and_retyped_draft_answers(cx: &mut TestAppContext) {
    let (_, cx) = working(cx, Harness::Claude);
    cx.simulate_input("ab");
    serve_live(cx, vec![(1, waiting(vec![rm()]))], 1);
    read_request(cx);
    cx.simulate_keystrokes("backspace");
    assert!(shows("Steer", cx));
    cx.simulate_keystrokes("backspace");
    assert!(shows(DENY, cx));
    cx.simulate_input("no");
    assert!(shows("Deny", cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(went(cx), ["deny perm-1 no"]);
}

/// Text written to deny one request doesn't deny the one that takes its
/// place, nor one that was open behind it.
#[gpui::test]
fn a_request_that_takes_another_s_place_is_not_denied(cx: &mut TestAppContext) {
    let next = approval("perm-2", "make");
    for first in [vec![rm()], vec![rm(), next.clone()]] {
        let (_, cx) = asked_of(cx, Harness::Claude, waiting(first), "");
        cx.simulate_input("use clean");
        assert!(shows("Deny", cx));
        serve_live(cx, vec![(1, waiting(vec![next.clone()]))], 1);
        read_request(cx);
        assert!(shows("Steer", cx) && !shows("Deny", cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(went(cx), ["Steer use clean"]);
    }
}

/// One written for an approval still denies it after a question came,
/// which takes the next.
#[gpui::test]
fn a_draft_keeps_its_request_when_a_question_comes(cx: &mut TestAppContext) {
    let (_, cx) = asked_of(cx, Harness::Claude, waiting(vec![rm()]), "use clean");
    let mut both = waiting(vec![rm()]);
    both.state
        .open_requests
        .extend(asking(&[(2, false)]).state.open_requests);
    serve_live(cx, vec![(1, both)], 1);
    read_request(cx);
    assert!(shows("Deny", cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(went(cx), ["deny perm-1 use clean"]);
    assert!(shows("Type your own answer", cx));
}

/// A draft that came from chasmd, as after a restart or from another
/// window, or back from a refused send, wasn't begun here for anything.
#[gpui::test]
fn a_restored_draft_answers_nothing(cx: &mut TestAppContext) {
    let mut restored = waiting(vec![rm()]);
    restored.draft.text = "from before".into();
    let (chat, cx) = asked(cx, restored);
    chat.update(cx, |chat, _| {
        chat.facts = Some(facts(Harness::Claude, String::new()))
    });
    read_request(cx);
    assert!(shows("Steer", cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(went(cx), ["Steer from before"]);
    refuse_send(cx);
    read_request(cx);
    assert_eq!(text(&chat, cx), "from before");
    assert!(shows("Steer", cx) && !shows("Deny", cx));
}

/// chasmd refuses the last send.
fn refuse_send(cx: &mut VisualTestContext) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let action_id = (hub.acted().iter().rev())
            .find(|(_, a)| matches!(a, Action::Send { .. }))
            .expect("a send")
            .0;
        let result = chasm_protocol::ActResult::Rejected {
            reason: chasm_protocol::Rejection::AlreadyResolved {},
        };
        hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx);
    });
    cx.run_until_parked();
}

/// chasmd has saved the draft, whose save a send waits for.
fn draft_saved(cx: &mut VisualTestContext) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let saves = (hub.acted().iter())
            .filter(|(_, a)| matches!(a, Action::SetDraft { .. }))
            .map(|(id, _)| chasm_client::Event::Ack {
                action_id: *id,
                result: chasm_protocol::ActResult::Done {
                    created: None,
                    draft_rev: Some(chasm_protocol::DraftRev(9)),
                },
            })
            .collect();
        hub.apply_events(saves, cx);
    });
    cx.run_until_parked();
}

/// Attachments begin a draft too, from when they are pasted, not from
/// when they are read. Claude's denial takes no files, so they go after.
#[gpui::test]
fn attachments_alone_begin_a_draft(cx: &mut TestAppContext) {
    let image = |cx: &mut VisualTestContext| {
        let (home, paths) = store(cx);
        let file = attachments::Pending::Text("details".into());
        (home, attachments::import(&paths, file).unwrap())
    };
    for before in [false, true] {
        let (chat, cx) = working(cx, Harness::Claude);
        let (_home, file) = image(cx);
        let ask = |cx: &mut VisualTestContext| {
            serve_live(cx, vec![(1, waiting(vec![rm()]))], 1);
            read_request(cx);
        };
        if !before {
            ask(cx);
        }
        cx.update(|_, cx| {
            let reading = cx.background_executor().timer(SETTLE * 4);
            let task = cx.spawn(async move |_| {
                reading.await;
                vec![Ok(file)]
            });
            Actions::global(cx).update(cx, |a, cx| a.queue_import(session(1), None, task, cx));
        });
        if before {
            ask(cx);
        }
        cx.executor().advance_clock(SETTLE * 4);
        cx.run_until_parked();
        let on_send = chat.read_with(cx, |chat, cx| chat.on_send(cx));
        assert_eq!(on_send.is_some(), !before);
        assert!(shows(if before { "Steer" } else { "Deny" }, cx));
        draft_saved(cx);
        cx.simulate_keystrokes("enter");
        match before {
            true => assert_eq!(went(cx), ["Steer "]),
            false => assert_eq!(went(cx), ["deny perm-1 ", "Steer "]),
        }
    }
}

/// A prompt recalled before the request came isn't its answer, sent as it
/// is or edited; one recalled after is.
#[gpui::test]
fn a_recalled_prompt_answers_what_was_read_when_it_was_recalled(cx: &mut TestAppContext) {
    for before in [true, false] {
        for edit in ["", "!"] {
            let (chat, cx) = working(cx, Harness::Claude);
            let ask = |cx: &mut VisualTestContext| {
                serve_live(cx, vec![(1, waiting(vec![rm()]))], 1);
                read_request(cx);
            };
            if !before {
                ask(cx);
            }
            cx.simulate_keystrokes("up");
            list_prompts(&chat, &["earlier"], cx);
            assert_eq!(text(&chat, cx), "earlier");
            if before {
                ask(cx);
            }
            cx.simulate_keystrokes("end");
            cx.simulate_input(edit);
            assert!(shows(if before { "Steer" } else { "Deny" }, cx));
            cx.simulate_keystrokes("enter");
            let sent = match before {
                true => format!("Steer earlier{edit}"),
                false => format!("deny perm-1 earlier{edit}"),
            };
            assert_eq!(went(cx), [sent]);
        }
    }
}

/// A lone question that comes mid-draft waits; the next message is its
/// answer.
#[gpui::test]
fn a_question_arriving_mid_draft_stays_open(cx: &mut TestAppContext) {
    let question = || waiting(asking(&[(2, false)]).state.open_requests);
    let (_, cx) = working(cx, Harness::Claude);
    cx.simulate_input("go on");
    serve_live(cx, vec![(1, question())], 1);
    read_request(cx);
    assert!(shows("Steer", cx) && !shows("Answer", cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(went(cx), ["Steer go on"]);
    assert!(shows("Type your own answer", cx));
    cx.simulate_input("Redis");
    assert!(shows("Answer", cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(went(cx)[1..], ["answer Redis"]);
}

/// A form doesn't take the composer from a follow-up being written, so
/// the rest of it and its Enter aren't an answer. It does once that is
/// sent, or at once when the user opens a question.
#[gpui::test]
fn a_form_arriving_mid_draft_waits_for_the_composer(cx: &mut TestAppContext) {
    let form = || waiting(asking(&[(2, false), (2, true)]).state.open_requests);
    let (chat, cx) = working(cx, Harness::Codex);
    cx.simulate_input("go ");
    serve_live(cx, vec![(1, form())], 1);
    read_request(cx);
    cx.simulate_input("on");
    assert_eq!(text(&chat, cx), "go on");
    assert_eq!(own(&chat, 0, cx), "");
    assert!(shows("Steer", cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(went(cx), ["Steer go on"]);
    find::tests::frames(cx);
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.answering, Some((ask_id(), 0)))
    });

    let (chat, cx) = working(cx, Harness::Codex);
    cx.simulate_input("go on");
    serve_live(cx, vec![(1, form())], 1);
    read_request(cx);
    // A pick takes the form up: the next question gets the composer.
    cx.simulate_keystrokes("escape 1");
    find::tests::frames(cx);
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.answering, Some((ask_id(), 1)))
    });
    assert_eq!(follow_up(cx), "go on");
}

/// A key pressed as a form takes the composer was on its way to the
/// follow-up, which gets it and the rest.
#[gpui::test]
fn a_draft_begun_as_a_form_appears_is_a_follow_up(cx: &mut TestAppContext) {
    let form = || waiting(asking(&[(2, true)]).state.open_requests);
    for late in [false, true] {
        let (chat, cx) = working(cx, Harness::Codex);
        serve_live(cx, vec![(1, form())], 1);
        find::tests::frames(cx);
        // The composer takes the form up with its card, in one step.
        assert!(chat.read_with(cx, |chat, _| chat.answering.is_some()));
        if late {
            read_request(cx);
        }
        cx.simulate_input("go on");
        find::tests::frames(cx);
        let (typed, answer) = if late { ("", "go on") } else { ("go on", "") };
        assert_eq!(follow_up(cx), typed);
        assert_eq!(own(&chat, 0, cx), answer);
        cx.simulate_keystrokes("enter");
        let sent = if late { "answer go on" } else { "Steer go on" };
        assert_eq!(went(cx), [sent]);
    }
}

/// So does a file pasted as the form appears.
#[gpui::test]
fn a_file_pasted_as_a_form_appears_is_the_follow_up_s(cx: &mut TestAppContext) {
    let (chat, cx) = working(cx, Harness::Codex);
    let _store = store(cx);
    let form = waiting(asking(&[(2, true)]).state.open_requests);
    serve_live(cx, vec![(1, form)], 1);
    find::tests::frames(cx);
    assert!(chat.read_with(cx, |chat, _| chat.answering.is_some()));
    let file = attachments::Pending::Text("details".into());
    chat.update_in(cx, |chat, window, cx| {
        chat.take_in(vec![attachments::Intake::Files(vec![file])], window, cx);
        assert!(chat.answering.is_none());
        assert!(chat.actions.read(cx).importing(chat.session));
    });
}

/// Output added from a terminal answers no request by itself. It begins a
/// draft as a paste does, for the request read by then alone.
#[gpui::test]
fn output_from_a_terminal_begins_a_draft_as_a_paste_does(cx: &mut TestAppContext) {
    for before in [false, true] {
        let (chat, cx) = working(cx, Harness::Claude);
        let _store = store(cx);
        let ask = |cx: &mut VisualTestContext| {
            serve_live(cx, vec![(1, waiting(vec![rm()]))], 1);
            read_request(cx);
        };
        if !before {
            ask(cx);
        }
        add_output(&chat, cx);
        if before {
            ask(cx);
        }
        assert_eq!(chips(&chat, cx).len(), 1);
        assert_eq!(went(cx), [""; 0]);
        assert!(shows("approval-buttons-perm-1", cx));
        assert!(shows(if before { "Steer" } else { "Deny" }, cx));
        draft_saved(cx);
        cx.simulate_keystrokes("enter");
        match before {
            true => assert_eq!(went(cx), ["Steer "]),
            false => assert_eq!(went(cx), ["deny perm-1 ", "Steer "]),
        }
    }
}

/// Output added while the composer writes a question's own answer joins
/// that answer, which stays unsent; one added as the form appears goes to
/// the follow-up.
#[gpui::test]
fn output_from_a_terminal_joins_the_answer_being_written(cx: &mut TestAppContext) {
    let (chat, cx) = form_over(cx, "follow-up");
    let _store = store(cx);
    read_request(cx);
    add_output(&chat, cx);
    let own = chat.read_with(cx, |chat, _| {
        chat.forms[&ask_id()].own[0].attachments.clone()
    });
    assert_eq!(own.len(), 1);
    assert!(own[0].terminal().is_some());
    assert_eq!(went(cx), [""; 0]);

    let (chat, cx) = working(cx, Harness::Codex);
    let _store = store(cx);
    let form = waiting(asking(&[(2, true)]).state.open_requests);
    serve_live(cx, vec![(1, form)], 1);
    find::tests::frames(cx);
    add_output(&chat, cx);
    assert!(chat.read_with(cx, |chat, _| chat.answering.is_none()));
    assert_eq!(chips(&chat, cx).len(), 1);
}

fn add_output(chat: &Entity<ChatView>, cx: &mut VisualTestContext) {
    let output = attachments::SelectedText {
        text: "error: no".into(),
        from: chasm_model::TerminalSource::new("just dev", "/repo"),
    };
    let taken = chat.update(cx, |chat, cx| chat.take_terminal_texts(&[output], cx));
    assert!(matches!(taken, Ok(true)));
    cx.run_until_parked();
}

/// Several questions at once take no follow-up, on Claude's card either.
#[gpui::test]
fn a_message_beside_several_questions_is_said_to_be_one(cx: &mut TestAppContext) {
    let several = waiting(asking(&[(2, false), (2, false)]).state.open_requests);
    let (_, cx) = asked_of(cx, Harness::Claude, several, "");
    assert!(shows(FOLLOW_UP, cx));
    cx.simulate_input("by the way");
    assert!(shows("Steer", cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(went(cx), ["Steer by the way"]);
}

/// A plan is kept in planning, as its card's button says; a subagent in
/// the background asks beside the agent, which takes the message.
#[gpui::test]
fn plans_and_subagents_say_what_a_send_does(cx: &mut TestAppContext) {
    let mut plan = approval("plan-1", "");
    if let Request::Approval { tool, .. } = &mut plan.req {
        *tool = "ExitPlanMode".into();
    }
    let (_, cx) = asked_of(cx, Harness::Claude, waiting(vec![plan]), "");
    assert!(shows("Say what to change in the plan", cx));
    cx.simulate_input("smaller");
    assert!(shows("Keep planning", cx));

    for backgrounded in [false, true] {
        let task = chasm_model::TaskId("a1".into());
        let mut ask = rm();
        if let Request::Approval { subagent, .. } = &mut ask.req {
            *subagent = Some(task.clone());
        }
        let mut live = waiting(vec![ask]);
        live.state.tasks = vec![chasm_model::TaskState {
            backgrounded,
            ..chasm_model::TaskState::started(task, chasm_model::TaskKind::Subagent, "explore")
        }];
        let (_, cx) = asked_of(cx, Harness::Claude, live, "");
        assert_eq!(shows(DENY, cx), !backgrounded);
        cx.simulate_input("wait");
        assert_eq!(shows("Deny", cx), !backgrounded);
        cx.simulate_keystrokes("enter");
        match backgrounded {
            true => assert_eq!(went(cx), ["Steer wait"]),
            false => assert_eq!(went(cx), ["deny perm-1 wait"]),
        }
    }
}

/// Two panes with the same chat: a draft begun in one before the request
/// came isn't its answer when sent from the other.
#[gpui::test]
fn two_panes_agree_on_what_the_draft_answers(cx: &mut TestAppContext) {
    for before in [true, false] {
        let (split, chats, cx) = mount_split_host(cx);
        serve_live(
            cx,
            vec![(1, waiting(Vec::new())), (2, live(1, "")), (3, live(1, ""))],
            0,
        );
        for n in 1..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        let first = chats[0].clone();
        let second = split.update_in(cx, |split, window, cx| {
            let chat = cx.new(|cx| ChatView::new(session(1), Mode::ReadOnly, window, cx));
            split.chats[1] = chat.clone();
            cx.notify();
            chat
        });
        for chat in [&first, &second] {
            chat.update(cx, |chat, _| {
                chat.facts = Some(facts(Harness::Claude, String::new()))
            });
        }
        let ask = |cx: &mut VisualTestContext| {
            serve_live(cx, vec![(1, waiting(vec![rm()]))], 1);
            read_request(cx);
        };
        let focus = |chat: &Entity<ChatView>, cx: &mut VisualTestContext| {
            chat.update_in(cx, |chat, window, cx| {
                let editor = chat.editor.read(cx).focus_handle(cx);
                window.focus(&editor, cx);
            });
            find::tests::frames(cx);
        };
        focus(&first, cx);
        if !before {
            ask(cx);
        }
        cx.simulate_input("go on");
        if before {
            ask(cx);
        }
        first.update(cx, |chat, cx| chat.set_mode(Mode::ReadOnly, cx));
        second.update(cx, |chat, cx| chat.set_mode(Mode::Active, cx));
        focus(&second, cx);
        assert_eq!(text(&second, cx), "go on");
        assert!(shows(if before { "Steer" } else { "Deny" }, cx));
        draft_saved(cx);
        cx.simulate_keystrokes("enter");
        let sent = if before {
            "Steer go on"
        } else {
            "deny perm-1 go on"
        };
        assert_eq!(went(cx), [sent]);
        assert_eq!(follow_up(cx), "");
    }
}

/// A chat switched away from keeps what its draft answers. One with a
/// request open as it comes on screen says at once what a send does.
#[gpui::test]
fn switching_chats_keeps_what_the_draft_answers(cx: &mut TestAppContext) {
    let away_and_back = |chat: &Entity<ChatView>, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| {
            chat.set_reply_keys(false, None, cx);
            chat.set_reply_keys(true, None, cx);
        });
        find::tests::frames(cx);
    };
    let (chat, cx) = asked_of(cx, Harness::Claude, waiting(vec![rm()]), "");
    away_and_back(&chat, cx);
    assert!(shows(DENY, cx));
    cx.simulate_input("no");
    away_and_back(&chat, cx);
    assert!(shows("Deny", cx));

    let (chat, cx) = working(cx, Harness::Claude);
    cx.simulate_input("go on");
    serve_live(cx, vec![(1, waiting(vec![rm()]))], 1);
    away_and_back(&chat, cx);
    read_request(cx);
    assert!(shows("Steer", cx));
}

/// The tooltip says where the text goes, which differs by harness.
#[gpui::test]
fn the_tooltip_says_where_the_message_goes(cx: &mut TestAppContext) {
    for (harness, tip) in [
        (
            Harness::Claude,
            "Denies the request. Claude gets your message as the reason.",
        ),
        (
            Harness::Codex,
            "Denies the request, then sends your message.",
        ),
    ] {
        let (chat, cx) = asked_of(cx, harness, waiting(vec![rm()]), "no");
        chat.read_with(cx, |chat, cx| {
            let on_send = chat.on_send(cx);
            let shown = chat.send_tip(on_send.as_ref(), None).unwrap();
            assert_eq!(shown, tip);
            let shown = chat.send_tip(on_send.as_ref(), Some("esc".into())).unwrap();
            assert_eq!(shown, format!("{tip} Stop the turn with esc."));
            assert_eq!(chat.send_tip(None, None), None);
        });
    }
}
