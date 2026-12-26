//! Copying the last command: which reply's block is taken, from which
//! agent, and that the key works in a composer and a terminal alike.

use chasm_client::Event;
use chasm_model::{Item, ItemBody, ItemId, ItemStatus, ScopeId};
use chasm_protocol::{
    ItemRev, PageCursor, ServerMsg, SubId, TimelinePos, TimelineRow, TopicSnapshot,
};
use gpui::{TestAppContext, VisualTestContext};

use super::approval_tests::{beside_one_agent, press, select, settle, shown};
use super::tests::id;
use super::*;

pub(super) fn row(pos: u64, status: ItemStatus, body: ItemBody) -> TimelineRow {
    TimelineRow {
        pos: TimelinePos(pos),
        rev: ItemRev { epoch: 1, n: 1 },
        item: Item {
            id: ItemId::user(&format!("i{pos}")),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status,
            at_ms: 0,
            body,
        },
        text_total: None,
    }
}

pub(super) fn reply(pos: u64, text: &str) -> TimelineRow {
    let body = ItemBody::AssistantText {
        text: text.into(),
        resume_at: None,
    };
    row(pos, ItemStatus::Complete, body)
}

pub(super) fn prompt(pos: u64, text: &str) -> TimelineRow {
    let body = ItemBody::UserMessage {
        text: text.into(),
        action: None,
        attachments: Vec::new(),
        source: None,
        steers: None,
    };
    row(pos, ItemStatus::Complete, body)
}

fn sh(command: &str) -> String {
    format!("Run:\n\n```sh\n{command}\n```\n\nThen go on.")
}

fn older(before: Option<u64>) -> Option<PageCursor> {
    before.map(|before| PageCursor {
        epoch: 1,
        before: TimelinePos(before),
    })
}

fn sub(n: u8) -> SubId {
    SubId(1200 + u32::from(n))
}

fn apply(cx: &mut VisualTestContext, n: u8, msgs: Vec<ServerMsg>) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let topic = crate::chat::timeline(id(n), ScopeId::Main {});
    let handle = hub.read_with(cx, |hub, _| hub.handle(&topic).unwrap());
    let events = (msgs.into_iter())
        .flat_map(|msg| {
            let begins = matches!(msg, ServerMsg::Snapshot { .. });
            let sub = sub(n);
            let start = begins.then_some(Event::Resubscribed { handle, sub });
            start.into_iter().chain([Event::Topic { handle, msg }])
        })
        .collect();
    hub.update(cx, |hub, cx| hub.apply_events(events, cx));
    settle(cx);
}

/// Serves agent `n`'s transcript: `rows`, with earlier ones before `before`.
pub(super) fn serve(
    cx: &mut VisualTestContext,
    n: u8,
    rows: Vec<TimelineRow>,
    before: Option<u64>,
) {
    let body = TopicSnapshot::Timeline {
        len: rows.len() as u64 + before.unwrap_or(0),
        rows,
        older: older(before),
    };
    let sub = sub(n);
    apply(cx, n, vec![ServerMsg::Snapshot { sub, seq: 0, body }]);
}

fn copy(cx: &mut VisualTestContext) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    press(cx, "ctrl-y");
}

fn clipboard(cx: &mut VisualTestContext) -> String {
    let item = cx.read_from_clipboard();
    item.and_then(|item| item.text()).unwrap_or_default()
}

fn hint(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |s, _| {
        s.hint.as_ref().map(|h| h.0.to_string()).unwrap_or_default()
    })
}

#[gpui::test]
fn from_the_composer_the_newest_reply_with_a_command_is_copied(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 1, &[]);
    let unfinished = ItemBody::AssistantText {
        text: "```sh\nrm -rf bui".into(),
        resume_at: None,
    };
    let rows = vec![
        reply(0, &sh("old")),
        reply(1, &sh("cd ~/code &&\n  just install")),
        prompt(2, &sh("mine")),
        reply(3, "No.\n\n```rust\nfn main() {}\n```"),
        row(4, ItemStatus::Streaming, unfinished),
    ];
    serve(cx, 0, rows, None);
    let chat = shell.read_with(cx, |shell, _| shell.slots[&id(1)].chat.clone().unwrap());
    let focus = chat.read_with(cx, |chat, cx| chat.composer_focus(cx).unwrap());
    cx.update(|window, cx| window.focus(&focus, cx));
    copy(cx);
    assert_eq!(clipboard(cx), "cd ~/code &&\n  just install");
    assert_eq!(hint(&shell, cx), "Copied cd ~/code &&");
    assert!(cx.update(|window, _| focus.is_focused(window)));
}

#[gpui::test]
fn a_command_on_a_page_not_loaded_is_found(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 1, &[]);
    serve(cx, 0, vec![reply(9, "Yes.")], Some(9));
    copy(cx);
    assert_eq!(clipboard(cx), "before");
    assert_eq!(hint(&shell, cx), "");
    let long = format!("echo {}", "x".repeat(80));
    let page = |seq, rows, before| ServerMsg::PageAdded {
        sub: sub(0),
        seq,
        rows,
        older: older(before),
    };
    apply(cx, 0, vec![page(1, vec![reply(6, "Hm.")], Some(6))]);
    assert_eq!(clipboard(cx), "before");
    apply(cx, 0, vec![page(2, vec![reply(3, &sh(&long))], Some(3))]);
    assert_eq!(clipboard(cx), long);
    assert_eq!(hint(&shell, cx), format!("Copied echo {}…", "x".repeat(55)));
}

#[gpui::test]
fn a_chat_without_a_command_says_so(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 1, &[]);
    serve(cx, 0, vec![reply(0, "```\noutput\n```")], None);
    copy(cx);
    assert_eq!(clipboard(cx), "before");
    assert_eq!(hint(&shell, cx), "No command in this chat");
}

#[gpui::test]
fn from_a_terminal_the_only_agent_in_view_is_copied_from(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    serve(cx, 0, vec![reply(0, &sh("zero"))], None);
    serve(cx, 1, vec![reply(0, &sh("one"))], None);
    copy(cx);
    assert_eq!(clipboard(cx), "before");
    let several = "Several agents are in view. Select one first.";
    assert_eq!(hint(&shell, cx), several);
    // A zoomed terminal hides them both.
    select(cx, 1, 3, true);
    settle(cx);
    copy(cx);
    assert_eq!(clipboard(cx), "before");
    assert_eq!(hint(&shell, cx), "No agent is in view.");
}

#[gpui::test]
fn from_a_terminal_beside_one_agent_its_command_is_copied(cx: &mut TestAppContext) {
    let (shell, cx) = shown(cx, 3, &[]);
    serve(cx, 1, vec![reply(0, &sh("one"))], None);
    beside_one_agent(cx, 1);
    settle(cx);
    let focused = cx.update(|window, cx| window.focused(cx));
    copy(cx);
    assert_eq!(clipboard(cx), "one");
    assert_eq!(hint(&shell, cx), "Copied one");
    assert_eq!(cx.update(|window, cx| window.focused(cx)), focused);
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.selected(), Some(Selection::Terminal(id(9))))
    });
}
