use super::*;

/// A reply the row carries only the start of offers to read the rest,
/// and asks for it when the button is clicked.
#[gpui::test]
fn a_cut_reply_offers_the_rest(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let chat = chats[0].clone();
    let mut row = reply(1, "The start", chasm_model::ItemStatus::Complete);
    row.text_total = Some(5 << 20);
    let id = row.item.id.clone();
    serve_timeline(cx, 1, vec![row]);
    scroll_to_top(&chat, cx);
    find::tests::frames(cx);
    let at = cx.debug_bounds("load-text").expect("the button").center();
    cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
    cx.simulate_click(at, gpui::Modifiers::none());
    find::tests::frames(cx);
    let whole = output::whole_text(5 << 20);
    assert!(chat.read_with(cx, |chat, _| chat.outputs.loading(&id, &whole)));
}

/// Reading the rest of a cut reply draws all of it, though the row's
/// revision is the same, and drops the button.
#[gpui::test]
fn a_cut_reply_read_whole_is_drawn_whole(cx: &mut TestAppContext) {
    use chasm_protocol::{FetchBody, FetchId};
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let chat = chats[0].clone();
    let mut row = reply(1, "One.", chasm_model::ItemStatus::Complete);
    let full = "One.\n\nTwo.\n\nThree.";
    row.text_total = Some(full.len() as u64);
    let id = row.item.id.clone();
    serve_timeline(cx, 1, vec![row]);
    scroll_to_top(&chat, cx);
    find::tests::frames(cx);
    assert!(cx.debug_bounds("load-text").is_some());
    let parts = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| {
            (chat.rows.iter())
                .filter(|r| matches!(&r.key, RowKey::Part(_, i, _) if *i == id))
                .count()
        })
    };
    assert_eq!(parts(cx), 0);

    let whole = output::whole_text(full.len() as u64);
    chat.update(cx, |chat, cx| {
        chat.outputs.start(id.clone(), whole.clone(), FetchId(9));
        let body = Ok(FetchBody::ItemContent {
            text: full.into(),
            offset: 0,
            total: full.len() as u64,
        });
        chat.outputs.answered(FetchId(9), &body);
        chat.invalidate(cx);
    });
    find::tests::frames(cx);
    assert!(cx.debug_bounds("load-text").is_none(), "button stayed");
    assert_eq!(parts(cx), 2, "the rest wasn't drawn");
}

/// A reply read whole that then changes length, as one does when its
/// stream completes, is read again.
#[gpui::test]
fn a_reply_read_whole_is_read_again_when_it_changes(cx: &mut TestAppContext) {
    use chasm_protocol::{FetchBody, FetchId};
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let chat = chats[0].clone();
    let mut row = reply(1, "One.", chasm_model::ItemStatus::Streaming);
    row.text_total = Some(10);
    let id = row.item.id.clone();
    serve_timeline(cx, 1, vec![row.clone()]);
    chat.update(cx, |chat, _| {
        chat.outputs
            .start(id.clone(), output::whole_text(10), FetchId(9));
        let body = Ok(FetchBody::ItemContent {
            text: "0123456789".into(),
            offset: 0,
            total: 10,
        });
        chat.outputs.answered(FetchId(9), &body);
    });
    row.text_total = Some(20);
    row.rev.n = 2;
    row.item.status = chasm_model::ItemStatus::Complete;
    timeline_delta(cx, 1, upsert(row));
    find::tests::frames(cx);
    let now = output::whole_text(20);
    assert!(chat.read_with(cx, |chat, _| chat.outputs.loading(&id, &now)));
}

/// A plan in the transcript copies as the agent wrote it, once it is
/// whole.
#[gpui::test]
fn a_plan_copies_its_source(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let source = "# Steps  \n\n1. Read\n2. Change\n\n";
    use chasm_model::ItemStatus::{Complete, Streaming};
    for (n, status, shown) in [(1, Streaming, false), (2, Complete, true)] {
        let mut row = reply(1, "", status);
        row.item.body = chasm_model::ItemBody::Plan {
            markdown: source.into(),
        };
        serve_timeline(cx, n, vec![row]);
        scroll_to_top(&chats[usize::from(n) - 1], cx);
        find::tests::frames(cx);
        assert!(cx.debug_bounds("plan-card").is_some());
        assert_eq!(cx.debug_bounds("copy-plan").is_some(), shown);
    }
    let at = cx.debug_bounds("copy-plan").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    find::tests::frames(cx);
    let clipboard = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(clipboard.as_deref(), Some(source));
}
