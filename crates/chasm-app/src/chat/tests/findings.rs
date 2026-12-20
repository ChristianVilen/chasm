//! Watch finding cards in the transcript: where they show and paging
//! older ones in.

use chasm_protocol::{FetchBody, FetchReq, FindingId};

use super::*;
use crate::chat::findings::tests::card;

fn at(mut row: chasm_protocol::TimelineRow, at_ms: i64) -> chasm_protocol::TimelineRow {
    row.item.at_ms = at_ms;
    row
}

fn prompt(pos: u64, at_ms: i64) -> chasm_protocol::TimelineRow {
    let mut row = at(reply(pos, "", ItemStatus::Complete), at_ms);
    row.item.body = ItemBody::UserMessage {
        text: format!("prompt {pos}"),
        attachments: Vec::new(),
        action: None,
        source: None,
        steers: None,
    };
    row
}

/// The chat's rows, as names: `p<n>`/`r<n>` for the prompt or reply at
/// `n`, `f<id>` for a card, `status`.
fn keys(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<String> {
    chat.read_with(cx, |chat, cx| {
        let hub = chat.hub.read(cx);
        let main = timeline_view(hub, &chat.main);
        (chat.rows.iter())
            .filter_map(|r| match &r.key {
                RowKey::Finding(id) => Some(format!("f{}", id.0)),
                RowKey::Status => Some("status".into()),
                RowKey::Item(ScopeId::Main {}, id) => {
                    let row = main.and_then(|m| m.get(id))?;
                    let kind = match row.item.body {
                        ItemBody::UserMessage { .. } => "p",
                        _ => "r",
                    };
                    Some(format!("{kind}{}", row.pos.0))
                }
                _ => None,
            })
            .collect()
    })
}

#[gpui::test]
fn a_card_arriving_mid_reply_keeps_its_place_by_time(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, vec![(1, running_live())], 0);
    let reply_at = |text: &str, status, n| {
        let mut row = at(reply(2, text, status), 200);
        row.rev.n = n;
        row
    };
    serve_timeline(
        cx,
        1,
        vec![prompt(1, 100), reply_at("Look", ItemStatus::Streaming, 1)],
    );
    let mut l = running_live();
    // One found while the reply streams, one between the prompt and it.
    l.findings = vec![card(1, 150, 1), card(2, 300, 1)];
    serve_live(cx, vec![(1, l.clone())], 1);
    find::tests::frames(cx);
    assert_eq!(keys(&chats[0], cx), ["p1", "f1", "r2", "f2", "status"]);
    // The reply grows in place.
    let grown = reply_at("Looking at the lexer", ItemStatus::Streaming, 2);
    timeline_delta(cx, 1, upsert(grown));
    find::tests::frames(cx);
    assert_eq!(keys(&chats[0], cx), ["p1", "f1", "r2", "f2", "status"]);
    // Once the turn is over, the next prompt goes below them both.
    let mut idle = live(2, "");
    idle.findings = l.findings;
    serve_live(cx, vec![(1, idle)], 2);
    timeline_delta(cx, 2, upsert(reply_at("Done.", ItemStatus::Complete, 3)));
    timeline_delta(cx, 3, upsert(prompt(3, 400)));
    find::tests::frames(cx);
    assert_eq!(keys(&chats[0], cx), ["p1", "f1", "r2", "f2", "p3"]);
}

#[gpui::test]
fn cards_at_one_time_follow_their_prompt_by_id(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    let mut l = live(1, "");
    l.findings = vec![card(1, 50, 1), card(2, 100, 1), card(3, 100, 1)];
    serve_live(cx, vec![(1, l)], 0);
    serve_timeline(
        cx,
        1,
        vec![prompt(1, 100), at(reply(2, "a", ItemStatus::Complete), 100)],
    );
    find::tests::frames(cx);
    assert_eq!(keys(&chats[0], cx), ["f1", "p1", "r2", "f2", "f3"]);
}

#[gpui::test]
fn a_reconnect_shows_each_card_once(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    let mut l = live(1, "");
    l.findings = vec![card(1, 100, 1), card(2, 200, 1)];
    serve_live(cx, vec![(1, l.clone())], 0);
    serve_timeline(cx, 1, vec![prompt(1, 10)]);
    find::tests::frames(cx);
    assert_eq!(keys(&chats[0], cx), ["p1", "f1", "f2"]);
    // Connected again, chasmd's snapshot has one more.
    l.findings.push(card(3, 300, 1));
    serve_live_on(cx, vec![(1, l)], 0, 1);
    serve_scope(cx, 1, ScopeId::Main {}, 1201, vec![prompt(1, 10)]);
    find::tests::frames(cx);
    assert_eq!(keys(&chats[0], cx), ["p1", "f1", "f2", "f3"]);
}

#[gpui::test]
fn older_cards_page_in_while_the_transcript_reaches_them(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    let mut l = live(1, "");
    l.findings = vec![card(10, 300, 3), card(11, 400, 1)];
    l.findings_older = true;
    serve_live(cx, vec![(1, l)], 0);
    serve_timeline(cx, 1, vec![prompt(1, 10)]);
    find::tests::frames(cx);
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let asked = |cx: &mut VisualTestContext| {
        hub.read_with(cx, |hub, _| {
            (hub.asked().iter())
                .filter_map(|(id, req)| match req {
                    FetchReq::WatchFindings { before, .. } => Some((*id, before.map(|b| b.0))),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    let pages = asked(cx);
    assert_eq!(pages.iter().map(|p| p.1).collect::<Vec<_>>(), [Some(10)]);
    hub.update(cx, |hub, cx| {
        let body = FetchBody::WatchFindings {
            findings: vec![card(9, 200, 1), card(8, 100, 1)],
            more: false,
        };
        hub.answer(pages[0].0, Ok(body), cx)
    });
    find::tests::frames(cx);
    assert_eq!(keys(&chats[0], cx), ["p1", "f8", "f9", "f10", "f11"]);
    // None remain: nothing more is asked.
    assert_eq!(asked(cx).len(), 1);
}

#[gpui::test]
fn cards_after_an_ended_turn_go_below_its_footer(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    let turn = chasm_model::TurnId {
        run: chasm_model::RunSeq(1),
        n: 1,
    };
    let mut l = live(1, "");
    l.state.last_turn = Some(turn);
    l.state.last_turn_end = Some(chasm_model::TurnEnd {
        turn,
        outcome: chasm_model::TurnOutcome::Completed {},
        since_ms: 100,
        at_ms: 200,
    });
    // Two found while the turn ran, one after its reply, and two after
    // it ended.
    l.findings = vec![
        card(1, 150, 1),
        card(4, 180, 1),
        card(2, 300, 1),
        card(3, 400, 1),
    ];
    serve_live(cx, vec![(1, l)], 0);
    let mut p = prompt(1, 100);
    p.item.turn = Some(turn);
    let mut r = at(reply(2, "Done.", ItemStatus::Complete), 170);
    r.item.turn = Some(turn);
    serve_timeline(cx, 1, vec![p, r]);
    find::tests::frames(cx);
    // The footer, with the turn's actions and time, ends the turn, with
    // what was found before the turn ended above it; the later cards
    // follow it as rows of their own, by time.
    assert_eq!(
        keys(&chats[0], cx),
        ["p1", "f1", "r2", "f4", "status", "f2", "f3"]
    );
}

#[gpui::test]
fn and_n_more_opens_the_card_with_every_item(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    let mut trimmed = card(1, 100, 3);
    trimmed.more = 2;
    let mut l = live(1, "");
    l.findings = vec![trimmed];
    serve_live(cx, vec![(1, l)], 0);
    serve_timeline(cx, 1, vec![prompt(1, 10)]);
    find::tests::frames(cx);
    let more = cx.debug_bounds("finding-1-more").expect("and 2 more");
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    find::tests::frames(cx);
    // It asks for this card in full, the newest before the next ID.
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let asked: Vec<_> = hub.read_with(cx, |hub, _| {
        (hub.asked().iter())
            .filter_map(|(id, req)| match req {
                FetchReq::WatchFindings {
                    before: Some(before),
                    limit: 1,
                    watch: Some(_),
                    ..
                } => Some((*id, before.0)),
                _ => None,
            })
            .collect()
    });
    assert_eq!(asked.iter().map(|a| a.1).collect::<Vec<_>>(), [2]);
    hub.update(cx, |hub, cx| {
        let body = FetchBody::WatchFindings {
            findings: vec![card(1, 100, 5)],
            more: false,
        };
        hub.answer(asked[0].0, Ok(body), cx)
    });
    find::tests::frames(cx);
    assert!(cx.debug_bounds("finding-1-more").is_none());
    let held = chats[0].read_with(cx, |chat, _| {
        chat.findings.get(FindingId(1)).map(|c| c.items.len())
    });
    assert_eq!(held, Some(5));
}
