use super::*;

#[gpui::test]
fn a_slash_lists_commands_and_enter_chooses_then_sends(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("/");
    // Chasm's own side chat commands are listed with the agent's.
    assert_eq!(
        menu(&chat, cx),
        [
            "[/compact]",
            "/commit",
            "/side",
            "/btw",
            "/login",
            "Explore",
            "/merge",
            "/rebase",
            "/pr",
            "/worktree",
            "/coordinator"
        ]
    );
    // The shorter name the query starts first.
    cx.simulate_input("com");
    assert_eq!(menu(&chat, cx), ["[/commit]", "/compact"]);
    cx.simulate_keystrokes("down");
    assert_eq!(menu(&chat, cx), ["/commit", "[/compact]"]);
    // Up wraps from the first.
    cx.simulate_keystrokes("up up");
    assert_eq!(menu(&chat, cx), ["/commit", "[/compact]"]);
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&chat, cx), "/compact ");
    assert_eq!(menu(&chat, cx), Vec::<String>::new());
    assert_eq!(sent(cx), 0, "choosing sent the prompt");
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(cx), 1, "enter didn't send once the menu closed");
}

/// `/compact` to a Codex that isn't running compacts it all the same:
/// chasmd starts or resumes it first.
#[gpui::test]
fn codex_compact_wins_over_skills_without_a_running_codex(cx: &mut TestAppContext) {
    use chasm_model::{AgentCommand, CommandKind, Harness};
    let mut snapshot = live(1, "");
    snapshot.state.commands = ["template-creator:template-creator", "compact"]
        .map(|name| AgentCommand {
            kind: CommandKind::Skill,
            name: name.into(),
            description: None,
            argument_hint: None,
            source: None,
        })
        .into();
    let (chat, cx) = asked(cx, snapshot);
    chat.update(cx, |chat, _| {
        chat.facts = Some(facts(Harness::Codex, String::new()))
    });
    cx.simulate_input("/compact");
    assert!(enter_sends(&chat, cx));
    assert_eq!(menu(&chat, cx).len(), 3);
    assert!(cx.debug_bounds("Compact").is_some());
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&chat, cx), "");
    assert_eq!(sent(cx), 0, "a native command has no pending prompt");
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let compactions = hub.read_with(cx, |hub, _| {
        hub.acted()
            .iter()
            .filter(|(_, action)| {
                matches!(action, chasm_protocol::Action::Send { text, .. } if text == "/compact")
            })
            .count()
    });
    assert_eq!(compactions, 1);
}

#[gpui::test]
fn a_first_goal_is_sent_once_and_a_refusal_restores_the_draft(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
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
    cx.run_until_parked();
    assert_eq!(text(&chat, cx), "/goal Verify the build");
}

#[gpui::test]
fn a_queued_goal_has_no_prompt_bubble(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    chat.update(cx, |chat, _| {
        chat.facts = Some(facts(chasm_model::Harness::Codex, String::new()))
    });
    let mut snapshot = live(1, "");
    snapshot.queued.push(chasm_protocol::QueuedPrompt {
        source: None,
        editable: true,
        action: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
        text: "/goal Verify the build".into(),
        attachments: vec![],
        mode: chasm_protocol::SendMode::Queue,
        queued_ms: 0,
    });
    serve_live(cx, vec![(1, snapshot)], 1);
    find::tests::frames(cx);
    assert_eq!(sent(cx), 1);
    assert!(cx.debug_bounds("prompt-bubble").is_none());
}

#[gpui::test]
fn enter_sends_a_command_typed_in_full(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("/commit");
    assert_eq!(menu(&chat, cx), ["[/commit]"]);
    assert!(enter_sends(&chat, cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(cx), 1, "enter didn't send the typed command");
}

#[gpui::test]
fn enter_chooses_what_changes_the_draft_and_tab_always_does(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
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
}
