use super::*;

#[gpui::test]
fn an_unselected_panes_chat_recedes_to_the_configured_opacity(cx: &mut TestAppContext) {
    let (host, cx) = mount(cx);
    let (left, right) = cx.update(|_, cx| {
        let host = host.read(cx);
        (host.left.clone(), host.right.clone())
    });
    let opacity = |chat: &Entity<ChatView>, cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, cx| chat.opacity(cx))
    };
    assert_eq!(opacity(&left, cx), 1.);
    assert_eq!(opacity(&right, cx), 0.62);
    cx.update(|_, cx| cx.set_global(crate::style::InactivePaneOpacity(1.)));
    assert_eq!(opacity(&right, cx), 1.);
    cx.update(|_, cx| cx.set_global(crate::style::InactivePaneOpacity(0.3)));
    assert_eq!(opacity(&right, cx), 0.3);
    assert_eq!(opacity(&left, cx), 1.);
}

#[gpui::test]
fn a_new_model_name_is_told_once(cx: &mut TestAppContext) {
    let (host, cx) = mount(cx);
    let chat = cx.update(|_, cx| host.read(cx).left.clone());
    // The models Claude lists, which name the one it runs.
    let mut snapshot = live(0, "");
    snapshot.state = crate::subagents::fixtures::claude_live();
    serve_live(cx, vec![(1, snapshot)], 0);
    let told = Rc::new(std::cell::Cell::new(0));
    let _sub = cx.update(|_, cx| {
        let told = told.clone();
        cx.subscribe(&chat, move |_, _: &ModelChanged, _| {
            told.set(told.get() + 1)
        })
    });
    let choose = |model: &str, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| {
            chat.facts = Some(Facts {
                harness: chasm_model::Harness::Claude,
                approvals: chasm_model::ApprovalMode::default(),
                run_approvals: None,
                model: Some(model.into()),
                mode: None,
                effort: None,
                defaults: Default::default(),
                blank: false,
                side_chat_of: None,
                harnesses: Vec::new(),
                other_account: None,
                last_harness: None,
                project: None,
                project_name: None,
                worktree: None,
                place: None,
                cwd: String::new(),
                worktrees: Vec::new(),
                setup: None,
            });
            chat.tell_model(cx);
        })
    };
    choose("claude-opus-5-5", cx);
    assert_eq!(told.get(), 1);
    assert_eq!(
        cx.update(|_, cx| chat.read(cx).model_name(cx)).as_deref(),
        Some("Opus 5.5")
    );
    // The same name again tells nothing.
    choose("claude-opus-5-5", cx);
    assert_eq!(told.get(), 1);
    choose("claude-haiku-5-5", cx);
    assert_eq!(told.get(), 2);
}

#[gpui::test]
fn construction_leaves_focus_where_it_is(cx: &mut TestAppContext) {
    let (host, cx) = mount(cx);
    cx.run_until_parked();
    cx.update(|window, cx| {
        let host = host.read(cx);
        assert!(host.focus.is_focused(window));
        assert!(host.left.read(cx).composer_focus(cx).is_some());
        assert!(host.right.read(cx).composer_focus(cx).is_none());
    });
}

#[gpui::test]
fn leaving_active_saves_the_draft_now(cx: &mut TestAppContext) {
    let (host, cx) = mount(cx);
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
    cx.run_until_parked();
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

#[gpui::test]
fn closing_an_active_chat_saves_its_draft_now(cx: &mut TestAppContext) {
    let (_host, cx) = mount(cx);
    let later = Instant::now() + SAVE_DELAY;
    let chat = cx.update(|window, cx| {
        Actions::global(cx).update(cx, |a, cx| {
            let empty = chasm_protocol::Draft {
                attachments: Vec::new(),
                rev: chasm_protocol::DraftRev(1),
                text: String::new(),
            };
            a.live_draft(session(3), &empty, cx);
            a.edited(session(3), "typed then closed", cx);
        });
        cx.new(|cx| ChatView::new(session(3), Mode::Active, window, cx))
    });
    let due = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            Actions::global(cx)
                .read(cx)
                .draft(session(3))
                .and_then(|d| d.due())
        })
    };
    assert!(due(cx).is_some_and(|d| d >= later));
    // The host lets go of the active chat without changing its mode.
    drop(chat);
    // Dropped entities are released once an update ends.
    cx.update(|_, _| {});
    assert!(due(cx).is_some_and(|d| d <= Instant::now()));
}
