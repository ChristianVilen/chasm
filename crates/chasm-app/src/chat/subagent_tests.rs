//! Opening a native subagent in the chat's pane: what it holds, what it
//! keeps through updates, and stopping one.

use chasm_model::{ScopeId, TaskId};
use chasm_protocol::Action;
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::ChatView;
use super::tests::{live, mount, serve_live, serve_timeline, session};
use crate::subagents::fixtures::{self, task_id, three};
use crate::sync::SyncHub;

/// A mounted chat of session 1 showing `scene`.
pub(super) fn shown(
    cx: &mut TestAppContext,
    scene: &fixtures::Scene,
) -> (Entity<ChatView>, VisualTestContext) {
    let (host, mut window_cx) = mount(cx);
    let cx = &mut window_cx;
    let chat = cx.update(|_, cx| host.read(cx).left.clone());
    serve_live(cx, vec![(1, scene.snapshot()), (2, live(1, ""))], 0);
    // Every view current, so actions can go.
    serve_timeline(cx, 1, scene.rows.clone());
    serve_timeline(cx, 2, Vec::new());
    (chat, window_cx)
}

/// How many leases hold subagent `task`'s scope.
pub(super) fn holders(cx: &mut VisualTestContext, task: &TaskId) -> usize {
    let topic = super::timeline(session(1), ScopeId::Agent { task: task.clone() });
    cx.update(|_, cx| SyncHub::global(cx).read(cx).holders(&topic))
}

fn open(chat: &Entity<ChatView>, task: &TaskId, cx: &mut VisualTestContext) {
    let task = task.clone();
    chat.update(cx, |chat, cx| chat.open_subagent(task, cx));
    cx.run_until_parked_with_frame();
}

fn opened(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<TaskId> {
    chat.read_with(cx, |chat, _| chat.subagent_open().cloned())
}

pub(super) fn acted(cx: &mut VisualTestContext) -> Vec<Action> {
    cx.update(|_, cx| {
        SyncHub::global(cx)
            .read(cx)
            .acted()
            .iter()
            .map(|(_, a)| a.clone())
            .collect()
    })
}

#[gpui::test]
fn opening_holds_its_scope_once_and_switching_lets_the_last_go(cx: &mut TestAppContext) {
    let (chat, mut cx) = shown(cx, &three());
    let cx = &mut cx;
    let (a, b) = (task_id("a"), task_id("b"));
    open(&chat, &a, cx);
    assert_eq!(opened(&chat, cx), Some(a.clone()));
    assert_eq!(holders(cx, &a), 1);
    // Again: nothing more is held.
    open(&chat, &a, cx);
    assert_eq!(holders(cx, &a), 1);
    open(&chat, &b, cx);
    assert_eq!(opened(&chat, cx), Some(b.clone()));
    assert_eq!((holders(cx, &a), holders(cx, &b)), (0, 1));
    chat.update_in(cx, |chat, window, cx| chat.close_subagent(window, cx));
    cx.run_until_parked_with_frame();
    assert_eq!(opened(&chat, cx), None);
    assert_eq!(holders(cx, &b), 0);
    // Nothing was asked of chasmd: no session, no side chat, no prompt.
    assert_eq!(acted(cx), Vec::<Action>::new());
}
