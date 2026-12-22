//! The flat list beside the chat and the tree when maximised.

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
fn files_are_flat_beside_the_chat_and_a_tree_when_maximised(cx: &mut TestAppContext) {
    let paths = ["src/a.rs", "src/ui/b.rs", "README"];
    let (view, cx) = tree_panel(&paths, cx);
    let flat = ["README", "src/a.rs", "src/ui/b.rs"];
    assert_eq!(rows(&view, cx), flat);
    view.update(cx, |view, cx| {
        view.set_maximised(true, cx);
        view.toggle_dir("src/ui", cx);
        view.select(1, cx);
    });
    assert_eq!(rows(&view, cx), ["README", "src/", "src/a.rs", "src/ui/"]);
    // What the tree hides, the list has: the diff's files in its order.
    view.update(cx, |view, cx| view.set_maximised(false, cx));
    assert_eq!(rows(&view, cx), flat);
    view.read_with(cx, |view, _| {
        assert_eq!(view.current(), Some(1));
        let order: Vec<&str> = (view.listed_order().iter())
            .map(|i| view.files()[*i].path.as_str())
            .collect();
        assert_eq!(order, flat);
    });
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
fn the_file_marked_stays_in_sight_as_the_list_becomes_a_tree(cx: &mut TestAppContext) {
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
