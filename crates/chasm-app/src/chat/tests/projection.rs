use super::*;

#[gpui::test]
fn incremental_reveal_matches_full_projection(cx: &mut TestAppContext) {
    use chasm_protocol::Op;
    use std::time::Duration;
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let id = ItemId::user("i450");
    let chunks = [
        "🦀cafe\u{301}日本語long",
        "word\n\n- first",
        "\n- **second**",
        "\n\n```rs\n",
        "let a = 1;\n",
        "```\n\nDone",
    ];
    let mut text = String::new();
    for n in 1..=2 {
        let chat = &chats[n - 1];
        chat.update(cx, |c, _| {
            c.reveals = reveal::Reveals::new(reveal::Mode::Fade);
            c.reveals.force_full = n == 2;
            c.reveal_clock = Some(c.frame_at);
        });
        let mut rows: Vec<_> = (1..450)
            .map(|i| reply(i, "earlier", ItemStatus::Complete))
            .collect();
        rows.push(reply(450, "", ItemStatus::Streaming));
        serve_timeline(cx, n as u8, rows);
        chat.update(cx, |c, _| {
            c.full_projections = 0;
            c.reply_projections = 0;
        });
    }
    let mut visible = 0;
    let mut changes = 0;
    let mut faded = false;
    let mut previous = None;
    let advance = |cx: &mut VisualTestContext, ms| {
        for chat in &chats[..2] {
            chat.update(cx, |c, _| {
                c.reveal_clock = Some(c.frame_at + Duration::from_millis(ms));
            });
        }
        assert!(cx.update(|window, cx| window.simulate_next_frame(cx)) > 0);
        cx.run_until_parked();
    };
    for frame in 0..24 {
        if frame < 2 * chunks.len() && frame % 2 == 0 {
            let seq = (frame / 2 + 1) as u64;
            let chunk = chunks[frame / 2];
            for n in 1..=2 {
                scope_delta(
                    cx,
                    n,
                    ScopeId::Main {},
                    200 + u32::from(n),
                    seq,
                    Op::Append {
                        id: id.clone(),
                        rev: ItemRev {
                            epoch: 1,
                            n: seq + 1,
                        },
                        base_len: text.len() as u32,
                        text: chunk.into(),
                    },
                );
            }
            text.push_str(chunk);
            let next = chats[0].read_with(cx, |c, _| {
                c.reveals
                    .shown(&id, &text, ItemStatus::Streaming)
                    .text
                    .len()
            });
            changes += usize::from(next != visible);
            visible = next;
        }
        advance(cx, 16);
        chats[0].read_with(cx, |c, cx| {
            let full = chats[1].read(cx);
            assert_eq!(c.rows, full.rows);
            assert!(c.list.is_following_tail());
            let shown = c.reveals.shown(&id, &text, ItemStatus::Streaming);
            assert_eq!(
                shown.text,
                full.reveals.shown(&id, &text, ItemStatus::Streaming).text
            );
            let fade = c.reveals.fade(&id, shown.text, c.frame_at);
            assert_eq!(fade, full.reveals.fade(&id, shown.text, full.frame_at));
            if let Some((alpha, caret)) = c.last_fade {
                assert!(!caret, "caret drawn during fade");
                assert_eq!(alpha, fade.as_ref().unwrap()[0]);
                faded |= previous.is_some_and(|(len, was)| len == shown.text.len() && alpha > was);
                previous = Some((shown.text.len(), alpha));
            }
            changes += usize::from(visible != shown.text.len());
            visible = shown.text.len();
            assert_eq!(c.full_projections, 0);
            assert_eq!(c.reply_projections, changes);
        });
    }
    assert!(faded && changes > 1 && changes < 24);
    let seq = chunks.len() as u64 + 1;
    for n in 1..=2 {
        let mut row = reply(450, &text, ItemStatus::Complete);
        row.rev.n = seq + 1;
        scope_delta(
            cx,
            n,
            ScopeId::Main {},
            200 + u32::from(n),
            seq,
            upsert(row),
        );
    }
    for ms in [100, 350] {
        advance(cx, ms);
        chats[0].read_with(cx, |c, cx| {
            assert_eq!(c.rows, chats[1].read(cx).rows);
            assert_eq!(c.full_projections, 1);
            assert!(c.rows.len() > 452);
            let shown = c.reveals.shown(&id, &text, ItemStatus::Complete);
            assert_eq!(shown.text, text);
            assert_eq!(shown.status == ItemStatus::Complete, ms == 350);
        });
    }
    chats[0].read_with(cx, |c, cx| {
        let full = chats[1].read(cx);
        assert!(c.reply_projections < 500);
        assert!(full.reply_projections > 10_000);
        eprintln!(
            "450 replies, six appends through completion: {} vs {} reply projections",
            c.reply_projections, full.reply_projections
        );
    });
}

#[gpui::test]
fn a_stalled_chat_wakes_on_append_and_stops_on_removal(cx: &mut TestAppContext) {
    use chasm_protocol::{ItemRev, Key, Op};
    use std::time::Duration;
    let (chats, cx) = mount_split(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    // A chat that waits for its messages asks for frames until its loading
    // line shows.
    for n in [2, 3] {
        serve_timeline(cx, n, Vec::new());
    }
    let chat = &chats[0];
    let frame = |cx: &mut VisualTestContext| cx.update(|window, cx| window.simulate_next_frame(cx));
    for (i, mode) in [reveal::Mode::Fade, reveal::Mode::Pace]
        .into_iter()
        .enumerate()
    {
        let row = reply(i as u64 + 1, "one ", ItemStatus::Streaming);
        let id = row.item.id.clone();
        let seq = i as u64 * 3;
        chat.update(cx, |c, _| {
            c.reveals = reveal::Reveals::new(mode);
            c.reveal_clock = Some(c.frame_at);
        });
        if i == 0 {
            serve_timeline(cx, 1, vec![row]);
        } else {
            timeline_delta(cx, seq, upsert(row));
        }
        find::tests::frames(cx);
        assert_eq!(frame(cx), 0);
        chat.update(cx, |c, _| {
            c.reveal_clock = Some(c.frame_at + Duration::from_secs(10))
        });
        let more = "two ".repeat(50);
        let text = format!("one {more}");
        timeline_delta(
            cx,
            seq + 1,
            Op::Append {
                id: id.clone(),
                rev: ItemRev { epoch: 1, n: 2 },
                base_len: 4,
                text: more,
            },
        );
        let shown = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |c, _| {
                c.reveals
                    .shown(&id, &text, ItemStatus::Streaming)
                    .text
                    .len()
            })
        };
        assert_eq!(shown(cx), 4);
        chat.update(cx, |c, _| {
            c.reveal_clock = Some(c.frame_at + Duration::from_millis(32))
        });
        assert!(frame(cx) > 0);
        cx.run_until_parked();
        assert!((5..text.len()).contains(&shown(cx)));
        timeline_delta(cx, seq + 2, Op::Remove(Key::Item { id: id.clone() }));
        frame(cx);
        cx.run_until_parked();
        assert_eq!(shown(cx), text.len());
        assert_eq!(frame(cx), 0);
    }
}
