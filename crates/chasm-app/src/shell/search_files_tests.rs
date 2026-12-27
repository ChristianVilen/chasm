//! The search of the worktree's files: its key opens it, its options and
//! paths narrow it, and a line found opens where it is now.

use gpui::{TestAppContext, VisualTestContext};

use super::open_file_tests::{EDITOR, in_view, press, start};
use super::*;
use crate::file_search_window::FileSearch;

const KEY: &str = "shift-cmd-f";

fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (file, text) in files {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

fn open(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<FileSearch> {
    shell.update(cx, |s, _| s.prefix.held = None);
    press(KEY, cx);
    shell.read_with(cx, |s, _| {
        let open = s.chooser.as_ref().expect("open");
        open.view.clone().downcast().unwrap()
    })
}

fn wait(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
}

fn typed(text: &str, cx: &mut VisualTestContext) {
    cx.simulate_input(text);
    wait(cx);
}

fn lines(view: &Entity<FileSearch>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.listed())
}

#[gpui::test]
fn options_and_paths_narrow_what_is_found(cx: &mut TestAppContext) {
    let dir = folder(&[
        ("a/one.rs", "let Cat = 1;\nlet concat = 2;\n"),
        ("b/two.txt", "cat\nc.t\n"),
    ]);
    let (shell, cx) = start(dir.path(), cx);
    let view = open(&shell, cx);
    typed("cat", cx);
    assert_eq!(
        lines(&view, cx),
        ["a/one.rs:1", "a/one.rs:2", "b/two.txt:1"]
    );
    let key = |name| match cfg!(target_os = "macos") {
        true => format!("alt-cmd-{name}"),
        false => format!("alt-{name}"),
    };
    press(&key("c"), cx);
    assert_eq!(lines(&view, cx), ["a/one.rs:2", "b/two.txt:1"]);
    press(&key("w"), cx);
    assert_eq!(lines(&view, cx), ["b/two.txt:1"]);
    press("tab", cx);
    typed("*.rs", cx);
    assert!(lines(&view, cx).is_empty());
    assert!(cx.debug_bounds("file-search-note").is_some());
    press("shift-tab", cx);
    press(&key("r"), cx);
    typed("c(", cx);
    assert!(cx.debug_bounds("file-search-note").is_some());
    press("enter", cx);
    assert!(shell.read_with(cx, |s, _| s.chooser.is_some()));
    press("escape", cx);
    // All of it is there again.
    let view = open(&shell, cx);
    typed("let c.+t", cx);
    assert_eq!(lines(&view, cx), ["a/one.rs:2"]);
}

#[gpui::test]
fn a_line_opens_where_it_is_now(cx: &mut TestAppContext) {
    let dir = folder(&[("a.rs", "one\ntwo\ncat\n"), ("b.rs", "cat\n")]);
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let write = |text: &str| std::fs::write(root.join("a.rs"), text).unwrap();
    let (shell, cx) = start(&root, cx);
    open(&shell, cx);
    // Before the search has even started.
    cx.simulate_input("cat");
    press("enter", cx);
    wait(cx);
    assert_eq!(in_view(&shell, cx), Some(("a.rs".into(), Some(3))));

    open(&shell, cx);
    write("zero\none\ntwo\ncat\n");
    press("enter", cx);
    assert_eq!(in_view(&shell, cx), Some(("a.rs".into(), Some(4))));

    open(&shell, cx);
    press("down", cx);
    press("enter", cx);
    assert_eq!(in_view(&shell, cx), Some(("b.rs".into(), Some(1))));

    // The line chosen last is highlighted again.
    open(&shell, cx);
    press(EDITOR, cx);
    let edited = shell.read_with(cx, |s, _| s.edited.last().cloned());
    assert_eq!(edited, Some((root.join("b.rs"), Some(1))));

    open(&shell, cx);
    press("up", cx);
    write("nothing\n");
    let toasts = shell.read_with(cx, |s, _| s.toasts.toasts.iter().count());
    press("enter", cx);
    assert_eq!(in_view(&shell, cx).unwrap().0, "a.rs");
    assert_eq!(
        shell.read_with(cx, |s, _| s.toasts.toasts.iter().count()),
        toasts + 1
    );

    write("cat\n");
    let view = open(&shell, cx);
    assert_eq!(lines(&view, cx), ["a.rs:1", "b.rs:1"]);
    press("up", cx);
    std::fs::remove_file(root.join("b.rs")).unwrap();
    std::fs::remove_file(root.join("a.rs")).unwrap();
    press("enter", cx);
    assert!(shell.read_with(cx, |s, _| s.chooser.is_some()));
}

#[test]
fn selected_text_is_looked_for_as_it_reads() {
    let mut last = crate::file_search_window::Last::default();
    last.look_for("  a.b(c)\n");
    assert_eq!(last.query, "a.b(c)");
    last.look_for("two\nlines");
    last.look_for("");
    assert_eq!(last.query, "a.b(c)");
    last.options.regex = true;
    last.look_for("a.b(c)");
    assert_eq!(last.query, r"a\.b\(c\)");
}

#[test]
fn paths_are_kept_within_a_project() {
    let mut last = crate::file_search_window::Last::default();
    let [one, other] = ["one", "other"].map(|id| ProjectId(id.into()));
    last.look_in(&one);
    (last.query, last.paths) = ("cat".into(), "src".into());
    last.look_in(&one);
    assert_eq!(last.paths, "src");
    last.look_in(&other);
    assert_eq!((last.query.as_str(), last.paths.as_str()), ("cat", ""));
}

#[gpui::test]
fn the_text_selected_in_a_file_is_filled_in(cx: &mut TestAppContext) {
    let dir = folder(&[("a.rs", "dogs\n"), ("b.rs", "no\ndogs\n")]);
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let (shell, cx) = start(&root, cx);
    shell.update_in(cx, |s, window, cx| {
        let worktree = s.selected_worktree().unwrap();
        s.open_in_worktree(root.join("a.rs"), None, false, &worktree, window, cx);
    });
    cx.run_until_parked();
    let panel = shell.read_with(cx, |s, _| s.shown_changes().unwrap().clone());
    panel.update_in(cx, |p, window, cx| {
        let selection = p.file_selection();
        window.focus(&selection.focus_handle(cx), cx);
        window.dispatch_action(Box::new(chasm_ui::selectable::SelectAllText), cx);
    });
    cx.run_until_parked();
    let view = open(&shell, cx);
    assert_eq!(lines(&view, cx), ["a.rs:1", "b.rs:2"]);
}
