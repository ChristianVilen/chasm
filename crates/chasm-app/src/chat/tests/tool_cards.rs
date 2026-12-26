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
                images: Vec::new(),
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
    scroll_to_top(&chat, cx);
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
            images: Vec::new(),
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
                images: Vec::new(),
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
    scroll_to_top(&chats[0], cx);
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

/// All of a long command can be read in its card's well, while it runs and
/// after, by wheel notches and by a trackpad's gesture, wherever in the
/// well the pointer is; past its end a new gesture moves the transcript.
#[gpui::test]
fn a_long_command_scrolls_in_its_well(cx: &mut TestAppContext) {
    use chasm_model::{ItemStatus, ToolKind, ToolOutcome, ToolResult};
    use gpui::TouchPhase::{Ended, Moved, Started};
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let chat = chats[0].clone();
    let command: String = (1..=50).map(|n| format!("echo {n}\n")).collect();
    let bash = |n: u64, output: Option<&str>| {
        let status = if output.is_some() {
            ItemStatus::Complete
        } else {
            ItemStatus::Streaming
        };
        let mut row = reply(n, "", status);
        row.item.body = ItemBody::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".into(),
            input: serde_json::json!({ "command": command }),
            result: output.map(|output| ToolResult {
                outcome: ToolOutcome::Success,
                preview: output.into(),
                full: None,
                patch: Vec::new(),
                exit_code: Some(0),
                images: Vec::new(),
            }),
            ended_ms: None,
            live_tail: None,
        };
        row
    };
    for (seq, output) in [(1, None), (2, Some("")), (3, Some("done\n"))] {
        let call = bash(1, output);
        let key = RowKey::Run(ScopeId::Main {}, call.item.id.clone());
        // Enough after it that the transcript scrolls.
        let rows = std::iter::once(call)
            .chain((2..40).map(|n| reply(n, "after", ItemStatus::Complete)))
            .collect();
        serve_timeline(cx, seq, rows);
        if seq == 1 {
            chat.update(cx, |chat, cx| chat.toggle(key.clone(), cx));
        }
        scroll_to_top(&chat, cx);
        find::tests::frames(cx);
        let well = chat.read_with(cx, |chat, _| {
            chat.wells[&(key.clone(), rows::Well::Input)].clone()
        });
        let max = well.max_offset().y;
        // Fifty lines, far more than the well is tall.
        assert!(max > well.bounds().size.height, "{output:?}: {max:?}");
        let bounds = well.bounds();
        let send = |cx: &mut VisualTestContext, position, delta, touch_phase| {
            cx.simulate_event(gpui::ScrollEvent {
                position,
                delta,
                touch_phase,
                ..Default::default()
            });
            find::tests::frames(cx);
        };
        let pixels = |dy: f32| gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy)));
        let copy = cx.debug_bounds("copy-input").expect("copy-input").center();
        let dollar = bounds.origin + gpui::point(px(12.), px(14.));
        for at in [bounds.center(), dollar, copy] {
            well.set_offset(gpui::Point::default());
            find::tests::frames(cx);
            let notch = gpui::ScrollDelta::Lines(gpui::point(0., -3.));
            send(cx, at, notch, Moved);
            let notched = well.offset().y;
            assert!(notched < px(0.), "{output:?}: no notch at {at:?}");
            send(cx, at, pixels(0.), Started);
            send(cx, at, pixels(-40.), Moved);
            assert_eq!(well.offset().y, notched - px(40.), "{output:?}: {at:?}");
            send(cx, at, pixels(-10000.), Moved);
            send(cx, at, pixels(0.), Ended);
            assert_eq!(well.offset().y, -max);
        }
        let top = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| {
                format!("{:?}", chat.list.logical_scroll_top())
            })
        };
        let before = top(cx);
        send(cx, bounds.center(), pixels(0.), Started);
        send(cx, bounds.center(), pixels(-60.), Moved);
        send(cx, bounds.center(), pixels(0.), Ended);
        assert_ne!(top(cx), before, "{output:?}: the transcript didn't scroll");
    }
}

/// What each kind of tool card draws as selectable paragraphs is what
/// find searches: the same keys, with the same text, as
/// [`ChatView::tool_paragraphs`] numbers them, bar a diff's rows.
#[gpui::test]
fn tool_cards_draw_the_paragraphs_find_searches(cx: &mut TestAppContext) {
    use chasm_model::{ItemStatus, ToolKind, ToolOutcome, ToolResult};
    use std::collections::BTreeMap;
    let result = |outcome, preview: &str| {
        Some(ToolResult {
            outcome,
            preview: preview.into(),
            full: None,
            patch: Vec::new(),
            exit_code: None,
            images: Vec::new(),
        })
    };
    let ok = |preview: &str| result(ToolOutcome::Success, preview);
    let apply_patch = chasm_codex::tools::call(&serde_json::json!({"type":"fileChange","changes":[
        {"path":"src/a.rs","kind":{"type":"update"}},
        {"path":"tests/a.rs","kind":{"type":"add"}}
    ]}))
    .unwrap();
    let edit = serde_json::json!({
        "file_path": "src/lib.rs",
        "old_string": "let a = 1;\nlet b = 2;",
        "new_string": "let a = 1;\nlet b = 3;\nlet c = 4;",
    });
    // Each call's tool, name, input, result, status and live tail.
    #[allow(clippy::type_complexity)]
    let calls: Vec<(
        &str,
        ToolKind,
        String,
        serde_json::Value,
        Option<ToolResult>,
        Option<String>,
    )> = vec![
        (
            "bash",
            ToolKind::Bash,
            "Bash".into(),
            serde_json::json!({"command": "ls\necho hi"}),
            ok("one\ntwo"),
            None,
        ),
        (
            "bash that printed nothing",
            ToolKind::Bash,
            "Bash".into(),
            serde_json::json!({"command": "true"}),
            ok(""),
            None,
        ),
        (
            "mcp",
            ToolKind::Mcp,
            "mcp__test__search".into(),
            serde_json::json!({"query": "zebra", "limit": 3}),
            ok("found it"),
            None,
        ),
        (
            "question",
            ToolKind::Other,
            "AskUserQuestion".into(),
            serde_json::json!({"questions": [
                {"question": "Which one?", "options": ["a", "b"]},
                {"question": "And then?", "options": [{"label": "c"}]},
            ]}),
            ok("a"),
            None,
        ),
        (
            "json input",
            ToolKind::Other,
            "Custom".into(),
            serde_json::json!({"nested": {"a": [1, 2]}}),
            ok("done"),
            None,
        ),
        (
            "apply_patch",
            apply_patch.kind,
            apply_patch.name,
            apply_patch.input,
            ok("src/a.rs\ntests/a.rs"),
            None,
        ),
        (
            "edit",
            ToolKind::Edit,
            "Edit".into(),
            edit.clone(),
            ok("edited"),
            None,
        ),
        (
            "failed edit",
            ToolKind::Edit,
            "Edit".into(),
            edit,
            result(ToolOutcome::Error, "no such string"),
            None,
        ),
        (
            "running",
            ToolKind::Bash,
            "Bash".into(),
            serde_json::json!({"command": "make"}),
            None,
            Some("building\nlinking".into()),
        ),
    ];
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let chat = chats[0].clone();
    for (round, (what, tool, name, input, result, live_tail)) in calls.into_iter().enumerate() {
        for (layout, under_run) in [false, true].into_iter().enumerate() {
            // Each snapshot is a subscription of its own.
            let sub = 300 + (round * 2 + layout) as u32;
            let mut row = reply(1, "", ItemStatus::Complete);
            row.item.id = chasm_model::ItemId::user("call");
            row.item.body = ItemBody::ToolCall {
                tool,
                name: name.clone(),
                input: input.clone(),
                result: result.clone(),
                ended_ms: None,
                live_tail: live_tail.clone(),
            };
            let id = row.item.id.clone();
            let mut rows = vec![row.clone()];
            // A lone call is the run's inline card; with another, the
            // open run draws each on a row of its own.
            let key = if under_run {
                RowKey::Run(ScopeId::Main {}, id.clone())
            } else {
                let mut other = reply(2, "", ItemStatus::Complete);
                other.item.id = chasm_model::ItemId::user("other");
                other.item.body = ItemBody::ToolCall {
                    tool: ToolKind::Bash,
                    name: "Bash".into(),
                    input: serde_json::json!({"command": "pwd"}),
                    result: ok("/"),
                    ended_ms: None,
                    live_tail: None,
                };
                rows.push(other);
                RowKey::Item(ScopeId::Main {}, id.clone())
            };
            serve_scope(cx, 1, ScopeId::Main {}, sub, rows);
            // A command that printed nothing has no card to open.
            let open_ok =
                !(tool == ToolKind::Bash && result.as_ref().is_some_and(|r| r.preview.is_empty()));
            // Open them, if an earlier call hasn't left them so.
            let open = |key: RowKey, cx: &mut VisualTestContext| {
                chat.update(cx, |chat, cx| {
                    if !chat.model.is_open(&key) {
                        chat.toggle(key, cx);
                    }
                })
            };
            if !under_run {
                open(RowKey::Run(ScopeId::Main {}, id.clone()), cx);
            }
            if open_ok {
                open(key.clone(), cx);
            }
            find::tests::frames(cx);
            cx.update(|window, _| window.refresh());
            find::tests::frames(cx);

            let label = format!(
                "{what} ({})",
                if under_run { "under a run" } else { "own row" }
            );
            let (drawn, expected) = chat.update(cx, |chat, cx| {
                let ix = chat
                    .rows
                    .iter()
                    .position(|row| row.key == key)
                    .unwrap_or_else(|| panic!("{label}: no row"));
                let body = chat.select_at(ix, 0).key.0;
                let drawn: BTreeMap<usize, String> = chat
                    .selection
                    .read(cx)
                    .paragraphs()
                    .filter(|((b, _), _)| *b == body)
                    .map(|((_, n), text)| (n, text.to_owned()))
                    .collect();
                let item = &row.item;
                let state = chat.call_state(item.status, result.as_ref());
                let edit = diff::Edit {
                    id: &item.id,
                    cumulative: None,
                    rev: row.rev,
                    tool,
                    input: &input,
                    result: result.as_ref(),
                };
                let (paras, _) = chat.tool_paragraphs(
                    &name,
                    &edit,
                    state,
                    live_tail.as_deref(),
                    matches!(key, RowKey::Run(..)),
                );
                let mut expected: BTreeMap<usize, Option<String>> = paras
                    .into_iter()
                    .map(|(n, _, text)| (n, Some(text)))
                    .collect();
                // The diff's rows aren't in `tool_paragraphs`.
                if matches!(tool, ToolKind::Edit | ToolKind::Write)
                    && let Some(rows) = chat
                        .diffs
                        .counts(&edit)
                        .map(|_| chat.diffs.row_count(&edit))
                {
                    for n in 2..2 + rows {
                        expected.entry(n).or_insert(None);
                    }
                }
                (drawn, expected)
            });
            assert!(!drawn.is_empty(), "{label}: nothing was drawn");
            assert_eq!(
                drawn.keys().collect::<Vec<_>>(),
                expected.keys().collect::<Vec<_>>(),
                "{label}: keys differ: {drawn:?} vs {expected:?}"
            );
            for (n, text) in &expected {
                if let Some(text) = text {
                    assert_eq!(&drawn[n], text, "{label}: paragraph {n}");
                }
            }
        }
    }
}

/// A read's images take their room at once, are asked for once their row
/// is drawn, never from a closed run, and open in the viewer. One whose
/// file can't be had keeps its box.
#[gpui::test]
fn images_a_call_read_show_under_it(cx: &mut TestAppContext) {
    use chasm_model::{ImageFrom, ToolImage, ToolKind, ToolOutcome, ToolResult};
    use chasm_protocol::{FetchBody, FetchError, FetchReq};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shot.png");
    image::RgbaImage::new(480, 320).save(&file).unwrap();
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let chat = chats[0].clone();
    let read = |n: u64| {
        let mut row = reply(n, "", ItemStatus::Complete);
        row.item.body = ItemBody::ToolCall {
            tool: ToolKind::Read,
            name: "Read".into(),
            input: serde_json::json!({"file_path": "/w/shot.png"}),
            result: Some(ToolResult {
                outcome: ToolOutcome::Success,
                preview: "[image]".into(),
                full: None,
                patch: Vec::new(),
                exit_code: None,
                images: vec![ToolImage {
                    from: ImageFrom::File {
                        path: "/w/shot.png".into(),
                    },
                    size: Some((480, 320)),
                    of: None,
                }],
            }),
            ended_ms: None,
            live_tail: None,
        };
        row
    };
    let rows = vec![read(1), read(2), reply(3, "After", ItemStatus::Complete)];
    let run = RowKey::Run(ScopeId::Main {}, rows[0].item.id.clone());
    serve_timeline(cx, 1, rows);
    find::tests::frames(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let asked = |cx: &mut VisualTestContext| -> Vec<chasm_protocol::FetchId> {
        hub.read_with(cx, |hub, _| {
            (hub.asked().iter())
                .filter(|(_, req)| matches!(req, FetchReq::ToolImage { .. }))
                .map(|(id, _)| *id)
                .collect()
        })
    };
    assert!(cx.debug_bounds("tool-images").is_none());
    assert!(asked(cx).is_empty(), "a closed run asked for its images");

    chat.update(cx, |chat, cx| chat.toggle(run, cx));
    find::tests::frames(cx);
    let boxes = |cx: &mut VisualTestContext| {
        ["tool-images", "tool-image-0", "tool-image-1"].map(|s| cx.debug_bounds(s).expect(s))
    };
    let before = boxes(cx);
    assert_eq!(before[1].top(), before[2].top());
    assert!(before[1].right() < before[2].left());
    let asks = asked(cx);
    assert_eq!(asks.len(), 2);
    let none = gpui::Modifiers::none();
    cx.simulate_click(before[1].center(), none);
    find::tests::frames(cx);
    assert!(
        cx.debug_bounds("image-picture").is_none(),
        "nothing to open"
    );

    hub.update(cx, |hub, cx| {
        let body = FetchBody::ToolImage { path: file.clone() };
        hub.answer(asks[0], Ok(body), cx);
        hub.answer(asks[1], Err(FetchError::NotFound {}), cx);
    });
    find::tests::frames(cx);
    assert_eq!(boxes(cx), before, "a preview moved as it loaded");
    assert_eq!(asked(cx).len(), 2);
    cx.simulate_click(before[2].center(), none);
    find::tests::frames(cx);
    assert!(cx.debug_bounds("image-picture").is_none(), "it is gone");
    cx.simulate_click(before[1].center(), none);
    find::tests::frames(cx);
    assert!(cx.debug_bounds("image-picture").is_some());
}

/// Has chasmd say whether devices are turned on.
fn serve_devices(enabled: bool, sub: u32, cx: &mut VisualTestContext) {
    use chasm_client::Event;
    use chasm_protocol::{DevicesSnapshot, ServerMsg, SubId, Topic, TopicSnapshot};
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let handle = hub.handle(&Topic::Devices {}).unwrap();
        let sub = SubId(sub);
        let snapshot = Box::new(DevicesSnapshot {
            enabled,
            ..DevicesSnapshot::default()
        });
        let msg = ServerMsg::Snapshot {
            sub,
            seq: 0,
            body: TopicSnapshot::Devices { snapshot },
        };
        let events = vec![
            Event::Resubscribed { handle, sub },
            Event::Topic { handle, msg },
        ];
        hub.apply_events(events, cx);
    });
    find::tests::frames(cx);
}

/// A command that used the device, and the reply that ends its turn.
fn tapped_and_told() -> (chasm_protocol::TimelineRow, chasm_protocol::TimelineRow) {
    use chasm_model::{ToolKind, ToolOutcome, ToolResult};
    let mut call = reply(1, "", chasm_model::ItemStatus::Complete);
    call.item.body = ItemBody::ToolCall {
        tool: ToolKind::Bash,
        name: "Bash".into(),
        input: serde_json::json!({ "command": "chasm device tap e12" }),
        result: Some(ToolResult {
            outcome: ToolOutcome::Success,
            preview: "[device] Tapped \"Save\".\n".into(),
            full: None,
            patch: Vec::new(),
            exit_code: None,
            images: Vec::new(),
        }),
        ended_ms: Some(1000),
        live_tail: None,
    };
    let mut last = reply(2, "Saved it.", chasm_model::ItemStatus::Complete);
    let turn = Some(chasm_model::TurnId {
        run: chasm_model::RunSeq(1),
        n: 1,
    });
    (call.item.turn, last.item.turn) = (turn, turn);
    (call, last)
}

#[gpui::test]
fn a_device_command_is_a_card_only_while_devices_are_on(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let chat = chats[0].clone();
    let (call, last) = tapped_and_told();
    let (run, said) = (call.item.id.clone(), last.item.clone());
    serve_timeline(cx, 1, vec![call.clone(), last.clone()]);
    chat.update(cx, |chat, cx| {
        chat.toggle(RowKey::Run(ScopeId::Main {}, run), cx)
    });
    find::tests::frames(cx);
    let leads = |cx: &mut VisualTestContext| {
        let moment = chat.read_with(cx, |chat, cx| chat.device_moment(&said, cx));
        (cx.debug_bounds("device-result").is_some(), moment)
    };
    // Until chasmd says, they count as off.
    assert_eq!(leads(cx), (false, None));
    serve_devices(true, 9100, cx);
    assert_eq!(leads(cx), (true, Some(1000)));
    let searched = |cx: &mut VisualTestContext| chat.read_with(cx, |c, _| c.devices.searched());
    // Drawing it again searches nothing.
    let before = searched(cx);
    chat.update(cx, |_, cx| cx.notify());
    find::tests::frames(cx);
    assert_eq!(leads(cx), (true, Some(1000)));
    assert_eq!(searched(cx), before);
    // What was done since is found.
    let mut later = call.clone();
    let ItemBody::ToolCall { ended_ms, .. } = &mut later.item.body else {
        panic!()
    };
    *ended_ms = Some(2000);
    serve_scope(cx, 1, ScopeId::Main {}, 9102, vec![later, last]);
    find::tests::frames(cx);
    assert_eq!(leads(cx).1, Some(2000));
    serve_devices(false, 9101, cx);
    assert_eq!(leads(cx), (false, None));
}

/// The devices of this machine are none of a server's: a chat there shows
/// what its commands printed, and leads nowhere.
#[gpui::test]
fn a_chat_on_a_server_leads_to_no_device_here(cx: &mut TestAppContext) {
    let (call, last) = tapped_and_told();
    let (run, said) = (call.item.id.clone(), last.item.clone());
    let (there, cx) = super::remote_files::fixture_with(live(1, ""), vec![call, last], cx);
    // Something else here follows them, and they are on.
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let _here = hub.update(cx, |hub, cx| {
        hub.acquire(chasm_protocol::Topic::Devices {}, cx)
    });
    serve_devices(true, 9100, cx);
    there.chat.update(cx, |chat, cx| {
        chat.toggle(RowKey::Run(ScopeId::Main {}, run), cx)
    });
    find::tests::frames(cx);
    let moment = (there.chat).read_with(cx, |chat, cx| chat.device_moment(&said, cx));
    assert_eq!(moment, None);
    assert!(cx.debug_bounds("device-result").is_none());
}

/// While its turn runs, a device command that ends keeps the line it ran
/// with, and folds, as any other command does. Its card shows where the user
/// opened something: the group it is in, or the call, with its output.
#[gpui::test]
fn a_device_card_never_opens_by_itself(cx: &mut TestAppContext) {
    use chasm_model::{ToolKind, ToolOutcome, ToolResult};
    let (chats, cx) = mount_split(cx);
    serve_live(cx, vec![(1, running_live())], 0);
    let chat = chats[0].clone();
    let main = || ScopeId::Main {};
    let call = |pos, command: &str, printed: Option<&str>| {
        let mut call = reply(pos, "", chasm_model::ItemStatus::Complete);
        call.rev.n = 1 + u64::from(printed.is_some());
        call.item.turn = Some(chasm_model::TurnId {
            run: chasm_model::RunSeq(1),
            n: 1,
        });
        call.item.body = ItemBody::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".into(),
            input: serde_json::json!({ "command": command }),
            result: printed.map(|printed| ToolResult {
                outcome: ToolOutcome::Success,
                preview: printed.into(),
                full: None,
                patch: Vec::new(),
                exit_code: None,
                images: Vec::new(),
            }),
            ended_ms: printed.map(|_| 1000),
            live_tail: None,
        };
        call
    };
    let filler = "A line.\n\n".repeat(120);
    let mut sub = 9200;
    let mut show = |calls: Vec<chasm_protocol::TimelineRow>, cx: &mut VisualTestContext| {
        let earlier = reply(0, &filler, chasm_model::ItemStatus::Complete);
        sub += 1;
        let rows = std::iter::once(earlier).chain(calls).collect();
        serve_scope(cx, 1, main(), sub, rows);
        find::tests::frames(cx);
        let height = chat.read_with(cx, |chat, _| chat.list.max_offset_for_scrollbar().y);
        (height, cx.debug_bounds("device-result").is_some())
    };
    let (plain, device) = ("ls", "chasm device tap e12");
    let (listed, tapped) = ("Cargo.toml\n", "[device] Tapped \"Save\".\n");
    show(Vec::new(), cx);
    serve_devices(true, 9100, cx);
    let mut steps = |command, printed, cx: &mut VisualTestContext| {
        [
            vec![call(1, command, None)],
            vec![call(1, command, Some(printed))],
            vec![call(1, command, Some(printed)), call(2, command, None)],
            vec![
                call(1, command, Some(printed)),
                call(2, command, Some(printed)),
            ],
        ]
        .map(|calls| show(calls, cx))
    };
    let expected = steps(plain, listed, cx);
    let seen = steps(device, tapped, cx);
    assert!(expected[0].0 > px(0.), "the transcript fits its viewport");
    assert_eq!(seen, expected);
    assert_eq!((seen[0], seen[2]), (seen[1], seen[3]));

    // The user opens the latest call, then closes it and opens the group.
    let ids = [1, 2].map(|n| call(n, device, None).item.id);
    let toggle = |key: RowKey, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| chat.toggle(key, cx));
        find::tests::frames(cx);
        ["device-result", "tool-output"].map(|part| cx.debug_bounds(part))
    };
    let latest = RowKey::Item(main(), ids[1].clone());
    let [Some(card), Some(output)] = toggle(latest.clone(), cx) else {
        panic!("not both the card and the output")
    };
    assert!(card.bottom() <= output.top(), "{card:?} {output:?}");
    assert_eq!(toggle(latest, cx), [None, None]);
    let group = RowKey::Run(main(), ids[0].clone());
    assert!(matches!(toggle(group, cx), [Some(_), None]));
}
