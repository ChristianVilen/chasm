//! Side questions (`/btw`): a real chasmd whose parent session and whose
//! side-question fork are fake-claude processes.

#![allow(clippy::disallowed_methods)]

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chasm_model::{Harness, SessionId, TurnState};
use chasm_protocol::{
    ActResult, Action, AsideStatus, AsideView, Created, Rejection, SendMode, Topic,
};
use support::app::App;
use support::live::{Live, now_ns};
use support::wait_until;

fn new_session(live: &Live, app: &mut App) -> SessionId {
    let cwd = live.env.home.path().join(format!("proj-{}", now_ns()));
    fs::create_dir(&cwd).unwrap();
    match app.act(Action::NewSession {
        harness: Harness::Claude,
        cwd: cwd.to_str().unwrap().to_owned(),
        project: None,
        resume: None,
        fork: false,
        ask_approvals: false,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

fn send(session: SessionId, text: &str) -> Action {
    Action::Send {
        attachments: Vec::new(),
        session,
        text: text.into(),
        mode: SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
    }
}

fn ask(session: SessionId, question: &str) -> Action {
    Action::AskAside {
        session,
        question: question.into(),
    }
}

fn done() -> ActResult {
    ActResult::Done {
        created: None,
        draft_rev: None,
    }
}

/// Sends `text` and waits for the turn it starts to end.
fn turn(live: &Live, app: &mut App, session: SessionId, text: &str, n: u32) {
    assert_eq!(app.act(send(session, text)), done());
    let id = session.to_string();
    wait_until("the turn to end", || {
        let state = live.live_state(&id);
        state.turn == TurnState::Idle {} && state.last_turn.is_some_and(|t| t.n == n)
    });
}

/// Every file under Claude's config directory, by path, with its content.
fn claude_files(live: &Live) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "jsonl") {
                out.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(&live.fake.path().join("projects"), &mut out);
    out
}

fn record(live: &Live, n: usize) -> serde_json::Value {
    wait_until("the process's record", || {
        live.fake.path().join(format!("record-{n}")).exists()
    });
    serde_json::from_slice(&fs::read(live.fake.path().join(format!("record-{n}"))).unwrap())
        .unwrap()
}

fn args(record: &serde_json::Value) -> Vec<String> {
    record["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_owned())
        .collect()
}

fn aside(app: &App, handle: chasm_client::TopicHandle) -> Option<AsideView> {
    app.live(handle).and_then(|l| l.aside)
}

fn answered(app: &App, handle: chasm_client::TopicHandle, n: usize) -> bool {
    aside(app, handle).is_some_and(|a| {
        a.exchanges.len() == n
            && a.exchanges
                .last()
                .is_some_and(|x| matches!(x.status, AsideStatus::Answered {}))
    })
}

fn received(live: &Live, n: usize) -> String {
    fs::read_to_string(live.fake.path().join(format!("received-{n}"))).unwrap_or_default()
}

fn pid_of(record: &serde_json::Value) -> i32 {
    record["pid"].as_u64().unwrap() as i32
}

/// A question aside is answered in the live snapshot by a fork that is
/// read-only and writes no Claude session; nothing reaches the session's
/// timeline, agent, transcript or index row.
#[test]
fn a_side_question_is_answered_outside_the_session() {
    let live = Live::new(&["### respond", "### respond"]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let id = session.to_string();
    turn(&live, &mut app, session, "done first", 1);
    let index = app.subscribe(Topic::Index {});
    let handle = app.subscribe(Topic::Live { session });
    app.wait("the live snapshot", |app| app.live(handle).is_some());
    app.wait("the index", |app| app.summary(index, session).is_some());
    let parent = live.live_state(&id).provider_session.unwrap();
    let files = claude_files(&live);
    assert_eq!(files.len(), 1, "{files:?}");
    let timeline = live.timeline(&id);
    let summary = app.summary(index, session);
    let sessions: i64 = live
        .env
        .db()
        .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
        .unwrap();

    assert_eq!(app.act(ask(session, "what does it do?")), done());
    app.wait("the answer", |app| answered(app, handle, 1));
    let view = aside(&app, handle).unwrap();
    assert!(!view.mid_turn && !view.no_context, "{view:?}");
    assert_eq!(view.exchanges[0].question, "what does it do?");
    assert!(!view.exchanges[0].answer.is_empty(), "{view:?}");

    // The fork: Claude's session forked at the last reply, kept nowhere,
    // with the tools that read and nothing that asks.
    let argv = args(&record(&live, 1));
    let has = |run: &[&str]| argv.windows(run.len()).any(|w| w == run);
    assert!(has(&["--resume", &parent, "--fork-session"]), "{argv:?}");
    assert!(argv.contains(&"--resume-session-at".to_owned()), "{argv:?}");
    assert!(argv.contains(&"--no-session-persistence".to_owned()));
    assert!(has(&["--tools", "Read,Grep,Glob"]), "{argv:?}");
    assert!(has(&["--permission-mode", "dontAsk"]), "{argv:?}");
    assert!(
        has(&["--settings", r#"{"disableAllHooks":true}"#]),
        "a hook would run outside the tools: {argv:?}"
    );
    assert!(!argv.contains(&"--permission-prompt-tool".to_owned()));
    assert!(!argv.iter().any(|a| a == "--plugin-dir"));
    assert!(received(&live, 1).contains("what does it do?"));

    // The session is as it was: its agent heard nothing of it, its
    // transcript and Claude's files are untouched, and no session, row or
    // prompt of the question exists.
    assert!(!received(&live, 0).contains("what does it do?"));
    assert_eq!(claude_files(&live), files);
    assert_eq!(live.timeline(&id), timeline);
    assert_eq!(app.summary(index, session), summary);
    let after: i64 = live
        .env
        .db()
        .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(after, sessions);
    let prompts: i64 = live
        .env
        .db()
        .query_row("SELECT count(*) FROM prompts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(prompts, 1);
    assert_eq!(
        live.live_state(&id).provider_session.as_deref(),
        Some(parent.as_str())
    );

    // A follow-up goes to the same fork.
    assert_eq!(app.act(ask(session, "and why?")), done());
    app.wait("the follow-up's answer", |app| answered(app, handle, 2));
    assert!(received(&live, 1).contains("and why?"));
    assert!(!live.fake.path().join("record-2").exists());
    assert_eq!(claude_files(&live), files);
}

/// Closing kills the fork; an aside with an answer comes back with Undo,
/// until its window ends, and is gone after.
#[test]
fn closing_stops_the_fork_and_undo_brings_it_back() {
    // An undo window of 2 s rather than 10 s.
    let live = Live::with_vars(
        &["### respond", "### respond"],
        &[("CHASM_TEST_ASIDE_UNDO_MS", "2000")],
    );
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    turn(&live, &mut app, session, "done first", 1);
    let handle = app.subscribe(Topic::Live { session });
    assert_eq!(app.act(ask(session, "q1")), done());
    app.wait("the answer", |app| answered(app, handle, 1));
    let pid = pid_of(&record(&live, 1));
    assert!(support::alive(pid));

    assert_eq!(app.act(Action::CloseAside { session }), done());
    app.wait("the aside to close", |app| aside(app, handle).is_none());
    assert_eq!(app.act(Action::UndoAside { session }), done());
    app.wait("the aside to return", |app| answered(app, handle, 1));
    assert!(support::alive(pid), "the fork lives on after an undo");
    assert_eq!(app.act(ask(session, "q2")), done());
    app.wait("a follow-up", |app| answered(app, handle, 2));

    assert_eq!(app.act(Action::CloseAside { session }), done());
    wait_until("the undo window to end", || !support::alive(pid));
    assert_eq!(
        app.act(Action::UndoAside { session }),
        ActResult::Rejected {
            reason: Rejection::Expired {}
        }
    );
    assert!(aside(&app, handle).is_none());
    // Nothing of it stays on disk.
    let scratch = live.env.paths.data_dir.join("aside");
    wait_until("the scratch directory to empty", || {
        fs::read_dir(&scratch).map_or(true, |mut d| d.next().is_none())
    });

    // An aside closed before any answer can't be brought back, and a new
    // question after a close is a new aside.
    assert_eq!(app.act(ask(session, "q3")), done());
    assert_eq!(app.act(Action::CloseAside { session }), done());
    assert_eq!(
        app.act(Action::UndoAside { session }),
        ActResult::Rejected {
            reason: Rejection::Expired {}
        }
    );
}

/// While the session's turn runs, the fork sees what was finished before
/// it, and neither queues, steers nor answers what the agent waits on.
#[test]
fn a_side_question_beside_a_running_turn_and_an_open_request() {
    let live = Live::new(&["### respond", "### respond"]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let id = session.to_string();
    turn(&live, &mut app, session, "done first", 1);
    let handle = app.subscribe(Topic::Live { session });
    assert_eq!(app.act(send(session, "approval second")), done());
    wait_until("the request", || {
        !live.live_state(&id).open_requests.is_empty()
    });
    let before = live.live_state(&id);
    let timeline = live.timeline(&id);

    assert_eq!(app.act(ask(session, "what is it waiting for?")), done());
    app.wait("the answer", |app| answered(app, handle, 1));
    let view = aside(&app, handle).unwrap();
    assert!(view.mid_turn && !view.no_context, "{view:?}");

    let after = live.live_state(&id);
    assert_eq!(after.open_requests, before.open_requests);
    assert!(matches!(after.turn, TurnState::Running { .. }));
    assert_eq!(live.timeline(&id), timeline);
    // The agent heard the two prompts it was sent, and nothing else.
    let heard = received(&live, 0);
    assert!(!heard.contains("what is it waiting for?"), "{heard}");
    // The fork was cut at the finished reply, not the running turn.
    let argv = args(&record(&live, 1));
    assert!(argv.contains(&"--resume-session-at".to_owned()), "{argv:?}");
}

/// A session with no finished reply gives the fork nothing to continue
/// from, which the view says.
#[test]
fn a_session_without_a_reply_has_no_context() {
    let live = Live::new(&["### respond"]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let handle = app.subscribe(Topic::Live { session });
    assert_eq!(app.act(ask(session, "hello?")), done());
    app.wait("the answer", |app| answered(app, handle, 1));
    let view = aside(&app, handle).unwrap();
    assert!(view.no_context, "{view:?}");
    let argv = args(&record(&live, 0));
    assert!(!argv.contains(&"--resume".to_owned()), "{argv:?}");
    assert!(argv.contains(&"--no-session-persistence".to_owned()));
}

/// A fork that fails says so, and a session that is gone has no aside.
#[test]
fn a_failing_fork_and_a_missing_session() {
    let live = Live::new(&["### exit 3"]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let handle = app.subscribe(Topic::Live { session });
    assert_eq!(app.act(ask(session, "hello?")), done());
    app.wait("the failure", |app| {
        aside(app, handle).is_some_and(|a| {
            a.exchanges
                .last()
                .is_some_and(|x| matches!(x.status, AsideStatus::Failed { .. }))
        })
    });
    let missing = SessionId("01JF0000000000000000000000".parse().unwrap());
    assert_eq!(
        app.act(ask(missing, "hello?")),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );
}

/// A runaway answer is cut where the live snapshot keeps it, marked as cut.
#[test]
fn a_runaway_answer_is_cut_in_the_live_snapshot() {
    let live = Live::new(&["### respond"]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let handle = app.subscribe(Topic::Live { session });
    // The first question carries a frame; a follow-up is the bare text.
    assert_eq!(app.act(ask(session, "hello?")), done());
    app.wait("the first answer", |app| answered(app, handle, 1));
    // About 250 KB of answer.
    assert_eq!(app.act(ask(session, "stream 2000 0")), done());
    app.wait("the answer", |app| answered(app, handle, 2));
    let view = aside(&app, handle).unwrap();
    let answer = &view.exchanges[1].answer;
    assert!(answer.ends_with('…'), "{}", answer.len());
    assert!(answer.len() <= 64 * 1024 + 8, "{}", answer.len());
    assert!(answer.starts_with("Here is the plan"));
}
