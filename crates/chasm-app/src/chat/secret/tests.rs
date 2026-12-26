use super::*;
use crate::chat::{
    find::tests::frames,
    tests::{asked, running_live, sent, text},
};
use chasm_protocol::secret::Pending;

fn show(
    cx: &mut gpui::TestAppContext,
) -> (
    Entity<ChatView>,
    Entity<Field>,
    &mut gpui::VisualTestContext,
) {
    let mut live = running_live();
    live.draft.text = "public draft".into();
    live.secret = Some(Pending {
        id: "test".into(),
        deadline_ms: 123,
    });
    let (chat, cx) = asked(cx, live);
    let (hub, id, field) = chat.read_with(cx, |chat, _| {
        let c = chat.secret.as_ref().unwrap();
        (chat.hub.clone(), c.pending.unwrap(), c.field.clone())
    });
    hub.update(cx, |h, cx| {
        h.answer(
            id,
            Ok(FetchBody::Secret(Reply::Metadata(Label {
                name: "TOKEN".into(),
                purpose: "Test".into(),
            }))),
            cx,
        )
    });
    frames(cx);
    cx.update(|window, cx| assert!(!chat.read(cx).secret_focused(window, cx)));
    let at = cx.debug_bounds("secret-field").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    frames(cx);
    cx.update(|window, cx| assert!(chat.read(cx).secret_focused(window, cx)));
    (chat, field, cx)
}

#[gpui::test]
fn marking_an_empty_range_finishes_composition(cx: &mut gpui::TestAppContext) {
    let (_, field, cx) = show(cx);
    cx.simulate_input("value");
    cx.update(|w, cx| {
        field.update(cx, |f, cx| {
            f.replace_and_mark_text_in_range(None, "xyz", Some(1..2), w, cx);
            let selection = f.selection();
            f.replace_and_mark_text_in_range(None, "", None, w, cx);
            assert!(f.valid(), "{selection:?}");
            assert_eq!(selection, 6..7);
        })
    });
}

#[gpui::test]
fn recovery_does_not_need_a_further_live_update(cx: &mut gpui::TestAppContext) {
    use chasm_client::Event;
    let (chat, _, cx) = show(cx);
    let hub = chat.read_with(cx, |chat, _| chat.hub.clone());
    hub.update(cx, |h, cx| {
        h.apply_events(
            vec![Event::Welcome {
                instance: "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap(),
                build_id: "test".into(),
                build_seq: 1,
                projection_epoch: 1,
                phase: chasm_protocol::DaemonPhase::Recovering { done: 0, total: 1 },
                store_id: String::new(),
            }],
            cx,
        )
    });
    frames(cx);
    chat.read_with(cx, |c, _| assert!(c.secret.is_none()));
    hub.update(cx, |h, cx| h.apply_events(vec![Event::DaemonReady], cx));
    frames(cx);
    chat.read_with(cx, |c, _| assert!(c.secret.is_some()));
}

#[gpui::test]
fn failed_delivery_is_visible_after_settlement(cx: &mut gpui::TestAppContext) {
    let (chat, _, cx) = show(cx);
    cx.simulate_input("synthetic");
    let (hub, id) = chat.update(cx, |chat, cx| {
        chat.submit_secret("test", true, cx);
        (
            chat.hub.clone(),
            chat.secret.as_ref().unwrap().pending.unwrap(),
        )
    });
    crate::chat::tests::serve_live(cx, vec![(1, running_live())], 1);
    frames(cx);
    hub.update(cx, |h, cx| {
        h.answer(id, Ok(FetchBody::Secret(Reply::Failed)), cx)
    });
    frames(cx);
    chat.read_with(cx, |chat, cx| {
        assert!(chat.actions.read(cx).notice(chat.session).is_some())
    });
}

#[gpui::test]
fn long_secret_keeps_the_caret_in_the_field(cx: &mut gpui::TestAppContext) {
    let (_, _, cx) = show(cx);
    cx.simulate_input(&"a".repeat(512));
    frames(cx);
    let bounds = cx.debug_bounds("secret-field").unwrap();
    let caret = cx.debug_bounds("secret-caret").unwrap();
    assert!(bounds.contains(&caret.center()) && caret.size.width > gpui::px(0.));
}

#[gpui::test]
fn disabled_field_ignores_paste(cx: &mut gpui::TestAppContext) {
    let (_, field, cx) = show(cx);
    cx.update(|w, cx| {
        cx.set_global(chasm_editor::ClipboardOverride(Some(
            gpui::ClipboardItem::new_string(String::new()),
        )));
        field.update(cx, |f, cx| {
            f.take();
            f.key(
                &gpui::KeyDownEvent {
                    keystroke: gpui::Keystroke::parse(chasm_editor::secondary!("v")).unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                w,
                cx,
            );
            assert!(f.error.is_none());
        });
    });
}

#[gpui::test]
fn another_window_settling_drops_the_field_and_keeps_approval(cx: &mut gpui::TestAppContext) {
    let (chat, field, cx) = show(cx);
    let mut live = running_live();
    live.state
        .open_requests
        .push(crate::chat::tests::approval("approval", "echo test"));
    live.secret = Some(Pending {
        id: "test".into(),
        deadline_ms: 123,
    });
    crate::chat::tests::serve_live(cx, vec![(1, live.clone())], 1);
    frames(cx);
    cx.simulate_keystrokes("1 enter");
    frames(cx);
    field.read_with(cx, |f, _| assert_eq!(f.value, "1"));
    assert_eq!(sent(cx), 0);
    live.secret = None;
    crate::chat::tests::serve_live(cx, vec![(1, live)], 2);
    frames(cx);
    field.read_with(cx, |f, _| assert!(f.value.is_empty()));
    chat.read_with(cx, |c, cx| {
        assert!(c.secret.is_none());
        assert_eq!(c.live_ref(cx).unwrap().state.open_requests.len(), 1);
    });
}

#[gpui::test]
fn masked_paste_is_atomic_and_requires_a_click(cx: &mut gpui::TestAppContext) {
    let (chat, field, cx) = show(cx);
    cx.simulate_input("ä🧪");
    cx.update(|w, cx| {
        field.update(cx, |f, cx| {
            assert_eq!(f.mask(), "••");
            assert_eq!(f.text_for_range(0..99, &mut None, w, cx).unwrap(), "••");
        })
    });
    let paste = |s: &str, cx: &mut gpui::VisualTestContext| {
        let item = gpui::ClipboardItem::new_string(s.into());
        cx.update(|_, cx| cx.set_global(chasm_editor::ClipboardOverride(Some(item))));
        cx.simulate_keystrokes(chasm_editor::secondary!("v"));
        frames(cx);
    };
    paste("invalid\n", cx);
    field.read_with(cx, |f, _| {
        assert_eq!(f.value, "ä🧪");
        assert!(!f.valid());
    });
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    paste("  synthetic  ", cx);
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("fixture clipboard".into()))
    });
    for keys in [
        chasm_editor::secondary!("a"),
        chasm_editor::secondary!("c"),
        chasm_editor::secondary!("x"),
        chasm_editor::secondary!("z"),
        "enter",
    ] {
        cx.simulate_keystrokes(keys);
    }
    frames(cx);
    field.read_with(cx, |f, _| assert_eq!(f.value, "  synthetic  "));
    cx.update(|_, cx| {
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("fixture clipboard")
        )
    });
    let at = cx.debug_bounds("secret-Provide").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    frames(cx);
    chat.update(cx, |c, cx| c.submit_secret("test", true, cx));
    field.read_with(cx, |f, _| assert!(f.value.is_empty() && !f.enabled));
    chat.read_with(cx, |c, cx| {
        let submitted = c
            .hub
            .read(cx)
            .asked()
            .iter()
            .filter_map(|(_, req)| match req {
                FetchReq::Secret {
                    request: Request::Provide { answer, .. },
                    ..
                } => Some(answer.bytes()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(submitted, [b"  synthetic  ".as_slice()]);
    });
    assert_eq!(text(&chat, cx), "public draft");
    assert_eq!(sent(cx), 0);
}

#[gpui::test]
fn suspension_and_disconnect_clear_even_a_retained_field(cx: &mut gpui::TestAppContext) {
    let (chat, field, cx) = show(cx);
    cx.simulate_input("example");
    chat.update(cx, |c, cx| c.set_mode(Mode::Suspended, cx));
    field.read_with(cx, |f, _| assert!(f.value.is_empty() && !f.enabled));
    chat.update(cx, |c, cx| c.set_mode(Mode::Active, cx));
    let (hub, field) = chat.read_with(cx, |c, _| {
        (c.hub.clone(), c.secret.as_ref().unwrap().field.clone())
    });
    field.update(cx, |f, cx| {
        assert!(f.value.is_empty());
        f.replace(None, "example", false, cx);
    });
    hub.update(cx, |h, cx| {
        h.apply_events(
            vec![chasm_client::Event::State(
                chasm_client::ConnState::Disconnected,
            )],
            cx,
        )
    });
    frames(cx);
    field.read_with(cx, |f, _| assert!(f.value.is_empty() && !f.enabled));
    assert_eq!(text(&chat, cx), "public draft");
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[gpui::test]
fn primary_selection_pastes_into_secret_and_never_leaks_out(cx: &mut gpui::TestAppContext) {
    let (chat, field, cx) = show(cx);
    let at = cx.debug_bounds("secret-field").unwrap().center();

    // Middle click focuses an unfocused field and pastes PRIMARY.
    cx.update(|window, cx| {
        window.blur(cx);
        cx.write_to_primary(gpui::ClipboardItem::new_string("prim-token".into()));
    });
    cx.simulate_mouse_down(at, MouseButton::Middle, gpui::Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Middle, gpui::Modifiers::none());
    frames(cx);
    cx.update(|window, cx| assert!(chat.read(cx).secret_focused(window, cx)));
    field.read_with(cx, |f, _| assert_eq!(f.value, "prim-token"));

    // Shift+Insert replaces the current selection from PRIMARY.
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    cx.update(|_, cx| {
        cx.write_to_primary(gpui::ClipboardItem::new_string("new-secret".into()));
    });
    cx.simulate_keystrokes("shift-insert");
    frames(cx);
    field.read_with(cx, |f, _| assert_eq!(f.value, "new-secret"));

    // Invalid PRIMARY text sets validation error without clobbering the value.
    cx.update(|_, cx| {
        cx.write_to_primary(gpui::ClipboardItem::new_string("bad\nsecret".into()));
    });
    cx.simulate_keystrokes("shift-insert");
    frames(cx);
    field.read_with(cx, |f, _| {
        assert_eq!(f.value, "new-secret");
        assert!(!f.valid());
    });

    // Selecting, copying, or cutting in the secret field NEVER writes the secret to PRIMARY.
    cx.update(|_, cx| {
        cx.write_to_primary(gpui::ClipboardItem::new_string("outside-primary".into()));
    });
    for keys in [
        chasm_editor::secondary!("a"),
        chasm_editor::secondary!("c"),
        chasm_editor::secondary!("x"),
    ] {
        cx.simulate_keystrokes(keys);
    }
    cx.simulate_click(at, gpui::Modifiers::none());
    frames(cx);
    cx.update(|_, cx| {
        assert_eq!(
            cx.read_from_primary().and_then(|i| i.text()).as_deref(),
            Some("outside-primary")
        );
    });

    // Disabled field ignores primary paste.
    field.update(cx, |f, _| {
        f.take();
    });
    cx.update(|_, cx| {
        cx.write_to_primary(gpui::ClipboardItem::new_string("should-not-paste".into()));
    });
    cx.simulate_mouse_down(at, MouseButton::Middle, gpui::Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Middle, gpui::Modifiers::none());
    cx.simulate_keystrokes("shift-insert");
    frames(cx);
    field.read_with(cx, |f, _| {
        assert!(f.value.is_empty());
        assert!(f.error.is_none());
    });
}
