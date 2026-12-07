//! Rows that change or arrive leave the row at the top of the viewport
//! where it was, unless the reader is at the bottom.

use chasm_model::{ItemId, ItemStatus, ScopeId};
use chasm_protocol::TimelineRow;
use gpui::{Entity, ListOffset, Pixels, TestAppContext, VisualTestContext, px};

use super::find::tests::{frames, prompt, serve};
use super::model::RowKey;
use super::tests::{live, mount_split, reply, serve_live, session};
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
