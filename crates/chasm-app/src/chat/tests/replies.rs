use super::*;

/// A reply the row carries only the start of offers to read the rest, and
/// asks for it when the button is clicked. Reading it draws all of it,
/// though the row's revision is the same, and drops the button.
#[gpui::test]
fn a_cut_reply_read_whole_is_drawn_whole(cx: &mut TestAppContext) {
    use chasm_protocol::FetchBody;
    let (chats, mut cx) = mount_split(cx);
    let cx = &mut cx;
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    let chat = chats[0].clone();
    let mut row = reply(1, "One.", chasm_model::ItemStatus::Complete);
    let full = "One.\n\nTwo.\n\nThree.";
    row.text_total = Some(full.len() as u64);
    let id = row.item.id.clone();
    serve_timeline(cx, 1, vec![row]);
    scroll_to_top(&chat, cx);
    find::tests::frames(cx);
    let parts = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| {
            (chat.rows.iter())
                .filter(|r| matches!(&r.key, RowKey::Part(_, i, _) if *i == id))
                .count()
        })
    };
    assert_eq!(parts(cx), 0);

    let at = cx.debug_bounds("load-text").expect("the button").center();
    cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
    cx.simulate_click(at, gpui::Modifiers::none());
    find::tests::frames(cx);
    let whole = output::whole_text(full.len() as u64);
    assert!(chat.read_with(cx, |chat, _| chat.outputs.loading(&id, &whole)));

    chat.update(cx, |chat, cx| {
        let req = chat.outputs.awaited(&id).expect("the rest asked for");
        let body = Ok(FetchBody::ItemContent {
            text: full.into(),
            offset: 0,
            total: full.len() as u64,
        });
        chat.output_fetched(&crate::sync::Fetched { req, body }, cx);
    });
    find::tests::frames(cx);
    assert!(cx.debug_bounds("load-text").is_none(), "button stayed");
    assert_eq!(parts(cx), 2, "the rest wasn't drawn");
}
