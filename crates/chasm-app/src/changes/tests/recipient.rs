//! Who gets the comments: the menu that picks, and what becomes of them on
//! the way.

use chasm_model::Harness;
use chasm_protocol::{Action, Created, Rejection};

use super::super::recipient::{Chat, Goes, Offered, SendTo};
use super::*;
use crate::icons::Icon;

fn sid(n: u8) -> SessionId {
    format!("{n:026}").parse().unwrap()
}

pub(super) fn chat(n: u8, title: &str) -> Chat {
    Chat {
        to: Recipient {
            id: sid(n),
            title: title.into(),
            working: false,
            harness: Some(Harness::Claude),
        },
        glyph: (Icon::StatusIdle, style::faint()),
        detail: "5m".into(),
        worker: false,
    }
}

fn offer(view: &Entity<ChangesView>, chats: Vec<Chat>, cx: &mut VisualTestContext) {
    let new = Some(Harness::Claude);
    view.update(cx, |view, cx| view.set_offered(Offered { chats, new }, cx));
    cx.run_until_parked();
}

/// A comment, "saved", on a worktree with the chats 1, the one the panel is
/// aimed at, 2 and 3.
fn three(cx: &mut TestAppContext) -> (Entity<ChangesView>, &mut VisualTestContext) {
    cx.update(chasm_ui::menu::init);
    let (view, cx) = commented(cx);
    offer(
        &view,
        vec![chat(1, "agent"), chat(2, "two"), chat(3, "three")],
        cx,
    );
    (view, cx)
}

/// The same where no chat works.
fn empty(cx: &mut TestAppContext) -> (Entity<ChangesView>, &mut VisualTestContext) {
    let (view, cx) = three(cx);
    view.update(cx, |view, cx| view.set_target(Some(worktree()), None, cx));
    offer(&view, Vec::new(), cx);
    (view, cx)
}

/// Types `text` into the box of a comment on a line of a file.
pub(crate) fn write_comment(view: &Entity<ChangesView>, text: &str, cx: &mut VisualTestContext) {
    let editor = view.update(cx, |view, _| {
        view.drafting.get_or_insert_with(|| Drafting {
            path: "a.txt".into(),
            old_path: None,
            anchor: Anchor {
                side: None,
                first: (None, None),
                last: (None, None),
                lines: Vec::new(),
                range: "1".into(),
                excerpt: Vec::new(),
            },
            press: (None, None),
            edit: None,
            scope: "the branch's changes".into(),
            home: None,
            lost: false,
        });
        view.editor()
    });
    editor.update_in(cx, |editor, window, cx| {
        gpui::EntityInputHandler::replace_text_in_range(editor, None, text, window, cx)
    });
    cx.run_until_parked();
}

/// Saves a comment on `view`'s worktree, without a diff to write it on.
pub(crate) fn save_comment(view: &Entity<ChangesView>, text: &str, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.next_id += 1;
        let comment = Comment {
            id: view.next_id,
            scope: "the branch's changes".into(),
            path: "a.txt".into(),
            old_path: None,
            anchor: Anchor {
                side: None,
                first: (None, None),
                last: (None, None),
                lines: Vec::new(),
                range: "1".into(),
                excerpt: Vec::new(),
            },
            text: text.into(),
            home: None,
            lost: false,
            left_out: false,
        };
        let worktree = view.worktree.clone().unwrap();
        view.comments.entry(worktree).or_default().push(comment);
        cx.notify();
    });
    cx.run_until_parked();
}

/// Who gets them, by name.
pub(crate) fn goes_to(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| view.goes().map(|g| g.name().to_owned()))
}

/// The titles the menu would list, and whether each can be picked.
pub(crate) fn listed_now(
    view: &Entity<ChangesView>,
    cx: &mut VisualTestContext,
) -> Vec<(String, bool)> {
    view.read_with(cx, |view, _| {
        (view.recipient_items(&view.recipients.offered).iter())
            .filter(|i| i.action.is_some() || i.heading)
            .map(|i| (i.label.to_string(), i.enabled))
            .collect()
    })
}

fn started(cx: &mut VisualTestContext) -> Vec<ActionId> {
    cx.update(|_, cx| {
        (SyncHub::global(cx).read(cx).acted().iter())
            .filter(|(_, a)| {
                matches!(a, Action::NewSession { cwd, last_picked: true, parent: None, .. }
                    if *cwd == worktree().path)
            })
            .map(|(id, _)| *id)
            .collect()
    })
}

fn done(created: Option<SessionId>) -> ActResult {
    ActResult::Done {
        created: created.map(|session| Created::Session { session }),
        draft_rev: None,
    }
}

fn refused() -> ActResult {
    ActResult::Rejected {
        reason: Rejection::RunUnavailable {},
    }
}

fn menu_open(view: &Entity<ChangesView>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |view, _| view.recipients.menu.is_some())
}

#[gpui::test]
fn a_chat_picked_by_key_gets_one_comment_and_then_the_rest(cx: &mut TestAppContext) {
    let (view, cx) = three(cx);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("agent"));
    cx.simulate_keystrokes("s");
    assert!(menu_open(&view, cx));
    // It opens on the one marked.
    cx.simulate_keystrokes("down enter");
    assert!(!menu_open(&view, cx));
    assert_eq!(goes_to(&view, cx).as_deref(), Some("two"));
    assert!(prompts(cx).is_empty(), "picking sends nothing");
    assert!(cx.update(|window, cx| view.read(cx).focus.is_focused(window)));

    // Another chat being selected leaves the pick.
    let other = Recipient {
        id: sid(3),
        ..recipient(false)
    };
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(other), cx)
    });
    write(&view, 2, "now", cx);
    cx.simulate_keystrokes(SEND_COMMENT);
    let sent = prompts(cx);
    assert_eq!((sent.len(), sent[0].1), (1, sid(2)));
    ack(sent[0].0, done(None), cx);
    idle(sid(2), cx);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("two"));

    cx.simulate_keystrokes(SEND_COMMENT);
    let sent = prompts(cx);
    assert_eq!((sent.len(), sent[1].1), (2, sid(2)));
    assert!(sent[1].2.contains("saved"));
    ack(sent[1].0, done(None), cx);
    // Sent, the pick is over.
    save_comment(&view, "later", cx);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("agent"));
}

#[gpui::test]
fn a_refused_send_keeps_the_comments_and_the_pick(cx: &mut TestAppContext) {
    let (view, cx) = three(cx);
    cx.simulate_keystrokes("s down down enter");
    cx.simulate_keystrokes(SEND_COMMENT);
    cx.simulate_keystrokes(SEND_COMMENT);
    let sent = prompts(cx);
    assert_eq!((sent.len(), sent[0].1), (1, sid(3)));
    ack(sent[0].0, refused(), cx);
    assert_eq!(saved(&view, cx), ["saved"]);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("three"));
}

#[gpui::test]
fn a_chat_that_goes_while_the_menu_is_open_cant_be_picked(cx: &mut TestAppContext) {
    let (view, cx) = three(cx);
    cx.simulate_keystrokes("s down enter s");
    offer(&view, vec![chat(1, "agent"), chat(3, "three")], cx);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("agent"));
    // Its row stays, so the keys are still on it and pick nothing.
    cx.simulate_keystrokes("enter");
    assert!(menu_open(&view, cx));
    view.read_with(cx, |view, _| {
        let items = view.recipient_items(view.recipients.menu.as_ref().unwrap());
        assert_eq!(items[1].label, "two");
        assert!(!items[1].enabled && !items[1].checked && items[0].checked);
        // Every chat, gone or not, and the new one show their agent's icon.
        assert!((items.iter()).all(|i| i.action.is_none() || i.mark.is_some()));
    });
    cx.simulate_keystrokes("down enter");
    assert_eq!(goes_to(&view, cx).as_deref(), Some("three"));
}

#[gpui::test]
fn each_worktree_keeps_its_pick_and_comments(cx: &mut TestAppContext) {
    let (view, cx) = three(cx);
    cx.simulate_keystrokes("s down enter s");
    let other = WorktreeRef {
        path: "/w2".into(),
        ..worktree()
    };
    view.update(cx, |view, cx| {
        view.set_target(Some(other), Some(recipient(false)), cx);
    });
    assert!(!menu_open(&view, cx));
    offer(&view, vec![chat(1, "agent"), chat(2, "two")], cx);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("agent"));
    view.update(cx, |view, cx| {
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
    });
    assert_eq!(goes_to(&view, cx).as_deref(), Some("two"));
    assert_eq!(saved(&view, cx), ["saved"]);
}

#[gpui::test]
fn workers_come_after_the_users_own_chats(cx: &mut TestAppContext) {
    let (view, cx) = three(cx);
    let worker = Chat {
        worker: true,
        ..chat(2, "two")
    };
    offer(
        &view,
        vec![chat(1, "agent"), worker.clone(), chat(3, "three")],
        cx,
    );
    let titles = |cx: &mut VisualTestContext| {
        let rows = listed_now(&view, cx).into_iter();
        rows.map(|(title, _)| title).collect::<Vec<_>>()
    };
    assert_eq!(
        titles(cx),
        [
            "agent",
            "three",
            "Started by other chats",
            "two",
            "New chat"
        ]
    );
    // Alone, they need no heading.
    offer(&view, vec![worker], cx);
    assert_eq!(titles(cx), ["two", "New chat"]);
}

#[gpui::test]
fn with_no_chat_the_comments_start_one(cx: &mut TestAppContext) {
    let (view, cx) = empty(cx);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("New chat"));
    cx.simulate_keystrokes("s");
    assert!(!menu_open(&view, cx), "there is nothing to choose");
    let button = cx.debug_bounds("changes-send").unwrap().center();
    cx.simulate_click(button, gpui::Modifiers::default());
    // Another comment written meanwhile waits for the first ones.
    save_comment(&view, "more", cx);
    cx.simulate_keystrokes(SEND_COMMENT);
    let start = started(cx);
    assert_eq!(start.len(), 1);
    assert!(prompts(cx).is_empty());

    ack(start[0], done(Some(sid(7))), cx);
    let sent = prompts(cx);
    assert_eq!((sent.len(), sent[0].1), (1, sid(7)));
    assert!(sent[0].2.contains("saved") && !sent[0].2.contains("more"));
    ack(sent[0].0, done(None), cx);
    assert_eq!(saved(&view, cx), ["more"]);
    assert_eq!(
        outcome(&view, cx),
        Some(("Sent 1 comment to a new chat.".into(), true))
    );
    assert_eq!((started(cx).len(), prompts(cx).len()), (1, 1));
}

#[gpui::test]
fn one_comment_alone_starts_a_chat_too(cx: &mut TestAppContext) {
    let (view, cx) = empty(cx);
    write(&view, 2, "now", cx);
    cx.simulate_keystrokes(SEND_COMMENT);
    assert_eq!(saved(&view, cx), ["saved"]);
    ack(started(cx)[0], done(Some(sid(7))), cx);
    let sent = prompts(cx);
    assert!(sent[0].2.contains("now") && !sent[0].2.contains("saved"));
    ack(sent[0].0, done(None), cx);
    // The rest go to the same chat, not to a second new one.
    offer(&view, vec![chat(5, "five"), chat(7, "seven")], cx);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("seven"));
}

#[gpui::test]
fn a_chat_that_doesnt_start_loses_no_comment(cx: &mut TestAppContext) {
    let (view, cx) = empty(cx);
    for (n, result) in [refused(), done(None)].into_iter().enumerate() {
        cx.simulate_keystrokes(SEND_COMMENT);
        assert!(saved(&view, cx).is_empty());
        ack(started(cx)[n], result, cx);
        assert_eq!(saved(&view, cx), ["saved"]);
        assert_eq!(outcome(&view, cx).map(|o| o.1), Some(false));
        assert_eq!(goes_to(&view, cx).as_deref(), Some("New chat"));
    }
    assert!(prompts(cx).is_empty());
}

#[gpui::test]
fn a_new_chat_that_refuses_its_first_prompt_gets_the_next_send(cx: &mut TestAppContext) {
    let (view, cx) = empty(cx);
    cx.simulate_keystrokes(SEND_COMMENT);
    ack(started(cx)[0], done(Some(sid(7))), cx);
    offer(&view, vec![chat(5, "five"), chat(7, "seven")], cx);
    ack(prompts(cx)[0].0, refused(), cx);
    assert_eq!(saved(&view, cx), ["saved"]);
    assert_eq!(goes_to(&view, cx).as_deref(), Some("seven"));
    cx.simulate_keystrokes(SEND_COMMENT);
    let sent = prompts(cx);
    assert_eq!((started(cx).len(), sent.len(), sent[1].1), (1, 2, sid(7)));
}

/// A restart while the chat starts keeps the comments, which that chat was
/// never sent, and one after keeps who was picked.
#[gpui::test]
fn a_restart_keeps_what_wasnt_sent_and_the_pick(cx: &mut TestAppContext) {
    let (view, cx) = three(cx);
    cx.simulate_keystrokes("s up enter");
    view.read_with(cx, |view, _| {
        assert_eq!(view.goes(), Some(Goes::New(Harness::Claude)));
        assert_eq!(view.picked_recipients(), [(worktree(), SendTo::New)]);
    });
    cx.simulate_keystrokes(SEND_COMMENT);
    assert!(saved(&view, cx).is_empty());
    let kept = view.read_with(cx, |view, cx| view.kept_comments(true, cx).unwrap());
    let json = serde_json::to_vec(&kept).unwrap();
    let next = cx.update(|_, cx| cx.new(|cx| ChangesView::new(Actions::global(cx), cx)));
    next.update(cx, |view, cx| {
        view.restore_comments(serde_json::from_slice(&json).unwrap(), cx);
        view.set_target(Some(worktree()), Some(recipient(false)), cx);
        assert_eq!(view.pending()[0].text, "saved");
        assert_eq!(view.picked_recipients(), [(worktree(), SendTo::New)]);
    });
}
