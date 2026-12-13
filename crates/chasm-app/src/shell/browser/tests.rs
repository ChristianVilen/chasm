use super::*;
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
                        q.background.as_solid() == Some(style::alpha(style::well(), 0.42).into())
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
            let note = chasm_model::browser_note::parse(&sent.text).unwrap();
            assert_eq!(note.comment, "fix\ngap");
            assert!(note.layout.contains("button"));
            assert!(matches!(
                &sent.attachments[..],
                [chasm_model::Attachment::Image {
                    width: 150,
                    height: 70,
                    ..
                }]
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
        assert!(!b.host.has_page());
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
