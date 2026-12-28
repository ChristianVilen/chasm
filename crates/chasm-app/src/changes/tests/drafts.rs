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
    cx.run_until_parked();
    let req = view.read_with(cx, |view, _| {
        let want = view.patch_want(0);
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

#[test]
fn a_comment_kept_by_an_earlier_version_is_read() {
    let kept = r#"{"path":"a.txt","anchor":{"side":null,"first":[null,1],"last":[null,1],
        "lines":["b"],"range":"1","excerpt":["+b"]},"press":[null,1],"edit":null,
        "scope":"the branch's changes"}"#;
    let drafting: Drafting = serde_json::from_str(kept).unwrap();
    assert_eq!((drafting.home, drafting.lost), (None, false));
}
