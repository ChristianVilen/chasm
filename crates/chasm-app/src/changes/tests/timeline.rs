//! The commits, what is chosen of them, and how it follows the branch.

use chasm_model::Harness;
use chasm_protocol::{
    ConflictedFile, DiffStat, HistoryBase, HistoryCommit, HistoryTurn, LastTurn, StoppedRebase,
    WorktreeHistory,
};

use super::drafts::patched_a;
use super::*;
use crate::changes::timeline::{Chosen, Row};

pub(super) fn oid(n: usize) -> String {
    format!("{n:040x}")
}

fn prompt_id(n: usize) -> ActionId {
    format!("{n:026}").parse().unwrap()
}

/// Commit `n`, made in the turn at `turn` of the history's.
fn commit(n: usize, turn: Option<u32>) -> HistoryCommit {
    HistoryCommit {
        oid: oid(n),
        parents: vec![oid(n - 1)],
        subject: format!("commit {n}"),
        body: String::new(),
        body_cut: false,
        author: "A".into(),
        authored_ms: n as i64 * 1000,
        committed_ms: n as i64 * 1000,
        turn,
        pushed: false,
        cut_off: false,
    }
}

fn files(n: u64) -> Option<DiffStat> {
    Some(DiffStat {
        files: n as _,
        added: n as _,
        deleted: 0,
    })
}

/// A branch of `n` commits, 100 being the first, two to a turn and the last
/// outside any; `dirty` files are uncommitted.
pub(super) fn history(n: usize, dirty: u64) -> WorktreeHistory {
    let turns = (0..n.div_ceil(2)).map(|t| HistoryTurn {
        session: recipient(false).id,
        prompt: prompt_id(10 + t),
        title: format!("turn {t}"),
        agent: Harness::Claude,
        at_ms: 1000 * t as i64,
    });
    WorktreeHistory {
        head: Some(oid(99 + n)),
        branch: Some("topic".into()),
        base: Some(HistoryBase {
            name: "main".into(),
            tip: Some(oid(51)),
            fork: Some(oid(99)),
            new: vec![commit(51, None), commit(50, None)],
            new_total: 2,
            conflicts: Some(Vec::new()),
            conflicts_total: 0,
        }),
        commits: (0..n)
            .rev()
            .map(|k| commit(100 + k, (k + 1 < n).then_some(k as u32 / 2)))
            .collect(),
        total: n as u32,
        earlier: vec![commit(99, None), commit(98, None)],
        everything: files(3),
        uncommitted: files(dirty),
        last_turn: Some(LastTurn {
            prompt: prompt_id(10),
            title: "turn 0".into(),
            at_ms: 0,
            changed: files(1),
            unavailable: None,
        }),
        turns: turns.collect(),
        ..WorktreeHistory::default()
    }
}

pub(super) fn told(
    view: &Entity<ChangesView>,
    history: WorktreeHistory,
    cx: &mut VisualTestContext,
) {
    state_told(view, cx);
    told_asked(view, history, cx);
}

/// The history already asked for is `history`.
fn told_asked(view: &Entity<ChangesView>, history: WorktreeHistory, cx: &mut VisualTestContext) {
    let req = view.read_with(cx, |view, _| view.timeline.asked());
    let history = Box::new(history);
    let body = Ok(FetchBody::WorktreeHistory { history });
    answer(view, req.expect("the history asked for"), body, cx);
}

/// A panel on `history`, over the whole branch's a.txt and b.txt.
pub(super) fn panel(
    history: WorktreeHistory,
    cx: &mut TestAppContext,
) -> (Entity<ChangesView>, &mut VisualTestContext) {
    let (view, cx) = tree_panel(&["a.txt", "b.txt"], cx);
    told(&view, history, cx);
    view.update_in(cx, |view, window, cx| window.focus(&view.focus, cx));
    (view, cx)
}

fn one(n: usize) -> ChangeScope {
    range(n, n)
}

fn range(first: usize, last: usize) -> ChangeScope {
    ChangeScope::Commits {
        first: oid(first),
        last: oid(last),
    }
}

fn picked(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> ChangeScope {
    view.read_with(cx, |view, _| view.scope_picked().clone())
}

/// The panel is told that the worktree moved and reads `history`.
fn reread(view: &Entity<ChangesView>, history: WorktreeHistory, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.moved_on(cx));
    told(view, history, cx);
}

/// The ring of the work under way is hidden as far as the rows held at the
/// list's ends are over it, and shows whole between them.
#[gpui::test]
fn a_ring_scrolled_under_a_held_row_is_hidden_by_it(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(40, 2), cx);
    // A patch still being read says so in a shimmer, a second place.
    patched_a(&view, &["+line"], cx);
    cx.simulate_keystrokes("h");
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(true)), cx)
    });
    cx.run_until_parked();
    let ring = |cx: &mut VisualTestContext| {
        let mut places = cx.update(|_, cx| chasm_ui::spin::slot_places(cx));
        assert!(places.len() < 2, "{places:?}");
        places.pop()
    };
    let list = cx.debug_bounds("changes-history").unwrap();
    let scroll = |by: Pixels, cx: &mut VisualTestContext| {
        cx.simulate_event(gpui::ScrollEvent {
            position: list.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), -by)),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    let (place, shown) = ring(cx).expect("a ring");
    assert_eq!(shown, [place]);

    // Its middle at the lower edge of the row at the top.
    let rem = cx.update(|window, _| window.rem_size());
    let edge = list.top() + style::r(Row::All.height()).to_pixels(rem);
    let away = place.center().y - edge;
    scroll(away, cx);
    let (place, shown) = ring(cx).expect("half a ring");
    assert_eq!(place.center().y, edge);
    let half = gpui::Bounds::from_corners(gpui::point(place.left(), edge), place.bottom_right());
    assert_eq!(shown, [half]);

    scroll(place.size.height, cx);
    assert_eq!(ring(cx), None, "a ring all under the row turns");
}

/// The same under the base's row, which is held at the list's foot.
#[gpui::test]
fn a_ring_under_the_base_row_is_hidden_by_it(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(40, 2), cx);
    // A patch still being read says so in a shimmer, a second place.
    patched_a(&view, &["+line"], cx);
    cx.simulate_keystrokes("h");
    // A list so low that its foot is over the ring's middle.
    let rem = cx.update(|window, _| window.rem_size());
    let rows = view.read_with(cx, |view, _| view.shown().unwrap().rows());
    let above = rows.iter().take_while(|row| **row != Row::Work);
    let above: f32 = above.map(|row| row.height()).sum();
    let edge = above + Row::Work.height() / 2.;
    let height = style::r(edge + Row::Base.height()).to_pixels(rem);
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(true)), cx);
        let share = height / view.panel_size.get().height;
        view.timeline_share = Some((share * 1000.).round() as _);
        cx.notify();
    });
    cx.run_until_parked();
    let list = cx.debug_bounds("changes-history").unwrap();
    // The list's border is under the row.
    let edge = list.bottom() - px(1.) - style::r(Row::Base.height()).to_pixels(rem);
    let places = cx.update(|_, cx| chasm_ui::spin::slot_places(cx));
    let [(place, shown)] = &places[..] else {
        panic!("not half a ring: {places:?}");
    };
    let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(1.);
    assert!(
        near(place.center().y, edge),
        "{place:?}, the row at {edge:?}"
    );
    assert_eq!(shown.len(), 1);
    assert!(
        near(shown[0].bottom(), edge),
        "{shown:?}, the row at {edge:?}"
    );
    assert_eq!(shown[0].top(), place.top());
}

#[gpui::test]
fn keys_step_through_the_commits_and_extend_a_range(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(4, 2), cx);
    assert_eq!(picked(&view, cx), ChangeScope::Branch {});
    // From everything, the first commit is the newer one, and none older.
    cx.simulate_keystrokes("]");
    assert_eq!(picked(&view, cx), one(100));
    cx.simulate_keystrokes("]");
    assert_eq!(picked(&view, cx), one(101));
    cx.simulate_keystrokes("[");
    assert_eq!(picked(&view, cx), one(100));
    cx.simulate_keystrokes("] ] ]");
    assert_eq!(picked(&view, cx), one(103));
    cx.simulate_keystrokes("]");
    assert_eq!(picked(&view, cx), ChangeScope::Uncommitted {});
    cx.simulate_keystrokes("[");

    cx.simulate_keystrokes("h shift-down shift-down");
    assert_eq!(picked(&view, cx), range(101, 103));
    cx.simulate_keystrokes("shift-up");
    assert_eq!(picked(&view, cx), range(102, 103));
    // Past where it began, the range goes on the other way.
    cx.simulate_keystrokes("shift-up shift-up");
    assert_eq!(picked(&view, cx), ChangeScope::Since { first: oid(103) });
    cx.simulate_keystrokes("b");
    assert_eq!(picked(&view, cx), ChangeScope::Branch {});
    cx.simulate_keystrokes("u");
    assert_eq!(picked(&view, cx), ChangeScope::Uncommitted {});
    cx.simulate_keystrokes("l");
    let last = ChangeScope::Turn {
        session: recipient(false).id,
        prompt: prompt_id(10),
    };
    assert_eq!(picked(&view, cx), last);
    // Esc goes back to everything before it closes the panel.
    let closed = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = closed.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ChangesEvent, _| {
            if matches!(event, ChangesEvent::Close) {
                count.set(count.get() + 1);
            }
        })
        .detach()
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(
        (picked(&view, cx), closed.get()),
        (ChangeScope::Branch {}, 0)
    );
    cx.simulate_keystrokes("escape");
    assert_eq!(closed.get(), 1);
}

#[gpui::test]
fn the_last_diff_stays_up_until_the_next_is_read(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(3, 0), cx);
    view.update(cx, |view, cx| view.choose(Row::Commit(1), false, cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.files().len(), 2);
        assert_eq!(view.scope, ChangeScope::Branch {});
        assert!(view.carded.is_none());
        // The timeline says so at once.
        assert_eq!(view.shown().unwrap().chosen(), Chosen::Span(2, 2));
    });
    // Its patches are asked for only once it is what shows.
    listed_files(&view, &["b.txt"], cx);
    view.read_with(cx, |view, _| {
        assert_eq!((view.scope.clone(), view.files().len()), (one(101), 1));
        assert_eq!(view.items.first(), Some(&Item::About));
        assert!(
            matches!(&view.carded, Some(Card::Commit { commit, .. }) if commit.oid == oid(101))
        );
    });
    // A slow read stops being waited for.
    view.update(cx, |view, cx| view.choose(Row::Commit(2), false, cx));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.scope, one(100));
        assert!(matches!(view.listing, Listing::Loading));
        assert_eq!(view.items, [Item::About, Item::Nothing]);
    });
    listed_files(&view, &["b.txt"], cx);
    assert_relisted(&view, cx);
}

/// The list and the patches of `scope` asked for, in order.
fn asked_of(
    view: &Entity<ChangesView>,
    scope: &ChangeScope,
    cx: &mut VisualTestContext,
) -> Vec<(FetchId, Option<String>)> {
    (fetches(view, cx).into_iter())
        .filter_map(|(id, what)| match what {
            FetchReq::Changes { scope: s, .. } if s == *scope => Some((id, None)),
            FetchReq::ChangedFile { scope: s, path, .. } if s == *scope => Some((id, Some(path))),
            _ => None,
        })
        .collect()
}

fn answer_list(view: &Entity<ChangesView>, req: FetchId, path: &str, cx: &mut VisualTestContext) {
    let changes = Changes {
        files: vec![ChangedFile {
            path: path.into(),
            old_path: None,
            status: 'M',
            lines: Some((1, 1)),
            whitespace_only: false,
        }],
        ..Changes::default()
    };
    answer(view, req, Ok(FetchBody::Changes { changes }), cx);
}

fn answer_patch(view: &Entity<ChangesView>, req: FetchId, cx: &mut VisualTestContext) {
    let patch = FilePatch::Hunks {
        hunks: vec![chasm_model::Hunk {
            old_start: 1,
            new_start: 1,
            lines: vec!["-a".into(), "+b".into()],
        }],
        within: Vec::new(),
        truncated: false,
        ends: None,
    };
    answer(view, req, Ok(FetchBody::ChangedFile { patch }), cx);
}

/// Answers every patch asked for, those of the scope before too.
fn all_patched(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    while view.read_with(cx, |view, _| !view.asked.is_empty()) {
        patched(view, cx);
    }
}

/// The commit after the one stepped to is read once that one shows, and
/// shows whole and at once when it is stepped to.
#[gpui::test]
fn the_next_commit_is_read_before_it_is_stepped_to(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(5, 0), cx);
    view.update(cx, |view, cx| {
        view.set_watching(true, cx);
        view.choose(Row::Commit(0), false, cx);
    });
    let list = asked_of(&view, &one(104), cx)[0].0;
    answer_list(&view, list, "a.txt", cx);
    // Not before what was asked for shows.
    assert!(asked_of(&view, &one(103), cx).is_empty());
    all_patched(&view, cx);
    let ahead = asked_of(&view, &one(103), cx);
    assert_eq!(ahead.len(), 1);
    answer_list(&view, ahead[0].0, "b.txt", cx);
    let ahead = asked_of(&view, &one(103), cx);
    assert_eq!(ahead[1].1.as_deref(), Some("b.txt"));
    // What shows is still the commit picked.
    view.read_with(cx, |view, _| {
        assert_eq!(
            (&view.scope, view.files()[0].path.as_str()),
            (&one(104), "a.txt")
        );
    });
    answer_patch(&view, ahead[1].0, cx);

    view.update(cx, |view, cx| view.step_commit(true, false, cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.scope, one(103));
        assert!(view.next.is_none() && view.listing_req.is_none());
        assert_eq!(view.files()[0].path, "b.txt");
        assert!(matches!(
            view.patches.get("b.txt"),
            Some(Patch::Ready { stale: false, .. })
        ));
        assert!(
            matches!(&view.carded, Some(Card::Commit { commit, .. }) if commit.oid == oid(103))
        );
    });
    assert_eq!(asked_of(&view, &one(103), cx).len(), 2, "read once");
    assert_relisted(&view, cx);

    // Stepped to before it is read, it is read as any other, and what was
    // read ahead of it takes nothing down.
    let ahead = asked_of(&view, &one(102), cx);
    assert_eq!(ahead.len(), 1);
    view.update(cx, |view, cx| view.step_commit(true, false, cx));
    let asked = asked_of(&view, &one(102), cx);
    assert_eq!(asked.len(), 2);
    answer_list(&view, ahead[0].0, "c.txt", cx);
    view.read_with(cx, |view, _| assert_eq!(view.scope, one(103)));
    answer_list(&view, asked[1].0, "c.txt", cx);
    view.read_with(cx, |view, _| {
        assert_eq!(
            (&view.scope, view.files()[0].path.as_str()),
            (&one(102), "c.txt")
        );
    });

    // Nor is anything read ahead of a range.
    all_patched(&view, cx);
    view.update(cx, |view, cx| view.step_commit(true, true, cx));
    let list = asked_of(&view, &range(101, 102), cx)[0].0;
    let since = fetches(&view, cx).len();
    answer_list(&view, list, "c.txt", cx);
    all_patched(&view, cx);
    assert!(asked_since(&view, since, cx).is_empty());

    // With whitespace hidden the diffs are others: none read before serve.
    view.update(cx, |view, cx| view.set_whitespace(true, cx));
    view.read_with(cx, |view, _| {
        assert!(view.kept.is_empty() && view.ahead.is_none())
    });
}

/// Nothing is read ahead of what isn't a commit, nor of one that can't be
/// compared, which is asked for again when it is stepped to.
#[gpui::test]
fn only_a_commit_that_can_be_read_is_read_ahead(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(3, 1), cx);
    view.update(cx, |view, cx| {
        view.set_watching(true, cx);
        view.choose(Row::Work, false, cx);
    });
    listed_files(&view, &["a.txt"], cx);
    all_patched(&view, cx);
    assert!(asked_of(&view, &one(102), cx).is_empty());

    view.update(cx, |view, cx| view.choose(Row::Commit(0), false, cx));
    let list = asked_of(&view, &one(102), cx)[0].0;
    answer_list(&view, list, "a.txt", cx);
    all_patched(&view, cx);
    let ahead = asked_of(&view, &one(101), cx)[0].0;
    let changes = Changes {
        unavailable: Some("no such commit".into()),
        ..Changes::default()
    };
    answer(&view, ahead, Ok(FetchBody::Changes { changes }), cx);
    view.update(cx, |view, cx| view.step_commit(true, false, cx));
    assert_eq!(asked_of(&view, &one(101), cx).len(), 2);
}

#[gpui::test]
fn what_was_uncommitted_is_followed_to_its_commit(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(2, 1), cx);
    view.update(cx, |view, cx| view.choose(Row::Work, false, cx));
    listed_files(&view, &["a.txt"], cx);
    patched_a(&view, &["+one", "+two"], cx);

    // The files are read first here: they wait for the history.
    view.update(cx, |view, cx| view.moved_on(cx));
    listed_files(&view, &[], cx);
    view.read_with(cx, |view, _| assert_eq!(view.files().len(), 1));
    told(&view, history(3, 0), cx);
    assert_eq!(picked(&view, cx), one(102));
    view.read_with(cx, |view, _| {
        // Its diff stayed up.
        assert!(matches!(
            view.patches.get("a.txt"),
            Some(Patch::Ready { .. })
        ));
    });

    // Dropped rather than committed, everything shows.
    let (view, cx) = {
        view.update(cx, |view, cx| view.choose(Row::All, false, cx));
        (view, cx)
    };
    listed_files(&view, &["a.txt"], cx);
    reread(&view, history(3, 1), cx);
    listed_files(&view, &["a.txt"], cx);
    view.update(cx, |view, cx| view.choose(Row::Work, false, cx));
    listed_files(&view, &["a.txt"], cx);
    reread(&view, history(3, 0), cx);
    assert_eq!(picked(&view, cx), ChangeScope::Branch {});
}

/// The history can be read just before a commit and the files just after
/// it: nothing is taken down on the word of the files alone.
#[gpui::test]
fn a_history_older_than_the_files_is_read_again(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(2, 1), cx);
    view.update(cx, |view, cx| view.choose(Row::Work, false, cx));
    listed_files(&view, &["a.txt"], cx);
    patched_a(&view, &["+one", "+two"], cx);

    reread(&view, history(2, 1), cx);
    listed_files(&view, &[], cx);
    view.read_with(cx, |view, _| assert_eq!(view.files().len(), 1));
    told(&view, history(3, 0), cx);
    assert_eq!(picked(&view, cx), one(102));
    view.read_with(cx, |view, _| {
        assert!(matches!(
            view.patches.get("a.txt"),
            Some(Patch::Ready { .. })
        ));
    });
}

/// Nor on the word of a history already asked for when they were read.
#[gpui::test]
fn a_history_asked_for_before_the_files_is_not_the_last_word(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(2, 1), cx);
    view.update(cx, |view, cx| view.choose(Row::Work, false, cx));
    listed_files(&view, &["a.txt"], cx);
    patched_a(&view, &["+one", "+two"], cx);

    view.update(cx, |view, cx| view.moved_on(cx));
    state_told(&view, cx);
    listed_files(&view, &[], cx);
    told_asked(&view, history(2, 1), cx);
    view.read_with(cx, |view, _| assert_eq!(view.files().len(), 1));
    told(&view, history(3, 0), cx);
    assert_eq!(picked(&view, cx), one(102));
    view.read_with(cx, |view, _| assert_eq!(view.files().len(), 1));
}

/// The files are believed once a history read after them has been told.
#[gpui::test]
fn files_gone_are_believed_after_the_history_is_read_again(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(2, 1), cx);
    view.update(cx, |view, cx| view.choose(Row::Work, false, cx));
    listed_files(&view, &["a.txt"], cx);
    reread(&view, history(2, 1), cx);
    listed_files(&view, &[], cx);
    told(&view, history(2, 1), cx);
    view.read_with(cx, |view, _| {
        assert!(view.files().is_empty());
        assert!(view.timeline.asked().is_none());
    });
}

/// Files listed since those found gone are not taken down for them.
#[gpui::test]
fn files_back_before_the_history_is_read_stay(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(2, 1), cx);
    view.update(cx, |view, cx| view.choose(Row::Work, false, cx));
    listed_files(&view, &["a.txt"], cx);
    reread(&view, history(2, 1), cx);
    listed_files(&view, &[], cx);
    view.update(cx, |view, cx| view.refresh_files(cx));
    state_told(&view, cx);
    listed_files(&view, &["b.txt"], cx);
    told_asked(&view, history(2, 1), cx);
    view.read_with(cx, |view, _| assert_eq!(view.files()[0].path, "b.txt"));
}

/// Uncommitted lines read before the last edit are not taken for the
/// commit's.
#[gpui::test]
fn a_commit_made_of_what_was_up_has_its_diff_read(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(2, 1), cx);
    view.update(cx, |view, cx| view.choose(Row::Work, false, cx));
    listed_files(&view, &["a.txt"], cx);
    patched_a(&view, &["+one"], cx);
    reread(&view, history(3, 0), cx);
    assert_eq!(picked(&view, cx), one(102));
    listed_files(&view, &["a.txt"], cx);
    // What was read stays up until the commit's own is.
    let rows = |view: &ChangesView| match view.patches.get("a.txt") {
        Some(Patch::Ready { prepared, .. }) => prepared.rows.len(),
        _ => panic!("no diff"),
    };
    let before = view.read_with(cx, |view, _| rows(view));
    patched_a(&view, &["+one", "+two"], cx);
    view.read_with(cx, |view, _| assert_eq!(rows(view), before + 1));
}

/// A file committed since it was listed has no uncommitted lines left: its
/// diff stays up until the list is read again.
#[gpui::test]
fn a_diff_stays_up_when_its_file_was_committed_since(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(2, 1), cx);
    view.update(cx, |view, cx| view.choose(Row::Work, false, cx));
    listed_files(&view, &["a.txt"], cx);
    patched_a(&view, &["+one", "+two"], cx);
    view.update(cx, |view, cx| view.refresh_files(cx));
    state_told(&view, cx);
    listed_files(&view, &["a.txt"], cx);
    cx.run_until_parked();
    let req = view.read_with(cx, |view, _| {
        let want = view.patch_want(0);
        let asked = view.asked.iter().find(|a| Some(&a.what) == want.as_ref());
        asked.expect("its patch asked for again").id
    });
    let patch = FilePatch::Unchanged {};
    answer(&view, req, Ok(FetchBody::ChangedFile { patch }), cx);
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(matches!(
            view.patches.get("a.txt"),
            Some(Patch::Ready { .. })
        ));
        // It is not asked for over and over.
        let want = view.patch_want(0);
        assert!(!view.asked.iter().any(|a| Some(&a.what) == want.as_ref()));
    });
}

#[gpui::test]
fn a_rewritten_commit_is_followed_and_a_dropped_one_left(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(3, 0), cx);
    view.update(cx, |view, cx| view.choose(Row::Commit(1), false, cx));
    listed_files(&view, &["a.txt"], cx);
    let mut rebased = history(3, 0);
    for commit in &mut rebased.commits {
        commit.oid = commit.oid.replacen("00", "ff", 1);
    }
    let now = rebased.commits[1].oid.clone();
    reread(&view, rebased.clone(), cx);
    let there = ChangeScope::Commits {
        first: now.clone(),
        last: now,
    };
    assert_eq!(picked(&view, cx), there);
    listed_files(&view, &["a.txt"], cx);
    rebased.commits.remove(1);
    reread(&view, rebased, cx);
    assert_eq!(picked(&view, cx), ChangeScope::Branch {});
}

#[gpui::test]
fn commits_group_by_turn_and_the_bases_open(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(3, 0), cx);
    let rows = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.shown().unwrap().rows())
    };
    let (c, new, earlier) = (Row::Commit, Row::New, Row::Earlier);
    let flat = [Row::All, Row::Last, Row::Work, c(0), c(1), c(2), Row::Base];
    assert_eq!(rows(&view, cx), flat);
    view.update(cx, |view, cx| view.toggle_base(cx));
    let open = [new(0), new(1), Row::Before, earlier(0), earlier(1)];
    assert_eq!(rows(&view, cx)[flat.len()..], open);
    view.update(cx, |view, cx| {
        view.toggle_base(cx);
        view.toggle_by_turn(cx);
    });
    let grouped = [
        Row::All,
        Row::Last,
        Row::Work,
        Row::Turn(None, 0),
        c(0),
        Row::Turn(Some(0), 1),
        c(1),
        c(2),
        Row::Base,
    ];
    assert_eq!(rows(&view, cx), grouped);
    // A turn chosen stays chosen as its commits when they are listed flat.
    view.update(cx, |view, cx| view.choose(Row::Turn(Some(0), 1), false, cx));
    listed_files(&view, &["a.txt"], cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.shown().unwrap().chosen(), Chosen::Turn(0));
        assert!(matches!(&view.carded, Some(Card::Turn(t)) if t.title == "turn 0"));
    });
    view.update(cx, |view, cx| view.toggle_by_turn(cx));
    assert_eq!(picked(&view, cx), range(100, 101));
    // Commits of the base show alone.
    view.update(cx, |view, cx| view.choose(new(1), false, cx));
    assert_eq!(picked(&view, cx), one(50));
}

#[gpui::test]
fn a_stopped_rebase_shows_first_with_its_conflicts(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt", "b.txt"], cx);
    let mut stopped = history(1, 1);
    stopped.rebase = Some(StoppedRebase {
        onto: Some(oid(51)),
        before: Some(oid(102)),
        commit: Some(commit(101, None)),
        applied: false,
        done: 1,
        left: 1,
        todo: vec![commit(102, None)],
        conflicts: vec![ConflictedFile {
            resolved: false,
            path: "b.txt".into(),
            markers: true,
        }],
        conflicts_total: 1,
    });
    told(&view, stopped.clone(), cx);
    assert_eq!(picked(&view, cx), ChangeScope::Stopped {});
    listed_files(&view, &["a.txt", "b.txt"], cx);
    view.read_with(cx, |view, _| {
        let rows = view.shown().unwrap().rows();
        assert_eq!(
            rows,
            [
                Row::All,
                Row::Todo(0),
                Row::Stopped,
                Row::Commit(0),
                Row::Base
            ]
        );
        assert_eq!(view.shown().unwrap().chosen(), Chosen::Other(Row::Stopped));
        // What is in conflict comes first.
        assert_eq!(view.listed_order(), [1, 0]);
    });
    assert!(cx.debug_bounds("changes-rebase-stopped").is_some());
    // It goes on, and everything shows.
    reread(&view, history(3, 0), cx);
    assert_eq!(picked(&view, cx), ChangeScope::Branch {});

    // One that stops while the last turn shows takes its place too.
    view.update(cx, |view, cx| view.choose(Row::Last, false, cx));
    assert!(matches!(picked(&view, cx), ChangeScope::Turn { .. }));
    reread(&view, stopped, cx);
    assert_eq!(picked(&view, cx), ChangeScope::Stopped {});
}

#[gpui::test]
fn a_link_shows_a_commit_that_is_there_and_gives_back_others(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt"], cx);
    let gone = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = gone.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ChangesEvent, _| {
            if let ChangesEvent::NoCommit(hash) = event {
                seen.borrow_mut().push(hash.clone());
            }
        })
        .detach()
    });
    // Asked for before the commits are read, it waits for them.
    view.update(cx, |view, cx| view.show_commits(one(101), oid(101), cx));
    assert_eq!(picked(&view, cx), ChangeScope::Branch {});
    told(&view, history(3, 0), cx);
    assert_eq!(picked(&view, cx), one(101));
    view.update(cx, |view, cx| view.show_commits(one(7), oid(7), cx));
    assert_eq!(picked(&view, cx), one(101));
    assert_eq!(*gone.borrow(), [oid(7)]);

    // One made since the commits were read waits while they are read again.
    view.update(cx, |view, cx| view.moved_on(cx));
    view.update(cx, |view, cx| view.show_commits(one(103), oid(103), cx));
    assert_eq!(picked(&view, cx), one(101));
    told(&view, history(4, 0), cx);
    assert_eq!(picked(&view, cx), one(103));
    // One that isn't there then either is given back.
    view.update(cx, |view, cx| view.moved_on(cx));
    view.update(cx, |view, cx| view.show_commits(one(8), oid(8), cx));
    assert_eq!(*gone.borrow(), [oid(7)]);
    told(&view, history(4, 0), cx);
    assert_eq!(picked(&view, cx), one(103));
    assert_eq!(*gone.borrow(), [oid(7), oid(8)]);
    // What is picked meanwhile stays.
    view.update(cx, |view, cx| view.moved_on(cx));
    view.update(cx, |view, cx| view.show_commits(one(104), oid(104), cx));
    view.update(cx, |view, cx| view.show_scope(one(100), cx));
    told(&view, history(5, 0), cx);
    assert_eq!(picked(&view, cx), one(100));
}

/// A commit a chat names shows at once, before the commits are read and
/// whether or not they turn out to list it.
#[gpui::test]
fn a_commit_outside_the_branch_shows_with_its_message(cx: &mut TestAppContext) {
    let (view, cx) = tree_panel(&["a.txt"], cx);
    let card = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| match view.about_card() {
            Some(Card::Commit { commit, facts, .. }) => (commit.oid, facts),
            other => panic!("{other:?}"),
        })
    };
    view.update(cx, |view, cx| view.show_commit(commit(7, None), cx));
    assert_eq!(picked(&view, cx), one(7));
    listed_files(&view, &["b.txt"], cx);
    assert_eq!(card(&view, cx), (oid(7), Vec::new()));

    told(&view, history(3, 0), cx);
    assert_eq!(picked(&view, cx), one(7));
    let unlisted = vec!["Not in the commit list".to_owned()];
    assert_eq!(card(&view, cx), (oid(7), unlisted));
    view.read_with(cx, |view, _| {
        assert_eq!(view.shown().unwrap().chosen(), Chosen::Elsewhere);
        assert_eq!(view.scope_place(), "commit 7");
    });
    // It stays while the branch goes on.
    reread(&view, history(4, 0), cx);
    assert_eq!(picked(&view, cx), one(7));

    // One the branch has is chosen in its list.
    view.update(cx, |view, cx| view.show_commit(commit(101, None), cx));
    listed_files(&view, &["a.txt"], cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.shown().unwrap().chosen(), Chosen::Span(3, 3));
    });
    assert_eq!(card(&view, cx).0, oid(101));
    view.update(cx, |view, cx| view.step_commit(false, false, cx));
    assert_eq!(picked(&view, cx), one(102));
}

/// The commits chosen by the pointer: one, and a range by a shift-click.
#[gpui::test]
fn the_list_opens_and_its_rows_are_clicked(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(3, 0), cx);
    assert!(cx.debug_bounds("changes-history").is_none());
    cx.simulate_keystrokes("h");
    cx.run_until_parked();
    let list = cx.debug_bounds("changes-history").expect("the list");
    let rem = cx.update(|window, _| window.rem_size());
    let at = |n: usize| {
        let down = style::r(34. + 26. * (n as f32 + 0.5)).to_pixels(rem);
        gpui::point(list.left() + px(120.), list.top() + down)
    };
    cx.simulate_click(at(2), gpui::Modifiers::none());
    assert_eq!(picked(&view, cx), one(102));
    cx.simulate_click(at(3), gpui::Modifiers::shift());
    assert_eq!(picked(&view, cx), range(101, 102));
    // The first row chooses everything, and chosen it closes the list.
    let first = gpui::point(list.left() + px(120.), list.top() + px(10.));
    cx.simulate_click(first, gpui::Modifiers::none());
    assert_eq!(picked(&view, cx), ChangeScope::Branch {});
    cx.run_until_parked();
    cx.simulate_click(first, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("changes-history").is_none());
    let prefs = cx.update(|_, cx| *cx.global::<ChangesPrefs>());
    assert_eq!((prefs.open_beside, prefs.open_wide), (Some(false), None));
}

/// What is read stays on screen as files come into the list over it.
#[gpui::test]
fn a_longer_list_of_files_leaves_the_diff_where_it_is(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(3, 0), cx);
    cx.run_until_parked();
    let auto = tree_height(cx);
    view.update(cx, |view, cx| view.set_all_files(true, cx));
    let long: Vec<String> = (0..80).map(|i| format!("+line {i}")).collect();
    let long: Vec<&str> = long.iter().map(String::as_str).collect();
    patched_a(&view, &long, cx);
    view.update(cx, |view, cx| {
        view.jump(ListOffset {
            item_ix: 20,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| view.refresh(cx));
    listed_files(&view, &["a.txt", "b.txt", "c.txt", "d.txt"], cx);
    cx.run_until_parked();
    assert_eq!(tree_height(cx), auto);
    // At the top nothing is read: the list takes the room it needs.
    view.update(cx, |view, cx| {
        view.jump(ListOffset::default());
        view.refresh(cx);
    });
    listed_files(&view, &["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"], cx);
    cx.run_until_parked();
    assert!(tree_height(cx) > auto);
    // Another commit's files take theirs, however far down the last were.
    view.update(cx, |view, cx| {
        view.jump(ListOffset {
            item_ix: 20,
            offset_in_item: px(0.),
        });
        view.choose(Row::Commit(0), false, cx);
    });
    listed_files(&view, &["a.txt", "b.txt"], cx);
    cx.run_until_parked();
    assert_eq!(tree_height(cx), auto);
}

/// A saved comment goes with its lines, and one on a commit stays on that
/// commit, through a rewrite too.
#[gpui::test]
fn saved_comments_follow_their_lines_and_their_commit(cx: &mut TestAppContext) {
    let (view, cx) = panel(history(3, 0), cx);
    patched_a(&view, &[" top", "+mine", "+}"], cx);
    write(&view, 1, "saved", cx);
    cx.simulate_keystrokes("enter");
    let range_of = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            let comment = &view.pending()[0];
            (comment.anchor.range.clone(), view.comment_away(comment))
        })
    };
    assert_eq!(range_of(&view, cx), ("2".into(), None));
    view.update(cx, |view, cx| view.refresh(cx));
    listed_files(&view, &["a.txt", "b.txt"], cx);
    patched_a(&view, &[" top", "+new", "+newer", "+mine", "+}"], cx);
    assert_eq!(range_of(&view, cx), ("4".into(), None));
    // Its line changed: what has its number now isn't it.
    view.update(cx, |view, cx| view.refresh(cx));
    listed_files(&view, &["a.txt", "b.txt"], cx);
    patched_a(&view, &[" top", "+new", "+newer", "+yours", "+}"], cx);
    assert_eq!(range_of(&view, cx).1, Some("outdated"));
    let id = view.read_with(cx, |view, _| view.pending()[0].id);
    view.update(cx, |view, cx| view.remove_comment(id, cx));

    view.update(cx, |view, cx| view.choose(Row::Commit(1), false, cx));
    listed_files(&view, &["a.txt"], cx);
    patched_a(&view, &[" top", "+mine"], cx);
    write(&view, 1, "on the commit", cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(range_of(&view, cx), ("2".into(), None));
    // The same line of the branch isn't the commit's.
    view.update(cx, |view, cx| view.choose(Row::All, false, cx));
    listed_files(&view, &["a.txt"], cx);
    patched_a(&view, &[" top", "+mine"], cx);
    assert_eq!(range_of(&view, cx).1, Some("not in this view"));
    let mut rebased = history(3, 0);
    rebased.commits[1].oid = oid(777);
    reread(&view, rebased, cx);
    view.read_with(cx, |view, _| {
        let comment = &view.pending()[0];
        assert_eq!(comment.home, Some(one(777)));
        assert_eq!(comment.scope, "the changes of commit 0000000");
    });
    view.update(cx, |view, cx| view.go_to_comment(view.pending()[0].id, cx));
    assert_eq!(picked(&view, cx), one(777));
}
