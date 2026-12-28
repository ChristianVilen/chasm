//! Reading the comments on their cards: selecting and copying what they
//! say, their menu, showing long ones whole and the keys that go through them.

use std::cell::RefCell;
use std::rc::Rc;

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
    cx.run_until_parked();
}

/// The branch's changes with a thread of `says` on the new line, the panel
/// `width` wide.
fn saying<'a>(
    says: &[&str],
    width: f32,
    cx: &'a mut TestAppContext,
) -> (Entity<ChangesView>, &'a mut VisualTestContext) {
    let (view, cx) = shown(cx);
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
    (view, cx)
}

/// What is selected on a card is of that thread, over all its comments, and
/// is let go when code is selected, or a comment says something else.
#[gpui::test]
fn what_a_thread_says_is_selected_and_copied(cx: &mut TestAppContext) {
    let (view, cx) = saying(
        &["Rounds **twice**.", "It does:\n\n- here\n- there"],
        700.,
        cx,
    );
    cx.update(|_, cx| chasm_ui::selectable::init(cx));
    let key = key(&view, "new", cx);
    let menus = Rc::new(RefCell::new(Vec::new()));
    let _events = cx.update(|_, cx| {
        let menus = menus.clone();
        cx.subscribe(&view, move |_, event: &ChangesEvent, _| {
            if let ChangesEvent::CommentMenu(of, _) = event {
                menus.borrow_mut().push((**of).clone());
            }
        })
    });
    let card = middle(&view, Item::Thread(0, key, 1), cx);
    press(card, MouseButton::Left, cx);
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    cx.simulate_keystrokes(chasm_editor::secondary!("c"));
    let copied = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
    };
    let all = copied(cx).expect("copied");
    let lines: Vec<&str> = all.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(lines, ["Rounds twice.", "It does:", "here", "there"]);

    // The menu copies the comment it is on as it was written.
    press(card, MouseButton::Right, cx);
    let menu = menus.borrow_mut().pop().unwrap();
    assert_eq!(menu.text, "It does:\n\n- here\n- there");
    assert_eq!(menu.selected, Some(all));
    let page = "https://github.com/o/r/pull/219#1";
    assert_eq!(menu.url.as_deref(), Some(page));

    // Another telling of the same leaves it selected.
    let mut told = view.read_with(cx, |view, _| view.review().unwrap().clone());
    let selected = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| view.said.in_diff.read(cx).range().is_some())
    };
    tell(&view, told.clone(), cx);
    assert!(selected(cx));
    told.threads[0].comments[0].body = "Rounds once.".into();
    tell(&view, told, cx);
    assert!(!selected(cx));

    // Code selected is all there is selected.
    press(card, MouseButton::Left, cx);
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    assert!(selected(cx));
    let row = middle(&view, Item::Row(0, 0), cx);
    press(row, MouseButton::Left, cx);
    assert!(!selected(cx));
}

/// Threads on several lines, some of them on no line, told in no order.
fn scattered(cx: &mut TestAppContext) -> (Entity<ChangesView>, &mut VisualTestContext) {
    let (view, cx) = shown(cx);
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
    (view, cx)
}

fn marked(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| match view.marked()? {
        Marked::Thread(key) => Some(view.thread(key)?.told.id.clone()),
        Marked::Own(_) => Some("own".into()),
    })
}

/// The list, the prompt and the keys have the comments as the diff does,
/// those of no file in it last.
#[gpui::test]
fn comments_are_in_one_order_everywhere(cx: &mut TestAppContext) {
    let (view, cx) = scattered(cx);
    let order = ["file", "done", "new", "end", "away"];
    view.read_with(cx, |view, _| {
        let threads = view.threads_in_order();
        let ids: Vec<_> = threads.iter().map(|t| t.told.id.as_str()).collect();
        assert_eq!(ids, order);
        let text = super::threads::prompt(view);
        let at = |id: &str| text.find(&format!("About {id}.")).unwrap();
        assert!(at("file") < at("new") && at("new") < at("end") && at("end") < at("away"));
    });
    view.update_in(cx, |view, window, cx| window.focus(&view.focus, cx));
    let mut went = Vec::new();
    for _ in 0..6 {
        cx.simulate_keystrokes("shift-n");
        cx.run_until_parked();
        went.push(marked(&view, cx).unwrap());
    }
    assert_eq!(went, ["file", "done", "new", "end", "away", "away"]);
    view.read_with(cx, |view, _| assert!(view.tray_open));
    cx.simulate_keystrokes("shift-p shift-p");
    assert_eq!(marked(&view, cx).as_deref(), Some("new"));
}

/// Enter shows all that the comment gone to says, and then closes it: one
/// that goes is short again, and one that doesn't folds.
#[gpui::test]
fn enter_opens_and_closes_the_comment_gone_to(cx: &mut TestAppContext) {
    let long: String = (0..60).map(|n| format!("Paragraph {n}.\n\n")).collect();
    let (view, cx) = saying(&["Short.", &long], 700., cx);
    let key = key(&view, "new", cx);
    view.update_in(cx, |view, window, cx| window.focus(&view.focus, cx));
    let shows = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let thread = view.thread(key).unwrap();
            (view.thread_unfolded(thread), view.shown_whole(thread, 1))
        })
    };
    // None was gone to.
    cx.simulate_keystrokes("enter");
    assert_eq!(shows(cx), (true, false));
    cx.simulate_keystrokes("shift-n enter");
    assert_eq!(shows(cx), (true, true));
    // The keys that scroll get to its end, with the comment still gone to.
    let end = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let last = Item::Thread(0, key, 1);
            let ix = view.items.iter().position(|i| *i == last).unwrap();
            let bounds = view.list.bounds_for_item(ix);
            bounds.is_some_and(|b| b.bottom() <= view.list.viewport_bounds().bottom())
        })
    };
    assert!(!end(cx));
    for _ in 0..4 {
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
    }
    assert!(end(cx));
    assert_eq!(marked(&view, cx).as_deref(), Some("new"));
    // Closed, it is in view from its top.
    cx.simulate_keystrokes("enter");
    assert_eq!(shows(cx), (true, false));
    view.read_with(cx, |view, _| assert!(view.starts_in_view(key)));
    cx.simulate_keystrokes("x");
    assert_eq!(shows(cx), (false, false));
    cx.simulate_keystrokes("enter");
    assert_eq!(shows(cx), (true, true));
    cx.simulate_keystrokes("enter");
    assert_eq!(shows(cx), (false, false));
}

/// A press on a card, and its menu, give the panel the keys, but take them
/// from neither a comment being written nor text selected on a card.
#[gpui::test]
fn a_press_on_a_card_gives_the_panel_the_keys(cx: &mut TestAppContext) {
    let (view, cx) = saying(&["Rounds twice."], 700., cx);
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
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("Rounds twice."));

    view.update_in(cx, |view, window, cx| {
        view.press(0, 0, None, false, window, cx);
        view.open_draft(false, window, cx);
    });
    cx.run_until_parked();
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
    let (view, cx) = scattered(cx);
    view.update_in(cx, |view, window, cx| {
        view.press(0, 0, None, false, window, cx);
        view.open_draft(false, window, cx);
        view.editor.update(cx, |e, cx| e.set_text("mine", cx));
        view.add_comment(window, cx);
    });
    cx.run_until_parked();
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
