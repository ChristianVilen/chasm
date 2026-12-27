//! Rows that change or arrive leave the row at the top of the viewport
//! where it was, unless the reader is at the bottom.

use chasm_model::{ItemBody, ItemId, ItemStatus, ScopeId};
use chasm_protocol::TimelineRow;
use gpui::{Entity, Focusable as _, ListOffset, Pixels, TestAppContext, VisualTestContext, px};

use super::find::tests::{frames, prompt, serve};
use super::model::RowKey;
use super::tests::{live, mount_split, reply, running_live, serve_live, session};
use super::{ChatView, timeline};
use crate::sync::SyncHub;

fn activate(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    frames(cx);
}

#[gpui::test]
fn switching_panes_keeps_the_last_prompt_and_placeholder_in_place(cx: &mut TestAppContext) {
    cx.update(|cx| {
        chasm_ui::theme::init(cx);
        chasm_ui::theme::set_zoom(15. / 14., cx);
    });
    let (chats, cx) = mount_split(cx);
    cx.update(|window, cx| window.set_rem_size(chasm_ui::theme::rem(cx)));
    serve_live(cx, vec![(1, live(1, "")), (2, live(1, ""))], 0);
    let mut rows = turns(0, 10);
    rows.push(prompt(20, "One more question"));
    serve(cx, rows, None);
    let position = |active: usize, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            for (i, chat) in chats.iter().take(2).enumerate() {
                let mode = if i == active {
                    super::Mode::Active
                } else {
                    super::Mode::ReadOnly
                };
                chat.update(cx, |c, cx| c.set_mode(mode, cx));
            }
            let focus = chats[active].read(cx).composer_focus(cx).unwrap();
            window.focus(&focus, cx);
        });
        frames(cx);
        let (edge, line) = chats[0].read_with(cx, |c, cx| {
            assert!(c.list.is_following_tail());
            let line = if active == 0 {
                c.editor.read(cx).offset_bounds(0).unwrap()
            } else {
                c.preview_line.take().unwrap()
            };
            (c.composer_edge.get().unwrap().top(), line)
        });
        (
            edge,
            cx.debug_bounds("prompt-bubble").unwrap().top(),
            line.origin,
            line.size.height,
        )
    };
    let focused = position(0, cx);
    assert_eq!(focused, position(1, cx));
    assert_eq!(focused, position(0, cx));
}

#[gpui::test]
fn opening_an_unread_turn_waits_for_the_timeline_and_marks_only_the_reply(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    let chat = &chats[0];
    chat.update(cx, |c, _| c.resume_transcript(None, true));
    let turn = chasm_model::TurnId {
        run: chasm_model::RunSeq(1),
        n: 2,
    };
    let mut snapshot = live(1, "");
    snapshot.state.last_turn = Some(turn);
    serve_live(cx, vec![(1, snapshot)], 0);
    activate(cx);
    let mut rows = turns(0, 2);
    for row in &mut rows[2..] {
        row.item.turn = Some(turn);
    }
    serve(cx, rows, None);
    frames(cx);
    chat.read_with(cx, |c, _| {
        assert_eq!(
            c.rows[c.away.row.unwrap()].key,
            RowKey::Item(ScopeId::Main {}, ItemId::user("i3"))
        );
    });
}

#[gpui::test]
fn returning_to_a_long_reply_keeps_following_until_jump(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    for n in 2..=3 {
        super::tests::serve_timeline(cx, n, Vec::new());
    }
    serve(cx, turns(0, 3), None);
    let chat = &chats[0];
    activate(cx);
    let boundary = |cx: &mut VisualTestContext| chat.read_with(cx, |c, _| c.away.row);
    cx.deactivate_window();
    frames(cx);
    activate(cx);
    assert_eq!(boundary(cx), None);
    upsert(cx, turns(3, 4), 8, 1);
    assert_eq!(boundary(cx), None);
    cx.deactivate_window();
    frames(cx);
    upsert(
        cx,
        vec![reply(8, &rich(4, "").repeat(40), ItemStatus::Complete)],
        9,
        2,
    );
    assert_eq!(boundary(cx), None);
    activate(cx);
    let ix = boundary(cx).unwrap();
    assert!(chat.read_with(cx, |c, _| c.list.is_following_tail()));
    let pill = cx.debug_bounds("new-messages").unwrap();
    cx.simulate_click(pill.center(), gpui::Modifiers::none());
    frames(cx);
    assert!(cx.debug_bounds("new-divider").is_some());
    assert!(cx.debug_bounds("new-messages").is_none());
    assert_eq!(
        chat.read_with(cx, |c, _| c.list.logical_scroll_top().item_ix),
        ix
    );
    cx.deactivate_window();
    frames(cx);
    activate(cx);
    assert_eq!(boundary(cx), Some(ix));
    cx.update(|window, cx| {
        let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    frames(cx);
    cx.simulate_input("hello");
    cx.simulate_keystrokes("enter");
    frames(cx);
    assert_eq!(super::tests::sent(cx), 1);
    assert_eq!(boundary(cx), None);
}

/// Once the reader has scrolled up to the "New" divider, over a first new
/// row taller than the view, the pill doesn't come back on the way down.
#[gpui::test]
fn reading_up_to_the_new_divider_retires_the_new_messages_pill(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, vec![(1, live(1, ""))], 0);
    serve(cx, turns(0, 3), None);
    let chat = &chats[0];
    activate(cx);
    cx.deactivate_window();
    frames(cx);
    let tall = "a long paragraph of the agent's report ".repeat(150);
    upsert(
        cx,
        vec![
            reply(6, &tall, ItemStatus::Complete),
            reply(7, &rich(3, "").repeat(6), ItemStatus::Complete),
        ],
        8,
        1,
    );
    activate(cx);
    assert!(chat.read_with(cx, |c, _| c.away.row.is_some()));
    let pill = |cx: &mut VisualTestContext| cx.debug_bounds("new-messages").is_some();
    assert!(pill(cx), "no pill over unread rows above");
    let scroll = |cx: &mut VisualTestContext, dy: f32| {
        let over = chat.read_with(cx, |c, _| c.list.viewport_bounds().center());
        cx.simulate_event(gpui::ScrollEvent {
            position: over,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
            ..Default::default()
        });
        frames(cx);
    };
    let divider_in_view = |cx: &mut VisualTestContext| {
        let view = chat.read_with(cx, |c, _| c.list.viewport_bounds());
        cx.debug_bounds("new-divider")
            .is_some_and(|d| d.top() >= view.top() && d.bottom() <= view.bottom())
    };
    let mut steps = 0;
    while !divider_in_view(cx) {
        scroll(cx, 200.);
        steps += 1;
        assert!(steps < 500, "never reached the divider");
    }
    assert!(!pill(cx), "the pill showed with the divider in view");
    for _ in 0..steps + 5 {
        scroll(cx, -200.);
    }
    assert!(chat.read_with(cx, |c, _| c.list.is_scrolled_to_end() == Some(true)));
    assert!(cx.debug_bounds("new-divider").is_none());
    assert!(!pill(cx), "the pill came back after the new rows were read");
}

#[gpui::test]
fn returning_mid_stream_marks_the_changed_part_and_keeps_the_reader_in_place(
    cx: &mut TestAppContext,
) {
    let (chat, cx) = scrolled_up(cx);
    activate(cx);
    let before = top(&chat, cx);
    let stream = |n, text: &str| {
        let mut row = reply(60, text, ItemStatus::Streaming);
        row.rev.n = n;
        vec![row]
    };
    upsert(cx, stream(1, "one\n\ntwo"), 61, 1);
    cx.deactivate_window();
    frames(cx);
    upsert(cx, stream(2, "one\n\ntwo more\n\nthree"), 61, 2);
    activate(cx);
    let part = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |c, _| c.away.row.map(|ix| c.rows[ix].key.clone()))
    };
    assert!(matches!(part(cx), Some(RowKey::Part(_, _, 1))));
    assert_eq!(top(&chat, cx), before);
    cx.deactivate_window();
    frames(cx);
    upsert(cx, stream(3, "one\n\ntwo more\n\nthree\n\nfour"), 61, 3);
    activate(cx);
    assert!(matches!(part(cx), Some(RowKey::Part(_, _, 3))));
    chat.update(cx, |c, cx| c.set_mode(super::Mode::ReadOnly, cx));
    chat.update(cx, |c, cx| c.set_mode(super::Mode::Active, cx));
    frames(cx);
    assert_eq!(part(cx), None);
}

/// A reply of a paragraph opening with `lead`, a list and a code block.
fn rich(t: u64, lead: &str) -> String {
    format!(
        "Turn {t}: {lead}the change touches the middleware.\n\n\
         - the limiter keys on the API key\n- unkeyed clients on their address\n\n\
         ```rust\nfn limit() -> u32 {{\n    120\n}}\n```",
    )
}

fn turns(from: u64, to: u64) -> Vec<TimelineRow> {
    (from..to)
        .flat_map(|t| {
            [
                prompt(t * 2, &format!("Question {t}")),
                reply(t * 2 + 1, &rich(t, ""), ItemStatus::Complete),
            ]
        })
        .collect()
}

/// chasmd's delta `seq` upserting `rows` into the first chat's main scope,
/// which then holds `len` items.
fn upsert(cx: &mut VisualTestContext, rows: Vec<TimelineRow>, len: u64, seq: u64) {
    use chasm_client::Event;
    use chasm_protocol::{Op, Row, ServerMsg, SubId};
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let handle = hub.read_with(cx, |hub, _| {
        hub.handle(&timeline(session(1), ScopeId::Main {})).unwrap()
    });
    let mut ops: Vec<_> = rows
        .into_iter()
        .map(|r| Op::Upsert(Box::new(Row::Item(r))))
        .collect();
    ops.push(Op::Len { len });
    let msg = ServerMsg::Delta {
        sub: SubId(201),
        seq,
        ops,
    };
    hub.update(cx, |hub, cx| {
        hub.apply_events(vec![Event::Topic { handle, msg }], cx)
    });
    frames(cx);
}

/// A chat on a 30-turn transcript, scrolled 17 px into the first row of
/// turn 20's reply.
fn scrolled_up(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, vec![(1, live(0, ""))], 0);
    serve(cx, turns(0, 30), None);
    let chat = chats[0].clone();
    chat.read_with(cx, |c, _| {
        let key = RowKey::Item(ScopeId::Main {}, ItemId::user("i41"));
        c.list.scroll_to(ListOffset {
            item_ix: c.rows.iter().position(|r| r.key == key).unwrap(),
            offset_in_item: px(17.),
        });
    });
    cx.update(|window, _| window.refresh());
    frames(cx);
    (chat, cx)
}

/// The row at the scroll top, how far into it, and its height.
fn top(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> (RowKey, Pixels, Pixels) {
    chat.read_with(cx, |c, _| {
        let top = c.list.logical_scroll_top();
        let height = c.list.bounds_for_item(top.item_ix).unwrap().size.height;
        (c.rows[top.item_ix].key.clone(), top.offset_in_item, height)
    })
}

#[gpui::test]
fn nested_reply_lists_rewrap_on_resize_and_append(cx: &mut TestAppContext) {
    let (_, cx) = mount_split(cx);
    serve_live(cx, vec![(1, live(0, ""))], 0);
    let text = "1. **Findings**\n   - Check the `session_id` before updating the active \
                tab and keep the previous selection when the reply is still loading.";
    serve(cx, vec![reply(1, text, ItemStatus::Complete)], None);
    let height = |cx: &mut VisualTestContext, width| {
        cx.simulate_resize(gpui::size(px(width), px(900.)));
        frames(cx);
        cx.debug_bounds("latest-reply").unwrap().size.height
    };
    let wide = height(cx, 2700.);
    assert!(height(cx, 915.) > wide);
    assert_eq!(height(cx, 2700.), wide);

    let mut longer = reply(
        1,
        &format!("{text}\n   - Keep `focus`."),
        ItemStatus::Complete,
    );
    longer.rev.n = 2;
    upsert(cx, vec![longer], 1, 1);
    assert!(height(cx, 2700.) > wide);
}

#[gpui::test]
fn incremental_reveals_above_and_below_keep_the_scroll_anchor(cx: &mut TestAppContext) {
    use super::reveal::{Mode, Reveals};
    use std::time::Duration;

    let (chat, cx) = scrolled_up(cx);
    let before = top(&chat, cx);
    chat.update(cx, |c, _| {
        c.reveals = Reveals::new(Mode::Pace);
        c.reveal_clock = Some(c.frame_at);
    });
    let streaming = |n, text: &str| {
        [39, 43]
            .map(|pos| {
                let mut row = reply(pos, text, ItemStatus::Streaming);
                row.rev.n = n;
                row
            })
            .into()
    };
    upsert(cx, streaming(2, "one"), 60, 1);
    upsert(cx, streaming(3, "one\n\ntwo\n\nthree\n\nfour"), 60, 2);
    let (full, len) = chat.read_with(cx, |c, _| (c.full_projections, c.rows.len()));
    for ms in [65, 200] {
        chat.update(cx, |c, cx| {
            c.reveal_clock = Some(c.frame_at + Duration::from_millis(ms));
            cx.notify();
        });
        frames(cx);
        assert_eq!(top(&chat, cx), before);
        chat.read_with(cx, |c, cx| {
            assert_eq!(c.full_projections, full);
            assert_eq!(c.rows.len(), len + if ms == 65 { 2 } else { 6 });
            assert_eq!(c.minimap.prompts, c.prompt_rows(cx));
        });
    }
}

/// The top row grows, and the replies above and below it gain rows.
#[gpui::test]
fn late_heights_leave_the_top_row_in_place(cx: &mut TestAppContext) {
    let (chat, cx) = scrolled_up(cx);
    let before = top(&chat, cx);
    let lead = "a sentence long enough to wrap the paragraph, and another after \
                it that wraps it onto a third line at least, and a third to be sure. ";
    let grown = [19, 20, 21].map(|t| {
        let text = format!("{}\n\nA later paragraph.", rich(t, lead));
        let mut row = reply(t * 2 + 1, &text, ItemStatus::Complete);
        row.rev.n = 2;
        row
    });
    upsert(cx, grown.into(), 60, 1);
    let after = top(&chat, cx);
    assert_eq!((&after.0, after.1), (&before.0, before.1));
    assert!(after.2 > before.2, "the top row didn't grow");
}

/// A turn added below moves a reader scrolled up nowhere, and one at the
/// bottom on to it.
#[gpui::test]
fn rows_added_below_move_only_a_reader_at_the_bottom(cx: &mut TestAppContext) {
    let (chat, cx) = scrolled_up(cx);
    let before = top(&chat, cx);
    upsert(cx, turns(30, 31), 62, 1);
    assert_eq!(top(&chat, cx), before);

    chat.read_with(cx, |c, _| c.list.scroll_to_end());
    cx.update(|window, _| window.refresh());
    frames(cx);
    upsert(cx, turns(31, 32), 64, 2);
    chat.read_with(cx, |c, _| {
        assert!(c.list.is_following_tail());
        assert_eq!(c.rows_in_view().unwrap().1, c.rows.len() - 1);
    });
}

fn mount_running(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, vec![(1, running_live())], 0);
    (chats[0].clone(), cx)
}

fn bash(pos: u64, rev: u64, tail: Option<&str>) -> TimelineRow {
    let mut row = reply(pos, "", ItemStatus::Complete);
    row.rev.n = rev;
    row.item.turn = Some(chasm_model::TurnId {
        run: chasm_model::RunSeq(1),
        n: 1,
    });
    row.item.body = ItemBody::ToolCall {
        tool: chasm_model::ToolKind::Bash,
        name: "Bash".into(),
        input: serde_json::json!({"command": "ls"}),
        result: None,
        live_tail: tail.map(str::to_owned),
        ended_ms: None,
    };
    row
}

fn advance(cx: &mut VisualTestContext, ms: u64) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(ms));
    cx.run_until_parked();
}

#[gpui::test]
fn live_tail_does_not_flash_when_output_arrives_just_before_completion(cx: &mut TestAppContext) {
    let (chat, cx) = mount_running(cx);
    serve(cx, vec![bash(0, 1, None)], None);
    advance(cx, 871);
    let bounds = cx.debug_bounds("tool-head").unwrap();
    let text = "one\ntwo\nthree\n";
    upsert(cx, vec![bash(0, 2, Some(text))], 1, 1);
    advance(cx, 19);
    assert_eq!(cx.debug_bounds("tool-head").unwrap(), bounds);
    assert!(cx.debug_bounds("live-tail").is_none());

    let mut done = bash(0, 3, None);
    if let ItemBody::ToolCall { result, .. } = &mut done.item.body {
        *result = Some(chasm_model::ToolResult {
            outcome: chasm_model::ToolOutcome::Success,
            preview: text.into(),
            full: None,
            patch: Vec::new(),
            exit_code: Some(0),
            images: Vec::new(),
        });
    }
    upsert(cx, vec![done], 1, 2);
    assert!(chat.read_with(cx, |chat, _| chat.live_tails.is_empty()));
    advance(cx, 300);
    assert_eq!(cx.debug_bounds("tool-head").unwrap(), bounds);
    assert!(cx.debug_bounds("live-tail").is_none());
}

#[gpui::test]
fn live_tail_remeasures_a_quiet_card_after_its_first_printed_line(cx: &mut TestAppContext) {
    let (_chat, cx) = mount_running(cx);
    serve(cx, vec![bash(0, 1, Some("\x1b[0m\n"))], None);
    advance(cx, 500);
    let bounds = cx.debug_bounds("tool-head").unwrap();
    upsert(cx, vec![bash(0, 2, Some("one\n"))], 1, 1);
    advance(cx, 299);
    assert_eq!(cx.debug_bounds("tool-head").unwrap(), bounds);
    assert!(cx.debug_bounds("live-tail").is_none());
    advance(cx, 1);
    let well = cx.debug_bounds("live-tail").unwrap();
    assert_eq!(
        cx.debug_bounds("tool-head").unwrap().top(),
        bounds.top() - well.size.height
    );
}

#[gpui::test]
fn live_tail_updates_keep_the_deadline_and_opening_is_immediate(cx: &mut TestAppContext) {
    let (chat, cx) = mount_running(cx);
    let call = bash(0, 1, Some("one\n"));
    let key = RowKey::Item(ScopeId::Main {}, call.item.id.clone());
    serve(cx, vec![call], None);
    advance(cx, 100);
    chat.update(cx, |chat, cx| chat.toggle(key.clone(), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("tool-output").is_some());
    chat.update(cx, |chat, cx| chat.toggle(key, cx));
    upsert(cx, vec![bash(0, 2, Some("one\ntwo\n"))], 1, 1);
    advance(cx, 199);
    assert!(cx.debug_bounds("live-tail").is_none());
    advance(cx, 1);
    let bounds = cx.debug_bounds("live-tail").unwrap();
    upsert(cx, vec![bash(0, 3, Some("one\ntwo\nthree\n"))], 1, 2);
    assert_eq!(cx.debug_bounds("live-tail"), Some(bounds));
}

#[gpui::test]
fn live_tail_deadlines_follow_calls_even_when_the_live_row_is_reused(cx: &mut TestAppContext) {
    let (_chat, cx) = mount_running(cx);
    let first = bash(0, 1, Some("first\n"));
    serve(cx, vec![first], None);
    advance(cx, 200);
    upsert(cx, vec![bash(1, 1, Some("second\n"))], 2, 1);
    advance(cx, 100);
    assert!(cx.debug_bounds("live-tail").is_none());
    advance(cx, 200);
    assert!(cx.debug_bounds("live-tail").is_some());
}

/// A chat whose latest reply holds three large local screenshots, at the
/// bottom and following.
fn images_at_bottom(
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, Entity<ChatView>, &mut VisualTestContext) {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        image::RgbImage::from_pixel(1200, 800, image::Rgb([40, 90, 160]))
            .save(dir.path().join(format!("{name}.png")))
            .unwrap();
    }
    let (chats, cx) = mount_split(cx);
    serve_live(cx, vec![(1, live(0, ""))], 0);
    let chat = chats[0].clone();
    chat.update(cx, |chat, cx| {
        let cwd = dir.path().display().to_string();
        chat.facts = Some(super::tests::facts(chasm_model::Harness::Codex, cwd));
        chat.style_links(false, cx);
    });
    let mut rows = turns(0, 12);
    rows.push(prompt(24, "Show me"));
    let text = "Here they are.\n\n![a](a.png)\n\nThe first.\n\n![b](b.png)\n\n\
                The second.\n\n![c](c.png)\n\nApprove the look.";
    rows.push(reply(25, text, ItemStatus::Complete));
    serve(cx, rows, None);
    frames(cx);
    (dir, chat, cx)
}

/// How far the chat's view is above its end.
fn above_end(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> f32 {
    chat.read_with(cx, |c, _| {
        let list = &c.list;
        f32::from(list.max_offset_for_scrollbar().y + list.scroll_px_offset_for_scrollbar().y)
    })
}

/// Images read as they come into view, and are let go as they leave it,
/// without moving the transcript: a trackpad scroll over them moves the
/// view by just as much, up past all of them and back down to the end.
#[gpui::test]
fn images_read_in_view_leave_a_scrolling_reader_in_place(cx: &mut TestAppContext) {
    let (_dir, chat, cx) = images_at_bottom(cx);
    assert!(chat.read_with(cx, |c, _| c.list.is_following_tail()));
    let center = chat.read_with(cx, |c, _| c.list.viewport_bounds().center());
    let mut trace = Vec::new();
    let mut scroll = |cx: &mut VisualTestContext, dy: f32| {
        cx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
            touch_phase: gpui::TouchPhase::Moved,
            ..Default::default()
        });
        // Frames go on being drawn, as for a spinner elsewhere.
        for _ in 0..3 {
            advance(cx, 16);
            cx.update(|window, _| window.refresh());
            frames(cx);
        }
        let now = above_end(&chat, cx);
        if let Some(&was) = trace.last() {
            assert_eq!(
                now - was,
                dy,
                "a scroll by {dy} moved {}: {trace:?}",
                now - was
            );
        }
        trace.push(now);
        now
    };
    scroll(cx, 4.);
    for dy in [4.; 60].into_iter().chain([40.; 40]) {
        scroll(cx, dy);
    }
    let read = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| super::attachments::images::local::decoded_bytes(cx))
    };
    assert_eq!(read(cx), 0, "the images were kept out of view");
    for dy in [-40.; 50] {
        if scroll(cx, dy) < 50. {
            break;
        }
    }
    assert!(read(cx) > 0, "the images were not read again");
}

/// A chat following the end of a 30-turn transcript whose turn runs, with
/// the glide on.
fn following(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, vec![(1, running_live())], 0);
    let chat = chats[0].clone();
    chat.update(cx, |c, _| {
        c.glide.borrow_mut().enabled = true;
        c.arriving = false;
    });
    serve(cx, turns(0, 30), None);
    assert!(chat.read_with(cx, |c, _| c.list.is_following_tail()));
    (chat, cx)
}

/// How far the glide still has to go, whether the list follows its end,
/// and the height the list is laid out at.
fn gliding(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> (f32, bool, Pixels) {
    let now = cx.executor().now();
    chat.read_with(cx, |c, _| {
        (
            c.glide.borrow().offset(now),
            c.list.is_following_tail(),
            c.list.viewport_bounds().size.height,
        )
    })
}

/// Where the row at transcript position `pos` is drawn.
fn row_top(chat: &Entity<ChatView>, cx: &mut VisualTestContext, pos: u64) -> Pixels {
    chat.read_with(cx, |c, _| {
        let key = RowKey::Item(ScopeId::Main {}, ItemId::user(&format!("i{pos}")));
        c.glide.borrow().top(&key).unwrap()
    })
}

/// Revision `rev` of the last reply, grown by `lines` paragraphs of a line
/// each.
fn grown(lines: usize, rev: u64) -> TimelineRow {
    let lead = "One more line.\n\n".repeat(lines);
    let mut row = reply(59, &rich(29, &lead), ItemStatus::Complete);
    row.rev.n = rev + 1;
    row
}

fn settle(cx: &mut VisualTestContext) {
    advance(cx, super::glide::DURATION.as_millis() as u64);
    frames(cx);
}

/// Growth at the end leaves the rows where they were, then eases them up
/// until the list ends exactly at the pane's foot, following throughout.
#[gpui::test]
fn growth_at_the_end_glides_into_view(cx: &mut TestAppContext) {
    let (chat, cx) = following(cx);
    let (_, _, pane) = gliding(&chat, cx);
    let before = row_top(&chat, cx, 58);
    let status = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |c, _| c.glide.borrow().top(&RowKey::Status).unwrap())
    };
    let foot = status(cx);
    upsert(cx, vec![grown(2, 1)], 60, 1);
    // The status line under everything stays at the pane's foot.
    assert_eq!(status(cx), foot);
    let (offset, follows, height) = gliding(&chat, cx);
    assert!(offset > 0., "{offset}");
    assert!(follows);
    assert_eq!(height, pane + px(offset));
    assert_eq!(row_top(&chat, cx, 58), before);

    advance(cx, 40);
    frames(cx);
    let midway = row_top(&chat, cx, 58);
    assert_eq!(status(cx), foot);
    assert!(
        midway < before && midway > before - px(offset),
        "{midway:?}"
    );
    assert!(gliding(&chat, cx).1);

    settle(cx);
    assert_eq!(gliding(&chat, cx), (0., true, pane));
    assert_eq!(row_top(&chat, cx, 58), before - px(offset));
    assert_eq!(status(cx), foot);
    // Settled, it asks for no more frames.
    assert_eq!(cx.update(|window, cx| window.simulate_next_frame(cx)), 0);
}

/// More growth mid-glide carries on from where the rows are, to the new
/// end, instead of queueing behind the first.
#[gpui::test]
fn growth_mid_glide_retargets_from_where_the_rows_are(cx: &mut TestAppContext) {
    let (chat, cx) = following(cx);
    let (_, _, pane) = gliding(&chat, cx);
    let start = row_top(&chat, cx, 58);
    upsert(cx, vec![grown(1, 1)], 60, 1);
    let first = gliding(&chat, cx).0;
    advance(cx, 70);
    frames(cx);
    let (left, ..) = gliding(&chat, cx);
    let shown = row_top(&chat, cx, 58);
    assert!(left > 0. && left < first, "{left}");

    upsert(cx, vec![grown(3, 2)], 60, 2);
    let (offset, follows, _) = gliding(&chat, cx);
    assert!(follows);
    assert_eq!(row_top(&chat, cx, 58), shown);
    assert!(offset > left, "{offset} {left}");

    settle(cx);
    assert_eq!(gliding(&chat, cx), (0., true, pane));
    let total = start - row_top(&chat, cx, 58);
    assert_eq!(f32::from(total), offset - left + first);
}

/// Scrolling up mid-glide ends it and leaves the end where the rows are;
/// the list stops following as for any scroll up.
#[gpui::test]
fn scrolling_mid_glide_stops_it_where_the_rows_are(cx: &mut TestAppContext) {
    let (chat, cx) = following(cx);
    let (_, _, pane) = gliding(&chat, cx);
    upsert(cx, vec![grown(2, 1)], 60, 1);
    let before = row_top(&chat, cx, 58);
    let over = chat.read_with(cx, |c, _| c.list.viewport_bounds().center());
    cx.simulate_event(gpui::ScrollEvent {
        position: over,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(30.))),
        ..Default::default()
    });
    frames(cx);
    assert_eq!(gliding(&chat, cx), (0., false, pane));
    assert_eq!(row_top(&chat, cx, 58), before + px(30.));
}

/// A jump to the end, growth past most of the pane and Reduce Motion all
/// show the end at once.
#[gpui::test]
fn jumps_large_growth_and_reduce_motion_show_the_end_at_once(cx: &mut TestAppContext) {
    let (chat, cx) = following(cx);
    let (_, _, pane) = gliding(&chat, cx);

    upsert(cx, vec![grown(60, 1)], 60, 1);
    assert_eq!(gliding(&chat, cx), (0., true, pane));

    chat.read_with(cx, |c, _| {
        c.list.scroll_to(ListOffset {
            item_ix: 10,
            offset_in_item: px(0.),
        })
    });
    cx.update(|window, _| window.refresh());
    frames(cx);
    upsert(cx, vec![grown(62, 2)], 60, 2);
    chat.update(cx, |c, cx| c.jump_to_bottom(cx));
    frames(cx);
    assert_eq!(gliding(&chat, cx), (0., true, pane));

    cx.update(|_, cx| cx.set_reduce_motion(true));
    upsert(cx, vec![grown(63, 3)], 60, 3);
    assert_eq!(gliding(&chat, cx), (0., true, pane));
}
