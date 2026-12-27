//! Rows that change or arrive leave the row at the top of the viewport
//! where it was, unless the reader is at the bottom.

use chasm_model::{ItemId, ItemStatus, ScopeId};
use chasm_protocol::TimelineRow;
use gpui::{Entity, Focusable as _, ListOffset, Pixels, TestAppContext, VisualTestContext, px};

use super::find::tests::{frames, prompt, serve};
use super::model::RowKey;
use super::tests::{live, mount_split, reply, serve_live, session};
use super::{ChatView, timeline};
use crate::sync::SyncHub;

fn activate(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    frames(cx);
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
