//! The direct keys work wherever the keyboard focus was, also when what
//! had it isn't drawn: covered by the maximised changes panel, or gone.

use gpui::{FocusHandle, TestAppContext, VisualTestContext};

use super::subagent_tests::{show_loose, shown};
use super::*;
use crate::keymap::Keymap;

const MAXIMISE: &str = "shift-cmd-b";
const TOGGLE: &str = "cmd-b";
const SIDEBAR: &str = "ctrl-cmd-s";

/// Binds the keys macOS has by default on every platform.
fn bind(cx: &mut VisualTestContext) {
    let yaml = format!(
        "keys:\n  direct:\n    {MAXIMISE}: maximise-changes\n    {TOGGLE}: toggle-changes\n    {SIDEBAR}: toggle-sidebar\n"
    );
    let parsed = chasm_config::parse(&yaml, "", std::path::Path::new("/"));
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let keymap = Keymap::new(&Interaction {
        keys: parsed.config.unwrap().keys,
        ..Default::default()
    });
    cx.update(|_, cx| crate::keymap::apply(&keymap, cx));
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Panel {
    Hidden,
    Beside,
    Maximised,
}
use Panel::*;

fn panel(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Panel {
    shell.read_with(cx, |s, _| match s.shown_changes() {
        None => Hidden,
        Some(_) if s.changes_maximised() => Maximised,
        Some(_) => Beside,
    })
}

fn put(shell: &Entity<Shell>, to: Panel, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| match to {
        Hidden => s.close_changes(cx),
        to => {
            if s.shown_changes().is_none() {
                s.toggle_changes(window, cx);
            }
            s.maximise_changes(Some(to == Maximised), window, cx);
        }
    });
    cx.run_until_parked_with_frame();
    assert_eq!(panel(shell, cx), to);
}

/// Whether what has focus is drawn, in the shell.
fn on_something(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| shell.read(cx).focus.contains_focused(window, cx))
}

fn press(key: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    cx.run_until_parked_with_frame();
}

/// Presses the keys with the panel in each state and the focus put on
/// `focus`, `None` for nothing.
#[track_caller]
fn work_from(
    name: &str,
    focus: Option<&FocusHandle>,
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
) {
    for (key, results) in [
        (MAXIMISE, [Maximised, Maximised, Beside]),
        (TOGGLE, [Beside, Hidden, Hidden]),
    ] {
        for (from, wanted) in [Hidden, Beside, Maximised].into_iter().zip(results) {
            put(shell, from, cx);
            cx.update(|window, cx| match focus {
                Some(focus) => window.focus(focus, cx),
                None => window.blur(cx),
            });
            cx.run_until_parked_with_frame();
            press(key, cx);
            assert_eq!(panel(shell, cx), wanted, "{key} from {name}, {from:?}");
            assert!(on_something(shell, cx), "{key} from {name}, {from:?}");
        }
    }
}

#[gpui::test]
fn the_panels_keys_work_from_any_focus(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    bind(cx);
    let chat = shell.read_with(cx, |s, _| s.selected_chat().unwrap().clone());
    let composer = chat.read_with(cx, |c, cx| c.composer_focus(cx).unwrap());
    let transcript = chat.read_with(cx, |c, cx| c.transcript_focus(cx));
    let window = shell.read_with(cx, |s, _| s.focus.clone());
    put(&shell, Beside, cx);
    let changes = shell.read_with(cx, |s, cx| s.shown_changes().unwrap().focus_handle(cx));
    let gone = cx.update(|_, cx| cx.focus_handle());
    for (name, focus) in [
        ("the message box", Some(&composer)),
        ("the transcript", Some(&transcript)),
        ("the window", Some(&window)),
        ("the panel", Some(&changes)),
        ("something gone", Some(&gone)),
        ("nothing", None),
    ] {
        work_from(name, focus, &shell, cx);
    }
}

/// The panel stays maximised as another session is selected, and has the
/// keys, not the message box it covers.
#[gpui::test]
fn the_keys_work_after_another_session_is_selected_under_the_panel(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    bind(cx);
    for (n, key, wanted) in [(1, MAXIMISE, Beside), (0, TOGGLE, Hidden)] {
        put(&shell, Maximised, cx);
        show_loose(&shell, cx, n);
        assert_eq!(panel(&shell, cx), Maximised);
        cx.update(|window, cx| {
            let changes = shell.read(cx).shown_changes().unwrap().focus_handle(cx);
            assert!(changes.contains_focused(window, cx), "session {n}");
            // The menu bar's item for it isn't dimmed either.
            let item = crate::menu_bar::Command(prefix::Cmd::MaximiseChanges);
            assert!(window.is_action_available(&item, cx));
        });
        press(key, cx);
        assert_eq!(panel(&shell, cx), wanted, "{key}");
        // The panel hidden, the chat has the keys again.
        cx.update(|window, cx| {
            let chat = shell.read(cx).selected_chat().unwrap().read(cx);
            let typing = chat.composer_focus(cx).unwrap().is_focused(window);
            assert_eq!(typing, wanted == Hidden);
        });
    }
    // Every other direct key was lost with them.
    put(&shell, Maximised, cx);
    show_loose(&shell, cx, 1);
    press(SIDEBAR, cx);
    assert!(shell.read_with(cx, |s, _| s.sidebar_hidden));
}

/// What had the keys gets them back when it is drawn again, unless
/// something else took them.
#[gpui::test]
fn what_is_drawn_again_has_the_keys_again(cx: &mut TestAppContext) {
    let (shell, mut cx) = shown(cx);
    let cx = &mut cx;
    bind(cx);
    let chat = shell.read_with(cx, |s, _| s.selected_chat().unwrap().clone());
    let composer = chat.read_with(cx, |c, cx| c.composer_focus(cx).unwrap());
    put(&shell, Beside, cx);
    let changes = shell.read_with(cx, |s, cx| s.shown_changes().unwrap().focus_handle(cx));
    put(&shell, Hidden, cx);
    let window = shell.read_with(cx, |s, _| s.focus.clone());
    let show = |cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| {
            s.changes.as_mut().unwrap().open = true;
            cx.notify();
        });
        cx.run_until_parked_with_frame();
    };
    let lose = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.focus(&changes, cx));
        cx.run_until_parked_with_frame();
        assert!(cx.update(|w, _| window.is_focused(w)));
    };
    lose(cx);
    show(cx);
    assert!(cx.update(|w, _| changes.is_focused(w)));

    put(&shell, Hidden, cx);
    lose(cx);
    cx.update(|w, cx| w.focus(&composer, cx));
    cx.run_until_parked_with_frame();
    show(cx);
    assert!(cx.update(|w, _| composer.is_focused(w)));
}
