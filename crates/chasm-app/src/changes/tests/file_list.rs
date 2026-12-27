//! The tree of changed files, over the diff and beside it.

use super::*;

/// The paths of the rows drawn, directories with a `/` at the end.
fn rows(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        (view.tree_shown.iter())
            .map(|at| match &view.rows[*at] {
                TreeRow::Dir { path, .. } => format!("{path}/"),
                TreeRow::File { index, .. } => view.files()[*index].path.clone(),
            })
            .collect()
    })
}

#[gpui::test]
fn files_are_a_tree_beside_the_chat_as_when_maximised(cx: &mut TestAppContext) {
    let paths = ["src/a.rs", "src/ui/b.rs", "README"];
    let (view, cx) = tree_panel(&paths, cx);
    let whole = ["README", "src/", "src/a.rs", "src/ui/", "src/ui/b.rs"];
    assert_eq!(rows(&view, cx), whole);
    let height = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.debug_bounds("changes-tree").unwrap().size.height
    };
    let tall = height(cx);
    // Held for the rows there were, it still follows a collapse.
    view.update(cx, |view, _| view.tree_held = Some(whole.len()));
    let at = cx.debug_bounds("changes-dir-src/ui").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    let collapsed = ["README", "src/", "src/a.rs", "src/ui/"];
    assert_eq!(rows(&view, cx), collapsed);
    assert!(height(cx) < tall);
    // The diff has what the tree hides, and can be on it.
    view.update(cx, |view, cx| view.select(1, cx));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.current(), Some(1));
        assert_eq!(view.row_of_file(1), None);
        let order: Vec<&str> = (view.listed_order().iter())
            .map(|i| view.files()[*i].path.as_str())
            .collect();
        assert_eq!(order, ["README", "src/a.rs", "src/ui/b.rs"]);
    });
    for max in [true, false] {
        view.update(cx, |view, cx| view.set_maximised(max, cx));
        assert_eq!(rows(&view, cx), collapsed);
    }
    cx.run_until_parked();
    let at = cx.debug_bounds("changes-row-README").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.selected_file().map(|f| f.path.as_str()),
            Some("README")
        );
    });
}

#[gpui::test]
fn the_file_marked_stays_in_sight_as_the_tree_moves_beside_the_diff(cx: &mut TestAppContext) {
    let paths: Vec<String> = (0..60).map(|i| format!("dir{i:02}/f.rs")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let (view, cx) = tree_panel(&paths, cx);
    view.update(cx, |view, cx| {
        view.select(50, cx);
        view.set_maximised(true, cx);
    });
    cx.run_until_parked();
    let tree = cx.debug_bounds("changes-tree").unwrap();
    let row = cx.debug_bounds("changes-row-dir50/f.rs").expect("drawn");
    assert!(row.top() >= tree.top() && row.bottom() <= tree.bottom());
}

/// With no shell to tell its width, the panel goes by the one measured: a
/// frame that changes it asks for one more, and that one for no other.
#[gpui::test]
fn a_width_measured_anew_is_drawn_by_in_the_next_frame(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["README", "src/a.rs"], cx);
    view.update(cx, |view, cx| view.set_maximised(true, cx));
    let frames = |cx: &mut VisualTestContext| {
        let mut frames = 0;
        while cx.update(|window, cx| window.simulate_next_frame(cx)) > 0 {
            frames += 1;
            assert!(frames < 20, "it goes on drawing");
            // The shadows at the lists' edges fade in by the clock.
            std::thread::sleep(style::motion::FADE / 6);
        }
        frames
    };
    let beside = |cx: &mut VisualTestContext| {
        let tree = cx.debug_bounds("changes-tree").unwrap();
        tree.right() <= cx.debug_bounds("changes-diff-area").unwrap().left() + px(1.)
    };
    frames(cx);
    assert!(beside(cx));
    for (width, wanted) in [(700., false), (900., true)] {
        cx.simulate_resize(gpui::size(px(width), px(1000.)));
        assert!(frames(cx) > 0, "{width}");
        assert_eq!(beside(cx), wanted);
        assert_eq!(frames(cx), 0);
    }
}
