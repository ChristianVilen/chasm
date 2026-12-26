use super::*;

#[gpui::test]
fn ci_watch_notices_stay_in_the_transcript(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    for n in 1..=3 {
        serve_timeline(
            cx,
            n,
            vec![reply(1, "reply", chasm_model::ItemStatus::Complete)],
        );
    }
    let mut updated = live(2, "");
    updated.ci_notices = vec![
        (1, 100, "Watching CI".into()),
        (2, 200, "Stopped watching CI".into()),
    ];
    serve_live(cx, vec![(1, updated)], 1);
    find::tests::frames(cx);
    let notices = chats[0].read_with(cx, |chat, _| {
        chat.rows
            .iter()
            .filter_map(|row| match &row.key {
                RowKey::Ci(_, text) => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(notices, ["Watching CI", "Stopped watching CI"]);
    assert!(!chats[1].read_with(cx, |chat, _| {
        chat.rows.iter().any(|r| matches!(r.key, RowKey::Ci(..)))
    }));
}

#[gpui::test]
fn watch_finding_cards_stay_in_the_transcript(cx: &mut TestAppContext) {
    use crate::chat::findings::tests::card;
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    for n in 1..=3 {
        serve_timeline(
            cx,
            n,
            vec![reply(1, "reply", chasm_model::ItemStatus::Complete)],
        );
    }
    let mut updated = live(2, "");
    let first = card(1, 100, 1);
    let mut second = card(2, 200, 3);
    second.more = 2;
    updated.findings = vec![first, second];
    updated.watches = vec![chasm_protocol::WatchSummary {
        id: chasm_protocol::WatchId("w1".into()),
        session: session(1),
        profile: "default".into(),
        title: "Tori".into(),
        state: chasm_protocol::WatchState::Active {},
        trigger: chasm_protocol::WatchTrigger::New {},
        lifetime: chasm_protocol::WatchLifetime::Ongoing {},
        repeat: chasm_protocol::Repeat::Every { every_ms: 900_000 },
        model: None,
        created_ms: 0,
        next_ms: None,
        last_attempt_ms: None,
        last_ok_ms: None,
        attempts: 0,
        failures: 0,
        max_runs: None,
        expires_ms: None,
        findings: 2,
        baselined: true,
    }];
    serve_live(cx, vec![(1, updated)], 1);
    find::tests::frames(cx);
    let cards = chats[0].read_with(cx, |chat, _| {
        chat.rows
            .iter()
            .filter_map(|row| match &row.key {
                RowKey::Finding(id) => Some(id.0),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(cards, [1, 2]);
    assert!(cx.debug_bounds("finding-1").is_some());
    assert!(!chats[1].read_with(cx, |chat, _| {
        chat.rows
            .iter()
            .any(|r| matches!(r.key, RowKey::Finding(..)))
    }));
    // Stop watch stops the card's watch.
    let stop = cx.debug_bounds("finding-1-stop").unwrap().center();
    cx.simulate_click(stop, gpui::Modifiers::none());
    find::tests::frames(cx);
    assert!(acted(cx).iter().any(|a| matches!(
        a,
        chasm_protocol::Action::StopWatch { watch, .. } if watch.0 == "w1"
    )));
}

/// Sending from the composer takes a transcript read far up to its
/// end, with the sent prompt in view; what arrives otherwise leaves
/// the reader where they are.
#[gpui::test]
fn sending_scrolls_to_the_sent_prompt_from_anywhere(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let replies = |n: u64| {
        (1..=n)
            .map(|n| reply(n, "a reply", chasm_model::ItemStatus::Complete))
            .collect()
    };
    serve_timeline(cx, 1, replies(40));
    for n in 2..=3 {
        serve_timeline(cx, n, Vec::new());
    }
    let chat = chats[0].clone();
    cx.update(|window, cx| {
        let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    find::tests::frames(cx);
    scroll_to_top(&chat, cx);
    find::tests::frames(cx);
    let top = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| chat.list.logical_scroll_top().item_ix)
    };
    let read_at = top(cx);
    assert!(!chat.read_with(cx, |chat, _| chat.list.is_following_tail()));

    // A reply arriving doesn't move the reader.
    timeline_delta(
        cx,
        1,
        upsert(reply(41, "a reply", chasm_model::ItemStatus::Complete)),
    );
    find::tests::frames(cx);
    assert_eq!(top(cx), read_at);
    assert!(!chat.read_with(cx, |chat, _| chat.list.is_following_tail()));

    cx.simulate_input("hello");
    cx.simulate_keystrokes("enter");
    find::tests::frames(cx);
    assert_eq!(sent(cx), 1);
    chat.read_with(cx, |chat, _| {
        assert!(chat.list.is_following_tail());
        // The sent prompt is the transcript's last item.
        let ix = (chat.rows.iter())
            .rposition(|r| matches!(r.key, RowKey::Item(..)))
            .unwrap();
        let RowKey::Item(_, id) = &chat.rows[ix].key else {
            unreachable!()
        };
        let served = (1..=41).any(|n| *id == ItemId::user(&format!("i{n}")));
        assert!(!served, "the last item isn't the sent prompt: {id:?}");
        // Following, the list lays out up from its end: the last rows,
        // the prompt and the status under it, are what shows.
        assert_eq!(ix, chat.rows.len() - 2);
        assert_eq!(chat.rows[ix + 1].key, RowKey::Status);
        assert_eq!(chat.list.logical_scroll_top().item_ix, chat.rows.len());
        // The turn before it shows above it.
        let (first, last) = chat.rows_in_view().unwrap();
        assert!(first < ix - 1, "nothing shows above the sent prompt");
        assert_eq!(last, chat.rows.len() - 1);
    });
}

/// A chat's rows are as tall when it takes input as when another
/// pane does, so focus moving between panes moves nothing in it.
#[gpui::test]
fn rows_are_as_tall_whichever_pane_has_focus(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let chat = chats[0].clone();
    // Taller than the viewport, which the rows below it end.
    let filler = (1..=120)
        .map(|n| format!("line {n}\n\n"))
        .collect::<String>();
    let earlier = reply(1, &filler, ItemStatus::Complete);
    let action: chasm_model::ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
    let mut prompt = reply(2, "", ItemStatus::Complete);
    prompt.item.body = ItemBody::UserMessage {
        text: "change it".into(),
        attachments: Vec::new(),
        action: Some(action),
        source: None,
        steers: None,
    };
    let mut answer = reply(3, "", ItemStatus::Complete);
    answer.item.body = ItemBody::AssistantText {
        text: "Done.".into(),
        resume_at: Some("u3".into()),
    };
    serve_timeline(cx, 1, vec![earlier, prompt, answer]);
    // How far the list scrolls: the rows' heights less the viewport's.
    let height = |cx: &mut VisualTestContext| {
        chat.update(cx, |_, cx| cx.notify());
        cx.update(|window, _| window.refresh());
        find::tests::frames(cx);
        chat.read_with(cx, |chat, _| chat.list.max_offset_for_scrollbar().y)
    };
    let active = height(cx);
    assert!(active > px(0.), "the transcript fits its viewport");
    for mode in [Mode::ReadOnly, Mode::Suspended, Mode::Active] {
        chat.update(cx, |chat, cx| chat.set_mode(mode, cx));
        assert_eq!(height(cx), active, "{mode:?}");
    }
}

/// A turn's end changes what the status row shows, from what the turn
/// is doing to what its reply offers, in place: every row keeps its
/// bounds, so nothing moves.
#[gpui::test]
fn a_turns_end_moves_nothing(cx: &mut TestAppContext) {
    use chasm_model::{TurnCause, TurnEnd, TurnId, TurnOutcome, TurnState, WorkClock};
    let (chats, cx) = mount_split(cx);
    let chat = chats[0].clone();
    let turn = TurnId {
        run: chasm_model::RunSeq(1),
        n: 1,
    };
    let mut l = live(1, "");
    l.state.turn = TurnState::Running {
        turn,
        cause: TurnCause::Prompt {
            action: None,
            message: None,
        },
        since_ms: 7,
        work: WorkClock::start(7),
    };
    l.state.last_turn = Some(turn);
    serve_live(
        cx,
        vec![(1, l.clone()), (2, live(1, "")), (3, live(1, ""))],
        0,
    );
    // Taller than the viewport, so the list scrolls to its end.
    let filler = (1..=120)
        .map(|n| format!("line {n}\n\n"))
        .collect::<String>();
    let earlier = reply(0, &filler, ItemStatus::Complete);
    let mut prompt = reply(1, "", ItemStatus::Complete);
    prompt.item.body = ItemBody::UserMessage {
        text: "change it".into(),
        attachments: Vec::new(),
        action: None,
        source: None,
        steers: None,
    };
    let mut answer = reply(2, "", ItemStatus::Complete);
    answer.item.body = ItemBody::AssistantText {
        text: "Done.".into(),
        resume_at: Some("u2".into()),
    };
    for row in [&mut prompt, &mut answer] {
        row.item.turn = Some(turn);
    }
    serve_timeline(cx, 1, vec![earlier, prompt, answer]);
    // How tall the transcript is, and where its status row is.
    let layout = |cx: &mut VisualTestContext| {
        chat.update(cx, |_, cx| cx.notify());
        cx.update(|window, _| window.refresh());
        find::tests::frames(cx);
        let height = chat.read_with(cx, |chat, _| chat.list.max_offset_for_scrollbar().y);
        (height, cx.debug_bounds("status-row"))
    };
    let running = layout(cx);
    assert!(running.0 > px(0.), "the transcript fits its viewport");
    assert!(running.1.is_some(), "no status row");
    assert!(cx.debug_bounds("copy-reply").is_none(), "offered mid-turn");

    l.state.turn = TurnState::Idle {};
    l.state.last_turn_end = Some(TurnEnd {
        turn,
        outcome: TurnOutcome::Completed {},
        since_ms: 7,
        at_ms: 4007,
    });
    l.state.last_worked_ms = Some(4000);
    serve_live(cx, vec![(1, l)], 1);
    assert_eq!(layout(cx), running);
    let copy = cx.debug_bounds("copy-reply").expect("the reply's actions");
    let status = running.1.unwrap();
    assert!(
        status.contains(&copy.center()),
        "{copy:?} not in {status:?}"
    );
}

#[gpui::test]
fn steer_clock_skips_fast_pickup_and_clears_without_moving_the_bubble(cx: &mut TestAppContext) {
    use std::time::Duration;
    let mut l = running_live();
    let (chats, cx) = mount_split(cx);
    serve_live(
        cx,
        vec![(1, l.clone()), (2, live(1, "")), (3, live(1, ""))],
        0,
    );
    let action = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
    let mut row = reply(1, "", ItemStatus::Complete);
    row.item.id = ItemId::for_action(action);
    row.item.body = ItemBody::UserMessage {
        text: "Make it teal.".into(),
        attachments: vec![],
        action: Some(action),
        source: None,
        steers: None,
    };
    serve_timeline(cx, 1, vec![row]);
    let layout = |cx: &mut VisualTestContext, ms| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        chats[0].update(cx, |_, cx| cx.notify());
        cx.update(|window, _| window.refresh());
        find::tests::frames(cx);
        (
            cx.debug_bounds("prompt-bubble").unwrap(),
            cx.debug_bounds("steer-clock").is_some(),
        )
    };
    // Keep the full delay on the test executor's clock.
    l.state.pending_steers.push(chasm_model::PendingSteer {
        action,
        turn: chasm_model::TurnId {
            run: chasm_model::RunSeq(1),
            n: 2,
        },
        since_ms: i64::MAX,
    });
    serve_live(cx, vec![(1, l.clone())], 1);
    let (bubble, clock) = layout(cx, 0);
    assert!(!clock);
    assert_eq!(layout(cx, 171), (bubble, false));
    serve_live(cx, vec![(1, running_live())], 2);
    assert_eq!(layout(cx, 250), (bubble, false));

    serve_live(cx, vec![(1, l)], 3);
    assert_eq!(layout(cx, 249), (bubble, false));
    assert_eq!(layout(cx, 1), (bubble, true));
    serve_live(cx, vec![(1, running_live())], 4);
    assert_eq!(layout(cx, 0), (bubble, false));
}

#[gpui::test]
fn rejecting_a_prompt_restores_it_before_new_typing(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    cx.simulate_input("first");
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("stop-live").is_some());
    cx.simulate_input("second");
    assert!(cx.debug_bounds("stop-live").is_none());
    assert!(cx.debug_bounds("Queue").is_some());
    assert_eq!(text(&chat, cx), "second");
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let action_id = hub
            .acted()
            .iter()
            .find(|(_, a)| matches!(a, chasm_protocol::Action::Send { .. }))
            .unwrap()
            .0;
        hub.apply_events(
            vec![chasm_client::Event::Ack {
                action_id,
                result: chasm_protocol::ActResult::Rejected {
                    reason: chasm_protocol::Rejection::RunUnavailable {},
                },
            }],
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(text(&chat, cx), "first\n\nsecond");
    assert!(cx.debug_bounds("prompt-bubble").is_none());
    assert!(cx.debug_bounds("status-row").is_none());
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&chat, cx), "");
    assert!(cx.debug_bounds("Write a follow-up").is_none());
    assert!(cx.debug_bounds("stop-live").is_none());
}

/// A click on the composer's button counts when the fade between Stop and
/// Send ends while it is held, or was drawn last before it.
#[gpui::test]
fn a_click_across_the_end_of_the_button_s_fade_counts(cx: &mut TestAppContext) {
    for held in [true, false] {
        let (chat, cx) = asked(cx, running_live());
        cx.executor().advance_clock(composer::SETTLING);
        let click = |label: &'static str, stops: bool, cx: &mut VisualTestContext| {
            let fades = |cx: &mut VisualTestContext| {
                cx.update(|_, cx| chat.read_with(cx, |c, cx| c.action_swap(stops, cx).is_some()))
            };
            assert!(fades(cx), "{label} doesn't fade in");
            let position = cx.debug_bounds(label).expect(label).center();
            if !held {
                cx.executor().advance_clock(style::motion::SWAP);
            }
            cx.simulate_event(gpui::MouseDownEvent {
                position,
                click_count: 1,
                ..Default::default()
            });
            if held {
                cx.executor().advance_clock(style::motion::SWAP);
                find::tests::frames(cx);
            }
            assert!(!fades(cx), "{label} still fades");
            cx.simulate_event(gpui::MouseUpEvent {
                position,
                click_count: 1,
                ..Default::default()
            });
            cx.run_until_parked();
        };
        cx.simulate_input("go on");
        click("Steer", false, cx);
        assert_eq!(sent(cx), 1, "Steer, held: {held}");
        assert_eq!(follow_up(cx), "");
        click("stop-live", true, cx);
        assert!(interrupting(cx), "Stop, held: {held}");
    }
}

/// Enter on an idle session shows the prompt in the transcript at once,
/// as the user message it becomes, and keeps that row at that place
/// through chasmd's queue, the write, the turn's start and the echo,
/// with the status row under it and nothing in the dock.
#[gpui::test]
fn a_prompt_sent_in_this_view_lands_and_the_button_swaps(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    cx.update(|_, cx| cx.set_reduce_motion(false));
    // The view has been open a while.
    cx.executor().advance_clock(composer::SETTLING);
    // Nothing was sent: nothing lands, and the button has settled.
    chat.read_with(cx, |c, _| assert!(c.landing.is_empty()));
    cx.simulate_input("hello");
    cx.simulate_keystrokes("enter");
    let id = cx.update(|_, cx| {
        let a = Actions::global(cx).read(cx);
        a.prompts.all(session(1)).next().unwrap().id
    });
    cx.run_until_parked();
    let item = ItemId::for_action(id);
    chat.read_with(cx, |c, _| assert!(c.landing.contains_key(&item)));
    let (t, swap) = cx.update(|_, cx| {
        chat.read_with(cx, |c, cx| {
            (c.landing_progress(&item, cx), c.action_swap(true, cx))
        })
    });
    assert!(t.is_some_and(|t| t < 1.), "{t:?}");
    assert!(swap.is_some_and(|t| t < 1.), "{swap:?}");
    // With reduced motion both are at their end at once.
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let (t, swap) = cx.update(|_, cx| {
        chat.read_with(cx, |c, cx| {
            (c.landing_progress(&item, cx), c.action_swap(true, cx))
        })
    });
    assert_eq!((t, swap), (None, None));
    // A prompt this view never saw go out, such as one it loaded, is
    // at rest.
    cx.update(|_, cx| cx.set_reduce_motion(false));
    let other = ItemId::user("loaded");
    assert_eq!(
        cx.update(|_, cx| chat.read_with(cx, |c, cx| c.landing_progress(&other, cx))),
        None
    );
}

/// Try again resends a failed turn's prompt once: the prompt on its
/// way takes the button away until the turn it starts ends.
#[gpui::test]
fn try_again_resends_a_failed_turn_s_prompt_once(cx: &mut TestAppContext) {
    let failed = chasm_model::TurnOutcome::Error {
        message: "API Error: 529 overloaded".into(),
    };
    let turn = chasm_model::TurnId {
        run: chasm_model::RunSeq(1),
        n: 1,
    };
    let (l, rows) = errored(failed, Some(turn));
    let (chat, cx) = transcript(cx, l.clone(), rows);
    let again = cx
        .debug_bounds("retry")
        .expect("Try again on a failed turn");
    cx.simulate_click(again.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(sends(cx), ["fix the lexer"]);
    // Pressed again while the resend is on its way.
    let press = |cx: &mut VisualTestContext| {
        if let Some(again) = cx.debug_bounds("retry") {
            cx.simulate_click(again.center(), Default::default());
            cx.run_until_parked();
        }
    };
    press(cx);
    assert_eq!(text(&chat, cx), "");

    // chasmd takes it and queues it; the agent is still idle.
    let id = cx.update(|_, cx| {
        Actions::global(cx)
            .read(cx)
            .prompts
            .all(session(1))
            .next()
            .unwrap()
            .id
    });
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let ack = chasm_client::Event::Ack {
            action_id: id,
            result: chasm_protocol::ActResult::Done {
                created: None,
                draft_rev: Some(chasm_protocol::DraftRev(2)),
            },
        };
        hub.apply_events(vec![ack], cx);
    });
    let mut queued = l.clone();
    queued.queued.push(chasm_protocol::QueuedPrompt {
        source: None,
        editable: true,
        action: id,
        text: "fix the lexer".into(),
        attachments: Vec::new(),
        mode: chasm_protocol::SendMode::Queue,
        queued_ms: 0,
    });
    serve_live(cx, vec![(1, queued)], 1);
    press(cx);
    // Written, before the agent starts its turn or echoes it.
    serve_live(cx, vec![(1, l)], 2);
    press(cx);
    assert_eq!(sends(cx), ["fix the lexer"]);
    assert_eq!(text(&chat, cx), "");
}

/// An error that didn't end a failed turn, such as a speed change the
/// agent refused, has no prompt to try again.
#[gpui::test]
fn try_again_is_only_for_a_failed_turn(cx: &mut TestAppContext) {
    let turn = chasm_model::TurnId {
        run: chasm_model::RunSeq(1),
        n: 1,
    };
    // Reported while idle, after the turn completed.
    let (l, rows) = errored(chasm_model::TurnOutcome::Completed {}, None);
    let (_, cx) = transcript(cx, l, rows);
    assert!(cx.debug_bounds("retry").is_none(), "offered while idle");
    // Reported during a turn that then completed.
    let (l, rows) = errored(chasm_model::TurnOutcome::Completed {}, Some(turn));
    serve_live(cx, vec![(1, l)], 1);
    serve_timeline(cx, 1, rows);
    find::tests::frames(cx);
    assert!(cx.debug_bounds("retry").is_none(), "offered mid-turn");
}

#[gpui::test]
fn the_paperclip_attaches_the_files_picked(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, ""));
    let clip = cx.debug_bounds("composer-attach").expect("a paperclip");
    cx.simulate_click(clip.center(), gpui::Modifiers::none());
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && options.multiple && !options.directories);
        Some(vec!["/tmp/notes.txt".into(), "/tmp/x.rs".into()])
    });
    cx.run_until_parked();
    let text = chat.read_with(cx, |c, cx| c.editor.read(cx).text().to_owned());
    assert_eq!(text, "@/tmp/notes.txt @/tmp/x.rs ");
    // Cancelled, the dialog leaves the draft as it was.
    cx.simulate_click(clip.center(), gpui::Modifiers::none());
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    let after = chat.read_with(cx, |c, cx| c.editor.read(cx).text().to_owned());
    assert_eq!(after, text);
    // Files chosen after focus moved to another pane land once the
    // chat has it back.
    cx.simulate_click(clip.center(), gpui::Modifiers::none());
    chat.update(cx, |c, cx| c.set_mode(Mode::ReadOnly, cx));
    cx.simulate_path_prompt_response(|_| Some(vec!["/tmp/late.md".into()]));
    find::tests::frames(cx);
    chat.update(cx, |c, cx| c.set_mode(Mode::Active, cx));
    find::tests::frames(cx);
    let late = chat.read_with(cx, |c, cx| c.editor.read(cx).text().to_owned());
    assert_eq!(late, format!("{text}@/tmp/late.md "));
    // Under the palette, which runs "Attach files…", the command waits
    // only on a worktree that is there.
    chat.update(cx, |c, cx| c.set_mode(Mode::Suspended, cx));
    assert_eq!(chat.read_with(cx, |c, cx| c.attach_blocked(cx)), None);
    chat.update(cx, |c, cx| c.set_checkout_missing(true, cx));
    assert!(chat.read_with(cx, |c, cx| c.attach_blocked(cx)).is_some());
}

#[gpui::test]
fn a_prompt_sent_to_an_idle_session_keeps_its_row(cx: &mut TestAppContext) {
    use chasm_protocol::{OutboxRow, OutboxStatus, QueuedPrompt, SendMode};
    let (chat, cx) = asked(cx, live(1, ""));
    cx.update(|_, cx| cx.set_reduce_motion(true));
    assert!(chat.read_with(cx, |c, _| c.rows.iter().all(|r| r.key != RowKey::Status)));
    cx.simulate_input("hello");
    let slot = cx.debug_bounds("composer-action").unwrap();
    cx.simulate_keystrokes("enter");
    let id = cx.update(|_, cx| {
        let a = Actions::global(cx).read(cx);
        let ids: Vec<_> = a.prompts.all(session(1)).map(|p| p.id).collect();
        assert_eq!(ids.len(), 1);
        ids[0]
    });
    let at = sent_frame(&chat, id, cx);
    let bubble = cx.debug_bounds("prompt-bubble").unwrap();
    let stop = cx
        .debug_bounds("stop-live")
        .expect("stoppable before its turn");
    let check_composer = |cx: &mut VisualTestContext, selector| {
        assert_eq!(cx.debug_bounds("prompt-bubble"), Some(bubble));
        assert_eq!(cx.debug_bounds("composer-action"), Some(slot));
        assert_eq!(cx.debug_bounds(selector), Some(stop));
        assert!(cx.debug_bounds("Write a follow-up").is_some());
    };
    check_composer(cx, "stop-live");
    assert_eq!(
        chat.read_with(cx, |c, _| c.status),
        Some(model::Status::Working {
            since_ms: chat.read_with(cx, |c, _| c.sent[0].sent_ms),
            prior_ms: 0,
        })
    );

    let mut l = live(1, "");
    l.queued.push(QueuedPrompt {
        source: None,
        editable: true,
        action: id,
        text: "hello".into(),
        attachments: Vec::new(),
        mode: SendMode::Queue,
        queued_ms: 0,
    });
    serve_live(cx, vec![(1, l.clone())], 1);
    assert_eq!(sent_frame(&chat, id, cx), at, "queued");
    check_composer(cx, "stop-live");

    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let ack = chasm_client::Event::Ack {
            action_id: id,
            result: chasm_protocol::ActResult::Done {
                created: None,
                draft_rev: Some(chasm_protocol::DraftRev(2)),
            },
        };
        hub.apply_events(vec![ack], cx);
    });
    assert_eq!(sent_frame(&chat, id, cx), at, "acknowledged");
    check_composer(cx, "stop-live");

    l.queued.clear();
    l.outbox.push(OutboxRow {
        intent_id: "dispatch".into(),
        kind: "user".into(),
        status: OutboxStatus::Pending,
        created_ms: 0,
        text: Some("hello".into()),
        attachments: Vec::new(),
        action: Some(id),
    });
    serve_live(cx, vec![(1, l.clone())], 2);
    assert_eq!(sent_frame(&chat, id, cx), at, "being written");
    check_composer(cx, "stop-live");

    l.outbox.clear();
    let turn = chasm_model::TurnId {
        run: chasm_model::RunSeq(1),
        n: 1,
    };
    l.state.turn = chasm_model::TurnState::Running {
        turn,
        cause: chasm_model::TurnCause::Prompt {
            action: Some(id),
            message: None,
        },
        since_ms: 7,
        work: chasm_model::WorkClock::start(7),
    };
    l.state.last_turn = Some(turn);
    serve_live(cx, vec![(1, l.clone())], 3);
    assert_eq!(sent_frame(&chat, id, cx), at, "written, its turn runs");
    check_composer(cx, "stop-live");

    let echo = chasm_protocol::TimelineRow {
        pos: chasm_protocol::TimelinePos(0),
        rev: chasm_protocol::ItemRev { epoch: 1, n: 1 },
        item: chasm_model::Item {
            id: ItemId::for_action(id),
            scope: ScopeId::Main {},
            parent: None,
            turn: Some(turn),
            status: ItemStatus::Complete,
            at_ms: 0,
            body: ItemBody::UserMessage {
                text: "hello".into(),
                attachments: Vec::new(),
                action: Some(id),
                source: None,
                steers: None,
            },
        },
        text_total: None,
    };
    {
        use chasm_client::Event;
        use chasm_protocol::{Op, Row as WireRow, ServerMsg, SubId};
        let handle = hub.read_with(cx, |hub, _| {
            hub.handle(&timeline(session(1), ScopeId::Main {})).unwrap()
        });
        let msg = ServerMsg::Delta {
            sub: SubId(201),
            seq: 1,
            ops: vec![Op::Upsert(Box::new(WireRow::Item(echo)))],
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(vec![Event::Topic { handle, msg }], cx)
        });
    }
    assert_eq!(sent_frame(&chat, id, cx), at, "echoed");
    check_composer(cx, "stop-live");
    cx.simulate_click(stop.center(), Default::default());
    assert!(interrupting(cx));
    cx.update(|_, cx| {
        assert_eq!(
            Actions::global(cx).read(cx).prompts.all(session(1)).count(),
            0
        );
    });

    l.state.turn = chasm_model::TurnState::Idle {};
    l.state.last_turn_end = Some(chasm_model::TurnEnd {
        turn,
        outcome: chasm_model::TurnOutcome::Completed {},
        since_ms: 1000,
        at_ms: 5000,
    });
    l.state.last_worked_ms = Some(4000);
    serve_live(cx, vec![(1, l)], 4);
    assert_eq!(sent_frame(&chat, id, cx), at, "the turn ended");
    assert!(cx.debug_bounds("Write a follow-up").is_none());
    assert_eq!(
        chat.read_with(cx, |c, _| c.status),
        Some(model::Status::Ended {
            turn,
            outcome: model::Outcome::Completed,
            ms: Some(4000),
        })
    );
}

/// A never-run session whose agent can't run offers none of its model,
/// mode or effort choices and doesn't send, until the agent can run.
#[gpui::test]
fn a_session_whose_agent_cant_run_offers_no_settings_and_doesnt_send(cx: &mut TestAppContext) {
    use chasm_model::Harness;
    use chasm_protocol::{Availability, HarnessRow};
    let (chat, cx) = asked(cx, live(1, "fix the lexer"));
    let rows = |claude: Availability| {
        vec![
            HarnessRow {
                harness: Harness::Claude,
                availability: claude,
                sign_in: String::new(),
            },
            HarnessRow {
                harness: Harness::Codex,
                availability: Availability::Ready {},
                sign_in: String::new(),
            },
        ]
    };
    let set = |claude: Availability, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| {
            let mut facts = facts(Harness::Claude, "/".into());
            facts.blank = true;
            facts.unprompted = true;
            facts.harnesses = rows(claude);
            chat.facts = Some(facts);
            cx.notify();
        });
        cx.run_until_parked();
    };
    let pills = |cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| {
            let squeeze = super::super::foot::Squeeze::None;
            [
                chat.model_pill(true, false, cx).is_some(),
                chat.mode_pill(true, squeeze, cx).is_some(),
                chat.effort_pill(true, squeeze, cx).is_some(),
            ]
        })
    };
    set(
        Availability::Missing {
            path: "/usr/bin".into(),
        },
        cx,
    );
    assert!(chat.read_with(cx, |chat, cx| chat.harness_cant_start(cx)));
    assert_eq!(pills(cx), [false; 3]);
    let placeholder =
        |cx: &mut VisualTestContext| chat.read_with(cx, |c, cx| c.idle_placeholder(cx));
    assert_eq!(placeholder(cx), "Write the first prompt");
    cx.simulate_keystrokes("enter");
    assert_eq!(sends(cx), Vec::<String>::new());

    set(Availability::Ready {}, cx);
    assert!(!chat.read_with(cx, |chat, cx| chat.harness_cant_start(cx)));
    assert_eq!(pills(cx), [true; 3]);
    assert_eq!(
        placeholder(cx),
        "Message Claude · /\u{a0}commands · @\u{a0}files, chats · #\u{a0}issues"
    );
    // Only until something is sent in it.
    chat.update(cx, |chat, _| {
        chat.facts.as_mut().expect("set above").unprompted = false;
    });
    assert_eq!(placeholder(cx), "Message Claude");
    cx.simulate_keystrokes("enter");
    assert_eq!(sends(cx), ["fix the lexer"]);
}

/// Coming back to the window looks again for agents, only while the chat
/// waits for a first one.
#[gpui::test]
fn coming_back_to_the_window_looks_again_for_a_first_agent(cx: &mut TestAppContext) {
    use chasm_model::Harness;
    use chasm_protocol::{Action, Availability, HarnessRow};
    let (chat, cx) = asked(cx, live(1, ""));
    let rechecks = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            (SyncHub::global(cx).read(cx).acted().iter())
                .filter(|(_, a)| matches!(a, Action::RecheckHarnesses {}))
                .count()
        })
    };
    let come_back = |claude: Availability, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, _| {
            let mut facts = facts(Harness::Claude, "/repo".into());
            facts.blank = true;
            facts.harnesses = vec![HarnessRow {
                harness: Harness::Claude,
                availability: claude,
                sign_in: String::new(),
            }];
            chat.facts = Some(facts);
        });
        cx.deactivate_window();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
    };
    let before = rechecks(cx);
    come_back(Availability::Ready {}, cx);
    assert_eq!(rechecks(cx), before);
    come_back(Availability::SignedOut {}, cx);
    assert_eq!(rechecks(cx), before + 1);
    assert!(!chat.read_with(cx, |chat, _| chat.rechecking), "quietly");
}

/// While no agent can run, the composer offers each its setup and keeps
/// what is typed; the first that can run then takes the session.
#[gpui::test]
fn a_first_agent_is_set_up_from_the_composer(cx: &mut TestAppContext) {
    use super::super::agent_setup::Step;
    use chasm_model::Harness;
    use chasm_protocol::{Action, Availability, HarnessRow};
    let (chat, cx) = asked(cx, live(1, "fix the lexer"));
    let installs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sign_ins = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    chat.update(cx, |_, cx| {
        let (installs, sign_ins) = (installs.clone(), sign_ins.clone());
        cx.subscribe_self(move |_, e: &super::super::InstallAgent, _| {
            installs.borrow_mut().push((e.harness, e.command.clone()));
        })
        .detach();
        cx.subscribe_self(move |_, e: &super::super::SignIn, _| {
            sign_ins.borrow_mut().push(e.harness);
        })
        .detach();
    });
    let set = |codex: Availability, folder: bool, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| {
            let mut facts = facts(Harness::Claude, "/repo".into());
            facts.blank = true;
            facts.worktree = folder.then(|| {
                let at = chasm_protocol::WorktreeRef {
                    project: chasm_protocol::ProjectId("p".into()),
                    path: "/repo".into(),
                };
                (at, None)
            });
            facts.harnesses = (Harness::ALL.into_iter())
                .map(|harness| HarnessRow {
                    harness,
                    availability: match harness {
                        Harness::Codex => codex.clone(),
                        _ => Availability::Missing {
                            path: "/usr/bin".into(),
                        },
                    },
                    sign_in: String::new(),
                })
                .collect();
            chat.facts = Some(facts);
            chat.follow_setup(cx);
            cx.notify();
        });
        cx.run_until_parked();
    };
    let take = |harness, step: Step, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| chat.take_setup_step(harness, &step, cx));
        cx.run_until_parked();
    };
    set(Availability::SignedOut {}, true, cx);
    assert!(chat.read_with(cx, |chat, cx| chat.needs_agent(cx)));
    take(Harness::Pi, Step::Install, cx);
    take(Harness::Codex, Step::SignIn, cx);
    assert_eq!(
        *installs.borrow(),
        [(
            Harness::Pi,
            crate::harness::install_command(Harness::Pi).to_owned()
        )]
    );
    assert_eq!(*sign_ins.borrow(), [Harness::Codex]);
    cx.simulate_keystrokes("enter");
    assert_eq!(sends(cx), Vec::<String>::new());

    // With no folder to open a terminal in, the command is copied.
    set(Availability::SignedOut {}, false, cx);
    take(Harness::Pi, Step::Install, cx);
    assert_eq!(installs.borrow().len(), 1);
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(crate::harness::install_command(Harness::Pi))
    );

    set(Availability::Ready {}, true, cx);
    assert!(!chat.read_with(cx, |chat, cx| chat.needs_agent(cx)));
    let set_to: Vec<_> = cx.update(|_, cx| {
        (SyncHub::global(cx).read(cx).acted().iter())
            .filter_map(|(_, a)| match a {
                Action::SetHarness { harness, .. } => Some(*harness),
                _ => None,
            })
            .collect()
    });
    assert_eq!(set_to, [Harness::Codex]);
    assert_eq!(
        chat.read_with(cx, |chat, cx| chat.draft_text(cx)),
        "fix the lexer"
    );
}

/// `/login` signs in to the session's agent in a terminal instead of going
/// to the agent, whose own `/login` needs its terminal interface; it does
/// so while the agent can't run, which is when it is needed.
#[gpui::test]
fn login_signs_in_to_the_agent_instead_of_sending(cx: &mut TestAppContext) {
    use chasm_model::Harness;
    use chasm_protocol::{Availability, HarnessRow};
    let (chat, cx) = asked(cx, live(1, "/login"));
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    chat.update(cx, |chat, cx| {
        let mut facts = facts(Harness::Claude, "/repo/sub".into());
        facts.blank = true;
        facts.worktree = Some((
            chasm_protocol::WorktreeRef {
                project: chasm_protocol::ProjectId("p".into()),
                path: "/repo".into(),
            },
            None,
        ));
        facts.harnesses = vec![HarnessRow {
            harness: Harness::Claude,
            availability: Availability::SignedOut {},
            sign_in: "/opt/claude auth login".into(),
        }];
        chat.facts = Some(facts);
        let asked = asked.clone();
        cx.subscribe_self(move |_, e: &super::super::SignIn, _| {
            asked
                .borrow_mut()
                .push((e.harness, e.command.clone(), e.cwd.clone()));
        })
        .detach();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(chat.read_with(cx, |chat, cx| chat.harness_cant_start(cx)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(sends(cx), Vec::<String>::new());
    assert_eq!(
        *asked.borrow(),
        [(
            Harness::Claude,
            "/opt/claude auth login".to_owned(),
            "/repo/sub".to_owned()
        )]
    );
    assert_eq!(chat.read_with(cx, |chat, cx| chat.draft_text(cx)), "");
}

/// A message steered into a turn that ends while the user is in another
/// chat leaves nothing running: back in it, the chat is idle, and the next
/// message goes into the transcript without passing through the queue.
#[gpui::test]
fn a_steer_whose_turn_ended_out_of_view_leaves_the_chat_idle(cx: &mut TestAppContext) {
    use chasm_protocol::{OutboxRow, OutboxStatus, QueuedPrompt, SendMode};
    let turn = chasm_model::TurnId {
        run: chasm_model::RunSeq(1),
        n: 1,
    };
    let mut l = running_live();
    l.state.last_turn = Some(turn);
    let (host, chats, cx) = mount_split_host(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    serve_live(
        cx,
        vec![(1, l.clone()), (2, live(1, "")), (3, live(1, ""))],
        0,
    );
    for n in 1..=3 {
        serve_timeline(cx, n, Vec::new());
    }
    let chat = chats[0].clone();
    cx.update(|window, cx| {
        let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    let pending = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            (Actions::global(cx).read(cx).prompts.all(session(1)))
                .map(|p| p.id)
                .collect::<Vec<_>>()
        })
    };
    let ack = |cx: &mut VisualTestContext, action_id| {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let result = chasm_protocol::ActResult::Done {
            created: None,
            draft_rev: Some(chasm_protocol::DraftRev(2)),
        };
        hub.update(cx, |hub, cx| {
            hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx)
        });
        cx.run_until_parked();
    };
    cx.simulate_input("make it teal");
    cx.dispatch_action(composer::Steer);
    cx.run_until_parked();
    let steer = pending(cx)[0];
    ack(cx, steer);
    l.outbox.push(OutboxRow {
        intent_id: "dispatch".into(),
        kind: "user".into(),
        status: OutboxStatus::Pending,
        created_ms: 0,
        text: Some("make it teal".into()),
        attachments: Vec::new(),
        action: Some(steer),
    });
    serve_live(cx, vec![(1, l.clone())], 1);
    assert_eq!(pending(cx), [steer], "on its way");

    // Out of view, it is echoed into the turn, which then ends.
    chat.update(cx, |chat, cx| chat.set_mode(Mode::ReadOnly, cx));
    host.update(cx, |host, cx| {
        host.chats.remove(0);
        cx.notify();
    });
    cx.run_until_parked();
    let mut echo = reply(1, "", ItemStatus::Complete);
    echo.item.id = ItemId::for_action(steer);
    echo.item.turn = Some(turn);
    echo.item.body = ItemBody::UserMessage {
        text: "make it teal".into(),
        attachments: Vec::new(),
        action: Some(steer),
        source: None,
        steers: None,
    };
    l.outbox.clear();
    serve_live(cx, vec![(1, l.clone())], 2);
    timeline_delta(cx, 1, upsert(echo));
    l.state.turn = chasm_model::TurnState::Idle {};
    l.state.last_turn_end = Some(chasm_model::TurnEnd {
        turn,
        outcome: chasm_model::TurnOutcome::Completed {},
        since_ms: 1000,
        at_ms: 5000,
    });
    serve_live(cx, vec![(1, l.clone())], 3);
    assert_eq!(pending(cx), [steer], "nothing reconciles it out of view");

    host.update(cx, |host, cx| {
        host.chats.insert(0, chat.clone());
        cx.notify();
    });
    chat.update(cx, |chat, cx| chat.set_mode(Mode::Active, cx));
    cx.run_until_parked();
    assert!(pending(cx).is_empty());
    chat.read_with(cx, |chat, _| {
        assert!(
            matches!(chat.status, Some(model::Status::Ended { .. })),
            "{:?}",
            chat.status
        );
    });
    assert!(cx.debug_bounds("stop-live").is_none());
    assert!(cx.debug_bounds("Write a follow-up").is_none());

    cx.update(|window, cx| {
        let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_input("and rounder");
    assert!(cx.debug_bounds("Queue").is_none());
    cx.simulate_keystrokes("enter");
    let next = pending(cx)[0];
    let at = sent_frame(&chat, next, cx);
    l.queued.push(QueuedPrompt {
        source: None,
        editable: true,
        action: next,
        text: "and rounder".into(),
        attachments: Vec::new(),
        mode: SendMode::Queue,
        queued_ms: 0,
    });
    serve_live(cx, vec![(1, l)], 4);
    assert_eq!(sent_frame(&chat, next, cx), at, "queued, with no strip");
}

#[gpui::test]
fn enter_while_the_chat_loads_sends_once_it_has(cx: &mut TestAppContext) {
    for edited in [false, true] {
        let mut cx = cx.new_app();
        let (chats, cx) = mount_split(&mut cx);
        let lives = (1..=3).map(|n| (n, live(1, ""))).collect();
        serve_live(cx, lives, 0);
        let chat = chats[0].clone();
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        // The transcripts are still on their way.
        cx.simulate_input("fix it");
        cx.simulate_keystrokes("enter");
        assert_eq!((sent(cx), text(&chat, cx).as_str()), (0, "fix it"));
        if edited {
            cx.simulate_input(" later");
        }
        for n in 1..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        // One changed since isn't what the user sent.
        let expected = if edited { (0, "fix it later") } else { (1, "") };
        assert_eq!((sent(cx), text(&chat, cx).as_str()), expected);
    }
}
