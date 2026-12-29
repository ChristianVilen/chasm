//! agy sessions end to end: a real chasmd whose agy runs are fake-agy
//! playing `chasm_agy`'s scenarios, driven as the app drives them.

use crate::support;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use chasm_fake::agy as scenario;
use chasm_model::{
    ActionId, ApprovalMode, Handshake, Harness, Item, ItemBody, Notice, Request, RunOutcome,
    RunSeq, RunState, SessionId, TurnState,
};
use chasm_protocol::{
    ActResult, Action, ClientKind, Created, QuestionAnswer, Rejection, SendMode, SessionStatus,
    Topic,
};
use chasm_run::session_dir::{self, IN_LOG, IdxRecord, InRecord, OUT_IDX};
use rusqlite::OptionalExtension;
use serde_json::Value;
use support::app::App;
use support::live::{HISTORY_TICK, Live, now_ns};
use support::wait_until;

fn scripts(name: &str) -> Vec<String> {
    scenario::scripts(name).unwrap()
}

/// The directory agy runs get chasm's skill from.
fn guide_dir(live: &Live) -> PathBuf {
    live.env.paths.data_dir.join(chasm_daemon::plugin::AGY.dir)
}

fn project(live: &Live) -> PathBuf {
    let cwd = live.env.home.path().join(format!("proj-{}", now_ns()));
    fs::create_dir(&cwd).unwrap();
    cwd
}

fn new_session(live: &Live, app: &mut App, ask_approvals: bool) -> SessionId {
    let cwd = project(live);
    match app.act(Action::NewSession {
        parent: None,
        harness: Harness::Agy,
        cwd: cwd.to_str().unwrap().to_owned(),
        resume: None,
        fork: false,
        ask_approvals,
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

fn send(app: &mut App, session: SessionId, text: &str) -> ActionId {
    let id = chasm_client::new_action_id();
    let action = Action::Send {
        attachments: Vec::new(),
        session,
        text: text.into(),
        mode: SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    };
    assert!(
        matches!(app.act_as(id, action), ActResult::Done { .. }),
        "the send is taken"
    );
    id
}

fn wait_turn(live: &Live, session: &str, run: RunSeq, n: u32) {
    wait_until(&format!("turn {n} of run {run} to end"), || {
        let state = live.live_state(session);
        state.turn == TurnState::Idle {}
            && state.last_turn.is_some_and(|t| t.run == run && t.n >= n)
    });
}

fn wait_request(live: &Live, session: &str) -> chasm_model::OpenRequest {
    wait_until("a request", || {
        !live.live_state(session).open_requests.is_empty()
    });
    live.live_state(session).open_requests[0].clone()
}

fn in_log(live: &Live, session: &str, run: &str) -> Vec<InRecord> {
    session_dir::scan_log::<InRecord>(&live.dir(session, run).join(IN_LOG))
        .unwrap()
        .records
}

/// The JSON chasm wrote to the run, in order.
fn written(live: &Live, session: &str, run: &str) -> Vec<Value> {
    in_log(live, session, run)
        .into_iter()
        .filter_map(|r| match r {
            InRecord::Accepted { payload, .. } => Some(serde_json::from_slice(&payload).unwrap()),
            _ => None,
        })
        .collect()
}

fn methods(writes: &[Value]) -> Vec<String> {
    writes
        .iter()
        .map(|w| match w["method"].as_str() {
            Some(method) => method.to_owned(),
            None => format!("reply {}", w["id"]),
        })
        .collect()
}

/// Every write was accepted once, whatever chasmd went through.
fn no_duplicates(live: &Live, session: &str, run: &str) {
    let counts = support::accepted_counts(&in_log(live, session, run));
    let twice: HashMap<_, _> = counts.into_iter().filter(|(_, n)| *n > 1).collect();
    assert!(twice.is_empty(), "written twice: {twice:?}");
}

fn texts(items: &[(u64, Item)]) -> Vec<(String, String)> {
    items
        .iter()
        .filter_map(|(_, item)| match &item.body {
            ItemBody::UserMessage { text, .. } => Some(("user".into(), text.clone())),
            ItemBody::AssistantText { text, .. } => Some(("agent".into(), text.clone())),
            _ => None,
        })
        .collect()
}

/// Deletes the stopped chasmd's cache, so it rebuilds it from the runs.
fn lose_cache(live: &Live) {
    let dir = &live.env.paths.data_dir;
    fs::remove_file(dir.join(chasm_daemon::cache::CACHE_FILE)).unwrap();
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(dir.join(format!("{}{suffix}", chasm_daemon::cache::CACHE_FILE)));
    }
}

#[test]
fn tool_only_work_advances_the_index_before_the_turn_ends() {
    let simple = scripts("simple-turn").remove(0);
    let mut lines: Vec<_> = simple.lines().take(5).map(str::to_owned).collect();
    for (before, output) in [
        (
            r#"{"do":"wait","file":"progress"}"#,
            "Reading the first page",
        ),
        (r#"{"do":"sleep","ms":20}"#, "Reading the second page"),
    ] {
        lines.push(before.into());
        lines.push(
            serde_json::json!({
                "dir": "out",
                "msg": {
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": "5c1f0e2a-7b44-4d0e-9a51-3f2d8c6b1e07",
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": "call_1",
                            "name": "view_file",
                            "kind": "read",
                            "title": "Read notes",
                            "status": "in_progress",
                            "rawOutput": output
                        }
                    }
                }
            })
            .to_string(),
        );
    }
    lines.push(r#"{"do":"wait","file":"end"}"#.into());
    lines.push(simple.lines().last().unwrap().into());
    let live = Live::agy(&[lines.join("\n")]);
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let session = new_session(&live, &mut app, false);
    send(&mut app, session, "Read notes.");
    app.wait_turn(&live, index, session);
    let records = || {
        session_dir::scan_log::<IdxRecord>(&live.dir(&session.to_string(), "1").join(OUT_IDX))
            .unwrap()
            .records
    };
    let before = app.summary(index, session).unwrap().last_activity_ms;
    // The second of the gate's two frames.
    let next = records().len() + 1;
    std::thread::sleep(std::time::Duration::from_millis(10));
    fs::write(live.agy_dir().join("progress"), "").unwrap();
    let mut latest = 0;
    wait_until("progress", || {
        records().get(next).is_some_and(|record| {
            latest = record.wall_ms as i64;
            latest > before
        })
    });
    app.wait("progress", |app| {
        app.summary(index, session).is_some_and(|s| {
            s.status == (SessionStatus::Working {}) && s.last_activity_ms == latest
        })
    });
    fs::write(live.agy_dir().join("end"), "").unwrap();
    app.wait("the idle row", |app| {
        app.summary(index, session)
            .is_some_and(|s| s.status == (SessionStatus::Idle {}))
    });
    let ended = app.summary(index, session).unwrap().last_activity_ms;
    for _ in 0..3 {
        assert_eq!(
            live.live_state(&session.to_string()).turn,
            TurnState::Idle {}
        );
        let mut reader = App::with_kind(&live, ClientKind::Ctl);
        let snapshot = reader.subscribe(Topic::Index {});
        reader.wait("the polled row", |app| {
            app.summary(snapshot, session).is_some()
        });
        assert_eq!(
            reader.summary(snapshot, session).unwrap().last_activity_ms,
            ended
        );
    }
}

/// A send opens the agy session and then prompts it; the turn streams
/// into the timeline, the prompt attributed to its send, and a cache
/// rebuilt from the run shows the same timeline.
#[test]
fn a_send_opens_the_session_and_runs_a_turn() {
    let mut live = Live::agy(&scripts("simple-turn"));
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let session_id = session.to_string();
    let sent = send(&mut app, session, "What is 2+2? Plan it first.");
    wait_turn(&live, &session_id, RunSeq(1), 1);

    let writes = written(&live, &session_id, "1");
    assert_eq!(
        methods(&writes),
        ["initialize", "session/new", "session/prompt"]
    );
    // This agy doesn't offer to append to its system prompt.
    assert_eq!(writes[1]["params"].get("_meta"), None, "{}", writes[1]);
    for write in &writes {
        assert!(
            write["id"].as_str().unwrap().starts_with("chasm-"),
            "{write}"
        );
    }
    let state = live.live_state(&session_id);
    assert_eq!(
        state.handshake.map(|h| h.stage),
        Some(Handshake::Ready {
            session: "5c1f0e2a-7b44-4d0e-9a51-3f2d8c6b1e07".into()
        })
    );
    let timeline = live.timeline(&session_id);
    assert_eq!(
        texts(&timeline),
        [
            ("user".into(), "What is 2+2? Plan it first.".into()),
            ("agent".into(), "2+2 = 4".into())
        ]
    );
    let prompt = timeline
        .iter()
        .find_map(|(_, item)| match &item.body {
            ItemBody::UserMessage { action, .. } => Some(*action),
            _ => None,
        })
        .unwrap();
    assert_eq!(prompt, Some(sent), "the prompt names its send");

    // agy runs with its provider's settings only, skipping permissions,
    // and with chasm's skill.
    let record = live.agy_record(0);
    let args: Vec<&str> = record["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    let guide = guide_dir(&live);
    assert_eq!(
        args,
        [
            "acp",
            "--disable-telemetry",
            "--dangerously-skip-permissions",
            "--add-dir",
            guide.to_str().unwrap(),
            "--add-dir",
            chasm_core::attachments::texts_dir(&live.env.paths.data_dir)
                .to_str()
                .unwrap()
        ]
    );
    let skill = fs::read_to_string(guide.join(".agents/skills/chasm/SKILL.md")).unwrap();
    assert_eq!(skill, chasm_daemon::skill::SKILL_MD);
    assert_eq!(record["env"]["AGY_CLI_DISABLE_AUTO_UPDATE"], "true");
    assert!(record["env"].get(support::live::API_KEY.0).is_none());

    drop(app);
    live.kill9();
    lose_cache(&live);
    live.start();
    wait_turn(&live, &session_id, RunSeq(1), 1);
    assert_eq!(live.timeline(&session_id), timeline, "the rebuilt timeline");
    no_duplicates(&live, &session_id, "1");
}

/// A session that asks for approvals runs agy without skipping them; an
/// approval open across a chasmd restart is answered after it, and an
/// answer whose chasmd dies right after taking it is written once.
#[test]
fn an_approval_survives_restarts_and_is_written_once() {
    let mut live = Live::agy(&scripts("approval-always"));
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, true);
    let session_id = session.to_string();
    send(&mut app, session, "Run git status.");
    let open = wait_request(&live, &session_id);
    let Request::Approval {
        options, always, ..
    } = &open.req
    else {
        panic!("{open:?}");
    };
    let options = options.clone().unwrap();
    assert_eq!(
        (options.allow.as_deref(), options.reject.as_deref()),
        (Some("allow"), Some("deny"))
    );
    assert!(always.is_some(), "agy's always-allow option is offered");
    let args = live.agy_record(0)["args"].clone();
    assert!(
        !args
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "--dangerously-skip-permissions"),
        "{args}"
    );

    // Mid-approval.
    drop(app);
    live.kill9();
    live.start();
    let app = App::new(&live);
    assert_eq!(wait_request(&live, &session_id), open, "still open");
    let id = chasm_client::new_action_id();
    let approve = Action::ApproveAlways {
        session,
        request: open.id.clone(),
        from: None,
    };
    app.client.act_with_id(id, approve.clone());
    drop(app);
    live.kill9();
    live.start();
    let mut app = App::new(&live);
    assert!(matches!(
        app.act_as(id, approve.clone()),
        ActResult::Done { .. }
    ));
    wait_turn(&live, &session_id, RunSeq(1), 1);
    let replies: Vec<_> = written(&live, &session_id, "1")
        .into_iter()
        .filter(|w| w["id"] == "1")
        .collect();
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(replies[0]["result"]["outcome"]["optionId"], "allow_always");
    no_duplicates(&live, &session_id, "1");
    assert_eq!(
        texts(&live.timeline(&session_id)).last().unwrap().1,
        "The working tree is clean."
    );
}

/// agy refuses a prompt while its running prompt waits on a question: a
/// steer sent meanwhile goes out after the answer.
#[test]
fn a_steer_waits_for_an_open_question() {
    let live = Live::agy(&scripts("question"));
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let session_id = session.to_string();
    send(
        &mut app,
        session,
        "In a single ask_question call, ask me two questions",
    );
    let open = wait_request(&live, &session_id);
    let Request::Question { questions } = &open.req else {
        panic!("{open:?}");
    };
    let steer = app.act(Action::Send {
        attachments: Vec::new(),
        session,
        text: "Actually, never mind".into(),
        mode: SendMode::Steer,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    assert!(matches!(steer, ActResult::Done { .. }), "{steer:?}");
    let prompts = |live: &Live| {
        methods(&written(live, &session_id, "1"))
            .into_iter()
            .filter(|m| m == "session/prompt")
            .count()
    };
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(prompts(&live), 1, "the steer waits for the answer");
    // The answers the recorded agy takes.
    let answers = vec![
        QuestionAnswer {
            question: questions[0].question.clone(),
            labels: vec!["Red".into()],
            text: None,
        },
        QuestionAnswer {
            question: questions[1].question.clone(),
            labels: vec!["Cats".into()],
            text: None,
        },
    ];
    let answered = app.act(Action::Answer {
        session,
        request: open.id.clone(),
        answers,
        from: None,
    });
    assert!(matches!(answered, ActResult::Done { .. }), "{answered:?}");
    wait_until("the steer to go out", || prompts(&live) == 2);
    let writes = methods(&written(&live, &session_id, "1"));
    let reply = writes.iter().position(|m| m == "reply \"1\"");
    let steer = writes.iter().rposition(|m| m == "session/prompt");
    assert!(reply < steer, "{writes:?}");
}

/// A send to a session whose agy died mid-turn resumes its agy session in
/// a new run, with `session/resume`.
#[test]
fn a_send_after_agy_exits_resumes_its_session() {
    let live = Live::agy(&scripts("crash-mid-turn"));
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let session_id = session.to_string();
    send(&mut app, session, "Run the shell command `sleep 20`");
    wait_until("the run to end", || {
        matches!(live.live_state(&session_id).run, RunState::Ended { .. })
    });
    send(&mut app, session, "And now?");
    wait_turn(&live, &session_id, RunSeq(2), 1);
    let writes = written(&live, &session_id, "2");
    assert_eq!(
        methods(&writes),
        ["initialize", "session/resume", "session/prompt"]
    );
    let resumed = live.live_state(&session_id).provider_session;
    assert_eq!(
        writes[1]["params"]["sessionId"].as_str(),
        resumed.as_deref()
    );
    // Each agy appends chasm's hint to its session's system prompt.
    let hint = serde_json::json!({"antigravity": {"systemPrompt": {
        "append": chasm_daemon::skill::HINT}}});
    let first = written(&live, &session_id, "1");
    assert_eq!(first[1]["method"], "session/new");
    for open in [&first[1], &writes[1]] {
        assert_eq!(open["params"]["_meta"], hint, "{open}");
    }
    // The resumed agy gets chasm's skill too.
    let guide = guide_dir(&live);
    let args = live.agy_record(1)["args"].as_array().unwrap().clone();
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--add-dir" && w[1] == guide.to_str().unwrap()),
        "{args:?}"
    );
}

/// Whether the `n`th agy process skipped approvals.
/// The "resume" scenario with run 1's turn held open before its end until
/// [`release`].
fn held_resume() -> Vec<String> {
    let mut runs = scripts("resume");
    let end = runs[0].trim_end().rfind('\n').unwrap() + 1;
    runs[0].insert_str(end, "{\"do\": \"wait\", \"file\": \"release\"}\n");
    runs
}

/// Lets a turn [`held_resume`] holds end.
fn release(live: &Live) {
    fs::write(live.agy_dir().join("release"), "").unwrap();
}

fn skipped_approvals(live: &Live, n: usize) -> bool {
    live.agy_record(n)["args"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a == "--dangerously-skip-permissions")
}

fn set_approvals(app: &mut App, session: SessionId, mode: ApprovalMode) {
    let set = app.act(Action::SetApprovals { session, mode });
    assert!(matches!(set, ActResult::Done { .. }), "{set:?}");
}

/// How each of the session's runs ended, as its transcript tells.
fn run_ends(live: &Live, session: &str) -> Vec<RunOutcome> {
    live.timeline(session)
        .into_iter()
        .filter_map(|(_, item)| match item.body {
            ItemBody::Notice {
                notice: Notice::RunEnded { outcome },
            } => Some(outcome),
            _ => None,
        })
        .collect()
}

/// Switching the approvals mode of an idle agy restarts it at once, with
/// no prompt waiting: the new run resumes its agy session with the new
/// mode, and the transcript says the old one was restarted, also once the
/// cache is rebuilt.
#[test]
fn an_approvals_switch_restarts_an_idle_agy() {
    let mut live = Live::agy(&scripts("resume"));
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let session_id = session.to_string();
    send(&mut app, session, "Remember the code word PELICAN.");
    wait_turn(&live, &session_id, RunSeq(1), 1);
    let provider = live.live_state(&session_id).provider_session;
    set_approvals(&mut app, session, ApprovalMode::Ask);
    wait_until("run 2 to be ready", || {
        live.live_state(&session_id)
            .ready_session(RunSeq(2))
            .is_some()
    });
    assert!(skipped_approvals(&live, 0));
    assert!(!skipped_approvals(&live, 1), "run 2 asks");
    let writes = written(&live, &session_id, "2");
    assert_eq!(methods(&writes), ["initialize", "session/resume"]);
    assert_eq!(
        writes[1]["params"]["sessionId"].as_str(),
        provider.as_deref()
    );

    send(&mut app, session, "What was the code word?");
    wait_turn(&live, &session_id, RunSeq(2), 1);
    assert_eq!(
        methods(&written(&live, &session_id, "2")),
        ["initialize", "session/resume", "session/prompt"]
    );
    assert_eq!(run_ends(&live, &session_id), [RunOutcome::Restarted {}]);

    drop(app);
    live.kill9();
    lose_cache(&live);
    live.start();
    wait_until("the rebuilt transcript to reach run 2", || {
        live.live_state(&session_id)
            .last_turn
            .is_some_and(|t| t.run == RunSeq(2))
    });
    assert_eq!(run_ends(&live, &session_id), [RunOutcome::Restarted {}]);
}

/// Switching the mode and back before the turn ends restarts nothing.
#[test]
fn an_approvals_switch_undone_mid_turn_keeps_the_run() {
    let mut runs = held_resume();
    // The second prompt in the same process, the turn run 2 has.
    let again: String = runs[1]
        .lines()
        .skip(4)
        .map(|l| format!("{}\n", l.replace("\"id\": 3", "\"id\": 4")))
        .collect();
    runs[0].push_str(&again);
    let live = Live::agy(&runs);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let session_id = session.to_string();
    send(&mut app, session, "Remember the code word PELICAN.");
    wait_until("the turn to start", || {
        matches!(live.live_state(&session_id).turn, TurnState::Running { .. })
    });
    set_approvals(&mut app, session, ApprovalMode::Ask);
    set_approvals(&mut app, session, ApprovalMode::Skip);
    release(&live);
    wait_turn(&live, &session_id, RunSeq(1), 1);
    // The scheduler decides on a restart before it sends a prompt, so one
    // that reaches run 1 shows it kept the run.
    send(&mut app, session, "What was the code word?");
    wait_turn(&live, &session_id, RunSeq(1), 2);
    assert_eq!(
        live.live_state(&session_id).run,
        RunState::Running { run: RunSeq(1) }
    );
    assert!(!live.dir(&session_id, "2").exists());
}

/// A request chasm doesn't serve is refused by chasmd itself, once, and the
/// turn goes on.
#[test]
fn an_unsupported_request_is_refused() {
    let live = Live::agy(&scripts("unsupported-request"));
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let session_id = session.to_string();
    send(&mut app, session, "Read /etc/hosts.");
    wait_turn(&live, &session_id, RunSeq(1), 1);
    let refusals: Vec<_> = written(&live, &session_id, "1")
        .into_iter()
        .filter(|w| w["id"] == "1")
        .collect();
    assert_eq!(refusals.len(), 1);
    assert_eq!(refusals[0]["error"]["code"], -32601);
    assert!(live.live_state(&session_id).open_requests.is_empty());
}

/// A handshake agy refuses, as when signed out, stops the run before any
/// prompt goes out, with the reason in the timeline. The session never
/// having been opened, it goes on in a new run that opens one.
#[test]
fn a_send_after_a_failed_handshake_opens_a_session() {
    let live = Live::agy(&[scripts("signed-out"), scripts("simple-turn")].concat());
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let session_id = session.to_string();
    send(&mut app, session, "hello");
    // The run's end is recorded before the stop chasmd made of it completes,
    // and a send is refused as `StopPending` until then.
    wait_until("the failed run's stop to complete", || {
        live.env
            .db()
            .query_row(
                "SELECT completed_ms IS NOT NULL FROM stop_intents \
                 WHERE session_id = ?1 AND run_id = '1'",
                [&session_id],
                |r| r.get::<_, bool>(0),
            )
            .optional()
            .unwrap()
            .unwrap_or(false)
    });
    assert!(matches!(
        live.live_state(&session_id).run,
        RunState::Ended { .. }
    ));
    assert_eq!(
        methods(&written(&live, &session_id, "1")),
        ["initialize", "session/new"]
    );
    let state = live.live_state(&session_id);
    assert_eq!(state.handshake.map(|h| h.stage), Some(Handshake::Failed {}));
    let timeline = format!("{:?}", live.timeline(&session_id));
    assert!(timeline.contains("SignedOut"), "{timeline}");
    send(&mut app, session, "again");
    wait_turn(&live, &session_id, RunSeq(2), 1);
    let wrote = methods(&written(&live, &session_id, "2"));
    assert_eq!(wrote[..2], ["initialize", "session/new"], "{wrote:?}");
    assert!(wrote.contains(&"session/prompt".to_owned()), "{wrote:?}");
    no_duplicates(&live, &session_id, "2");
}

/// Without agy installed a new agy session is refused before anything is
/// made for it.
#[test]
fn agy_not_installed_gets_no_session() {
    let live = Live::with_vars(&[], &[(chasm_agy::launch::BIN_ENV, "/nonexistent/agy")]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    let refused = app.act(Action::NewSession {
        parent: None,
        harness: Harness::Agy,
        cwd: cwd.to_str().unwrap().to_owned(),
        resume: None,
        fork: false,
        ask_approvals: false,
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
    });
    let ActResult::Rejected {
        reason: Rejection::HarnessUnavailable { harness, reason },
    } = refused
    else {
        panic!("{refused:?}");
    };
    assert_eq!(harness, Harness::Agy);
    assert!(reason.starts_with("agy is not installed"), "{reason}");
    let started = live.ctl(chasm_client::ctl::Request::SessionNew {
        cwd,
        harness: Harness::Agy,
        ask_approvals: false,
    });
    assert!(
        matches!(&started, chasm_client::ctl::Response::Error(e) if e.starts_with("agy is not installed")),
        "{started:?}"
    );
}

/// What agy keeps of a session chasm runs shows beside it: the model call
/// its transcript records last (the model that ran and the call's tokens,
/// which ACP doesn't report) and the title in agy's summaries, even when
/// written after agy's last output. Search finds the conversation once,
/// as the chasm session, and the run's end records its brain directory.
#[test]
fn agys_own_record_shows_beside_the_session() {
    const CONVERSATION: &str = "5c1f0e2a-7b44-4d0e-9a51-3f2d8c6b1e07";
    let mut runs = scripts("simple-turn");
    runs[0].push_str("{\"do\": \"exit\", \"code\": 0}\n");
    // The title is looked up again every 200 ms rather than every 5 s.
    let live = Live::agy_with_vars(
        &runs,
        &[("CHASM_TEST_AGY_TITLE_EVERY_MS", "200"), HISTORY_TICK],
    );
    let store = live.env.home.path().join(chasm_history::agy::STORE);
    let brain = store.join("brain").join(CONVERSATION);
    let logs = brain.join(".system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::create_dir_all(store.join("conversations")).unwrap();
    fs::write(store.join(format!("conversations/{CONVERSATION}.db")), "").unwrap();
    let transcript = include_str!("../../../chasm-history/fixtures/agy/transcript_full.jsonl");
    let lines: Vec<&str> = transcript.lines().collect();
    fs::write(
        logs.join("transcript_full.jsonl"),
        format!("{}\n", lines[..2].join("\n")),
    )
    .unwrap();

    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let session_id = session.to_string();
    let handle = app.subscribe(chasm_protocol::Topic::Live { session });
    let index = app.subscribe(chasm_protocol::Topic::Index {});
    send(&mut app, session, "What is 2+2? Plan it first.");
    wait_until("the run to end", || {
        matches!(live.live_state(&session_id).run, RunState::Ended { .. })
    });
    // agy titles the conversation after its last output.
    let summaries = rusqlite::Connection::open(store.join("conversation_summaries.db")).unwrap();
    summaries
        .execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id TEXT, title TEXT, \
               workspace_uris TEXT, nesting_depth INTEGER)",
        )
        .unwrap();
    summaries
        .execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Adding two and two', '[]', 0)",
            [CONVERSATION],
        )
        .unwrap();
    let call = |app: &App| app.live(handle).and_then(|l| l.state.model_call);
    app.wait("the first model call", |app| {
        call(app).is_some_and(|c| c.step == Some(1))
    });
    // Written after agy's last output.
    fs::write(logs.join("transcript_full.jsonl"), transcript).unwrap();
    app.wait("the last model call", |app| {
        call(app).is_some_and(|c| c.step == Some(5))
    });
    assert_eq!(
        call(&app).unwrap(),
        chasm_model::ModelCall {
            step: Some(5),
            model: Some("gemini-4-neon-high".into()),
            input_tokens: Some(1210),
            cache_read_tokens: Some(15970),
            output_tokens: Some(88),
        }
    );
    app.wait("the title in the index", |app| {
        app.summary(index, session)
            .is_some_and(|s| s.title.as_deref() == Some("Adding two and two"))
    });
    let state = live.live_state(&session_id);
    assert_eq!(state.model_call, call(&app));
    assert_eq!(state.title.as_deref(), Some("Adding two and two"));

    let hits = search_history(&mut app, "uncommitted");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].harness, Harness::Agy);
    assert_eq!(hits[0].native_id, CONVERSATION);
    assert_eq!(hits[0].session, Some(session));

    let (state, path, copy): (String, Option<String>, Option<String>) = live
        .env
        .db()
        .query_row(
            "SELECT state, source_path, copy_path FROM run_jsonl \
             WHERE session_id = ?1 AND run_id = '1'",
            [&session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(state, "linked");
    assert_eq!(path.map(PathBuf::from), Some(brain));
    assert_eq!(copy, None);
}

/// The hits of a history search once there are some.
fn search_history(app: &mut App, query: &str) -> Vec<chasm_protocol::HistoryHit> {
    use chasm_protocol::{FetchBody, FetchReq};
    let mut hits = Vec::new();
    wait_until(&format!("a hit for {query:?}"), || {
        if let Ok(FetchBody::SearchHistory { hits: found, .. }) =
            app.fetch(FetchReq::SearchHistory {
                query: query.into(),
                limit: 10,
                profile: None,
            })
        {
            hits = found;
        }
        !hits.is_empty()
    });
    hits
}

/// An approvals restart in a worktree being removed waits for the removal
/// rather than giving the restart up: once the removal ends without
/// archiving the agent, it restarts and the prompt queued before goes to
/// the new run.
#[test]
fn an_approvals_restart_waits_out_a_removal_of_its_worktree() {
    let live = Live::agy(&held_resume());
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, true);
    let session_id = session.to_string();
    send(&mut app, session, "Remember the code word PELICAN.");
    wait_until("the turn to start", || {
        matches!(live.live_state(&session_id).turn, TurnState::Running { .. })
    });
    set_approvals(&mut app, session, ApprovalMode::Skip);
    send(&mut app, session, "What was the code word?");
    let fence = live.fence(&session_id);
    release(&live);
    wait_until("run 1 to end for its restart", || {
        matches!(
            live.live_state(&session_id).run,
            RunState::Ended { run: RunSeq(1), .. }
        )
    });
    wait_until("the restart to wait for the removal", || {
        live.log()
            .contains(&format!("session {session_id}: restart waits for"))
    });
    assert!(!live.dir(&session_id, "2").exists());
    let restart: i64 = live
        .env
        .db()
        .query_row(
            "SELECT restart FROM stop_intents WHERE session_id = ?1 AND run_id = '1'",
            [&session_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(restart, 1, "the restart is kept");

    live.unfence(&fence);
    // Unchanged, the mode only pokes the scheduler, as a removal's end does.
    set_approvals(&mut app, session, ApprovalMode::Skip);
    wait_turn(&live, &session_id, RunSeq(2), 1);
    assert!(skipped_approvals(&live, 1), "run 2 skips");
    assert_eq!(
        methods(&written(&live, &session_id, "2")),
        ["initialize", "session/resume", "session/prompt"]
    );
}

/// agy can't continue its session from an earlier point, so a rewind opens
/// a new one: the next prompt carries the conversation kept ahead of its
/// own text, the timeline shows the text typed, and the notice says so.
#[test]
fn a_rewind_starts_agy_afresh_with_the_conversation_kept() {
    let turn = fs::read_to_string(scenario::root().join("scenarios/simple-turn.ndjson")).unwrap();
    let lines: Vec<&str> = turn.lines().collect();
    // The same turn again in the same process, as a second prompt.
    let again: String = lines[4..]
        .iter()
        .map(|l| format!("{}\n", l.replace("\"id\": 3", "\"id\": 4")))
        .collect();
    let first = format!("{turn}{again}");
    let live = Live::agy(&[first, turn]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let id = session.to_string();
    send(&mut app, session, "What is 2+2? Plan it first.");
    wait_turn(&live, &id, RunSeq(1), 1);
    let second = send(&mut app, session, "What is 2+2? Plan it first.");
    wait_turn(&live, &id, RunSeq(1), 2);

    // The preview says so before anything is rewound.
    let Ok(chasm_protocol::FetchBody::RewindPreview { preview }) =
        app.fetch(chasm_protocol::FetchReq::RewindPreview {
            session,
            to: chasm_model::ItemId::for_action(second),
        })
    else {
        panic!("no preview\n{}", live.log());
    };
    assert_eq!(preview.refused, None, "{preview:?}");
    assert!(preview.context, "{preview:?}");

    let rewind = chasm_client::new_action_id();
    let action = Action::Rewind {
        session,
        to: chasm_model::ItemId::for_action(second),
        files: false,
    };
    assert!(
        matches!(app.act_as(rewind, action), ActResult::Done { .. }),
        "{}",
        live.log()
    );
    wait_until("the rewound run to end", || {
        matches!(live.live_state(&id).run, RunState::Ended { .. })
    });
    let notice = live
        .timeline(&id)
        .into_iter()
        .find_map(|(_, item)| match item.body {
            ItemBody::Notice {
                notice: Notice::Rewound { context, .. },
            } => Some(context),
            _ => None,
        });
    assert_eq!(notice, Some(true), "the notice says the agent gets context");

    let typed = "Carry on.";
    let action = || Action::Send {
        attachments: Vec::new(),
        session,
        text: typed.into(),
        mode: SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    };
    let mut sent = app.act(action());
    while sent
        == (ActResult::Rejected {
            reason: Rejection::StopPending {},
        })
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
        sent = app.act(action());
    }
    assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
    wait_turn(&live, &id, RunSeq(2), 1);

    // A new session, whose first prompt opens with the conversation kept.
    let writes = written(&live, &id, "2");
    assert_eq!(
        methods(&writes),
        ["initialize", "session/new", "session/prompt"]
    );
    let blocks = writes[2]["params"]["prompt"].as_array().unwrap();
    let context = blocks[0]["text"].as_str().unwrap();
    assert!(context.starts_with("<earlier-conversation>"), "{context}");
    assert!(
        context.contains("User: What is 2+2? Plan it first."),
        "{context}"
    );
    assert_eq!(context.matches("User: ").count(), 1, "{context}");
    assert_eq!(blocks.last().unwrap()["text"].as_str(), Some(typed));
    // The timeline shows what was typed.
    let users: Vec<String> = texts(&live.timeline(&id))
        .into_iter()
        .filter(|(who, _)| who == "user")
        .map(|(_, text)| text)
        .collect();
    assert_eq!(users, ["What is 2+2? Plan it first.", typed]);
    no_duplicates(&live, &id, "2");
}

/// A model and thinking level chosen before the first prompt are agy's
/// `model` and `thought_level` options, given in that order once the
/// session is open, each answered before the next and before the prompt.
/// Then the efforts offered are the chosen model's own.
#[test]
fn a_model_and_effort_chosen_before_the_first_prompt_are_given_in_order() {
    let live = Live::agy(&scripts("choose-model"));
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let id = session.to_string();
    for action in [
        Action::SetModel {
            session,
            model: "gemini-4-carbon".into(),
            picked: false,
        },
        Action::SetEffort {
            session,
            effort: "low".into(),
            picked: false,
        },
    ] {
        let set = app.act(action);
        assert!(matches!(set, ActResult::Done { .. }), "{set:?}");
    }
    send(&mut app, session, "Hi.");
    wait_turn(&live, &id, RunSeq(1), 1);

    let writes = written(&live, &id, "1");
    assert_eq!(
        methods(&writes),
        [
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option",
            "session/prompt"
        ]
    );
    let set = |w: &Value| {
        (
            w["params"]["configId"].clone(),
            w["params"]["value"].clone(),
        )
    };
    assert_eq!(
        (set(&writes[2]), set(&writes[3])),
        (
            ("model".into(), "gemini-4-carbon".into()),
            ("thought_level".into(), "low".into())
        )
    );
    let state = live.live_state(&id);
    assert_eq!(state.model.as_deref(), Some("gemini-4-carbon"));
    assert_eq!(state.effort.as_deref(), Some("low"));
    assert_eq!(
        state.model_option("gemini-4-carbon").unwrap().efforts,
        ["low", "high"]
    );
    // Carbon offers no xhigh.
    let set = app.act(Action::SetEffort {
        session,
        effort: "xhigh".into(),
        picked: false,
    });
    assert!(
        matches!(
            set,
            ActResult::Rejected {
                reason: Rejection::Unsupported {}
            }
        ),
        "{set:?}"
    );
}

/// An effort picked before agy listed its models isn't given to a model
/// without levels, which agy would refuse, nor kept as the session's; and
/// the level agy opened the session at is gone with its model.
#[test]
fn an_effort_the_chosen_model_does_not_offer_is_dropped() {
    const PLAIN: &str = "gemini-pro-orchestrator-neon";
    let mut script = String::new();
    for line in scripts("choose-model")[0].lines() {
        let mut step: Value = serde_json::from_str(line).unwrap();
        // The answer to the level, and its request.
        if step["msg"]["id"] == 4 {
            continue;
        }
        if let Some(listed) = step["msg"]["result"]["models"]["availableModels"].as_array_mut() {
            listed.push(serde_json::json!({"modelId": PLAIN, "name": "Orchestrator (Neon)"}));
        } else {
            let msg = &mut step["msg"];
            for at in ["/result/configOptions", "/params/update/configOptions"] {
                if let Some(options) = msg.pointer_mut(at).and_then(Value::as_array_mut) {
                    options.retain(|o| o["id"] != "thought_level");
                    options[0]["currentValue"] = PLAIN.into();
                }
            }
            for at in ["/msg/params/value", "/match/params/value"] {
                if let Some(value) = step.pointer_mut(at) {
                    *value = PLAIN.into();
                }
            }
        }
        script.push_str(&format!("{step}\n"));
    }
    let live = Live::agy(&[script]);
    agy_settings(&live, "Gemini 4 Neon (Low)");
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let session = new_session(&live, &mut app, false);
    let id = session.to_string();
    for action in [
        Action::SetEffort {
            session,
            effort: "high".into(),
            picked: false,
        },
        Action::SetModel {
            session,
            model: PLAIN.into(),
            picked: false,
        },
    ] {
        let set = app.act(action);
        assert!(matches!(set, ActResult::Done { .. }), "{set:?}");
    }
    app.wait("the pick, kept while no list is known", |app| {
        app.summary(index, session)
            .is_some_and(|s| s.model.as_deref() == Some(PLAIN) && s.effort.is_some())
    });
    send(&mut app, session, "Hi.");
    wait_turn(&live, &id, RunSeq(1), 1);
    assert_eq!(
        options_set(&live, &id, "1"),
        [("model".to_owned(), PLAIN.to_owned())]
    );
    assert_eq!(live.live_state(&id).effort, None);
    app.wait("no effort", |app| {
        app.summary(index, session)
            .is_some_and(|s| s.effort.is_none())
    });
}

/// agy's own settings: its terminal UI's last pick.
fn agy_settings(live: &Live, model: &str) {
    let dir = live.env.home.path().join(".gemini/antigravity-cli");
    fs::create_dir_all(&dir).unwrap();
    let settings = serde_json::json!({ "model": model });
    fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
}

/// The config options written to `run`, in order.
fn options_set(live: &Live, session: &str, run: &str) -> Vec<(String, String)> {
    (written(live, session, run).iter())
        .filter(|w| w["method"] == "session/set_config_option")
        .map(|w| {
            let param = |key: &str| w["params"][key].as_str().unwrap().to_owned();
            (param("configId"), param("value"))
        })
        .collect()
}

/// `agy acp` ignores the model and level its settings name, so a run is
/// given them before its prompt where the user picked none.
#[test]
fn a_run_is_given_the_model_and_effort_of_agys_settings() {
    let live = Live::agy(&scripts("choose-model"));
    agy_settings(&live, "Gemini 4 Carbon (Low)");
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let id = session.to_string();
    send(&mut app, session, "Hi.");
    wait_turn(&live, &id, RunSeq(1), 1);
    assert_eq!(
        options_set(&live, &id, "1"),
        [
            ("model".into(), "gemini-4-carbon".into()),
            ("thought_level".into(), "low".into())
        ]
    );
    assert_eq!(live.live_state(&id).effort.as_deref(), Some("low"));
}

/// A picked level wins over the one agy's settings name, in the run's first
/// session and in the one a `/clear` opens, each given it once.
#[test]
fn a_picked_effort_wins_over_agys_settings_and_outlives_a_clear() {
    let mut script = String::new();
    for line in scripts("clear")[0].lines() {
        script.push_str(line);
        script.push('\n');
        let step: Value = serde_json::from_str(line).unwrap();
        let result = &step["msg"]["result"];
        let Some(native) = result["sessionId"].as_str() else {
            continue;
        };
        for (option, value) in [("model", "gemini-4-neon"), ("thought_level", "low")] {
            let id = format!("{option}-{native}");
            let params = serde_json::json!(
                {"sessionId": native, "configId": option, "value": value});
            let set = serde_json::json!({"dir": "in", "match": {"params": params}, "msg":
                {"jsonrpc": "2.0", "id": id, "method": "session/set_config_option",
                 "params": params}});
            let mut options = result["configOptions"].clone();
            for o in options.as_array_mut().unwrap() {
                if o["id"] == "thought_level" && option == "thought_level" {
                    o["currentValue"] = value.into();
                }
            }
            let answer = serde_json::json!({"dir": "out", "msg":
                {"jsonrpc": "2.0", "id": id, "result": {"configOptions": options}}});
            script.push_str(&format!("{set}\n{answer}\n"));
        }
    }
    let live = Live::agy(&[script]);
    // The name agy gave the model before it listed it as "Gemini Neon".
    agy_settings(&live, "Gemini 4 Neon (Medium)");
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let id = session.to_string();
    let set = app.act(Action::SetEffort {
        session,
        effort: "low".into(),
        picked: false,
    });
    assert!(matches!(set, ActResult::Done { .. }), "{set:?}");
    for (n, text) in [(1, "Remember it."), (2, "/clear"), (3, "What was it?")] {
        send(&mut app, session, text);
        wait_turn(&live, &id, RunSeq(1), n);
    }
    let once = [
        ("model".to_owned(), "gemini-4-neon".to_owned()),
        ("thought_level".to_owned(), "low".to_owned()),
    ];
    assert_eq!(options_set(&live, &id, "1"), [once.clone(), once].concat());
    assert_eq!(live.live_state(&id).effort.as_deref(), Some("low"));
}

/// `/clear` has agy open a new session as the run's own opened, in the
/// same process, which the session goes on in: the next prompt goes to
/// it, the context starts empty, and the transcript shows the clear as a
/// notice rather than a message.
#[test]
fn agy_clear_goes_on_in_a_new_session() {
    const NEW: &str = "32de84f1-ffb1-4dad-920f-571cd18374a5";
    let mut live = Live::agy(&scripts("clear"));
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app, false);
    let id = session.to_string();
    send(&mut app, session, "Remember the code word ZEBRA-41.");
    wait_turn(&live, &id, RunSeq(1), 1);
    let clear = send(&mut app, session, " /clear\n");
    wait_turn(&live, &id, RunSeq(1), 2);
    let state = live.live_state(&id);
    assert_eq!(state.provider_session.as_deref(), Some(NEW));
    assert_eq!(state.context.and_then(|c| c.tokens), None);
    send(
        &mut app,
        session,
        "What code word did I ask you to remember?",
    );
    wait_turn(&live, &id, RunSeq(1), 3);

    let writes = written(&live, &id, "1");
    assert_eq!(
        methods(&writes),
        [
            "initialize",
            "session/new",
            "session/prompt",
            "session/new",
            "session/prompt"
        ]
    );
    let mut expected = writes[1]["params"].clone();
    expected["_meta"]["chasm"] = serde_json::json!({"action": clear.to_string()});
    assert_eq!(writes[3]["params"], expected);
    assert_eq!(writes[4]["params"]["sessionId"], NEW);
    let timeline = live.timeline(&id);
    assert_eq!(
        texts(&timeline),
        [
            ("user".into(), "Remember the code word ZEBRA-41.".into()),
            ("agent".into(), "OK".into()),
            (
                "user".into(),
                "What code word did I ask you to remember?".into()
            ),
            ("agent".into(), "UNKNOWN".into()),
        ]
    );
    assert!(timeline.iter().any(|(_, item)| matches!(
        item.body,
        ItemBody::Notice {
            notice: Notice::ContextReset {
                cause: chasm_model::ResetCause::Clear
            }
        }
    )));

    drop(app);
    live.kill9();
    lose_cache(&live);
    live.start();
    wait_turn(&live, &id, RunSeq(1), 3);
    assert_eq!(live.timeline(&id), timeline, "the rebuilt timeline");
    no_duplicates(&live, &id, "1");
}

/// Deleting a conversation from History keeps what its subagents used with
/// it, though nothing had read their transcripts yet: only its own directory
/// says that it started them.
#[test]
fn a_deleted_conversation_keeps_what_its_unread_subagents_used() {
    const CONVERSATION: &str = "26a1623a-030f-44e1-8f96-32de87640c5b";
    const CHILD: &str = "26a1623a-0000-4000-8000-0000000000c1";
    const GRANDCHILD: &str = "26a1623a-0000-4000-8000-0000000000c2";
    let trash = tempfile::tempdir().unwrap();
    let dir: &'static str = Box::leak(trash.path().to_str().unwrap().to_owned().into_boxed_str());
    let live = Live::with_vars(&[], &[("CHASM_TEST_TRASH", dir), HISTORY_TICK]);
    // The next pass over the logs is an hour away unless one is asked for.
    wait_until("the first pass over the logs", || {
        live.log().contains("read what agents used")
    });
    let store = live.env.home.path().join(chasm_history::agy::STORE);
    let transcript = include_str!("../../../chasm-history/fixtures/agy/transcript_full.jsonl");
    for (id, started) in [
        (CONVERSATION, Some(CHILD)),
        (CHILD, Some(GRANDCHILD)),
        (GRANDCHILD, None),
    ] {
        let brain = chasm_history::agy::brain(&store, id);
        let logs = brain.join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("transcript_full.jsonl"), transcript).unwrap();
        let subagents = chasm_history::agy::subagents_dir(&store, id);
        fs::create_dir_all(&subagents).unwrap();
        if let Some(child) = started {
            fs::write(subagents.join(format!("{child}.json")), "{}").unwrap();
        }
        // Old enough that nothing may still be writing to it.
        let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let mut dirs = vec![brain];
        while let Some(path) = dirs.pop() {
            if path.is_dir() {
                dirs.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            }
            (fs::File::open(&path).unwrap())
                .set_modified(an_hour_ago)
                .unwrap();
        }
    }
    let mut app = App::new(&live);
    let mut deletion = None;
    wait_until("the conversation to be deletable", || {
        let asked = app.fetch(chasm_protocol::FetchReq::HistoryDeletion {
            harness: Harness::Agy,
            native_id: CONVERSATION.into(),
        });
        if let Ok(chasm_protocol::FetchBody::HistoryDeletion { deletion: plan }) = asked {
            assert_eq!(plan.refused, None);
            deletion = Some(plan);
        }
        deletion.is_some()
    });
    let deletion = deletion.unwrap();
    let deleted = app.act(Action::DeleteHistory {
        harness: Harness::Agy,
        native_id: CONVERSATION.into(),
        paths: deletion.paths,
        archived: deletion.archived,
    });
    assert!(matches!(deleted, ActResult::Done { .. }), "{deleted:?}");
    let query = chasm_protocol::UsageQuery {
        profile: None,
        harness: None,
        range: chasm_protocol::UsageRange::All {},
        midnights: Vec::new(),
        bars: Vec::new(),
    };
    let report = match app.fetch(chasm_protocol::FetchReq::Usage { query }) {
        Ok(chasm_protocol::FetchBody::Usage { report }) => report,
        other => panic!("{other:?}\n{}", live.log()),
    };
    let chats: Vec<_> = (report.chats.iter())
        .map(|c| (c.native_id.as_deref(), c.deleted))
        .collect();
    assert_eq!(chats, [(Some(CONVERSATION), true)]);
    let output: u64 = report.uses.iter().map(|u| u.output).sum();
    let told: u64 = (transcript.lines())
        .filter_map(|l| serde_json::from_str::<Value>(l).unwrap()["output_tokens"].as_u64())
        .sum();
    assert_eq!(output, 3 * told);
}
