//! Opening a changed file whole from the diff, and going back.

use super::*;

const NONE: gpui::Modifiers = gpui::Modifiers {
    control: false,
    alt: false,
    shift: false,
    platform: false,
    function: false,
};

fn labels(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<Option<&'static str>> {
    view.read_with(cx, |view, cx| {
        (0..view.files().len())
            .map(|index| view.file_target(index, cx).unwrap().whole)
            .collect()
    })
}

/// Clicks the button `id` of the header drawn, the pointer over it first.
#[track_caller]
fn press(id: &'static str, cx: &mut VisualTestContext) {
    // The list of files is given its height in the frame after its first.
    let draw = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked_with_frame();
    };
    draw(cx);
    let at = cx.debug_bounds(id).expect("the button").center();
    cx.simulate_mouse_move(at, None, NONE);
    draw(cx);
    cx.simulate_click(at, NONE);
    cx.run_until_parked_with_frame();
}

fn escapes(
    view: &Entity<ChangesView>,
    cx: &mut VisualTestContext,
) -> std::rc::Rc<std::cell::Cell<usize>> {
    let closed = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = closed.clone();
    cx.update(|_, cx| {
        cx.subscribe(view, move |_, event: &ChangesEvent, _| {
            if matches!(event, ChangesEvent::Close) {
                count.set(count.get() + 1);
            }
        })
        .detach()
    });
    closed
}

#[gpui::test]
fn a_headers_button_opens_its_file_rendered_and_folds_nothing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.md"), "# Title\n\nText.\n").unwrap();
    numbered(&dir.path().join("b.txt"), 20);
    let (view, mut cx) = file_panel(dir.path(), &["a.md", "b.txt"], cx);
    let cx = &mut cx;
    cx.simulate_resize(gpui::size(px(900.), px(1000.)));
    view.update(cx, |view, cx| view.set_all_files(true, cx));
    // Not the file at the top, which the key would open.
    press("changes-open-item-1", cx);
    assert_eq!(shown(&view, cx), Some(("b.txt".into(), None)));
    // Over the diff, the file's own bar has the switch between its views.
    assert_eq!(labels(&view, cx), [None, None]);
    cx.simulate_keystrokes("o");
    assert_eq!(shown(&view, cx), None);
    press("changes-open-sticky-0", cx);
    assert_eq!(shown(&view, cx), Some(("a.md".into(), None)));
    view.read_with(cx, |view, _| {
        assert!(view.rendered().is_some());
        assert!(view.folded.is_empty());
    });
}

/// Each way back shows the diff where it was, though another file is the
/// one selected, and after a stop at the file's own diff.
#[gpui::test]
fn going_back_returns_to_the_place_in_the_diff(cx: &mut TestAppContext) {
    let (view, mut cx) = tree_panel(&["a.txt", "b.txt"], cx);
    let cx = &mut cx;
    let closed = escapes(&view, cx);
    view.update_in(cx, |view, window, cx| window.focus(&view.focus, cx));
    for all in [true, false] {
        reading_the_second(all, &view, cx);
        if all {
            view.update(cx, |view, _| {
                view.selected = Some(0);
                view.went_to = None;
            });
        }
        let was = view.read_with(cx, |view, _| (at_top(view), view.selected, view.current()));
        assert_eq!(was.0, (Some(Item::Row(1, 120)), px(4.)));
        let ways: &[&str] = if all {
            &["o", "escape", "step", "diff"]
        } else {
            &["diff"]
        };
        for &back in ways {
            cx.simulate_keystrokes("o");
            assert_eq!(shown(&view, cx), Some(("b.txt".into(), None)));
            match back {
                "step" => {
                    view.update(cx, |view, cx| view.step(false, cx));
                }
                "diff" => {
                    branch_changed(&view, &["a.txt", "b.txt"], cx);
                    view.update(cx, |view, cx| view.show_tab(Tab::Diff, cx));
                    cx.run_until_parked_with_frame();
                    // Its own diff is at the line that was at the top.
                    let top = view.read_with(cx, |view, _| at_top(view).0);
                    assert_eq!(top, Some(Item::Row(1, 117)), "all {all}");
                    cx.simulate_keystrokes("o");
                }
                key => cx.simulate_keystrokes(key),
            }
            cx.run_until_parked_with_frame();
            assert_eq!(shown(&view, cx), None);
            let now = view.read_with(cx, |view, _| (at_top(view), view.selected, view.current()));
            assert_eq!(now, was, "{back}, all {all}");
        }
    }
    assert_eq!(closed.get(), 0);
}
