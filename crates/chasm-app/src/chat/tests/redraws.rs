use super::*;

#[gpui::test]
fn a_keystroke_draws_only_its_own_chat(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let before = all_renders(&chats);
    assert!(
        before.iter().all(|&n| n > 0),
        "a chat never drew: {before:?}"
    );

    let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
    for (at, key) in "abc".char_indices() {
        editor.update(cx, |editor, cx| {
            editor.replace_range(at..at, &key.to_string(), cx)
        });
        cx.run_until_parked();
    }
    let after = all_renders(&chats);
    assert!(after[0] >= before[0] + 3, "typing didn't draw its chat");
    assert_eq!(after[1..], before[1..], "typing drew the other chats");
}

#[gpui::test]
fn typing_paints_the_context_ring_without_building_it(cx: &mut TestAppContext) {
    use meta::tests::{BUILDS, PAINTS};
    let (chats, cx) = mount_split(cx);
    let state = chasm_model::LiveState {
        context: Some(chasm_model::ContextUsage {
            tokens: Some(42_000),
            window: Some(200_000),
            ..Default::default()
        }),
        ..chasm_model::LiveState::default()
    };
    let lives = (1..=3).map(|n| {
        let snapshot = chasm_protocol::LiveSnapshot {
            state: state.clone(),
            ..live(1, "")
        };
        (n, snapshot)
    });
    serve_live(cx, lives.collect(), 0);
    let count = || (PAINTS.with(Cell::get), BUILDS.with(Cell::get));
    let (painted, built) = count();
    assert!(painted > 0 && built > 0, "no ring painted");

    let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
    for (at, key) in "abc".char_indices() {
        editor.update(cx, |editor, cx| {
            editor.replace_range(at..at, &key.to_string(), cx)
        });
        cx.run_until_parked();
    }
    let (paints, builds) = count();
    assert!(paints >= painted + 3, "typing didn't paint the ring");
    assert_eq!(builds, built, "typing rebuilt the ring SVG");
}

#[gpui::test]
fn a_saved_draft_draws_no_chat(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
    editor.update(cx, |editor, cx| editor.replace_range(0..0, "typed", cx));
    cx.run_until_parked();
    let before = all_renders(&chats);

    // The save goes out once typing pauses, and chasmd's `Live` comes
    // back with the saved draft.
    cx.executor().advance_clock(SAVE_DELAY * 2);
    cx.run_until_parked();
    serve_live(cx, vec![(1, live(2, "typed"))], 1);
    assert_eq!(all_renders(&chats), before, "a saved draft drew a chat");

    // What a chat shows of its session's actions draws it alone.
    cx.update(|_, cx| Actions::global(cx).update(cx, |a, cx| a.dismiss_notice(session(2), cx)));
    cx.run_until_parked();
    assert_eq!(all_renders(&chats), before, "a no-op drew a chat");
    let state = chasm_model::LiveState {
        last_turn_error: Some("failed".into()),
        ..chasm_model::LiveState::default()
    };
    serve_live(
        cx,
        vec![(
            2,
            chasm_protocol::LiveSnapshot {
                state,
                ..live(1, "")
            },
        )],
        1,
    );
    let after = all_renders(&chats);
    assert!(
        after[1] > before[1],
        "a changed `Live` didn't draw its chat"
    );
    assert_eq!((after[0], after[2]), (before[0], before[2]));
}

#[gpui::test]
fn a_conflicting_draft_draws_its_chat(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
    editor.update(cx, |editor, cx| editor.replace_range(0..0, "mine", cx));
    cx.run_until_parked();
    let before = all_renders(&chats);

    // Another client's draft arrives before this one is saved.
    serve_live(cx, vec![(1, live(2, "theirs"))], 1);
    let conflict = cx.update(|_, cx| {
        let actions = Actions::global(cx).read(cx);
        actions
            .draft(session(1))
            .is_some_and(|d| d.conflict().is_some())
    });
    assert!(conflict, "no conflict");
    let after = all_renders(&chats);
    assert!(after[0] > before[0], "the conflict didn't draw its chat");
    assert_eq!(after[1..], before[1..]);
}

#[gpui::test]
fn a_chat_kept_from_its_cache_keeps_its_ink(cx: &mut TestAppContext) {
    let (split, chats, cx) = mount_split_host(cx);
    // The second chat shows its dock, where a running turn shimmers.
    chats[1].update(cx, |chat, cx| chat.set_mode(Mode::Suspended, cx));
    let running = chasm_model::LiveState {
        turn: chasm_model::TurnState::Running {
            turn: chasm_model::TurnId {
                run: chasm_model::RunSeq(1),
                n: 1,
            },
            cause: chasm_model::TurnCause::Prompt {
                action: None,
                message: None,
            },
            since_ms: 0,
            work: chasm_model::WorkClock::start(0),
        },
        ..chasm_model::LiveState::default()
    };
    let working = chasm_protocol::LiveSnapshot {
        state: running,
        ..live(1, "")
    };
    serve_live(
        cx,
        vec![(1, live(1, "")), (2, working), (3, live(1, ""))],
        0,
    );
    let scopes: Vec<EntityId> = std::iter::once(split.entity_id())
        .chain(chats.iter().map(Entity::entity_id))
        .collect();
    let shimmers =
        |cx: &mut VisualTestContext| cx.update(|_, cx| crate::icons::tests::shimmers(&scopes, cx));
    assert_eq!(shimmers(cx), 1, "the working line doesn't shimmer");

    // Typing in the first chat draws the host and that chat alone.
    let drawn = renders(&chats[1]);
    let editor = chats[0].read_with(cx, |chat, _| chat.editor.clone());
    editor.update(cx, |editor, cx| editor.replace_range(0..0, "a", cx));
    cx.run_until_parked();
    assert_eq!(renders(&chats[1]), drawn, "typing drew the working chat");
    assert_eq!(shimmers(cx), 1, "the working chat's shimmer was lost");
}
