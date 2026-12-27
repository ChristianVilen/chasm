//! A `#` in the composer: the list of chats and worktrees it opens, and
//! that it never changes or holds up a `#` that is text.

use chasm_client::Event;
use chasm_protocol::{
    Key, Op, ProjectId, Row, ServerMsg, SessionStatus, SubId, Topic, WorktreeRef,
};

use super::*;
use crate::sidebar::model::tests::{project, worktree};

/// `chat(n)`, titled `title`, of project acme.
fn chat(n: u8, title: &str) -> Row {
    let row = crate::sidebar::model::tests::session(
        n,
        "/code/acme",
        Some("acme"),
        SessionStatus::Idle {},
    );
    let Row::Session(mut s) = row else {
        unreachable!()
    };
    s.id = session(n);
    s.title = Some(title.into());
    s.last_activity_ms = i64::from(100 - n);
    s.worktree = Some(WorktreeRef {
        project: ProjectId("acme".into()),
        path: "/code/acme".into(),
    });
    Row::Session(s)
}

fn index(rows: Vec<Row>, seq: u64, cx: &mut VisualTestContext) {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    let handle = hub.read_with(cx, |hub, _| hub.handle(&Topic::Index {}).unwrap());
    let msg = ServerMsg::Delta {
        sub: SubId(99),
        seq,
        ops: (rows.into_iter())
            .map(|r| Op::Upsert(Box::new(r)))
            .collect(),
    };
    hub.update(cx, |hub, cx| {
        hub.apply_events(vec![Event::Topic { handle, msg }], cx)
    });
    cx.run_until_parked();
}

fn listing(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext) {
    let (view, cx) = asked(cx, commanding());
    serve(cx);
    (view, cx)
}

fn serve(cx: &mut VisualTestContext) {
    let rows = vec![
        project("acme", "acme", "/code/acme"),
        worktree("acme", "/code/acme", Some("main"), true),
        chat(1, "This one"),
        chat(2, "Fix #123 in login"),
        chat(3, "Review the parser"),
    ];
    index(rows, 1, cx);
}

const NONE: [String; 0] = [];

#[gpui::test]
fn a_hash_lists_chats_and_worktrees_and_the_one_moved_to_goes_in(cx: &mut TestAppContext) {
    let (view, cx) = listing(cx);
    cx.simulate_input("ask #");
    assert_eq!(
        menu(&view, cx),
        ["Fix #123 in login", "Review the parser", "main"]
    );
    cx.simulate_input("rev");
    assert_eq!(menu(&view, cx), ["Review the parser"]);
    cx.simulate_keystrokes("down");
    assert_eq!(menu(&view, cx), ["[Review the parser]"]);
    cx.simulate_keystrokes("enter");
    let mention = chasm_model::session_mention(session(3));
    assert_eq!(text(&view, cx), format!("ask {mention} "));
    assert_eq!(sent(cx), 0);
    assert_eq!(menu(&view, cx), NONE);
    let chips = editor_chips(&view, cx);
    assert_eq!(chips.len(), 1);
    assert_eq!(
        chips[0].icon.as_deref(),
        Some(crate::icons::Icon::Agent.path())
    );
    // Tab takes the first without moving to it, and ↑ starts at the last.
    cx.simulate_input("#main");
    cx.simulate_keystrokes("tab");
    assert_eq!(editor_chips(&view, cx).len(), 2);
    cx.simulate_input("#");
    cx.simulate_keystrokes("up");
    assert_eq!(
        menu(&view, cx),
        ["Fix #123 in login", "Review the parser", "[main]"]
    );
    // Typing on starts over.
    cx.simulate_input("1");
    assert_eq!(menu(&view, cx), ["Fix #123 in login"]);
}

#[gpui::test]
fn enter_sends_a_hash_as_typed_while_its_list_shows(cx: &mut TestAppContext) {
    let (view, cx) = listing(cx);
    cx.simulate_input("fixes #123");
    assert_eq!(menu(&view, cx), ["Fix #123 in login"]);
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&view, cx), "");
    let prompts: Vec<_> = cx.update(|_, cx| {
        (Actions::global(cx).read(cx).prompts.all(session(1)))
            .map(|p| p.text.clone())
            .collect()
    });
    assert_eq!(prompts, ["fixes #123"]);
}

#[gpui::test]
fn a_hash_that_names_nothing_opens_no_list(cx: &mut TestAppContext) {
    let (view, cx) = listing(cx);
    for typed in [
        "#1 priority",
        "color #fff",
        "# Heading",
        "## Heading",
        "a#fix",
        "https://a.b/#fix",
        "`#fix",
        "`x #fix",
    ] {
        cx.simulate_input(typed);
        assert_eq!(menu(&view, cx), NONE, "{typed}");
        assert_eq!(text(&view, cx), typed);
        assert!(!view.read_with(cx, |c, _| c.completing.showing()));
        cx.simulate_keystrokes(chasm_editor::secondary!("a backspace"));
    }
    // Nor does a pasted one, or the caret put in one.
    view.update_in(cx, |view, window, cx| {
        view.editor
            .update(cx, |e, cx| e.paste_text("see #fix", window, cx));
    });
    cx.run_until_parked();
    assert_eq!(menu(&view, cx), NONE);
    cx.simulate_keystrokes("left");
    assert_eq!(menu(&view, cx), NONE);
}

#[gpui::test]
fn escape_closes_the_list_for_the_word(cx: &mut TestAppContext) {
    let (view, cx) = listing(cx);
    cx.simulate_input("#");
    assert_eq!(menu(&view, cx).len(), 3);
    cx.simulate_keystrokes("escape");
    cx.simulate_input("rev");
    assert_eq!(menu(&view, cx), NONE);
    assert_eq!(text(&view, cx), "#rev");
}

#[gpui::test]
fn the_list_keeps_its_order_while_agents_work(cx: &mut TestAppContext) {
    let (view, cx) = listing(cx);
    cx.simulate_input("#");
    cx.simulate_keystrokes("down");
    let Row::Session(mut s) = chat(3, "Review the parser") else {
        unreachable!()
    };
    s.last_activity_ms = 1_000;
    assert_eq!(Row::Session(s.clone()).key(), Key::Session { id: s.id });
    index(vec![Row::Session(s)], 2, cx);
    assert_eq!(
        menu(&view, cx),
        ["[Fix #123 in login]", "Review the parser", "main"]
    );
}

#[gpui::test]
fn an_answer_refers_to_a_chat_as_a_prompt_does(cx: &mut TestAppContext) {
    let (view, cx) = form_over(cx, "");
    serve(cx);
    cx.simulate_input("as in #rev");
    assert_eq!(menu(&view, cx), ["Review the parser"]);
    cx.simulate_keystrokes("down enter");
    let mention = chasm_model::session_mention(session(3));
    assert_eq!(own(&view, 0, cx), format!("as in {mention} "));
    view.read_with(cx, |view, _| {
        assert_eq!(view.answering, Some((ask_id(), 0)))
    });
    // Enter with no row moved to answers.
    cx.simulate_input("#1");
    assert_eq!(menu(&view, cx), ["Fix #123 in login"]);
    cx.simulate_keystrokes("enter");
    assert_eq!(own(&view, 0, cx), format!("as in {mention} #1"));
    assert_eq!(text(&view, cx), "");
}
