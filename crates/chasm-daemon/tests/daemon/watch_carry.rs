//! Watch findings carried to the agent with the user's next message, once.

use crate::support;

use std::fs;

use chasm_model::SessionId;
use chasm_protocol::{ActResult, Action, Created, SendMode};
use rusqlite::params;
use support::app::App;
use support::live::{Live, now_ns};
use support::wait_until;

fn new_session(live: &Live, app: &mut App) -> SessionId {
    let cwd = live.env.home.path().join(format!("proj-{}", now_ns()));
    fs::create_dir(&cwd).unwrap();
    match app.act(Action::NewSession {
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
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

fn db(live: &Live) -> rusqlite::Connection {
    rusqlite::Connection::open(live.env.paths.data_dir.join("chasm.sqlite")).unwrap()
}

/// Commits a finding batch of one item to `watch`, as a check would.
fn find(live: &Live, watch: &str, id: &str, summary: &str) {
    let body = serde_json::json!({
        "title": "Crash reports",
        "items": [{
            "key": { "source": "issues", "id": id },
            "summary": summary,
            "reason": "the report shows a crash log.",
            "link": format!("https://example.com/{id}"),
        }],
    });
    db(live)
        .execute(
            "INSERT INTO watch_findings (watch, run_id, at_ms, body) \
             VALUES (?1, (SELECT coalesce(max(run_id), 0) + 1 FROM watch_findings), 0, ?2)",
            params![watch, body.to_string()],
        )
        .unwrap();
}

#[test]
fn a_finding_is_carried_once_with_the_user_s_next_message() {
    let live = Live::new(&["### respond"]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let other = new_session(&live, &mut app);
    db(&live)
        .execute(
            "INSERT INTO watches (id, session, spec, state, created_ms) \
             VALUES ('w1', ?1, '{}', 'active', 0)",
            [session.to_string()],
        )
        .unwrap();
    let send = |app: &mut App, text: &str, from: Option<SessionId>| {
        let sent = app.act(Action::Send {
            attachments: Vec::new(),
            session,
            text: text.into(),
            mode: SendMode::Queue,
            consumes_draft_rev: None,
            from,
            no_report: true,
        });
        assert!(matches!(sent, ActResult::Done { .. }), "{sent:?}");
    };
    let received = || fs::read_to_string(live.fake.path().join("received-0")).unwrap_or_default();
    let block = "<chasm-watch-findings>";

    find(&live, "w1", "1", "#70 · crash on startup");
    // Another agent's message carries nothing. Its turn waits for an
    // approval, so the user's message waits in the queue.
    send(&mut app, "approval", Some(other));
    let session_id = session.to_string();
    wait_until("the approval", || {
        !live.live_state(&session_id).open_requests.is_empty()
    });
    assert!(!received().contains(block), "{}", received());
    send(&mut app, "does that one fold?", None);
    // A batch found after the message was sent, before it goes, isn't its.
    find(&live, "w1", "2", "#40 · crash on exit");
    let request = live.live_state(&session_id).open_requests[0].id.clone();
    let approved = app.act(Action::Approve {
        session,
        request,
        mode: None,
        from: None,
        chat: None,
    });
    assert!(matches!(approved, ActResult::Done { .. }), "{approved:?}");
    wait_until("the user's message", || {
        received().contains("does that one fold?")
    });
    let heard = received();
    assert_eq!(heard.matches(block).count(), 1, "{heard}");
    assert!(
        heard.contains("[issues:1] #70 · crash on startup"),
        "{heard}"
    );
    assert!(!heard.contains("[issues:2]"), "{heard}");
    assert!(
        heard.find(block) < heard.find("does that one fold?"),
        "{heard}"
    );
    let carried: i64 = db(&live)
        .query_row(
            "SELECT count(*) FROM watch_findings WHERE carried_by IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(carried, 1);

    // A slash command leaves the newer batch to the next message, which
    // carries it alone.
    send(&mut app, "/status", None);
    wait_until("the slash command", || received().contains("/status"));
    assert_eq!(received().matches(block).count(), 1, "{}", received());
    send(&mut app, "and the other?", None);
    wait_until("the next message", || received().contains("and the other?"));
    let heard = received();
    assert_eq!(heard.matches(block).count(), 2, "{heard}");
    assert_eq!(heard.matches("[issues:1]").count(), 1, "{heard}");
    assert!(heard.contains("[issues:2] #40 · crash on exit"), "{heard}");
    send(&mut app, "thanks", None);
    wait_until("the last message", || received().contains("thanks"));
    assert_eq!(received().matches(block).count(), 2, "{}", received());
}
