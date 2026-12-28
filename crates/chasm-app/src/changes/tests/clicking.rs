//! Clicks and drags on the code of the diff's lines.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Modifiers, Point, point};

use super::*;

/// A point in the code of row `row`, `x` from the panel's left.
fn at(view: &Entity<ChangesView>, row: usize, x: f32, cx: &mut VisualTestContext) -> Point<Pixels> {
    let bounds = view.read_with(cx, |view, _| {
        let ix = view.items.iter().position(|i| *i == Item::Row(0, row));
        view.list.bounds_for_item(ix.unwrap()).unwrap()
    });
    point(bounds.left() + px(x), bounds.center().y)
}

fn press(at: Point<Pixels>, clicks: usize, cx: &mut VisualTestContext) {
    cx.simulate_event(gpui::MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: clicks,
        first_mouse: false,
    });
}

fn release(at: Point<Pixels>, clicks: usize, cx: &mut VisualTestContext) {
    cx.simulate_event(gpui::MouseUpEvent {
        position: at,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: clicks,
    });
    cx.run_until_parked_with_frame();
}

/// The lines the comment being written is on, and its text.
fn draft(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<(String, String)> {
    view.read_with(cx, |view, cx| {
        let range = view.drafting.as_ref()?.anchor.range.clone();
        Some((range, view.editor.read(cx).text().to_string()))
    })
}

#[gpui::test]
fn a_click_on_a_line_opens_a_comment_that_takes_the_keys(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        Actions::init(cx);
        chasm_ui::theme::init(cx);
        chasm_editor::init(cx);
        init(cx);
    });
    let (view, mut cx) = cx.add_window_view(|_, cx| ChangesView::new(Actions::global(cx), cx));
    let cx = &mut cx;
    cx.simulate_resize(gpui::size(px(700.), px(800.)));
    let referred = Rc::new(Cell::new(0));
    cx.update(|_, cx| {
        let referred = referred.clone();
        cx.on_action(move |_: &crate::chat::ReferInChat, _| referred.set(referred.get() + 1));
    });
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    listed(&view, cx);
    patched_with(&view, &[" keep", "-old words", "+new words", " tail"], cx);

    // A drag over the code selects it and opens nothing. The keys typed
    // then don't go to the composer.
    let (from, to) = (at(&view, 1, 80., cx), at(&view, 2, 120., cx));
    press(from, 1, cx);
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    release(to, 1, cx);
    let (from, to) = (at(&view, 2, 70., cx), at(&view, 2, 110., cx));
    press(from, 1, cx);
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    release(to, 1, cx);
    assert_eq!(draft(&view, cx), None);
    assert!(view.read_with(cx, |v, cx| v.selection.read(cx).range().is_some()));
    cx.simulate_keystrokes("a");
    assert_eq!(referred.get(), 0);

    // A double click selects a word.
    let word = at(&view, 1, 80., cx);
    for clicks in [1, 2] {
        press(word, clicks, cx);
        release(word, clicks, cx);
        assert_eq!(draft(&view, cx).is_some(), clicks == 1);
    }
    assert!(view.read_with(cx, |v, cx| v.selection.read(cx).range().is_some()));

    // A click opens a comment on the line, past the end of its code too.
    for (row, x, range) in [(2, 80., "2"), (1, 600., "2 (removed)")] {
        let line = at(&view, row, x, cx);
        press(line, 1, cx);
        release(line, 1, cx);
        assert_eq!(draft(&view, cx), Some((range.into(), String::new())));
    }
    cx.simulate_input("a note");
    assert_eq!(
        draft(&view, cx),
        Some(("2 (removed)".into(), "a note".into()))
    );
    assert_eq!(referred.get(), 0);

    // With text in it, a click elsewhere leaves it where it is.
    let other = at(&view, 0, 80., cx);
    press(other, 1, cx);
    release(other, 1, cx);
    cx.simulate_input("!");
    assert_eq!(
        draft(&view, cx),
        Some(("2 (removed)".into(), "a note!".into()))
    );
}
