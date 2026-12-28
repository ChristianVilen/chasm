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
    cx.advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked_with_frame();
}

fn lines(view: &Entity<FileSearch>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.listed())
}

#[gpui::test]
fn a_line_opens_where_it_is_now(cx: &mut TestAppContext) {
    let dir = folder(&[("a.rs", "one\ntwo\ncat\n"), ("b.rs", "cat\n")]);
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let write = |text: &str| std::fs::write(root.join("a.rs"), text).unwrap();
    let (shell, mut cx) = start(&root, cx);
    let cx = &mut cx;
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
