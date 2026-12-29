//! Reading the comments on their cards: selecting and copying what they
//! say, their menu, showing long ones whole and the keys that go through them.

use chasm_protocol::{Place, ReviewSide, ThreadOn, Unplaced};
use gpui::{Modifiers, Point, point};

use super::super::stepping::Marked;
use super::threads::{BLOB, checked, key, line, on, placed, review, shown, tell, thread};
use super::*;

/// The middle of what draws `item`, or of the part of it that shows.
fn middle(view: &Entity<ChangesView>, item: Item, cx: &mut VisualTestContext) -> Point<Pixels> {
    view.read_with(cx, |view, _| {
        let ix = view.items.iter().position(|i| *i == item).unwrap();
        let shown = view.list.bounds_for_item(ix).unwrap();
        shown.intersect(&view.list.viewport_bounds()).center()
    })
}

fn press(at: Point<Pixels>, button: MouseButton, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(at, button, Modifiers::none());
    cx.simulate_mouse_up(at, button, Modifiers::none());
    cx.run_until_parked_with_frame();
}

/// The branch's changes with a thread of `says` on the new line, the panel
/// `width` wide.
fn saying(
    says: &[&str],
    width: f32,
    cx: &mut TestAppContext,
) -> (Entity<ChangesView>, VisualTestContext) {
    let (view, mut window_cx) = shown(cx);
    let cx = &mut window_cx;
    cx.simulate_resize(gpui::size(px(width), px(900.)));
    let mut of = thread("new", "a.txt", on(ReviewSide::New, 2, "@@ @@\n+new"));
    let first = of.comments[0].clone();
    of.comments = (says.iter().enumerate())
        .map(|(n, body)| chasm_protocol::ReviewComment {
            id: format!("new-{n}"),
            body: (*body).to_owned(),
            url: format!("https://github.com/o/r/pull/219#{n}"),
            ..first.clone()
        })
        .collect();
    tell(&view, review(vec![of]), cx);
    placed(&view, &[("new", line(BLOB, ReviewSide::New, 2, 2))], cx);
    (view, window_cx)
}

/// Threads on several lines, some of them on no line, told in no order.
fn scattered(cx: &mut TestAppContext) -> (Entity<ChangesView>, VisualTestContext) {
    let (view, mut window_cx) = shown(cx);
    let cx = &mut window_cx;
    cx.simulate_resize(gpui::size(px(700.), px(900.)));
    let mut done = thread("done", "a.txt", on(ReviewSide::New, 1, "@@ @@\n keep"));
    done.checked = false;
    tell(
        &view,
        review(vec![
            thread("away", "docs/b.md", on(ReviewSide::New, 1, "@@ @@\n+x")),
            thread("end", "a.txt", on(ReviewSide::New, 3, "@@ @@\n end")),
            thread("file", "a.txt", ThreadOn::File {}),
            thread("new", "a.txt", on(ReviewSide::New, 2, "@@ @@\n+new")),
            done,
        ]),
        cx,
    );
    let why = Unplaced::FileGone {};
    let places = [
        ("away", Place::Nowhere { why }),
        ("end", line(BLOB, ReviewSide::New, 3, 3)),
        ("new", line(BLOB, ReviewSide::New, 2, 2)),
        ("done", line(BLOB, ReviewSide::New, 1, 1)),
    ];
    placed(&view, &places, cx);
    (view, window_cx)
}

fn marked(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| match view.marked()? {
        Marked::Thread(key) => Some(view.thread(key)?.told.id.clone()),
        Marked::Own(_) => Some("own".into()),
    })
}

/// A press on a card, and its menu, give the panel the keys, but take them
/// from neither a comment being written nor text selected on a card.
#[gpui::test]
fn a_press_on_a_card_gives_the_panel_the_keys(cx: &mut TestAppContext) {
    let (view, mut cx) = saying(&["Rounds twice."], 700., cx);
    let cx = &mut cx;
    cx.update(|_, cx| chasm_ui::selectable::init(cx));
    let key = key(&view, "new", cx);
    let head = &*format!("thread-head-{key}").leak();
    let elsewhere = cx.update(|_, cx| cx.focus_handle());
    let has_keys = |cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, _| view.focus.is_focused(window))
    };
    for button in [MouseButton::Left, MouseButton::Right] {
        cx.update(|window, cx| window.focus(&elsewhere, cx));
        let at = cx.debug_bounds(head).unwrap().center();
        press(at, button, cx);
        assert!(has_keys(cx), "{button:?}");
    }
    // What is selected is still copied after a press beside it.
    let said = middle(&view, Item::Thread(0, key, 0), cx);
    let said = point(said.x, said.y + px(10.));
    press(said, MouseButton::Left, cx);
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    let at = cx.debug_bounds(head).unwrap().center();
    press(at, MouseButton::Left, cx);
    cx.simulate_keystrokes(chasm_editor::secondary!("c"));
    let copied = cx.update(|_, cx| {
        cx.read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|c| c.text())
    });
    assert_eq!(copied.as_deref(), Some("Rounds twice."));

    view.update_in(cx, |view, window, cx| {
        view.press(0, 0, None, false, window, cx);
        view.open_draft(false, window, cx);
    });
    cx.run_until_parked_with_frame();
    let at = cx.debug_bounds(head).unwrap().center();
    press(at, MouseButton::Left, cx);
    view.update_in(cx, |view, window, _| {
        assert!(view.editor_focus.is_focused(window))
    });
}

/// The keys act on the comment whose card, checkbox or menu was used last,
/// not on the one they went to before. Nothing scrolls, and a press on code
/// changes nothing about it.
#[gpui::test]
fn the_keys_act_on_the_comment_pressed_last(cx: &mut TestAppContext) {
    let (view, mut cx) = scattered(cx);
    let cx = &mut cx;
    view.update_in(cx, |view, window, cx| {
        view.press(0, 0, None, false, window, cx);
        view.open_draft(false, window, cx);
        view.editor.update(cx, |e, cx| e.set_text("mine", cx));
        view.add_comment(window, cx);
    });
    cx.run_until_parked_with_frame();
    let [new, end] = ["new", "end"].map(|id| key(&view, id, cx));
    view.update_in(cx, |view, window, cx| window.focus(&view.focus, cx));
    let top = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            let top = view.list.logical_scroll_top();
            (top.item_ix, top.offset_in_item)
        })
    };
    cx.simulate_keystrokes("shift-n");
    assert_eq!(marked(&view, cx).as_deref(), Some("file"));
    let (before, at) = (checked(&view, cx), top(cx));

    let said = middle(&view, Item::Thread(0, new, 0), cx);
    press(said, MouseButton::Left, cx);
    let own_check = &*format!("thread-check-{new}").leak();
    let open = cx.debug_bounds(own_check).unwrap();
    cx.simulate_keystrokes("x");
    let left: Vec<_> = before.iter().filter(|id| *id != "new").cloned().collect();
    assert_eq!(checked(&view, cx), left);
    assert_eq!(cx.debug_bounds(own_check), Some(open));

    let check = &*format!("thread-check-{end}").leak();
    let check = cx.debug_bounds(check).unwrap().center();
    press(check, MouseButton::Left, cx);
    assert_eq!(marked(&view, cx).as_deref(), Some("end"));
    let folded = middle(&view, Item::Thread(0, new, 0), cx);
    press(folded, MouseButton::Right, cx);
    assert_eq!(marked(&view, cx).as_deref(), Some("new"));
    cx.simulate_keystrokes("shift-n");
    assert_eq!(marked(&view, cx).as_deref(), Some("end"));

    let own = view.read_with(cx, |view, _| {
        let own = |i: &&Item| matches!(i, Item::Card(..));
        view.items.iter().find(own).cloned()
    });
    let own = middle(&view, own.expect("its card"), cx);
    press(own, MouseButton::Right, cx);
    assert_eq!(marked(&view, cx).as_deref(), Some("own"));
    let code = middle(&view, Item::Row(0, 0), cx);
    press(code, MouseButton::Left, cx);
    assert_eq!(marked(&view, cx).as_deref(), Some("own"));
    assert_eq!(top(cx), at);
}
