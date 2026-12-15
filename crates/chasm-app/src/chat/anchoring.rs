//! Rows that change or arrive leave the row at the top of the viewport
//! where it was, unless the reader is at the bottom.

use chasm_model::{ItemBody, ItemId, ItemStatus, ScopeId};
use chasm_protocol::TimelineRow;
use gpui::{Entity, ListOffset, Pixels, TestAppContext, VisualTestContext, px};

use super::find::tests::{frames, prompt, serve};
use super::model::RowKey;
use super::tests::{live, mount_split, reply, running_live, serve_live, session};
use super::{ChatView, timeline};
use crate::sync::SyncHub;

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
        image::RgbImage::from_pixel(2400, 1600, image::Rgb([40, 90, 160]))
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

/// A chat at the end of a 30-turn transcript, where the user just sent a
/// prompt whose row has arrived: its index.
fn sent(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext, usize) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, vec![(1, live(0, ""))], 0);
    serve(cx, turns(0, 30), None);
    let chat = chats[0].clone();
    assert!(chat.read_with(cx, |c, _| c.list.is_following_tail()));
    chat.update(cx, |c, cx| c.follow_sent(cx));
    frames(cx);
    upsert(cx, vec![prompt(60, "Question 30")], 61, 1);
    frames(cx);
    let ix = chat.read_with(cx, |c, _| {
        let key = RowKey::Item(ScopeId::Main {}, ItemId::user("i60"));
        c.rows.iter().position(|r| r.key == key).unwrap()
    });
    (chat, cx, ix)
}

/// How far row `ix`'s top is below the view's top.
fn row_top(chat: &Entity<ChatView>, cx: &mut VisualTestContext, ix: usize) -> Pixels {
    chat.read_with(cx, |c, _| {
        let row = c.list.bounds_for_item(ix).expect("the row is laid out");
        row.top() - c.list.viewport_bounds().top()
    })
}

/// The reply to the sent prompt, `paragraphs` long and streaming.
fn growing(paragraphs: u64) -> TimelineRow {
    let text = (0..paragraphs)
        .map(|p| format!("Paragraph {p} of the reply, which goes on for a while."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut row = reply(61, &text, ItemStatus::Streaming);
    row.rev.n = paragraphs + 1;
    row
}

/// A sent prompt is held near the top of the view while its reply fills
/// the room below it, then the transcript follows the reply from where it
/// stands, the prompt moving up no faster than the reply grows.
#[gpui::test]
fn a_sent_prompt_is_held_at_the_top_until_its_reply_fills_the_view(cx: &mut TestAppContext) {
    let (chat, cx, ix) = sent(cx);
    assert!(chat.read_with(cx, |c, _| c.pinned()));
    let held = row_top(&chat, cx, ix);
    // As a jump from the minimap leaves it: its bubble a margin below the top.
    let gap = chat.read_with(cx, |c, _| {
        super::rows::row_gap(c.rows[ix].gap).to_pixels(chasm_ui::tokens::REM)
    });
    assert_eq!(held + gap, super::minimap::JUMP_MARGIN);

    // The newest prompt's bubble, drawn last, and how far the rows reach
    // past the view.
    let bubble = |cx: &mut VisualTestContext| cx.debug_bounds("prompt-bubble").map(|b| b.top());
    let content =
        |cx: &mut VisualTestContext| chat.read_with(cx, |c, _| c.list.max_offset_for_scrollbar().y);
    let mut was = (bubble(cx), content(cx));
    let mut handed = None;
    for paragraphs in 1..60 {
        upsert(cx, vec![growing(paragraphs)], 62, paragraphs + 1);
        let Some(top) = bubble(cx) else {
            // Scrolled out of view at the top.
            break;
        };
        let now = (Some(top), content(cx));
        if chat.read_with(cx, |c, _| c.pinned()) {
            assert_eq!(row_top(&chat, cx, ix), held, "the prompt moved while held");
            assert_eq!(now.0, was.0);
        } else {
            handed.get_or_insert(paragraphs);
            assert!(chat.read_with(cx, |c, _| c.list.is_following_tail()));
            let (now_top, was_top) = (top, was.0.unwrap());
            assert!(now_top <= was_top, "the prompt went down at the handoff");
            let grew = now.1 - was.1;
            assert!(
                was_top - now_top <= grew,
                "the prompt jumped {:?} for {grew:?} of reply",
                was_top - now_top,
            );
        }
        was = now;
    }
    let handed = handed.expect("the reply never took over");
    assert!(handed > 3, "it handed off at once, at {handed}");
    // Following, the reply's end is at the view's end.
    chat.read_with(cx, |c, _| {
        assert_eq!(c.rows_in_view().unwrap().1, c.rows.len() - 1);
    });
}

/// Scrolled up while held, the reader stays where they scrolled to as the
/// reply grows, and the pill back to the end shows; back at the end, the
/// prompt is held again.
#[gpui::test]
fn scrolling_up_lets_a_held_prompt_go(cx: &mut TestAppContext) {
    let (chat, cx, _) = sent(cx);
    upsert(cx, vec![growing(2)], 62, 2);
    let center = chat.read_with(cx, |c, _| c.list.viewport_bounds().center());
    cx.simulate_event(gpui::ScrollEvent {
        position: center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(300.))),
        ..Default::default()
    });
    frames(cx);
    assert!(!chat.read_with(cx, |c, _| c.pinned()));
    assert!(!chat.read_with(cx, |c, _| c.list.is_following_tail()));
    let before = top(&chat, cx);
    for paragraphs in 3..30 {
        upsert(cx, vec![growing(paragraphs)], 62, paragraphs + 1);
    }
    assert_eq!(top(&chat, cx), before);
    advance(cx, super::follow::PILL_DELAY.as_millis() as u64);
    assert!(cx.debug_bounds("jump-to-bottom").is_some());

    // The reply hasn't filled the room left for it: back at the end, the
    // prompt is held again where it was.
    cx.simulate_event(gpui::ScrollEvent {
        position: center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-10_000.))),
        ..Default::default()
    });
    frames(cx);
    assert!(chat.read_with(cx, |c, _| c.pinned()));
    assert!(cx.debug_bounds("jump-to-bottom").is_none());
}
