//! Another worktree's changes coming in, in any order.

use std::time::Duration;

use super::timeline::{history, told};
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    History,
    Files,
    Patch,
}

/// A panel on a worktree that is read, its commits as `open` in the narrow
/// layout, or over the tabs.
fn at_first(
    open: Option<bool>,
    wide: bool,
    cx: &mut TestAppContext,
) -> (Entity<ChangesView>, &mut VisualTestContext) {
    let (view, cx) = timeline::panel(history(4, 0), cx);
    view.update(cx, |view, cx| {
        view.open_beside = open;
        view.set_all_files(true, cx);
        view.set_maximised(wide, cx);
    });
    cx.run_until_parked();
    (view, cx)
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
    cx.run_until_parked();
}

fn pass(ms: u64, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    cx.run_until_parked();
}

fn read(view: &Entity<ChangesView>, part: Part, commits: usize, cx: &mut VisualTestContext) {
    match part {
        Part::History => told(view, history(commits, 1), cx),
        Part::Files => told_files(view, &["m.txt", "n.txt"], cx),
        Part::Patch => {
            while view.read_with(cx, |view, _| !view.asked.is_empty()) {
                patched(view, cx);
            }
        }
    }
    cx.run_until_parked();
}

/// Where the files and the diff start.
fn places(cx: &mut VisualTestContext) -> [Option<Pixels>; 2] {
    ["changes-tree", "changes-diff-area"].map(|id| cx.debug_bounds(id).map(|b| b.top()))
}

const ORDERS: [[Part; 3]; 3] = [
    [Part::Files, Part::Patch, Part::History],
    [Part::Files, Part::History, Part::Patch],
    [Part::History, Part::Files, Part::Patch],
];

/// Whatever is read first and however far apart, what shows stays where it
/// is as the rest comes in, the timeline last included.
#[gpui::test]
fn what_shows_stays_put_as_the_rest_comes_in(cx: &mut TestAppContext) {
    let (view, cx) = at_first(None, false, cx);
    let mut n = 0;
    for (open, wide) in [(None, false), (Some(true), false), (None, true)] {
        view.update(cx, |view, cx| {
            view.open_beside = open;
            view.set_maximised(wide, cx);
        });
        for order in ORDERS {
            for apart in [0, 100, 2000] {
                for commits in [1, 40] {
                    n += 1;
                    let case = format!("{open:?} {wide} {order:?} {apart} ms {commits} commits");
                    let worktree = WorktreeRef {
                        path: format!("/new{n}"),
                        ..other_worktree()
                    };
                    go(&view, worktree, commits, cx);
                    assert_eq!(places(cx), [None, None], "{case}");
                    let mut shown = [None, None];
                    for part in order {
                        read(&view, part, commits, cx);
                        pass(apart, cx);
                        let now = places(cx);
                        for (was, now) in shown.iter().zip(now) {
                            assert!(was.is_none() || *was == now, "{case}: {was:?}, {now:?}");
                        }
                        shown = now;
                    }
                    assert!(shown.iter().all(Option::is_some), "{case}: {shown:?}");
                    assert!(!view.read_with(cx, |view, _| view.held_back()), "{case}");
                }
            }
        }
    }
}

/// Read soon after each other, the parts show in one frame, and nothing of
/// the last worktree does meanwhile.
#[gpui::test]
fn another_worktree_shows_at_once_when_it_is_read(cx: &mut TestAppContext) {
    for order in ORDERS {
        let (view, cx) = at_first(Some(true), false, cx);
        assert!(cx.debug_bounds("changes-history").is_some());
        go(&view, other_worktree(), 3, cx);
        for part in order {
            assert_eq!(places(cx), [None, None], "{order:?} before {part:?}");
            assert!(cx.debug_bounds("changes-history").is_none());
            view.read_with(cx, |view, _| {
                assert!(view.held_back());
                assert!(view.files().iter().all(|f| f.path != "a.txt"));
            });
            read(&view, part, 3, cx);
        }
        assert!(places(cx).iter().all(Option::is_some), "{order:?}");
    }
}

/// Going on to another worktree and back, before the reads of either are
/// answered, waits for none of them and takes none of them for another's.
#[gpui::test]
fn a_quick_switch_and_back_waits_for_nothing_left_behind(cx: &mut TestAppContext) {
    let (view, cx) = at_first(Some(true), false, cx);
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

/// One file at most says that it is being read.
#[gpui::test]
fn one_file_says_it_is_read(cx: &mut TestAppContext) {
    let (view, cx) = at_first(None, false, cx);
    go(&view, other_worktree(), 3, cx);
    read(&view, Part::History, 3, cx);
    read(&view, Part::Files, 3, cx);
    pass(2000, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.items[view.says_reading.unwrap()], Item::Note(0));
    });
    // The next one does once that is read.
    patched(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.items[view.says_reading.unwrap()], Item::Note(1));
    });
}
