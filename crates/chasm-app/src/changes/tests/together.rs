//! The user's comments, the review threads and what the panel shows acting
//! on one another.

use chasm_protocol::ReviewSide;

use super::threads::{asked_places, on, review, shown, tell, thread, unplaceable};
use super::*;

/// One thread on `+new` that isn't placed yet.
fn unplaced(cx: &mut TestAppContext) -> (Entity<ChangesView>, VisualTestContext) {
    let (view, mut window_cx) = shown(cx);
    let cx = &mut window_cx;
    let on = on(ReviewSide::New, 2, "@@ @@\n+new");
    tell(&view, review(vec![thread("t", "a.txt", on)]), cx);
    (view, window_cx)
}

/// What changed while the threads were looked for in vain is a new question.
#[gpui::test]
fn a_failed_search_is_made_again_only_if_something_changed(cx: &mut TestAppContext) {
    for changes in [true, false] {
        let (view, mut cx) = unplaced(cx);
        let cx = &mut cx;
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
