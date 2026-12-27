//! The panel driven as a view, its fetches answered by hand.

use chasm_protocol::{FetchError, ProjectId};
use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::sync::{Fetched, SyncHub};

mod acting;
mod arrival;
mod clicking;
mod columns;
mod drafts;
mod file_list;
mod reading;
pub(crate) mod recipient;
mod server;
mod timeline;
mod unchanged;
mod whole;

fn worktree() -> WorktreeRef {
    WorktreeRef {
        project: ProjectId("p".into()),
        path: "/w".into(),
    }
}

fn recipient(working: bool) -> Recipient {
    Recipient {
        id: format!("{:026}", 1).parse().unwrap(),
        title: "agent".into(),
        working,
        harness: None,
    }
}

fn answer(
    view: &Entity<ChangesView>,
    req: FetchId,
    body: Result<FetchBody, FetchError>,
    cx: &mut VisualTestContext,
) {
    view.update(cx, |view, cx| view.fetched(&Fetched { req, body }, cx));
    cx.run_until_parked();
}

/// Answers the read of the worktree's state, which the history and the list
/// wait for.
fn state_told(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    // One asked for again since is read again first.
    while state_counted(view, None, cx) {}
}

/// The same, `moved` changes having been counted before it, answering one
/// read of it; false if none is out.
fn state_counted(
    view: &Entity<ChangesView>,
    moved: Option<u64>,
    cx: &mut VisualTestContext,
) -> bool {
    let Some(req) = view.read_with(cx, |view, _| view.acting.asked()) else {
        return false;
    };
    let state = Box::default();
    answer(view, req, Ok(FetchBody::GitState { state, moved }), cx);
    true
}

fn listing(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<FetchId> {
    state_told(view, cx);
    view.read_with(cx, |view, _| view.listing_req.as_ref().map(|(id, _)| *id))
}

#[track_caller]
fn listed(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    listed_files(view, &["a.txt"], cx);
}

/// Answers the list asked for with `paths`, which show without waiting for
/// the commits.
#[track_caller]
pub(crate) fn listed_files(view: &Entity<ChangesView>, paths: &[&str], cx: &mut VisualTestContext) {
    told_files(view, paths, cx);
    show_what_is_read(view, cx);
}

/// Has the panel show what it has, as it does in a moment by itself.
fn show_what_is_read(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.arrival = None;
        cx.notify();
    });
    cx.run_until_parked();
}

/// Answers the list asked for with `paths`.
#[track_caller]
fn told_files(view: &Entity<ChangesView>, paths: &[&str], cx: &mut VisualTestContext) {
    let req = listing(view, cx).expect("the list asked for");
    let changes = Changes {
        files: paths
            .iter()
            .map(|path| ChangedFile {
                path: (*path).into(),
                old_path: None,
                status: 'M',
                lines: Some((1, 1)),
                whitespace_only: false,
            })
            .collect(),
        live: true,
        ..Changes::default()
    };
    answer(view, req, Ok(FetchBody::Changes { changes }), cx);
}

/// Checks that the frame drawn last went by the widths it gave the panel
/// and its diff.
#[track_caller]
pub(crate) fn went_by_its_widths(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(1.);
    view.read_with(cx, |view, _| {
        let (told, panel) = (view.panel_width(), view.panel_size.get().width);
        assert!(near(told, panel), "told {told:?}, laid out in {panel:?}");
        let diff = view.list.viewport_bounds().size.width;
        assert!(near(view.width, diff), "{:?}, not {diff:?}", view.width);
    });
}

fn patched(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let req = view.read_with(cx, |view, _| view.asked.first().map(|a| a.id));
    let hunk = chasm_model::Hunk {
        old_start: 1,
        new_start: 1,
        lines: vec!["-a".into(), "+b".into()],
    };
    let patch = FilePatch::Hunks {
        hunks: vec![hunk],
        within: Vec::new(),
        truncated: false,
        ends: None,
    };
    answer(
        view,
        req.expect("the patch asked for"),
        Ok(FetchBody::ChangedFile { patch }),
        cx,
    );
}

#[gpui::test]
fn a_link_selects_its_turn_file_after_the_listing_arrives(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    let scope = ChangeScope::Turn {
        session: recipient(false).id,
        prompt: format!("{:026}", 2).parse().unwrap(),
    };
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
        view.show_scope(scope.clone(), cx);
        view.show_turn_file("src/b.rs".into(), cx);
    });
    listed_files(&view, &["a.txt", "src/b.rs"], cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.scope, scope);
        assert_eq!(view.current(), Some(1));
    });
}

/// The seen count the panel waits past, if it waits.
fn watched(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<(FetchId, u64)> {
    view.read_with(cx, |view, _| match &view.watch_req {
        Some((id, FetchReq::FilesMoved { seen, .. })) => Some((*id, *seen)),
        _ => None,
    })
}

fn moved(view: &Entity<ChangesView>, moved: u64, cx: &mut VisualTestContext) {
    let (req, _) = watched(view, cx).expect("waiting");
    answer(view, req, Ok(FetchBody::FilesMoved { moved }), cx);
}

/// The panel reads the changes again as the files change and as a
/// turn ends, keeping the file shown and the comment being written,
/// and a change while a read is out reads again after it.
#[gpui::test]
fn the_panel_reads_the_changes_again_as_they_change(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_watching(true, cx);
        view.set_target(Some(worktree()), Some(recipient(true)), cx);
    });
    // Without a count from before the state, the first answer may follow a
    // change the list missed: read again.
    listed(&view, cx);
    assert_eq!(watched(&view, cx).map(|(_, seen)| seen), Some(0));
    moved(&view, 10, cx);
    assert_eq!(watched(&view, cx).map(|(_, seen)| seen), Some(10));
    listed(&view, cx);
    patched(&view, cx);
    assert_eq!(listing(&view, cx), None);

    // The files changed: read again; changed again meanwhile: read
    // again after.
    moved(&view, 11, cx);
    assert!(listing(&view, cx).is_some());
    moved(&view, 12, cx);
    listed(&view, cx);
    assert!(listing(&view, cx).is_some(), "read again after the change");
    listed(&view, cx);
    assert_eq!(listing(&view, cx), None);
    patched(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.selected_file().map(|f| f.path.as_str()), Some("a.txt"));
    });

    // While a comment is written, a change waits for it.
    view.update_in(cx, |view, window, cx| {
        view.press(0, 1, None, false, window, cx);
        view.open_draft(false, window, cx);
    });
    moved(&view, 13, cx);
    assert_eq!(listing(&view, cx), None);
    view.read_with(cx, |view, _| {
        let drafting = view.drafting.as_ref().expect("a comment being written");
        assert_eq!(drafting.path, "a.txt");
    });
    view.update_in(cx, |view, window, cx| view.cancel_comment(window, cx));
    assert!(listing(&view, cx).is_some(), "read once the comment went");
    listed(&view, cx);

    // The turn ended: read again.
    let asked = view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx)
    });
    assert!(asked);

    // Another worktree: the wait on the last one ends, and one on the
    // new one starts once its state is told.
    let (req, _) = watched(&view, cx).unwrap();
    let mut other = worktree();
    other.path = "/w2".to_owned();
    view.update(cx, |view, cx| {
        view.set_target(Some(other.clone()), Some(recipient(false)), cx)
    });
    state_told(&view, cx);
    let waits: Vec<_> = (fetches(&view, cx).into_iter())
        .map(|(_, what)| what)
        .filter(|what| {
            matches!(
                what,
                FetchReq::FilesMovedEnd { .. } | FetchReq::FilesMoved { .. }
            )
        })
        .collect();
    assert_eq!(
        waits[waits.len() - 2..],
        [
            FetchReq::FilesMovedEnd { req },
            FetchReq::FilesMoved {
                worktree: other,
                seen: 0
            }
        ]
    );

    // Hidden, it stops waiting; an answer still out is ignored.
    let (req, _) = watched(&view, cx).unwrap();
    view.update(cx, |view, cx| view.set_watching(false, cx));
    assert_eq!(
        fetches(&view, cx).last().map(|(_, a)| a.clone()),
        Some(FetchReq::FilesMovedEnd { req })
    );
    listed(&view, cx);
    answer(&view, req, Ok(FetchBody::FilesMoved { moved: 14 }), cx);
    assert_eq!((listing(&view, cx), watched(&view, cx)), (None, None));
}

/// What was asked for since the first `since` fetches, but for patches and
/// the wait for changes.
fn asked_since(
    view: &Entity<ChangesView>,
    since: usize,
    cx: &mut VisualTestContext,
) -> Vec<&'static str> {
    (fetches(view, cx)[since..].iter())
        .filter_map(|(_, what)| match what {
            FetchReq::GitState { .. } => Some("state"),
            FetchReq::WorktreeHistory { .. } => Some("history"),
            FetchReq::Changes { .. } => Some("files"),
            _ => None,
        })
        .collect()
}

/// Opened, opened again or on another worktree, the panel reads everything
/// once, and again only for a change after the count taken before that.
#[gpui::test]
fn opening_reads_everything_once_unless_it_changed(cx: &mut TestAppContext) {
    const ONCE: [&str; 3] = ["state", "history", "files"];
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    let told = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        timeline::told(view, timeline::history(2, 1), cx);
        listed(view, cx);
    };
    let seen =
        |view: &Entity<ChangesView>, cx: &mut VisualTestContext| watched(view, cx).map(|w| w.1);
    view.update(cx, |view, cx| {
        view.set_watching(true, cx);
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    // Nothing waits before the count is known, and nothing is read before.
    assert_eq!(
        (seen(&view, cx), asked_since(&view, 0, cx).len()),
        (None, 1)
    );
    assert!(state_counted(&view, Some(7), cx));
    assert_eq!(seen(&view, cx), Some(7));
    told(&view, cx);
    // The wait runs out with nothing changed.
    moved(&view, 7, cx);
    assert_eq!(asked_since(&view, 0, cx), ONCE);
    assert_eq!(seen(&view, cx), Some(7));

    // Opened again, it changes while the files are read: the wait began
    // before them, so they are read again.
    let since = fetches(&view, cx).len();
    view.update(cx, |view, cx| {
        view.set_watching(false, cx);
        view.set_watching(true, cx);
        view.refresh(cx);
    });
    assert!(state_counted(&view, Some(7), cx));
    moved(&view, 8, cx);
    told(&view, cx);
    told(&view, cx);
    let asked = asked_since(&view, since, cx);
    let times = |what| asked.iter().filter(|a| **a == what).count();
    assert_eq!((times("history"), times("files")), (2, 2), "{asked:?}");
    assert_eq!((seen(&view, cx), listing(&view, cx)), (Some(8), None));

    // A state on its way when it was closed is from before: neither it nor
    // its count is taken.
    let since = fetches(&view, cx).len();
    view.update(cx, |view, cx| {
        view.refresh(cx);
        view.set_watching(false, cx);
        view.set_watching(true, cx);
        view.refresh(cx);
    });
    assert!(state_counted(&view, Some(8), cx));
    assert_eq!(seen(&view, cx), None);
    assert!(state_counted(&view, Some(9), cx));
    told(&view, cx);
    assert_eq!(seen(&view, cx), Some(9));
    let asked = asked_since(&view, since, cx);
    assert_eq!(asked, ["state", "state", "history", "files"]);

    let since = fetches(&view, cx).len();
    view.update(cx, |view, cx| {
        view.set_target(Some(other_worktree()), Some(recipient(false)), cx)
    });
    assert_eq!(seen(&view, cx), None);
    assert!(state_counted(&view, Some(3), cx));
    told(&view, cx);
    moved(&view, 3, cx);
    assert_eq!(asked_since(&view, since, cx), ONCE);

    // The connection drops. What is read for one scope once it is back
    // doesn't count for the rest, which the next answer has read, once.
    let (req, _) = watched(&view, cx).unwrap();
    answer(&view, req, Err(FetchError::NotFound {}), cx);
    view.update(cx, |view, cx| {
        view.set_scope(ChangeScope::Uncommitted {}, cx)
    });
    assert!(state_counted(&view, Some(5), cx));
    listed(&view, cx);
    assert_eq!(seen(&view, cx), None);
    let since = fetches(&view, cx).len();
    cx.executor().advance_clock(WATCH_RETRY);
    cx.run_until_parked();
    assert_eq!(seen(&view, cx), Some(0));
    moved(&view, 5, cx);
    assert!(state_counted(&view, Some(5), cx));
    told(&view, cx);
    moved(&view, 5, cx);
    assert_eq!(asked_since(&view, since, cx), ONCE);
}

/// The paths of the patches asked for and not answered.
fn asked_paths(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        (view.asked.iter())
            .filter_map(|a| match &a.what {
                FetchReq::ChangedFile { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect()
    })
}

/// In the one scroll, a file's patch is read once its rows come into
/// view, a few at a time; a folded file's or one far below isn't.
#[gpui::test]
fn the_one_scroll_reads_only_the_patches_in_view(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    let files = (0..60)
        .map(|i| ChangedFile {
            path: format!("f{i:02}.txt"),
            old_path: None,
            status: 'M',
            lines: Some((1, 1)),
            whitespace_only: false,
        })
        .collect();
    let changes = Changes {
        files,
        ..Changes::default()
    };
    let req = listing(&view, cx).unwrap();
    answer(&view, req, Ok(FetchBody::Changes { changes }), cx);
    show_what_is_read(&view, cx);
    // One file alone: only it.
    assert_eq!(asked_paths(&view, cx), ["f00.txt"]);
    patched(&view, cx);
    // Then its neighbours, ahead of a pick.
    assert_eq!(asked_paths(&view, cx), ["f01.txt", "f02.txt"]);
    patched(&view, cx);
    patched(&view, cx);
    assert_eq!(asked_paths(&view, cx), ["f03.txt"]);
    patched(&view, cx);
    assert!(asked_paths(&view, cx).is_empty());

    view.update(cx, |view, cx| {
        view.folded.insert("f01.txt".into());
        view.set_all_files(true, cx);
    });
    cx.run_until_parked();
    assert_eq!(asked_paths(&view, cx), ["f04.txt", "f05.txt", "f06.txt"]);
    let waiting = view.read_with(cx, |view, _| view.wanted.clone());
    assert!(!waiting.is_empty() && !waiting.contains(&59) && !waiting.contains(&1));
    // An answer lets the next one in view be asked.
    patched(&view, cx);
    assert_relisted(&view, cx);
    assert_eq!(asked_paths(&view, cx).len(), FETCHES);
    assert_eq!(asked_paths(&view, cx)[..2], ["f05.txt", "f06.txt"]);
    assert!(!asked_paths(&view, cx).contains(&"f59.txt".to_owned()));
}

/// With one file alone, the files next to it are read once it is, the
/// nearest first and at most a few, so a pick of one shows its rows
/// with no wait.
#[gpui::test]
fn the_files_next_to_the_selected_one_are_read_ahead_of_a_pick(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    let files = (0..12)
        .map(|i| ChangedFile {
            path: format!("f{i:02}.txt"),
            old_path: None,
            status: 'M',
            lines: Some((1, 1)),
            whitespace_only: false,
        })
        .collect();
    let req = listing(&view, cx).unwrap();
    let changes = Changes {
        files,
        ..Changes::default()
    };
    answer(&view, req, Ok(FetchBody::Changes { changes }), cx);
    show_what_is_read(&view, cx);
    patched(&view, cx);
    while !asked_paths(&view, cx).is_empty() {
        patched(&view, cx);
    }
    view.update(cx, |view, cx| view.select(6, cx));
    cx.run_until_parked();
    // Asked for once it showed, its neighbours only after it came.
    assert_eq!(asked_paths(&view, cx), ["f06.txt"]);
    patched(&view, cx);
    assert_eq!(asked_paths(&view, cx), ["f07.txt", "f05.txt"]);
    while !asked_paths(&view, cx).is_empty() {
        patched(&view, cx);
    }
    let read = view.read_with(cx, |view, _| {
        let mut read: Vec<_> = view.patches.keys().cloned().collect();
        read.sort();
        read
    });
    let want: Vec<String> = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]
        .iter()
        .map(|i| format!("f{i:02}.txt"))
        .collect();
    assert_eq!(read, want);
    // A neighbour shows its rows at once, with no note to read.
    view.update(cx, |view, cx| view.select(8, cx));
    view.read_with(cx, |view, _| {
        assert!(view.items.iter().any(|i| matches!(i, Item::Row(8, _))));
        assert!(!view.items.iter().any(|i| matches!(i, Item::Note(_))));
    });
    // Its own neighbours follow, as far as they have none.
    assert_eq!(asked_paths(&view, cx), ["f10.txt", "f11.txt"]);
}

/// The items a patch's arrival left are those of a full relist, as
/// are their marks and pairs.
fn assert_relisted(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, _| {
        let (items, marks, pairs) = (view.items.clone(), view.marks.clone(), view.pairs.clone());
        view.relist();
        assert_eq!(items, view.items);
        assert_eq!(marks, view.marks);
        assert_eq!(pairs, view.pairs);
    });
}

/// Answers the first patch asked for with `lines` in one hunk from
/// line 1.
fn patched_with(view: &Entity<ChangesView>, lines: &[&str], cx: &mut VisualTestContext) {
    patched_nth(view, lines, false, cx)
}

fn patched_nth(
    view: &Entity<ChangesView>,
    lines: &[&str],
    latest: bool,
    cx: &mut VisualTestContext,
) {
    cx.run_until_parked();
    let req = view.read_with(cx, |view, _| {
        let mut asked = view.asked.iter();
        if latest {
            asked.next_back()
        } else {
            asked.next()
        }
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
    answer(view, req.expect("the patch asked for"), body, cx);
}

fn typed(view: &Entity<ChangesView>, text: &str, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.editor.update(cx, |e, cx| e.set_text(text, cx))
    });
}

fn paging_diff(
    cx: &mut TestAppContext,
) -> (Entity<ChangesView>, ListState, &mut VisualTestContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        Actions::init(cx);
        chasm_editor::init(cx);
        init(cx);
    });
    let (view, cx) = cx.add_window_view(|_, cx| ChangesView::new(Actions::global(cx), cx));
    view.update_in(cx, |view, window, cx| {
        view.wrap = Some(true);
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
        window.focus(&view.focus, cx);
    });
    listed_files(&view, &["a.txt", "b.txt"], cx);
    patched(&view, cx);
    let long = format!("+{}", "wrapped code ".repeat(30));
    let lines: Vec<_> = ["+short", &long].into_iter().cycle().take(500).collect();
    patched_with(&view, &lines, cx);
    view.update(cx, |view, cx| view.select(1, cx));
    cx.run_until_parked();

    let list = view.read_with(cx, |view, _| view.list.clone());
    (view, list, cx)
}

/// Drags the line under the tree by `dy`.
fn drag_tree_line(cx: &mut VisualTestContext, dy: f32) {
    let from = cx.debug_bounds("changes-tree-line").unwrap().center();
    let to = gpui::point(from.x, from.y + px(dy));
    let (left, none) = (MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_down(from, left, none);
    // GPUI starts the drag in the move past its threshold, then
    // reports the moves after it.
    cx.simulate_mouse_move(gpui::point(from.x, from.y + px(dy / 2.)), left, none);
    cx.simulate_mouse_move(to, left, none);
    cx.simulate_mouse_up(to, left, none);
    cx.run_until_parked();
}

fn tree_height(cx: &mut VisualTestContext) -> Pixels {
    cx.debug_bounds("changes-tree").unwrap().size.height
}

fn tree_panel<'a>(
    paths: &[&str],
    cx: &'a mut TestAppContext,
) -> (Entity<ChangesView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        Actions::init(cx);
        chasm_editor::init(cx);
        init(cx);
    });
    let (view, cx) = cx.add_window_view(|_, cx| ChangesView::new(Actions::global(cx), cx));
    cx.simulate_resize(gpui::size(px(900.), px(1000.)));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx)
    });
    listed_files(&view, paths, cx);
    cx.run_until_parked();
    (view, cx)
}

fn other_worktree() -> WorktreeRef {
    WorktreeRef {
        project: ProjectId("p".into()),
        path: "/other".into(),
    }
}

/// Every file of `paths` in one scroll, the first's patch read as
/// 200 lines.
fn long_scroll<'a>(
    paths: &[&str],
    cx: &'a mut TestAppContext,
) -> (Entity<ChangesView>, &'a mut VisualTestContext) {
    let (view, cx) = tree_panel(paths, cx);
    view.update(cx, |view, cx| view.set_all_files(true, cx));
    cx.run_until_parked();
    let lines: Vec<String> = (0..200).map(|i| format!("+line {i}")).collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    patched_with(&view, &lines, cx);
    (view, cx)
}

/// Another worktree's list starts at its top, however far down the
/// last one was scrolled.
#[gpui::test]
fn another_worktree_starts_at_the_top(cx: &mut TestAppContext) {
    let (view, cx) = long_scroll(&["a.txt", "b.txt"], cx);
    view.update(cx, |view, _| {
        view.list.scroll_to(ListOffset {
            item_ix: 120,
            offset_in_item: px(4.),
        })
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.set_target(Some(other_worktree()), Some(recipient(false)), cx);
    });
    // Longer than the view.
    let paths: Vec<String> = (0..80).map(|i| format!("f{i:02}.txt")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    listed_files(&view, &paths, cx);
    cx.run_until_parked();
    let top = view.read_with(cx, |view, _| view.list.logical_scroll_top());
    assert_eq!(top, ListOffset::default());
}

/// Back at a worktree, its list and patches show at once as they
/// were, scrolled where they were, while they are read again; the
/// list read replaces them without moving the view.
#[gpui::test]
fn a_worktree_comes_back_as_it_was_while_read_again(cx: &mut TestAppContext) {
    let (view, cx) = long_scroll(&["a.txt", "b.txt"], cx);
    let at = ListOffset {
        item_ix: 120,
        offset_in_item: px(4.),
    };
    view.update(cx, |view, _| view.list.scroll_to(at));
    cx.run_until_parked();
    let items = view.read_with(cx, |view, _| view.items.clone());
    view.update(cx, |view, cx| {
        view.set_target(Some(other_worktree()), Some(recipient(false)), cx);
    });
    listed_files(&view, &["c.txt"], cx);
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(matches!(view.listing, Listing::Ready(_)));
        assert_eq!(view.items, items);
        assert_eq!(view.list.logical_scroll_top(), at);
        assert!(matches!(
            view.patches.get("a.txt"),
            Some(Patch::Ready { stale: true, .. })
        ));
        // It is read again.
        assert!(view.reading_files());
    });
    listed_files(&view, &["a.txt", "b.txt"], cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.items, items);
        assert_eq!(view.list.logical_scroll_top(), at);
    });
    // The other worktree was kept too.
    view.update(cx, |view, cx| {
        view.set_target(Some(other_worktree()), Some(recipient(false)), cx);
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.files().len(), 1);
        assert_eq!(view.scope, ChangeScope::Branch {});
    });
}

/// Both of two files read as 200 lines, in one scroll or the second
/// alone, scrolled into the second.
fn reading_the_second(all: bool, view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.set_all_files(all, cx);
        view.select(1, cx);
    });
    cx.run_until_parked();
    let lines: Vec<String> = (0..200).map(|i| format!("+line {i}")).collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    while view.read_with(cx, |view, _| !view.asked.is_empty()) {
        patched_with(view, &lines, cx);
    }
    view.update(cx, |view, _| {
        let at = view.items.iter().position(|i| *i == Item::Row(1, 120));
        view.list.scroll_to(ListOffset {
            item_ix: at.expect("the second file's rows"),
            offset_in_item: px(4.),
        })
    });
    cx.run_until_parked();
}

/// The item at the top of the diff, and how far it is scrolled past.
fn at_top(view: &ChangesView) -> (Option<Item>, Pixels) {
    let top = view.list.logical_scroll_top();
    (view.items.get(top.item_ix).copied(), top.offset_in_item)
}

/// Nothing stored refers to a file of a listing that is gone.
fn assert_nothing_listed(view: &ChangesView) {
    assert!(view.files().is_empty());
    assert!(view.rows.is_empty() && view.tree_shown.is_empty());
    assert!(view.items.is_empty() && view.wanted.is_empty());
    assert_eq!((view.selected, view.went_to), (None, None));
    assert!(view.shown_files().is_empty());
}

/// Another worktree can be shown while a file covers the changes,
/// whole or as its diff. The file closes, and the first worktree's
/// changes come back with the file selected and scrolled as they were.
#[gpui::test]
fn another_worktree_shows_while_a_file_is_viewed(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt", "b.txt"], cx);
    for (all, tab) in [
        (false, Tab::File),
        (true, Tab::File),
        (false, Tab::Diff),
        (true, Tab::Diff),
    ] {
        reading_the_second(all, &view, cx);
        let (items, top) = view.read_with(cx, |view, _| (view.items.clone(), at_top(view)));
        assert_eq!(top, (Some(Item::Row(1, 120)), px(4.)));
        view.update(cx, |view, cx| {
            view.open_file("b.txt".into(), None, cx);
            view.viewing.as_mut().expect("viewing").tab = tab;
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.set_target(Some(other_worktree()), Some(recipient(false)), cx);
            assert!(view.viewing.is_none());
            assert_nothing_listed(view);
        });
        cx.run_until_parked();
        // Shorter than the list left.
        listed_files(&view, &["c.txt"], cx);
        view.update(cx, |view, cx| {
            view.set_target(Some(worktree()), Some(recipient(false)), cx);
            assert_eq!(view.selected, Some(1));
            assert_eq!(view.items, items);
            assert_eq!(at_top(view), top);
        });
        listed_files(&view, &["a.txt", "b.txt"], cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected, Some(1));
            assert_eq!(at_top(view), top);
        });
        view.update(cx, |view, _| {
            view.kept.clear();
            view.asked.clear();
        });
    }
}

/// A folder with no git, another scope and a turn whose agent is no
/// longer the recipient each replace the changes under a file viewed.
#[gpui::test]
fn the_changes_under_a_viewed_file_can_go(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt", "b.txt"], cx);
    for all in [false, true] {
        view.update(cx, |view, cx| {
            view.set_all_files(all, cx);
            view.select(1, cx);
            view.open_file("b.txt".into(), None, cx);
            let turn = ChangeScope::Turn {
                session: recipient(false).id,
                prompt: format!("{:026}", 1).parse().unwrap(),
            };
            view.set_scope(turn, cx);
            assert_nothing_listed(view);
            view.reset_places(cx);
        });
        // The first answer is for the scope left.
        for _ in 0..2 {
            if view.read_with(cx, |view, _| view.files().is_empty()) {
                listed_files(&view, &["a.txt", "b.txt"], cx);
            }
        }
        view.update(cx, |view, cx| {
            view.open_file("b.txt".into(), None, cx);
            view.set_target(Some(worktree()), None, cx);
            assert!(view.viewing.is_some());
            view.reset_places(cx);
            assert_eq!(view.files().len(), 2);

            view.open_file("b.txt".into(), None, cx);
            let folder = NoGit {
                project: ProjectId("f".into()),
                name: "f".into(),
                path: "/f".into(),
                home: false,
            };
            view.set_folder(Some(folder), cx);
            view.set_target(None, None, cx);
            assert_nothing_listed(view);
            view.set_folder(None, cx);
            view.set_target(Some(worktree()), Some(recipient(false)), cx);
            assert_eq!(view.files().len(), 2);
            view.kept.clear();
        });
    }
}

/// Switching scopes keeps each one's list to show again at once.
#[gpui::test]
fn a_scope_comes_back_as_it_was(cx: &mut TestAppContext) {
    let (view, cx) = long_scroll(&["a.txt", "b.txt"], cx);
    view.update(cx, |view, cx| {
        view.set_scope(ChangeScope::Uncommitted {}, cx)
    });
    // What was up stays until the other's files are read.
    view.read_with(cx, |view, _| assert_eq!(view.files().len(), 2));
    listed_files(&view, &["z.txt"], cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.scope, ChangeScope::Uncommitted {});
        assert_eq!(view.files().len(), 1);
    });
    view.update(cx, |view, cx| view.set_scope(ChangeScope::Branch {}, cx));
    view.read_with(cx, |view, _| {
        let paths: Vec<_> = view.files().iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.txt", "b.txt"]);
    });
}

/// A file whose patch isn't read yet is drawn as tall as its rows will
/// likely be.
#[gpui::test]
fn a_file_being_read_keeps_room_for_its_rows(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt"], cx);
    view.update(cx, |view, cx| {
        let Listing::Ready(changes) = &mut view.listing else {
            unreachable!()
        };
        changes.files[0].lines = Some((30, 10));
        view.set_all_files(true, cx);
    });
    cx.run_until_parked();
    let (list, at) = view.read_with(cx, |view, _| {
        let at = view.items.iter().position(|i| *i == Item::Note(0));
        (view.list.clone(), at.expect("its note"))
    });
    let row = cx.update(|window, _| style::ty::CAPTION.code().line.to_pixels(window.rem_size()));
    let rows = review::estimated_rows('M', (30, 10), false) as f32;
    let height = list.bounds_for_item(at).unwrap().size.height;
    assert!((height - row * rows).abs() <= px(1.), "{height:?}");
}

/// The line under the tree sizes it for every file shown, within a
/// few rows and the diff's least, and a double-click puts it back.
#[gpui::test]
fn dragging_the_tree_line_sizes_the_tree_and_a_double_click_resets_it(cx: &mut TestAppContext) {
    let paths: Vec<String> = (0..60).map(|i| format!("f{i:02}.txt")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let (view, cx) = tree_panel(&paths, cx);
    let kept = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| cx.try_global::<TreeShare>().copied().unwrap_or_default())
    };
    let auto = tree_height(cx);
    assert_eq!(kept(cx), TreeShare(None));
    // The line sits on the tree's bottom border.
    let line = cx.debug_bounds("changes-tree-line").unwrap();
    let tree = cx.debug_bounds("changes-tree").unwrap();
    assert!((line.center().y - (tree.bottom() - px(0.5))).abs() <= px(1.));

    // Dragged down, the tree grows by as much and the share is kept.
    drag_tree_line(cx, 150.);
    assert!((tree_height(cx) - (auto + px(150.))).abs() <= px(1.));
    assert!(kept(cx).0.is_some());
    let dragged = tree_height(cx);

    // Another file shown keeps it, and so does folding the tree.
    view.update(cx, |view, cx| view.select(5, cx));
    cx.run_until_parked();
    assert_eq!(tree_height(cx), dragged);
    view.update(cx, |view, cx| {
        view.tree_open = false;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("changes-tree-line").is_none());
    view.update(cx, |view, cx| {
        view.tree_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(tree_height(cx), dragged);

    // Far down, the diff keeps its least; far up, the tree its rows.
    drag_tree_line(cx, 2000.);
    let room = cx.update(|window, _| window.viewport_size().height);
    assert!(tree_height(cx) < room - px(100.));
    drag_tree_line(cx, -2000.);
    let rem = cx.update(|window, _| window.rem_size());
    let least = style::r(tree_split::least_height()).to_pixels(rem);
    assert!((tree_height(cx) - least).abs() <= px(1.));

    // A double-click goes back to the automatic height.
    let at = cx.debug_bounds("changes-tree-line").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    let (left, none) = (MouseButton::Left, gpui::Modifiers::none());
    // The second press of a double click.
    cx.simulate_event(gpui::MouseDownEvent {
        position: at,
        button: left,
        modifiers: none,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(at, left, none);
    cx.run_until_parked();
    assert_eq!(kept(cx), TreeShare(None));
    assert_eq!(tree_height(cx), auto);
}

#[gpui::test]
fn paging_leaves_a_tenth_of_the_wrapped_diff_in_view(cx: &mut TestAppContext) {
    let (view, list, cx) = paging_diff(cx);
    assert!(
        list.bounds_for_item(2).unwrap().size.height > list.bounds_for_item(1).unwrap().size.height
    );
    let page = list.viewport_bounds().size.height * 0.9;
    let offset = || -list.scroll_px_offset_for_scrollbar().y;
    for (key, pages) in [("pagedown", 1.), ("pagedown", 2.), ("pageup", 1.)] {
        cx.simulate_keystrokes(key);
        assert!(
            (offset() - page * pages).abs() < px(1.),
            "{key}: {:?}",
            offset()
        );
    }

    // Clicking code gives the selection the keys.
    view.update_in(cx, |view, window, cx| {
        window.focus(&view.selection.focus_handle(cx), cx)
    });
    cx.simulate_keystrokes("pageup pageup");
    assert_eq!(list.logical_scroll_top(), ListOffset::default());

    view.update(cx, |view, cx| {
        view.pending_pages = 2;
        cx.notify();
    });
    cx.run_until_parked();
    assert!((offset() - page * 2.).abs() < px(1.));
}

#[gpui::test]
fn paging_in_a_comment_or_another_pane_leaves_the_diff_still(cx: &mut TestAppContext) {
    let (view, list, cx) = paging_diff(cx);
    cx.simulate_keystrokes("pagedown");
    let top = list.logical_scroll_top();
    view.update_in(cx, |view, window, cx| {
        let Item::Row(1, row) = view.items[top.item_ix + 1] else {
            panic!("expected a line in the second file")
        };
        view.press(1, row, None, false, window, cx);
        view.open_draft(false, window, cx);
    });
    typed(&view, "first\nsecond\nthird", cx);
    cx.run_until_parked();
    for (key, at_start) in [("pagedown", false), ("pageup", true)] {
        cx.simulate_keystrokes(key);
        let caret = view.read_with(cx, |view, cx| view.editor.read(cx).selected_range().start);
        assert_eq!(caret == 0, at_start);
        assert_eq!(list.logical_scroll_top(), top);
    }
    cx.simulate_keystrokes("escape");
    let _other = cx.update(|window, cx| {
        let other = cx.focus_handle();
        window.focus(&other, cx);
        other
    });
    for key in ["pagedown", "pageup"] {
        cx.simulate_keystrokes(key);
        assert_eq!(list.logical_scroll_top(), top);
    }
}

#[gpui::test]
fn paging_across_files_accounts_for_the_pinned_header(cx: &mut TestAppContext) {
    let (view, list, cx) = paging_diff(cx);
    // Paging past the short file moves the tree highlight with the diff.
    view.update(cx, |view, cx| {
        view.set_all_files(true, cx);
        view.select(0, cx);
    });
    cx.run_until_parked();
    let header = list.bounds_for_item(0).unwrap().size.height;
    let page = (list.viewport_bounds().size.height - header) * 0.9;
    cx.simulate_keystrokes("pagedown");
    assert!((-list.scroll_px_offset_for_scrollbar().y - page).abs() < px(1.));
    assert_eq!(view.read_with(cx, |view, _| view.current()), Some(1));
    view.update(cx, |_, cx| {
        list.scroll_to_end();
        cx.notify();
    });
    cx.run_until_parked();
    let end = list.logical_scroll_top();
    assert!(
        list.bounds_for_item(list.item_count() - 1)
            .unwrap()
            .bottom()
            <= list.viewport_bounds().bottom()
    );
    cx.simulate_keystrokes("pagedown");
    assert_eq!(list.logical_scroll_top(), end);

    // The jump to the end left most of the preceding rows unmeasured.
    cx.simulate_keystrokes("pageup");
    let previous = list.bounds_for_item(end.item_ix).unwrap().top() + end.offset_in_item;
    let moved = previous - list.viewport_bounds().top();
    assert!((moved - page).abs() < px(1.));
}

/// Comments sit on ranges of lines in their hunk, stay put while one
/// with text is open, show as outdated once their lines change, and
/// are listed as out of view in a scope that hasn't their file.
#[gpui::test]
fn comments_sit_on_their_lines_wherever_they_show(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    listed(&view, cx);
    let lines = [" keep", "-old", "+new", "+newer", " tail"];
    patched_with(&view, &lines, cx);

    // Press on the first row's number and drag past the end: the
    // range ends at the hunk's last line.
    view.update_in(cx, |view, window, cx| {
        view.press(0, 1, None, false, window, cx);
        view.drag_to("a.txt", 3, None, cx);
        view.open_draft(false, window, cx);
    });
    view.read_with(cx, |view, _| {
        let anchor = &view.drafting.as_ref().unwrap().anchor;
        assert_eq!(anchor.range, "2-3 (+1 removed)");
        assert_eq!(anchor.excerpt, ["-old", "+new", "+newer"]);
        // It opens under its last line.
        let draft = view.items.iter().position(|i| *i == Item::Draft(0));
        let last = view.items.iter().position(|i| *i == Item::Row(0, 3));
        assert_eq!(draft, last.map(|l| l + 1));
    });

    // Hiding the panel keeps the selection, scroll and draft together.
    typed(&view, "Why two lines?", cx);
    view.update(cx, |view, cx| {
        view.set_watching(true, cx);
        let start = selectable::Pos {
            key: (0, 0),
            offset: 0,
        };
        let end = selectable::Pos { offset: 2, ..start };
        view.selection.update(cx, |s, cx| s.select(start, end, cx));
        view.list.scroll_to(ListOffset {
            item_ix: 2,
            offset_in_item: px(3.),
        });
        let top = view.list.logical_scroll_top();
        let items = view.items.clone();
        view.set_watching(false, cx);
        view.set_watching(true, cx);
        assert_eq!(view.items, items);
        assert_eq!(view.list.logical_scroll_top(), top);
        assert_eq!(view.selection.read(cx).range(), Some((start, end)));
        assert_eq!(view.editor.read(cx).text(), "Why two lines?");
        assert!(view.file_target(0, cx).unwrap().diff.is_some());
    });
    // With text in it, another pick doesn't replace it; shift-press
    // extends it.
    view.update_in(cx, |view, window, cx| {
        view.press(0, 0, None, false, window, cx)
    });
    view.read_with(cx, |view, _| {
        assert!(view.pick.is_none());
        assert_eq!(view.nudged, 1);
        assert_eq!(
            view.drafting.as_ref().unwrap().anchor.range,
            "2-3 (+1 removed)"
        );
    });
    view.update_in(cx, |view, window, cx| {
        view.press(0, 4, None, true, window, cx)
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.drafting.as_ref().unwrap().anchor.range,
            "2-4 (+1 removed)"
        );
        assert_eq!(view.editor.read(cx).text(), "Why two lines?");
    });
    view.update_in(cx, |view, window, cx| view.add_comment(window, cx));
    let id = view.read_with(cx, |view, _| {
        assert!(view.drafting.is_none());
        let comment = &view.pending()[0];
        assert!(view.items.contains(&Item::Card(0, comment.id)));
        assert_eq!(view.away(&comment.path, &comment.anchor), None);
        comment.id
    });

    // Edited in place, it takes the lines it was extended to: from
    // the line it was pressed on to the one shift-pressed.
    view.update_in(cx, |view, window, cx| view.edit_comment(id, window, cx));
    view.update_in(cx, |view, window, cx| {
        view.press(0, 0, None, true, window, cx)
    });
    typed(&view, "Why three lines?", cx);
    view.update_in(cx, |view, window, cx| view.add_comment(window, cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.pending().len(), 1);
        assert_eq!(view.pending()[0].text, "Why three lines?");
        assert_eq!(view.pending()[0].anchor.range, "1 (+1 removed)");
    });
    assert_relisted(&view, cx);

    // Its lines changed: outdated, and not drawn.
    view.update(cx, |view, cx| view.refresh(cx));
    listed(&view, cx);
    patched_with(&view, &[" keep", "-older", "+new", " tail"], cx);
    view.read_with(cx, |view, _| {
        let comment = &view.pending()[0];
        assert_eq!(view.away(&comment.path, &comment.anchor), Some("outdated"));
        assert!(!view.items.contains(&Item::Card(0, id)));
    });

    // A scope without its file: out of view; going to it goes back to
    // the branch's changes.
    view.update(cx, |view, cx| {
        view.set_scope(ChangeScope::Uncommitted {}, cx)
    });
    let req = listing(&view, cx).unwrap();
    let empty = Changes::default();
    answer(&view, req, Ok(FetchBody::Changes { changes: empty }), cx);
    view.update(cx, |view, cx| {
        let comment = view.pending()[0].clone();
        assert_eq!(
            view.away(&comment.path, &comment.anchor),
            Some("not in this view")
        );
        view.go(comment.path, comment.anchor, cx);
        assert_eq!(view.scope, ChangeScope::Branch {});
    });
}

/// Send waits while a saved comment is edited, so it can't send the
/// old text; saved, it is still one comment.
#[gpui::test]
fn a_comment_being_edited_holds_the_send(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    listed(&view, cx);
    patched_with(&view, &[" keep", "-old", "+new"], cx);
    view.update_in(cx, |view, window, cx| {
        view.press(0, 2, None, false, window, cx);
        view.open_draft(false, window, cx);
    });
    typed(&view, "first", cx);
    view.update_in(cx, |view, window, cx| view.add_comment(window, cx));
    let id = view.read_with(cx, |view, _| view.pending()[0].id);

    view.update_in(cx, |view, window, cx| view.edit_comment(id, window, cx));
    typed(&view, "second", cx);
    view.update(cx, |view, cx| view.send(cx));
    view.read_with(cx, |view, _| {
        assert!(view.sending.is_none() && view.outcome.is_none());
        assert_eq!(view.pending().len(), 1);
    });
    view.update_in(cx, |view, window, cx| view.add_comment(window, cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.pending().len(), 1);
        assert_eq!(view.pending()[0].text, "second");
    });

    // Removed while edited, the edit goes too: Send is back, and
    // nothing is saved again.
    view.update_in(cx, |view, window, cx| {
        view.edit_comment(id, window, cx);
        view.remove_comment(id, cx);
    });
    view.read_with(cx, |view, _| {
        assert!(view.drafting.is_none() && !view.editing());
        assert!(view.pending().is_empty());
    });
}

/// A diff with a comment, "saved", collected on its first line, the
/// panel's keys bound, and chasmd taking actions.
fn commented(cx: &mut TestAppContext) -> (Entity<ChangesView>, &mut VisualTestContext) {
    cx.update(|cx| {
        let hub = SyncHub::init_offline(cx);
        hub.update(cx, |hub, cx| {
            let ready = chasm_client::Event::State(chasm_client::ConnState::Ready);
            hub.apply_events(vec![chasm_client::Event::DaemonReady, ready], cx)
        });
        Actions::init(cx);
        chasm_editor::init(cx);
        init(cx);
    });
    let (view, cx) = cx.add_window_view(|_, cx| ChangesView::new(Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(true)), cx);
    });
    listed(&view, cx);
    patched_with(&view, &[" keep", "-old", "+new"], cx);
    write(&view, 0, "saved", cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(saved(&view, cx), ["saved"]);
    (view, cx)
}

/// Opens a comment on `row` of the first file, saying `text`.
fn write(view: &Entity<ChangesView>, row: usize, text: &str, cx: &mut VisualTestContext) {
    view.update_in(cx, |view, window, cx| {
        view.press(0, row, None, false, window, cx);
        view.open_draft(false, window, cx);
    });
    typed(view, text, cx);
    cx.run_until_parked();
}

fn saved(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        view.pending().iter().map(|c| c.text.clone()).collect()
    })
}

/// The prompts sent, and to whom.
fn prompts(cx: &mut VisualTestContext) -> Vec<(ActionId, SessionId, String)> {
    cx.update(|_, cx| {
        (SyncHub::global(cx).read(cx).acted().iter())
            .filter_map(|(id, action)| match action {
                chasm_protocol::Action::Send {
                    session,
                    text,
                    mode: chasm_protocol::SendMode::Queue,
                    ..
                } => Some((*id, *session, text.clone())),
                _ => None,
            })
            .collect()
    })
}

fn ack(action_id: ActionId, result: ActResult, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        SyncHub::global(cx).update(cx, |hub, cx| {
            hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx)
        })
    });
    cx.run_until_parked();
}

fn outcome(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<(String, bool)> {
    view.read_with(cx, |view, _| view.outcome.clone())
}

const SEND_COMMENT: &str = chasm_editor::secondary!("enter");

#[gpui::test]
fn a_comment_sends_by_itself_and_the_saved_ones_stay(cx: &mut TestAppContext) {
    let (view, cx) = commented(cx);
    write(&view, 2, "  ", cx);
    cx.simulate_keystrokes(SEND_COMMENT);
    assert!(prompts(cx).is_empty(), "no text, nothing sent");
    assert!(view.read_with(cx, |view, _| view.drafting.is_some()));

    typed(&view, "now", cx);
    cx.simulate_keystrokes(SEND_COMMENT);
    let sent = prompts(cx);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1, recipient(true).id);
    assert_eq!(
        sent[0].2,
        "Review comments on the branch's changes:\n\na.txt:2\n> +new\nnow\n"
    );
    assert_eq!(saved(&view, cx), ["saved"]);
    view.update_in(cx, |view, window, _| {
        assert!(view.drafting.is_none());
        assert!(view.focus.is_focused(window));
    });

    // Another waits in its box until this one is acknowledged.
    write(&view, 1, "next", cx);
    cx.simulate_keystrokes(SEND_COMMENT);
    assert_eq!(prompts(cx).len(), 1);
    assert!(view.read_with(cx, |view, cx| view.draft_has_text(cx)));
    assert_eq!(outcome(&view, cx).map(|o| o.1), Some(false));

    ack(
        sent[0].0,
        ActResult::Done {
            created: None,
            draft_rev: None,
        },
        cx,
    );
    assert_eq!(
        outcome(&view, cx),
        Some(("Sent 1 comment to agent.".to_owned(), true))
    );
    let button = cx.debug_bounds("changes-send-one").unwrap();
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    assert!(prompts(cx)[1].2.ends_with("> -old\nnext\n"));
    assert_eq!(saved(&view, cx), ["saved"]);
    assert_relisted(&view, cx);
}

#[gpui::test]
fn a_refused_comment_is_saved(cx: &mut TestAppContext) {
    let (view, cx) = commented(cx);
    write(&view, 2, "now", cx);
    cx.simulate_keystrokes(SEND_COMMENT);
    let id = prompts(cx)[0].0;
    let reason = chasm_protocol::Rejection::RunUnavailable {};
    ack(id, ActResult::Rejected { reason }, cx);
    assert_eq!(saved(&view, cx), ["saved", "now"]);
    let (why, ok) = outcome(&view, cx).unwrap();
    assert!(!ok && why.starts_with("Not sent: "), "{why}");
    let ids = view.read_with(cx, |view, _| {
        view.pending().iter().map(|c| c.id).collect::<Vec<_>>()
    });
    assert_ne!(ids[0], ids[1]);
    assert_relisted(&view, cx);
}

#[gpui::test]
fn a_comment_that_cant_be_sent_stays_in_its_box(cx: &mut TestAppContext) {
    let (view, cx) = commented(cx);
    write(&view, 2, "now", cx);
    let kept = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, cx| {
            assert_eq!(view.editor.read(cx).text(), "now");
            assert!(view.drafting.is_some());
            assert!(view.editor_focus.is_focused(window));
        });
        assert!(prompts(cx).is_empty());
        assert_eq!(saved(view, cx), ["saved"]);
    };
    view.update(cx, |view, cx| view.set_target(Some(worktree()), None, cx));
    cx.simulate_keystrokes(SEND_COMMENT);
    kept(&view, cx);
    assert_eq!(
        outcome(&view, cx),
        Some((
            "Not sent: no agent works in this worktree.".to_owned(),
            false
        ))
    );

    // Nor without chasmd.
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx)
    });
    cx.update(|_, cx| {
        let gone = chasm_client::Event::State(chasm_client::ConnState::Disconnected);
        SyncHub::global(cx).update(cx, |hub, cx| hub.apply_events(vec![gone], cx))
    });
    cx.simulate_keystrokes(SEND_COMMENT);
    kept(&view, cx);
    assert_eq!(
        outcome(&view, cx),
        Some(("Not sent: it can't be sent now.".to_owned(), false))
    );
    // Dropped, why it wasn't sent goes too.
    cx.simulate_keystrokes("escape");
    assert_eq!(outcome(&view, cx), None);
}

#[gpui::test]
fn an_edited_comment_sent_leaves_the_saved_ones(cx: &mut TestAppContext) {
    let (view, cx) = commented(cx);
    write(&view, 2, "other", cx);
    cx.simulate_keystrokes("enter");
    let id = view.read_with(cx, |view, _| view.pending()[0].id);
    view.update_in(cx, |view, window, cx| view.edit_comment(id, window, cx));
    typed(&view, "edited", cx);
    cx.simulate_keystrokes(SEND_COMMENT);
    assert_eq!(saved(&view, cx), ["other"]);
    let sent = prompts(cx);
    assert!(sent[0].2.ends_with("\nedited\n") && !sent[0].2.contains("saved"));

    // Refused, it comes back where it was, as edited.
    let reason = chasm_protocol::Rejection::RunUnavailable {};
    ack(sent[0].0, ActResult::Rejected { reason }, cx);
    assert_eq!(saved(&view, cx), ["edited", "other"]);
    assert_eq!(view.read_with(cx, |view, _| view.pending()[0].id), id);
    assert_relisted(&view, cx);
}

/// A file's path copies from the worktree's root, its button saying
/// so for a moment, and its menu has its diff once it is read.
#[gpui::test]
fn a_files_path_copies_and_its_menu_has_its_diff(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    listed(&view, cx);
    let menu = view.read_with(cx, |view, cx| view.file_target(0, cx).unwrap());
    assert_eq!((menu.path.as_str(), menu.diff.as_deref()), ("a.txt", None));
    assert_eq!(menu.absolute(), "/w/a.txt");
    patched(&view, cx);
    view.update(cx, |view, cx| view.copy_path(0, cx));
    let clipboard = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(clipboard.as_deref(), Some("a.txt"));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.copied.as_ref().map(|(p, _)| p.as_str()), Some("a.txt"));
        let diff = view.file_target(0, cx).unwrap().diff;
        assert_eq!(
            diff.as_deref(),
            Some("--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-a\n+b\n")
        );
    });
    cx.executor().advance_clock(COPIED_SHOWN);
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(view.copied.is_none()));
}

/// Side by side, the row at the top stays there when the file's
/// patch is read again and its rows pair up differently.
#[gpui::test]
fn the_row_at_the_top_stays_as_a_patch_is_read_again(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    listed(&view, cx);
    view.update(cx, |view, _| {
        let read = |lines: &[&str]| {
            let hunk = chasm_model::Hunk {
                old_start: 1,
                new_start: 1,
                lines: lines.iter().map(|l| l.to_string()).collect(),
            };
            prepare(
                "a.txt",
                &FilePatch::Hunks {
                    hunks: vec![hunk],
                    within: Vec::new(),
                    truncated: false,
                    ends: None,
                },
            )
        };
        view.split_on = true;
        view.patches
            .insert("a.txt".into(), read(&["-a", "-b", " c", "+d"]));
        view.relist();
        // Pair 2 holds row 2, ` c`.
        view.list.scroll_to(ListOffset {
            item_ix: 3,
            offset_in_item: px(5.),
        });
        view.patches
            .insert("a.txt".into(), read(&["-a", "-b", "+c", "+d"]));
        view.relist_file(0);
        // Row 2 is now beside `-a`, in pair 0.
        assert_eq!(view.items[1], Item::Pair(0, 0));
        let top = view.list.logical_scroll_top();
        assert_eq!((top.item_ix, top.offset_in_item), (1, px(5.)));
    });
}

/// A comment being written stays with its worktree: it goes when
/// another shows and comes back, text and lines, when it shows again.
#[gpui::test]
fn an_unfinished_comment_waits_in_its_worktree(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    listed(&view, cx);
    patched_with(&view, &[" keep", "-old", "+new"], cx);
    view.update_in(cx, |view, window, cx| {
        view.press(0, 2, None, false, window, cx);
        view.open_draft(false, window, cx);
    });
    typed(&view, "half a thought", cx);
    let anchor = view.read_with(cx, |view, _| view.drafting.as_ref().unwrap().anchor.clone());

    let mut other = worktree();
    other.path = "/w2".to_owned();
    view.update(cx, |view, cx| {
        view.set_target(Some(other.clone()), Some(recipient(false)), cx)
    });
    view.read_with(cx, |view, cx| {
        assert!(view.drafting.is_none());
        assert_eq!(view.editor.read(cx).text(), "");
    });
    let req = listing(&view, cx).unwrap();
    let empty = Changes::default();
    answer(&view, req, Ok(FetchBody::Changes { changes: empty }), cx);

    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx)
    });
    listed(&view, cx);
    patched_with(&view, &[" keep", "-old", "+new"], cx);
    view.read_with(cx, |view, cx| {
        let drafting = view.drafting.as_ref().expect("the comment came back");
        assert_eq!(
            (drafting.path.as_str(), &drafting.anchor),
            ("a.txt", &anchor)
        );
        assert_eq!(view.editor.read(cx).text(), "half a thought");
        assert!(view.items.contains(&Item::Draft(0)));
        assert!(view.parked.is_empty());
    });
    assert_relisted(&view, cx);
}

/// The comments not sent, and the one being written, pass through the
/// file a restart keeps them in to the next process's panel.
#[gpui::test]
fn comments_come_back_after_a_restart(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    listed(&view, cx);
    patched_with(&view, &[" keep", "-old", "+new"], cx);
    for (row, text) in [(1, "why?"), (2, "half a thought")] {
        view.update_in(cx, |view, window, cx| {
            view.press(0, row, None, false, window, cx);
            view.open_draft(false, window, cx);
        });
        typed(&view, text, cx);
        if row == 1 {
            view.update_in(cx, |view, window, cx| view.add_comment(window, cx));
        }
    }
    let kept = view.read_with(cx, |view, cx| view.kept_comments(true, cx).unwrap());
    let json = serde_json::to_vec(&kept).unwrap();
    let read: KeptComments = serde_json::from_slice(&json).unwrap();
    assert_eq!(read, kept);

    let (next, cx) = cx.cx.add_window_view(|_, cx| {
        let mut view = ChangesView::new(crate::actions::Actions::global(cx), cx);
        view.restore_comments(read);
        view
    });
    next.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    next.read_with(cx, |view, cx| {
        assert_eq!(view.pending()[0].text, "why?");
        assert!(view.drafting.is_some());
        assert_eq!(view.editor.read(cx).text(), "half a thought");
        assert_eq!(view.kept_comments(true, cx).as_ref(), Some(&kept));
    });
}

/// A list that can't be read again draws none of the last one.
#[gpui::test]
fn a_failed_read_draws_nothing_of_the_last_list(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    listed(&view, cx);
    patched(&view, cx);
    view.update(cx, |view, cx| view.refresh(cx));
    let req = listing(&view, cx).unwrap();
    let failure = Err(FetchError::Internal {
        message: "gone".into(),
    });
    answer(&view, req, failure, cx);
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(matches!(view.listing, Listing::Failed(_)));
        assert!(view.items.is_empty() && view.rows.is_empty());
    });
}

/// A click on a directory in the tree collapses it, hiding what is
/// under it in the tree but not in the diff, until another click; a
/// new listing keeps it collapsed, another worktree forgets it.
#[gpui::test]
fn a_directory_in_the_tree_collapses(cx: &mut TestAppContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
        view.set_all_files(true, cx);
        view.set_maximised(true, cx);
    });
    let paths = ["src/a.rs", "src/ui/b.rs", "README"];
    listed_files(&view, &paths, cx);
    let shown = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.tree_shown.len());
    let headers = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            (view.items.iter())
                .filter(|i| matches!(i, Item::Header(_)))
                .count()
        })
    };
    let click = |row: &'static str, cx: &mut VisualTestContext| {
        let at = cx.debug_bounds(row).expect("the directory's row").center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
    };
    // README, src/, a.rs, ui/, b.rs.
    assert_eq!(shown(cx), 5);
    click("changes-dir-src/ui", cx);
    assert_eq!(shown(cx), 4);
    click("changes-dir-src", cx);
    assert_eq!(shown(cx), 2);
    assert_eq!(headers(cx), 3, "the diff still shows every file");
    click("changes-dir-src", cx);
    assert_eq!(shown(cx), 4, "ui/ inside stays collapsed");

    view.update(cx, |view, cx| view.refresh(cx));
    listed_files(&view, &paths, cx);
    assert_eq!(shown(cx), 4);

    let other = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/other".into(),
    };
    view.update(cx, |view, cx| {
        view.set_target(Some(other), Some(recipient(false)), cx);
    });
    listed_files(&view, &paths, cx);
    assert_eq!(shown(cx), 5);
}

/// A panel on the worktree at `dir`, its uncommitted changes listed
/// as `changed`.
fn file_panel<'a>(
    dir: &std::path::Path,
    changed: &[&str],
    cx: &'a mut TestAppContext,
) -> (Entity<ChangesView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        SyncHub::init_offline(cx);
        crate::actions::Actions::init(cx);
        chasm_editor::init(cx);
        init(cx);
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ChangesView::new(crate::actions::Actions::global(cx), cx));
    let worktree = WorktreeRef {
        project: ProjectId("p".into()),
        path: dir.to_str().unwrap().into(),
    };
    view.update_in(cx, |view, window, cx| {
        view.set_target(Some(worktree), Some(recipient(false)), cx);
        window.focus(&view.focus, cx);
    });
    listed_files(&view, changed, cx);
    (view, cx)
}

fn numbered(path: &std::path::Path, lines: u32) {
    let text: String = (1..=lines).map(|n| format!("line {n}\n")).collect();
    std::fs::write(path, text).unwrap();
}

/// Answers what the file shown asked of the branch: that it changed
/// `changed`.
fn branch_changed(view: &Entity<ChangesView>, changed: &[&str], cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let req = view.read_with(cx, |view, _| {
        let viewing = view.viewing.as_ref().expect("viewing");
        viewing.git_req.as_ref().map(|(id, _)| *id)
    });
    let changes = Changes {
        files: changed
            .iter()
            .map(|path| ChangedFile {
                path: (*path).into(),
                old_path: None,
                status: 'M',
                lines: Some((1, 1)),
                whitespace_only: false,
            })
            .collect(),
        live: true,
        ..Changes::default()
    };
    let body = Ok(FetchBody::Changes { changes });
    answer(view, req.expect("the branch asked"), body, cx);
}

/// The path shown whole and its marked line, or none on the changes.
fn shown(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<(String, Option<u32>)> {
    view.read_with(cx, |view, _| {
        view.viewing.as_ref().map(|v| (v.path.clone(), v.line))
    })
}

fn count(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| {
        view.find.as_ref().and_then(|f| f.count()).map(|(c, _)| c)
    })
}

fn find(view: &Entity<ChangesView>, query: &str, cx: &mut VisualTestContext) {
    view.update_in(cx, |view, window, cx| {
        view.open_find(Some(query), window, cx)
    });
    cx.run_until_parked();
}

/// A file a chat cites shows whole in place of the changes, read-only,
/// its line marked and in view, whatever scope the changes are on; one
/// that leads out of the worktree doesn't show.
#[cfg(unix)]
#[gpui::test]
fn a_cited_file_shows_whole_at_its_line(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    numbered(&dir.path().join("b.txt"), 500);
    let outside = tempfile::NamedTempFile::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("out.txt")).unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("b.txt".into(), Some(20), cx));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let viewing = view.whole().expect("the whole file");
        let Some(Patch::Ready { prepared, .. }) = &viewing.patch else {
            panic!("not read");
        };
        assert_eq!(prepared.rows.len(), 500);
        let row = review::nearest_row(prepared, 20).unwrap();
        assert_eq!(prepared.text(row), Some("line 20"));
        let top = viewing.list.logical_scroll_top().item_ix;
        assert!(top <= row && row < top + 40, "line 20 off the top at {top}");
        assert_eq!(viewing.git, Git::Unknown);
    });
    // The branch left it alone: it has no diff to switch to.
    branch_changed(&view, &["a.txt"], cx);
    view.update(cx, |view, cx| view.show_tab(Tab::Diff, cx));
    view.read_with(cx, |view, _| {
        let viewing = view.whole().expect("still the whole file");
        assert_eq!(viewing.git, Git::Unchanged);
        assert!(viewing.marks.is_empty());
    });
    // The keys scroll the file, not the changes under it.
    let (whole, hidden) = view.update_in(cx, |view, window, cx| {
        window.focus(&view.focus, cx);
        (
            view.viewing.as_ref().unwrap().list.clone(),
            view.list.clone(),
        )
    });
    let (was, before) = (whole.logical_scroll_top(), hidden.logical_scroll_top());
    cx.simulate_keystrokes("pagedown");
    assert!(whole.logical_scroll_top().item_ix > was.item_ix);
    assert_eq!(hidden.logical_scroll_top(), before);
    // A line past the end is the last one.
    view.update(cx, |view, cx| view.open_file("b.txt".into(), Some(900), cx));
    cx.run_until_parked();
    let went = view.update(cx, |view, cx| view.go_to_line(900, cx));
    assert_eq!(went, Some((500, Some(500))));
    view.update(cx, |view, cx| view.open_file("out.txt".into(), None, cx));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let viewing = view.viewing.as_ref().expect("viewing");
        assert!(matches!(&viewing.patch, Some(Patch::Note(n)) if n.contains("outside")));
    });
    // Picking a changed file goes back to the changes.
    view.update(cx, |view, cx| {
        view.go_to("a.txt".into(), Goal::Line(None), cx)
    });
    assert_eq!(shown(&view, cx), None);
}

/// An unchanged file that is not Markdown has no views to switch
/// between, so a narrow bar draws it with no switch.
#[gpui::test]
fn a_narrow_bar_draws_an_unchanged_plain_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    numbered(&dir.path().join("run.log"), 5);
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("run.log".into(), None, cx));
    branch_changed(&view, &["a.txt"], cx);
    view.update_in(cx, |view, window, cx| {
        assert_eq!(view.whole().expect("the whole file").git, Git::Unchanged);
        view.width = px(320.);
        view.file_bar(window, cx);
    });
}

/// A file the branch changed shows whole too, with a mark at each
/// line the branch touched, and switches to its diff on the branch and
/// back; the diff goes when the branch no longer changes the file.
#[gpui::test]
fn a_changed_file_switches_between_its_lines_and_its_diff(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    numbered(&dir.path().join("a.txt"), 400);
    let (view, cx) = file_panel(dir.path(), &["a.txt", "z.txt"], cx);
    view.update(cx, |view, cx| {
        view.set_scope(ChangeScope::Uncommitted {}, cx)
    });
    listed_files(&view, &["a.txt", "z.txt"], cx);
    view.update(cx, |view, cx| view.open_file("a.txt".into(), Some(150), cx));
    branch_changed(&view, &["a.txt", "z.txt"], cx);
    // The branch's patch says which lines to mark.
    let req = view.read_with(cx, |view, _| {
        let viewing = view.whole().expect("the whole file");
        assert!(matches!(viewing.git, Git::Changed(_)));
        viewing.marks_req.as_ref().map(|(id, _)| *id)
    });
    let mut lines: Vec<String> = (1..150).map(|n| format!(" line {n}")).collect();
    lines.extend(["-old".into(), "+line 150".into(), "+line 151".into()]);
    lines.extend((152..=200).map(|n| format!(" line {n}")));
    lines.push("-gone".into());
    lines.extend((201..=400).map(|n| format!(" line {n}")));
    let hunk = chasm_model::Hunk {
        old_start: 1,
        new_start: 1,
        lines: lines.clone(),
    };
    let patch = FilePatch::Hunks {
        hunks: vec![hunk],
        within: Vec::new(),
        truncated: false,
        ends: None,
    };
    let body = Ok(FetchBody::ChangedFile { patch });
    answer(&view, req.expect("the patch asked for"), body, cx);
    view.read_with(cx, |view, _| {
        let marks = &view.whole().unwrap().marks;
        assert_eq!(marks.get(&150), Some(&Mark::Changed));
        assert_eq!(marks.get(&151), Some(&Mark::Added));
        assert_eq!(marks.get(&201), Some(&Mark::RemovedAbove));
        assert_eq!(marks.len(), 3);
        // The changes under it are as they were.
        assert_eq!(view.scope, ChangeScope::Uncommitted {});
    });

    view.update(cx, |view, cx| {
        view.all_files = true;
        view.show_tab(Tab::Diff, cx)
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.scope.clone()),
        ChangeScope::Branch {}
    );
    listed_files(&view, &["a.txt", "z.txt"], cx);
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    drafts::patched_a(&view, &lines, cx);
    view.read_with(cx, |view, _| {
        let viewing = view.viewing.as_ref().expect("viewing");
        assert_eq!(viewing.tab, Tab::Diff);
        assert!(view.whole().is_none() && view.going.is_none());
        // Only its diff shows, though every file's would.
        assert!(view.all_files && !view.one_scroll());
        assert_eq!(view.shown_files(), [0]);
        assert!(view.items.iter().all(|item| item.file() == 0));
    });
    view.update(cx, |view, cx| view.show_tab(Tab::File, cx));
    assert!(view.read_with(cx, |view, _| view.whole().is_some()));

    // The branch stops changing it while its diff shows.
    view.update(cx, |view, cx| {
        view.show_tab(Tab::Diff, cx);
        view.refresh(cx);
    });
    listed_files(&view, &["z.txt"], cx);
    assert!(view.read_with(cx, |view, _| view.whole().is_some()));
}

/// Back and forward step through the files opened and the changes; a
/// file opened drops what was ahead, and one comes back where it was
/// scrolled to. Closing the panel forgets them.
#[gpui::test]
fn back_and_forward_step_through_what_the_panel_showed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let log = outside.path().join("run.log");
    for path in [
        dir.path().join("b.txt"),
        dir.path().join("c.txt"),
        log.clone(),
    ] {
        numbered(&path, 300);
    }
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    let step = |forward: bool, cx: &mut VisualTestContext| {
        let stepped = view.update(cx, |view, cx| view.step(forward, cx));
        cx.run_until_parked();
        stepped
    };
    assert!(!step(false, cx) && !step(true, cx));

    view.update(cx, |view, cx| view.open_file("b.txt".into(), Some(20), cx));
    cx.run_until_parked();
    // Another line of the file shown is the same place.
    view.update(cx, |view, cx| view.open_file("b.txt".into(), Some(30), cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.places.len()), 2);
    let list = view.read_with(cx, |view, _| view.whole().unwrap().list.clone());
    list.scroll_to(ListOffset {
        item_ix: 200,
        offset_in_item: px(0.),
    });
    view.update(cx, |view, cx| view.open_file("c.txt".into(), None, cx));
    // A local file in the worktree is the worktree's; one outside
    // shows by its own path.
    view.update(cx, |view, cx| {
        view.view_local(dir.path().join("c.txt"), Some(7), cx);
        view.view_local(log.clone(), Some(11), cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.places.len(), 4);
        let viewing = view.whole().expect("the log");
        assert_eq!(viewing.local.as_deref(), Some(log.as_path()));
        assert_eq!(viewing.git, Git::Unknown);
        assert!(viewing.git_req.is_none());
        assert!(view.can_step(false) && !view.can_step(true));
    });

    assert!(step(false, cx));
    assert_eq!(shown(&view, cx), Some(("c.txt".into(), Some(7))));
    assert!(step(false, cx));
    assert_eq!(shown(&view, cx), Some(("b.txt".into(), Some(30))));
    let top = view.read_with(cx, |view, _| {
        view.whole().unwrap().list.logical_scroll_top().item_ix
    });
    assert_eq!(top, 200);
    assert!(step(false, cx));
    assert_eq!(shown(&view, cx), None);
    assert!(!step(false, cx));
    assert!(step(true, cx) && step(true, cx));
    assert_eq!(shown(&view, cx), Some(("c.txt".into(), Some(7))));

    // Going to the changes from a file is a place too, and drops the
    // log ahead.
    view.update(cx, |view, cx| {
        view.go_to("a.txt".into(), Goal::Line(None), cx)
    });
    assert_eq!(shown(&view, cx), None);
    assert!(view.read_with(cx, |view, _| !view.can_step(true)));
    assert!(step(false, cx));
    assert_eq!(shown(&view, cx), Some(("c.txt".into(), Some(7))));

    view.update(cx, |view, cx| view.reset_places(cx));
    assert_eq!(shown(&view, cx), None);
    assert!(view.read_with(cx, |view, _| !view.can_step(false) && !view.can_step(true)));

    // A folder has no changes: a file cited in it shows itself.
    view.update(cx, |view, cx| {
        view.set_folder(
            Some(NoGit {
                project: ProjectId("f".into()),
                name: "f".into(),
                path: outside.path().to_str().unwrap().into(),
                home: false,
            }),
            cx,
        );
        view.set_target(None, None, cx);
        view.open_file("run.log".into(), Some(5), cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let viewing = view.viewing.as_ref().expect("viewing");
        assert_eq!(viewing.local.as_deref(), Some(log.as_path()));
        assert_eq!(viewing.external, Some("Open in the default app"));
        assert!(matches!(viewing.patch, Some(Patch::Ready { .. })));
    });
}

/// An HTML document's source in the viewer offers the browser, which
/// its menu opens it in.
#[gpui::test]
fn the_viewer_opens_html_in_the_browser(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let page = outside.path().join("plan.html");
    std::fs::write(&page, "<h1>Plan</h1>\n").unwrap();
    let (view, cx) = file_panel(dir.path(), &[], cx);
    view.update(cx, |view, cx| view.view_local(page.clone(), None, cx));
    cx.run_until_parked();
    let items = view.read_with(cx, |view, cx| view.menu_items(cx));
    let item = (items.iter())
        .find(|item| item.label.as_ref() == "Open in browser")
        .expect("Open in browser");
    assert_eq!(item.action, Some(file_mode::MenuPick::OpenExternally));
    view.update_in(cx, |view, window, cx| {
        view.picked(file_mode::MenuPick::OpenExternally, window, cx)
    });
    let url = url::Url::from_file_path(&page).unwrap().to_string();
    assert_eq!(cx.opened_url(), Some(url));
}

/// Find counts the matches in the file shown and steps through them,
/// wrapping; a query that is a line's number goes to the line.
#[gpui::test]
fn find_steps_through_a_file_and_goes_to_a_line(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let text: String = (1..=44)
        .map(|n| match n % 10 {
            0 => format!("the Needle of line {n}\n"),
            _ => format!("line {n}\n"),
        })
        .collect();
    std::fs::write(dir.path().join("b.txt"), text).unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("b.txt".into(), None, cx));
    cx.run_until_parked();

    find(&view, "needle", cx);
    assert_eq!(count(&view, cx).as_deref(), Some("1/4"));
    view.read_with(cx, |view, _| {
        let find = view.find.as_ref().unwrap();
        let rows: Vec<_> = find.hits.iter().map(|h| (h.file, h.row)).collect();
        assert_eq!(rows, [(None, 9), (None, 19), (None, 29), (None, 39)]);
        assert_eq!(find.hits[0].range, 4..10);
        assert_eq!(find.ticks.len(), 4);
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(count(&view, cx).as_deref(), Some("2/4"));
    cx.simulate_keystrokes("shift-enter shift-enter");
    assert_eq!(count(&view, cx).as_deref(), Some("4/4"));
    cx.simulate_keystrokes("enter");
    assert_eq!(count(&view, cx).as_deref(), Some("1/4"));
    find(&view, "nothing like it", cx);
    assert_eq!(count(&view, cx).as_deref(), Some("No matches"));

    // Esc closes the bar, not the file.
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |view, _| {
        assert!(view.find.is_none() && view.whole().is_some());
    });
    assert!(view.update_in(cx, |view, window, _| view.focus.is_focused(window)));

    // ⌃G opens it asking for a line.
    cx.simulate_keystrokes("ctrl-g");
    let query = view.read_with(cx, |view, cx| {
        let find = view.find.as_ref().expect("the bar");
        find.editor.read(cx).text().to_owned()
    });
    assert_eq!(query, ":");
    assert_eq!(count(&view, cx), None);
    find(&view, ":40", cx);
    assert_eq!(count(&view, cx).as_deref(), Some("line 40 of 44"));
    assert_eq!(shown(&view, cx), Some(("b.txt".into(), Some(40))));
    find(&view, ":900", cx);
    assert_eq!(count(&view, cx).as_deref(), Some("line 44 of 44"));
    // Enter on a line is done with the bar.
    cx.simulate_keystrokes("enter");
    assert!(view.read_with(cx, |view, _| view.find.is_none()));
    assert_eq!(shown(&view, cx), Some(("b.txt".into(), Some(44))));
}

#[gpui::test]
fn rendered_quotes_require_a_selected_chat_and_a_fresh_selection(cx: &mut TestAppContext) {
    use selectable::Pos;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("guide.md"), "A paragraph").unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("guide.md".into(), None, cx));
    cx.run_until_parked();
    let selection = view.read_with(cx, |view, _| view.rendered_selection());
    selection.update_in(cx, |s, window, cx| {
        window.focus(&s.focus_handle(cx), cx);
        let at = |offset| Pos {
            key: (0, 1),
            offset,
        };
        s.select(at(2), at(11), cx);
    });
    // The panel has a comment recipient, but no chat is selected.
    cx.simulate_keystrokes(">");
    assert!(selection.read_with(cx, |s, _| s.range().is_some()));
    view.update(cx, |view, cx| {
        view.set_quote_target(Some(recipient(false).id), cx)
    });
    assert!(selection.read_with(cx, |s, _| s.range().is_none()));
}

/// A Markdown file shows rendered, others as their lines. Switched to
/// its source, it stays on the same part and shows so again when
/// opened again; find and go to line work on either.
#[gpui::test]
fn markdown_shows_rendered_until_switched_to_its_source(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut text = String::from("# Guide\n\nSee [the other](other.md).\n\n");
    for n in 1..=40 {
        text.push_str(&format!("## Part {n}\n\nThe needle of part {n}.\n\n"));
    }
    std::fs::write(dir.path().join("guide.md"), &text).unwrap();
    std::fs::write(dir.path().join("other.md"), "# Other\n").unwrap();
    numbered(&dir.path().join("b.txt"), 10);
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    let rendered = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.rendered().is_some())
    };

    view.update(cx, |view, cx| view.open_file("b.txt".into(), None, cx));
    cx.run_until_parked();
    assert!(!rendered(&view, cx));

    view.update(cx, |view, cx| view.open_file("guide.md".into(), None, cx));
    cx.run_until_parked();
    assert!(rendered(&view, cx));
    view.read_with(cx, |view, _| {
        let r = view.rendered().unwrap();
        // The title, the paragraph, then a heading and a paragraph a
        // part.
        assert_eq!(r.list.item_count(), 82);
        assert_eq!(r.line_of_item(2), Some(5));
        assert_eq!(r.item_of_line(6), 2);
    });

    // Find searches the rendered text; a line's number goes to the
    // block it is in.
    find(&view, "needle", cx);
    assert_eq!(count(&view, cx).as_deref(), Some("1/40"));
    view.read_with(cx, |view, _| {
        let hit = &view.find.as_ref().unwrap().hits[1];
        assert_eq!((hit.row, hit.para, hit.range.clone()), (5, 1, 4..10));
    });
    find(&view, ":43", cx);
    assert_eq!(count(&view, cx).as_deref(), Some("line 43 of 164"));
    let top = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.shown_list().logical_scroll_top().item_ix)
    };
    // Line 43 is part 10's paragraph.
    assert_eq!(top(&view, cx), 21);
    cx.simulate_keystrokes("enter");

    // The source shows the line the block at the top starts on, and
    // the rendered view the block again.
    view.update(cx, |view, cx| view.show_source(true, cx));
    assert!(!rendered(&view, cx));
    assert_eq!(top(&view, cx), 42);
    let edit = view.read_with(cx, |view, _| view.file_in_view().unwrap().1);
    assert_eq!(edit, Some(43));
    view.update(cx, |view, cx| view.show_source(false, cx));
    assert!(rendered(&view, cx));
    assert_eq!(top(&view, cx), 21);
    let edit = view.read_with(cx, |view, _| view.file_in_view().unwrap().1);
    assert_eq!(edit, Some(43));

    // The source holds for the file, opened again, but not another.
    view.update(cx, |view, cx| view.show_source(true, cx));
    view.update(cx, |view, cx| view.open_file("other.md".into(), None, cx));
    cx.run_until_parked();
    assert!(rendered(&view, cx));
    view.update(cx, |view, cx| view.open_file("guide.md".into(), None, cx));
    cx.run_until_parked();
    assert!(!rendered(&view, cx));
    view.update(cx, |view, cx| view.show_source(false, cx));
    view.update(cx, |view, cx| view.open_file("guide.md".into(), None, cx));
    cx.run_until_parked();
    assert!(rendered(&view, cx));
}

/// Front matter is the first block of a rendered file: find and
/// selecting reach its text, and the source and Edit show at the lines of the
/// blocks after it.
#[gpui::test]
fn front_matter_shows_as_the_first_block(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut text = String::from("---\ntitle: The needle\ntags:\n  - a\n---\n\n# Guide\n\n");
    for n in 1..=40 {
        text.push_str(&format!("Paragraph {n}.\n\n"));
    }
    std::fs::write(dir.path().join("guide.md"), &text).unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("guide.md".into(), None, cx));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let r = view.rendered().unwrap();
        assert_eq!(r.list.item_count(), 42);
        assert_eq!(r.line_of_item(0), Some(1));
        assert_eq!(r.line_of_item(1), Some(7));
        assert_eq!(r.item_of_line(4), 0);
    });

    let selection = view.read_with(cx, |view, _| view.rendered_selection());
    let copied = "title: The needle\ntags:\n  - a";
    selection.update(cx, |s, cx| {
        let at = |offset| selectable::Pos {
            key: (0, 1),
            offset,
        };
        s.select(at(0), at(copied.len()), cx);
    });
    cx.run_until_parked();
    assert_eq!(selection.read_with(cx, |s, _| s.selected_text()), copied);

    find(&view, "needle", cx);
    assert_eq!(count(&view, cx).as_deref(), Some("1/1"));
    view.read_with(cx, |view, _| {
        let hit = &view.find.as_ref().unwrap().hits[0];
        assert_eq!((hit.row, hit.para, hit.range.clone()), (0, 1, 11..17));
    });

    let top = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.shown_list().logical_scroll_top().item_ix)
    };
    // Paragraph 5, on line 17, is the seventh block.
    view.read_with(cx, |view, _| view.rendered().unwrap().scroll_to_line(17));
    assert_eq!(top(&view, cx), 6);
    let edit = view.read_with(cx, |view, _| view.file_in_view().unwrap().1);
    assert_eq!(edit, Some(17));
    view.update(cx, |view, cx| view.show_source(true, cx));
    assert_eq!(top(&view, cx), 16);
    view.update(cx, |view, cx| view.show_source(false, cx));
    assert_eq!(top(&view, cx), 6);
}

/// Details in a rendered file open and close by their summary, stay so when
/// the file is read again, and open for a match, line or heading in them.
#[gpui::test]
fn details_open_by_a_click_a_match_a_line_and_a_heading(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("guide.md");
    let text = "[go](#inner-part)\n\n<details>\n<summary>More</summary>\n\nThe needle.\n\n\
                <details>\n<summary>Deep</summary>\n\n<h3 align=\"center\">Inner part</h3>\n\n\
                thread\n\n</details>\n\n</details>\n\nAfter.\n";
    std::fs::write(&file, text).unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("guide.md".into(), None, cx));
    cx.run_until_parked();
    let open = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        view.read_with(cx, |view, _| view.rendered().unwrap().open_details())
    };
    assert_eq!(open(cx), [false, false]);
    assert!(cx.debug_bounds("details-1-1").is_none());

    let summary = cx.debug_bounds("details-1-0").expect("a summary");
    cx.simulate_click(summary.center(), gpui::Modifiers::none());
    assert_eq!(open(cx), [true, false]);
    assert!(cx.debug_bounds("details-1-1").is_some());

    // Read again with more above it, it is still open.
    std::fs::write(&file, format!("New.\n\n{text}")).unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    assert_eq!(open(cx), [true, false]);
    let summary = cx.debug_bounds("details-2-0").expect("a summary");
    cx.simulate_click(summary.center(), gpui::Modifiers::none());
    assert_eq!(open(cx), [false, false]);

    // Find counts what is hidden, and shows it when it gets there.
    find(&view, "needle", cx);
    assert_eq!(count(&view, cx).as_deref(), Some("1/1"));
    assert_eq!(open(cx), [true, false]);
    find(&view, "thread", cx);
    assert_eq!(open(cx), [true, true]);

    let close = |cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            view.toggle_details(2, 1, cx);
            view.toggle_details(2, 0, cx);
        })
    };
    close(cx);
    assert_eq!(open(cx), [false, false]);
    view.update(cx, |view, cx| view.go_to_anchor("inner-part", cx));
    assert_eq!(open(cx), [true, true]);

    close(cx);
    view.read_with(cx, |view, _| view.rendered().unwrap().scroll_to_line(8));
    assert_eq!(open(cx), [true, false]);
}

/// What closed details hide is no part of a selection across them.
#[gpui::test]
fn a_selection_leaves_out_what_closed_details_hide(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let text = "Before.\n\n<details>\n<summary>More</summary>\n\nHidden.\n\n</details>\n\nAfter.\n";
    std::fs::write(dir.path().join("guide.md"), text).unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("guide.md".into(), None, cx));
    cx.run_until_parked();
    let selected = |cx: &mut VisualTestContext| {
        let selection = view.read_with(cx, |view, _| view.rendered_selection());
        selection.update(cx, |s, cx| {
            let at = |body, offset| selectable::Pos {
                key: (body, 1),
                offset,
            };
            s.select(at(0, 0), at(2, 6), cx);
        });
        cx.run_until_parked();
        selection.read_with(cx, |s, _| s.selected_text())
    };
    assert_eq!(selected(cx), "Before.\nMore\nAfter.");
    view.update(cx, |view, cx| view.toggle_details(1, 0, cx));
    assert_eq!(selected(cx), "Before.\nMore\nHidden.\nAfter.");
    view.update(cx, |view, cx| view.toggle_details(1, 0, cx));
    assert_eq!(selected(cx), "Before.\nMore\nAfter.");
}

/// An HTML image is as wide as it says, its height in shape, and centered
/// where its paragraph is; two share a line, and cells their table.
#[gpui::test]
fn html_images_and_tables_take_the_widths_they_ask_for(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let svg = |w: u32, h: u32| {
        format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\"/>")
    };
    std::fs::write(dir.path().join("wide.svg"), svg(400, 100)).unwrap();
    let text = "<p align=\"center\"><img src=\"wide.svg\" width=\"80\"></p>\n\n\
                <img src=\"wide.svg\" width=\"40\"> <img src=\"wide.svg\" height=\"10\">\n\n\
                <table><tr><td width=\"25%\">a</td><td width=\"75%\"><img src=\"wide.svg\"></td></tr></table>\n";
    std::fs::write(dir.path().join("guide.md"), text).unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("guide.md".into(), None, cx));
    for _ in 0..3 {
        cx.run_until_parked();
        view.update(cx, |_, cx| cx.notify());
    }
    cx.run_until_parked();
    let near = |a: gpui::Pixels, b: f32| (f32::from(a) - b).abs() < 1.5;
    let left = cx.debug_bounds("grid-cell-0-0").unwrap();
    let right = cx.debug_bounds("grid-cell-0-1").unwrap();
    assert!(
        near(right.size.width, f32::from(left.size.width) * 3.),
        "{left:?} {right:?}"
    );
    assert_eq!(left.size.height, right.size.height);
    let image = |n: usize, cx: &mut VisualTestContext| {
        let name: &'static str = ["file-image-80", "file-image-40", "file-image-h10"][n];
        cx.debug_bounds(name).unwrap_or_else(|| panic!("{name}"))
    };
    let (centered, a, b) = (image(0, cx), image(1, cx), image(2, cx));
    assert!(
        near(centered.size.width, 80.) && near(centered.size.height, 20.),
        "{centered:?}"
    );
    let middle = (left.left() + right.right()) / 2.;
    assert!(
        near(centered.center().x, middle.into()),
        "{centered:?} {middle:?}"
    );
    assert!(near(a.size.width, 40.) && near(a.size.height, 10.), "{a:?}");
    assert!(near(b.size.width, 40.) && near(b.size.height, 10.), "{b:?}");
    assert!(a.top() == b.top() && b.left() > a.right(), "{a:?} {b:?}");
    let gap = f32::from(a.top() - centered.bottom());
    assert!(gap < 24., "the space between two images took a line: {gap}");
}

/// An SVG in a rendered file is read by GPUI itself, compressed or not.
#[gpui::test]
fn an_svg_in_rendered_markdown_opens_no_file(cx: &mut TestAppContext) {
    use crate::svg_draw::naming_files::{SHOWN, compressed, drawing, shown};
    let dir = tempfile::tempdir().unwrap();
    let svg = drawing(dir.path());
    std::fs::write(dir.path().join("a.svg"), &svg).unwrap();
    std::fs::write(dir.path().join("b.svg"), compressed(&svg)).unwrap();
    std::fs::write(dir.path().join("guide.md"), "![](a.svg)\n\n![](b.svg)\n").unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("guide.md".into(), None, cx));
    cx.run_until_parked();
    for name in ["a.svg", "b.svg"] {
        let file = gpui::Resource::Path(dir.path().join(name).into());
        let read = cx.update(|_, cx| {
            assert!(cx.has_asset::<gpui::ImgResourceLoader>(&file), "{name}");
            cx.fetch_asset::<gpui::ImgResourceLoader>(&file)
        });
        let image = read.expect("it was read").unwrap();
        assert_eq!(shown(&image), SHOWN, "{name}");
    }
}

/// A rendered file read again as it changes stays at the line of the
/// source its top block starts on.
#[gpui::test]
fn rendered_markdown_is_read_again_in_place(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notes.md");
    let parts = |from: u32| -> String {
        (from..=300)
            .map(|n| format!("Paragraph {n}.\n\n"))
            .collect()
    };
    std::fs::write(&file, parts(1)).unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("notes.md".into(), None, cx));
    cx.run_until_parked();
    view.read_with(cx, |view, _| view.rendered().unwrap().scroll_to_line(61));
    // Paragraph 31, on line 61, is the 31st block.
    let at = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            let r = view.rendered().unwrap();
            (r.list.logical_scroll_top().item_ix, r.top_line())
        })
    };
    assert_eq!(at(cx), (30, Some(61)));
    // A block more before it: line 61 is still at the top.
    std::fs::write(&file, format!("# New\n\n{}", parts(1))).unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(at(cx), (30, Some(61)));
}

/// In the changes, find searches the rows of the diffs shown, and
/// again as they are read.
#[gpui::test]
fn find_searches_the_diffs_shown(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    find(&view, "beta", cx);
    assert_eq!(count(&view, cx).as_deref(), Some("No matches"));
    patched_with(&view, &[" alpha", "-beta", "+beta beta", " gamma"], cx);
    assert_eq!(count(&view, cx).as_deref(), Some("1/3"));
    view.read_with(cx, |view, _| {
        let find = view.find.as_ref().unwrap();
        assert!(find.hits.iter().all(|hit| hit.file == Some(0)));
    });
    view.update(cx, |view, cx| view.step_find(false, cx));
    assert_eq!(count(&view, cx).as_deref(), Some("3/3"));
}

/// The file shown is read again when it changes on disk, staying
/// where it is scrolled.
#[gpui::test]
fn a_viewed_file_is_read_again_as_it_changes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("b.txt");
    numbered(&file, 300);
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("b.txt".into(), Some(100), cx));
    branch_changed(&view, &[], cx);
    let list = view.read_with(cx, |view, _| view.whole().unwrap().list.clone());
    list.scroll_to(ListOffset {
        item_ix: 120,
        offset_in_item: px(0.),
    });
    numbered(&file, 280);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let viewing = view.whole().expect("the whole file");
        let Some(Patch::Ready { prepared, .. }) = &viewing.patch else {
            panic!("not read");
        };
        assert_eq!(prepared.rows.len(), 280);
        assert_eq!(viewing.list.logical_scroll_top().item_ix, 120);
        // What the branch did to it is asked again.
        assert!(viewing.git_req.is_some());
    });
    // Gone, it says so.
    std::fs::remove_file(&file).unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| {
        matches!(view.viewing.as_ref().unwrap().patch, Some(Patch::Note(_)))
    }));
}

#[gpui::test]
fn an_image_shows_as_a_picture_and_is_read_again_as_it_changes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shot.png");
    image::RgbaImage::from_pixel(40, 30, image::Rgba([9, 9, 9, 0]))
        .save(&file)
        .unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.txt"], cx);
    view.update(cx, |view, cx| view.open_file("shot.png".into(), None, cx));
    cx.run_until_parked();
    let header = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| {
            let viewing = view.viewing.as_ref().unwrap();
            assert!(viewing.patch.is_none(), "no lines are read");
            viewing.picture.as_ref().expect("a picture").header()
        })
    };
    let bytes = std::fs::metadata(&file).unwrap().len();
    let size = crate::fmt::bytes(bytes);
    assert_eq!(header(cx), Some(format!("40×30 · {size}")));
    image::RgbaImage::from_pixel(80, 30, image::Rgba([9, 9, 9, 255]))
        .save(&file)
        .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert!(header(cx).unwrap().starts_with("80×30 · "));
    // One that can't be decoded says so.
    std::fs::write(&file, b"not a png").unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let picture = view.viewing.as_ref().unwrap().picture.as_ref().unwrap();
        assert!(matches!(picture.read, Some(Err(_))));
    });
}

#[cfg(unix)]
#[test]
fn local_files_read_as_text_at_most_the_cap_and_never_binary() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);

    let big = path("big.log");
    let line = "é".repeat(39) + "\n";
    let text = line.repeat((VIEW_BYTES as usize / line.len()) + 100);
    std::fs::write(&big, &text).unwrap();
    let read = read_text(&big).unwrap();
    assert_eq!(read.cut, Some(text.len() as u64));
    let shown: usize = read.lines.iter().map(|l| l.len() + 1).sum();
    assert!(shown <= VIEW_BYTES as usize + 1 && shown > VIEW_BYTES as usize - line.len());

    let exact = path("exact.log");
    std::fs::write(&exact, "a".repeat(VIEW_BYTES as usize)).unwrap();
    assert_eq!(read_text(&exact).unwrap().cut, None);

    std::fs::write(path("nul.bin"), b"text\0more").unwrap();
    assert!(read_text(&path("nul.bin")).unwrap_err().contains("binary"));
    std::fs::write(path("latin1.txt"), b"caf\xe9\n").unwrap();
    assert!(
        read_text(&path("latin1.txt"))
            .unwrap_err()
            .contains("UTF-8")
    );
    std::fs::write(path("empty.txt"), b"").unwrap();
    assert!(read_text(&path("empty.txt")).unwrap_err().contains("empty"));
    assert!(read_text(dir.path()).unwrap_err().contains("isn't a file"));
    assert!(read_text(&path("missing")).is_err());

    // A pipe isn't read, so nothing waits on a writer.
    let fifo = path("fifo");
    let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    assert!(read_text(&fifo).unwrap_err().contains("isn't a file"));
}

/// Every fetch the panel asked, in order.
fn fetches(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<(FetchId, FetchReq)> {
    view.read_with(cx, |view, cx| view.hub.read(cx).asked().to_vec())
}

#[gpui::test]
fn theme_switch_updates_syntax_and_rendered_markdown_without_reloading(cx: &mut TestAppContext) {
    use chasm_config::{ThemeId, ThemeSetting};
    use chasm_ui::scheme;

    cx.update(chasm_ui::theme::init);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("guide.md"), "# Guide\n\nHello world.\n").unwrap();
    let (view, cx) = file_panel(dir.path(), &["a.rs"], cx);

    view.update(cx, |view, cx| view.open_file("guide.md".into(), None, cx));
    cx.run_until_parked();

    let (initial_syntax, initial_md_text, initial_blocks) = view.read_with(cx, |view, _| {
        let rendered = view.rendered().unwrap();
        (
            view.syntax.color(chasm_markup_view::Token::Keyword),
            rendered.style().text_color,
            rendered.list.item_count(),
        )
    });
    assert_eq!(initial_md_text, gpui::Hsla::from(scheme::DEFAULT.text));

    let fetches_before = fetches(&view, cx).len();
    // Modify the file on disk after opening: theme restyling must not reload it.
    std::fs::write(
        dir.path().join("guide.md"),
        "# Replaced\n\nOne.\n\nTwo.\n\nThree.\n",
    )
    .unwrap();

    cx.update(|_, cx| {
        chasm_ui::theme::set_theme_config(
            ThemeSetting::Fixed(ThemeId::CatppuccinLatte),
            ThemeId::CatppuccinLatte,
            ThemeId::Default,
            cx,
        );
    });
    cx.run_until_parked();

    let (latte_syntax, latte_md_text, latte_blocks) = view.read_with(cx, |view, _| {
        let rendered = view.rendered().unwrap();
        (
            view.syntax.color(chasm_markup_view::Token::Keyword),
            rendered.style().text_color,
            rendered.list.item_count(),
        )
    });
    assert_ne!(latte_syntax, initial_syntax);
    assert_eq!(latte_md_text, gpui::Hsla::from(scheme::LATTE.text));
    assert_eq!(latte_blocks, initial_blocks);
    assert_eq!(fetches(&view, cx).len(), fetches_before);

    cx.update(|_, cx| {
        chasm_ui::theme::set_theme_config(
            ThemeSetting::Fixed(ThemeId::CatppuccinMocha),
            ThemeId::CatppuccinLatte,
            ThemeId::Default,
            cx,
        );
    });
    cx.run_until_parked();

    view.read_with(cx, |view, _| {
        let rendered = view.rendered().unwrap();
        assert_eq!(
            rendered.style().text_color,
            gpui::Hsla::from(scheme::MOCHA.text)
        );
        assert_eq!(rendered.list.item_count(), initial_blocks);
    });
}
