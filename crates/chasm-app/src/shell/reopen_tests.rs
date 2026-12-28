//! A window opened on a chat whose state is already here, as after the
//! last window was closed: its first frame draws the whole chat.

use std::path::Path;

use chasm_core::channel::{Channel, ChannelPaths};
use chasm_ui::notify::{self, Tag};
use gpui::{AppContext as _, TestAppContext, VisualTestContext};

use super::approval_tests::{settle, shown};
use super::tests::id;
use super::*;
use crate::app_window;
use crate::notifications::Notifier;

/// Closes the window, then has `open` open another.
fn reopen_by(
    cx: &mut VisualTestContext,
    open: impl FnOnce(&mut App),
) -> (Entity<Shell>, VisualTestContext) {
    let paths = ChannelPaths::new(
        Channel::parse("test").unwrap(),
        Path::new("/nonexistent"),
        0,
    );
    cx.update(|window, cx| {
        let served = notify::Status::Authorized {
            alerts: true,
            badges: false,
        };
        notify::init_for_tests(cx, served);
        Notifier::init(&paths, cx);
        window.remove_window();
    });
    let app: &mut TestAppContext = cx;
    app.run_until_parked_with_frame();
    #[cfg(target_os = "linux")]
    {
        // Off until the user asks for banners.
        app.update(Notifier::toggle);
        app.run_until_parked_with_frame();
    }
    app.update(|cx| {
        app_window::init(
            move |_, cx| {
                let paths = paths.clone();
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| Root::new(paths, window, cx))
                })
            },
            cx,
        );
        assert!(app_window::current(cx).is_none());
        open(cx);
    });
    app.run_until_parked_with_frame();
    let root = app
        .update(|cx| app_window::current(cx))
        .expect("a window opened");
    let shell = root.read_with(app, |root, _| root.shell().clone()).unwrap();
    let mut cx = VisualTestContext::from_window(root.into(), app);
    settle(&mut cx);
    (shell, cx)
}

/// As a click on the Dock icon does.
fn reopen(cx: &mut VisualTestContext) -> (Entity<Shell>, VisualTestContext) {
    reopen_by(cx, |cx| {
        app_window::show(cx, |_, _| {});
    })
}

/// Agent 0's chat after reopening shows, with the keys in its composer.
fn assert_typing_in_chat(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.selected()),
        Some(Selection::Agent(id(0)))
    );
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().cloned().unwrap());
    let focus = chat.read_with(cx, |chat, cx| chat.composer_focus(cx).unwrap());
    assert!(cx.update(|window, cx| focus.contains_focused(window, cx)));
    let before = chat.read_with(cx, |chat, cx| {
        chat.composer_editor().read(cx).text().to_string()
    });
    cx.simulate_keystrokes("x");
    let after = chat.read_with(cx, |chat, cx| {
        chat.composer_editor().read(cx).text().to_string()
    });
    assert_eq!(after, format!("{before}x"));
}

#[gpui::test]
fn a_window_reopens_on_the_chat_and_its_draft(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx, 1, &[]);
    let cx = &mut cx;
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().cloned().unwrap());
    cx.update(|window, cx| {
        let focus = chat.read(cx).composer_focus(cx).unwrap();
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("h e y");
    drop((shell, chat));

    let (shell, mut cx) = reopen(cx);
    let cx = &mut cx;
    let chat = shell.read_with(cx, |shell, _| shell.selected_chat().cloned().unwrap());
    let text = chat.read_with(cx, |chat, cx| {
        chat.composer_editor().read(cx).text().to_string()
    });
    assert_eq!(text, "hey");
    assert_typing_in_chat(&shell, cx);
}

#[gpui::test]
fn a_banner_or_a_link_opens_a_window_on_the_chat(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx, 1, &[]);
    let cx = &mut cx;
    drop(shell);
    let session: SessionId = id(0);
    let (shell, mut cx) = reopen_by(cx, |cx| {
        let tag = Tag::new("test", session.to_string()).unwrap();
        Notifier::on_click(tag, None, cx)
    });
    let cx = &mut cx;
    assert_typing_in_chat(&shell, cx);
    drop(shell);
    let (shell, mut cx) = reopen_by(cx, |cx| {
        crate::instance::open_native(vec![format!("chasm://session/{session}")], cx)
    });
    let cx = &mut cx;
    assert_typing_in_chat(&shell, cx);
}
