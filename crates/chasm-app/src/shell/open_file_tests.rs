//! The file picker: its key opens it wherever the keyboard is, ↵ shows the
//! file in the viewer and the editor's key opens it there.

use std::path::Path;

use gpui::{TestAppContext, VisualTestContext};

use super::subagent_tests::shown;
use super::*;
use crate::keymap::Keymap;

pub(super) const EDITOR: &str = "shift-cmd-o";

/// The shell on a worktree at `root`, with macOS's keys on every platform.
pub(super) fn start<'a>(
    root: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let (shell, cx) = shown(cx);
    let parsed = chasm_config::parse(
        &format!(
            "keys:\n  direct:\n    cmd-e: open-file\n    shift-cmd-f: search-files\n    {EDITOR}: open-in-editor\n"
        ),
        "",
        Path::new("/"),
    );
    let keymap = Keymap::new(&Interaction {
        keys: parsed.config.unwrap().keys,
        ..Default::default()
    });
    cx.update(|_, cx| crate::keymap::apply(&keymap, cx));
    let at = root.to_str().unwrap().to_owned();
    shell.update(cx, |shell, cx| {
        shell.test_editor = Some(crate::open_in::Planned {
            argv: vec!["/bin/vim".into()],
            terminal: true,
        });
        let model = Rc::make_mut(&mut shell.model);
        model.projects[0].worktrees[0].path = at.clone();
        let worktree = WorktreeRef {
            project: model.projects[0].id.clone(),
            path: at,
        };
        shell.loose = None;
        shell.worktree = Some(worktree);
        cx.notify();
    });
    cx.run_until_parked();
    (shell, cx)
}

fn folder(files: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for file in files {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "line\n".repeat(300)).unwrap();
    }
    dir
}

pub(super) fn press(key: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    cx.run_until_parked();
}

fn open(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    // The last key is let go of.
    shell.update(cx, |s, _| s.prefix.held = None);
    press("cmd-e", cx);
    assert!(shell.read_with(cx, |s, _| s.chooser.is_some()));
}

pub(super) fn in_view(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
) -> Option<(String, Option<u32>)> {
    shell.read_with(cx, |s, cx| {
        let (path, line, _) = s.file_in_view(cx)?;
        Some((path.file_name()?.to_str()?.to_owned(), line))
    })
}

#[gpui::test]
fn enter_views_a_file_at_its_line_and_the_editors_key_edits_it(cx: &mut TestAppContext) {
    let dir = folder(&["chat/dock.rs", "chat/subagent_dock.rs", "README.md"]);
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let (shell, cx) = start(&root, cx);
    open(&shell, cx);
    cx.simulate_input("dock.rs:200");
    press("enter", cx);
    assert!(shell.read_with(cx, |s, _| s.chooser.is_none()));
    assert_eq!(in_view(&shell, cx), Some(("dock.rs".into(), Some(200))));
    let at = root.to_str().unwrap();
    let opened =
        |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.opened_files.of(at).to_vec());
    assert_eq!(opened(cx), ["chat/dock.rs"]);

    for (key, typed, file) in [
        (EDITOR, "readme:3", "README.md"),
        (
            chasm_editor::by_platform!("cmd-enter", "ctrl-enter"),
            "subagent",
            "chat/subagent_dock.rs",
        ),
    ] {
        open(&shell, cx);
        cx.simulate_input(typed);
        press(key, cx);
        assert!(shell.read_with(cx, |s, _| s.chooser.is_none()), "{key}");
        let edited = shell.read_with(cx, |s, _| s.edited.last().cloned());
        let line = typed.contains(':').then_some(3);
        assert_eq!(edited, Some((root.join(file), line)), "{key}");
        assert_eq!(opened(cx)[0], file);
    }
}

#[gpui::test]
fn untyped_enter_goes_back_to_the_file_before(cx: &mut TestAppContext) {
    let dir = folder(&["a.rs", "b.rs"]);
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let (shell, cx) = start(&root, cx);
    for name in ["a.rs", "b.rs"] {
        open(&shell, cx);
        cx.simulate_input(name);
        press("enter", cx);
    }
    assert_eq!(in_view(&shell, cx).unwrap().0, "b.rs");
    open(&shell, cx);
    press("enter", cx);
    assert_eq!(in_view(&shell, cx).unwrap().0, "a.rs");
}

#[gpui::test]
fn nothing_matching_stays_open_and_escape_gives_the_focus_back(cx: &mut TestAppContext) {
    let dir = folder(&["a.rs"]);
    let (shell, cx) = start(dir.path(), cx);
    let before = cx.update(|window, cx| window.focused(cx));
    open(&shell, cx);
    cx.simulate_input("zebra");
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-picker-status").is_some());
    press("enter", cx);
    assert!(shell.read_with(cx, |s, _| s.chooser.is_some()));
    press("escape", cx);
    assert!(shell.read_with(cx, |s, _| s.chooser.is_none()));
    assert_eq!(cx.update(|window, cx| window.focused(cx)), before);
    assert_eq!(in_view(&shell, cx), None);
}

#[gpui::test]
fn without_a_worktree_it_says_so(cx: &mut TestAppContext) {
    let dir = folder(&["a.rs"]);
    let (shell, cx) = start(dir.path(), cx);
    shell.update(cx, |s, _| s.worktree = None);
    press("cmd-e", cx);
    shell.read_with(cx, |s, cx| {
        assert!(s.chooser.is_none());
        assert!(s.blocked(crate::prefix::Cmd::OpenFile, cx).is_some());
    });
}
