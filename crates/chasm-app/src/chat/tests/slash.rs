use super::*;

#[gpui::test]
fn a_first_goal_is_sent_once_and_a_refusal_restores_the_draft(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, live(1, ""));
    let cx = &mut cx;
    chat.update(cx, |chat, _| {
        chat.facts = Some(facts(chasm_model::Harness::Codex, String::new()))
    });
    cx.simulate_input("/goal Verify the build");
    assert!(cx.debug_bounds("Set goal").is_some());
    cx.simulate_keystrokes("enter enter");
    assert_eq!(text(&chat, cx), "");
    assert_eq!(sent(cx), 0);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let goals: Vec<_> = hub
            .acted()
            .iter()
            .filter_map(|(id, action)| match action {
                chasm_protocol::Action::SetGoal {
                    change: chasm_model::GoalChange::Set { objective },
                    ..
                } if objective == "Verify the build" => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(goals.len(), 1);
        hub.apply_events(
            vec![chasm_client::Event::Ack {
                action_id: goals[0],
                result: chasm_protocol::ActResult::Rejected {
                    reason: chasm_protocol::Rejection::RunUnavailable {},
                },
            }],
            cx,
        );
    });
    cx.run_until_parked_with_frame();
    assert_eq!(text(&chat, cx), "/goal Verify the build");
}

#[gpui::test]
fn enter_chooses_what_changes_the_draft_and_tab_always_does(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    // A partial name.
    cx.simulate_input("/com");
    assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
    assert!(!enter_sends(&chat, cx));
    // Another command than the one typed in full: `/co` lists both.
    cx.simulate_keystrokes("backspace");
    cx.simulate_keystrokes("down");
    assert_eq!(menu(&chat, cx), ["/commit", "[/compact]", "/coordinator"]);
    assert!(!enter_sends(&chat, cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&chat, cx), "/compact ");
    assert_eq!(sent(cx), 0);
    // Typed in full, Tab chooses it rather than sending.
    cx.simulate_keystrokes("backspace");
    assert_eq!(menu(&chat, cx), ["[/compact]"]);
    assert!(enter_sends(&chat, cx));
    cx.simulate_keystrokes("tab");
    assert_eq!(text(&chat, cx), "/compact ");
    assert_eq!(sent(cx), 0);
    // Typed in full, Enter sends it.
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    cx.simulate_input("/commit");
    assert_eq!(menu(&chat, cx), ["[/commit]"]);
    assert!(enter_sends(&chat, cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(cx), 1, "enter didn't send the typed command");
}
