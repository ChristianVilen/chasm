//! What the panel does to a branch: what each write names, when it can't be
//! done, and what is said of it.

use std::cell::RefCell;
use std::rc::Rc;

use chasm_protocol::{
    Action, ConflictedFile, Created, Discard, GitAct, GitDone, GitRefused, GitState, HistoryRemote,
    Rejection, Returned, SeenFile, SeenRebase, SetAside, StoppedRebase, WorktreeHistory,
};

use super::timeline::{history, oid, panel, told};
use super::*;
use crate::changes::acting::bar::Toward;
use crate::changes::timeline::Row;

fn action(n: usize) -> ActionId {
    format!("{n:026}").parse().unwrap()
}

fn seen(path: &str) -> SeenFile {
    SeenFile {
        path: path.into(),
        version: format!("{path}@1"),
    }
}

fn state(paths: &[&str]) -> GitState {
    GitState {
        head: Some(oid(101)),
        branch: Some("topic".into()),
        version: "v1".into(),
        files: paths.iter().map(|p| seen(p)).collect(),
        ..GitState::default()
    }
}

/// Answers the read of the state asked for with `state`.
fn known(view: &Entity<ChangesView>, state: &GitState, cx: &mut VisualTestContext) {
    let mut any = false;
    while let Some(req) = view.read_with(cx, |view, _| view.acting.asked()) {
        any = true;
        let state = Box::new(state.clone());
        answer(
            view,
            req,
            Ok(FetchBody::GitState { state, moved: None }),
            cx,
        );
    }
    assert!(any, "the state asked for");
}

fn file(path: &str, status: char, old_path: Option<&str>) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        old_path: old_path.map(str::to_owned),
        status,
        lines: Some((1, 1)),
        whitespace_only: false,
    }
}

fn hunk(start: u32) -> chasm_model::Hunk {
    chasm_model::Hunk {
        old_start: start,
        new_start: start,
        lines: vec![" same".into(), "-old".into(), "+new".into()],
    }
}

/// Reads everything again, as `state`, `history` and `files` have it.
fn reread(
    view: &Entity<ChangesView>,
    state: &GitState,
    history: WorktreeHistory,
    files: Vec<ChangedFile>,
    cx: &mut VisualTestContext,
) {
    view.update(cx, |view, cx| view.refresh(cx));
    settle(view, state, history, files, cx);
}

/// Answers what is asked for until nothing is.
fn settle(
    view: &Entity<ChangesView>,
    state: &GitState,
    history: WorktreeHistory,
    files: Vec<ChangedFile>,
    cx: &mut VisualTestContext,
) {
    for _ in 0..10 {
        let (asked, commits, list) = view.read_with(cx, |view, _| {
            let list = view.listing_req.as_ref().map(|(id, _)| *id);
            (view.acting.asked(), view.timeline.asked(), list)
        });
        if let Some(req) = asked {
            let state = Box::new(state.clone());
            answer(
                view,
                req,
                Ok(FetchBody::GitState { state, moved: None }),
                cx,
            );
        } else if commits.is_some() {
            told(view, history.clone(), cx);
        } else if let Some(req) = list {
            let changes = Changes {
                files: files.clone(),
                live: true,
                ..Changes::default()
            };
            answer(view, req, Ok(FetchBody::Changes { changes }), cx);
        } else {
            return;
        }
    }
    panic!("it never stops asking");
}

type Heard = Rc<RefCell<Vec<ChangesEvent>>>;

/// A panel on the uncommitted changes of a branch of two commits: a.txt
/// with two hunks, and b.txt that was c.txt.
fn uncommitted(cx: &mut TestAppContext) -> (Entity<ChangesView>, Heard, &mut VisualTestContext) {
    let (view, cx) = panel(history(2, 2), cx);
    view.update(cx, |view, cx| {
        view.set_all_files(true, cx);
        view.choose(Row::Work, false, cx);
    });
    let state = state(&["a.txt", "b.txt", "c.txt"]);
    known(&view, &state, cx);
    let files = vec![file("a.txt", 'M', None), file("b.txt", 'R', Some("c.txt"))];
    let changes = Changes {
        files,
        live: true,
        ..Changes::default()
    };
    let req = view.read_with(cx, |view, _| view.listing_req.as_ref().unwrap().0);
    answer(&view, req, Ok(FetchBody::Changes { changes }), cx);
    hunks(&view, "a.txt", &["fn one()", ""], cx);
    let heard = Heard::default();
    cx.update(|_, cx| {
        let heard = heard.clone();
        cx.subscribe(&view, move |_, event: &ChangesEvent, _| {
            heard.borrow_mut().push(match event {
                ChangesEvent::Said { text, undo } => ChangesEvent::Said {
                    text: text.clone(),
                    undo: undo.clone(),
                },
                ChangesEvent::Failed(why) => ChangesEvent::Failed(why.clone()),
                ChangesEvent::Rebase(w, seen) => ChangesEvent::Rebase(w.clone(), seen.clone()),
                ChangesEvent::Merge(w) => ChangesEvent::Merge(w.clone()),
                _ => return,
            })
        })
        .detach();
    });
    (view, heard, cx)
}

/// Answers the patch asked for of `path` with a hunk in each of `within`.
fn hunks(view: &Entity<ChangesView>, path: &str, within: &[&str], cx: &mut VisualTestContext) {
    cx.run_until_parked();
    // The others asked for keep it waiting its turn.
    for _ in 0..4 {
        let other = view.read_with(cx, |view, _| {
            let index = view.files().iter().position(|f| f.path == path)?;
            let want = view.patch_want(index);
            let mut asked = view.asked.iter();
            asked.find(|a| Some(&a.what) != want.as_ref()).map(|a| a.id)
        });
        if let Some(req) = other {
            let patch = FilePatch::Unchanged {};
            answer(view, req, Ok(FetchBody::ChangedFile { patch }), cx);
        }
    }
    let req = view.read_with(cx, |view, _| {
        let index = view.files().iter().position(|f| f.path == path)?;
        let want = view.patch_want(index);
        (view.asked.iter())
            .find(|a| Some(&a.what) == want.as_ref())
            .map(|a| a.id)
    });
    let patch = FilePatch::Hunks {
        hunks: (0..within.len()).map(|k| hunk(10 * k as u32 + 1)).collect(),
        within: within.iter().map(|w| (*w).to_owned()).collect(),
        truncated: false,
        ends: None,
    };
    let body = Ok(FetchBody::ChangedFile { patch });
    answer(view, req.expect("the patch asked for"), body, cx);
}

fn acts(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<(ActionId, GitAct)> {
    view.read_with(cx, |view, cx| {
        (view.hub.read(cx).acted().iter())
            .filter_map(|(id, action)| match action {
                Action::Git { act, .. } => Some((*id, act.clone())),
                _ => None,
            })
            .collect()
    })
}

fn last_act(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> (ActionId, GitAct) {
    acts(view, cx).pop().expect("a write sent")
}

fn ack(view: &Entity<ChangesView>, result: ActResult, cx: &mut VisualTestContext) {
    let (action_id, _) = last_act(view, cx);
    let hub = view.read_with(cx, |view, _| view.hub.clone());
    hub.update(cx, |hub, cx| {
        hub.apply_events(vec![chasm_client::Event::Ack { action_id, result }], cx)
    });
    cx.run_until_parked();
}

fn done(done: GitDone) -> ActResult {
    ActResult::Done {
        created: Some(Created::Git(done)),
        draft_rev: None,
    }
}

fn refused(why: GitRefused) -> ActResult {
    ActResult::Rejected {
        reason: Rejection::Git(why),
    }
}

/// What was said last, and its undo.
fn said(heard: &Heard) -> (String, Option<GitUndo>) {
    match heard.borrow().last() {
        Some(ChangesEvent::Said { text, undo }) => (text.clone(), undo.clone()),
        Some(ChangesEvent::Failed(why)) => (format!("failed: {why}"), None),
        _ => panic!("nothing was said"),
    }
}

#[gpui::test]
fn a_file_is_discarded_as_it_was_seen_and_undone(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    view.update(cx, |view, cx| view.discard_file(&worktree(), "b.txt", cx));
    // Both its paths, and nothing else goes on meanwhile.
    let (id, act) = last_act(&view, cx);
    let GitAct::Discard { head, branch, what } = act else {
        panic!("not a discard");
    };
    assert_eq!((head, branch), (Some(oid(101)), Some("topic".into())));
    let files = vec![seen("b.txt"), seen("c.txt")];
    assert_eq!(what, Discard::Files { files });
    view.update(cx, |view, cx| view.discard_file(&worktree(), "a.txt", cx));
    assert_eq!(acts(&view, cx).len(), 1);

    ack(&view, done(GitDone::Discarded { files: 2 }), cx);
    let (text, undo) = said(&heard);
    let undo = undo.expect("an undo");
    assert_eq!(text, "Discarded b.txt");
    assert_eq!((undo.id, undo.rebase), (id, false));
    // It is all read again.
    assert!(view.read_with(cx, |view, _| view.reading_files()));

    view.update(cx, |view, cx| view.undo(undo, cx));
    assert_eq!(last_act(&view, cx).1, GitAct::UndoDiscard { discard: id });
    let back = GitDone::PutBack {
        files: 2,
        conflicts: Vec::new(),
    };
    ack(&view, done(back), cx);
    assert_eq!(said(&heard), ("Undone: discarded b.txt".into(), None));
}

/// The files of commits are asked for with no state before them; those a
/// write may name never are.
#[gpui::test]
fn only_the_files_of_commits_are_read_without_the_state(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    let files = |view: &Entity<ChangesView>, path: &str, cx: &mut VisualTestContext| {
        let req = view.read_with(cx, |view, _| view.listing_req.as_ref().unwrap().0);
        let changes = Changes {
            files: vec![file(path, 'M', None)],
            live: true,
            ..Changes::default()
        };
        answer(view, req, Ok(FetchBody::Changes { changes }), cx);
    };
    let a = vec![file("a.txt", 'M', None)];
    reread(&view, &state(&["a.txt"]), history(2, 1), a, cx);
    let since = fetches(&view, cx).len();
    view.update(cx, |view, cx| view.choose(Row::Commit(0), false, cx));
    assert_eq!(asked_since(&view, since, cx), ["files"]);
    files(&view, "b.txt", cx);

    // A write from there names the state read before the commits listed.
    view.update(cx, |view, cx| view.rebase(cx));
    match heard.borrow().last() {
        Some(ChangesEvent::Rebase(_, seen)) => assert_eq!(seen.version, "v1"),
        _ => panic!("no rebase asked for"),
    }

    let since = fetches(&view, cx).len();
    view.update(cx, |view, cx| view.choose(Row::Work, false, cx));
    assert_eq!(asked_since(&view, since, cx), ["state"]);
    // A commit picked before it is told has its files read once.
    view.update(cx, |view, cx| view.choose(Row::Commit(1), false, cx));
    assert_eq!(asked_since(&view, since, cx), ["state", "files"]);

    // The branch moves: the state on its way is from before it did.
    view.update(cx, |view, cx| view.moved_on(cx));
    let req = view.read_with(cx, |view, _| view.acting.asked()).unwrap();
    let old = Box::new(state(&["a.txt"]));
    answer(
        &view,
        req,
        Ok(FetchBody::GitState {
            state: old,
            moved: None,
        }),
        cx,
    );
    assert_eq!(asked_since(&view, since, cx), ["state", "files", "state"]);
    let mut later = state(&["a.txt"]);
    later.version = "v2".into();
    known(&view, &later, cx);
    let asked = asked_since(&view, since, cx);
    assert_eq!(asked, ["state", "files", "state", "history"]);
    files(&view, "a.txt", cx);
    told(&view, history(2, 1), cx);
    assert_eq!(asked_since(&view, since, cx), asked);
    view.update(cx, |view, cx| view.rebase(cx));
    match heard.borrow().last() {
        Some(ChangesEvent::Rebase(_, seen)) => assert_eq!(seen.version, "v2"),
        _ => panic!("no rebase asked for"),
    }
}

#[gpui::test]
fn a_hunk_is_discarded_from_the_patch_it_was_read_in(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    let bars = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            let bars = view.items.iter().filter(|i| matches!(i, Item::Hunk(0, _)));
            let gaps = view.items.iter().filter(|i| match i {
                Item::Row(0, row) => {
                    let Some(Patch::Ready { prepared, .. }) = view.patches.get("a.txt") else {
                        return false;
                    };
                    review::line(prepared, *row).is_none()
                }
                _ => false,
            });
            (bars.count(), gaps.count())
        })
    };
    assert_eq!(bars(&view, cx), (2, 0));

    // The files moved on since the patch was read: so did a.txt.
    let mut later = state(&["a.txt", "b.txt", "c.txt"]);
    later.files[0].version = "a.txt@2".into();
    let files = || vec![file("a.txt", 'M', None), file("b.txt", 'R', Some("c.txt"))];
    reread(&view, &later, history(2, 2), files(), cx);
    view.update(cx, |view, cx| view.discard_hunk(0, 1, cx));
    let (_, act) = last_act(&view, cx);
    let GitAct::Discard { what, .. } = act else {
        panic!("not a discard");
    };
    // It names the file as the hunk showed it, which chasmd refuses.
    assert_eq!(
        what,
        Discard::Hunk {
            file: seen("a.txt"),
            old_path: None,
            hunk: hunk(11),
        }
    );
    let what = vec!["a.txt".to_owned()];
    ack(&view, refused(GitRefused::Changed { what }), cx);
    assert_eq!(
        said(&heard).0,
        "failed: Nothing was discarded: changed meanwhile: a.txt."
    );
    assert!(view.read_with(cx, |view, _| view.reading_files()));
    assert_eq!(acts(&view, cx).len(), 1, "it isn't sent again by itself");

    // Whitespace hidden, the hunks aren't the file's.
    view.update(cx, |view, cx| view.set_whitespace(true, cx));
    cx.run_until_parked();
    known(&view, &later, cx);
    let req = view.read_with(cx, |view, _| view.listing_req.as_ref().unwrap().0);
    let changes = Changes {
        files: files(),
        live: true,
        ..Changes::default()
    };
    answer(&view, req, Ok(FetchBody::Changes { changes }), cx);
    hunks(&view, "a.txt", &["fn one()", ""], cx);
    assert_eq!(bars(&view, cx), (0, 1));
    view.update(cx, |view, cx| view.discard_hunk(0, 0, cx));
    assert_eq!(acts(&view, cx).len(), 1);
    // The whole file still can be.
    assert!(view.read_with(cx, |view, _| view.discard_blocked(0).is_none()));
}

#[gpui::test]
fn only_uncommitted_changes_of_an_idle_worktree_are_discarded(cx: &mut TestAppContext) {
    let (view, _, cx) = uncommitted(cx);
    let why = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.discard_blocked(0).map(|b| b.tip))
    };
    assert_eq!(why(&view, cx), None);
    let mut working = recipient(true);
    working.harness = Some(chasm_model::Harness::Claude);
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(working), cx)
    });
    assert_eq!(
        why(&view, cx).as_deref(),
        Some("Claude is working. Try again when the turn ends")
    );
    view.update(cx, |view, cx| {
        view.discard_file(&worktree(), "a.txt", cx);
        view.discard_hunk(0, 0, cx);
        view.discard_all(&worktree(), cx);
    });
    assert!(acts(&view, cx).is_empty());

    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
        view.choose(Row::All, false, cx);
    });
    listed_files(&view, &["a.txt"], cx);
    view.update(cx, |view, cx| {
        assert!(view.file_discards(0).is_none());
        view.discard_file(&worktree(), "a.txt", cx);
        view.discard_file(&other_worktree(), "a.txt", cx);
    });
    assert!(acts(&view, cx).is_empty());
}

#[gpui::test]
fn everything_uncommitted_goes_by_the_version_seen(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    view.update(cx, |view, cx| view.discard_all(&worktree(), cx));
    let GitAct::Discard { what, .. } = last_act(&view, cx).1 else {
        panic!("not a discard");
    };
    let version = "v1".to_owned();
    assert_eq!(what, Discard::All { version });
    ack(&view, done(GitDone::Discarded { files: 2 }), cx);
    assert_eq!(said(&heard).0, "Discarded 2 files");
}

#[gpui::test]
fn the_undo_key_takes_what_was_done_here_last(cx: &mut TestAppContext) {
    let (view, _, cx) = uncommitted(cx);
    let press = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, cx| view.undo_key(window, cx))
    };
    // What an earlier run of the app did is in the menu alone.
    let mut now = state(&["a.txt"]);
    now.discard = Some(action(5));
    reread(
        &view,
        &now,
        history(2, 1),
        vec![file("a.txt", 'M', None)],
        cx,
    );
    assert!(!press(&view, cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.undoable().unwrap().said, "The last discard");
    });

    // A rebase after it is undone first.
    now.rebase = Some(action(6));
    view.update(cx, |view, cx| {
        view.rebased(
            action(6),
            Some("Rebased 2 commits onto main".into()),
            None,
            cx,
        )
    });
    known(&view, &now, cx);
    assert!(press(&view, cx));
    let rebase = action(6);
    assert_eq!(last_act(&view, cx).1, GitAct::UndoRebase { rebase });
}

#[gpui::test]
fn an_undo_that_left_changes_aside_says_what_it_did(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    let undo = |set_aside, cx: &mut VisualTestContext| {
        let now = GitState {
            rebase: Some(action(6)),
            ..state(&["a.txt"])
        };
        reread(&view, &now, history(2, 0), Vec::new(), cx);
        view.update(cx, |view, cx| {
            view.rebased(action(6), Some("Rebased".into()), None, cx)
        });
        known(&view, &now, cx);
        assert!(view.update_in(cx, |view, window, cx| view.undo_key(window, cx)));
        let branch = "topic".to_owned();
        ack(&view, done(GitDone::RebaseUndone { branch, set_aside }), cx);
        said(&heard).0
    };
    let kept = Returned::Kept {
        conflicts: Vec::new(),
        message: Some("the index is locked".into()),
    };
    let text = undo(Some(Box::new(kept)), cx);
    assert!(text.contains("The branch is back"), "{text}");
    assert!(text.contains("“Put them back” finishes it"), "{text}");
    assert!(!text.contains("Nothing was undone"), "{text}");
    assert_eq!(undo(None, cx), "Undone: rebased");
}

#[gpui::test]
fn the_base_row_offers_what_comes_next(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    let toward = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.toward_base().map(|(t, why)| (t, why.map(|w| w.short)))
        })
    };
    assert_eq!(toward(&view, cx), Some((Toward::Rebase, None)));
    view.update(cx, |view, cx| view.rebase(cx));
    let named = match heard.borrow().last() {
        Some(ChangesEvent::Rebase(w, seen)) => (w.clone(), seen.clone()),
        _ => panic!("no rebase asked for"),
    };
    let (version, onto) = ("v1".to_owned(), oid(51));
    assert_eq!(named, (worktree(), SeenRebase { version, onto }));

    let up_to_date = |dirty| {
        let mut history = history(2, dirty);
        let base = history.base.as_mut().unwrap();
        (base.new, base.new_total) = (Vec::new(), 0);
        history
    };
    let a = || vec![file("a.txt", 'M', None)];
    let clean = state(&[]);
    reread(&view, &state(&["a.txt"]), up_to_date(1), a(), cx);
    assert_eq!(
        toward(&view, cx),
        Some((Toward::Merge, Some("uncommitted changes".into())))
    );
    reread(&view, &clean, up_to_date(0), Vec::new(), cx);
    assert_eq!(toward(&view, cx), Some((Toward::Merge, None)));

    // The shell says what else goes on.
    let standing = Standing {
        busy: Some("running the checks".into()),
        ..Standing::default()
    };
    view.update(cx, |view, cx| view.set_standing(standing, cx));
    assert_eq!(
        toward(&view, cx),
        Some((Toward::Merge, Some("running the checks".into())))
    );
}

#[gpui::test]
fn a_push_names_the_commit_it_replaces(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    let offer = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.push_offer())
    };
    assert_eq!(offer(&view, cx), None);
    let remote = |ahead, behind, rewritten| {
        let mut history = history(2, 0);
        history.remote = Some(HistoryRemote {
            remote: "origin".into(),
            branch: "topic".into(),
            commit: oid(7),
            ahead,
            behind,
            rewritten,
        });
        history
    };
    let clean = state(&[]);
    reread(&view, &clean, remote(0, 0, false), Vec::new(), cx);
    assert_eq!(offer(&view, cx), None);
    // Commits someone else pushed aren't replaced.
    reread(&view, &clean, remote(1, 1, false), Vec::new(), cx);
    let behind = offer(&view, cx).unwrap();
    assert!(!behind.replace && behind.blocked.is_some());
    view.update(cx, |view, cx| view.push_branch(cx));
    assert!(acts(&view, cx).is_empty());

    reread(&view, &clean, remote(2, 1, true), Vec::new(), cx);
    // An agent at work doesn't keep it.
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(true)), cx);
        view.push_branch(cx)
    });
    let GitAct::Push {
        branch,
        head,
        to,
        replace,
    } = last_act(&view, cx).1
    else {
        panic!("not a push");
    };
    assert_eq!((branch.as_str(), head), ("topic", oid(101)));
    assert_eq!((to.commit, replace), (Some(oid(7)), true));
    let pushed = GitDone::Pushed {
        remote: "origin".into(),
        branch: "topic".into(),
        upstream: false,
    };
    ack(&view, done(pushed), cx);
    assert_eq!(said(&heard).0, "Replaced the pushed commits");

    // A branch no remote has goes to the one it is pushed to first.
    let mut first = state(&[]);
    first.first_remote = Some("origin".into());
    known(&view, &first, cx);
    reread(&view, &first, history(2, 0), Vec::new(), cx);
    let offer = offer(&view, cx).unwrap();
    assert_eq!((offer.commits, offer.replace), (2, false));
    assert_eq!(offer.to.commit, None);
}

#[gpui::test]
fn changes_set_aside_show_until_they_are_back(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    let mut aside = state(&[]);
    aside.rebase = Some(action(3));
    aside.set_aside = vec![SetAside {
        rebase: action(3),
        branch: "topic".into(),
        files: vec!["a.txt".into()],
    }];
    reread(&view, &aside, history(2, 0), Vec::new(), cx);
    assert!(cx.debug_bounds("changes-aside").is_some());
    // Whether they conflict isn't known: it is tried, and nothing written.
    view.update(cx, |view, cx| view.put_back(action(3), false, cx));
    let files = vec!["a.txt".to_owned()];
    ack(&view, refused(GitRefused::Conflicts { files }), cx);
    assert!(heard.borrow().is_empty(), "the strip says it");
    settle(&view, &aside, history(2, 0), Vec::new(), cx);
    assert!(cx.debug_bounds("changes-aside").is_some());

    view.update(cx, |view, cx| view.put_back(action(3), true, cx));
    let conflicts = vec!["a.txt".to_owned()];
    ack(
        &view,
        done(GitDone::PutBack {
            files: 1,
            conflicts,
        }),
        cx,
    );
    assert_eq!(said(&heard).0, "Put the changes back, in conflict in a.txt");
    let a = vec![file("a.txt", 'M', None)];
    settle(&view, &state(&["a.txt"]), history(2, 1), a, cx);
    assert!(cx.debug_bounds("changes-aside").is_none());
}

fn stopped(resolved: bool) -> WorktreeHistory {
    let mut history = history(2, 1);
    history.rebase = Some(StoppedRebase {
        commit: Some(history.commits[0].clone()),
        done: 1,
        conflicts: vec![ConflictedFile {
            path: "a.txt".into(),
            markers: !resolved,
            resolved,
        }],
        conflicts_total: 1,
        ..StoppedRebase::default()
    });
    history
}

#[gpui::test]
fn a_rebase_carried_on_says_so_with_its_undo(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    let mut now = state(&["a.txt"]);
    now.branch = None;
    let a = || vec![file("a.txt", 'M', None)];
    reread(&view, &now, stopped(false), a(), cx);
    assert!(cx.debug_bounds("changes-rebase-stopped").is_some());
    view.read_with(cx, |view, _| {
        // Nothing else is done to it meanwhile.
        assert!(view.toward_base().is_none() && view.push_offer().is_none());
        assert!(!view.discards() && view.all_discards().is_none());
    });

    view.update(cx, |view, cx| view.continue_rebase(cx));
    let version = "v1".to_owned();
    assert_eq!(last_act(&view, cx).1, GitAct::ContinueRebase { version });
    let rebased = Created::Rebased {
        branch: "topic".into(),
        onto: "main".into(),
        moved: true,
        commits: Some(2),
        set_aside: Some(Box::new(Returned::Back { files: 1 })),
    };
    let result = ActResult::Done {
        created: Some(rebased),
        draft_rev: None,
    };
    ack(&view, result, cx);
    assert!(heard.borrow().is_empty(), "its undo isn't known yet");
    let mut after = state(&["a.txt"]);
    after.rebase = Some(action(9));
    known(&view, &after, cx);
    let (text, undo) = said(&heard);
    assert_eq!(text, "Rebased 2 commits onto main");
    assert_eq!(undo.map(|u| (u.id, u.rebase)), Some((action(9), true)));
}

#[gpui::test]
fn a_detached_head_gets_a_branch(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    let mut detached = history(2, 0);
    detached.branch = None;
    let mut now = state(&[]);
    now.branch = None;
    reread(&view, &now, detached, Vec::new(), cx);
    view.update_in(cx, |view, window, cx| view.start_naming(window, cx));
    cx.run_until_parked();
    cx.simulate_input("my fix");
    view.update(cx, |view, cx| view.create_branch(cx));
    assert_eq!(
        last_act(&view, cx).1,
        GitAct::CreateBranch {
            name: "my-fix".into(),
            head: oid(101)
        }
    );
    // Refused, the name stays to be changed.
    let reason = Rejection::WorktreeFailed(chasm_protocol::WorktreeFailure {
        stage: chasm_protocol::WorktreeStage::Plan,
        message: "a branch named my-fix exists".into(),
        exit_code: None,
        output: String::new(),
        truncated: false,
    });
    ack(&view, ActResult::Rejected { reason }, cx);
    assert!(
        said(&heard)
            .0
            .starts_with("failed: The branch wasn't created")
    );
    assert!(view.read_with(cx, |view, cx| view.branch_name(cx).is_some()));
}

#[gpui::test]
fn a_branch_with_changes_set_aside_is_not_merged(cx: &mut TestAppContext) {
    let (view, _, cx) = uncommitted(cx);
    let mut now = history(2, 0);
    let base = now.base.as_mut().unwrap();
    (base.new, base.new_total) = (Vec::new(), 0);
    let mut aside = state(&[]);
    aside.set_aside = vec![SetAside {
        rebase: action(3),
        branch: "topic".into(),
        files: vec!["a.txt".into()],
    }];
    reread(&view, &aside, now, Vec::new(), cx);
    let (toward, why) = view.read_with(cx, |view, _| view.toward_base().unwrap());
    assert_eq!(toward, Toward::Merge);
    assert_eq!(why.map(|w| w.short).as_deref(), Some("changes set aside"));
}

#[gpui::test]
fn a_rebase_asked_for_here_shows_the_commit_it_stopped_at(cx: &mut TestAppContext) {
    let (view, _, cx) = uncommitted(cx);
    let first = view.read_with(cx, |view, _| {
        view.timeline.history().unwrap().commits[1].oid.clone()
    });
    let commit = ChangeScope::Commits {
        first: first.clone(),
        last: first,
    };
    view.update(cx, |view, cx| view.set_scope(commit, cx));
    let a = || vec![file("a.txt", 'M', None)];
    settle(&view, &state(&[]), history(2, 0), a(), cx);
    view.update(cx, |view, cx| view.rebase_stopped(cx));
    settle(&view, &state(&[]), stopped(false), a(), cx);
    let scope = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.scope_picked().clone())
    };
    assert_eq!(scope(&view, cx), ChangeScope::Stopped {});
    // What is picked afterwards stays.
    view.update(cx, |view, cx| view.choose(Row::All, false, cx));
    reread(&view, &state(&[]), stopped(false), a(), cx);
    assert_eq!(scope(&view, cx), ChangeScope::Branch {});
}

#[gpui::test]
fn the_chosen_agent_is_asked_to_resolve_a_conflict(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    let a = || vec![file("a.txt", 'M', None)];
    reread(&view, &state(&[]), stopped(false), a(), cx);
    // There is nobody to ask.
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), None, cx);
        view.ask_to_resolve(cx);
    });
    assert!(prompts(cx).is_empty() && heard.borrow().is_empty());
    assert!(!view.read_with(cx, |view, _| view.was_asked()));

    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
        view.ask_to_resolve(cx);
    });
    assert!(prompts(cx).is_empty(), "chasmd isn't there to send it");
    assert_eq!(said(&heard).0, "failed: “agent” can't be asked now.");

    cx.update(|_, cx| {
        SyncHub::global(cx).update(cx, |hub, cx| {
            let ready = chasm_client::Event::State(chasm_client::ConnState::Ready);
            hub.apply_events(vec![chasm_client::Event::DaemonReady, ready], cx)
        })
    });
    view.update(cx, |view, cx| view.ask_to_resolve(cx));
    let asked = prompts(cx);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, recipient(false).id);
    assert!(asked[0].2.contains("- a.txt") && asked[0].2.contains("onto main"));
    assert!(view.read_with(cx, |view, _| view.was_asked()));
}

/// chasmd is there, and tells `live` of the agent asked.
fn tells(live: &chasm_protocol::LiveSnapshot, cx: &mut VisualTestContext) {
    use chasm_client::{ConnState, Event};
    use chasm_protocol::{ServerMsg, SubId, Topic, TopicSnapshot};
    thread_local!(static SUB: std::cell::Cell<u32> = const { std::cell::Cell::new(500) });
    cx.update(|_, cx| {
        SyncHub::global(cx).update(cx, |hub, cx| {
            let session = recipient(false).id;
            let mut events = vec![Event::DaemonReady, Event::State(ConnState::Ready)];
            if let Some(handle) = hub.handle(&Topic::Live { session }) {
                let sub = SubId(SUB.replace(SUB.get() + 1));
                let live = Box::new(live.clone());
                let body = TopicSnapshot::Live { live };
                let msg = ServerMsg::Snapshot { sub, seq: 0, body };
                events.push(Event::Resubscribed { handle, sub });
                events.push(Event::Topic { handle, msg });
            }
            hub.apply_events(events, cx)
        })
    });
    cx.run_until_parked();
}

/// What the Commit button says, if it shows.
fn commit_says(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<&'static str> {
    view.update(cx, |view, cx| {
        view.commit_button(cx)?;
        Some(if view.commit_asked(cx).is_some() {
            "Asked"
        } else {
            "Commit"
        })
    })
}

fn in_turn(n: u32, action: Option<ActionId>) -> chasm_protocol::LiveSnapshot {
    use chasm_model::{RunSeq, RunState, TurnCause, TurnId, TurnState, WorkClock};
    let mut live = crate::chat::tests::live(1, "");
    let turn = TurnId { run: RunSeq(1), n };
    live.state.run = RunState::Running { run: RunSeq(1) };
    live.state.last_turn = Some(turn);
    if action.is_some() {
        live.state.turn = TurnState::Running {
            turn,
            cause: TurnCause::Prompt {
                action,
                message: None,
            },
            since_ms: 0,
            work: WorkClock::start(0),
        };
    }
    live
}

#[gpui::test]
fn the_agent_is_asked_to_commit_once(cx: &mut TestAppContext) {
    let (view, heard, cx) = uncommitted(cx);
    let a = || vec![file("a.txt", 'M', None)];
    let dirty = state(&["a.txt"]);
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx)
    });
    settle(&view, &dirty, history(2, 1), a(), cx);
    cx.simulate_keystrokes("c");
    assert!(prompts(cx).is_empty(), "chasmd isn't there to send it");
    assert_eq!(said(&heard).0, "failed: “agent” can't be asked now.");

    tells(&in_turn(1, None), cx);
    cx.simulate_keystrokes("c c");
    view.update(cx, |view, cx| view.ask_to_commit(cx));
    // Another window's panel shows it, and doesn't ask again.
    let second = cx.update(|_, cx| {
        let actions = Actions::global(cx);
        cx.new(|cx| ChangesView::new(actions, cx))
    });
    second.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx)
    });
    settle(&second, &dirty, history(2, 1), a(), cx);
    assert_eq!(commit_says(&second, cx), Some("Asked"));
    second.update(cx, |view, cx| view.ask_to_commit(cx));
    let asked = prompts(cx);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, recipient(false).id);
    assert!(
        asked[0]
            .2
            .starts_with("Commit what is uncommitted, following")
    );

    // It committed some of it: asked until the turn ends.
    let prompt = asked[0].0;
    tells(&in_turn(2, Some(prompt)), cx);
    reread(&view, &dirty, history(3, 1), a(), cx);
    assert_eq!(commit_says(&view, cx), Some("Asked"));
    tells(&in_turn(2, None), cx);
    assert_eq!(commit_says(&view, cx), Some("Commit"));
    assert_eq!(commit_says(&second, cx), Some("Commit"));
}

#[gpui::test]
fn what_changes_once_all_is_committed_can_be_asked_for_anew(cx: &mut TestAppContext) {
    let (view, _, cx) = uncommitted(cx);
    let a = || vec![file("a.txt", 'M', None)];
    let dirty = state(&["a.txt"]);
    tells(&in_turn(1, None), cx);
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
        view.set_watching(true, cx);
    });
    settle(&view, &dirty, history(2, 1), a(), cx);
    tells(&in_turn(1, None), cx);
    view.update(cx, |view, cx| view.ask_to_commit(cx));
    let prompt = prompts(cx)[0].0;
    let working = in_turn(2, Some(prompt));
    tells(&working, cx);
    reread(&view, &state(&[]), history(3, 0), Vec::new(), cx);
    assert_eq!(commit_says(&view, cx), None);
    let mut again = history(3, 1);
    again.last_turn.as_mut().unwrap().prompt = prompt;
    let title = chasm_model::prompt_title(&prompts(cx)[0].2).unwrap();
    again.last_turn.as_mut().unwrap().title = title;
    reread(&view, &dirty, again, a(), cx);
    tells(&working, cx);
    assert_eq!(commit_says(&view, cx), Some("Commit"));
}

#[gpui::test]
fn a_refused_or_removed_prompt_isnt_asked(cx: &mut TestAppContext) {
    let (view, _, cx) = uncommitted(cx);
    let a = || vec![file("a.txt", 'M', None)];
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(true)), cx)
    });
    settle(&view, &state(&["a.txt"]), history(2, 1), a(), cx);
    let work = in_turn(1, Some(action(7)));
    tells(&work, cx);
    let ask = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| view.ask_to_commit(cx));
        assert_eq!(commit_says(view, cx), Some("Asked"));
        prompts(cx).last().unwrap().0
    };
    let sent = ask(&view, cx);
    let reason = Rejection::UnsupportedRequest {};
    super::ack(sent, ActResult::Rejected { reason }, cx);
    assert_eq!(commit_says(&view, cx), Some("Commit"));

    tells(&work, cx);
    let sent = ask(&view, cx);
    let mut waits = work.clone();
    waits.queued.push(chasm_protocol::QueuedPrompt {
        source: None,
        editable: true,
        attachments: Vec::new(),
        action: sent,
        text: prompts(cx)[1].2.clone(),
        mode: chasm_protocol::SendMode::Queue,
        queued_ms: 0,
    });
    tells(&waits, cx);
    assert_eq!(commit_says(&view, cx), Some("Asked"));
    tells(&work, cx);
    assert_eq!(commit_says(&view, cx), Some("Commit"));
}

#[gpui::test]
fn commit_shows_where_it_can_be_asked_for(cx: &mut TestAppContext) {
    let (view, _, cx) = uncommitted(cx);
    let a = || vec![file("a.txt", 'M', None)];
    tells(&in_turn(1, None), cx);
    assert_eq!(commit_says(&view, cx), Some("Commit"));
    let busy = Standing {
        busy: Some("merging".into()),
        ..Standing::default()
    };
    view.update(cx, |view, cx| view.set_standing(busy, cx));
    assert_eq!(commit_says(&view, cx), None);
    view.update(cx, |view, cx| view.set_standing(Standing::default(), cx));
    settle(&view, &state(&["a.txt"]), history(2, 1), a(), cx);
    assert_eq!(commit_says(&view, cx), Some("Commit"));
    reread(&view, &state(&[]), stopped(false), a(), cx);
    assert_eq!(commit_says(&view, cx), None);
    reread(&view, &state(&[]), history(2, 0), Vec::new(), cx);
    assert_eq!(commit_says(&view, cx), None);
}
