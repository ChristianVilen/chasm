//! Retention against a real chasmd with a two-second window: receipts go
//! but the one an undo needs stays, an action too old to have a receipt is
//! refused, unnamed attachment files and superseded transcript copies are
//! deleted, and a file sent to an agent outlasts the prompt that sent it
//! by a window.

use crate::support;

use std::fs;
use std::time::{Duration, SystemTime};

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_daemon::prune::Pruned;
use chasm_model::{Attachment, SessionId};
use chasm_protocol::{ActResult, Action, Rejection, SnoozeUntil};
use support::app::App;
use support::live::Live;

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;
const INIT_OK: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{"models":[]}}}"#;

/// The window, in seconds.
const RETAIN: u64 = 2;

fn live(scripts: &[&str]) -> Live {
    // Passes run when the test asks.
    Live::with_config(
        scripts,
        &[],
        &format!("retention:\n  keep: {RETAIN}s\n  prune_every: 1h\n"),
    )
}

fn prune(live: &Live) -> Pruned {
    match live.ctl(Ctl::Prune) {
        Response::Pruned(pruned) => pruned,
        other => panic!("{other:?}"),
    }
}

fn past_the_window() {
    std::thread::sleep(Duration::from_secs(RETAIN) + Duration::from_millis(300));
}

fn done(result: &ActResult) -> bool {
    matches!(result, ActResult::Done { .. })
}

#[test]
fn receipts_go_after_the_window_but_a_snoozes_stays_for_its_undo() {
    let script = format!(">>> {INIT}\n{INIT_OK}\n### hang\n");
    let live = live(&[&script]);
    let mut app = App::new(&live);
    let (session, _) = live.new_session();
    live.sent(&session, INIT);
    let session: SessionId = session.parse().unwrap();

    let wake = chasm_client::new_action_id();
    assert!(done(&app.act_as(wake, Action::Wake { session })));
    let snooze = chasm_client::new_action_id();
    let snoozed = app.act_as(
        snooze,
        Action::Snooze {
            session,
            until: SnoozeUntil::UntilNeeded {},
        },
    );
    assert!(done(&snoozed), "{snoozed:?}");

    past_the_window();
    assert_eq!(prune(&live).receipts, 1);
    let kept: Vec<String> = live
        .env
        .db()
        .prepare("SELECT action_id FROM receipts")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(kept, [snooze.to_string()]);

    // The wake again: its receipt is gone and its ID too old to decide.
    assert_eq!(
        app.act_as(wake, Action::Wake { session }),
        ActResult::Rejected {
            reason: Rejection::Expired {}
        }
    );
    // The snooze's undo still finds it.
    let undone = app.act(Action::UndoSnooze { session, snooze });
    assert!(done(&undone), "{undone:?}");
}

#[test]
fn unnamed_attachment_files_and_superseded_transcript_copies_go() {
    let live = live(&[]);
    let paths = &live.env.paths;
    let store = |bytes: &[u8]| chasm_core::attachments::store(paths, bytes).unwrap();
    let (named, unnamed, again) = (store(b"named"), store(b"unnamed"), store(b"again"));
    let aside = store(b"aside");
    let stashed = store(b"stashed");
    let dir = chasm_core::attachments::dir(paths);
    let tmp = dir.join(".tmp-1-0");
    fs::write(&tmp, b"torn").unwrap();
    let age = |path: &std::path::Path| {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
    };
    for id in [&named, &unnamed, &again, &aside, &stashed] {
        age(&dir.join(id));
    }
    // Moved aside by a pass that didn't finish, while a draft names it.
    fs::rename(dir.join(&aside), dir.join(format!(".gc-{aside}"))).unwrap();
    age(&tmp);
    let text = |id: &str| Attachment::Text {
        blob: id.parse().unwrap(),
        bytes: 5,
        lines: 1,
        terminal: None,
    };
    let db = live.env.db();
    db.execute(
        "INSERT INTO drafts (session_id, rev, text, attachments) VALUES ('s', 1, '', ?1)",
        [serde_json::to_string(&[text(&named), text(&aside)]).unwrap()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO draft_stash (stash_id, session_id, text, attachments, stashed_at) \
         VALUES ('x', 's', '', ?1, 0)",
        [serde_json::to_string(&[text(&stashed)]).unwrap()],
    )
    .unwrap();
    // Run 1's copy of provider session p is superseded by run 2's, which
    // begins with it; q's and another session's aren't, nor r's, which Claude
    // started over.
    let copies = tempfile::tempdir().unwrap();
    for (session, run, provider, text) in [
        ("s", "1", "p", "{}\n"),
        ("s", "2", "p", "{}\n{}\n"),
        ("s", "3", "q", "{}\n"),
        ("s", "4", "r", "{\"full\":1}\n"),
        ("s", "5", "r", "{}\n"),
        ("s", "6", "r", "{}\n{\"longer\":\"than the full one\"}\n"),
        ("t", "1", "p", "{}\n"),
    ] {
        let copy = copies.path().join(format!("{session}-{run}"));
        fs::write(&copy, text).unwrap();
        db.execute(
            "INSERT INTO run_jsonl (session_id, run_id, provider_session_id, state, \
             source_path, copy_path, len, sha256, recorded_at) \
             VALUES (?1, ?2, ?3, 'copied', '/x', ?4, length(?5), zeroblob(32), 0)",
            [session, run, provider, copy.to_str().unwrap(), text],
        )
        .unwrap();
    }

    // Stored again, as a paste of the same bytes does.
    store(b"again");
    let pruned = prune(&live);
    assert_eq!((pruned.attachments, pruned.transcript_copies), (2, 2));
    let mut left: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    let mut want = vec![named, again, aside, stashed];
    want.sort();
    assert_eq!(left, want);
    let mut copies_left: Vec<String> = fs::read_dir(copies.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    copies_left.sort();
    assert_eq!(copies_left, ["s-2", "s-3", "s-4", "s-6", "t-1"]);
    let forgotten: Option<String> = db
        .query_row(
            "SELECT copy_path FROM run_jsonl WHERE session_id = 's' AND run_id = '1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(forgotten, None);
    // Nothing more to do.
    assert!(prune(&live).is_empty());
}

/// The prompts a pass deletes with their outbox rows are still recalled:
/// the composer's history outlives the window.
#[test]
fn prompts_pruned_with_their_rows_are_still_recalled() {
    let live = live(&["### respond\n### respond\n### respond\n"]);
    let mut app = App::new(&live);
    let cwd = live.env.home.path().join("proj");
    fs::create_dir(&cwd).unwrap();
    let session = match app.act(Action::NewSession {
        parent: None,
        harness: chasm_model::Harness::Claude,
        cwd: cwd.to_str().unwrap().to_owned(),
        resume: None,
        fork: false,
        ask_approvals: false,
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
    }) {
        ActResult::Done {
            created: Some(chasm_protocol::Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    };
    let id = session.to_string();
    for (n, text) in [(1, "first"), (2, "second"), (3, "third")] {
        let sent = app.act(Action::Send {
            attachments: Vec::new(),
            session,
            text: text.into(),
            mode: chasm_protocol::SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        });
        assert!(done(&sent), "{sent:?}");
        support::wait_until("the turn to end", || {
            let state = live.live_state(&id);
            state.turn == chasm_model::TurnState::Idle {}
                && state.last_turn.is_some_and(|t| t.n == n)
        });
    }

    // A prompt stays while it can be rewound to; these stand for prompts
    // the session's newer checkpoints have pushed past that.
    live.env
        .db()
        .execute("DELETE FROM turn_checkpoints WHERE session_id = ?1", [&id])
        .unwrap();
    past_the_window();
    assert!(prune(&live).prompts > 0, "{}", live.log());
    let recalled = app.fetch(chasm_protocol::FetchReq::PromptHistory {
        sessions: vec![session],
        limit: 10,
    });
    assert_eq!(
        recalled,
        Ok(chasm_protocol::FetchBody::PromptHistory {
            prompts: ["third", "second", "first"].map(String::from).to_vec(),
        })
    );
}

/// Files from another machine go once nothing names them, and not before:
/// a draft, a stashed one and a queued prompt keep theirs whatever its age.
#[test]
fn files_from_another_machine_go_once_unnamed() {
    use std::io::Write as _;
    let live = live(&[]);
    let paths = &live.env.paths;
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
    let put = |age: Option<SystemTime>| {
        let mut file = chasm_core::attachments::Incoming::new(paths, "demo.mov").unwrap();
        file.write_all(b"video").unwrap();
        let path = file.finish().unwrap();
        if let Some(at) = age {
            let dir = fs::File::open(path.parent().unwrap()).unwrap();
            dir.set_modified(at).unwrap();
        }
        path
    };
    let list = |path: &std::path::Path, video: bool| {
        let (path, bytes, origin) = (path.to_str().unwrap().to_owned(), 5, None);
        let file = match video {
            true => Attachment::Video {
                path,
                bytes,
                duration_ms: None,
                poster: None,
                origin,
            },
            false => Attachment::File {
                path,
                bytes,
                origin,
            },
        };
        serde_json::to_string(&[file]).unwrap()
    };
    let (drafted, stashed, queued) = (put(Some(old)), put(Some(old)), put(Some(old)));
    let (unnamed, recent) = (put(Some(old)), put(None));
    let db = live.env.db();
    db.execute(
        "INSERT INTO drafts (session_id, rev, text, attachments) VALUES ('s', 1, '', ?1)",
        [list(&drafted, true)],
    )
    .unwrap();
    db.execute(
        "INSERT INTO draft_stash (stash_id, session_id, text, attachments, stashed_at) \
         VALUES ('x', 's', '', ?1, 0)",
        [list(&stashed, false)],
    )
    .unwrap();
    db.execute(
        "INSERT INTO prompts (action_id, session_id, text, mode, status, queued_at, attachments) \
         VALUES ('a', 's', '', 'queue', 'queued', 0, ?1)",
        [list(&queued, false)],
    )
    .unwrap();
    assert_eq!(prune(&live).attachments, 1);
    assert!(!unnamed.parent().unwrap().exists());
    for kept in [&drafted, &stashed, &queued, &recent] {
        assert!(kept.is_file(), "{}", kept.display());
    }
    db.execute_batch("DELETE FROM drafts; DELETE FROM draft_stash; DELETE FROM prompts;")
        .unwrap();
    assert_eq!(prune(&live).attachments, 3);
    assert!(recent.is_file() && !drafted.exists());
}

/// An agent may pass an attachment's path on in text no list names, so a
/// file sent stays a window past its send once no prompt names it.
#[test]
fn a_sent_attachment_stays_a_window_past_its_send() {
    let live = live(&["### respond\n"]);
    let mut app = App::new(&live);
    let cwd = live.env.home.path().join("proj");
    fs::create_dir(&cwd).unwrap();
    let session = match app.act(Action::NewSession {
        parent: None,
        harness: chasm_model::Harness::Claude,
        cwd: cwd.to_str().unwrap().to_owned(),
        resume: None,
        fork: false,
        ask_approvals: false,
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
    }) {
        ActResult::Done {
            created: Some(chasm_protocol::Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    };
    let paths = &live.env.paths;
    let id = chasm_core::attachments::store(paths, b"shot").unwrap();
    let file = chasm_core::attachments::path(paths, &id);
    let age = || {
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
    };
    // Stored long ago, as a draft kept for days would have it.
    age();
    let sent = app.act(Action::Send {
        attachments: vec![Attachment::Text {
            blob: id.parse().unwrap(),
            bytes: 4,
            lines: 1,
            terminal: None,
        }],
        session,
        text: "done".into(),
        mode: chasm_protocol::SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    });
    assert!(done(&sent), "{sent:?}");
    let sid = session.to_string();
    support::wait_until("the turn to end", || {
        let state = live.live_state(&sid);
        state.turn == chasm_model::TurnState::Idle {} && state.last_turn.is_some()
    });
    // Its prompt gone, as when the session is deleted.
    live.env
        .db()
        .execute("DELETE FROM prompts WHERE session_id = ?1", [&sid])
        .unwrap();
    assert_eq!(prune(&live).attachments, 0);
    assert!(file.exists(), "kept a window past its send");
    age();
    assert_eq!(prune(&live).attachments, 1);
    assert!(!file.exists());
}

/// Texts too long to send in full go as files. The files outlast the
/// window for as long as the session has the prompts that sent them,
/// whose text and attachments the chat shows as sent.
#[test]
fn a_text_sent_as_a_file_stays_while_its_session_does() {
    let live = live(&["### respond\n"]);
    let mut app = App::new(&live);
    let (id, _) = live.new_session();
    let session: SessionId = id.parse().unwrap();
    let paths = &live.env.paths;
    let huge = "a line of the log\n".repeat(180_000);
    let paste = Attachment::Text {
        blob: (chasm_core::attachments::store(paths, huge.as_bytes()).unwrap())
            .parse()
            .unwrap(),
        bytes: huge.len() as u64,
        lines: 180_000,
        terminal: None,
    };
    let typed = "do this\n".repeat(20_000);
    let sends = [("why?", vec![paste]), (typed.as_str(), Vec::new())];
    for (n, (text, attachments)) in (1..).zip(sends.clone()) {
        let sent = app.act(Action::Send {
            attachments,
            session,
            text: text.into(),
            mode: chasm_protocol::SendMode::Queue,
            consumes_draft_rev: None,
            from: None,
            no_report: false,
        });
        assert!(done(&sent), "{sent:?}");
        support::wait_until("the turn to end", || {
            let state = live.live_state(&id);
            state.turn == chasm_model::TurnState::Idle {}
                && state.last_turn.is_some_and(|t| t.n == n)
        });
    }
    let shown: Vec<_> = (live.timeline(&id).into_iter())
        .filter_map(|(_, item)| match item.body {
            chasm_model::ItemBody::UserMessage {
                text, attachments, ..
            } => Some((text, attachments)),
            _ => None,
        })
        .collect();
    assert_eq!(shown, sends.map(|(text, list)| (text.to_owned(), list)));

    let files = [&huge, &typed].map(|text| {
        let id = chasm_core::attachments::id_of(text.as_bytes());
        chasm_core::attachments::text_path(paths, &id)
    });
    let age = || {
        for file in &files {
            fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
                .unwrap();
        }
    };
    let db = live.env.db();
    db.execute("DELETE FROM turn_checkpoints WHERE session_id = ?1", [&id])
        .unwrap();
    past_the_window();
    age();
    assert_eq!(prune(&live).attachments, 0);
    assert_eq!(fs::read_to_string(&files[0]).unwrap(), huge);
    assert_eq!(fs::read_to_string(&files[1]).unwrap(), typed);

    // Its prompts gone, as when the session is deleted.
    db.execute("DELETE FROM prompts WHERE session_id = ?1", [&id])
        .unwrap();
    assert_eq!(prune(&live).attachments, 2);
    assert!(files.iter().all(|f| !f.exists()));
}
