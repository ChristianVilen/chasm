use super::*;
use chasm_client::ConnState;
use chasm_client::Event;
use chasm_core::channel::Channel;
use gpui::{Modifiers, TestAppContext, point, size};

#[gpui::test]
fn browser_split_places_the_page_on_the_requested_side(cx: &mut TestAppContext) {
    struct Preview(Direction);
    impl Render for Preview {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().w(px(1000.)).h(px(600.)).child(split_layout(
                self.0,
                divider::SHARE,
                None,
                div().debug_selector(|| "chat".into()),
                div().debug_selector(|| "browser".into()),
            ))
        }
    }

    let (preview, cx) = cx.add_window_view(|_, _| Preview(Direction::Right));
    for (direction, x, y, width, height) in [
        (Direction::Right, 550., 0., 450., 600.),
        (Direction::Left, 0., 0., 450., 600.),
        (Direction::Up, 0., 0., 1000., 270.),
        (Direction::Down, 0., 330., 1000., 270.),
    ] {
        preview.update(cx, |view, cx| {
            view.0 = direction;
            cx.notify();
        });
        cx.run_until_parked();
        let browser = cx.debug_bounds("browser").unwrap();
        let chat = cx.debug_bounds("chat").unwrap();
        assert_eq!(
            browser,
            Rect::new(point(px(x), px(y)), size(px(width), px(height)))
        );
        assert!(!browser.intersects(&chat));
        assert_eq!(
            browser.union(&chat),
            Rect::new(point(px(0.), px(0.)), size(px(1000.), px(600.)))
        );
    }
}

#[gpui::test]
fn fractional_drags_leave_no_seams_in_the_shade(cx: &mut TestAppContext) {
    cx.update(|cx| {
        chasm_editor::init(cx);
        SyncHub::init_offline(cx);
    });
    let (pane, cx) =
        cx.add_window_view(|w, cx| Browser::new(format!("{:026}", 1).parse().unwrap(), w, cx));
    for scale in [1., 2.] {
        cx.simulate_scale_factor_change(scale);
        // Rounding the start and height independently can leave a gap
        // (0.4 + 0.4) or shade a row twice (0.6 + 0.6).
        for fraction in [0.6, 0.4] {
            let offset = px(fraction / scale);
            pane.update(cx, |b, cx| {
                b.mode = Mode::Frozen {
                    frame: Frame::new(1, 1, vec![255; 4], br#"{"width":300,"height":200}"#)
                        .unwrap(),
                    size: size(px(300.), px(200.)),
                    drag: Some((
                        point(px(40.), px(60.) + offset),
                        point(px(110.), px(113.) + offset * 2.),
                    )),
                    crop: None,
                };
                cx.notify();
            });
            cx.run_until_parked();
            let mut shade = cx.update(|window, _| {
                window
                    .painted_quads()
                    .into_iter()
                    .filter(|q| {
                        q.background.as_solid()
                            == Some(style::alpha(style::annotate_veil(), 0.42).into())
                    })
                    .map(|q| q.bounds)
                    .collect::<Vec<_>>()
            });
            assert_eq!(shade.len(), 4);
            shade.sort_by_key(|bounds| bounds.top());
            for side in &shade[1..3] {
                assert_eq!(shade[0].bottom(), side.top());
                assert_eq!(side.bottom(), shade[3].top());
            }
        }
    }
}

#[gpui::test]
fn rejected_crop_releases_the_pointer(cx: &mut TestAppContext) {
    cx.update(|cx| {
        chasm_editor::init(cx);
        SyncHub::init_offline(cx);
    });
    let (pane, cx) =
        cx.add_window_view(|w, cx| Browser::new(format!("{:026}", 1).parse().unwrap(), w, cx));
    pane.update(cx, |b, cx| {
        b.mode = Mode::Frozen {
            frame: Frame::new(
                1,
                1,
                vec![255; 4],
                br#"{"width":600,"height":400,"elements":[]}"#,
            )
            .unwrap(),
            size: size(px(600.), px(400.)),
            drag: None,
            crop: None,
        };
        cx.notify();
    });
    cx.run_until_parked();
    let p = pane.read_with(cx, |b, _| b.bounds.get().origin);
    cx.simulate_mouse_down(
        p + point(px(10.), px(10.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        p + point(px(30.), px(30.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    pane.read_with(cx, |b, _| {
        assert!(matches!(b.mode, Mode::Frozen { drag: None, .. }))
    });
}

#[gpui::test]
fn comment_keeps_the_draft_and_retries_only_after_refusal(cx: &mut TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    let owner: SessionId = format!("{:026}", 1).parse().unwrap();
    let hub = cx.update(|cx| {
        chasm_editor::init(cx);
        let hub = SyncHub::init_offline(cx);
        Actions::init(cx);
        attachments::init(
            ChannelPaths::new(Channel::parse("dev-notes").unwrap(), home.path(), 501),
            cx,
        );
        hub.update(cx, |h, cx| {
            h.apply_events(vec![Event::DaemonReady, Event::State(ConnState::Ready)], cx)
        });
        Actions::global(cx).update(cx, |a, cx| a.edited(owner, "unfinished", cx));
        hub
    });
    let (pane, cx) = cx.add_window_view(|w, cx| Browser::new(owner, w, cx));
    for cancel in [true, false] {
        let frame = Frame::new(600, 400, vec![255; 600*400*4],
            br#"{"width":600,"height":400,"elements":[{"bounds":[20,20,50,48],"selector":"button"}]}"#
        ).unwrap();
        let image = frame.image.clone();
        pane.update(cx, |b, cx| {
            b.mode = Mode::Frozen {
                frame,
                size: size(px(600.), px(400.)),
                drag: None,
                crop: None,
            };
            cx.notify();
        });
        cx.run_until_parked();
        let origin = pane.read_with(cx, |b, _| b.bounds.get().origin);
        cx.simulate_mouse_down(
            origin + point(px(10.), px(10.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            origin + point(px(160.), px(80.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_keystrokes("f i x enter g a p");
        pane.read_with(cx, |b, cx| assert_eq!(b.editor.read(cx).text(), "fix\ngap"));
        if cancel {
            assert!(cx.update(|w, _| w.has_image_atlas_entry(&image)));
            cx.simulate_keystrokes("escape");
            assert!(!cx.update(|w, _| w.has_image_atlas_entry(&image)));
            pane.read_with(cx, |b, cx| {
                assert!(matches!(b.mode, Mode::Live));
                assert_eq!(Actions::global(cx).read(cx).prompts.all(owner).count(), 0);
            });
        }
    }
    for reject in [true, false] {
        cx.simulate_keystrokes(chasm_editor::secondary!("enter"));
        cx.simulate_keystrokes(chasm_editor::secondary!("enter"));
        cx.run_until_parked();
        let action_id = pane.read_with(cx, |b, cx| {
            let actions = Actions::global(cx).read(cx);
            let prompts = actions.prompts.all(owner).collect::<Vec<_>>();
            assert_eq!(prompts.len(), 1, "{:?}", b.error);
            let sent = prompts[0];
            assert!(hub.read(cx).acted().iter().any(|(id,action)|*id==sent.id &&
                matches!(action,Action::Send {session, attachments, consumes_draft_rev:None,from:None,..}
                    if *session==owner && *attachments==sent.attachments)));
            assert_eq!(sent.mode, SendMode::Queue);
            // The text is the comment alone; the layout rides on the crop.
            assert_eq!(sent.text, "fix\ngap");
            assert!(matches!(
                &sent.attachments[..],
                [chasm_model::Attachment::Image {
                    width: 150,
                    height: 70,
                    layout: Some(layout),
                    ..
                }] if layout.contains("button") && chasm_model::browser_note::is_layout(layout)
            ));
            assert_eq!(actions.draft(owner).unwrap().text(), "unfinished");
            sent.id
        });
        let result = if reject {
            ActResult::Rejected {
                reason: Rejection::RunUnavailable {},
            }
        } else {
            ActResult::Done {
                created: None,
                draft_rev: None,
            }
        };
        hub.update(cx, |h, cx| {
            h.apply_events(vec![Event::Ack { action_id, result }], cx)
        });
        cx.run_until_parked();
        if !reject {
            assert!(cx.update(|w, cx| pane.read(cx).focus.is_focused(w)));
        }
        pane.read_with(cx, |b, cx| {
            if reject {
                assert!(b.error.is_some());
                assert_eq!(b.editor.read(cx).text(), "fix\ngap");
                assert_eq!(Actions::global(cx).read(cx).prompts.all(owner).count(), 0);
            } else {
                assert!(matches!(b.mode, Mode::Live));
            }
        });
    }
}

/// A pane on `owner`'s chat, connected, with a frozen 600 × 400 page.
fn frozen_pane<'a>(
    owner: SessionId,
    home: &std::path::Path,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Browser>,
    Entity<SyncHub>,
    &'a mut gpui::VisualTestContext,
) {
    let hub = cx.update(|cx| {
        chasm_editor::init(cx);
        bind_keys(cx);
        let hub = SyncHub::init_offline(cx);
        Actions::init(cx);
        attachments::init(
            ChannelPaths::new(Channel::parse("dev-notes").unwrap(), home, 501),
            cx,
        );
        hub.update(cx, |h, cx| {
            h.apply_events(vec![Event::DaemonReady, Event::State(ConnState::Ready)], cx)
        });
        hub
    });
    let (pane, cx) = cx.add_window_view(|w, cx| Browser::new(owner, w, cx));
    freeze_pane(&pane, cx);
    (pane, hub, cx)
}

fn freeze_pane(pane: &Entity<Browser>, cx: &mut gpui::VisualTestContext) {
    let frame = Frame::new(
        600,
        400,
        vec![255; 600 * 400 * 4],
        br#"{"width":600,"height":400,"elements":[{"bounds":[20,20,50,48],"selector":"button"}]}"#,
    )
    .unwrap();
    pane.update(cx, |b, cx| {
        b.page = Some("localhost:5173/usage".into());
        b.mode = Mode::Frozen {
            frame,
            size: size(px(600.), px(400.)),
            drag: None,
            crop: None,
        };
        cx.notify();
    });
    cx.run_until_parked();
}

fn mark(
    pane: &Entity<Browser>,
    from: (f32, f32),
    to: (f32, f32),
    cx: &mut gpui::VisualTestContext,
) {
    let origin = pane.read_with(cx, |b, _| b.bounds.get().origin);
    let at = |(x, y): (f32, f32)| origin + point(px(x), px(y));
    cx.simulate_mouse_down(at(from), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at(to), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn kept_notes_go_together_numbered_in_one_prompt(cx: &mut TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    let owner: SessionId = format!("{:026}", 1).parse().unwrap();
    let (pane, hub, cx) = frozen_pane(owner, home.path(), cx);
    // Add note needs words, as Send does.
    mark(&pane, (10., 10.), (160., 80.), cx);
    cx.simulate_keystrokes("alt-enter");
    pane.read_with(cx, |b, _| {
        assert_eq!(b.error.as_deref(), Some("Write a comment first."));
        assert!(b.notes.notes.is_empty());
    });
    cx.simulate_keystrokes("o n e alt-enter");
    pane.read_with(cx, |b, cx| {
        assert_eq!(b.notes.notes.len(), 1);
        assert!(b.notes.open);
        assert!(matches!(
            b.mode,
            Mode::Frozen {
                crop: None,
                drag: None,
                ..
            }
        ));
        assert_eq!(b.editor.read(cx).text(), "");
        assert_eq!(b.notes.notes[0].frame, b.epoch);
    });
    mark(&pane, (300., 200.), (400., 260.), cx);
    cx.simulate_keystrokes("t w o alt-enter");
    // Leaving keeps them, folded, for the live page.
    cx.simulate_keystrokes("escape");
    pane.read_with(cx, |b, _| {
        assert!(matches!(b.mode, Mode::Live));
        assert_eq!(b.notes.notes.len(), 2);
        assert!(!b.notes.open);
    });
    // Marked again, the earlier notes have no pin: the page may have
    // changed since.
    freeze_pane(&pane, cx);
    pane.read_with(cx, |b, _| {
        assert!(b.notes.notes.iter().all(|n| n.frame != b.epoch))
    });
    mark(&pane, (20., 300.), (120., 360.), cx);
    cx.simulate_keystrokes("t h r e e");
    pane.update(cx, |b, _| b.page = Some("localhost:5173/invoices".into()));
    cx.simulate_keystrokes(chasm_editor::secondary!("enter"));
    cx.run_until_parked();
    let action_id = pane.read_with(cx, |b, cx| {
        let actions = Actions::global(cx).read(cx);
        let prompts = actions.prompts.all(owner).collect::<Vec<_>>();
        assert_eq!(prompts.len(), 1, "{:?}", b.error);
        let sent = prompts[0];
        assert_eq!(sent.mode, SendMode::Queue);
        assert_eq!(
            sent.text,
            "3 notes on localhost:5173/usage\n\n1. one\n2. two\n3. (/invoices) three"
        );
        let sizes: Vec<_> = (sent.attachments.iter())
            .map(|a| match a {
                chasm_model::Attachment::Image {
                    width,
                    height,
                    layout: Some(_),
                    ..
                } => (*width, *height),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(sizes, [(150, 70), (100, 60), (100, 60)]);
        sent.id
    });
    hub.update(cx, |h, cx| {
        h.apply_events(
            vec![Event::Ack {
                action_id,
                result: ActResult::Done {
                    created: None,
                    draft_rev: None,
                },
            }],
            cx,
        )
    });
    cx.run_until_parked();
    pane.read_with(cx, |b, _| {
        assert!(matches!(b.mode, Mode::Live));
        assert!(b.notes.notes.is_empty());
    });
}

#[gpui::test]
fn removed_notes_come_back_and_closing_with_notes_asks(cx: &mut TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    let owner: SessionId = format!("{:026}", 1).parse().unwrap();
    let (pane, _, cx) = frozen_pane(owner, home.path(), cx);
    for (n, word) in ["a l p h a", "b e t a", "g a m m a"].iter().enumerate() {
        let y = 10. + 100. * n as f32;
        mark(&pane, (10., y), (100., y + 50.), cx);
        cx.simulate_keystrokes(word);
        cx.simulate_keystrokes("alt-enter");
    }
    let removed = Rc::new(Cell::new(0));
    cx.update(|_, cx| {
        let removed = removed.clone();
        cx.subscribe(&pane, move |_, NotesRemoved(n), _| removed.set(*n))
            .detach()
    });
    let texts = |cx: &mut gpui::VisualTestContext| {
        pane.read_with(cx, |b, _| {
            b.notes
                .notes
                .iter()
                .map(|n| n.text.clone())
                .collect::<Vec<_>>()
        })
    };
    // The keys move between rows, edit one and remove another.
    pane.update_in(cx, |b, w, cx| b.show_notes(w, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    pane.read_with(cx, |b, _| {
        assert_eq!(b.notes.editing, Some(b.notes.notes[1].id))
    });
    cx.simulate_keystrokes("backspace backspace backspace o t a enter");
    assert_eq!(texts(cx), ["alpha", "bota", "gamma"]);
    cx.simulate_keystrokes("down enter x escape");
    assert_eq!(texts(cx), ["alpha", "bota", "gamma"]);
    cx.simulate_keystrokes("up backspace");
    assert_eq!(texts(cx), ["alpha", "gamma"]);
    assert_eq!(removed.get(), 1);
    pane.update(cx, |b, cx| b.restore_notes(cx));
    assert_eq!(texts(cx), ["alpha", "bota", "gamma"]);
    // Closing with notes kept asks first; asked, it closes.
    let closed = Rc::new(Cell::new(false));
    cx.update(|_, cx| {
        let closed = closed.clone();
        cx.subscribe(&pane, move |_, _: &Close, _| closed.set(true))
            .detach()
    });
    pane.update(cx, |b, cx| b.close(cx));
    assert!(!closed.get());
    pane.read_with(cx, |b, _| assert!(b.confirm_close));
    pane.update(cx, |b, cx| b.close(cx));
    assert!(closed.get());
}

#[gpui::test]
fn the_card_keeps_room_for_itself_within_a_prompt(cx: &mut TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    let owner: SessionId = format!("{:026}", 1).parse().unwrap();
    let (pane, _, cx) = frozen_pane(owner, home.path(), cx);
    for n in 0..notes::MAX_NOTES {
        let x = 10. + 25. * n as f32;
        mark(&pane, (x, 10.), (x + 20., 50.), cx);
        cx.simulate_keystrokes("n alt-enter");
    }
    // The last note can only be sent: one prompt takes 20.
    pane.read_with(cx, |b, _| {
        assert_eq!(b.notes.notes.len(), notes::MAX_NOTES - 1);
        assert_eq!(b.sending_count(), notes::MAX_NOTES);
    });
}

#[gpui::test]
fn agent_browser_requests_reveal_the_pane_without_replacing_work(cx: &mut TestAppContext) {
    cx.update(|cx| {
        chasm_editor::init(cx);
        SyncHub::init_offline(cx);
    });
    let (pane, cx) =
        cx.add_window_view(|w, cx| Browser::new(format!("{:026}", 1).parse().unwrap(), w, cx));
    let url = chasm_protocol::BrowserUrl::try_from("http://localhost:5173/".to_owned()).unwrap();
    pane.update(cx, |b, cx| {
        b.collapsed = true;
        assert_eq!(b.split, Direction::Right);
        b.request(Some(url.clone()), Some(Direction::Left), cx);
        b.request(None, None, cx);
        assert_eq!(b.split, Direction::Left);
        assert!(!b.collapsed);
        assert_eq!(b.pending.take().as_ref(), Some(&url));
        b.address.update(cx, |e, cx| e.set_text("localhost:8", cx));
        b.request(Some(url.clone()), None, cx);
        assert!(b.pending.is_none());
        b.mode = Mode::Live;
        b.page = Some("localhost:5173".into());
        b.request(Some(url.clone()), Some(Direction::Down), cx);
        assert_eq!(b.split, Direction::Down);
        assert!(b.pending.is_none());
        b.mode = Mode::Capturing;
        b.page = None;
        b.request(Some(url), Some(Direction::Up), cx);
        assert_eq!(b.split, Direction::Down);
        assert!(b.pending.is_none());
    });
}

#[gpui::test]
fn marking_another_area_replaces_the_crop_and_keeps_the_note(cx: &mut TestAppContext) {
    cx.update(|cx| {
        chasm_editor::init(cx);
        SyncHub::init_offline(cx);
    });
    let (pane, cx) =
        cx.add_window_view(|w, cx| Browser::new(format!("{:026}", 1).parse().unwrap(), w, cx));
    pane.update(cx, |b, cx| {
        b.mode = Mode::Frozen {
            frame: Frame::new(
                600,
                400,
                vec![255; 600 * 400 * 4],
                br#"{"width":600,"height":400,"elements":[]}"#,
            )
            .unwrap(),
            size: size(px(600.), px(400.)),
            drag: None,
            crop: None,
        };
        cx.notify();
    });
    cx.run_until_parked();
    let origin = pane.read_with(cx, |b, _| b.bounds.get().origin);
    let mark = |from: (f32, f32), to: (f32, f32), cx: &mut gpui::VisualTestContext| {
        let at = |(x, y): (f32, f32)| origin + point(px(x), px(y));
        cx.simulate_mouse_down(at(from), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at(to), MouseButton::Left, Modifiers::none());
        pane.read_with(cx, |b, _| match &b.mode {
            Mode::Frozen {
                crop: Some(crop), ..
            } => crop.summary.to_string(),
            _ => panic!("no area is marked"),
        })
    };
    assert_eq!(mark((10., 10.), (160., 80.), cx), "150 × 70 · 0 elements");
    cx.simulate_keystrokes("f i x");
    pane.update(cx, |b, cx| {
        b.request(
            Some("http://localhost:8080/".to_owned().try_into().unwrap()),
            Some(Direction::Up),
            cx,
        );
        assert_eq!(b.split, Direction::Right);
        assert!(b.pending.is_none());
        assert!(matches!(b.mode, Mode::Frozen { crop: Some(_), .. }));
    });
    // The second area starts clear of the note beside the first.
    assert_eq!(
        mark((300., 300.), (400., 380.), cx),
        "100 × 80 · 0 elements"
    );
    cx.simulate_keystrokes("space i t");
    pane.read_with(cx, |b, cx| assert_eq!(b.editor.read(cx).text(), "fix it"));
}

#[gpui::test]
fn a_frozen_page_too_big_for_its_pane_shrinks_and_keeps_its_marks(cx: &mut TestAppContext) {
    cx.update(|cx| {
        chasm_editor::init(cx);
        SyncHub::init_offline(cx);
    });
    let (pane, cx) =
        cx.add_window_view(|w, cx| Browser::new(format!("{:026}", 1).parse().unwrap(), w, cx));
    let (width, height) = (4000, 3000);
    pane.update(cx, |b, cx| {
        b.mode = Mode::Frozen {
            frame: Frame::new(
                width,
                height,
                vec![255; (width * height * 4) as usize],
                br#"{"width":4000,"height":3000,"elements":[]}"#,
            )
            .unwrap(),
            size: size(px(4000.), px(3000.)),
            drag: None,
            crop: None,
        };
        cx.notify();
    });
    cx.run_until_parked();
    let (origin, scale) = pane.read_with(cx, |b, _| (b.bounds.get().origin, b.scale.get()));
    assert!(scale < 0.5, "drawn at {scale}");
    let at = |x: f32, y: f32| origin + point(px(x), px(y));
    cx.simulate_mouse_down(at(10., 10.), MouseButton::Left, Modifiers::none());
    let to = at(10. + 150. * scale, 10. + 70. * scale);
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    let marked = |cx: &mut gpui::VisualTestContext| {
        pane.read_with(cx, |b, _| match &b.mode {
            Mode::Frozen {
                crop: Some(crop),
                drag,
                ..
            } => (crop.summary.to_string(), *drag),
            _ => panic!("no area is marked"),
        })
    };
    let (summary, area) = marked(cx);
    // In the page's own pixels, whatever it is drawn at.
    assert_eq!(summary, "150 × 70 · 0 elements");
    cx.simulate_keystrokes("f i x");
    // Narrower, it draws smaller; the area and the note stay with it.
    cx.simulate_resize(size(px(500.), px(400.)));
    cx.run_until_parked();
    // The pane learns its new size as it paints, and draws to it next.
    cx.update(|w, cx| w.simulate_next_frame(cx));
    cx.run_until_parked();
    let smaller = pane.read_with(cx, |b, _| b.scale.get());
    assert!(smaller < scale, "{smaller} < {scale}");
    assert_eq!(marked(cx), (summary.clone(), area));
    pane.read_with(cx, |b, cx| assert_eq!(b.editor.read(cx).text(), "fix"));
    // Beside the page, drawn narrower than its pane, a click keeps them.
    let pane_rect = pane.read_with(cx, |b, _| b.bounds.get());
    let beside = point(pane_rect.right() - px(1.), pane_rect.center().y);
    cx.simulate_mouse_down(beside, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(beside, MouseButton::Left, Modifiers::none());
    assert_eq!(marked(cx), (summary, area));
}

#[test]
fn the_toolbar_shows_an_address_without_what_every_local_page_shares() {
    for (url, shown) in [
        ("http://localhost:3000/", "localhost:3000"),
        ("HTTP://127.0.0.1:8080/a/", "127.0.0.1:8080/a/"),
        (
            "http://localhost:3000/list?page=2",
            "localhost:3000/list?page=2",
        ),
        ("https://localhost:3000/", "https://localhost:3000/"),
        (" localhost:3000 ", "localhost:3000"),
    ] {
        assert_eq!(shown_address(url), shown);
    }
}

#[cfg(unix)] // Windows has no embedded browser pane.
mod in_the_shell {
    use super::*;
    use crate::shell::sidebar_view::tests::{index_events, mount, rows};
    use crate::shell::tests::{id, serve_chats, workspace_events};
    use chasm_protocol::layout::{Node, WorkspaceSelection, WorktreeLayout};
    use chasm_protocol::{ProjectId, Row, Topic};
    use gpui::{MouseMoveEvent, VisualTestContext};

    /// `annotate-page`'s built-in key.
    const ANNOTATE: &str = chasm_editor::by_platform!("cmd-shift-m", "ctrl-shift-m");

    /// A shell showing agent 0's chat in `/w/0`, the composer focused,
    /// and its browser open beside it, live on a page that has loaded.
    fn shown(cx: &mut TestAppContext) -> (Entity<Shell>, Entity<Browser>, &mut VisualTestContext) {
        let (shell, cx) = mount(cx);
        cx.update(|_, cx| crate::shell::init(cx));
        let worktree = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w/0".into(),
        };
        let mut layout = WorktreeLayout::new(worktree.clone(), LayoutRev(1));
        layout.windows.push(chasm_protocol::layout::Window {
            id: id(50),
            name: None,
            root: Node::leaf(id(1), Binding::Agent { session: id(0) }),
            selected: id(1),
            zoomed: false,
        });
        layout.active = Some(id(50));
        let layout = vec![
            Row::WorktreeLayout(layout),
            Row::WorkspaceSelection(WorkspaceSelection {
                rev: LayoutRev(1),
                worktree: Some(worktree),
            }),
        ];
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let index = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
        let workspace = workspace_events(cx, 0, layout);
        hub.update(cx, |hub, cx| {
            hub.apply_events(index_events(index, true, 0, rows(1, 0)), cx);
            hub.apply_events(workspace, cx);
        });
        cx.run_until_parked();
        serve_chats(cx);
        let agent: SessionId = id(0);
        shell.update_in(cx, |s, w, cx| s.open_browser(agent, w, cx));
        cx.run_until_parked();
        let browser = shell.read_with(cx, |s, _| s.browsers[&agent].clone());
        focus_composer(&shell, cx);
        (shell, browser, cx)
    }

    fn focus_composer(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        let chat = shell.read_with(cx, |s, _| s.slots[&id(1)].chat.clone().unwrap());
        cx.update(|window, cx| {
            let focus = chat.read(cx).composer_focus(cx).expect("an active chat");
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
    }

    fn load(browser: &Entity<Browser>, cx: &mut VisualTestContext) {
        browser.update(cx, |b, cx| {
            b.mode = Mode::Live;
            b.page = Some("localhost:5173".into());
            b.status = None;
            b.loaded = true;
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn hint(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
        shell.read_with(cx, |s, _| s.hint.as_ref().map(|(text, _)| text.to_string()))
    }

    #[gpui::test]
    fn the_annotate_key_works_from_the_chat_and_does_nothing_elsewhere(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        let composer = cx.update(|window, cx| window.focused(cx)).unwrap();
        let mode = |cx: &mut VisualTestContext| {
            browser.read_with(cx, |b, _| match b.mode {
                Mode::Address => "address",
                Mode::Live => "live",
                Mode::Capturing => "capturing",
                Mode::Frozen { .. } => "frozen",
            })
        };
        // No page yet: the key does nothing, says nothing, and leaves the
        // keyboard in the chat.
        cx.simulate_keystrokes(ANNOTATE);
        assert_eq!(mode(cx), "address");
        assert_eq!(hint(&shell, cx), None);
        assert!(cx.update(|w, _| composer.is_focused(w)));
        // The palette, which runs it by name, says why.
        shell.update_in(cx, |s, w, cx| s.run(prefix::Cmd::AnnotatePage, w, cx));
        assert_eq!(
            hint(&shell, cx).as_deref(),
            Some("No local page is open beside the chat.")
        );

        load(&browser, cx);
        browser.update(cx, |b, _| b.status = Some(LOADING.into()));
        cx.simulate_keystrokes(ANNOTATE);
        assert_eq!(mode(cx), "live");

        // Something over the page: the key passes on, and nothing waits
        // for the page to show.
        load(&browser, cx);
        browser.read_with(cx, |b, _| b.over.set(Over::Whole));
        cx.simulate_keystrokes(ANNOTATE);
        browser.read_with(cx, |b, _| {
            assert!(matches!(b.mode, Mode::Live) && !b.annotate_when_shown.get());
        });

        // Loaded: the key freezes the page from the chat, and takes the
        // keyboard from the composer, whose Esc would stop the turn. The
        // host here has no page, so the capture fails, as it would for a
        // page that changed, and the keyboard goes back.
        load(&browser, cx);
        browser.read_with(cx, |b, _| b.over.set(Over::Nothing));
        cx.simulate_keystrokes(ANNOTATE);
        browser.read_with(cx, |b, _| {
            assert!(matches!(b.mode, Mode::Live));
            assert!(
                b.error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("Capture failed"))
            );
            assert!(b.restore.is_none());
        });
        assert!(cx.update(|w, _| composer.is_focused(w)));

        // Marking an area, the key does nothing; Esc puts the area away
        // and gives the keyboard back to the chat.
        browser.update_in(cx, |b, w, cx| {
            b.restore = Some(Restore::Field(composer.clone()));
            w.focus(&b.focus, cx);
            b.mode = Mode::Frozen {
                frame: Frame::new(1, 1, vec![255; 4], br#"{"width":300,"height":200}"#).unwrap(),
                size: size(px(300.), px(200.)),
                drag: None,
                crop: None,
            };
            cx.notify();
        });
        cx.simulate_keystrokes(ANNOTATE);
        assert_eq!(mode(cx), "frozen");
        assert_eq!(
            hint(&shell, cx).as_deref(),
            Some("No local page is open beside the chat.")
        );
        cx.simulate_keystrokes("escape");
        assert_eq!(mode(cx), "live");
        assert!(cx.update(|w, _| composer.is_focused(w)));

        // A page that had the keys and lost them before GPUI heard leaves
        // them where they went.
        #[cfg(target_os = "macos")]
        {
            browser.update_in(cx, |b, w, cx| b.hear(super::super::Event::Focused, w, cx));
            assert!(cx.update(|w, _| composer.is_focused(w)));
        }

        load(&browser, cx);

        // Hidden, the browser's page can't be annotated.
        shell.update_in(cx, |s, w, cx| s.open_browser(id(0), w, cx));
        cx.run_until_parked();
        focus_composer(&shell, cx);
        cx.simulate_keystrokes(ANNOTATE);
        assert_eq!(mode(cx), "live");
        assert!(cx.update(|w, _| composer.is_focused(w)));
    }

    /// The actions `key` tries where the keyboard is, in the order GPUI
    /// tries them: each that propagates gives way to the next.
    fn bound(key: &'static str, cx: &mut VisualTestContext) -> Vec<&'static str> {
        let stroke = gpui::Keystroke::parse(key).unwrap();
        cx.update(|window, cx| {
            let keymap = cx.key_bindings();
            let (bindings, _) = keymap
                .borrow()
                .bindings_for_input(&[stroke], &crate::app_window::key_contexts(window, cx));
            bindings.iter().map(|b| b.action().name()).collect()
        })
    }

    /// The action `key` runs first where the keyboard is.
    fn resolved(key: &'static str, cx: &mut VisualTestContext) -> Option<&'static str> {
        bound(key, cx).first().copied()
    }

    /// The page's keys win over the window's where the pane has the
    /// keyboard, in the page or its address bar: ⌘R reloads there and
    /// restarts the app elsewhere. A key the config gives a command stays
    /// that command's in the pane too.
    #[gpui::test]
    fn the_reload_key_reloads_the_page_where_the_pane_has_the_keyboard(cx: &mut TestAppContext) {
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        let reloaded = |cx: &mut VisualTestContext| {
            browser.read_with(cx, |b, _| b.status.as_deref() == Some(LOADING) && !b.loaded)
        };

        // In the chat, ⌘R restarts the app.
        for key in RELOAD_KEYS {
            assert_ne!(resolved(key, cx), Some("browser::Reload"), "{key}");
        }
        assert_eq!(
            resolved(crate::keymap::RESTART_KEY, cx),
            Some("shell::RestartApp")
        );

        // The page has the keyboard.
        browser.update_in(cx, |b, w, cx| b.focus(w, cx));
        for key in RELOAD_KEYS {
            assert_eq!(resolved(key, cx), Some("browser::Reload"), "{key}");
            load(&browser, cx);
            cx.simulate_keystrokes(key);
            assert!(reloaded(cx), "{key}");
        }

        // ⌘L moves the keyboard to the address, where ⌘R still reloads.
        load(&browser, cx);
        cx.simulate_keystrokes(ADDRESS_KEY);
        assert!(cx.update(|w, cx| browser.read(cx).address.focus_handle(cx).is_focused(w)));
        for key in RELOAD_KEYS {
            assert_eq!(resolved(key, cx), Some("browser::Reload"), "{key}");
            load(&browser, cx);
            cx.simulate_keystrokes(key);
            assert!(reloaded(cx), "{key}");
        }

        // A frozen page waits for its note: the key does nothing.
        browser.update_in(cx, |b, w, cx| {
            b.status = None;
            b.loaded = true;
            b.mode = Mode::Frozen {
                frame: Frame::new(1, 1, vec![255; 4], br#"{"width":300,"height":200}"#).unwrap(),
                size: size(px(300.), px(200.)),
                drag: None,
                crop: None,
            };
            w.focus(&b.focus, cx);
            cx.notify();
        });
        cx.simulate_keystrokes(RELOAD_KEYS[0]);
        assert!(!reloaded(cx));

        // The config gives the key to a command: it runs that in the pane.
        load(&browser, cx);
        browser.update_in(cx, |b, w, cx| b.focus(w, cx));
        let taken = RELOAD_KEYS[RELOAD_KEYS.len() - 1];
        let yaml = format!("keys:\n  direct:\n    {taken}: toggle-sidebar\n");
        let parsed = chasm_config::parse(&yaml, "", std::path::Path::new("/"));
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let keymap = crate::keymap::Keymap::new(&chasm_protocol::Interaction {
            keys: parsed.config.unwrap().keys,
            ..Default::default()
        });
        cx.update(|_, cx| crate::keymap::apply(&keymap, cx));
        // The restart gives way to a command bound on its key.
        assert!(!bound(taken, cx).contains(&"browser::Reload"));
        assert!(bound(taken, cx).contains(&"prefix::Run"));
        for key in &RELOAD_KEYS[..RELOAD_KEYS.len() - 1] {
            assert_eq!(resolved(key, cx), Some("browser::Reload"), "{key}");
        }
        assert_eq!(resolved(ADDRESS_KEY, cx), Some("browser::FocusAddress"));
    }

    /// The history keys go back and forward in the page where the pane
    /// has the keyboard, over the built-in commands on them, and give way
    /// to a command the config's file binds them to.
    #[gpui::test]
    fn the_history_keys_go_back_and_forward_where_the_pane_has_the_keyboard(
        cx: &mut TestAppContext,
    ) {
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        let apply = |yaml: &str, cx: &mut VisualTestContext| {
            // Off macOS, the config warns that a terminal keeps ⌥←.
            let parsed = chasm_config::parse(yaml, "", std::path::Path::new("/"));
            let keymap = crate::keymap::Keymap::new(&chasm_protocol::Interaction {
                keys: parsed.config.unwrap().keys,
                ..Default::default()
            });
            cx.update(|_, cx| crate::keymap::apply(&keymap, cx));
        };
        apply("", cx);
        assert_ne!(
            resolved(BACK_KEY, cx),
            Some("browser::GoBack"),
            "{:?} {:?}",
            bound(BACK_KEY, cx),
            cx.update(|w, cx| crate::app_window::key_contexts(w, cx))
        );

        browser.update_in(cx, |b, w, cx| b.focus(w, cx));
        assert_eq!(resolved(BACK_KEY, cx), Some("browser::GoBack"));
        assert_eq!(resolved(FORWARD_KEY, cx), Some("browser::GoForward"));
        cx.simulate_keystrokes(ADDRESS_KEY);
        assert_eq!(resolved(BACK_KEY, cx), Some("browser::GoBack"));
        assert_eq!(resolved(FORWARD_KEY, cx), Some("browser::GoForward"));

        // The page says where it can go; the toolbar's buttons follow.
        browser.update_in(cx, |b, w, cx| {
            b.hear(
                super::super::Event::History {
                    back: true,
                    forward: false,
                },
                w,
                cx,
            )
        });
        assert!(browser.read_with(cx, |b, _| b.back && !b.forward));

        let yaml = format!("keys:\n  direct:\n    '{BACK_KEY}': toggle-sidebar\n");
        apply(&yaml, cx);
        browser.update_in(cx, |b, w, cx| b.focus(w, cx));
        assert!(!bound(BACK_KEY, cx).contains(&"browser::GoBack"));
        assert_eq!(resolved(FORWARD_KEY, cx), Some("browser::GoForward"));
    }

    /// A dialog the page opens shows under the toolbar and takes the
    /// keys from the pane; ↵ and Esc answer it and give them back. While
    /// it waits, agents' calls and Annotate are refused. While an agent
    /// acts, a dialog is answered for it, and the agent is told.
    #[gpui::test]
    fn page_dialogs_go_to_the_user_unless_an_agent_acts(cx: &mut TestAppContext) {
        use super::super::{Ask, Event};
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        browser.update_in(cx, |b, w, cx| b.focus(w, cx));
        let ask = |ask: Ask, cx: &mut VisualTestContext| {
            browser.update_in(cx, |b, w, cx| {
                let event = Event::Dialog {
                    id: 1,
                    ask,
                    message: "Delete it?".into(),
                    default: "draft".into(),
                };
                b.hear(event, w, cx)
            });
            cx.run_until_parked();
        };
        let has_keys = |cx: &mut VisualTestContext| {
            browser.update_in(cx, |b, w, cx| {
                (
                    b.dialog_focus.contains_focused(w, cx),
                    b.focus.contains_focused(w, cx),
                )
            })
        };

        browser.update(cx, |b, _| {
            b.notice = Some("Chasm closed the page's alert".into())
        });
        ask(Ask::Prompt, cx);
        browser.update_in(cx, |b, w, cx| {
            assert!(b.dialog.is_some());
            assert_eq!(b.notice, None);
            assert!(b.dialog_field.focus_handle(cx).is_focused(w));
            assert_eq!(b.dialog_field.read(cx).text(), "draft");
            assert!(
                b.free_for(&chasm_protocol::BrowserCommand::Snapshot {})
                    .is_err()
            );
            assert!(b.annotate_blocked().is_some());
        });
        cx.simulate_keystrokes("escape");
        browser.read_with(cx, |b, _| assert!(b.dialog.is_none()));
        assert_eq!(has_keys(cx), (false, true));

        ask(Ask::Confirm, cx);
        assert_eq!(has_keys(cx), (true, true));
        cx.simulate_keystrokes("enter");
        browser.read_with(cx, |b, _| {
            assert!(b.dialog.is_none());
            assert!(
                b.free_for(&chasm_protocol::BrowserCommand::Snapshot {})
                    .is_ok()
            );
        });
        assert_eq!(has_keys(cx), (false, true));

        browser.update(cx, |b, _| b.agent_calls = 1);
        ask(Ask::Confirm, cx);
        browser.read_with(cx, |b, _| {
            assert!(b.dialog.is_none());
            assert_eq!(b.answered.len(), 1);
            assert!(b.answered[0].starts_with(
                "The page opened a confirm dialog (\"Delete it?\"); Chasm answered Cancel."
            ));
        });
    }

    /// Dialogs answered for an agent after its call ended are told to its
    /// next call as such, and the user sees what became of them. A page
    /// that keeps asking tells only the first few.
    #[gpui::test]
    fn dialogs_answered_for_an_agent_are_told_as_they_came(cx: &mut TestAppContext) {
        use super::super::{Ask, Event};
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        let ask = |n: u32, cx: &mut VisualTestContext| {
            browser.update_in(cx, |b, w, cx| {
                let event = Event::Dialog {
                    id: n,
                    ask: Ask::Alert,
                    message: n.to_string(),
                    default: String::new(),
                };
                b.hear(event, w, cx)
            });
        };

        // A call ended a moment ago.
        browser.update(cx, |b, _| b.agent_ended = Some(std::time::Instant::now()));
        ask(0, cx);
        browser.read_with(cx, |b, _| {
            assert!(b.dialog.is_none());
            assert_eq!(
                b.answered,
                [
                    "After your previous call ended, the page opened an alert dialog (\"0\"); \
                  Chasm closed it."
                ]
            );
            assert_eq!(
                b.notice.as_deref(),
                Some("Chasm closed the page's alert for the agent.")
            );
        });

        browser.update(cx, |b, _| {
            b.answered.clear();
            b.agent_calls = 1
        });
        for n in 0..100 {
            ask(n, cx);
        }
        browser.update(cx, |b, _| {
            let told = b.take_answered();
            assert_eq!(told.len(), super::super::MAX_TOLD + 1);
            assert!(told[0].starts_with("The page opened an alert dialog (\"0\")"));
            assert_eq!(
                told.last().unwrap(),
                &format!(
                    "…and {} more the same way.",
                    100usize.saturating_sub(super::super::MAX_TOLD)
                )
            );
            assert!(b.take_answered().is_empty());
        });
    }

    /// An agent can reload a page that waits for the user's dialog, which
    /// cancels the dialog; anything else waits for the user.
    #[gpui::test]
    fn an_agent_can_reload_a_page_waiting_for_its_dialog(cx: &mut TestAppContext) {
        use super::super::{Ask, Event};
        use chasm_protocol::BrowserCommand;
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        browser.update_in(cx, |b, w, cx| {
            let event = Event::Dialog {
                id: 1,
                ask: Ask::Confirm,
                message: "Sure?".into(),
                default: String::new(),
            };
            b.hear(event, w, cx);
            assert!(b.dialog.is_some());
            assert!(b.free_for(&BrowserCommand::Snapshot {}).is_err());
            assert!(b.free_for(&BrowserCommand::Reload {}).is_ok());
        });
    }

    /// Leaving a page whose dialog had the keys gives them back to the
    /// page, as answering it does.
    #[gpui::test]
    fn a_dialog_dropped_by_a_reload_gives_the_keys_back(cx: &mut TestAppContext) {
        use super::super::{Ask, Event};
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        browser.update_in(cx, |b, w, cx| b.focus(w, cx));
        browser.update_in(cx, |b, w, cx| {
            let event = Event::Dialog {
                id: 1,
                ask: Ask::Confirm,
                message: "Sure?".into(),
                default: String::new(),
            };
            b.hear(event, w, cx)
        });
        cx.run_until_parked();
        assert!(cx.update(|w, cx| browser.read(cx).dialog_focus.is_focused(w)));
        cx.simulate_keystrokes(RELOAD_KEYS[0]);
        cx.run_until_parked();
        browser.update_in(cx, |b, w, cx| {
            assert!(b.dialog.is_none());
            assert!(!b.dialog_focus.is_focused(w));
            assert!(b.focus.contains_focused(w, cx));
        });
    }

    /// The history keys stay the text's in the pane's other fields, as a
    /// prompt's answer, where the editor indents with ⌘[ and ⌘] on macOS.
    #[gpui::test]
    fn the_history_keys_stay_the_texts_in_a_dialogs_field(cx: &mut TestAppContext) {
        use super::super::{Ask, Event, SaveNote};
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        // Stands for the editor's own action on the keys, which Linux's
        // editor doesn't bind, bound before the pane's as the editor's are.
        cx.update(|_, cx| {
            cx.bind_keys([
                KeyBinding::new(BACK_KEY, SaveNote, Some("Editor")),
                KeyBinding::new(FORWARD_KEY, SaveNote, Some("Editor")),
            ]);
            super::super::bind_page_keys(|_| false, |_| false, cx)
        });
        browser.update_in(cx, |b, w, cx| b.focus(w, cx));
        browser.update_in(cx, |b, w, cx| {
            let event = Event::Dialog {
                id: 1,
                ask: Ask::Prompt,
                message: "Name?".into(),
                default: "draft".into(),
            };
            b.hear(event, w, cx)
        });
        cx.run_until_parked();
        assert!(cx.update(|w, cx| browser.read(cx).dialog_field.focus_handle(cx).is_focused(w)));
        assert_eq!(resolved(BACK_KEY, cx), Some("browser::SaveNote"));
        assert_eq!(resolved(FORWARD_KEY, cx), Some("browser::SaveNote"));

        // The address keeps them a browser's.
        browser.update_in(cx, |b, w, cx| b.focus_address(w, cx));
        assert_eq!(resolved(BACK_KEY, cx), Some("browser::GoBack"));
    }

    /// A page an agent's action opens in a new window doesn't open in the
    /// user's system browser; the agent is told its address.
    #[gpui::test]
    fn a_new_window_an_agent_opens_stays_closed(cx: &mut TestAppContext) {
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        browser.update(cx, |b, _| b.agent_calls = 1);
        browser.update_in(cx, |b, w, cx| {
            b.hear(
                super::super::Event::Open("https://example.test/docs".into()),
                w,
                cx,
            )
        });
        cx.run_until_parked();
        assert_eq!(cx.opened_url(), None);
        browser.read_with(cx, |b, _| {
            assert_eq!(
                b.answered,
                [
                    "The page asked to open https://example.test/docs in a new window; Chasm \
                  didn't open it."
                ]
            );
            assert_eq!(
                b.notice.as_deref(),
                Some("Didn't open example.test for the agent.")
            );
        });
    }

    /// A page the page opens in a new window that isn't local goes to the
    /// system browser, saying so, and the page stays; one that isn't on
    /// the web goes nowhere.
    #[gpui::test]
    fn a_new_window_off_this_computer_opens_in_the_system_browser(cx: &mut TestAppContext) {
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        let open = |url: &str, cx: &mut VisualTestContext| {
            let url = url.to_owned();
            browser.update_in(cx, |b, w, cx| b.hear(super::super::Event::Open(url), w, cx));
            cx.run_until_parked();
        };
        open("javascript:alert(1)", cx);
        open("file:///etc/passwd", cx);
        assert_eq!(cx.opened_url(), None);
        assert_eq!(browser.read_with(cx, |b, _| b.notice.clone()), None);

        open("https://example.test/docs", cx);
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://example.test/docs")
        );
        browser.read_with(cx, |b, _| {
            assert_eq!(
                b.notice.as_deref(),
                Some("Opened example.test in the system browser.")
            );
            assert_eq!(b.page.as_deref(), Some("localhost:5173"));
            assert!(b.loaded);
        });

        // The page's next move puts the notice away.
        browser.update_in(cx, |b, w, cx| {
            b.hear(super::super::Event::Status(Some(LOADING.into())), w, cx)
        });
        assert_eq!(browser.read_with(cx, |b, _| b.notice.clone()), None);
    }

    /// `close-pane` closes the browser where it has the keyboard, in its
    /// page or address, rather than the chat beside it; elsewhere it is
    /// the chat's. `toggle-browser` opens and hides it, as the globe does.
    #[gpui::test]
    fn close_pane_closes_the_browser_that_has_the_keyboard(cx: &mut TestAppContext) {
        const CLOSE: &str = chasm_editor::by_platform!("cmd-w", "ctrl-shift-w");
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        let open =
            |cx: &mut VisualTestContext| shell.read_with(cx, |s, cx| s.browser_open(id(0), cx));
        let chat =
            |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.slots.contains_key(&id(1)));

        // Hidden and shown again by name, as the palette runs it.
        shell.update_in(cx, |s, w, cx| s.run(prefix::Cmd::ToggleBrowser, w, cx));
        cx.run_until_parked();
        assert!(!open(cx));
        shell.update_in(cx, |s, w, cx| s.run(prefix::Cmd::ToggleBrowser, w, cx));
        cx.run_until_parked();
        assert!(open(cx));

        // Marking an area, the key waits for the note.
        browser.update_in(cx, |b, w, cx| {
            b.mode = Mode::Frozen {
                frame: Frame::new(1, 1, vec![255; 4], br#"{"width":300,"height":200}"#).unwrap(),
                size: size(px(300.), px(200.)),
                drag: None,
                crop: None,
            };
            w.focus(&b.focus, cx);
            cx.notify();
        });
        cx.simulate_keystrokes(CLOSE);
        assert!(open(cx) && chat(cx));

        // From the address bar, the browser closes and the chat stays.
        load(&browser, cx);
        browser.update_in(cx, |b, w, cx| {
            b.address.update(cx, |e, cx| e.focus_and_select_all(w, cx))
        });
        cx.simulate_keystrokes(CLOSE);
        cx.run_until_parked();
        assert!(shell.read_with(cx, |s, _| s.browsers.is_empty()));
        assert!(chat(cx));
    }

    /// The address bar acts as a browser's: a click that focuses it
    /// selects the whole address, later clicks place the caret, a double
    /// click selects a word and a triple click all of it. The page stays
    /// beside it throughout. Esc and a press elsewhere put the page's
    /// address back and leave the field; Return opens what it holds.
    #[gpui::test]
    fn the_address_bar_selects_and_reverts_as_a_browsers_does(cx: &mut TestAppContext) {
        const PAGE: &str = "localhost:5173/list?page=2";
        let (_shell, browser, cx) = shown(cx);
        // Focus is only lost from an active window.
        cx.update(|window, _| window.activate_window());
        let composer = cx.update(|window, cx| window.focused(cx)).unwrap();
        load(&browser, cx);
        browser.update(cx, |b, cx| {
            b.page = Some(PAGE.into());
            b.address.update(cx, |e, cx| e.set_text(PAGE, cx));
        });
        cx.run_until_parked();
        let field = cx.debug_bounds("browser-address-field").expect("a field");
        // Over "list", well inside the text.
        let at = |x: f32| point(field.left() + px(x), field.center().y);
        let word = at(150.);
        let press =
            |count: usize, from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext| {
                cx.simulate_event(gpui::MouseDownEvent {
                    button: MouseButton::Left,
                    position: from,
                    modifiers: Modifiers::none(),
                    click_count: count,
                    first_mouse: false,
                });
                if from != to {
                    cx.simulate_event(MouseMoveEvent {
                        position: to,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Modifiers::none(),
                    });
                }
                cx.simulate_event(gpui::MouseUpEvent {
                    button: MouseButton::Left,
                    position: to,
                    modifiers: Modifiers::none(),
                    click_count: count,
                });
                cx.run_until_parked();
            };
        let state = |cx: &mut VisualTestContext| {
            browser.update_in(cx, |b, w, cx| {
                assert!(matches!(b.mode, Mode::Live), "the page went away");
                let e = b.address.read(cx);
                let focused = e.focus_handle(cx).is_focused(w);
                (e.text().to_owned(), e.selected_range(), focused)
            })
        };
        let all = 0..PAGE.len();

        press(1, word, word, cx);
        assert_eq!(state(cx), (PAGE.into(), all.clone(), true), "first click");
        press(1, word, word, cx);
        let (_, caret, focused) = state(cx);
        assert!(focused && caret.is_empty() && caret.start > 0, "{caret:?}");
        press(2, word, word, cx);
        let (_, selected, _) = state(cx);
        assert_eq!(&PAGE[selected], "list", "double click");
        press(3, word, word, cx);
        assert_eq!(state(cx).1, all, "triple click");

        // Typing replaces the address; Esc puts it back and leaves.
        cx.simulate_input("localhost:9");
        assert_eq!(state(cx).0, "localhost:9");
        cx.simulate_keystrokes("escape");
        assert_eq!(state(cx), (PAGE.into(), 0..0, false), "Esc");

        // A press elsewhere leaves the field and the page's address too.
        press(1, word, word, cx);
        cx.simulate_input("localhost:9");
        cx.update(|w, cx| w.focus(&composer, cx));
        cx.run_until_parked();
        assert_eq!(state(cx), (PAGE.into(), 0..0, false), "blur");

        // A drag from an unfocused field selects what it covers.
        press(1, at(60.), word, cx);
        let (_, dragged, focused) = state(cx);
        assert!(
            focused && !dragged.is_empty() && dragged != all,
            "{dragged:?}"
        );

        // Return opens what the field holds: here an address that can't
        // open, which stays to be fixed.
        press(3, word, word, cx);
        cx.simulate_input("example.test");
        cx.simulate_keystrokes("enter");
        let (text, _, focused) = state(cx);
        assert!(focused && text == "example.test", "{text:?} {focused}");
        browser.read_with(cx, |b, _| {
            assert_eq!(
                b.error.as_deref(),
                Some("Enter a localhost or loopback HTTP(S) URL.")
            )
        });
        assert!(cx.update(|w, _| !composer.is_focused(w)));
    }

    /// A link or a frame the page was refused leaves the page as it was,
    /// to annotate still; a page refused on its way, or that failed,
    /// can't be.
    #[gpui::test]
    fn a_refused_navigation_leaves_a_loaded_page_to_annotate(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        let hear = |status: Option<&str>, cx: &mut VisualTestContext| {
            let event = super::super::Event::Status(status.map(str::to_owned));
            browser.update_in(cx, |b, w, cx| b.hear(event, w, cx));
        };
        let blocked =
            |cx: &mut VisualTestContext| shell.read_with(cx, |s, cx| s.annotate_blocked(cx));
        load(&browser, cx);
        hear(Some(NOT_LOCAL), cx);
        assert_eq!(blocked(cx), None);
        cx.simulate_keystrokes(ANNOTATE);
        browser.read_with(cx, |b, _| {
            // It tried: the host here has no page to capture.
            assert!(
                b.error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("Capture failed"))
            );
            assert_eq!(b.status.as_deref(), Some(NOT_LOCAL));
        });

        hear(Some(LOADING), cx);
        hear(Some(NOT_LOCAL), cx);
        assert_eq!(blocked(cx), Some("The page didn't load; reload it first."));
        hear(None, cx);
        hear(Some("Cannot open this response."), cx);
        hear(Some(NOT_LOCAL), cx);
        assert_eq!(blocked(cx), Some("The page didn't load; reload it first."));
        hear(None, cx);
        assert_eq!(blocked(cx), None);
    }

    /// A capture that fails once the keyboard has gone elsewhere, as to
    /// another chat, leaves the keyboard there.
    #[gpui::test]
    fn a_failed_capture_leaves_the_keyboard_where_it_went(cx: &mut TestAppContext) {
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        let composer = cx.update(|window, cx| window.focused(cx)).unwrap();
        browser.update_in(cx, |b, w, cx| w.focus(&b.focus, cx));
        cx.run_until_parked();
        browser.update_in(cx, |b, w, cx| {
            b.annotate(w, cx);
            assert!(matches!(b.mode, Mode::Capturing));
            w.focus(&composer, cx);
        });
        cx.run_until_parked();
        browser.read_with(cx, |b, _| {
            assert!(matches!(b.mode, Mode::Live));
            assert!(
                b.error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("Capture failed"))
            );
        });
        assert!(cx.update(|w, _| composer.is_focused(w)));
    }

    /// GPUI hears a Linux page's presses and keys: a press gives the page
    /// the keys, which it then takes before the chat, Annotate from it
    /// gives them back to it, and a press elsewhere takes them away. The
    /// page has them only while the window is active.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn a_pressed_page_takes_the_keys_until_a_press_elsewhere(cx: &mut TestAppContext) {
        let (_shell, browser, cx) = shown(cx);
        load(&browser, cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let page = browser.read_with(cx, |b, _| b.bounds.get());
        let chat = point(page.left() - px(200.), page.center().y);
        let keys = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| {
                let host = &browser.read(cx).host;
                (host.focus.is_focused(w), host.has_focus())
            })
        };
        let typed = |key: &str, cx: &mut VisualTestContext| {
            browser.read_with(cx, |b, _| b.host.down.borrow().contains_key(key))
        };
        assert_eq!(keys(cx), (false, false));

        // A press, released over the chat, still ends on the page.
        cx.simulate_mouse_down(page.center(), MouseButton::Left, Modifiers::none());
        assert_eq!(keys(cx), (true, true));
        assert_eq!(browser.read_with(cx, |b, _| b.host.pressed.get()), 1);
        cx.simulate_mouse_up(chat, MouseButton::Left, Modifiers::none());
        assert_eq!(browser.read_with(cx, |b, _| b.host.pressed.get()), 0);
        cx.simulate_keystrokes("x");
        assert!(typed("x", cx));

        // Annotate from the page: it keeps the keys, and what shows only
        // while it has them, until captured, though no key reaches it.
        browser.update_in(cx, |b, w, cx| {
            b.annotate(w, cx);
            assert!(matches!(b.mode, Mode::Capturing));
            assert!(b.host.focus.is_focused(w) && b.host.has_focus());
        });
        cx.simulate_keystrokes("z");
        assert!(!typed("z", cx));
        // The capture fails, as there is no helper here, and the keys stay
        // with the page.
        cx.run_until_parked();
        assert_eq!(keys(cx), (true, true));
        // Esc puts a capture away and gives the page its keys back.
        browser.update_in(cx, |b, w, cx| {
            b.error = None;
            b.annotate(w, cx);
            assert!(matches!(b.mode, Mode::Capturing));
        });
        cx.simulate_keystrokes("escape");
        browser.read_with(cx, |b, _| {
            assert!(matches!(b.mode, Mode::Live) && b.error.is_none());
        });
        assert_eq!(keys(cx), (true, true));
        assert!(!typed("escape", cx));

        // Annotate from the page by its key; the capture fails, and the
        // keys go back to the page.
        cx.simulate_keystrokes(ANNOTATE);
        browser.read_with(cx, |b, _| {
            assert!(matches!(b.mode, Mode::Live));
            assert!(
                b.error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("Capture failed"))
            );
        });
        assert_eq!(keys(cx), (true, true));

        // From the browser's own handle, as after an address is entered,
        // a press gives the page the keys and they stay.
        browser.update_in(cx, |b, w, cx| w.focus(&b.focus, cx));
        cx.run_until_parked();
        assert_eq!(keys(cx), (false, false));
        cx.simulate_mouse_down(page.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(page.center(), MouseButton::Left, Modifiers::none());
        assert_eq!(keys(cx), (true, true));

        // Another app's window takes them, however often the page paints,
        // until this one is active again.
        cx.deactivate_window();
        cx.run_until_parked();
        assert_eq!(keys(cx), (true, false));
        browser.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(keys(cx), (true, false));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert_eq!(keys(cx), (true, true));

        // A press over the chat takes them; typing no longer reaches it.
        cx.simulate_mouse_down(chat, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(chat, MouseButton::Left, Modifiers::none());
        assert_eq!(keys(cx), (false, false));
        cx.simulate_keystrokes("y");
        assert!(!typed("y", cx));
    }

    #[gpui::test]
    fn an_annotate_asked_for_while_the_page_is_covered_waits_for_it_to_show(
        cx: &mut TestAppContext,
    ) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        browser.update_in(cx, |b, w, cx| {
            b.over.set(Over::Whole);
            b.annotate(w, cx);
            assert!(matches!(b.mode, Mode::Live));
            assert!(b.annotate_when_shown.get());
        });
        // The shell's next frame uncovers it, and the one after captures.
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        browser.read_with(cx, |b, _| assert!(matches!(b.mode, Mode::Live)));
        cx.update(|w, cx| w.simulate_next_frame(cx));
        cx.run_until_parked();
        browser.read_with(cx, |b, _| {
            assert!(!b.annotate_when_shown.get());
            assert!(
                b.error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("Capture failed"))
            );
        });
    }

    /// A page below the chat drags up and down, and back on a double click.
    #[gpui::test]
    fn the_divider_over_a_page_below_drags_up_and_down(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        browser.update(cx, |b, cx| b.request(None, Some(Direction::Down), cx));
        cx.run_until_parked();
        cx.update(|w, cx| w.simulate_next_frame(cx));
        cx.run_until_parked();
        let laid_out = |cx: &mut VisualTestContext| {
            let l = shell.read_with(cx, |s, _| s.browser_divider.laid_out.get().unwrap());
            (l.split, l.browser)
        };
        let (split, pane) = laid_out(cx);
        assert_eq!(pane.bottom(), split.bottom());
        assert!((pane.size.height / split.size.height - divider::SHARE).abs() < 0.01);
        let grab = cx.debug_bounds("browser-divider").expect("a divider");
        assert_eq!(grab.bottom(), pane.top() + px(1.));
        assert!(grab.size.height > px(4.) && grab.size.width == pane.size.width);

        let from = grab.center();
        let to = from - point(px(0.), px(80.));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for step in 1..=4 {
            cx.simulate_event(MouseMoveEvent {
                position: from + (to - from).map(|c| c * (step as f32 / 4.)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            });
        }
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let (split, pane) = laid_out(cx);
        let grown = pane.size.height - split.size.height * divider::SHARE;
        assert!((grown - px(80.)).abs() < px(1.5), "{grown:?}");

        let grab = cx.debug_bounds("browser-divider").unwrap();
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                position: grab.center(),
                button: MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_mouse_up(grab.center(), MouseButton::Left, Modifiers::none());
        }
        cx.run_until_parked();
        let (split, pane) = laid_out(cx);
        assert!((pane.size.height / split.size.height - divider::SHARE).abs() < 0.01);
    }

    #[gpui::test]
    fn the_divider_keeps_each_side_its_room_and_resets_on_double_click(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        let laid_out = |cx: &mut VisualTestContext| {
            let l = shell.read_with(cx, |s, _| s.browser_divider.laid_out.get().unwrap());
            (l.split, l.browser)
        };
        let (split, pane) = laid_out(cx);
        assert_eq!(pane.right(), split.right());
        assert!((pane.size.width / split.size.width - divider::SHARE).abs() < 0.01);
        let grab = cx.debug_bounds("browser-divider").expect("a divider");
        // Over the chat and the browser's edge only, never the page.
        assert_eq!(grab.right(), pane.left() + px(1.));
        assert!(grab.size.width > px(4.));

        let drag = |from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            for step in 1..=4 {
                let at = from + (to - from).map(|c| c * (step as f32 / 4.));
                cx.simulate_event(MouseMoveEvent {
                    position: at,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::none(),
                });
            }
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        };
        let at = grab.center();
        drag(at, at - point(px(100.), px(0.)), cx);
        let (split, pane) = laid_out(cx);
        assert!((pane.size.width - (split.size.width * divider::SHARE + px(100.))).abs() < px(1.5));
        // The share is this chat's alone.
        shell.read_with(cx, |s, _| {
            assert_eq!(s.browser_divider.shares.len(), 1);
        });

        // Dragged as far as it goes either way, each side keeps its room.
        let grab = cx.debug_bounds("browser-divider").unwrap();
        drag(
            grab.center(),
            point(split.left() + px(10.), grab.center().y),
            cx,
        );
        let (split, pane) = laid_out(cx);
        assert_eq!(
            pane.left() - split.left(),
            style::r(240.).to_pixels(cx.update(|w, _| w.rem_size()))
        );
        let grab = cx.debug_bounds("browser-divider").unwrap();
        drag(
            grab.center(),
            point(split.right() - px(10.), grab.center().y),
            cx,
        );
        let (_, pane) = laid_out(cx);
        assert_eq!(
            pane.size.width,
            style::r(280.).to_pixels(cx.update(|w, _| w.rem_size()))
        );

        // A split too small for both keeps the browser whole inside it.
        cx.simulate_resize(size(px(700.), px(500.)));
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update(|w, cx| w.simulate_next_frame(cx));
        }
        cx.run_until_parked();
        let (split, pane) = laid_out(cx);
        assert!(split.size.width < px(240. + 280.), "{split:?}");
        assert!(pane.left() >= split.left() && pane.right() <= split.right());
        cx.simulate_resize(size(px(1920.), px(1080.)));
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update(|w, cx| w.simulate_next_frame(cx));
        }
        cx.run_until_parked();

        // A double click puts it back.
        let grab = cx.debug_bounds("browser-divider").unwrap();
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                position: grab.center(),
                button: MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_mouse_up(grab.center(), MouseButton::Left, Modifiers::none());
        }
        cx.run_until_parked();
        let (split, pane) = laid_out(cx);
        assert!((pane.size.width / split.size.width - divider::SHARE).abs() < 0.01);
        let _ = browser;
    }

    /// Lets the frames asked for draw.
    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update(|w, cx| w.simulate_next_frame(cx));
        }
        cx.run_until_parked();
    }

    fn run(shell: &Entity<Shell>, cmd: prefix::Cmd, cx: &mut VisualTestContext) {
        shell.update_in(cx, |s, w, cx| s.run(cmd, w, cx));
        settle(cx);
    }

    fn page_bounds(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> Rect {
        browser.read_with(cx, |b, _| b.bounds.get())
    }

    fn maximised(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        shell.read_with(cx, |s, _| s.beside_maximised())
    }

    fn has_keys(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        cx.update(|w, cx| shell.read(cx).browser_has_keys(w, cx))
    }

    /// The toolbar's button shows the page over the tabs, in a split of
    /// either direction, and puts it back at its share. The page stays as
    /// it was, and the covered chat has no keys and isn't in view.
    #[gpui::test]
    fn the_maximise_button_covers_the_tabs_and_restores_the_split(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        let press = |button: &'static str, cx: &mut VisualTestContext| {
            let at = cx.debug_bounds(button).expect("a button");
            cx.simulate_click(at.center(), Modifiers::none());
            settle(cx);
        };
        for (direction, across) in [(Direction::Right, true), (Direction::Down, false)] {
            shell.update(cx, |s, cx| {
                s.window_active = true;
                s.window_visible = true;
                s.browser_divider
                    .shares
                    .insert(Beside::Browser(id(0)), (across, 0.6));
                cx.notify();
            });
            browser.update(cx, |b, cx| b.request(None, Some(direction), cx));
            settle(cx);
            focus_composer(&shell, cx);
            let before = page_bounds(&browser, cx);
            let split = shell.read_with(cx, |s, _| s.browser_divider.laid_out.get().unwrap().split);
            assert!(shell.read_with(cx, |s, _| !s.visible_leaves().is_empty()));

            press("browser-maximise", cx);
            assert!(maximised(&shell, cx) && has_keys(&shell, cx));
            let over = page_bounds(&browser, cx);
            assert_eq!(over.left(), split.left());
            assert_eq!(over.bottom_right(), split.bottom_right());
            assert!(shell.read_with(cx, |s, _| s.visible_leaves().is_empty()));

            press("browser-restore", cx);
            assert!(!maximised(&shell, cx));
            assert_eq!(page_bounds(&browser, cx), before);
            browser.read_with(cx, |b, _| {
                assert!(matches!(b.mode, Mode::Live) && b.loaded && b.status.is_none());
            });
        }
    }

    /// What needs the chat brings it back, and what doesn't leaves the
    /// page maximised with the keyboard.
    #[gpui::test]
    fn a_maximised_page_gives_way_to_what_needs_the_chat(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        let maximise = |cx: &mut VisualTestContext| {
            if !maximised(&shell, cx) {
                run(&shell, prefix::Cmd::MaximiseBrowser, cx);
            }
            assert!(maximised(&shell, cx) && has_keys(&shell, cx));
        };

        // An agent opening a page here, and focus given back by an overlay.
        maximise(cx);
        let open = chasm_protocol::OpenBrowser {
            session: id(0),
            split: Some(Direction::Left),
            url: None,
            call: Some(4),
        };
        shell.update_in(cx, |s, w, cx| {
            s.request_browser(&open, w, cx);
            s.focus_selected = true;
        });
        settle(cx);
        let hub = shell.read_with(cx, |s, _| s.hub.clone());
        let taken = hub.read_with(cx, |h, _| h.browser_replies.clone());
        assert_eq!(taken, [(4, Ok(Default::default()))]);
        assert!(maximised(&shell, cx) && has_keys(&shell, cx));
        // Esc is the page's.
        cx.simulate_keystrokes("escape");
        assert!(maximised(&shell, cx));

        // The composer asked for.
        run(&shell, prefix::Cmd::FocusComposer, cx);
        assert!(!maximised(&shell, cx) && !has_keys(&shell, cx));

        // The chat selected again, as by its sidebar line.
        maximise(cx);
        shell.update(cx, |s, cx| s.show(Selection::Agent(id(0)), cx));
        settle(cx);
        assert!(!maximised(&shell, cx) && !has_keys(&shell, cx));

        // Notes the chat took.
        maximise(cx);
        browser.update(cx, |_, cx| cx.emit(NotesSent));
        settle(cx);
        assert!(!maximised(&shell, cx));

        // Something else selected, whoever selected it.
        maximise(cx);
        shell.update(cx, |s, cx| {
            s.loose = Some(Selection::Agent(id(7)));
            cx.notify();
        });
        settle(cx);
        assert!(!maximised(&shell, cx));
        shell.update(cx, |s, cx| {
            s.loose = None;
            cx.notify();
        });
        settle(cx);
        assert!(!maximised(&shell, cx));

        // The changes panel takes its place, and it comes back beside.
        maximise(cx);
        run(&shell, prefix::Cmd::ToggleChanges, cx);
        assert!(!maximised(&shell, cx));
        run(&shell, prefix::Cmd::MaximiseBrowser, cx);
        assert!(maximised(&shell, cx));
        assert!(shell.read_with(cx, |s, _| s.shown_changes().is_none()));
    }

    /// `close-pane` closes a maximised browser rather than the chat under
    /// it, and `maximise-browser` opens a hidden one.
    #[gpui::test]
    fn closing_a_maximised_browser_shows_the_chat(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        run(&shell, prefix::Cmd::ToggleBrowser, cx);
        assert!(!shell.read_with(cx, |s, cx| s.browser_open(id(0), cx)));
        run(&shell, prefix::Cmd::MaximiseBrowser, cx);
        assert!(maximised(&shell, cx));
        run(&shell, prefix::Cmd::ToggleBrowser, cx);
        assert!(!maximised(&shell, cx));
        assert!(!shell.read_with(cx, |s, cx| s.browser_open(id(0), cx)));

        run(&shell, prefix::Cmd::MaximiseBrowser, cx);
        run(&shell, prefix::Cmd::ClosePane, cx);
        shell.read_with(cx, |s, _| {
            assert!(s.browsers.is_empty() && !s.beside_maximised());
            assert!(s.slots.contains_key(&id(1)) && !s.panes_covered());
        });
        assert!(!has_keys(&shell, cx));
    }

    /// A device shows where the browser goes, and only beside what is in
    /// its worktree; one of the two shows at a time.
    #[gpui::test]
    fn a_device_shows_in_the_browser_s_place(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        shell.update(cx, |s, _| s.window_visible = true);
        let drive = |words: &[&str], cx: &mut VisualTestContext| {
            let said = shell.update_in(cx, |s, w, cx| s.drive_device(words, w, cx));
            settle(cx);
            said.unwrap()
        };
        let device_shown = |cx: &mut VisualTestContext| {
            let shown = shell.read_with(cx, |s, cx| s.device_shown(cx));
            assert_eq!(cx.debug_bounds("device-screen").is_some(), shown);
            shown
        };
        // Opening it hides the browser, which keeps its page.
        drive(&["booting", "it"], cx);
        assert!(device_shown(cx));
        assert!(!shell.read_with(cx, |s, cx| s.browser_open(id(0), cx)));

        // The browser asked for covers it, and hiding that shows it again.
        run(&shell, prefix::Cmd::ToggleBrowser, cx);
        assert!(!device_shown(cx));
        run(&shell, prefix::Cmd::ToggleBrowser, cx);
        assert!(device_shown(cx));

        // The changes panel takes its place, as it does the browser's.
        run(&shell, prefix::Cmd::ToggleChanges, cx);
        assert!(!device_shown(cx));
        run(&shell, prefix::Cmd::ToggleChanges, cx);
        assert!(device_shown(cx));

        // Its divider drags, and double clicks back.
        let width =
            |cx: &mut VisualTestContext| cx.debug_bounds("device-screen").unwrap().size.width;
        let before = width(cx);
        let grab = cx.debug_bounds("browser-divider").unwrap().center();
        cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
        for dx in [-20., -60.] {
            cx.simulate_mouse_move(
                grab + point(px(dx), px(0.)),
                MouseButton::Left,
                Modifiers::none(),
            );
        }
        cx.simulate_mouse_up(
            grab - point(px(60.), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        settle(cx);
        assert!((width(cx) - before - px(60.)).abs() < px(2.));

        // Another worktree's chat has no device beside it.
        shell.update(cx, |s, cx| {
            s.loose = Some(Selection::Agent(id(7)));
            cx.notify();
        });
        settle(cx);
        assert!(!device_shown(cx));
        shell.update(cx, |s, cx| {
            s.loose = None;
            cx.notify();
        });
        settle(cx);

        // Maximised it covers the tabs, with its control strip, and goes
        // back as wide as it was.
        let before = width(cx);
        for (press, over) in [("device-maximise", true), ("device-restore", false)] {
            let at = cx.debug_bounds(press).expect("a button").center();
            cx.simulate_click(at, Modifiers::none());
            settle(cx);
            assert_eq!(maximised(&shell, cx), over);
            assert!(device_shown(cx) && cx.debug_bounds("device-strip").is_some());
            assert_eq!(shell.read_with(cx, |s, _| s.panes_covered()), over);
            assert!(cx.update(|w, cx| shell.read(cx).device_has_keys(w, cx)));
        }
        assert_eq!(width(cx), before);
        // The browser's own command does the same, and the way back to the
        // chat uncovers it.
        run(&shell, prefix::Cmd::MaximiseBrowser, cx);
        assert!(maximised(&shell, cx) && width(cx) > before);
        cx.simulate_keystrokes("shift-escape");
        settle(cx);
        assert!(!maximised(&shell, cx) && device_shown(cx));

        // With the keys it is what `close-pane` closes, and the chat has
        // them next.
        drive(&["focus"], cx);
        assert!(cx.update(|w, cx| shell.read(cx).device_has_keys(w, cx)));
        cx.simulate_keystrokes("shift-escape");
        settle(cx);
        assert!(!cx.update(|w, cx| shell.read(cx).device_has_keys(w, cx)));
        assert!(device_shown(cx));
        drive(&["focus"], cx);
        run(&shell, prefix::Cmd::ClosePane, cx);
        assert!(!device_shown(cx));
        assert!(shell.read_with(cx, |s, _| s.slots.contains_key(&id(1))));
    }

    /// The changes panel takes the place of the page that has the keys, and
    /// its keys go on working with a chat selected under it.
    #[gpui::test]
    fn the_changes_panels_key_works_from_a_page(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        crate::shell::covered_keys_tests::bind(cx);
        load(&browser, cx);
        cx.update(|window, cx| browser.update(cx, |b, cx| b.focus(window, cx)));
        cx.run_until_parked();
        assert!(has_keys(&shell, cx));
        for wanted in [true, false, true] {
            cx.simulate_keystrokes(crate::shell::covered_keys_tests::MAXIMISE);
            settle(cx);
            assert_eq!(shell.read_with(cx, |s, _| s.changes_maximised()), wanted);
            // As when an overlay closes: what is covered doesn't take them.
            shell.update(cx, |s, cx| {
                s.focus_selected = true;
                cx.notify();
            });
            settle(cx);
        }
    }

    /// A device over the tabs has the keys, as the changes panel and a
    /// browser do there, whatever had them and with whatever is selected.
    #[gpui::test]
    fn what_covers_the_tabs_takes_the_keys(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        shell.update(cx, |s, _| s.window_visible = true);
        let gone = cx.update(|_, cx| cx.focus_handle());
        let refocus = |cx: &mut VisualTestContext| {
            // As when an overlay closes.
            shell.update(cx, |s, cx| {
                s.focus_selected = true;
                cx.notify();
            });
            settle(cx);
        };
        run(&shell, prefix::Cmd::MaximiseBrowser, cx);
        assert!(maximised(&shell, cx) && has_keys(&shell, cx));
        cx.update(|w, cx| w.focus(&gone, cx));
        settle(cx);
        assert!(has_keys(&shell, cx));
        run(&shell, prefix::Cmd::MaximiseBrowser, cx);

        shell
            .update_in(cx, |s, w, cx| s.drive_device(&["booting", "it"], w, cx))
            .unwrap();
        settle(cx);
        run(&shell, prefix::Cmd::MaximiseBrowser, cx);
        let device =
            |cx: &mut VisualTestContext| cx.update(|w, cx| shell.read(cx).device_has_keys(w, cx));
        assert!(maximised(&shell, cx) && device(cx));
        refocus(cx);
        assert!(device(cx));
        focus_composer(&shell, cx);
        refocus(cx);
        assert!(device(cx));
        cx.update(|w, cx| w.focus(&gone, cx));
        settle(cx);
        assert!(device(cx));
    }

    /// A page held still to mark an area keeps its size.
    #[gpui::test]
    fn a_page_being_marked_is_not_maximised(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        browser.update(cx, |b, cx| {
            b.mode = Mode::Frozen {
                frame: Frame::new(1, 1, vec![255; 4], br#"{"width":300,"height":200}"#).unwrap(),
                size: size(px(300.), px(200.)),
                drag: None,
                crop: None,
            };
            cx.notify();
        });
        run(&shell, prefix::Cmd::MaximiseBrowser, cx);
        assert!(!maximised(&shell, cx));
        assert!(hint(&shell, cx).is_some_and(|h| h.starts_with("An area of the page")));
    }

    fn over(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> Over {
        browser.read_with(cx, |b, _| b.over.get())
    }

    /// Whether the page draws, as the last frame left it.
    #[cfg(target_os = "linux")]
    fn draws(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> bool {
        browser.read_with(cx, |b, _| b.host.shown())
    }

    /// Where the frame's layers are over the page, in the window: what a
    /// native page is cut away under.
    fn cut(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> Vec<chasm_ui::float::Hole> {
        let page = page_bounds(browser, cx);
        let mut holes = cx.update(|w, _| chasm_ui::float::holes(page, w));
        for hole in &mut holes {
            hole.bounds.origin += page.origin;
        }
        holes.retain(|h| h.bounds.intersects(&page));
        holes
    }

    /// Rests the pointer on the line of agent 1, which isn't selected,
    /// until its hover card shows, and returns where that is.
    fn rest_on_a_line(cx: &mut VisualTestContext) -> Rect {
        let line = Box::leak(format!("agent-{}", id::<SessionId>(1)).into_boxed_str());
        let line = cx.debug_bounds(line).expect("agent 1 has a line");
        let at = gpui::point(line.left() + px(40.), line.center().y);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.executor().advance_clock(crate::sidebar::peek::DWELL * 2);
        cx.run_until_parked();
        cx.debug_bounds("hover-card").expect("a hover card")
    }

    #[gpui::test]
    fn a_hover_card_leaves_the_page_in_view_and_live(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        rest_on_a_line(cx);
        assert_eq!(over(&browser, cx), Over::Nothing);
        #[cfg(target_os = "linux")]
        assert!(draws(&browser, cx));

        // The page comes under the open card, whose sidebar has nothing
        // new to show.
        run(&shell, prefix::Cmd::MaximiseBrowser, cx);
        assert!(maximised(&shell, cx));
        let card = cx.debug_bounds("hover-card").expect("the card stays");
        assert!(card.intersects(&page_bounds(&browser, cx)));
        // Still so in later frames.
        for _ in 0..3 {
            let cut = cut(&browser, cx);
            assert_eq!(cut.len(), 1, "{cut:?}");
            assert_eq!(cut[0].bounds, card);
            assert_eq!(cut[0].radius, crate::style::radius::R8);
            assert!(!cut[0].shadows.is_empty());
            assert_eq!(over(&browser, cx), Over::Nothing);
            shell.update(cx, |_, cx| cx.notify());
            settle(cx);
        }
        #[cfg(target_os = "linux")]
        assert!(draws(&browser, cx));

        // It goes with the pointer, and the page is whole again.
        cx.simulate_mouse_move(card.center(), None, Modifiers::none());
        settle(cx);
        assert_eq!(cx.debug_bounds("hover-card"), None);
        assert!(cut(&browser, cx).is_empty());
        assert_eq!(over(&browser, cx), Over::Nothing);
    }

    #[gpui::test]
    fn a_popover_leaves_the_page_in_view_without_its_input(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        run(&shell, prefix::Cmd::MaximiseBrowser, cx);
        shell.update_in(cx, |s, w, cx| s.open_processes(None, w, cx));
        settle(cx);
        assert_eq!(over(&browser, cx), Over::Part);
        #[cfg(target_os = "linux")]
        assert!(draws(&browser, cx));
        let holes = cut(&browser, cx);
        assert_eq!(holes.len(), 1, "{holes:?}");
        assert!(shell.read_with(cx, |s, cx| !s.annotate_key_applies(cx)));

        // A press on the page beside the popover closes it, and isn't the
        // page's.
        let page = page_bounds(&browser, cx);
        let beside = page.bottom_right() - gpui::point(px(20.), px(60.));
        assert!(!holes[0].bounds.contains(&beside));
        cx.simulate_mouse_down(beside, MouseButton::Left, Modifiers::none());
        #[cfg(target_os = "linux")]
        assert_eq!(browser.read_with(cx, |b, _| b.host.pressed.get()), 0);
        cx.simulate_mouse_up(beside, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert!(shell.read_with(cx, |s, _| s.processes.is_none()));
        assert_eq!(over(&browser, cx), Over::Nothing);
        assert!(cut(&browser, cx).is_empty());
    }

    /// The prefix has the keys for the next one alone.
    #[gpui::test]
    fn the_armed_prefix_leaves_the_page_in_view(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        shell.update_in(cx, |s, w, cx| s.arm_prefix(w, cx));
        settle(cx);
        assert_eq!(over(&browser, cx), Over::Part);
        #[cfg(target_os = "linux")]
        assert!(draws(&browser, cx));
        shell.update_in(cx, |s, w, cx| s.cancel_prefix(w, cx));
        settle(cx);
        assert_eq!(over(&browser, cx), Over::Nothing);
    }

    #[gpui::test]
    fn only_a_page_out_of_view_takes_another_size_or_theme(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        let phone = Some("390x844".parse().unwrap());
        let allows = |size, cx: &mut VisualTestContext| {
            browser.read_with(cx, |b, _| b.allows_look(size, None))
        };
        use chasm_protocol::PageTheme::{Dark, Light};
        let takes = |theme, cx: &mut VisualTestContext| {
            browser.read_with(cx, |b, _| b.allows_look(None, Some(theme)))
        };
        let pane = page_bounds(&browser, cx).size;
        let side = |p: gpui::Pixels| f32::from(p).round() as u32;
        let (w, h) = (side(pane.width), side(pane.height));
        assert_eq!(allows(None, cx), Ok(true));
        assert_eq!(allows(Some((w, h).try_into().unwrap()), cx), Ok(true));
        let refused = allows(phone, cx).unwrap_err();
        assert!(
            refused.contains(&format!("in view beside its chat at {w}x{h}")),
            "{refused}"
        );
        cx.update(|_, cx| cx.set_global(PageAppearance::Light));
        assert_eq!(takes(Light, cx), Ok(true));
        let refused = takes(Dark, cx).unwrap_err();
        assert!(refused.contains("beside its chat in light"), "{refused}");

        shell.update_in(cx, |s, w, cx| s.open_project(w, cx));
        settle(cx);
        assert_eq!(allows(phone, cx), Ok(false));
        assert_eq!(takes(Dark, cx), Ok(false));
        // One that never painted isn't in view, whatever covers it.
        browser.update(cx, |b, _| {
            b.over.set(Over::Nothing);
            b.bounds.set(Default::default());
        });
        assert_eq!(allows(phone, cx), Ok(false));
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn a_page_loses_an_agent_s_theme_as_it_shows(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        shell.update_in(cx, |s, w, cx| s.open_project(w, cx));
        settle(cx);
        let theme = |cx: &mut VisualTestContext| browser.read_with(cx, |b, _| b.host.theme());
        browser.read_with(cx, |b, _| b.host.set_theme(Some(true)));
        // The user's own choice doesn't end it, and isn't changed by it.
        cx.update(|_, cx| cx.set_global(PageAppearance::Light));
        cx.run_until_parked();
        assert_eq!(theme(cx), Some(true));
        assert!(!browser.read_with(cx, |b, _| b.dark));
        shell.update(cx, |s, cx| {
            s.chooser = None;
            cx.notify();
        });
        settle(cx);
        assert_eq!(theme(cx), None);
    }

    #[gpui::test]
    fn a_sheet_hides_the_page(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        #[cfg(target_os = "linux")]
        assert!(draws(&browser, cx));
        shell.update_in(cx, |s, w, cx| s.open_project(w, cx));
        settle(cx);
        assert!(shell.read_with(cx, |s, _| s.dims_window()));
        assert_eq!(over(&browser, cx), Over::Whole);
        #[cfg(target_os = "linux")]
        assert!(!draws(&browser, cx));
    }

    fn press(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_click(at, Modifiers::none());
        settle(cx);
    }

    fn dark(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> bool {
        browser.read_with(cx, |b, _| b.dark)
    }

    #[gpui::test]
    fn pages_follow_the_system_and_not_the_theme_until_told(cx: &mut TestAppContext) {
        use chasm_config::{ThemeId, ThemeSetting};
        use chasm_ui::theme;

        let (_, browser, cx) = shown(cx);
        load(&browser, cx);
        cx.update(|_, cx| {
            theme::init(cx);
            theme::set_system_dark(false, cx);
            let (light, dark) = (ThemeId::CatppuccinLatte, ThemeId::Default);
            theme::set_theme_config(ThemeSetting::Fixed(ThemeId::Dracula), light, dark, cx);
            assert!(theme::is_dark(cx) && !theme::system_dark(cx));
        });
        settle(cx);
        assert!(!dark(&browser, cx));
        // The system switches by itself, under the same theme.
        cx.update(|_, cx| theme::set_system_dark(true, cx));
        settle(cx);
        assert!(dark(&browser, cx));

        for (choice, want) in [(PageAppearance::Light, false), (PageAppearance::Dark, true)] {
            cx.update(|_, cx| cx.set_global(choice));
            for system in [true, false] {
                cx.update(|_, cx| theme::set_system_dark(system, cx));
                settle(cx);
                assert_eq!(dark(&browser, cx), want, "{choice:?}, system {system}");
            }
        }
        cx.update(|_, cx| cx.set_global(PageAppearance::Auto));
        settle(cx);
        assert!(!dark(&browser, cx));
    }

    #[gpui::test]
    fn the_appearance_menu_turns_every_page_and_is_stored(cx: &mut TestAppContext) {
        let (shell, browser, cx) = shown(cx);
        load(&browser, cx);
        cx.update(|_, cx| chasm_ui::theme::set_system_dark(false, cx));
        let other = shell.update_in(cx, |s, w, cx| s.create_browser(id(1), w, cx));
        settle(cx);

        // The page shows beside the menu, without its input.
        press("browser-appearance", cx);
        assert!(browser.read_with(cx, |b, _| b.appearance_menu && !b.takes_input()));
        assert_eq!(over(&browser, cx), Over::Nothing);
        assert_eq!(cut(&browser, cx).len(), 1);
        // The button closes it again.
        press("browser-appearance", cx);
        assert!(browser.read_with(cx, |b, _| b.takes_input()));

        press("browser-appearance", cx);
        press("menu-item-2", cx);
        assert!(browser.read_with(cx, |b, _| b.takes_input()));
        assert!(cut(&browser, cx).is_empty());
        assert!(dark(&browser, cx) && dark(&other, cx));
        // One opened later is dark too.
        let later = shell.update_in(cx, |s, w, cx| s.create_browser(id(2), w, cx));
        assert!(dark(&later, cx));
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let stored = hub.read_with(cx, |hub, _| {
            (hub.acted().iter().rev()).find_map(|(_, action)| match action {
                Action::SetDisplayState { display } => Some(display.clone()),
                _ => None,
            })
        });
        assert_eq!(
            PageAppearance::parse(stored.as_deref()),
            PageAppearance::Dark
        );
    }

    #[gpui::test]
    fn the_appearance_kept_is_back_after_a_restart(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        cx.update(|_, cx| crate::shell::init(cx));
        let kept = r#"{"browser_appearance":"dark"}"#;
        crate::shell::sidebar_toggle::tests::load_rows(cx, 0, kept, None, rows(1, 0));
        settle(cx);
        cx.update(|_, cx| chasm_ui::theme::set_system_dark(false, cx));
        let browser = shell.update_in(cx, |s, w, cx| s.create_browser(id(0), w, cx));
        assert!(dark(&browser, cx));
        assert!(
            shell.read_with(cx, |s, _| s.display_sent.is_none()),
            "a choice read isn't stored again"
        );
    }
}
