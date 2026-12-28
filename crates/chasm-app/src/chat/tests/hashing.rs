//! An `@` and a `#` in the composer: the chats and worktrees an `@` lists
//! after the files, the pull requests and issues a `#` does, and that its
//! list never changes or holds up a `#` that is text.

use chasm_client::Event;
use chasm_model::config::GithubLevel;
use chasm_protocol::{
    FetchBody, FetchError, FetchId, FetchReq, GithubReference, Op, PrState, ProjectGithub,
    ProjectId, Row, ServerMsg, SessionStatus, SubId, Topic, WorktreeRef,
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
    cx.run_until_parked_with_frame();
}

fn listing(cx: &mut TestAppContext) -> (Entity<ChatView>, VisualTestContext) {
    let (view, mut window_cx) = asked(cx, commanding());
    let cx = &mut window_cx;
    serve(cx);
    (view, window_cx)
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
fn enter_right_after_a_key_chooses_what_the_text_finds(cx: &mut TestAppContext) {
    let (view, mut cx) = listing(cx);
    let cx = &mut cx;
    // More than are searched on the main thread.
    let mut files: Vec<String> = (0..5_001).map(|n| format!("f{n}.rs")).collect();
    files.push("target.rs".into());
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let _dir = in_files(&view, &files, cx);
    cx.simulate_input("@");
    cx.simulate_keystrokes("backspace");
    // No search answers between these keys: first with no list yet, then
    // with one for what was typed before.
    cx.simulate_keystrokes("@ t a r enter");
    assert_eq!(text(&view, cx), "@target.rs ");
    cx.simulate_input("@f1");
    assert_eq!(menu(&view, cx)[0], "[f1.rs]");
    cx.simulate_keystrokes("2 3 tab");
    assert_eq!(text(&view, cx), "@target.rs @f123.rs ");
    // Nothing found, Enter sends as it does once that shows.
    cx.simulate_input("@f1");
    cx.simulate_keystrokes("z z enter");
    assert_eq!(text(&view, cx), "");
    assert_eq!(sent(cx), 1);
}

#[gpui::test]
fn files_come_before_chats_and_worktrees_and_enter_takes_the_first(cx: &mut TestAppContext) {
    let (view, mut cx) = listing(cx);
    let cx = &mut cx;
    let files = [
        "login/a.rs",
        "login/b.rs",
        "login/c.rs",
        "login/d.rs",
        "login.rs",
        "parser.rs",
    ];
    let _dir = in_files(&view, &files, cx);
    let headings = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            (view.completing.entries.iter().enumerate())
                .filter_map(|(n, e)| Some((n, e.heading.as_ref()?.text.clone())))
                .collect::<Vec<_>>()
        })
    };
    let at = |n: usize, text: &str| (n, text.to_owned());
    cx.simulate_input("@");
    assert_eq!(
        menu(&view, cx),
        [
            "[login/]",
            "login.rs",
            "parser.rs",
            "Fix #123 in login",
            "Review the parser",
            "main"
        ]
    );
    assert_eq!(
        headings(cx),
        [
            at(0, "Files"),
            at(3, "Chats in acme"),
            at(5, "Worktrees in acme")
        ]
    );
    // More files than come first go on after the others.
    cx.simulate_input("login");
    let listed = menu(&view, cx);
    assert_eq!(listed[4], "Fix #123 in login");
    assert_eq!(headings(cx), [at(4, "Chats"), at(5, "More files")]);
    // What a folder holds isn't parted.
    cx.simulate_input("/");
    assert_eq!(
        menu(&view, cx),
        ["[login/a.rs]", "login/b.rs", "login/c.rs", "login/d.rs"]
    );
    cx.simulate_keystrokes(chasm_editor::secondary!("a backspace"));
    cx.simulate_input("@parser");
    assert_eq!(menu(&view, cx), ["[parser.rs]", "Review the parser"]);
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&view, cx), "@parser.rs ");
    // Nothing is asked of GitHub.
    assert!(asks(cx).is_empty());
}

#[gpui::test]
fn an_answer_refers_to_a_chat_as_a_prompt_does(cx: &mut TestAppContext) {
    let (view, mut cx) = form_over(cx, "");
    let cx = &mut cx;
    serve(cx);
    cx.simulate_input("as in @rev");
    assert_eq!(menu(&view, cx), ["[Review the parser]"]);
    cx.simulate_keystrokes("enter");
    let mention = chasm_model::session_mention(session(3));
    assert_eq!(own(&view, 0, cx), format!("as in {mention} "));
    view.read_with(cx, |view, _| {
        assert_eq!(view.answering, Some((ask_id(), 0)))
    });
    // Enter with no row moved to answers.
    index(vec![on_github(None)], 2, cx);
    cx.simulate_input("#1");
    tell(None, Some(vec![item(false, 12, "Slow", PrState::Open)]), cx);
    assert_eq!(menu(&view, cx), ["#12 Slow"]);
    cx.simulate_keystrokes("enter");
    assert_eq!(own(&view, 0, cx), format!("as in {mention} #1"));
    assert_eq!(text(&view, cx), "");
}

/// Acme on GitHub, at `level`.
fn on_github(level: Option<GithubLevel>) -> Row {
    let Row::Project(mut p) = project("acme", "acme", "/code/acme") else {
        unreachable!()
    };
    p.github = Some(ProjectGithub {
        url: "https://github.com/acme/widget".into(),
        choice: level,
        level,
        new_issues: 0,
        new_prs: 0,
        open_issues: 0,
        open_prs: 0,
    });
    Row::Project(p)
}

fn item(pr: bool, number: u64, title: &str, state: PrState) -> GithubReference {
    let kind = if pr { "pull" } else { "issues" };
    GithubReference {
        pr,
        number,
        url: format!("https://github.com/acme/widget/{kind}/{number}"),
        title: title.into(),
        state,
        checks: None,
    }
}

/// What was asked of GitHub's items, the latest last.
fn asks(cx: &mut VisualTestContext) -> Vec<(FetchId, Option<String>)> {
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.read_with(cx, |hub, _| {
        (hub.asked().iter())
            .filter_map(|(id, what)| match what {
                FetchReq::GithubReferences { find, .. } => Some((*id, find.clone())),
                _ => None,
            })
            .collect()
    })
}

/// What GitHub was asked to find.
fn finds(cx: &mut VisualTestContext) -> Vec<String> {
    asks(cx).into_iter().filter_map(|(_, find)| find).collect()
}

/// Answers the latest ask for `find`; with nothing, that it failed.
fn tell(find: Option<&str>, items: Option<Vec<GithubReference>>, cx: &mut VisualTestContext) {
    let (id, _) = (asks(cx).into_iter())
        .rfind(|(_, f)| f.as_deref() == find)
        .expect("asked");
    let body = match items {
        Some(items) => Ok(FetchBody::GithubReferences { items }),
        None => Err(FetchError::Internal {
            message: "offline".into(),
        }),
    };
    let hub = cx.update(|_, cx| SyncHub::global(cx));
    hub.update(cx, |hub, cx| hub.answer(id, body, cx));
    cx.run_until_parked_with_frame();
}

fn rest(ms: u64, cx: &mut VisualTestContext) {
    cx.advance_clock(std::time::Duration::from_millis(ms));
    cx.run_until_parked_with_frame();
}

/// [`listing`], of a project on GitHub with an open pull request and issue.
fn github_listing(cx: &mut TestAppContext) -> (Entity<ChatView>, VisualTestContext) {
    let open = vec![
        item(true, 45, "Cache the prices", PrState::Draft),
        item(false, 41, "Login loops", PrState::Open),
    ];
    github_listing_of(open, cx)
}

/// [`github_listing`], with these `open`.
fn github_listing_of(
    open: Vec<GithubReference>,
    cx: &mut TestAppContext,
) -> (Entity<ChatView>, VisualTestContext) {
    let (view, mut window_cx) = listing(cx);
    let cx = &mut window_cx;
    index(vec![on_github(Some(GithubLevel::ForMe))], 2, cx);
    cx.simulate_input("#");
    tell(None, Some(open), cx);
    (view, window_cx)
}

#[gpui::test]
fn a_hash_lists_github_s_items_alone_and_finds_them_by_number(cx: &mut TestAppContext) {
    let (view, mut cx) = github_listing(cx);
    let cx = &mut cx;
    assert_eq!(menu(&view, cx), ["#45 Cache the prices", "#41 Login loops"]);
    cx.simulate_input("login");
    assert_eq!(menu(&view, cx), ["#41 Login loops"]);
    cx.simulate_keystrokes("down enter");
    let mention = chasm_model::GithubMention::new(
        false,
        41,
        "Login loops",
        "https://github.com/acme/widget/issues/41",
    )
    .unwrap();
    assert_eq!(text(&view, cx), format!("{} ", mention.text()));
    let chips = editor_chips(&view, cx);
    assert_eq!(chips.len(), 1);
    assert_eq!(
        chips[0].icon.as_deref(),
        Some(crate::icons::Icon::Issue.path())
    );
    // Those told before show at once, and a known number isn't looked for.
    cx.simulate_input("#4");
    assert_eq!(menu(&view, cx), ["#45 Cache the prices", "#41 Login loops"]);
    cx.simulate_input("1");
    assert_eq!(menu(&view, cx), ["#41 Login loops"]);
    rest(5_000, cx);
    assert_eq!(finds(cx), [""; 0]);
}

#[gpui::test]
fn a_late_number_leads_and_enter_still_sends_what_was_typed(cx: &mut TestAppContext) {
    let (view, mut cx) = github_listing_of(vec![item(false, 1234, "Later", PrState::Open)], cx);
    let cx = &mut cx;
    cx.simulate_keystrokes("backspace");
    cx.simulate_input("fixes #123");
    assert_eq!(finds(cx), [""; 0], "typing hasn't rested");
    rest(300, cx);
    assert_eq!(finds(cx), ["123"]);
    assert_eq!(menu(&view, cx), ["#1234 Later"]);
    tell(
        Some("123"),
        Some(vec![item(true, 123, "Old one", PrState::Merged)]),
        cx,
    );
    assert_eq!(menu(&view, cx), ["#123 Old one", "#1234 Later"]);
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
fn typing_on_asks_github_once_and_drops_the_older_answer(cx: &mut TestAppContext) {
    let (view, mut cx) = github_listing(cx);
    let cx = &mut cx;
    for c in ["z", "o", "o"] {
        cx.simulate_input(c);
        rest(100, cx);
    }
    assert_eq!(finds(cx), [""; 0]);
    rest(200, cx);
    assert_eq!(finds(cx), ["zoo"]);
    cx.simulate_input("m-l");
    // Two searches are two seconds apart.
    rest(1_000, cx);
    assert_eq!(finds(cx), ["zoo"]);
    tell(
        Some("zoo"),
        Some(vec![item(false, 3, "Zoo", PrState::Open)]),
        cx,
    );
    assert_eq!(menu(&view, cx), NONE);
    rest(1_000, cx);
    assert_eq!(finds(cx), ["zoo", "zoom l"]);
    // Closed, a list doesn't open again for an answer.
    cx.simulate_input(" ");
    tell(
        Some("zoom l"),
        Some(vec![item(false, 4, "Zoom l", PrState::Open)]),
        cx,
    );
    assert_eq!(menu(&view, cx), NONE);
    assert_eq!(text(&view, cx), "#zoom-l ");
}

#[gpui::test]
fn github_is_left_alone_after_a_failure_when_off_and_for_a_colour(cx: &mut TestAppContext) {
    let (view, mut cx) = github_listing(cx);
    let cx = &mut cx;
    cx.simulate_input("fff");
    rest(3_000, cx);
    assert_eq!(finds(cx), [""; 0], "a colour");
    cx.simulate_keystrokes("backspace backspace backspace");
    cx.simulate_input("review");
    rest(3_000, cx);
    tell(Some("review"), None, cx);
    assert_eq!(menu(&view, cx), NONE);
    cx.simulate_input("t");
    rest(3_000, cx);
    assert_eq!(finds(cx), ["review"], "paused");
    rest(60_000, cx);
    cx.simulate_input("h");
    rest(3_000, cx);
    assert_eq!(finds(cx), ["review", "reviewth"]);

    index(vec![on_github(Some(GithubLevel::Off))], 3, cx);
    cx.simulate_keystrokes(chasm_editor::secondary!("a backspace"));
    let before = asks(cx).len();
    cx.simulate_input("#");
    assert_eq!(menu(&view, cx), NONE);
    cx.simulate_input("4567");
    rest(3_000, cx);
    assert_eq!(asks(cx).len(), before);
}
