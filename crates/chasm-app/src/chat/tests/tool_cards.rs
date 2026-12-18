use super::*;

/// A bash card's copy buttons: the command as run, and the whole
/// output, read first where the well shows only its start.
#[gpui::test]
fn copy_buttons_copy_the_command_and_the_whole_output(cx: &mut TestAppContext) {
    use chasm_model::{RunSeq, SpoolFile, SpoolPos, ToolKind, ToolOutcome, ToolResult};
    use output::{CopyOf, Copying};
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let chat = chats[0].clone();
    let command = "printf 'a\\n' \\\n  | cat\necho two";
    let full = SpoolPos {
        run: RunSeq(1),
        file: SpoolFile::Out,
        offset: 0,
        len: 21,
    };
    let row = {
        let mut row = reply(1, "", chasm_model::ItemStatus::Complete);
        row.item.body = ItemBody::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".into(),
            input: serde_json::json!({ "command": command }),
            result: Some(ToolResult {
                outcome: ToolOutcome::Success,
                preview: "line 1\n".into(),
                full: Some(full.clone()),
                patch: Vec::new(),
                exit_code: None,
            }),
            ended_ms: None,
            live_tail: None,
        };
        row
    };
    let id = row.item.id.clone();
    serve_timeline(cx, 1, vec![row]);
    chat.update(cx, |chat, cx| {
        chat.toggle(RowKey::Run(ScopeId::Main {}, id.clone()), cx)
    });
    chat.update(cx, |chat, _| chat.list.scroll_by(px(-10000.)));
    find::tests::frames(cx);
    // Each button shows once the pointer is on what it copies.
    let click = |over: &'static str, selector: &'static str, cx: &mut VisualTestContext| {
        let on = cx.debug_bounds(over).expect(over).center();
        cx.simulate_mouse_move(on, None, gpui::Modifiers::none());
        find::tests::frames(cx);
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.simulate_click(at, gpui::Modifiers::none());
        find::tests::frames(cx);
    };
    let clipboard = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
    };
    let copying = |of: CopyOf, cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| chat.copying(&of).cloned())
    };
    let answer = |body, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| {
            let req = chat.outputs.awaited(&id).expect("the output asked for");
            chat.output_fetched(&crate::sync::Fetched { req, body }, cx);
        });
        find::tests::frames(cx);
    };
    let open = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| {
            chat.model
                .is_open(&RowKey::Run(ScopeId::Main {}, id.clone()))
        })
    };

    click("tool-head", "copy-command", cx);
    assert_eq!(clipboard(cx).as_deref(), Some(command));
    assert_eq!(
        copying(CopyOf::Command(id.clone()), cx),
        Some(Copying::Copied)
    );
    assert!(open(cx), "copying the command closed the card");

    // Only the preview is here: the rest is read, then all of it
    // copied. A read that fails says so, and copies nothing.
    click("tool-output", "copy-output", cx);
    assert_eq!(
        copying(CopyOf::Output(id.clone()), cx),
        Some(Copying::Loading(full.clone()))
    );
    answer(Err(chasm_protocol::FetchError::NotFound {}), cx);
    assert_eq!(
        copying(CopyOf::Output(id.clone()), cx),
        Some(Copying::Failed)
    );
    assert_eq!(clipboard(cx).as_deref(), Some(command));

    // Another try reads it again.
    click("tool-output", "copy-output", cx);
    assert_eq!(
        copying(CopyOf::Output(id.clone()), cx),
        Some(Copying::Loading(full.clone()))
    );
    let whole = "line 1\nline 2\nline 3\n";
    answer(
        Ok(chasm_protocol::FetchBody::ItemContent {
            text: whole.into(),
            offset: 0,
            total: whole.len() as u64,
        }),
        cx,
    );
    assert_eq!(clipboard(cx).as_deref(), Some("line 1\nline 2\nline 3"));
    assert_eq!(
        copying(CopyOf::Output(id.clone()), cx),
        Some(Copying::Copied)
    );
    // The well shows all of it now, as Show full output would have.
    chat.update(cx, |chat, cx| chat.invalidate(cx));
    find::tests::frames(cx);
    assert!(
        chat.read_with(cx, |chat, _| chat.outputs.get(&id, &full).is_some()),
        "the output read was dropped"
    );
    // The button said so, then went back to Copy.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    find::tests::frames(cx);
    assert_eq!(copying(CopyOf::Output(id.clone()), cx), None);
}

/// A trackpad pull past the transcript's bottom stretches it and
/// springs back, and the transcript still follows what arrives.
#[gpui::test]
fn a_pull_past_the_bottom_springs_back_and_keeps_following(cx: &mut TestAppContext) {
    use gpui::TouchPhase::{Ended, Moved, Started};
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let rows = |last: &str| {
        (1..40)
            .map(|n| reply(n, "a reply", chasm_model::ItemStatus::Complete))
            .chain([reply(40, last, chasm_model::ItemStatus::Complete)])
            .collect()
    };
    serve_timeline(cx, 1, rows("streaming"));
    find::tests::frames(cx);
    let resting = chats[0].read_with(cx, |chat, _| chat.list.viewport_bounds());
    let center = resting.center();
    let following = |cx: &mut VisualTestContext| {
        chats[0].read_with(cx, |chat, _| chat.list.is_following_tail())
    };
    let stretch = |cx: &mut VisualTestContext| {
        chats[0].read_with(cx, |chat, _| chat.bounce.borrow().offset())
    };
    assert!(following(cx));
    let send = |cx: &mut VisualTestContext, phase, dy: f32| {
        cx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
            touch_phase: phase,
            ..Default::default()
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        find::tests::frames(cx);
    };
    // A slow pull up leaves the tail in packets under a pixel.
    let top = |cx: &mut VisualTestContext| {
        chats[0].read_with(cx, |chat, _| chat.list.logical_scroll_top())
    };
    let at_tail = top(cx);
    send(cx, Started, 0.);
    for _ in 0..4 {
        send(cx, Moved, 0.5);
    }
    assert!(!following(cx), "a slow pull didn't leave the tail");
    assert_ne!(top(cx), at_tail);
    // Up into the transcript, then back down past its end.
    send(cx, Moved, 200.);
    assert!(!following(cx));
    for _ in 0..8 {
        send(cx, Moved, -60.);
    }
    assert!(stretch(cx) < 0., "no stretch: {}", stretch(cx));
    assert!(following(cx), "the stretch stopped following");
    // The list reports its viewport where the stretch draws it; the
    // edge shadows keep to where it sits.
    let (viewport, sits) = chats[0].read_with(cx, |chat, _| {
        (chat.list.viewport_bounds(), chat.bounce.borrow().bounds())
    });
    assert!(viewport.origin.y < resting.origin.y, "{viewport:?}");
    assert_eq!(sits, resting);
    send(cx, Ended, 0.);
    for _ in 0..60 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        find::tests::frames(cx);
    }
    assert_eq!(stretch(cx), 0.);
    assert!(following(cx));
    // The animation stopped asking for frames.
    assert_eq!(cx.update(|window, cx| window.simulate_next_frame(cx)), 0);

    // The reply streams on.
    serve_timeline(cx, 1, rows(&"more lines\n\n".repeat(40)));
    find::tests::frames(cx);
    assert!(following(cx));
    let end = chats[0].read_with(cx, |chat, _| chat.list.is_scrolled_to_end());
    assert_eq!(end, Some(true), "the new row is out of view");
}

/// A click on an edit's line opens its file there in the viewer, and
/// one with the platform's modifier opens it there in the editor; a
/// removed line opens at the line now where it was.
#[gpui::test]
fn clicking_an_edit_line_opens_its_file_at_the_line(cx: &mut TestAppContext) {
    use chasm_model::{Hunk, ToolKind, ToolOutcome, ToolResult};
    use std::cell::RefCell;
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let mut row = reply(1, "", chasm_model::ItemStatus::Complete);
    row.item.body = ItemBody::ToolCall {
        tool: ToolKind::Edit,
        name: "Edit".into(),
        input: serde_json::json!({"file_path": "src/lib.rs"}),
        result: Some(ToolResult {
            outcome: ToolOutcome::Success,
            preview: String::new(),
            full: None,
            patch: vec![Hunk {
                old_start: 10,
                new_start: 12,
                lines: vec!["-gone".into(), "+kept".into(), " same".into()],
            }],
            exit_code: None,
        }),
        ended_ms: None,
        live_tail: None,
    };
    let key = RowKey::Run(ScopeId::Main {}, row.item.id.clone());
    serve_timeline(cx, 1, vec![row]);
    chats[0].update(cx, |chat, cx| {
        chat.facts = Some(facts(chasm_model::Harness::Claude, "/w".into()));
        chat.toggle(key.clone(), cx);
    });
    find::tests::frames(cx);
    type Opened = Vec<(&'static str, std::path::PathBuf, Option<u32>)>;
    let opened: Rc<RefCell<Opened>> = Rc::default();
    let (viewed, edited) = (opened.clone(), opened.clone());
    cx.update(|_, cx| {
        cx.subscribe(&chats[0], move |_, e: &ViewFile, _| {
            viewed.borrow_mut().push(("view", e.path.clone(), e.line))
        })
        .detach();
        cx.subscribe(&chats[0], move |_, e: &EditFile, _| {
            edited.borrow_mut().push(("edit", e.path.clone(), e.line))
        })
        .detach();
    });
    let well = chats[0].read_with(cx, |chat, _| {
        chat.wells[&(key.clone(), rows::Well::Input)].bounds()
    });
    let rows = 3.;
    let at = |row: f32| {
        gpui::point(
            well.origin.x + px(40.),
            well.origin.y + well.size.height * ((row + 0.5) / rows),
        )
    };
    cx.simulate_click(at(0.), gpui::Modifiers::none());
    cx.simulate_click(at(2.), gpui::Modifiers::none());
    let secondary = cx.update(|_, cx| gpui::Modifiers::secondary_key(cx));
    cx.simulate_click(at(1.), secondary);
    let path = std::path::PathBuf::from("/w/src/lib.rs");
    assert_eq!(
        *opened.borrow(),
        [
            ("view", path.clone(), Some(12)),
            ("view", path.clone(), Some(13)),
            ("edit", path, Some(12)),
        ]
    );
}

/// An edit's line wider than the card scrolls into view sideways,
/// with the wheel moved sideways over its well, and a long edit down;
/// a short one doesn't move.
#[gpui::test]
fn a_long_edit_line_scrolls_sideways(cx: &mut TestAppContext) {
    use chasm_model::{Hunk, ToolKind, ToolOutcome, ToolResult};
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let edit = |n: u8, line: String| {
        let mut row = reply(n.into(), "", chasm_model::ItemStatus::Complete);
        row.item.body = ItemBody::ToolCall {
            tool: ToolKind::Edit,
            name: "Edit".into(),
            input: serde_json::json!({"file_path": "/w/lib.rs"}),
            result: Some(ToolResult {
                outcome: ToolOutcome::Success,
                preview: String::new(),
                full: None,
                patch: vec![Hunk {
                    old_start: 1,
                    new_start: 1,
                    lines: (n == 1)
                        .then(|| (0..100).map(|i| format!("+line {i}")))
                        .into_iter()
                        .flatten()
                        .chain(["-a".into(), format!("+{line}")])
                        .collect(),
                }],
                exit_code: None,
            }),
            ended_ms: None,
            live_tail: None,
        };
        row
    };
    let long = edit(1, format!("let long = \"{}\";", "x".repeat(2000)));
    // A reply between keeps the edits in cards of their own.
    let between = reply(2, "between", chasm_model::ItemStatus::Complete);
    let short = edit(3, "b".into());
    let keys = [&long, &short].map(|r| RowKey::Run(ScopeId::Main {}, r.item.id.clone()));
    // Enough after them that the transcript scrolls.
    let rows = [long, between, short]
        .into_iter()
        .chain((4..40).map(|n| reply(n, "after", chasm_model::ItemStatus::Complete)))
        .collect();
    serve_timeline(cx, 1, rows);
    for key in &keys {
        chats[0].update(cx, |chat, cx| chat.toggle(key.clone(), cx));
    }
    // Up from the tail it follows, so the transcript can move down.
    chats[0].update(cx, |chat, _| chat.list.scroll_by(px(-10000.)));
    find::tests::frames(cx);
    let handle = |key: &RowKey, cx: &mut VisualTestContext| {
        chats[0].read_with(cx, |chat, _| {
            chat.wells[&(key.clone(), rows::Well::Input)].clone()
        })
    };
    let (wide, narrow) = (handle(&keys[0], cx), handle(&keys[1], cx));
    assert!(wide.max_offset().x > px(1000.), "{:?}", wide.max_offset());
    assert_eq!(narrow.max_offset().x, px(0.));
    // A tall one still scrolls down its length.
    assert!(wide.max_offset().y > px(1000.), "{:?}", wide.max_offset());

    let bounds = wide.bounds();
    cx.simulate_event(gpui::ScrollEvent {
        position: bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-300.), px(-10.))),
        ..Default::default()
    });
    find::tests::frames(cx);
    assert_eq!(wide.offset(), gpui::point(px(-300.), px(0.)));

    // A gesture that starts over the well stays with it past its end,
    // through its momentum, and the transcript doesn't move.
    find::tests::frames(cx);
    let bounds = wide.bounds();
    let top = |cx: &mut VisualTestContext| {
        chats[0].read_with(cx, |chat, _| {
            format!("{:?}", chat.list.logical_scroll_top())
        })
    };
    let before = top(cx);
    let max = wide.max_offset();
    let send = |cx: &mut VisualTestContext, phase, dy: f32| {
        cx.simulate_event(gpui::ScrollEvent {
            position: bounds.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
            touch_phase: phase,
            ..Default::default()
        });
        find::tests::frames(cx);
    };
    use gpui::TouchPhase::{Ended, Moved, Started};
    send(cx, Started, 0.);
    for _ in 0..4 {
        send(cx, Moved, -(f32::from(max.y) / 2.));
    }
    assert_eq!(wide.offset().y, -max.y);
    send(cx, Ended, 0.);
    for _ in 0..3 {
        send(cx, Moved, -200.);
    }
    assert_eq!(wide.offset().y, -max.y);
    assert_eq!(top(cx), before, "the transcript took the gesture");
    let stretch = chats[0].read_with(cx, |chat, _| chat.bounce.borrow().offset());
    assert_eq!(stretch, 0., "the transcript stretched under the well");

    // A gesture that starts with the well unable to move that way
    // belongs to the transcript.
    send(cx, Started, 0.);
    send(cx, Moved, -200.);
    send(cx, Ended, 0.);
    assert_ne!(top(cx), before, "the transcript didn't scroll");
    assert_eq!(wide.offset().y, -max.y);
}
