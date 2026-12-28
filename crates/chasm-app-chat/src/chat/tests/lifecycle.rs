use super::*;

#[gpui::test]
fn leaving_active_saves_the_draft_now(cx: &mut TestAppContext) {
    let (host, mut cx) = mount(cx);
    let cx = &mut cx;
    let (left, right) = cx.update(|_, cx| {
        let host = host.read(cx);
        (host.left.clone(), host.right.clone())
    });
    let due = |cx: &mut VisualTestContext, s: SessionId| {
        cx.update(|_, cx| Actions::global(cx).read(cx).draft(s).and_then(|d| d.due()))
    };
    // Not saved early: due a full delay after the edits, however long
    // the test takes to get here.
    let later = Instant::now() + SAVE_DELAY;
    cx.update(|_, cx| {
        Actions::global(cx).update(cx, |a, cx| {
            // chasmd's drafts, which edits are saved against.
            let empty = chasm_protocol::Draft {
                attachments: Vec::new(),
                rev: chasm_protocol::DraftRev(1),
                text: String::new(),
            };
            a.live_draft(session(1), &empty, cx);
            a.live_draft(session(2), &empty, cx);
            a.edited(session(1), "left draft", cx);
            a.edited(session(2), "right draft", cx);
        })
    });
    assert!(due(cx, session(1)).is_some_and(|d| d >= later));

    // Passive changes save nothing early.
    right.update(cx, |chat, cx| chat.set_mode(Mode::Suspended, cx));
    right.update(cx, |chat, cx| chat.set_mode(Mode::ReadOnly, cx));
    assert!(due(cx, session(2)).is_some_and(|d| d >= later));

    // Switching which chat is active saves the one left behind.
    left.update(cx, |chat, cx| chat.set_mode(Mode::ReadOnly, cx));
    right.update(cx, |chat, cx| chat.set_mode(Mode::Active, cx));
    assert!(due(cx, session(1)).is_some_and(|d| d <= Instant::now()));
    assert!(due(cx, session(2)).is_some_and(|d| d >= later));
    cx.run_until_parked_with_frame();
    cx.update(|window, cx| {
        assert!(
            host.read(cx).focus.is_focused(window),
            "a mode change moved focus"
        );
        assert!(left.read(cx).composer_focus(cx).is_none());
        assert!(right.read(cx).composer_focus(cx).is_some());
        assert!(left.read(cx).editor.read(cx).is_read_only());
        assert!(!right.read(cx).editor.read(cx).is_read_only());
        // Both drafts are kept.
        let actions = Actions::global(cx);
        let actions = actions.read(cx);
        assert_eq!(actions.draft(session(1)).unwrap().text(), "left draft");
        assert_eq!(actions.draft(session(2)).unwrap().text(), "right draft");
    });
}

/// What the agent does isn't known once its machine is away: the turn's row
/// says what was last known, and runs on once every view is current again.
#[gpui::test]
fn a_lost_connection_stops_the_working_row(cx: &mut TestAppContext) {
    let (_, mut cx) = mount_split(cx);
    let cx = &mut cx;
    serve_live(
        cx,
        vec![(1, running_live()), (2, live(1, "")), (3, live(1, ""))],
        0,
    );
    for n in 1..=3 {
        serve_timeline(cx, n, Vec::new());
    }
    cx.run_until_parked_with_frame();
    assert!(cx.debug_bounds("working").is_some());

    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let gone = chasm_client::ConnState::Disconnected;
        hub.apply_events(vec![chasm_client::Event::State(gone)], cx)
    });
    cx.run_until_parked_with_frame();
    assert!(
        cx.debug_bounds("working").is_some(),
        "it may be back at once"
    );
    cx.advance_clock(std::time::Duration::from_secs(5));
    cx.run_until_parked_with_frame();
    assert!(cx.debug_bounds("working").is_none());
    assert!(cx.debug_bounds("was-working").is_some());
}
