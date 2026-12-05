//! Actions end to end: a real chasmd and fake-claude runs, driven by a
//! `chasm-client` as the app drives them.

mod support;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chasm_claude_rpc::scenario;
use chasm_client::{ChannelConnector, Client, Config, Event, Events, Store, TopicHandle, View};
use chasm_daemon::outbox;
use chasm_model::{ActionId, Item, ItemBody, RequestId, RunSeq, SessionId, TurnState};
use chasm_protocol::{
    ActResult, Action, ClientKind, Created, Draft, DraftRev, LiveSnapshot, Rejection, Row,
    SendMode, SessionSummary, Topic,
};
use chasm_run::session_dir::{self, IN_LOG, InRecord};
use support::live::{Live, now_ns};
use support::{TIMEOUT, wait_until};

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;
const SID: &str = "3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915";

/// A client acting on a chasmd, keeping the topics it subscribed to.
struct App {
    client: Client,
    events: Events,
    store: Store,
}

impl App {
    fn new(live: &Live) -> Self {
        let paths = &live.env.paths;
        let (client, events) = Client::start(
            Config {
                channel: paths.channel.to_string(),
                kind: ClientKind::App,
                build_id: chasm_build::BUILD_ID.to_owned(),
                build_seq: chasm_build::BUILD_SEQ,
            },
            ChannelConnector::new(paths.clone(), false),
        );
        Self {
            client,
            events,
            store: Store::new(),
        }
    }

    fn subscribe(&mut self, topic: Topic) -> TopicHandle {
        let handle = self.client.subscribe(topic.clone());
        self.store.track(handle, topic);
        handle
    }

    fn summary(&self, handle: TopicHandle, session: SessionId) -> Option<SessionSummary> {
        match &self.store.get(handle)?.view {
            View::Index(rows) => rows.values().find_map(|row| match row {
                Row::Session(s) if s.id == session => Some(s.clone()),
                _ => None,
            }),
            _ => None,
        }
    }

    fn live(&self, handle: TopicHandle) -> Option<LiveSnapshot> {
        match &self.store.get(handle)?.view {
            View::Live(live) => live.as_deref().cloned(),
            _ => None,
        }
    }

    /// Acts under `id` and returns its result, applying every event
    /// before it.
    fn act_as(&mut self, id: ActionId, action: Action) -> ActResult {
        self.client.act_with_id(id, action);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).expect("an ack");
            let _ = self.store.apply(&event);
            if let Event::Ack { action_id, result } = event
                && action_id == id
            {
                return result;
            }
        }
    }

    fn act(&mut self, action: Action) -> ActResult {
        self.act_as(chasm_client::new_action_id(), action)
    }

    /// Applies events until `cond` holds of the store.
    fn wait(&mut self, what: &str, mut cond: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !cond(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for {what}");
            if let Ok(event) = self
                .events
                .recv_timeout(left.min(Duration::from_millis(100)))
            {
                let _ = self.store.apply(&event);
            }
        }
    }
}

fn new_session(live: &Live, app: &mut App) -> SessionId {
    let cwd = project(live);
    match app.act(Action::NewSession {
        cwd: cwd.to_str().unwrap().to_owned(),
        project: None,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

fn project(live: &Live) -> PathBuf {
    let cwd = live.env.home.path().join(format!("proj-{}", now_ns()));
    fs::create_dir(&cwd).unwrap();
    cwd
}

fn send(session: SessionId, text: &str, mode: SendMode) -> Action {
    Action::Send {
        session,
        text: text.into(),
        mode,
        consumes_draft_rev: None,
    }
}

fn done(draft_rev: Option<u64>) -> ActResult {
    ActResult::Done {
        created: None,
        draft_rev: draft_rev.map(DraftRev),
    }
}

fn rejected(reason: Rejection) -> ActResult {
    ActResult::Rejected { reason }
}

/// How many times each write was accepted into the run's `in.log`.
fn accepted(live: &Live, session: &str, run: &str) -> Vec<(u128, Vec<u8>)> {
    let log = session_dir::scan_log::<InRecord>(&live.dir(session, run).join(IN_LOG)).unwrap();
    log.records
        .into_iter()
        .filter_map(|r| match r {
            InRecord::Accepted {
                req_id, payload, ..
            } => Some((req_id, payload)),
            _ => None,
        })
        .collect()
}

fn user_texts(items: &[(u64, Item)]) -> Vec<String> {
    items
        .iter()
        .filter_map(|(_, item)| match &item.body {
            ItemBody::UserMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn receipts_drafts_and_marks() {
    let live = Live::new(&[]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let handle = app.subscribe(Topic::Live { session });
    let index = app.subscribe(Topic::Index {});
    app.wait("the snapshots", |app| {
        app.live(handle).is_some() && app.summary(index, session).is_some()
    });
    assert_eq!(app.live(handle).unwrap().draft.rev, DraftRev(0));

    // The draft is published, and previewed in the index, before the ack.
    let id = chasm_client::new_action_id();
    let set = |text: &str, base: u64| Action::SetDraft {
        session,
        text: text.into(),
        base_rev: DraftRev(base),
    };
    assert_eq!(app.act_as(id, set("hello", 0)), done(Some(1)));
    let preview = app.summary(index, session).unwrap().draft_preview;
    assert_eq!(preview.as_deref(), Some("hello"));
    let snapshot = app.live(handle).unwrap();
    assert_eq!(
        snapshot.draft,
        Draft {
            rev: DraftRev(1),
            text: "hello".into()
        }
    );

    // A retry gets the stored result, another payload under its ID is
    // refused, and a stale revision conflicts.
    assert_eq!(app.act_as(id, set("hello", 0)), done(Some(1)));
    assert_eq!(
        app.act_as(id, set("bye", 0)),
        rejected(Rejection::PayloadMismatch {})
    );
    let conflict = rejected(Rejection::DraftConflict {
        current: Draft {
            rev: DraftRev(1),
            text: "hello".into(),
        },
    });
    assert_eq!(app.act(set("other", 0)), conflict);
    let stale = Action::Send {
        session,
        text: "hello".into(),
        mode: SendMode::Queue,
        consumes_draft_rev: Some(DraftRev(0)),
    };
    assert_eq!(app.act(stale), conflict);
    assert!(app.live(handle).unwrap().queued.is_empty());

    // Nothing to mark seen or answer in a session with no turns.
    let turn = chasm_model::TurnId {
        run: RunSeq(1),
        n: 1,
    };
    assert_eq!(
        app.act(Action::MarkSeen { session, turn }),
        rejected(Rejection::NotFound {})
    );
    let request = RequestId {
        run: RunSeq(1),
        provider: "perm-1".into(),
    };
    assert_eq!(
        app.act(Action::Approve { session, request }),
        rejected(Rejection::NotFound {})
    );
    assert_eq!(
        app.act(Action::Interrupt { session, turn }),
        rejected(Rejection::NotCurrentTurn {})
    );

    // Receipts survive a restart.
    drop(app);
    let mut live = live;
    live.kill9();
    live.start();
    let mut app = App::new(&live);
    assert_eq!(app.act_as(id, set("hello", 0)), done(Some(1)));
    let unknown = SessionId("01JF0000000000000000000000".parse().unwrap());
    assert_eq!(
        app.act(set_draft(unknown)),
        rejected(Rejection::NotFound {})
    );
}

fn set_draft(session: SessionId) -> Action {
    Action::SetDraft {
        session,
        text: "x".into(),
        base_rev: DraftRev(0),
    }
}

/// The approval-pending scenario, approved with chasmd killed while the
/// approval is decided and written: whatever point it died at, the answer
/// reaches the run once.
#[test]
fn an_approval_is_written_once_across_a_crash() {
    let script = fs::read_to_string(scenario::dir("approval-pending").join("script-0")).unwrap();
    for delay_ms in [0, 2, 5, 20] {
        let mut live = Live::new(&[&script]);
        let (session_id, run) = live.new_session();
        let session: SessionId = session_id.parse().unwrap();
        live.sent(&session_id, INIT);
        let mut app = App::new(&live);
        assert_eq!(
            app.act(send(session, "list the files", SendMode::Queue)),
            done(None)
        );
        wait_until("the approval request", || {
            !live.live_state(&session_id).open_requests.is_empty()
        });
        let request = live.live_state(&session_id).open_requests[0].id.clone();
        assert_eq!(request.provider, "perm-1");

        let id = chasm_client::new_action_id();
        app.client.act_with_id(
            id,
            Action::Approve {
                session,
                request: request.clone(),
            },
        );
        std::thread::sleep(Duration::from_millis(delay_ms));
        live.kill9();
        drop(app);
        live.start();

        let mut app = App::new(&live);
        let approve = Action::Approve { session, request };
        // Decided before the kill or after, the action is done once.
        assert_eq!(app.act_as(id, approve.clone()), done(None));
        assert_eq!(app.act_as(id, approve), done(None), "a retry");
        wait_until("the turn to end", || {
            let state = live.live_state(&session_id);
            state.last_turn.is_some() && state.turn == TurnState::Idle {}
        });
        let answers: Vec<_> = accepted(&live, &session_id, &run)
            .into_iter()
            .filter(|(_, payload)| payload.windows(6).any(|w| w == b"perm-1"))
            .collect();
        assert_eq!(answers.len(), 1, "delay {delay_ms}ms: {answers:?}");
    }
}

fn user_line(uuid: &str, text: &str) -> String {
    format!(
        r#"{{"type":"user","session_id":"","parent_tool_use_id":null,"uuid":"{uuid}","message":{{"role":"user","content":"{text}"}}}}"#
    )
}

fn replay(uuid: &str, text: &str) -> String {
    format!(
        r#"{{"type":"user","message":{{"role":"user","content":"{text}"}},"session_id":"{SID}","parent_tool_use_id":null,"uuid":"{uuid}","isReplay":true}}"#
    )
}

fn assistant(id: &str, text: &str) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"model":"m","id":"{id}","type":"message","role":"assistant","content":[{{"type":"text","text":"{text}"}}]}},"parent_tool_use_id":null,"session_id":"{SID}","uuid":"{id}-u"}}"#
    )
}

fn result() -> String {
    format!(
        r#"{{"type":"result","subtype":"success","is_error":false,"result":"ok","stop_reason":"end_turn","num_turns":1,"session_id":"{SID}"}}"#
    )
}

fn system_init() -> String {
    format!(
        r#"{{"type":"system","subtype":"init","cwd":"/tmp","session_id":"{SID}","tools":[],"model":"m","permissionMode":"default","uuid":"init-u"}}"#
    )
}

/// A turn that waits for a steer before it ends, then one turn per queued
/// prompt. A prompt written at the wrong time fails the script.
fn steer_script(init: bool) -> String {
    let mut s = String::new();
    if init {
        s += &format!(
            ">>> {INIT}\n{}\n",
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{}}}"#
        );
    }
    let u = |n: u32| format!("00000000-0000-4000-8000-{n:012}");
    s += &format!(">>> {}\n", user_line(&u(1), "first"));
    s += &format!("{}\n{}\n", system_init(), replay(&u(1), "first"));
    s += &format!("{}\n", assistant("msg_1", "working"));
    s += &format!(">>> {}\n", user_line(&u(2), "steer"));
    s += &format!(
        "{}\n{}\n{}\n",
        replay(&u(2), "steer"),
        assistant("msg_2", "steered"),
        result()
    );
    for (n, text) in [(3, "queued one"), (4, "queued two")] {
        s += &format!(">>> {}\n", user_line(&u(n), text));
        s += &format!("{}\n", replay(&u(n), text));
        s += &format!("{}\n{}\n", assistant(&format!("msg_{n}"), "done"), result());
    }
    s += "### eof\n";
    s
}

#[test]
fn queued_prompts_wait_for_the_turn_and_a_steer_lands_in_it() {
    let live = Live::new(&[&steer_script(true)]);
    let (session_id, run) = live.new_session();
    let session: SessionId = session_id.parse().unwrap();
    live.sent(&session_id, INIT);
    let mut app = App::new(&live);
    let handle = app.subscribe(Topic::Live { session });
    assert_eq!(app.act(send(session, "first", SendMode::Queue)), done(None));
    wait_until("the first turn", || {
        matches!(live.live_state(&session_id).turn, TurnState::Running { .. })
    });

    for text in ["queued one", "queued two"] {
        assert_eq!(app.act(send(session, text, SendMode::Queue)), done(None));
    }
    // Both wait, published before their acks.
    let queued: Vec<String> = app
        .live(handle)
        .unwrap()
        .queued
        .into_iter()
        .map(|q| q.text)
        .collect();
    assert_eq!(queued, ["queued one", "queued two"]);
    assert_eq!(app.act(send(session, "steer", SendMode::Steer)), done(None));

    wait_until("every prompt to run", || {
        let state = live.live_state(&session_id);
        state.turn == TurnState::Idle {} && state.last_turn.is_some_and(|t| t.n == 3)
    });
    assert_eq!(
        user_texts(&live.timeline(&session_id)),
        ["first", "steer", "queued one", "queued two"]
    );
    app.wait("the queue to empty", |app| {
        app.live(handle).is_some_and(|l| l.queued.is_empty())
    });
    // One write each, and each prompt's user message is its action's.
    let writes = accepted(&live, &session_id, &run);
    assert_eq!(writes.len(), 5, "{writes:?}");
    let db = live.env.db();
    let dispatched: i64 = db
        .query_row(
            "SELECT count(*) FROM prompts WHERE session_id = ?1 AND status = 'dispatched'",
            [&session_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(dispatched, 4);
    for row in outbox_rows(&live, &session_id) {
        assert_eq!(row.status, outbox::Status::Written);
    }

    // Seen marks move only forward, and the index row is seen once the
    // latest turn is.
    let index = app.subscribe(Topic::Index {});
    app.wait("the session unseen", |app| {
        app.summary(index, session)
            .is_some_and(|s| s.unseen && s.queued == 0)
    });
    let turn = |n| chasm_model::TurnId { run: RunSeq(1), n };
    assert_eq!(
        app.act(Action::MarkSeen {
            session,
            turn: turn(3)
        }),
        done(None)
    );
    assert!(!app.summary(index, session).unwrap().unseen);
    assert_eq!(
        app.act(Action::MarkSeen {
            session,
            turn: turn(1)
        }),
        done(None)
    );
    let seen: i64 = db
        .query_row(
            "SELECT turn FROM seen_marks WHERE session_id = ?1",
            [&session_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(seen, 3);
    assert_eq!(
        app.act(Action::MarkSeen {
            session,
            turn: turn(4)
        }),
        rejected(Rejection::NotFound {})
    );
}

fn outbox_rows(live: &Live, session: &str) -> Vec<outbox::Summary> {
    outbox::summaries(&live.env.db())
        .unwrap()
        .into_iter()
        .filter(|r| r.session_id == session)
        .collect()
}

/// `NewSession` allocates a session with no run; its first `Send` starts
/// run 1, and the prompt goes out once chasmd attaches to it.
#[test]
fn a_new_session_starts_its_run_on_its_first_send() {
    let live = Live::new(&[&steer_script(false)]);
    let mut app = App::new(&live);
    let session = new_session(&live, &mut app);
    let session_id = session.to_string();
    assert!(!live.dir(&session_id, "1").exists());
    assert_eq!(app.act(send(session, "first", SendMode::Queue)), done(None));
    assert_eq!(app.act(send(session, "steer", SendMode::Steer)), done(None));
    wait_until("the steered turn to end", || {
        let state = live.live_state(&session_id);
        state.turn == TurnState::Idle {} && state.last_turn.is_some_and(|t| t.n == 1)
    });
    assert_eq!(user_texts(&live.timeline(&session_id)), ["first", "steer"]);
}

/// The stored UI state reaches `Workspace` subscribers before the ack, and
/// survives a restart.
#[test]
fn ui_state_is_stored_and_published() {
    let mut live = Live::new(&[]);
    let mut app = App::new(&live);
    let workspace = app.subscribe(Topic::Workspace {});
    let ui_state = |app: &App| match app.store.get(workspace).map(|t| &t.view) {
        Some(View::Workspace(blob)) => Some(blob.clone()),
        _ => None,
    };
    app.wait("the snapshot", |app| ui_state(app).is_some());
    assert_eq!(ui_state(&app), Some(None));

    let set = |blob: &str| Action::SetUiState {
        ui_state: blob.into(),
    };
    assert_eq!(app.act(set("one")), done(None));
    assert_eq!(ui_state(&app), Some(Some("one".into())));
    assert_eq!(app.act(set("two")), done(None));
    assert_eq!(ui_state(&app), Some(Some("two".into())));

    drop(app);
    live.kill9();
    live.start();
    let mut app = App::new(&live);
    let workspace = app.subscribe(Topic::Workspace {});
    app.wait("the snapshot", |app| {
        matches!(app.store.get(workspace).map(|t| &t.view), Some(View::Workspace(Some(b))) if b == "two")
    });
}
