//! Another worktree's changes coming in, in any order.

use super::timeline::{history, told};
use super::*;

/// A panel on a worktree that is read, its commits as `open` in the narrow
/// layout, or over the tabs.
fn at_first(
    open: Option<bool>,
    wide: bool,
    cx: &mut TestAppContext,
) -> (Entity<ChangesView>, VisualTestContext) {
    let (view, mut window_cx) = timeline::panel(history(4, 0), cx);
    let cx = &mut window_cx;
    view.update(cx, |view, cx| {
        view.open_beside = open;
        view.set_all_files(true, cx);
        view.set_maximised(wide, cx);
    });
    cx.run_until_parked_with_frame();
    (view, window_cx)
}

/// The panel goes to `worktree`, of which the sidebar tells what it knows.
fn go(
    view: &Entity<ChangesView>,
    worktree: WorktreeRef,
    commits: usize,
    cx: &mut VisualTestContext,
) {
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree), Some(recipient(false)), cx);
        let standing = Standing {
            branch: Some("topic".into()),
            commits,
            ..Standing::default()
        };
        view.set_standing(standing, cx);
    });
    cx.run_until_parked_with_frame();
}

/// Where the files and the diff start.
fn places(cx: &mut VisualTestContext) -> [Option<Pixels>; 2] {
    ["changes-tree", "changes-diff-area"].map(|id| cx.debug_bounds(id).map(|b| b.top()))
}

/// Going on to another worktree and back, before the reads of either are
/// answered, waits for none of them and takes none of them for another's.
#[gpui::test]
fn a_quick_switch_and_back_waits_for_nothing_left_behind(cx: &mut TestAppContext) {
    let (view, mut cx) = at_first(Some(true), false, cx);
    let cx = &mut cx;
    let before = places(cx);
    // Read again as the agent works, and not answered.
    view.update(cx, |view, cx| view.moved_on(cx));
    state_told(&view, cx);
    let left = view.read_with(cx, |view, _| {
        let list = view.listing_req.as_ref().expect("the list asked for").0;
        (list, view.timeline.asked().expect("the history asked for"))
    });
    let since = fetches(&view, cx).len();
    go(&view, other_worktree(), 3, cx);
    let asked = fetches(&view, cx)[since..].to_vec();
    let state = FetchReq::GitState {
        worktree: other_worktree(),
    };
    assert!(asked.iter().any(|(_, what)| *what == state), "{asked:?}");
    state_told(&view, cx);
    let other = listing(&view, cx).expect("the other's list asked for");

    // The answers to what was left show nowhere.
    let changes = || {
        let file = |path: &str| ChangedFile {
            path: path.into(),
            old_path: None,
            status: 'M',
            lines: Some((1, 1)),
            whitespace_only: false,
        };
        Ok(FetchBody::Changes {
            changes: Changes {
                files: vec![file("wrong.txt")],
                ..Changes::default()
            },
        })
    };
    answer(&view, left.0, changes(), cx);
    let history_left = Box::new(history(9, 0));
    let body = Ok(FetchBody::WorktreeHistory {
        history: history_left,
    });
    answer(&view, left.1, body, cx);
    view.read_with(cx, |view, _| {
        assert!(view.files().is_empty() && view.timeline.history().is_none());
        assert!(view.held_back());
    });

    // Back, it shows as it was at once, and nothing can be done to it
    // before it is read again.
    go(&view, worktree(), 4, cx);
    assert_eq!(places(cx), before);
    answer(&view, other, changes(), cx);
    view.read_with(cx, |view, _| {
        let files: Vec<_> = view.files().iter().map(|f| f.path.as_str()).collect();
        assert_eq!(files, ["a.txt", "b.txt"]);
        assert_eq!(view.timeline.history().map(|h| h.commits.len()), Some(4));
        assert!(view.blocked().is_some());
    });
    // A commit made meanwhile moves nothing either.
    told(&view, history(5, 2), cx);
    listed_files(&view, &["a.txt", "b.txt"], cx);
    assert_eq!(places(cx), before);
    assert!(view.read_with(cx, |view, _| view.blocked().is_none()));
}
