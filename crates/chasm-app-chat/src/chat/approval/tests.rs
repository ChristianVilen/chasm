use super::*;
use crate::{
    chat::{
        find,
        tests::{approval, ask_id, asked, facts, live, sent, text},
    },
    sync::SyncHub,
};
use gpui::{TestAppContext, VisualTestContext, px};

fn tool_approval(tool: &str, input: serde_json::Value) -> chasm_protocol::LiveSnapshot {
    let mut snapshot = live(1, "");
    snapshot.state.open_requests = vec![chasm_model::OpenRequest {
        id: ask_id(),
        req: chasm_model::Request::Approval {
            tool: tool.into(),
            input,
            item: None,
            always: None,
            options: None,
            subagent: None,
            flagged: None,
        },
        opened_ms: 0,
    }];
    snapshot
}

fn show_approval_as(
    chat: &Entity<ChatView>,
    harness: chasm_model::Harness,
    cx: &mut VisualTestContext,
) {
    chat.update(cx, |chat, cx| {
        chat.facts = Some(facts(harness, String::new()));
        cx.notify();
    });
    find::tests::frames(cx);
}

fn click_approval(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    find::tests::frames(cx);
}

fn denials(cx: &mut VisualTestContext) -> Vec<(RequestId, Option<String>)> {
    cx.update(|_, cx| {
        SyncHub::global(cx)
            .read(cx)
            .acted()
            .iter()
            .filter_map(|(_, action)| match action {
                chasm_protocol::Action::Deny {
                    request, message, ..
                } => Some((request.clone(), message.clone())),
                _ => None,
            })
            .collect()
    })
}

fn approvals(cx: &mut VisualTestContext) -> Vec<(RequestId, Option<chasm_model::AgentMode>)> {
    cx.update(|_, cx| {
        SyncHub::global(cx)
            .read(cx)
            .acted()
            .iter()
            .filter_map(|(_, action)| match action {
                chasm_protocol::Action::Approve { request, mode, .. } => {
                    Some((request.clone(), *mode))
                }
                _ => None,
            })
            .collect()
    })
}

/// A plan is approved with its edits made without asking, or with each
/// asked for; any other approval names no mode.
#[gpui::test]
fn a_plan_is_approved_auto_accepting_edits_or_asking_for_them(cx: &mut TestAppContext) {
    let plan = |provider: &str| chasm_model::OpenRequest {
        id: RequestId {
            provider: provider.into(),
            ..ask_id()
        },
        ..tool_approval("ExitPlanMode", serde_json::json!({"plan":"# Steps"}))
            .state
            .open_requests
            .remove(0)
    };
    let mut snapshot = live(1, "");
    snapshot.state.open_requests = vec![plan("ask-1"), plan("second"), approval("third", "ls")];
    let (chat, mut cx) = asked(cx, snapshot);
    let cx = &mut cx;
    cx.simulate_resize(gpui::size(px(2700.), px(1400.)));
    show_approval_as(&chat, chasm_model::Harness::Claude, cx);
    assert!(cx.debug_bounds("approve-asking-third").is_none());
    click_approval(cx, "approve-ask-1");
    click_approval(cx, "approve-asking-second");
    click_approval(cx, "approve-third");
    let id = |provider: &str| RequestId {
        provider: provider.into(),
        ..ask_id()
    };
    assert_eq!(
        approvals(cx),
        [
            (id("ask-1"), Some(chasm_model::AgentMode::AcceptEdits)),
            (id("second"), None),
            (id("third"), None),
        ]
    );
}

#[gpui::test]
fn approval_feedback_is_claude_only_and_escape_preserves_immediate_deny(cx: &mut TestAppContext) {
    use chasm_model::Harness;
    let (chat, mut cx) = asked(
        cx,
        tool_approval("ExitPlanMode", serde_json::json!({"plan":"# Steps"})),
    );
    let cx = &mut cx;
    for harness in [Harness::Codex, Harness::Agy, Harness::Pi] {
        show_approval_as(&chat, harness, cx);
        assert!(cx.debug_bounds("feedback-ask-1").is_none());
        assert!(cx.debug_bounds("deny-ask-1").is_some());
    }
    show_approval_as(&chat, Harness::Claude, cx);
    click_approval(cx, "feedback-ask-1");
    cx.simulate_input("discard");
    cx.simulate_keystrokes("escape");
    assert!(denials(cx).is_empty());
    assert!(chat.read_with(cx, |chat, _| chat.denial_feedback.is_empty()));
    click_approval(cx, "deny-ask-1");
    assert_eq!(denials(cx), [(ask_id(), None)]);
}

#[gpui::test]
fn approval_feedback_denies_only_its_request_and_leaves_the_draft(cx: &mut TestAppContext) {
    let mut snapshot = tool_approval("ExitPlanMode", serde_json::json!({"plan":"# Steps"}));
    snapshot
        .state
        .open_requests
        .push(approval("second", "echo ok"));
    snapshot.draft.text = "follow up".into();
    let (chat, mut cx) = asked(cx, snapshot);
    let cx = &mut cx;
    cx.simulate_resize(gpui::size(px(2700.), px(1000.)));
    show_approval_as(&chat, chasm_model::Harness::Claude, cx);
    click_approval(cx, "feedback-second");
    cx.simulate_input("  try again  ");
    cx.simulate_keystrokes("enter");
    assert_eq!(
        denials(cx),
        [(
            RequestId {
                provider: "second".into(),
                ..ask_id()
            },
            Some("try again".into())
        )]
    );
    assert_eq!(text(&chat, cx), "follow up");
    assert_eq!(sent(cx), 0);
}

#[gpui::test]
fn approval_feedback_survives_rejection(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(
        cx,
        tool_approval("ExitPlanMode", serde_json::json!({"plan":"# Steps"})),
    );
    let cx = &mut cx;
    show_approval_as(&chat, chasm_model::Harness::Claude, cx);
    click_approval(cx, "feedback-ask-1");
    cx.simulate_input("try again");
    cx.simulate_keystrokes("enter");
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| {
        let action_id = hub
            .acted()
            .iter()
            .find(|(_, a)| matches!(a, chasm_protocol::Action::Deny { .. }))
            .unwrap()
            .0;
        hub.apply_events(
            vec![chasm_client::Event::Ack {
                action_id,
                result: chasm_protocol::ActResult::Rejected {
                    reason: chasm_protocol::Rejection::RunUnavailable {},
                },
            }],
            cx,
        );
    });
    find::tests::frames(cx);
    chat.read_with(cx, |chat, cx| {
        assert_eq!(
            chat.denial_feedback
                .get(&ask_id())
                .map(|e| e.read(cx).text()),
            Some("try again")
        )
    });
    click_approval(cx, "submit-feedback-ask-1");
    assert_eq!(
        denials(cx),
        vec![(ask_id(), Some("try again".to_owned())); 2]
    );
}

#[gpui::test]
fn approval_feedback_requires_text_for_both_enter_and_click(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, tool_approval("Read", serde_json::json!({})));
    let cx = &mut cx;
    show_approval_as(&chat, chasm_model::Harness::Claude, cx);
    click_approval(cx, "feedback-ask-1");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("   ");
    cx.simulate_keystrokes("enter");
    click_approval(cx, "submit-feedback-ask-1");
    assert!(denials(cx).is_empty());
    cx.simulate_input("revise");
    click_approval(cx, "submit-feedback-ask-1");
    assert_eq!(denials(cx), [(ask_id(), Some("revise".into()))]);
}

fn copy_review(cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| selectable::init(cx));
    cx.simulate_resize(gpui::size(px(2700.), px(900.)));
    find::tests::frames(cx);
    let at = cx.debug_bounds("approval-rich").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    cx.simulate_keystrokes(chasm_editor::secondary!("c"));
    cx.update(|_, cx| {
        cx.read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|c| c.text())
    })
    .unwrap()
}

#[gpui::test]
fn plan_approval_renders_markdown_and_keeps_the_path_and_permissions(cx: &mut TestAppContext) {
    let snapshot = tool_approval(
        "ExitPlanMode",
        serde_json::json!({
            "plan": "# Steps\n\nRead **this** file.",
            "planFilePath": "/plans/example.md",
            "allowedPrompts": [{"tool":"Bash"}]
        }),
    );
    let (chat, mut cx) = asked(cx, snapshot);
    let cx = &mut cx;
    show_approval_as(&chat, chasm_model::Harness::Claude, cx);
    let text = copy_review(cx);
    assert!(
        text.contains("Steps") && text.contains("Read this file."),
        "{text}"
    );
    assert!(!text.contains('#'));
    assert!(
        text.contains("Plan file") && text.contains("/plans/example.md"),
        "{text}"
    );
    assert!(text.contains("allowedPrompts") && text.contains("Bash"));
}

#[gpui::test]
fn mcp_approval_lists_arguments_with_literal_lines(cx: &mut TestAppContext) {
    let name = "mcp__claude_ai_github__list_issues";
    assert_eq!(
        rows::mcp_title(name).as_deref(),
        Some("github · list issues")
    );
    let snapshot = tool_approval(
        name,
        serde_json::json!({
            "query": "first\nsecond", "filter": {"open":true},
            "force": false, "flag": "false", "count": "42", "empty": "", "list": "[1]"
        }),
    );
    let (_, mut cx) = asked(cx, snapshot);
    let cx = &mut cx;
    let text = copy_review(cx);
    for value in ["false", r#""false""#, r#""42""#, r#""""#, r#""[1]""#] {
        assert!(text.lines().any(|line| line == value), "{value} in {text}");
    }
    assert!(
        text.contains("query") && text.contains("first\nsecond"),
        "{text}"
    );
    assert!(
        text.contains("filter") && text.contains(r#"{"open":true}"#),
        "{text}"
    );
}
