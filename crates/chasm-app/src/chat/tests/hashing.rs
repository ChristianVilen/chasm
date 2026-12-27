//! An `@` and a `#` in the composer: the chats and worktrees an `@` lists
//! after the files, the pull requests and issues a `#` does, and that its
//! list never changes or holds up a `#` that is text.

use chasm_client::Event;
use chasm_model::config::GithubLevel;
use chasm_protocol::{
    FetchBody, FetchError, FetchId, FetchReq, GithubReference, Key, Op, PrState, ProjectGithub,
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
fn an_at_lists_chats_and_worktrees_and_enter_adds_the_chosen_one(cx: &mut TestAppContext) {
    let (view, cx) = listing(cx);
    cx.simulate_input("ask @");
    assert_eq!(
        menu(&view, cx),
        ["[Fix #123 in login]", "Review the parser", "main"]
    );
    cx.simulate_input("rev");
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
    // Tab takes the first too, and ↑ goes on to the last.
    cx.simulate_input("@main");
    cx.simulate_keystrokes("tab");
    assert_eq!(editor_chips(&view, cx).len(), 2);
    cx.simulate_input("@");
    cx.simulate_keystrokes("up");
    assert_eq!(
        menu(&view, cx),
        ["Fix #123 in login", "Review the parser", "[main]"]
    );
    // Typing on starts over.
    cx.simulate_input("1");
    assert_eq!(menu(&view, cx), ["[Fix #123 in login]"]);
}

#[gpui::test]
fn an_archived_chat_is_never_listed_but_its_mention_keeps_its_name(cx: &mut TestAppContext) {
    let (view, cx) = listing(cx);
    let Row::Session(mut away) = chat(4, "Parser put away") else {
        unreachable!()
    };
    away.disposition = Some(chasm_protocol::Disposition::Archived { since_ms: 1 });
    index(vec![Row::Session(away)], 2, cx);
    cx.simulate_input("@");
    assert_eq!(
        menu(&view, cx),
        ["[Fix #123 in login]", "Review the parser", "main"]
    );
    cx.simulate_input("parser");
    assert_eq!(menu(&view, cx), ["[Review the parser]"]);
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes(chasm_editor::secondary!("a backspace"));
    let mention = chasm_model::session_mention(session(4));
    view.update_in(cx, |view, window, cx| {
        view.editor
            .update(cx, |e, cx| e.paste_text(&mention, window, cx));
    });
    cx.run_until_parked();
    let chips = editor_chips(&view, cx);
    assert_eq!(chips.len(), 1);
    assert_eq!(chips[0].label[0].0, "Parser put away");
}

#[gpui::test]
fn a_key_in_a_long_list_draws_once_and_only_the_rows_near_its_view(cx: &mut TestAppContext) {
    let (view, cx) = listing(cx);
    let files: Vec<String> = (0..300).map(|n| format!("file{n}.rs")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let _dir = in_files(&view, &files, cx);
    cx.simulate_input("@");
    find::tests::frames(cx);
    // The shadow at the list's edge asks for frames until it has faded in,
    // by the real clock.
    std::thread::sleep(style::motion::FADE);
    find::tests::frames(cx);
    let count = || (renders(&view), MENU_ROWS.get());
    let before = count();
    cx.simulate_input("f");
    find::tests::frames(cx);
    let listed = view.read_with(cx, |view, _| view.completing.entries.len());
    let (draws, rows) = (count().0 - before.0, count().1 - before.1);
    assert!(listed > 50, "{listed} rows listed");
    assert_eq!(draws, 1);
    assert!(rows < 30, "{rows} rows built");
    // The last row is there once ↑ goes to it, and the first again.
    for (key, at) in [("up", listed - 1), ("down", 0)] {
        cx.simulate_keystrokes(key);
        find::tests::frames(cx);
        view.read_with(cx, |view, _| {
            let scroll = &view.completing.scroll;
            let row = scroll.bounds_for_item(at).unwrap();
            let shown = scroll.bounds();
            let top = row.top() + scroll.offset().y;
            assert!(top >= shown.top() && top < shown.bottom(), "{key}: {top}");
        });
    }
}

#[gpui::test]
fn enter_right_after_a_key_chooses_what_the_text_finds(cx: &mut TestAppContext) {
    let (view, cx) = listing(cx);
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
    let (view, cx) = listing(cx);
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
fn enter_sends_a_hash_as_typed_while_its_list_shows(cx: &mut TestAppContext) {
    let (view, cx) = github_listing_of(vec![item(true, 123, "Login", PrState::Open)], cx);
    cx.simulate_keystrokes("backspace");
    cx.simulate_input("fixes #123");
    assert_eq!(menu(&view, cx), ["#123 Login"]);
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
    let (view, cx) = github_listing(cx);
    cx.simulate_keystrokes("backspace");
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
    let (view, cx) = github_listing(cx);
    for mark in ["#", "@"] {
        cx.simulate_keystrokes(chasm_editor::secondary!("a backspace"));
        cx.simulate_input(mark);
        assert_ne!(menu(&view, cx), NONE);
        cx.simulate_keystrokes("escape");
        cx.simulate_input("log");
        assert_eq!(menu(&view, cx), NONE);
        assert_eq!(text(&view, cx), format!("{mark}log"));
    }
}

#[gpui::test]
fn the_list_keeps_its_order_while_agents_work(cx: &mut TestAppContext) {
    let (view, cx) = listing(cx);
    cx.simulate_input("@");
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
    cx.run_until_parked();
}

fn rest(ms: u64, cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(ms));
    cx.run_until_parked();
}

/// [`listing`], of a project on GitHub with an open pull request and issue.
fn github_listing(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext) {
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
) -> (Entity<ChatView>, &mut VisualTestContext) {
    let (view, cx) = listing(cx);
    index(vec![on_github(Some(GithubLevel::ForMe))], 2, cx);
    cx.simulate_input("#");
    tell(None, Some(open), cx);
    (view, cx)
}

#[gpui::test]
fn a_hash_lists_github_s_items_alone_and_finds_them_by_number(cx: &mut TestAppContext) {
    let (view, cx) = github_listing(cx);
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
fn a_bare_hash_lists_what_is_open(cx: &mut TestAppContext) {
    let known = vec![
        item(true, 46, "Merged since", PrState::Merged),
        item(true, 45, "Cache the prices", PrState::Draft),
    ];
    let (view, cx) = github_listing_of(known, cx);
    assert_eq!(menu(&view, cx), ["#45 Cache the prices"]);
    cx.simulate_input("4");
    assert_eq!(
        menu(&view, cx),
        ["#46 Merged since", "#45 Cache the prices"]
    );
}

#[gpui::test]
fn a_late_number_leads_and_enter_still_sends_what_was_typed(cx: &mut TestAppContext) {
    let (view, cx) = github_listing_of(vec![item(false, 1234, "Later", PrState::Open)], cx);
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
fn late_results_leave_the_row_moved_to_where_it_is(cx: &mut TestAppContext) {
    let (view, cx) = github_listing(cx);
    cx.simulate_input("login");
    rest(300, cx);
    cx.simulate_keystrokes("down");
    let late = || {
        vec![
            item(true, 7, "Login page", PrState::Closed),
            item(false, 41, "Login loops", PrState::Closed),
            item(false, 9, "Signing in", PrState::Closed),
        ]
    };
    tell(Some("login"), Some(late()), cx);
    assert_eq!(
        menu(&view, cx),
        ["[#41 Login loops]", "#7 Login page", "#9 Signing in"]
    );
    view.read_with(cx, |view, _| {
        let headings: Vec<_> = (view.completing.entries.iter())
            .map(|e| e.heading.as_ref().map(|h| h.text.as_str()))
            .collect();
        assert_eq!(headings, [Some("Issues"), Some("From GitHub"), None]);
        let completion::Choice::Reference(listed) = &view.completing.entries[0].choice else {
            unreachable!()
        };
        assert_eq!(listed.age, "closed", "what was open is as found now");
    });
    // Typed again, each is in its group; GitHub isn't asked again.
    cx.simulate_keystrokes("backspace");
    cx.simulate_input("n");
    assert_eq!(
        menu(&view, cx),
        ["#7 Login page", "#41 Login loops", "#9 Signing in"]
    );
    rest(5_000, cx);
    assert_eq!(finds(cx), ["login"]);
}

#[gpui::test]
fn typing_on_asks_github_once_and_drops_the_older_answer(cx: &mut TestAppContext) {
    let (view, cx) = github_listing(cx);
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
    let (view, cx) = github_listing(cx);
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
