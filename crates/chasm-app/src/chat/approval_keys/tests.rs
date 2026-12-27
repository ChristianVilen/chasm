use chasm_model::{Harness, OpenRequest, Request, RequestId};
use chasm_protocol::Action;
use gpui::{Entity, TestAppContext, VisualTestContext, px};

use super::*;
use crate::chat::find::tests::frames;
use crate::chat::tests::{approval, asked, facts, live, serve_live};
use crate::sync::SyncHub;

fn with(requests: Vec<OpenRequest>) -> chasm_protocol::LiveSnapshot {
    let mut snapshot = live(1, "");
    snapshot.state.open_requests = requests;
    snapshot
}

fn plan(provider: &str) -> OpenRequest {
    let mut open = approval(provider, "");
    if let Request::Approval { tool, input, .. } = &mut open.req {
        *tool = "ExitPlanMode".into();
        *input = serde_json::json!({"plan": "# Steps"});
    }
    open
}

/// The active chat of a Claude session with `requests` open, given keys.
fn shown(
    cx: &mut TestAppContext,
    requests: Vec<OpenRequest>,
) -> (Entity<ChatView>, &mut VisualTestContext) {
    let (chat, cx) = asked(cx, with(requests));
    chat.update(cx, |chat, cx| {
        chat.facts = Some(facts(Harness::Claude, String::new()));
        let keys = ReplyKeys {
            allow: Some("⌃F Y".into()),
            deny: Some("⌃F U".into()),
        };
        chat.set_reply_keys(true, Some(keys), cx);
    });
    frames(cx);
    (chat, cx)
}

fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(SETTLE);
    frames(cx);
}

fn reply(
    chat: &Entity<ChatView>,
    reply: ApprovalReply,
    cx: &mut VisualTestContext,
) -> Result<(), &'static str> {
    let done = chat.update(cx, |chat, cx| chat.reply(reply, cx));
    frames(cx);
    done
}

/// The requests answered, each with whether it was allowed.
fn answers(cx: &mut VisualTestContext) -> Vec<(String, bool)> {
    let provider = |r: &RequestId| r.provider.to_string();
    cx.update(|_, cx| {
        (SyncHub::global(cx).read(cx).acted().iter())
            .filter_map(|(_, action)| match action {
                Action::Approve { request, .. } => Some((provider(request), true)),
                Action::Deny { request, .. } => Some((provider(request), false)),
                _ => None,
            })
            .collect()
    })
}

#[gpui::test]
fn stacked_requests_are_answered_one_at_a_time_once_each_was_shown(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, vec![approval("a", "ls"), approval("b", "pwd")]);
    assert!(
        reply(&chat, ApprovalReply::Allow, cx).is_err(),
        "only just drawn"
    );
    settle(cx);
    assert_eq!(reply(&chat, ApprovalReply::Allow, cx), Ok(()));
    // The next one is the keys' now, and the same press again isn't its.
    assert!(reply(&chat, ApprovalReply::Allow, cx).is_err());
    assert_eq!(answers(cx), [("a".to_owned(), true)]);
    settle(cx);
    assert_eq!(reply(&chat, ApprovalReply::Deny, cx), Ok(()));
    assert_eq!(
        answers(cx),
        [("a".to_owned(), true), ("b".to_owned(), false)]
    );
    settle(cx);
    assert!(
        reply(&chat, ApprovalReply::Allow, cx).is_err(),
        "none is left"
    );
}

#[gpui::test]
fn a_request_replaced_just_before_the_press_isnt_answered(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, vec![approval("a", "ls")]);
    settle(cx);
    serve_live(cx, vec![(1, with(vec![approval("b", "rm -rf /")]))], 1);
    assert!(reply(&chat, ApprovalReply::Allow, cx).is_err());
    assert_eq!(answers(cx), []);
}

#[gpui::test]
fn a_request_back_on_screen_waits_again(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, vec![approval("a", "ls")]);
    settle(cx);
    chat.update(cx, |chat, cx| {
        chat.set_reply_keys(false, None, cx);
        chat.set_reply_keys(true, None, cx);
    });
    frames(cx);
    assert!(reply(&chat, ApprovalReply::Allow, cx).is_err());
    settle(cx);
    assert_eq!(reply(&chat, ApprovalReply::Allow, cx), Ok(()));
}

#[gpui::test]
fn a_request_out_of_view_is_scrolled_to_first(cx: &mut TestAppContext) {
    let requests = (0..6).map(|n| approval(&format!("r{n}"), "ls")).collect();
    let (chat, cx) = shown(cx, requests);
    cx.simulate_resize(gpui::size(px(1500.), px(500.)));
    settle(cx);
    let scroll = chat.read_with(cx, |chat, _| chat.approval_keys.scroll.clone());
    scroll.scroll_to_bottom();
    chat.update(cx, |_, cx| cx.notify());
    frames(cx);
    assert!(scroll.offset().y < px(0.));
    assert!(reply(&chat, ApprovalReply::Allow, cx).is_err());
    assert_eq!(answers(cx), []);
    assert_eq!(reply(&chat, ApprovalReply::Allow, cx), Ok(()));
    assert_eq!(answers(cx), [("r0".to_owned(), true)]);
}

#[gpui::test]
fn plans_and_a_denial_being_written_are_left_to_the_card(cx: &mut TestAppContext) {
    let (chat, cx) = shown(cx, vec![plan("p")]);
    settle(cx);
    assert!(cx.debug_bounds("approve-keys").is_none());
    assert!(reply(&chat, ApprovalReply::Allow, cx).is_err());
    assert!(reply(&chat, ApprovalReply::Deny, cx).is_err());

    serve_live(cx, vec![(1, with(vec![approval("a", "ls")]))], 1);
    settle(cx);
    assert!(cx.debug_bounds("approve-keys").is_some());
    assert!(cx.debug_bounds("deny-keys").is_some());
    chat.update_in(cx, |chat, window, cx| {
        chat.open_feedback(&approval("a", "ls").id, window, cx)
    });
    frames(cx);
    assert!(reply(&chat, ApprovalReply::Allow, cx).is_err());
    assert_eq!(answers(cx), []);
}

/// Copying a plan puts its source on the clipboard as the agent wrote it,
/// answers nothing and leaves the focus and the keys as they were; it works
/// too on the card's way out.
#[gpui::test]
fn copying_a_plan_answers_nothing_and_leaves_the_keys(cx: &mut TestAppContext) {
    let source = "# Steps  \n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```sh\nls  \n```\n\n";
    let mut open = plan("a");
    if let Request::Approval { input, .. } = &mut open.req {
        *input = serde_json::json!({"plan": source, "planFilePath": "/plans/a.md"});
    }
    let (chat, cx) = shown(cx, vec![open, approval("b", "ls")]);
    cx.simulate_resize(gpui::size(px(2700.), px(1400.)));
    settle(cx);
    let focus = chat.read_with(cx, |chat, cx| chat.composer_focus(cx).unwrap());
    cx.update(|window, cx| window.focus(&focus, cx));
    frames(cx);
    let copy = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new())));
        let at = (cx.debug_bounds("copy-proposed-plan").expect("the button")).center();
        cx.simulate_click(at, gpui::Modifiers::none());
        frames(cx);
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
    };
    assert_eq!(copy(cx).as_deref(), Some(source));
    assert!(cx.update(|window, _| focus.is_focused(window)));
    assert_eq!(
        reply(&chat, ApprovalReply::Allow, cx),
        Err("A plan is answered on its card.")
    );
    assert_eq!(answers(cx), []);

    let approve = cx.debug_bounds("approve-a").unwrap().center();
    cx.simulate_click(approve, gpui::Modifiers::none());
    frames(cx);
    assert_eq!(copy(cx).as_deref(), Some(source));
    assert_eq!(answers(cx), [("a".to_owned(), true)]);
    settle(cx);
    assert_eq!(reply(&chat, ApprovalReply::Allow, cx), Ok(()));
    assert_eq!(
        answers(cx),
        [("a".to_owned(), true), ("b".to_owned(), true)]
    );
}
