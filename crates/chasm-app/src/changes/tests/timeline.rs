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
