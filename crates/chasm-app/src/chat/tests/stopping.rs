use super::*;

/// From its send, before its turn starts, Stop stops the prompt on its
/// way. One chasmd gives back to the draft is no longer on its way; one
/// it had written stays shown, stopping, until its turn, which chasmd
/// interrupts.
#[gpui::test]
fn stop_before_the_turn_starts_stops_the_prompt_on_its_way(cx: &mut TestAppContext) {
    let (_chat, cx) = asked(cx, live(1, ""));
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let ack = |cx: &mut VisualTestContext, action_id, draft_rev| {
        let result = chasm_protocol::ActResult::Done {
            created: None,
            draft_rev,
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx)
        });
        cx.run_until_parked();
    };
    let stops = |cx: &mut VisualTestContext| {
        hub.read_with(cx, |hub, _| {
            (hub.acted().iter())
                .filter_map(|(id, a)| match a {
                    chasm_protocol::Action::StopPrompt { session, prompt } => {
                        Some((*id, *session, *prompt))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    let send = |cx: &mut VisualTestContext, text: &str| {
        cx.simulate_input(text);
        cx.simulate_keystrokes("enter");
        let prompt = hub.read_with(cx, |hub, _| {
            (hub.acted().iter())
                .rfind(|(_, a)| matches!(a, chasm_protocol::Action::Send { .. }))
                .unwrap()
                .0
        });
        ack(cx, prompt, Some(chasm_protocol::DraftRev(2)));
        prompt
    };
    let pending = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| Actions::global(cx).read(cx).prompts.all(session(1)).count())
    };

    let held = send(cx, "hello");
    let stop = cx.debug_bounds("stop-live").unwrap();
    cx.simulate_click(stop.center(), Default::default());
    assert!(interrupting(cx));
    let [(withdrawn, session_id, stopped)] = stops(cx)[..] else {
        panic!("one StopPrompt: {:?}", stops(cx));
    };
    assert_eq!((session_id, stopped), (session(1), held));
    ack(cx, withdrawn, Some(chasm_protocol::DraftRev(3)));
    assert!(!interrupting(cx));
    assert_eq!(pending(cx), 0, "back in the draft");
    assert!(cx.debug_bounds("prompt-bubble").is_none());
    assert!(cx.debug_bounds("status-row").is_none());

    let written = send(cx, "again");
    cx.simulate_keystrokes("escape");
    assert!(interrupting(cx));
    let (stop_id, _, stopped) = stops(cx)[1];
    assert_eq!(stopped, written);
    ack(cx, stop_id, None);
    assert!(!interrupting(cx));
    assert_eq!(pending(cx), 1, "written, its turn is to come");
    assert!(cx.debug_bounds("prompt-bubble").is_some());
    assert!(
        cx.debug_bounds("stop-live").is_none(),
        "stopping until its turn starts"
    );
}

#[gpui::test]
fn esc_stops_a_running_turn_and_keeps_the_draft(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, running_live());
    cx.simulate_input("half a correction");
    cx.simulate_keystrokes("escape");
    assert!(interrupting(cx));
    assert_eq!(text(&chat, cx), "half a correction");
}

#[gpui::test]
fn esc_closes_the_completion_menu_before_stopping(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, running_live());
    cx.simulate_input("/");
    assert!(chat.read_with(cx, |c, _| c.completing.showing()));
    cx.simulate_keystrokes("escape");
    assert!(!chat.read_with(cx, |c, _| c.completing.showing()));
    assert!(!interrupting(cx));
    cx.simulate_keystrokes("escape");
    assert!(interrupting(cx));
}

#[gpui::test]
fn send_keys_wait_for_what_is_being_attached(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, running_live());
    cx.update(|_, cx| {
        Actions::global(cx).update(cx, |a, _| a.hold_import(session(1)));
    });
    cx.simulate_input("see this");
    cx.simulate_keystrokes("enter alt-enter");
    assert_eq!(sent(cx), 0);
    assert_eq!(text(&chat, cx), "see this");
    assert_eq!(follow_up(cx), "see this");
}

#[gpui::test]
fn without_a_match_the_keys_do_what_they_did(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("/zz");
    assert_eq!(menu(&chat, cx), Vec::<String>::new());
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(cx), 1);
    // A slash later in the prompt opens nothing.
    cx.simulate_input("see /co");
    assert_eq!(menu(&chat, cx), Vec::<String>::new());
}
