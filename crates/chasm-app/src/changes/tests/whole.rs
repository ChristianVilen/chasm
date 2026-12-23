//! Opening a changed file whole from the diff, and going back.

use super::*;

const NONE: gpui::Modifiers = gpui::Modifiers {
    control: false,
    alt: false,
    shift: false,
    platform: false,
    function: false,
};

/// Lists `files` by path and status, ending at the files now if `live`.
fn listed_as(
    view: &Entity<ChangesView>,
    files: &[(&str, char)],
    live: bool,
    cx: &mut VisualTestContext,
) {
    let req = listing(view, cx).expect("the list asked for");
    let files = (files.iter())
        .map(|(path, status)| ChangedFile {
            path: (*path).into(),
            old_path: None,
            status: *status,
            lines: Some((1, 1)),
            whitespace_only: false,
        })
        .collect();
    let changes = Changes {
        files,
        live,
        ..Changes::default()
    };
    answer(view, req, Ok(FetchBody::Changes { changes }), cx);
}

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
        cx.run_until_parked();
    };
    draw(cx);
    let at = cx.debug_bounds(id).expect("the button").center();
    cx.simulate_mouse_move(at, None, NONE);
    draw(cx);
    cx.simulate_click(at, NONE);
    cx.run_until_parked();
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
    let (view, cx) = file_panel(dir.path(), &["a.md", "b.txt"], cx);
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

#[gpui::test]
fn the_label_says_what_opens(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.md"], cx);
    view.update(cx, |view, cx| view.refresh(cx));
    let files = [("a.md", 'M'), ("b.rs", 'A'), ("gone.md", 'D')];
    listed_as(&view, &files, true, cx);
    let live = [Some("Show rendered"), Some("Open whole file"), None];
    assert_eq!(labels(&view, cx), live);
    // A Markdown file switched to its source opens as that.
    view.update(cx, |view, _| view.sources.insert("/w/a.md".into()));
    assert_eq!(labels(&view, cx)[0], Some("Open whole file"));
    view.update(cx, |view, _| view.sources.clear());
    // The file of a commit may have changed since.
    view.update(cx, |view, cx| {
        let commit = "1".repeat(40);
        let scope = ChangeScope::Commits {
            first: commit.clone(),
            last: commit,
        };
        view.set_scope(scope, cx)
    });
    listed_as(&view, &files, false, cx);
    assert_eq!(
        labels(&view, cx),
        [
            Some("Show rendered, as it is now"),
            Some("Open whole file, as it is now"),
            None
        ]
    );
}

#[gpui::test]
fn a_deleted_file_has_no_button_and_doesnt_open(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.md"], cx);
    view.update_in(cx, |view, window, cx| {
        window.focus(&view.focus, cx);
        view.set_all_files(true, cx);
        view.refresh(cx);
    });
    listed_as(&view, &[("a.md", 'D'), ("b.md", 'M')], true, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("changes-open-sticky-0").is_none());
    assert!(cx.debug_bounds("changes-open-item-0").is_none());
    assert!(cx.debug_bounds("changes-open-item-1").is_some());
    cx.simulate_keystrokes("o");
    assert_eq!(shown(&view, cx), None);
}

/// A right click on a file in the list and on its header asks for a menu
/// that opens it, which does nothing once another worktree shows.
#[gpui::test]
fn the_menu_opens_the_file_from_the_list_and_the_header(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.md", "b.txt"], cx);
    view.update(cx, |view, cx| view.set_all_files(true, cx));
    cx.run_until_parked();
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let files = asked.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ChangesEvent, _| {
            if let ChangesEvent::FileMenu(menu) = event {
                files.borrow_mut().push(menu.file.clone());
            }
        })
        .detach()
    });
    for id in ["changes-row-b.txt", "changes-open-item-1"] {
        let at = cx.debug_bounds(id).unwrap().center();
        cx.simulate_mouse_down(at, MouseButton::Right, NONE);
        cx.simulate_mouse_up(at, MouseButton::Right, NONE);
        cx.run_until_parked();
    }
    let asked = asked.take();
    assert_eq!(asked.len(), 2);
    for file in &asked {
        assert_eq!(file.path, "b.txt");
        assert_eq!(file.whole, Some("Open whole file"));
        view.update_in(cx, |view, window, cx| {
            view.open_target_whole(file, window, cx)
        });
        assert_eq!(shown(&view, cx), Some(("b.txt".into(), None)));
        view.update(cx, |view, cx| view.show_changes(cx));
    }
    view.update(cx, |view, cx| {
        view.set_target(Some(other_worktree()), Some(recipient(false)), cx)
    });
    listed_files(&view, &["b.txt"], cx);
    view.update_in(cx, |view, window, cx| {
        view.open_target_whole(&asked[0], window, cx)
    });
    assert_eq!(shown(&view, cx), None);
}

/// Each way back shows the diff where it was, though another file is the
/// one selected, and after a stop at the file's own diff.
#[gpui::test]
fn going_back_returns_to_the_place_in_the_diff(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt", "b.txt"], cx);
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
        for back in ["o", "escape", "step", "diff"] {
            cx.simulate_keystrokes("o");
            assert_eq!(shown(&view, cx), Some(("b.txt".into(), None)));
            match back {
                "step" => {
                    view.update(cx, |view, cx| view.step(false, cx));
                }
                "diff" => {
                    branch_changed(&view, &["a.txt", "b.txt"], cx);
                    view.update(cx, |view, cx| view.show_tab(Tab::Diff, cx));
                    cx.run_until_parked();
                    // Its own diff is at the line that was at the top.
                    let top = view.read_with(cx, |view, _| at_top(view).0);
                    assert_eq!(top, Some(Item::Row(1, 117)), "all {all}");
                    cx.simulate_keystrokes("o");
                }
                key => cx.simulate_keystrokes(key),
            }
            cx.run_until_parked();
            assert_eq!(shown(&view, cx), None);
            let now = view.read_with(cx, |view, _| (at_top(view), view.selected, view.current()));
            assert_eq!(now, was, "{back}, all {all}");
        }
    }
    assert_eq!(closed.get(), 0);
}

/// Files listed anew under a file shown whole don't move the place the
/// diff goes back to.
#[gpui::test]
fn the_place_is_found_again_after_the_list_changes(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["b.txt", "c.txt"], cx);
    view.update_in(cx, |view, window, cx| window.focus(&view.focus, cx));
    reading_the_second(true, &view, cx);
    cx.simulate_keystrokes("o");
    view.update(cx, |view, cx| view.refresh(cx));
    listed_files(&view, &["a.txt", "b.txt", "c.txt"], cx);
    cx.simulate_keystrokes("o");
    view.read_with(cx, |view, _| {
        assert_eq!(at_top(view), (Some(Item::Row(2, 120)), px(4.)));
    });
}

/// Esc leaves a file a chat cites by closing the panel, as there was no
/// diff to go back to.
#[gpui::test]
fn escape_closes_the_panel_over_a_cited_file(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt"], cx);
    let closed = escapes(&view, cx);
    view.update_in(cx, |view, window, cx| {
        window.focus(&view.focus, cx);
        view.open_file("a.txt".into(), Some(3), cx);
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(closed.get(), 1);
}
