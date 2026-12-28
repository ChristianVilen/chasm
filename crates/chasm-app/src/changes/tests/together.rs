//! The user's comments, the review threads and what the panel shows acting
//! on one another.

use chasm_protocol::ReviewSide;

use super::threads::{asked_places, on, review, shown, tell, thread, unplaceable, with_threads};
use super::*;

/// One thread on `+new` that isn't placed yet.
fn unplaced(cx: &mut TestAppContext) -> (Entity<ChangesView>, &mut VisualTestContext) {
    let (view, cx) = shown(cx);
    let on = on(ReviewSide::New, 2, "@@ @@\n+new");
    tell(&view, review(vec![thread("t", "a.txt", on)]), cx);
    (view, cx)
}

fn to_commit(view: &Entity<ChangesView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.show_scope(ChangeScope::Uncommitted {}, cx);
    });
    listed(view, cx);
}

/// Where the threads don't show, those checked still wait for the chat
/// picked, and what was left out beside them stays.
#[gpui::test]
fn threads_out_of_view_still_count(cx: &mut TestAppContext) {
    let (view, cx) = with_threads(cx);
    super::recipient::save_comment(&view, "goes", cx);
    super::recipient::save_comment(&view, "stays", cx);
    view.update(cx, |view, cx| {
        let stays = view.pending()[1].id;
        view.choose_comment(stays, false, cx);
    });
    to_commit(&view, cx);
    view.update(cx, |view, cx| {
        assert!(view.threads().is_empty());
        assert_eq!(view.going_out(), 1);
        let stays = view.pending()[1].id;
        view.remove_comment(stays, cx);
        view.send(cx);
        assert!(view.pending().is_empty());
        assert!(!view.sending.as_ref().unwrap().all);
    });
}

/// What changed while the threads were looked for in vain is a new question.
#[gpui::test]
fn a_failed_search_is_made_again_only_if_something_changed(cx: &mut TestAppContext) {
    for changes in [true, false] {
        let (view, cx) = unplaced(cx);
        let before = asked_places(&view, cx).len();
        if changes {
            let mut told = view.read_with(cx, |view, _| view.review().unwrap().clone());
            told.fetched = 1;
            tell(&view, told, cx);
            assert_eq!(asked_places(&view, cx).len(), before, "one at a time");
        }
        unplaceable(&view, cx);
        assert_eq!(asked_places(&view, cx).len(), before + usize::from(changes));
    }
}
