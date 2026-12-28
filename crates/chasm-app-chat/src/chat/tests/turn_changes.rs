//! What the card of a turn's files opens in the changes panel.

use std::cell::RefCell;
use std::rc::Rc;

use chasm_model::{ActionId, RunSeq, ToolKind, ToolOutcome, ToolResult, TurnId};
use chasm_protocol::{
    ChangeScope, ChangedFile, Changes, FetchBody, FetchReq, ProjectId, TimelineRow, WorktreeRef,
};

use super::*;
use crate::chat::OpenTurnChanges;

fn action(n: u32) -> ActionId {
    format!("{n:026}").parse().unwrap()
}

fn turn(n: u32) -> TurnId {
    TurnId { run: RunSeq(1), n }
}

fn prompt(pos: u64, of: u32, action: Option<ActionId>) -> TimelineRow {
    let mut row = reply(pos, "", ItemStatus::Complete);
    row.item.turn = Some(turn(of));
    row.item.body = ItemBody::UserMessage {
        text: "go on".into(),
        attachments: Vec::new(),
        action,
        source: None,
        steers: None,
    };
    row
}

fn edit(pos: u64, of: u32, path: &str) -> TimelineRow {
    let mut row = reply(pos, "", ItemStatus::Complete);
    row.item.turn = Some(turn(of));
    row.item.body = ItemBody::ToolCall {
        tool: ToolKind::Edit,
        name: "Edit".into(),
        input: serde_json::json!({
            "file_path": path, "old_string": "a", "new_string": "b"
        }),
        result: Some(ToolResult {
            outcome: ToolOutcome::Success,
            preview: String::new(),
            full: None,
            exit_code: None,
            patch: Vec::new(),
            images: Vec::new(),
        }),
        live_tail: None,
        ended_ms: None,
    };
    row
}

/// The turns asked about and not yet answered, by their prompt.
fn asked(cx: &mut VisualTestContext, from: usize) -> Vec<(chasm_protocol::FetchId, ActionId)> {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.read_with(cx, |hub, _| {
        (hub.asked().iter().skip(from))
            .filter_map(|(id, req)| match req {
                FetchReq::Changes {
                    scope: ChangeScope::Turn { prompt, .. },
                    ..
                } => Some((*id, *prompt)),
                _ => None,
            })
            .collect()
    })
}

/// A card opens the turn of its own prompt, whatever came after it, and
/// says nothing of the panel where chasmd can't show that turn.
#[gpui::test]
fn a_files_card_opens_its_own_turn_if_it_can_be_shown(cx: &mut TestAppContext) {
    let (chat, mut cx) = transcript(cx, live(1, ""), Vec::new());
    let cx = &mut cx;
    let worktree = WorktreeRef {
        project: ProjectId("p".into()),
        path: "/w".into(),
    };
    chat.update(cx, |chat, _| {
        let mut session = facts(chasm_model::Harness::Claude, "/w/sub".into());
        session.worktree = Some((worktree.clone(), None));
        chat.facts = Some(session);
    });
    let opened = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let opened = opened.clone();
        cx.subscribe(&chat, move |_, open: &OpenTurnChanges, _| {
            opened.borrow_mut().push((open.prompt, open.file.clone()));
        })
        .detach();
    });
    let rows = [
        prompt(1, 1, Some(action(1))),
        // Sent while the turn ran: it starts none.
        prompt(2, 1, Some(action(2))),
        edit(3, 1, "/w/sub/a.rs"),
        // The agent went on by itself.
        prompt(4, 2, None),
        edit(5, 2, "/w/sub/b.rs"),
        prompt(6, 3, Some(action(3))),
    ];
    for (seq, row) in rows.into_iter().enumerate() {
        timeline_delta(cx, seq as u64 + 1, upsert(row));
    }
    find::tests::frames(cx);
    // Both cards are of what the first prompt started.
    let first = asked(cx, 0);
    assert!(first.iter().all(|(_, p)| *p == action(1)), "{first:?}");
    let (last, _) = *first.last().expect("nothing was asked");
    assert!(cx.debug_bounds("show-changes").is_none());

    let answer = |id, changes: Changes, cx: &mut VisualTestContext| {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| {
            hub.answer(id, Ok(FetchBody::Changes { changes }), cx)
        });
        find::tests::frames(cx);
    };
    let listed = Changes {
        files: vec![ChangedFile {
            path: "sub/b.rs".into(),
            old_path: None,
            status: 'M',
            lines: Some((1, 1)),
            whitespace_only: false,
        }],
        ..Changes::default()
    };
    answer(last, listed, cx);
    let at = cx.debug_bounds("show-changes").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::none());
    find::tests::frames(cx);
    assert_eq!(opened.take(), [(action(1), None)]);
    let (shows, files) = chat.update(cx, |chat, cx| {
        let shows = chat.turn_shown(turn(2), cx).unwrap();
        let files = ["/w/sub/b.rs", "b.rs", "/w/sub/a.rs", "/elsewhere/b.rs"]
            .map(|path| chat.file_shown(&shows, path, cx));
        (shows, files)
    });
    assert_eq!(shows.prompt, action(1));
    let b = Some("sub/b.rs".to_owned());
    assert_eq!(files, [b.clone(), b, None, None]);

    // Asked again as another turn comes, the button stays until told that
    // the checkpoints are gone.
    let before = asked(cx, 0).len();
    timeline_delta(cx, 7, upsert(prompt(7, 4, Some(action(4)))));
    find::tests::frames(cx);
    let again = asked(cx, 0).split_off(before);
    assert!(!again.is_empty());
    assert!(cx.debug_bounds("show-changes").is_some());
    let gone = Changes {
        unavailable: Some("it was deleted".into()),
        ..Changes::default()
    };
    answer(again.last().unwrap().0, gone, cx);
    assert!(cx.debug_bounds("show-changes").is_none());
}
