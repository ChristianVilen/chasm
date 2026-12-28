//! The app ends around a send: the next one has each comment once.

use chasm_protocol::Action;
use gpui::TestAppContext;

use super::recipient::{save_comment, write_comment};
use super::threads::{DONE, shown};
use super::*;

/// The panel of the next process, with what `view` kept on disk.
fn next(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Entity<ChangesView> {
    let kept = view.read_with(cx, |view, cx| view.kept_comments(true, cx).unwrap());
    let json = serde_json::to_vec(&kept).unwrap();
    let next = cx.update(|_, cx| cx.new(|cx| ChangesView::new(Actions::global(cx), cx)));
    next.update(cx, |view, cx| {
        view.restore_comments(serde_json::from_slice(&json).unwrap(), cx);
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    next
}

fn sent(cx: &mut VisualTestContext) -> Vec<(ActionId, Action)> {
    let acted = cx.update(|_, cx| SyncHub::global(cx).read(cx).acted().to_vec());
    let sends = acted.into_iter();
    sends
        .filter(|(_, action)| matches!(action, Action::Send { .. }))
        .collect()
}

/// A send without an answer goes again as the same one, and its answer says
/// whether the comments are still there.
#[gpui::test]
fn a_send_without_an_answer_goes_again_as_the_same(cx: &mut TestAppContext) {
    for (from_box, taken) in [(false, true), (false, false), (true, true), (true, false)] {
        let (view, mut cx) = shown(cx);
        let cx = &mut cx;
        match from_box {
            true => {
                write_comment(&view, "one", cx);
                view.update_in(cx, |view, window, cx| view.send_comment(window, cx));
            }
            false => {
                save_comment(&view, "one", cx);
                view.update(cx, |view, cx| view.send(cx));
            }
        }
        let first = sent(cx);
        assert_eq!(first.len(), 1);
        let next = next(&view, cx);
        next.read_with(cx, |view, _| {
            assert!(view.pending().is_empty() && view.drafting.is_none());
            assert_eq!(view.sending.as_ref().unwrap().id, first[0].0);
        });
        let reason = chasm_protocol::Rejection::RunUnavailable {};
        let result = match taken {
            true => DONE,
            false => ActResult::Rejected { reason },
        };
        ack(first[0].0, result, cx);
        let left: &[&str] = if taken { &[] } else { &["one"] };
        assert_eq!(saved(&next, cx), left, "{from_box}");
        next.read_with(cx, |view, _| assert!(view.sending.is_none()));
    }
}
