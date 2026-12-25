use super::*;

#[gpui::test]
fn image_styles_follow_the_session(cx: &mut TestAppContext) {
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    chats[0].update(cx, |chat, cx| {
        chat.facts = None;
        chat.style_links(false, cx);
        assert!(chat.markup.image.is_some());
        let mut f = facts(chasm_model::Harness::Codex, "/tmp/a".into());
        f.worktree = Some((
            chasm_protocol::WorktreeRef {
                project: chasm_protocol::ProjectId("p".into()),
                path: "/repo".into(),
            },
            None,
        ));
        chat.facts = Some(f);
        chat.style_links(false, cx);
        chat.facts.as_mut().unwrap().cwd = "/tmp/b".into();
        assert!(chat.style_links(false, cx));
    });
}

#[gpui::test]
fn markdown_images_in_a_reply(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("sub");
    std::fs::create_dir(&cwd).unwrap();
    let outside = dir.path().join("screen.png");
    image::RgbaImage::new(120, 60).save(&outside).unwrap();
    image::RgbaImage::new(100, 50)
        .save(cwd.join("diagram.png"))
        .unwrap();
    std::fs::write(cwd.join("broken.png"), b"broken").unwrap();
    std::fs::write(
        cwd.join("vector.svg"),
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="80"><rect width="160" height="80" fill="red"/></svg>"#,
    )
    .unwrap();
    let revealed = Rc::new(std::cell::RefCell::new(None));
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    chats[0].update(cx, |chat, cx| {
        chat.facts = Some(facts(
            chasm_model::Harness::Codex,
            cwd.display().to_string(),
        ));
        chat.style_links(false, cx);
        // Record the local target without revealing a file.
        let revealed = revealed.clone();
        let style = Rc::get_mut(&mut chat.markup).unwrap();
        let images = style.image.take().unwrap();
        style.image = Some(Rc::new(move |src, body, _| {
            let (preview, link) = images(src, body, None)?;
            let chasm_ui::inline_text::Link::Action(mut action) = link else {
                panic!("expected a local image action");
            };
            let target = action.target.clone();
            let revealed = revealed.clone();
            Rc::get_mut(&mut action).unwrap().open =
                Box::new(move |_, _| *revealed.borrow_mut() = Some(target.clone()));
            Some((preview, chasm_ui::inline_text::Link::Action(action)))
        }));
    });
    find::tests::frames(cx);
    let absolute = outside.to_str().unwrap().replace('\\', "/");
    for (i, (src, width)) in [
        ("diagram.png", Some(100.)),
        (absolute.as_str(), Some(120.)),
        ("diagram.png", Some(80.)),
        ("diagram.png", None),
        ("missing.png", None),
        ("https://example.org/a.png", None),
        ("broken.png", None),
        ("vector.svg", Some(160.)),
    ]
    .into_iter()
    .enumerate()
    {
        let before = all_renders(&chats);
        if i == 2 {
            image::RgbaImage::new(80, 40)
                .save(cwd.join("diagram.png"))
                .unwrap();
        }
        if i == 3 {
            std::fs::remove_file(cwd.join("diagram.png")).unwrap();
        }
        let alt = if i == 0 {
            "Overview".to_owned()
        } else {
            format!("Diagram {i}")
        };
        let image = format!("![{alt}]({src})");
        let outer = format!("https://example.org/details/{i}");
        let linked = i == 1 || i == 4;
        let source = if linked {
            format!("### Overview\nBefore [{image}]({outer})\nAfter")
        } else {
            format!("### Overview\n{image}\n\nAfter")
        };
        let mut row = reply(1, &source, ItemStatus::Complete);
        row.rev.n += i as u64;
        if i == 0 {
            serve_timeline(cx, 1, vec![row]);
        } else {
            timeline_delta(cx, i as u64, upsert(row));
        }
        find::tests::frames(cx);
        let size = cx.debug_bounds("markdown-image").map(|b| b.size);
        assert_eq!(size, width.map(|w| gpui::size(px(w), px(w / 2.))), "{src}");
        assert_eq!(&all_renders(&chats)[1..], &before[1..]);
        let selection = chats[0].read_with(cx, |chat, _| chat.selection.clone());
        selection.update(cx, |s, cx| {
            use chasm_ui::selectable::Pos;
            assert!(s.paragraphs().any(|(_, text)| text == "After"));
            let (key, text) = s
                .paragraphs()
                .filter(|(_, text)| text.ends_with(&alt))
                .last()
                .unwrap();
            let offset = text.len() - alt.len();
            assert_eq!(&text[..offset], if linked { "Before " } else { "" });
            s.select(
                Pos { key, offset },
                Pos {
                    key,
                    offset: text.len(),
                },
                cx,
            );
            assert_eq!(s.selected_text(), alt);
        });
        find::tests::frames(cx);
        let preview = cx.debug_bounds("markdown-image");
        let target = selection.update(cx, |s, cx| {
            let bounds = s.selection_rects()[0].1;
            if let Some(preview) = preview {
                assert_eq!(s.selection_rects().len(), 1);
                assert_eq!(bounds, preview, "only the image represents the alt");
            }
            s.clear(cx);
            bounds
        });
        find::tests::frames(cx);
        cx.simulate_click(target.center(), gpui::Modifiers::none());
        find::tests::frames(cx);
        if linked || src.starts_with("https://") {
            assert!(revealed.borrow().is_none());
            assert_eq!(
                cx.opened_url().as_deref(),
                Some(if linked { outer.as_str() } else { src })
            );
        } else if width.is_some() {
            // A shown image opens larger in the app instead.
            assert!(revealed.borrow().is_none());
            assert!(chats[0].read_with(cx, |chat, _| chat.viewer.is_some()));
            cx.simulate_keystrokes("escape");
            assert!(chats[0].read_with(cx, |chat, _| chat.viewer.is_none()));
        } else {
            assert_eq!(revealed.take().as_deref(), Some(src));
        }
    }
}

/// A reply's link to a local video keeps its text, linked, with the
/// video's card under its paragraph; a link alone in its paragraph
/// gives way to its card. The card plays the video.
#[gpui::test]
fn video_links_in_a_reply_show_cards(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    chats[0].update(cx, |chat, cx| {
        chat.facts = Some(facts(
            chasm_model::Harness::Codex,
            dir.path().display().to_string(),
        ));
        chat.style_links(false, cx);
    });
    for (n, link) in [
        "[Watch the walkthrough](<{}>) — 33 seconds.",
        "[Watch the walkthrough](<{}>)",
        "![Watch the walkthrough](walkthrough-2.mp4)",
    ]
    .into_iter()
    .enumerate()
    {
        // Each its own file, so each click is told apart.
        let video = dir.path().join(format!("walkthrough-{n}.mp4"));
        std::fs::write(&video, b"video").unwrap();
        let source = link.replace("{}", &video.display().to_string().replace('\\', "/"));
        let mut row = reply(
            1,
            &format!("Done.\n\n{source}\n\nAfter"),
            ItemStatus::Complete,
        );
        row.rev.n += n as u64;
        match n {
            0 => serve_timeline(cx, 1, vec![row]),
            _ => timeline_delta(cx, n as u64, upsert(row)),
        }
        find::tests::frames(cx);
        let card = cx.debug_bounds("markdown-video").expect(&source);
        cx.simulate_click(card.center(), gpui::Modifiers::none());
        find::tests::frames(cx);
        assert_eq!(
            cx.opened_url(),
            Some(url::Url::from_file_path(&video).unwrap().to_string()),
            "{source}"
        );
        assert!(chats[0].read_with(cx, |chat, _| chat.viewer.is_none()));
    }
}

/// A video's card read once shows again in the first frame its row
/// comes back into view, rather than after the row is drawn without
/// it. A row drawn shorter than the list measured it under a reader
/// scrolling up threw them back down, over and over.
#[gpui::test]
fn a_video_card_shows_at_once_when_its_row_scrolls_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("walkthrough.mp4");
    std::fs::write(&video, b"video").unwrap();
    let (chats, cx) = mount_split(cx);
    serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
    chats[0].update(cx, |chat, cx| {
        chat.facts = Some(facts(
            chasm_model::Harness::Codex,
            dir.path().display().to_string(),
        ));
        chat.style_links(false, cx);
    });
    let link = format!(
        "[Watch](<{}>)",
        video.display().to_string().replace('\\', "/")
    );
    let rows = std::iter::once(reply(1, &format!("Done.\n\n{link}"), ItemStatus::Complete))
        .chain((2..120).map(|n| reply(n, "a reply\n\nover\n\nlines", ItemStatus::Complete)))
        .collect();
    serve_timeline(cx, 1, rows);
    let to = |item_ix: usize, cx: &mut VisualTestContext| {
        chats[0].update(cx, |chat, cx| {
            chat.list.scroll_to(gpui::ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
    };
    to(0, cx);
    find::tests::frames(cx);
    assert!(cx.debug_bounds("markdown-video").is_some(), "read");
    let last = chats[0].read_with(cx, |chat, _| chat.rows.len() - 1);
    to(last, cx);
    find::tests::frames(cx);
    assert!(cx.debug_bounds("markdown-video").is_none(), "out of view");
    to(0, cx);
    // One frame, with no read run in it.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("markdown-video").is_some(), "kept");
}

/// An image keeps its pixels while its reply streams on past it,
/// completes and its turn ends: its row changing around the file never
/// reads the file again, which would leave its box empty until the read
/// lands.
#[gpui::test]
fn markdown_images_are_read_once_as_their_reply_settles(cx: &mut TestAppContext) {
    use super::super::attachments::{MediaReadQueue, images::local::Decoded};
    use chasm_model::{ItemBody, RunSeq, TurnId};
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("shot.png");
    image::RgbaImage::new(400, 300).save(&png).unwrap();
    let (_chats, cx) = mount_split(cx);
    serve_live(
        cx,
        vec![(1, running_live()), (2, live(1, "")), (3, live(1, ""))],
        0,
    );
    let turn = Some(TurnId {
        run: RunSeq(1),
        n: 1,
    });
    let image = format!("Here:\n\n![shot]({})", png.display());
    let mut row = reply(1, &image, ItemStatus::Streaming);
    row.item.turn = turn;
    serve_timeline(cx, 1, vec![row.clone()]);
    find::tests::frames(cx);
    let reads =
        |cx: &mut VisualTestContext| cx.update(|_, cx| MediaReadQueue::<Decoded>::started(cx));
    let shown = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| super::super::attachments::images::local::decoded_bytes(cx))
    };
    assert_eq!(reads(cx), 1);
    assert!(shown(cx) > 0);
    // The image's block settles as the next one starts, then the reply
    // completes and its turn ends.
    row.item.body = ItemBody::AssistantText {
        text: format!("{image}\n\nMore."),
        resume_at: None,
    };
    row.rev.n += 1;
    timeline_delta(cx, 1, upsert(row.clone()));
    find::tests::frames(cx);
    row.item.status = ItemStatus::Complete;
    row.rev.n += 1;
    timeline_delta(cx, 2, upsert(row.clone()));
    find::tests::frames(cx);
    serve_live(cx, vec![(1, live(1, ""))], 1);
    find::tests::frames(cx);
    assert_eq!(reads(cx), 1);
    assert!(shown(cx) > 0);
}
