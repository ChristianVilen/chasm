//! The review threads: where their cards go, what is chosen of them, and
//! that what is checked goes.

use chasm_model::Harness;
use chasm_protocol::{
    Action, Created, Place, PlacedThread, PullRef, PullReview, Rejection, ReviewComment,
    ReviewSide, ReviewThread, ReviewedAt, ThreadLines, ThreadOn, ThreadState, Topic, Unplaced,
};

use super::super::items::On;
use super::super::recipient::{Chat, Offered};
use super::super::threads::{At, Why};
use super::recipient::{chat, save_comment};
use super::*;

pub(super) const BLOB: &str = "b1";

fn pull() -> PullRef {
    PullRef {
        host: "github.com".into(),
        owner: "o".into(),
        name: "r".into(),
        number: 219,
    }
}

pub(super) fn on(side: ReviewSide, line: u32, hunk: &str) -> ThreadOn {
    ThreadOn::Lines(ThreadLines {
        side,
        start: None,
        line,
        commit: None,
        hunk: hunk.into(),
    })
}

pub(super) fn thread(id: &str, path: &str, on: ThreadOn) -> ReviewThread {
    ReviewThread {
        id: id.into(),
        path: path.into(),
        on,
        comments: vec![ReviewComment {
            id: format!("{id}-1"),
            author: Some("maria".into()),
            bot: false,
            mine: false,
            created_ms: 0,
            url: String::new(),
            body: format!("About {id}."),
        }],
        state: ThreadState::Open {},
        checked: true,
        new: 0,
        since_sent: 0,
    }
}

pub(super) fn review(threads: Vec<ReviewThread>) -> PullReview {
    PullReview {
        pull: Some(pull()),
        at: Some(ReviewedAt {
            head: "h".into(),
            base: "b".into(),
            read_ms: 0,
        }),
        threads,
        ..PullReview::default()
    }
}

pub(super) fn tell(view: &Entity<ChangesView>, review: PullReview, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.take_review(review, cx));
    cx.run_until_parked();
}

pub(super) fn line(blob: &str, side: ReviewSide, first: u32, last: u32) -> Place {
    Place::Lines {
        side,
        blob: blob.into(),
        first,
        last,
    }
}

pub(super) fn asked_places(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<FetchId> {
    (fetches(view, cx).into_iter())
        .filter(|(_, what)| matches!(what, FetchReq::PlaceThreads { .. }))
        .map(|(id, _)| id)
        .collect()
}

/// Answers the latest request for where the threads are: in their files, by
/// the paths GitHub has.
pub(super) fn placed(
    view: &Entity<ChangesView>,
    places: &[(&str, Place)],
    cx: &mut VisualTestContext,
) {
    let mut asked = (fetches(view, cx).into_iter().rev()).filter_map(|(_, what)| match what {
        FetchReq::PlaceThreads { threads, .. } => Some(threads),
        _ => None,
    });
    let spots = asked.next().expect("asked");
    let path = |id: &str| {
        let spot = spots.iter().find(|spot| spot.thread == id);
        spot.unwrap().path.clone()
    };
    let places: Vec<_> = (places.iter())
        .map(|(thread, at)| (*thread, path(thread), at.clone()))
        .collect();
    placed_in(view, &places, cx);
}

/// The same, each in the file at a path of its own.
pub(super) fn placed_in(
    view: &Entity<ChangesView>,
    places: &[(&str, String, Place)],
    cx: &mut VisualTestContext,
) {
    let req = *asked_places(view, cx).last().expect("asked");
    let threads = (places.iter())
        .map(|(thread, path, at)| PlacedThread {
            thread: (*thread).into(),
            path: path.clone(),
            at: at.clone(),
        })
        .collect();
    answer(view, req, Ok(FetchBody::ThreadsPlaced { threads }), cx);
}

/// Answers the patch asked for with ` keep`, `-old`, `+new` and ` end`, of
/// the content `blob`.
pub(super) fn patched_of(
    view: &Entity<ChangesView>,
    blob: &str,
    lines: &[&str],
    ends: Option<PatchEnds>,
    cx: &mut VisualTestContext,
) {
    cx.run_until_parked();
    let req = view.read_with(cx, |view, _| view.asked.first().map(|a| a.id));
    let start = if ends.is_some() { 11 } else { 1 };
    let patch = FilePatch::Hunks {
        hunks: vec![chasm_model::Hunk {
            old_start: start,
            new_start: start,
            lines: lines.iter().map(|l| l.to_string()).collect(),
        }],
        within: Vec::new(),
        truncated: false,
        ends,
        ids: PatchIds {
            old: Some("a1".into()),
            new: Some(blob.into()),
        },
    };
    let body = Ok(FetchBody::ChangedFile { patch });
    answer(view, req.expect("the patch asked for"), body, cx);
}

pub(super) const LINES: [&str; 4] = [" keep", "-old", "+new", " end"];

/// The branch's changes, `a.txt` with [`LINES`], and chasmd taking actions.
pub(super) fn shown(cx: &mut TestAppContext) -> (Entity<ChangesView>, &mut VisualTestContext) {
    cx.update(|cx| {
        let hub = SyncHub::init_offline(cx);
        hub.update(cx, |hub, cx| {
            let ready = chasm_client::Event::State(chasm_client::ConnState::Ready);
            hub.apply_events(vec![chasm_client::Event::DaemonReady, ready], cx)
        });
        Actions::init(cx);
        chasm_editor::init(cx);
        chasm_ui::menu::init(cx);
        init(cx);
    });
    let (view, cx) = cx.add_window_view(|_, cx| ChangesView::new(Actions::global(cx), cx));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    listed(&view, cx);
    patched_of(&view, BLOB, &LINES, None, cx);
    (view, cx)
}

/// The same with a thread on each kind of place.
pub(super) fn with_threads(
    cx: &mut TestAppContext,
) -> (Entity<ChangesView>, &mut VisualTestContext) {
    let (view, cx) = shown(cx);
    tell(
        &view,
        review(vec![
            thread("new", "a.txt", on(ReviewSide::New, 2, "@@ @@\n+new")),
            thread("old", "a.txt", on(ReviewSide::Old, 2, "@@ @@\n-old")),
            thread("file", "a.txt", ThreadOn::File {}),
            thread("moved", "a.txt", on(ReviewSide::New, 9, "@@ @@\n+was")),
            thread("away", "docs/b.md", on(ReviewSide::New, 1, "@@ @@\n+x")),
        ]),
        cx,
    );
    placed(
        &view,
        &[
            ("new", line(BLOB, ReviewSide::New, 2, 2)),
            ("old", line("a1", ReviewSide::Old, 2, 2)),
            (
                "moved",
                Place::Nowhere {
                    why: Unplaced::Changed {},
                },
            ),
            (
                "away",
                Place::Nowhere {
                    why: Unplaced::FileGone {},
                },
            ),
        ],
        cx,
    );
    (view, cx)
}

fn at(view: &Entity<ChangesView>, id: &str, cx: &mut VisualTestContext) -> At {
    view.read_with(cx, |view, _| {
        view.thread_at(view.threads().iter().find(|t| t.told.id == id).unwrap())
    })
}

/// The file and lines of the thread at `n`, as its row names them.
fn named_at(view: &ChangesView, n: usize) -> String {
    let thread = &view.threads()[n];
    let range = view.range_of(thread).map(|r| format!(":{r}"));
    format!("{}{}", view.thread_path(thread), range.unwrap_or_default())
}

pub(super) fn key(view: &Entity<ChangesView>, id: &str, cx: &mut VisualTestContext) -> u64 {
    view.read_with(cx, |view, _| {
        let thread = view.threads().iter().find(|t| t.told.id == id);
        thread.unwrap().key
    })
}

pub(super) fn checked(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        view.checked_threads().map(|t| t.told.id.clone()).collect()
    })
}

/// The prompt that what is checked of the threads goes in.
pub(super) fn prompt(view: &ChangesView) -> String {
    let keys: Vec<_> = view.checked_threads().map(|t| t.key).collect();
    view.with_threads(&[], &keys).unwrap().0
}

fn acted(cx: &mut VisualTestContext) -> Vec<(ActionId, Action)> {
    cx.update(|_, cx| SyncHub::global(cx).read(cx).acted().to_vec())
}

fn row(a: usize) -> Placed {
    Placed {
        a,
        b: a,
        stale: false,
    }
}

pub(super) const DONE: ActResult = ActResult::Done {
    created: None,
    draft_rev: None,
};

#[gpui::test]
fn cards_go_under_their_lines_or_over_their_file(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    assert_eq!(at(&view, "new", cx), At::Lines(row(2), Side::New));
    assert_eq!(at(&view, "old", cx), At::Lines(row(1), Side::Old));
    assert_eq!(at(&view, "file", cx), At::Top(None));
    assert_eq!(at(&view, "moved", cx), At::Top(Some(Why::Changed)));
    assert_eq!(at(&view, "away", cx), At::Away);
    let [new, old, file, moved] =
        ["new", "old", "file", "moved"].map(|id| Item::Thread(0, key(&view, id, cx), 0));
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.items[..8],
            [
                Item::Header(0),
                file,
                moved,
                Item::Row(0, 0),
                Item::Row(0, 1),
                old,
                Item::Row(0, 2),
                new,
            ]
        );
        assert_eq!(
            view.marks["a.txt"],
            [
                (row(2), Some(Side::New), On::Thread),
                (row(1), Some(Side::Old), On::Thread),
            ]
        );
        assert_eq!(
            (view.checked_on("a.txt"), view.checked_on("docs/b.md")),
            (4, 0)
        );
    });
    assert_relisted(&view, cx);
}

fn nowhere(why: Unplaced) -> Place {
    Place::Nowhere { why }
}

fn blob_shown(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| match view.patches.get("a.txt") {
        Some(Patch::Ready { ids, .. }) => ids.new.clone(),
        _ => None,
    })
}

/// The patch and the places are read again apart. The patch waits for the
/// places, not for long, so the card goes from the one's lines to the other's
/// with them.
#[gpui::test]
fn a_card_and_its_lines_move_at_once(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    let longer = ["+new", " keep", "-old", "+new", " end"];
    // Its text is on another line of the new version.
    view.update(cx, |view, cx| view.refresh(cx));
    listed(&view, cx);
    patched_of(&view, "b2", &longer, None, cx);
    assert_eq!(blob_shown(&view, cx).as_deref(), Some(BLOB));
    assert_eq!(at(&view, "new", cx), At::Lines(row(2), Side::New));
    placed(&view, &[("new", line("b2", ReviewSide::New, 3, 3))], cx);
    assert_eq!(blob_shown(&view, cx).as_deref(), Some("b2"));
    assert_eq!(at(&view, "new", cx), At::Lines(row(3), Side::New));

    // The places first, and its line went.
    view.update(cx, |view, cx| view.refresh(cx));
    listed(&view, cx);
    placed(&view, &[("new", nowhere(Unplaced::Changed {}))], cx);
    assert_eq!(at(&view, "new", cx), At::Lines(row(3), Side::New));
    patched_of(&view, "b3", &longer, None, cx);
    assert_eq!(at(&view, "new", cx), At::Top(Some(Why::Changed)));
    // It isn't back there while the files are read again.
    view.update(cx, |view, cx| view.refresh(cx));
    listed(&view, cx);
    assert_eq!(at(&view, "new", cx), At::Top(Some(Why::Changed)));

    // Places that take long hold no diff up.
    placed(&view, &[("new", line("b3", ReviewSide::New, 3, 3))], cx);
    view.update(cx, |view, cx| view.refresh(cx));
    listed(&view, cx);
    patched_of(&view, "b4", &longer, None, cx);
    assert_eq!(blob_shown(&view, cx).as_deref(), Some("b3"));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(3));
    cx.run_until_parked();
    assert_eq!(blob_shown(&view, cx).as_deref(), Some("b4"));
}

/// Whatever order edits, patches and places come in, a card is on its line
/// or on none: another line of the same text is not it.
#[gpui::test]
fn a_card_is_never_on_another_line_like_its_own(cx: &mut TestAppContext) {
    let (view, cx) = shown(cx);
    let on = on(ReviewSide::New, 2, "@@ @@\n+same");
    tell(&view, review(vec![thread("t", "a.txt", on)]), cx);
    // Version `n` has the line at this number, among others like it.
    let truth = |n: usize| [Some(2), Some(4), None, Some(3), Some(1)][n % 5];
    let mut seed = 7u32;
    let mut random = move |n: u32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 16) % n
    };
    let (mut version, mut on_lines) = (0, 0);
    for step in 0..400 {
        let file = |n: usize| format!("v{n}");
        let patch = view.read_with(cx, |view, _| view.asked.first().map(|a| a.id));
        let asking = view.read_with(cx, |view, _| view.threads.is_asking());
        match random(4) {
            0 => {
                version += random(2) as usize;
                view.update(cx, |view, cx| view.refresh(cx));
                if listing(&view, cx).is_some() {
                    listed(&view, cx);
                }
            }
            1 | 2 if patch.is_some() => {
                patched_of(&view, &file(version), &["+same"; 5], None, cx);
            }
            _ if asking => {
                let at = match truth(version) {
                    Some(n) => line(&file(version), ReviewSide::New, n, n),
                    None => nowhere(Unplaced::Changed {}),
                };
                placed(&view, &[("t", at)], cx);
            }
            _ => {}
        }
        cx.run_until_parked();
        if let At::Lines(placed, _) = at(&view, "t", cx) {
            let shown = blob_shown(&view, cx).unwrap();
            let shown: usize = shown[1..].parse().unwrap();
            assert_eq!(truth(shown), Some(placed.a as u32 + 1), "step {step}");
            on_lines += 1;
        }
    }
    assert!(on_lines > 100, "{on_lines}");
}

/// A file goes by its new path, but for the lines removed from it.
#[gpui::test]
fn threads_go_with_a_renamed_file(cx: &mut TestAppContext) {
    let (view, cx) = shown(cx);
    view.update(cx, |view, cx| view.refresh(cx));
    let req = listing(&view, cx).expect("the list asked for");
    let file = |path: &str, old: Option<&str>, status| ChangedFile {
        path: path.into(),
        old_path: old.map(Into::into),
        status,
        lines: Some((1, 1)),
        whitespace_only: false,
    };
    let changes = Changes {
        files: vec![
            file("a.txt", Some("first.txt"), 'R'),
            file("first.txt", None, 'A'),
        ],
        live: true,
        ..Changes::default()
    };
    answer(&view, req, Ok(FetchBody::Changes { changes }), cx);
    patched_of(&view, BLOB, &LINES, None, cx);
    tell(
        &view,
        review(vec![
            thread("new", "was.txt", on(ReviewSide::New, 2, "@@ @@\n+new")),
            thread("old", "was.txt", on(ReviewSide::Old, 2, "@@ @@\n-old")),
            thread("file", "was.txt", ThreadOn::File {}),
            thread("other", "b.txt", on(ReviewSide::New, 1, "@@ @@\n+x")),
        ]),
        cx,
    );
    placed_in(
        &view,
        &[
            ("new", "a.txt".into(), line(BLOB, ReviewSide::New, 2, 2)),
            ("old", "first.txt".into(), line("a1", ReviewSide::Old, 2, 2)),
            ("file", "a.txt".into(), Place::File {}),
            ("other", "b.txt".into(), nowhere(Unplaced::FileGone {})),
        ],
        cx,
    );
    assert_eq!(at(&view, "new", cx), At::Lines(row(2), Side::New));
    assert_eq!(at(&view, "old", cx), At::Lines(row(1), Side::Old));
    assert_eq!(at(&view, "file", cx), At::Top(None));
    assert_eq!(at(&view, "other", cx), At::Away);
    view.read_with(cx, |view, _| {
        let on = |path| view.checked_on(path);
        assert_eq!((on("a.txt"), on("first.txt")), (3, 0));
        assert_eq!(named_at(view, 0), "a.txt:2");
        assert_eq!(named_at(view, 1), "a.txt:2 (removed)");
        let text = prompt(view);
        assert!(text.contains("\n3. a.txt:2\n"), "{text}");
        assert!(text.contains("\n4. b.txt:1 (the file isn’t here any more)\n"));
    });
}

/// Commits that were lacking came: the threads are looked for again.
#[gpui::test]
fn threads_say_what_is_lacking_until_it_was_fetched(cx: &mut TestAppContext) {
    let (view, cx) = shown(cx);
    let on = on(ReviewSide::New, 2, "@@ @@\n+new");
    let told = review(vec![thread("t", "a.txt", on)]);
    tell(&view, told.clone(), cx);
    for (n, (why, says)) in [
        (Unplaced::HeadMissing {}, Why::HeadMissing),
        (Unplaced::BaseMissing {}, Why::BaseMissing),
        (Unplaced::Fetching {}, Why::Fetching),
    ]
    .into_iter()
    .enumerate()
    {
        if n > 0 {
            view.update(cx, |view, cx| view.refresh(cx));
            listed(&view, cx);
            patched_of(&view, BLOB, &LINES, None, cx);
        }
        placed(&view, &[("t", nowhere(why))], cx);
        assert_eq!(at(&view, "t", cx), At::Top(Some(says)));
    }
    let before = asked_places(&view, cx).len();
    tell(&view, PullReview { fetched: 1, ..told }, cx);
    assert_eq!(asked_places(&view, cx).len(), before + 1);
    placed(&view, &[("t", line(BLOB, ReviewSide::New, 2, 2))], cx);
    assert_eq!(at(&view, "t", cx), At::Lines(row(2), Side::New));
}

#[gpui::test]
fn a_thread_that_could_not_be_looked_for_says_so(cx: &mut TestAppContext) {
    let (view, cx) = shown(cx);
    let on = on(ReviewSide::New, 2, "@@ @@\n+new");
    tell(&view, review(vec![thread("t", "a.txt", on)]), cx);
    let req = *asked_places(&view, cx).last().unwrap();
    let error = chasm_protocol::FetchError::NotFound {};
    answer(&view, req, Err(error), cx);
    assert_eq!(at(&view, "t", cx), At::Top(Some(Why::Unread)));
}

#[gpui::test]
fn the_unchanged_lines_threads_are_on_are_shown(cx: &mut TestAppContext) {
    for (side, number) in [(ReviewSide::New, 4), (ReviewSide::Old, 4)] {
        let (view, cx) = shown(cx);
        view.update(cx, |view, cx| view.refresh(cx));
        listed(&view, cx);
        let ends = PatchEnds {
            old: "a1".into(),
            new: BLOB.into(),
            after: 0,
        };
        patched_of(&view, BLOB, &LINES, Some(ends), cx);
        let on = on(side, number, "@@ @@\n four");
        view.update(cx, |view, cx| view.show_review(cx));
        tell(&view, review(vec![thread("t", "a.txt", on)]), cx);
        let blob = match side {
            ReviewSide::New => BLOB,
            ReviewSide::Old => "a1",
        };
        placed(&view, &[("t", line(blob, side, number, number))], cx);
        assert_eq!(at(&view, "t", cx), At::Unknown, "being read");
        assert!(
            view.read_with(cx, |view, _| view.threads.to_first),
            "it is gone to once it is on its line"
        );
        let more = (fetches(&view, cx).into_iter())
            .rev()
            .find_map(|(id, what)| {
                let FetchReq::UnchangedLines { start, count, .. } = what else {
                    return None;
                };
                Some((id, start, count))
            });
        let (req, start, count) = more.expect("its lines asked for");
        assert!((start..start + count).contains(&number));
        let lines = (start..start + count)
            .map(|n| format!("line {n}"))
            .collect();
        answer(&view, req, Ok(FetchBody::UnchangedLines { lines }), cx);
        let At::Lines(at, _) = at(&view, "t", cx) else {
            panic!("on its line");
        };
        view.read_with(cx, |view, _| {
            let Some(Patch::Ready { prepared, .. }) = view.patches.get("a.txt") else {
                panic!("read");
            };
            assert_eq!(review::line(prepared, at.a).unwrap().text, "line 4");
        });
    }
}

/// GitHub is read only while the whole branch's changes show, and the
/// threads show with nothing else.
#[gpui::test]
fn threads_are_read_and_shown_over_the_branchs_changes_only(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    let topic = Topic::PullReview {
        worktree: worktree(),
    };
    let holds = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| SyncHub::global(cx).read(cx).holders(&topic))
    };
    assert_eq!(holds(cx), 0, "the panel isn't watching");
    view.update(cx, |view, cx| view.set_watching(true, cx));
    assert_eq!(holds(cx), 1);
    view.update(cx, |view, cx| {
        view.show_scope(ChangeScope::Uncommitted {}, cx)
    });
    listed(&view, cx);
    cx.run_until_parked();
    assert_eq!(holds(cx), 0);
    view.read_with(cx, |view, _| {
        assert!(view.threads().is_empty() && !view.has_comments());
        assert!(!view.items.iter().any(|i| matches!(i, Item::Thread(..))));
    });
    view.update(cx, |view, cx| view.show_scope(ChangeScope::Branch {}, cx));
    listed(&view, cx);
    assert_eq!((holds(cx), checked(&view, cx).len()), (1, 5));
    view.update(cx, |view, cx| {
        view.set_target(Some(other_worktree()), Some(recipient(false)), cx)
    });
    cx.run_until_parked();
    assert_eq!((holds(cx), checked(&view, cx).len()), (0, 0));
}

#[gpui::test]
fn a_choice_shows_at_once_and_holds_until_chasmd_tells(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    let new = key(&view, "new", cx);
    view.update(cx, |view, cx| view.choose_thread(new, false, cx));
    assert_eq!(checked(&view, cx), ["old", "file", "moved", "away"]);
    let (id, action) = acted(cx).pop().unwrap();
    assert_eq!(
        action,
        Action::LeaveOutThreads {
            pull: pull(),
            threads: vec![ThreadSeen {
                thread: "new".into(),
                comment: "new-1".into(),
                sent: None,
            }],
            left_out: true,
        }
    );
    // Refused, it is as it was, and says so.
    let reason = Rejection::RunUnavailable {};
    ack(id, ActResult::Rejected { reason }, cx);
    assert_eq!(checked(&view, cx).len(), 5);
    assert_eq!(outcome(&view, cx).map(|o| o.1), Some(false));

    view.update(cx, |view, cx| view.choose_threads(cx));
    assert!(checked(&view, cx).is_empty());
    view.read_with(cx, |view, _| assert_eq!(view.going_out(), 0));
    // One after all of them.
    view.update(cx, |view, cx| view.choose_thread(new, true, cx));
    assert_eq!(checked(&view, cx), ["new"]);
    let Action::LeaveOutThreads {
        threads, left_out, ..
    } = &acted(cx)[1].1
    else {
        panic!("each of them");
    };
    assert_eq!((threads.len(), *left_out), (5, true));
}

#[gpui::test]
fn what_is_checked_goes_as_one_prompt(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    save_comment(&view, "mine", cx);
    save_comment(&view, "later", cx);
    let away = key(&view, "away", cx);
    view.update(cx, |view, cx| {
        view.choose_thread(away, false, cx);
        let later = view.pending()[1].id;
        view.choose_comment(later, false, cx);
        assert_eq!(view.going_out(), 5);
    });
    let button = cx.debug_bounds("changes-send").unwrap().center();
    cx.simulate_click(button, gpui::Modifiers::default());
    let (id, action) = acted(cx).pop().unwrap();
    let Action::SendReview {
        session,
        text,
        threads: (_, threads),
        ..
    } = action
    else {
        panic!("{action:?}");
    };
    assert_eq!(session, recipient(false).id);
    let ids: Vec<_> = threads.iter().map(|t| t.thread.as_str()).collect();
    assert_eq!(ids, ["file", "moved", "old", "new"]);
    let lead = "4 review comments from #219 (https://github.com/o/r/pull/219), and my comment on \
                the branch's changes, which comes first:\n\na.txt:1\nmine\n\nThe review comments from ";
    assert!(text.starts_with(lead), "{text}");
    assert!(!text.contains("later") && !text.contains("docs/b.md"));
    assert!(text.contains("\n4. a.txt:2\n```diff\n+new\n```\nmaria:\n> About new.\n"));
    assert!(text.contains("\n3. a.txt:2 (removed)\n```diff\n-old\n```\n"));
    assert!(text.contains("\n2. a.txt:9 (the line has changed since)\n```diff\n+was\n```\n"));
    // It can't go twice while it is on its way.
    let sent = acted(cx).len();
    cx.simulate_keystrokes(SEND_COMMENT);
    assert_eq!(acted(cx).len(), sent);
    ack(id, DONE, cx);
    assert_eq!(outcome(&view, cx), None, "the cards say it");
    assert_eq!(saved(&view, cx), ["later"]);
    // Without threads there is nothing to choose, so it goes.
    tell(&view, review(Vec::new()), cx);
    view.read_with(cx, |view, _| assert_eq!(view.going_out(), 1));
}

#[gpui::test]
fn threads_go_to_a_new_chat_once_it_started(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), None, cx);
        let offered = Offered {
            chats: Vec::new(),
            new: Some(Harness::Claude),
        };
        view.set_offered(offered, cx);
        view.send(cx);
    });
    let (start, action) = acted(cx).pop().unwrap();
    assert!(matches!(action, Action::NewSession { .. }));
    let session = format!("{:026}", 7).parse().unwrap();
    let created = Some(Created::Session { session });
    ack(
        start,
        ActResult::Done {
            created,
            draft_rev: None,
        },
        cx,
    );
    let (id, action) = acted(cx).pop().unwrap();
    assert!(
        matches!(&action, Action::SendReview { session: to, threads: (_, threads), .. }
            if *to == session && threads.len() == 5),
        "{action:?}"
    );
    ack(id, DONE, cx);
    view.read_with(cx, |view, _| assert!(view.sending.is_none()));
}

/// What the agent is told of where a thread's lines are holds for the files
/// as they are, or says that it doesn't.
#[gpui::test]
fn the_prompt_names_lines_only_as_they_are_now(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    let text = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| prompt(view))
    };
    assert!(text(&view, cx).contains(" a.txt:2\n"));
    view.update(cx, |view, cx| view.refresh(cx));
    listed(&view, cx);
    let unsure = " a.txt:2 (as numbered in the pull request)\n";
    assert!(text(&view, cx).contains(unsure), "{}", text(&view, cx));
    placed(&view, &[("new", line("b2", ReviewSide::New, 7, 7))], cx);
    assert!(text(&view, cx).contains(" a.txt:7\n"));
    view.update(cx, |view, cx| view.refresh(cx));
    listed(&view, cx);
    let req = *asked_places(&view, cx).last().unwrap();
    let error = chasm_protocol::FetchError::NotFound {};
    answer(&view, req, Err(error), cx);
    assert!(text(&view, cx).contains(unsure));
}

pub(super) fn sent(at_ms: i64) -> ThreadState {
    ThreadState::Sent {
        session: recipient(false).id,
        prompt: chasm_client::new_action_id(),
        at_ms,
    }
}

fn states(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Vec<ThreadState> {
    view.read_with(cx, |view, _| {
        (view.threads().iter().map(|t| t.told.state.clone())).collect()
    })
}

/// The threads as told, the first of them in `state` and out.
fn with_one(
    state: ThreadState,
    cx: &mut TestAppContext,
) -> (Entity<ChangesView>, &mut VisualTestContext) {
    let (view, cx) = with_threads(cx);
    let mut told = view.read_with(cx, |view, _| view.review().unwrap().clone());
    (told.threads[0].state, told.threads[0].checked) = (state, false);
    tell(&view, told, cx);
    (view, cx)
}

/// A thread that was sent says so whatever is chosen, and only its own box
/// has it go again.
#[gpui::test]
fn a_sent_thread_says_so_and_goes_again_only_by_itself(cx: &mut TestAppContext) {
    let state = sent(0);
    let (view, cx) = with_one(state.clone(), cx);
    let rest = ["old", "file", "moved", "away"];
    let new = key(&view, "new", cx);
    let all = |view: &Entity<ChangesView>, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| view.choose_threads(cx));
        checked(view, cx)
    };
    assert!(all(&view, cx).is_empty());
    assert_eq!(all(&view, cx), rest);
    for on in [true, false, true] {
        view.update(cx, |view, cx| view.choose_thread(new, on, cx));
        assert_eq!(checked(&view, cx).contains(&"new".to_owned()), on);
        assert_eq!(states(&view, cx)[0], state);
        view.read_with(cx, |view, _| {
            assert_eq!(view.thread_unfolded(view.thread(new).unwrap()), on);
        });
    }
    // Chosen, it goes off with the rest, and isn't among all of them.
    assert!(all(&view, cx).is_empty());
    assert_eq!(all(&view, cx), rest);
}

/// One thread or comment goes by itself, chosen or not, and the others stay
/// as they were chosen.
#[gpui::test]
fn one_comment_goes_alone(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    save_comment(&view, "mine first", cx);
    save_comment(&view, "mine second", cx);
    let new = key(&view, "new", cx);
    view.update(cx, |view, cx| view.choose_thread(new, false, cx));
    let own = view.read_with(cx, |view, _| view.pending()[1].id);
    let send = |of, cx: &mut VisualTestContext| {
        let only = OnlyThis {
            worktree: worktree(),
            of,
            blocked: None,
        };
        view.update(cx, |view, cx| view.send_only(&only, cx));
        cx.run_until_parked();
        let (id, action) = acted(cx).pop().unwrap();
        let (text, threads) = match action {
            Action::SendReview { text, threads, .. } => (text, Some(threads)),
            Action::Send { text, .. } => (text, None),
            other => panic!("{other:?}"),
        };
        // Nothing else goes before it is taken.
        let before = acted(cx).len();
        view.update(cx, |view, cx| view.send(cx));
        assert_eq!(acted(cx).len(), before);
        ack(id, DONE, cx);
        idle(recipient(false).id, cx);
        (text, threads.map_or(0, |(_, threads)| threads.len()))
    };
    let (text, n) = send(Marked::Thread(new), cx);
    assert!(text.contains("About new.") && !text.contains("mine first"));
    assert_eq!(n, 1);
    assert_eq!(checked(&view, cx), ["old", "file", "moved", "away"]);
    let (text, n) = send(Marked::Own(own), cx);
    assert!(
        text.contains("mine second") && !text.contains("mine first"),
        "{text}"
    );
    assert_eq!(n, 0);
    assert_eq!(saved(&view, cx), ["mine first"]);
}

/// While chasmd restarts nothing is sent, now or later, and what was chosen
/// stays so.
#[gpui::test]
fn nothing_is_sent_while_chasmd_is_away(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    save_comment(&view, "one", cx);
    let before = acted(cx).len();
    connected(false, cx);
    view.update(cx, |view, cx| view.send(cx));
    let why = "Not sent: Chasm is reconnecting".to_owned();
    assert_eq!(outcome(&view, cx), Some((why, false)));
    connected(true, cx);
    idle(recipient(false).id, cx);
    assert_eq!(acted(cx).len(), before);
    assert_eq!(outcome(&view, cx), Some(("Not sent".to_owned(), false)));
    view.read_with(cx, |view, _| assert_eq!(view.going_out(), 6));
    view.update(cx, |view, cx| view.send(cx));
    assert_eq!((acted(cx).len(), outcome(&view, cx)), (before + 1, None));
}

/// The threads that show are told of as looked at, but for the new ones,
/// which are new until they don't show any more.
#[gpui::test]
fn what_is_new_is_so_until_the_panel_was_left(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    let looked = |cx: &mut VisualTestContext| -> Vec<usize> {
        (acted(cx).into_iter())
            .filter_map(|(_, action)| match action {
                Action::LookedAtThreads { threads, .. } => Some(threads.len()),
                _ => None,
            })
            .collect()
    };
    assert!(looked(cx).is_empty(), "the panel isn't watching");
    view.update(cx, |view, cx| view.set_watching(true, cx));
    let mut told = view.read_with(cx, |view, _| view.review().unwrap().clone());
    told.threads
        .push(thread("late", "a.txt", ThreadOn::File {}));
    told.threads[5].new = 1;
    tell(&view, told.clone(), cx);
    assert_eq!(looked(cx), [5]);
    told.threads[4].new = 0;
    tell(&view, told, cx);
    assert_eq!(looked(cx), [5], "once");
    view.update(cx, |view, cx| view.set_watching(false, cx));
    assert_eq!(looked(cx), [5, 1]);
}

/// All threads in `state`.
fn all_in(
    state: &ThreadState,
    checked: bool,
    view: &Entity<ChangesView>,
    cx: &mut VisualTestContext,
) {
    let mut told = view.read_with(cx, |view, _| view.review().unwrap().clone());
    for t in &mut told.threads {
        (t.state, t.checked) = (state.clone(), checked);
    }
    tell(view, told, cx);
}

/// ⇧ on a box sets all from the one clicked last, but for others that were
/// sent, and again from the same one.
#[gpui::test]
fn a_shift_click_sets_a_range(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    let mut told = view.read_with(cx, |view, _| view.review().unwrap().clone());
    let sent = &mut told.threads[3];
    sent.checked = false;
    sent.state = ThreadState::Sent {
        session: recipient(false).id,
        prompt: "01JEB6Q8Z3M4N5P6Q7R8S9T001".parse().unwrap(),
        at_ms: 1,
    };
    tell(&view, told, cx);
    // As the list has them: file, moved, old, new, away.
    let click = |id: &str, to: bool, extend: bool, cx: &mut VisualTestContext| {
        let key = key(&view, id, cx);
        view.update(cx, |view, cx| {
            view.box_clicked(Marked::Thread(key), to, extend, cx)
        });
        checked(&view, cx)
    };
    assert_eq!(click("away", false, false, cx), ["new", "old", "file"]);
    assert_eq!(click("file", false, true, cx), Vec::<String>::new());
    assert_eq!(click("new", true, true, cx), ["new", "away"]);
    let all = ["new", "old", "file", "away"];
    assert_eq!(click("file", true, true, cx), all);
    let with_sent = ["new", "old", "file", "moved", "away"];
    assert_eq!(click("moved", true, true, cx), with_sent);
}

/// Threads that never reached their chat are chosen again, which is told
/// until the user goes on.
#[gpui::test]
fn a_send_that_failed_is_told_of(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    let says = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.failed_tag().map(|tag| tag.whole()))
    };
    let session = recipient(false).id;
    let fail = |cx: &mut VisualTestContext| {
        let prompt = chasm_client::new_action_id();
        all_in(&ThreadState::Failed { session, prompt }, true, &view, cx);
        prompt
    };
    fail(cx);
    assert_eq!(says(cx).as_deref(), Some("Not sent"));
    // Another box is going on, but the next failure is another one.
    let new = key(&view, "new", cx);
    view.update(cx, |view, cx| view.choose_thread(new, false, cx));
    assert_eq!(says(cx), None);
    let prompt = fail(cx);
    save_comment(&view, "one", cx);
    assert_eq!(says(cx).as_deref(), Some("4 not sent"));
    // Sent anew, chasmd is told what the panel knew of each.
    view.update(cx, |view, cx| view.send(cx));
    assert_eq!(says(cx), None);
    let (_, action) = acted(cx).pop().unwrap();
    let Action::SendReview { threads, .. } = action else {
        panic!("{action:?}");
    };
    let (_, seen) = threads;
    assert!(seen.iter().all(|t| t.sent == Some(prompt)), "{seen:?}");
}

/// Threads that didn't reach a chat go there when they are sent again,
/// whichever chat is open meanwhile, unless another is picked.
#[gpui::test]
fn a_failed_send_keeps_its_chat(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    let (first, open) = (chat(1, "agent").to, chat(2, "two").to);
    let to = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.goes().unwrap().name().to_owned())
    };
    let offer = |chats: Vec<Chat>, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            view.set_offered(Offered { chats, new: None }, cx);
            view.set_target(Some(worktree()), Some(open.clone()), cx);
        });
    };
    let both = vec![chat(1, "agent"), chat(2, "two")];
    offer(both.clone(), cx);
    assert_eq!(to(cx), "two");
    let (session, prompt) = (first.id, chasm_client::new_action_id());
    all_in(&ThreadState::Failed { session, prompt }, true, &view, cx);
    assert_eq!(to(cx), "agent");
    // What the user chooses to send doesn't change where.
    let new = key(&view, "new", cx);
    view.update(cx, |view, cx| view.choose_thread(new, false, cx));
    assert_eq!(to(cx), "agent");
    // Nor does taking all out and in again.
    view.update(cx, |view, cx| view.choose_threads(cx));
    view.update(cx, |view, cx| view.choose_threads(cx));
    assert_eq!(to(cx), "agent");
    // Gone, the usual one gets them.
    offer(vec![chat(2, "two")], cx);
    assert_eq!(to(cx), "two");
    offer(both, cx);
    view.update(cx, |view, cx| view.pick_for_test(worktree(), open.id, cx));
    assert_eq!(to(cx), "two");
    view.update(cx, |view, cx| view.pick_for_test(worktree(), first.id, cx));
    // It went from there after all.
    let queued = ThreadState::Queued { session, prompt };
    all_in(&queued, false, &view, cx);
    view.read_with(cx, |view, _| assert_eq!(view.failed_at(), None));
}

/// Asking for the review shows its first thread that isn't done with, as
/// soon as it is known where the threads are, and only once.
#[gpui::test]
fn the_review_opens_at_its_first_thread(cx: &mut TestAppContext) {
    let (view, cx) = shown(cx);
    view.update(cx, |view, cx| view.show_review(cx));
    let waits = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.threads.to_first);
    let reading = PullReview {
        pull: Some(pull()),
        reading: true,
        ..PullReview::default()
    };
    tell(&view, reading, cx);
    assert!(waits(cx), "none are known yet");
    let mut done = thread("done", "a.txt", on(ReviewSide::New, 1, "@@ @@\n keep"));
    done.checked = false;
    let told = review(vec![
        thread("away", "docs/b.md", on(ReviewSide::New, 1, "@@ @@\n+x")),
        thread("end", "a.txt", on(ReviewSide::New, 3, "@@ @@\n end")),
        thread("new", "a.txt", on(ReviewSide::New, 2, "@@ @@\n+new")),
        done,
    ]);
    tell(&view, told, cx);
    assert!(waits(cx), "where they are isn't known yet");
    let gone = Place::Nowhere {
        why: Unplaced::FileGone {},
    };
    let places = [
        ("away", gone),
        ("end", line(BLOB, ReviewSide::New, 3, 3)),
        ("new", line(BLOB, ReviewSide::New, 2, 2)),
        ("done", line(BLOB, ReviewSide::New, 1, 1)),
    ];
    placed(&view, &places, cx);
    assert!(!waits(cx));
    let new = key(&view, "new", cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.first_thread(), Some(new));
        assert!(view.going.is_none(), "it got there");
        assert!(!view.tray_open, "it is in the diff");
    });
}

pub(super) fn unplaceable(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    let req = *asked_places(view, cx).last().expect("asked");
    let error = chasm_protocol::FetchError::NotFound {};
    answer(view, req, Err(error), cx);
}

fn drawn(view: &Entity<ChangesView>, id: &str, cx: &mut VisualTestContext) -> bool {
    let key = key(view, id, cx);
    view.read_with(cx, |view, _| {
        let card = |i: &Item| matches!(i, Item::Thread(_, of, _) if *of == key);
        view.items.iter().any(card)
    })
}

/// Unchanged lines that can't be shown leave the thread on them over its
/// file, and aren't asked for on and on.
#[gpui::test]
fn a_thread_whose_unchanged_lines_cannot_be_shown_stays(cx: &mut TestAppContext) {
    for answered in [
        Err(chasm_protocol::FetchError::NotFound {}),
        Ok(FetchBody::UnchangedLines { lines: Vec::new() }),
    ] {
        let (view, cx) = shown(cx);
        view.update(cx, |view, cx| view.refresh(cx));
        listed(&view, cx);
        let ends = PatchEnds {
            old: "a1".into(),
            new: BLOB.into(),
            after: 0,
        };
        patched_of(&view, BLOB, &LINES, Some(ends), cx);
        let on = on(ReviewSide::New, 4, "@@ @@\n four");
        tell(&view, review(vec![thread("t", "a.txt", on)]), cx);
        placed(&view, &[("t", line(BLOB, ReviewSide::New, 4, 4))], cx);
        let asked = |cx: &mut VisualTestContext| -> Vec<FetchId> {
            (fetches(&view, cx).into_iter())
                .filter(|(_, what)| matches!(what, FetchReq::UnchangedLines { .. }))
                .map(|(id, _)| id)
                .collect()
        };
        let first = asked(cx);
        answer(&view, first[0], answered, cx);
        cx.run_until_parked();
        assert_eq!(at(&view, "t", cx), At::Top(Some(Why::NotShown)));
        assert!(drawn(&view, "t", cx));
        assert_eq!(asked(cx), first);
    }
}
