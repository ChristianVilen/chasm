//! A half-written comment stays on its lines.

use super::*;

const UNCOMMITTED: ChangeScope = ChangeScope::Uncommitted {};
const BRANCH: ChangeScope = ChangeScope::Branch {};

/// A panel with half a comment on `row` of a.txt, which reads as `lines`.
fn half_written<'a>(
    lines: &[&str],
    row: usize,
    cx: &'a mut TestAppContext,
) -> (Entity<ChangesView>, &'a mut VisualTestContext) {
    let (view, cx) = tree_panel(&["a.txt"], cx);
    show(&view, UNCOMMITTED, lines, cx);
    write(&view, row, "half a thought", cx);
    (view, cx)
}

/// Shows `scope`, listing a.txt, which reads as `lines`.
fn show(
    view: &Entity<ChangesView>,
    scope: ChangeScope,
    lines: &[&str],
    cx: &mut VisualTestContext,
) {
    view.update(cx, |view, cx| view.set_scope(scope, cx));
    listed_files(view, &["a.txt"], cx);
    patched_a(view, lines, cx);
}

/// Answers the patch of a.txt asked for in the scope shown.
pub(super) fn patched_a(view: &Entity<ChangesView>, lines: &[&str], cx: &mut VisualTestContext) {
    patched_at(view, 0, lines, cx);
}

/// Answers the patch asked for of the file at `index`.
fn patched_at(
    view: &Entity<ChangesView>,
    index: usize,
    lines: &[&str],
    cx: &mut VisualTestContext,
) {
    cx.run_until_parked();
    let req = view.read_with(cx, |view, _| {
        let want = view.patch_want(index);
        (view.asked.iter())
            .find(|a| Some(&a.what) == want.as_ref())
            .map(|a| a.id)
    });
    let hunk = chasm_model::Hunk {
        old_start: 1,
        new_start: 1,
        lines: lines.iter().map(|l| l.to_string()).collect(),
    };
    let patch = FilePatch::Hunks {
        hunks: vec![hunk],
        within: Vec::new(),
        truncated: false,
        ends: None,
        ids: Default::default(),
    };
    let body = Ok(FetchBody::ChangedFile { patch });
    answer(view, req.expect("its patch asked for"), body, cx);
    cx.run_until_parked();
}

/// The text of the row the comment's box is under, if it is drawn, with
/// what is written in it.
fn under_line(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| {
        assert_eq!(view.editor.read(cx).text(), "half a thought");
        let drafting = view.drafting.as_ref().expect("a comment being written");
        assert_eq!(drafting.path, "a.txt");
        let at = view
            .items
            .iter()
            .position(|i| matches!(i, Item::Draft(_)))?;
        let Item::Row(f, row) = view.items[at - 1] else {
            panic!("not under a row");
        };
        let path = &view.files()[f].path;
        assert_eq!(path, "a.txt");
        let Some(Patch::Ready { prepared, .. }) = view.patches.get(path) else {
            unreachable!()
        };
        Some(format!("{row}: {}", prepared.text(row).unwrap()))
    })
}

fn away(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<&'static str> {
    view.read_with(cx, |view, _| {
        view.draft_away(view.drafting.as_ref().unwrap())
    })
}

#[gpui::test]
fn a_half_written_comment_comes_back_to_lines_that_moved(cx: &mut TestAppContext) {
    let was = [" top", "+}", "+mid", "+}", "+end"];
    let (view, cx) = half_written(&was, 3, cx);
    assert_eq!(under_line(&view, cx).as_deref(), Some("3: }"));
    // Another scope has other rows, and then the file changes.
    show(&view, BRANCH, &["-gone", "+}", "+other"], cx);
    assert_eq!(under_line(&view, cx), None);
    assert_eq!(away(&view, cx), Some("not in this view"));
    let now = [" top", "+}", "+new", "+}", "+mid", "+}", "+end"];
    show(&view, UNCOMMITTED, &now, cx);
    assert_eq!(under_line(&view, cx).as_deref(), Some("5: }"));
    let anchor = view.read_with(cx, |view, _| view.drafting.clone().unwrap().anchor);
    assert_eq!(
        (anchor.first, anchor.range.as_str()),
        ((None, Some(6)), "6")
    );
    assert_relisted(&view, cx);
}

#[gpui::test]
fn a_half_written_comment_shows_on_the_same_lines_of_another_scope(cx: &mut TestAppContext) {
    let (view, cx) = half_written(&[" top", " kept", "+new"], 1, cx);
    // The branch removed a line above: the old file's numbers differ, and
    // the file now has it where it was.
    let branch = ["-gone", " top", " kept", "+new"];
    show(&view, BRANCH, &branch, cx);
    assert_eq!(under_line(&view, cx).as_deref(), Some("2: kept"));

    // Moved since, a line of its number may be another one.
    let (id, _) = {
        view.update(cx, |view, cx| {
            view.set_watching(true, cx);
            view.refresh(cx);
        });
        state_told(&view, cx);
        watched(&view, cx).unwrap()
    };
    answer(&view, id, Ok(FetchBody::FilesMoved { moved: 3 }), cx);
    view.update(cx, |view, cx| view.refresh(cx));
    listed_files(&view, &["a.txt"], cx);
    patched_a(&view, &[" top", " kept", " kept", "+new"], cx);
    assert_eq!(under_line(&view, cx), None);
}

#[gpui::test]
fn a_half_written_comment_whose_lines_went_takes_no_others(cx: &mut TestAppContext) {
    let (view, cx) = half_written(&["+a", "+}", "+b", "+}"], 1, cx);
    show(&view, BRANCH, &["+z"], cx);
    // Its line went, and another of the same text has its number.
    show(&view, UNCOMMITTED, &["+x", "+}"], cx);
    let drawn = under_line(&view, cx);
    show(&view, BRANCH, &["+z"], cx);
    show(&view, UNCOMMITTED, &["+q", "+r"], cx);
    assert_eq!(under_line(&view, cx), None, "after {drawn:?}");
    assert_eq!(away(&view, cx), Some("outdated"));
    show(&view, BRANCH, &["+z"], cx);
    show(&view, UNCOMMITTED, &["+a", "+}", "+b", "+}"], cx);
    assert_eq!(under_line(&view, cx), None, "either could be it");
}

#[gpui::test]
fn going_to_a_half_written_comment_shows_its_scope(cx: &mut TestAppContext) {
    let was = [" top", "-old", "+new"];
    let (view, cx) = half_written(&was, 1, cx);
    show(&view, BRANCH, &["-older", "+new"], cx);
    assert_eq!(under_line(&view, cx), None);
    // Its file gone from the list keeps it too.
    view.update(cx, |view, cx| view.refresh(cx));
    listed_files(&view, &["b.txt"], cx);
    assert_eq!(under_line(&view, cx), None);
    view.update_in(cx, |view, window, cx| view.nudge(window, cx));
    view.read_with(cx, |view, _| assert_eq!(view.scope, UNCOMMITTED));
    listed_files(&view, &["a.txt"], cx);
    patched_a(&view, &was, cx);
    assert_eq!(under_line(&view, cx).as_deref(), Some("1: old"));
}

/// The panel shows another worktree and then this one again, as it shows it
/// after a start: a click on another line brings the comment into view, and
/// what is typed goes on where it ended.
#[gpui::test]
fn a_half_written_comment_brought_back_is_written_on(cx: &mut TestAppContext) {
    let (view, cx) = half_written(&[" top", " kept", "+new"], 1, cx);
    for path in ["/other", &worktree().path] {
        view.update(cx, |view, cx| {
            let to = WorktreeRef {
                path: path.into(),
                ..worktree()
            };
            view.set_target(Some(to), Some(recipient(false)), cx);
        });
    }
    listed_files(&view, &["a.txt"], cx);
    view.update_in(cx, |view, window, cx| view.nudge(window, cx));
    cx.simulate_input("!");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.editor.read(cx).text(), "half a thought!");
    });
}

/// A click on a line of another file while a comment is unfinished brings that
/// one back. Its box shows, and takes what is typed, also before its file is
/// read, as after a start.
#[gpui::test]
fn what_is_typed_goes_only_into_a_box_in_view(cx: &mut TestAppContext) {
    for all_files in [false, true] {
        let mut cx = cx.new_app();
        two_files(all_files, &mut cx);
    }
}

fn two_files(all_files: bool, cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt", "b.txt"], cx);
    let a = [" top", "+new"];
    let long: Vec<String> = (0..200).map(|n| format!("+{n}")).collect();
    let long: Vec<&str> = long.iter().map(String::as_str).collect();
    view.update(cx, |view, cx| view.set_all_files(all_files, cx));
    patched_at(&view, 0, &a, cx);
    write(&view, 1, "half", cx);
    view.update(cx, |view, cx| view.write_on("half", cx));
    view.update(cx, |view, cx| view.select(1, cx));
    patched_at(&view, 1, &long, cx);
    view.update(cx, |view, cx| {
        // As a start leaves it: what was read is gone.
        view.patches.remove("a.txt");
        view.relist();
        view.select(1, cx);
    });
    cx.run_until_parked();
    let state = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            assert!(view.editor_focus.is_focused(window));
            let at = (view.items.iter()).position(|i| matches!(i, Item::Draft(_)));
            let list = view.list.viewport_bounds();
            let shown = (at.and_then(|at| view.list.bounds_for_item(at)))
                .is_some_and(|b| b.top() < list.bottom() && b.bottom() > list.top());
            assert_ne!(view.draft_boxed, shown, "it shows once");
            (view.draft_boxed, view.editor.read(cx).text().to_string())
        })
    };
    view.update_in(cx, |view, window, cx| {
        view.press(1, 0, None, false, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_input(" x");
    assert_eq!(state(cx), (true, "half x".into()));
    patched_at(&view, 0, &a, cx);
    cx.simulate_input("y");
    assert_eq!(state(cx), (false, "half xy".into()));
    if all_files {
        // Scrolled away with the cursor in it, it comes back.
        view.update(cx, |view, cx| {
            view.list.scroll_to(ListOffset {
                item_ix: view.items.len() - 1,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_input("z");
        assert_eq!(state(cx), (false, "half xyz".into()));
    }
    // What was selected in it isn't written over.
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    view.update_in(cx, |view, window, cx| view.nudge(window, cx));
    cx.simulate_input("!");
    assert!(state(cx).1.ends_with("y!") || state(cx).1.ends_with("z!"));
}

#[test]
fn a_comment_kept_by_an_earlier_version_is_read() {
    let kept = r#"{"path":"a.txt","anchor":{"side":null,"first":[null,1],"last":[null,1],
        "lines":["b"],"range":"1","excerpt":["+b"]},"press":[null,1],"edit":null,
        "scope":"the branch's changes"}"#;
    let drafting: Drafting = serde_json::from_str(kept).unwrap();
    assert_eq!((drafting.home, drafting.lost), (None, false));
}

/// Lists `path`, whose path was `old` at the start of the changes, in
/// `scope`, and answers its patch.
pub(super) fn show_renamed(
    view: &Entity<ChangesView>,
    scope: ChangeScope,
    (path, old): (&str, Option<&str>),
    lines: &[&str],
    cx: &mut VisualTestContext,
) {
    view.update(cx, |view, cx| view.set_scope(scope, cx));
    let file = ChangedFile {
        path: path.into(),
        old_path: old.map(Into::into),
        status: if old.is_some() { 'R' } else { 'M' },
        lines: Some((1, 1)),
        whitespace_only: false,
    };
    let changes = Changes {
        files: vec![file],
        live: true,
        ..Changes::default()
    };
    let req = listing(view, cx).expect("the list asked for");
    answer(view, req, Ok(FetchBody::Changes { changes }), cx);
    show_what_is_read(view, cx);
    patched_at(view, 0, lines, cx);
}

/// Comments and one being written go with their file as it is renamed, once
/// more, and back, in whichever view that is found out.
#[gpui::test]
fn comments_go_with_a_renamed_file_and_back(cx: &mut TestAppContext) {
    let (view, cx) = half_written(&[" top", "+mine", "+end"], 1, cx);
    view.update_in(cx, |view, window, cx| view.add_comment(window, cx));
    show(&view, BRANCH, &[" top", "+mine", "+end"], cx);
    write(&view, 2, "half a thought", cx);
    let (was, moved) = ([" top", "+mine", "+end"], [" top", "+new", "+mine", "+end"]);
    let (first, renamed) = (("a.txt", None), |to| (to, Some("a.txt")));
    let steps: [(_, _, &[&str]); 5] = [
        (BRANCH, renamed("b.txt"), &was),
        (BRANCH, renamed("c.txt"), &moved),
        (BRANCH, first, &moved),
        (UNCOMMITTED, renamed("b.txt"), &was),
        // Undone there, which lists nothing then.
        (BRANCH, first, &was),
    ];
    for (n, (scope, file, lines)) in steps.into_iter().enumerate() {
        if n == 4 {
            view.update(cx, |view, cx| view.set_scope(UNCOMMITTED, cx));
            listed_files(&view, &[], cx);
        }
        show_renamed(&view, scope, file, lines, cx);
        view.read_with(cx, |view, _| {
            let comment = &view.pending()[0];
            let at = lines.iter().position(|l| *l == "+mine").unwrap() + 1;
            assert_eq!(comment.place(), format!("{}:{at}", file.0), "{n}");
            assert_eq!(view.comment_away(comment), None, "{n}");
            assert!(view.items.contains(&Item::Card(0, comment.id)), "{n}");
            let drafting = view.drafting.as_ref().unwrap();
            assert_eq!((drafting.path.as_str(), drafting.lost), (file.0, false));
        });
    }
    // In a commit, that is no news of the files as they are now.
    let commit = ChangeScope::Commits {
        first: "1".into(),
        last: "1".into(),
    };
    show_renamed(&view, commit, ("d.txt", Some("a.txt")), &was, cx);
    view.read_with(cx, |view, _| assert_eq!(view.pending()[0].path, "a.txt"));
}
