//! The sync protocol end to end: a real chasmd, shims and fake-claude runs,
//! followed by `chasm-client` stores.

use crate::support;

use std::collections::BTreeMap;
use std::fs;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use chasm_client::ctl::{Request as Ctl, Response};
use chasm_client::{
    Applied, ChannelConnector, Client, Config, Event, Events, Store, TopicHandle, View,
};
use chasm_core::channel::ChannelPaths;
use chasm_daemon::singleton::SOCKET;
use chasm_model::{Item, ItemBody, ItemStatus, RunState, ScopeId, SessionId, TurnState};
use chasm_protocol::{
    ActResult, Action, ClientKind, ClientMsg, FetchBody, FetchError, FetchId, FetchReq, ItemRev,
    Key, LiveSnapshot, Op, PROTOCOL, Refusal, Rejection, Row, ServerMsg, SessionStatus, Topic,
    wire,
};
use support::live::Live;
use support::{TIMEOUT, wait_until};

const INIT: &str =
    r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;
const SID: &str = "3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915";

fn user(n: usize) -> String {
    format!(
        r#"{{"type":"user","session_id":"","parent_tool_use_id":null,"uuid":"00000000-0000-4000-8000-{n:012}","message":{{"role":"user","content":"turn {n}"}}}}"#
    )
}

fn event(json: &str, uuid: &str) -> String {
    format!(
        r#"{{"type":"stream_event","event":{json},"parent_tool_use_id":null,"session_id":"{SID}","uuid":"{uuid}"}}"#
    )
}

/// A script of `turns` turns, each streaming `deltas` text deltas, then
/// making a tool call and answering after it.
fn script(turns: usize, deltas: usize, pause_every: usize) -> String {
    let mut s = format!(
        ">>> {INIT}\n{}\n",
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{}}}"#
    );
    for t in 0..turns {
        s += &format!(">>> {}\n", user(t));
        if t == 0 {
            s += &format!(
                r#"{{"type":"system","subtype":"init","cwd":"/tmp","session_id":"{SID}","tools":["Bash"],"model":"m","permissionMode":"default","uuid":"init-u"}}"#
            );
            s += "\n";
        }
        let msg = format!("msg_{t}");
        s += &event(
            &format!(
                r#"{{"type":"message_start","message":{{"model":"m","id":"{msg}","type":"message","role":"assistant","content":[]}}}}"#
            ),
            &format!("t{t}-start"),
        );
        s += "\n";
        s += &event(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            &format!("t{t}-cbs"),
        );
        s += "\n";
        let mut text = String::new();
        for d in 0..deltas {
            let piece = format!("w{d}é ");
            text += &piece;
            s += &event(
                &format!(
                    r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"{piece}"}}}}"#
                ),
                &format!("t{t}-d{d}"),
            );
            s += "\n";
            if pause_every > 0 && d % pause_every == pause_every - 1 {
                s += "### sleep 3\n";
            }
        }
        s += &event(
            r#"{"type":"content_block_stop","index":0}"#,
            &format!("t{t}-cbe"),
        );
        s += "\n";
        s += &format!(
            r#"{{"type":"assistant","message":{{"model":"m","id":"{msg}","type":"message","role":"assistant","content":[{{"type":"text","text":"{text}"}},{{"type":"tool_use","id":"toolu_{t}","name":"Bash","input":{{"command":"ls"}}}}]}},"parent_tool_use_id":null,"session_id":"{SID}","uuid":"t{t}-a"}}"#
        );
        s += "\n";
        s += &format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"toolu_{t}","content":"file-{t}","is_error":false}}]}},"parent_tool_use_id":null,"session_id":"{SID}","uuid":"t{t}-r"}}"#
        );
        s += "\n";
        s += &format!(
            r#"{{"type":"assistant","message":{{"model":"m","id":"{msg}b","type":"message","role":"assistant","content":[{{"type":"text","text":"done {t}"}}]}},"parent_tool_use_id":null,"session_id":"{SID}","uuid":"t{t}-b"}}"#
        );
        s += "\n";
        s += &format!(
            r#"{{"type":"result","subtype":"success","is_error":false,"result":"done {t}","stop_reason":"end_turn","num_turns":1,"session_id":"{SID}"}}"#
        );
        s += "\n";
    }
    s + "### eof\n"
}

fn config(paths: &ChannelPaths, kind: ClientKind) -> Config {
    Config {
        channel: paths.channel.to_string(),
        kind,
        build_id: chasm_build::BUILD_ID.to_owned(),
        build_seq: chasm_build::BUILD_SEQ,
    }
}

fn client(live: &Live, kind: ClientKind) -> (Client, Events) {
    Client::start(
        config(&live.env.paths, kind),
        ChannelConnector::new(live.env.paths.clone(), false),
    )
}

fn timeline(session: SessionId, tail: u32) -> Topic {
    Topic::Timeline {
        session,
        scope: ScopeId::Main {},
        tail,
    }
}

/// Small xorshift, seeded per run and printed, so a failure replays.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// Applies `event` to `store`, panicking on a desync.
fn apply(store: &mut Store, event: &Event, ctx: &str) -> Applied {
    store
        .apply(event.clone())
        .unwrap_or_else(|d| panic!("{ctx}: desync {d:?} on {event:?}"))
}

type Rows = BTreeMap<u64, (ItemRev, Item)>;

/// The timeline rows a store shows, once it shows every one.
fn rows(store: &Store, handle: TopicHandle) -> Option<Rows> {
    let state = store.get(handle)?;
    let View::Timeline(view) = &state.view else {
        return None;
    };
    if view.older.is_some() {
        return None;
    }
    Some(
        view.rows
            .iter()
            .map(|(pos, row)| (pos.0, (row.rev, row.item.clone())))
            .collect(),
    )
}

fn live_view(store: &Store, handle: TopicHandle) -> Option<LiveSnapshot> {
    match &store.get(handle)?.view {
        View::Live(live) => live.as_deref().cloned(),
        _ => None,
    }
}

/// What a new client's fresh subscriptions show: the whole main timeline,
/// loading every older page, and the live state.
fn fresh(live: &Live, session: SessionId) -> (Rows, LiveSnapshot) {
    let (client, events) = client(live, ClientKind::Ctl);
    let topic = timeline(session, 2);
    let handle = client.subscribe(topic.clone());
    let live_topic = Topic::Live { session };
    let live_handle = client.subscribe(live_topic.clone());
    let mut store = Store::new();
    store.track(handle, topic);
    store.track(live_handle, live_topic);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("fresh snapshot");
        apply(&mut store, &event, "fresh");
        if let (Some(rows), Some(live)) = (rows(&store, handle), live_view(&store, live_handle)) {
            return (rows, live);
        }
        if let Some((sub, cursor)) = store.begin_load_older(handle) {
            client.load_older(handle, sub, cursor, None);
        }
    }
}

fn sid_of(s: &str) -> SessionId {
    s.parse().unwrap()
}

/// The main-scope items `chasm ctl timeline` lists.
fn ctl_timeline(live: &Live, session: &str) -> BTreeMap<u64, Item> {
    live.timeline(session)
        .into_iter()
        .filter(|(_, item)| item.scope == ScopeId::Main {})
        .collect()
}

/// An app connection, once welcomed, and its events up to the welcome.
fn connect_app(live: &Live, deadline: Instant) -> (Client, Events, Vec<Event>) {
    loop {
        assert!(Instant::now() < deadline, "no app connection");
        let (client, events) = client(live, ClientKind::App);
        let mut seen = Vec::new();
        while let Ok(event) = events.recv_timeout(TIMEOUT) {
            match event {
                Event::Welcome { .. } => {
                    seen.push(event);
                    return (client, events, seen);
                }
                Event::State(chasm_client::ConnState::Incompatible(_)) => break,
                event => seen.push(event),
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A store following a session's timeline and live state while the session
/// runs, resubscribing, loading older pages, reconnecting and being reset
/// at random, ends where a fresh subscription and `chasm ctl timeline` do.
/// A second live subscription stays open throughout.
#[test]
fn a_store_under_random_resubscribes_matches_a_fresh_snapshot() {
    const TURNS: usize = 10;
    let seed = std::env::var("SYNC_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64
                | 1
        });
    eprintln!("SYNC_SEED={seed}");
    let mut rng = Rng(seed);
    // Small pages, so the store pages often, and a small subscription
    // bound, so slow-consumer resets happen.
    let live = Live::with_vars(
        &[&script(TURNS, 60, 4)],
        &[("CHASM_PAGE_ROWS", "3"), ("CHASM_SUB_BYTES", "700")],
    );
    let (session, _) = live.new_session();
    let sid = sid_of(&session);
    let ctx = format!("seed {seed}");
    let deadline = Instant::now() + Duration::from_secs(90);

    let (mut client, mut events, _) = connect_app(&live, deadline);
    let mut store = Store::new();
    let live_topic = Topic::Live { session: sid };
    let mount = |client: &Client, store: &mut Store, tail: u32| {
        let topic = timeline(sid, tail);
        let handle = client.subscribe(topic.clone());
        store.track(handle, topic);
        let live_handle = client.subscribe(live_topic.clone());
        store.track(live_handle, live_topic.clone());
        (handle, live_handle)
    };
    let (mut handle, mut live_handle) = mount(&client, &mut store, 1 + rng.below(4) as u32);
    let mut steady = client.subscribe(live_topic.clone());
    store.track(steady, live_topic.clone());
    live.sent(&session, INIT);
    let mut turn = 0;
    let mut seen_turns = 0;
    let mut actions = 0;
    let mut resets = 0;
    let mut on = |store: &mut Store, event: &Event| {
        if matches!(
            event,
            Event::Topic {
                msg: ServerMsg::Reset { .. },
                ..
            }
        ) {
            resets += 1;
        }
        apply(store, event, &ctx);
    };
    loop {
        assert!(Instant::now() < deadline, "{ctx}: timed out");
        if let Ok(event) = events.recv_timeout(Duration::from_millis(2)) {
            on(&mut store, &event);
        }
        // Each turn starts once the one before has ended.
        let done_turns = live_view(&store, steady).map_or(seen_turns, |l| {
            l.state
                .last_turn
                .filter(|_| matches!(l.state.turn, chasm_model::TurnState::Idle {}))
                .map_or(0, |t| t.n as usize)
        });
        seen_turns = seen_turns.max(done_turns);
        if turn < TURNS && seen_turns == turn {
            live.sent(&session, &user(turn));
            turn += 1;
        }
        match rng.below(12) {
            0 => {
                if let Some(sub) = store.get(handle).and_then(|s| s.sub()) {
                    client.resync(handle, sub);
                    actions += 1;
                }
            }
            1 | 2 => {
                if let Some((sub, cursor)) = store.begin_load_older(handle) {
                    client.load_older(handle, sub, cursor, None);
                    actions += 1;
                }
            }
            3 => {
                client.unsubscribe(handle);
                client.unsubscribe(live_handle);
                store.untrack(handle);
                store.untrack(live_handle);
                (handle, live_handle) = mount(&client, &mut store, 1 + rng.below(4) as u32);
                actions += 1;
            }
            4 if rng.below(4) == 0 => {
                // A new connection: the app's lock goes with the old one.
                drop(client);
                drop(events);
                store = Store::new();
                let seen;
                (client, events, seen) = connect_app(&live, deadline);
                for event in &seen {
                    on(&mut store, event);
                }
                (handle, live_handle) = mount(&client, &mut store, 1 + rng.below(4) as u32);
                steady = client.subscribe(live_topic.clone());
                store.track(steady, live_topic.clone());
                actions += 1;
            }
            _ => {}
        }
        if turn == TURNS && seen_turns == TURNS {
            break;
        }
    }
    // Drain and page to the start, until the store shows what a fresh
    // subscription does.
    let want = ctl_timeline(&live, &session);
    assert!(want.values().all(|i| i.status != ItemStatus::Streaming));
    let mut last = None;
    loop {
        assert!(
            Instant::now() < deadline,
            "{ctx}: the store never matched a fresh snapshot: {last:#?}"
        );
        while let Ok(event) = events.recv_timeout(Duration::from_millis(50)) {
            on(&mut store, &event);
        }
        if let Some((sub, cursor)) = store.begin_load_older(handle) {
            client.load_older(handle, sub, cursor, None);
            continue;
        }
        let got = (
            rows(&store, handle),
            live_view(&store, live_handle),
            live_view(&store, steady),
        );
        let (rows, fresh_live) = fresh(&live, sid);
        let items: BTreeMap<u64, Item> = rows.iter().map(|(p, (_, i))| (*p, i.clone())).collect();
        assert_eq!(items, want, "{ctx}: a fresh subscription differs from ctl");
        let fresh = (Some(rows), Some(fresh_live.clone()), Some(fresh_live));
        if got == fresh {
            break;
        }
        last = Some((got, fresh));
    }
    eprintln!("{actions} random actions, {resets} resets");
    assert!(actions >= 20, "{ctx}: only {actions} random actions");
    assert!(resets > 0, "{ctx}: no resets");
}

/// Thousands of streamed text deltas reach the timeline but never touch the
/// index: its session row changes only when the turn starts and ends.
#[test]
fn text_floods_do_not_touch_the_index() {
    const DELTAS: usize = 2000;
    let live = Live::new(&[&script(1, DELTAS, 20)]);
    let flood: String = (0..DELTAS).map(|d| format!("w{d}é ")).collect();
    let (session, _) = live.new_session();
    let sid = sid_of(&session);
    let (client, events) = client(&live, ClientKind::Ctl);
    let index = client.subscribe(Topic::Index {});
    let tl = client.subscribe(timeline(sid, 5));
    let mut store = Store::new();
    store.track(index, Topic::Index {});
    store.track(tl, timeline(sid, 5));
    live.sent(&session, INIT);
    live.sent(&session, &user(0));
    let mut index_ops = 0;
    let mut appends = 0;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < deadline, "timed out");
        let Ok(event) = events.recv_timeout(Duration::from_millis(100)) else {
            continue;
        };
        apply(&mut store, &event, "flood");
        if let Event::Topic {
            handle,
            msg: ServerMsg::Delta { ops, .. },
        } = &event
        {
            if *handle == index {
                index_ops += ops
                    .iter()
                    .filter(|op| matches!(op, Op::Upsert(r) if matches!(**r, Row::Session(_))))
                    .count();
            } else {
                appends += ops
                    .iter()
                    .filter(|op| matches!(op, Op::Append { .. }))
                    .count();
            }
        }
        let View::Index(rows) = &store.get(index).unwrap().view else {
            continue;
        };
        let idle = matches!(
            rows.get(&Key::Session { id: sid }),
            Some(Row::Session(s)) if s.status == SessionStatus::Idle {}
                && s.effective_attention.is_some()
        );
        // How many appends carry the text depends on how far this client
        // falls behind: its queue merges them, and the completed item
        // replaces those not yet sent.
        let View::Timeline(view) = &store.get(tl).unwrap().view else {
            continue;
        };
        let streamed = view.rows.values().any(
            |r| matches!(&r.item.body, ItemBody::AssistantText { text, .. } if *text == flood),
        );
        if idle && streamed {
            break;
        }
    }
    eprintln!("{appends} appends, {index_ops} session upserts");
    assert!(
        index_ops <= 6,
        "the index changed {index_ops} times for one turn"
    );
}

/// A raw protocol connection.
struct Raw {
    write: UnixStream,
    read: BufReader<UnixStream>,
}

impl Raw {
    fn connect(paths: &ChannelPaths) -> Self {
        let stream = UnixStream::connect(paths.socket_path(SOCKET).unwrap()).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        Self {
            write: stream.try_clone().unwrap(),
            read: BufReader::new(stream),
        }
    }

    fn hello(paths: &ChannelPaths, client: ClientKind, protocol: u16, build_seq: u64) -> Self {
        let mut raw = Self::connect(paths);
        raw.send(&ClientMsg::Hello {
            protocol_min: protocol,
            protocol_max: protocol,
            channel: paths.channel.to_string(),
            client,
            build_id: "test".into(),
            build_seq,
        });
        raw
    }

    fn send(&mut self, msg: &ClientMsg) {
        wire::write(&mut self.write, msg).unwrap();
    }

    /// Sends `msg` if chasmd hasn't closed the connection yet.
    fn try_send(&mut self, msg: &ClientMsg) {
        let _ = wire::write(&mut self.write, msg);
    }

    fn recv(&mut self) -> Option<ServerMsg> {
        wire::read(&mut self.read).unwrap()
    }

    /// Whether chasmd closed the connection after what it already sent. A
    /// `try_send` that reached chasmd's socket before it closed leaves
    /// unread data there, so Linux resets the connection instead of ending
    /// it.
    fn closed(&mut self) -> bool {
        match wire::read::<ServerMsg>(&mut self.read) {
            Ok(None) => true,
            Err(wire::Error::Io(e)) if e.kind() == std::io::ErrorKind::ConnectionReset => true,
            Ok(Some(msg)) => panic!("expected the connection closed, got {msg:?}"),
            Err(e) => panic!("expected the connection closed: {e:?}"),
        }
    }
}

#[test]
fn browser_requests_go_only_to_the_app_for_the_target_session() {
    let live = Live::new(&[&script(1, 1, 0)]);
    let (session, _) = live.new_session();
    let mut open = chasm_protocol::OpenBrowser {
        session: sid_of(&session),
        split: Some(chasm_protocol::layout::Direction::Down),
        url: Some(
            "http://localhost:5173/a?private=1"
                .to_owned()
                .try_into()
                .unwrap(),
        ),
        call: None,
    };
    let request = Ctl::OpenBrowser(open.clone());
    let asked = Instant::now();
    let Response::Error(told) = live.ctl(request.clone()) else {
        panic!("no app can take it")
    };
    assert!(told.contains("no Chasm app is connected"), "{told}");
    assert!(asked.elapsed() < Duration::from_secs(2), "at once");
    let connect = |kind| {
        let mut conn = Raw::hello(&live.env.paths, kind, PROTOCOL, chasm_build::BUILD_SEQ);
        assert!(matches!(conn.recv(), Some(ServerMsg::Welcome { .. })));
        conn
    };
    let mut app = connect(ClientKind::App);
    let mut caller = connect(ClientKind::Ctl);
    // What the app answers, if it does, and what the caller is told.
    let not_here = "no browser here".to_owned();
    for (n, answer, told) in [
        (1, Some(Ok(Default::default())), Response::BrowserRequested),
        (2, Some(Err(not_here.clone())), Response::Error(not_here)),
        (3, None, Response::BrowserUnconfirmed),
    ] {
        caller.send(&ClientMsg::Ctl {
            req: FetchId(n),
            request: Box::new(request.clone()),
        });
        let Some(ServerMsg::OpenBrowser(sent)) = app.recv() else {
            panic!("expected the request")
        };
        open.call = sent.call;
        assert_eq!(sent, open);
        if let Some(result) = answer {
            let call = sent.call.unwrap();
            app.send(&ClientMsg::BrowserReply { call, result });
        }
        // A broadcast would put the private URL ahead of the reply.
        let Some(ServerMsg::CtlResult { req, response }) = caller.recv() else {
            panic!("expected only a receipt")
        };
        assert_eq!((req, *response), (FetchId(n), told));
    }
}

/// A browser call reaches the app alone and its answer reaches the caller
/// alone; one whose app goes away fails at once.
#[test]
fn browser_calls_are_answered_by_the_app() {
    let live = Live::new(&[&script(1, 1, 0)]);
    let (session, _) = live.new_session();
    let call = chasm_protocol::BrowserCall {
        session: sid_of(&session),
        command: chasm_protocol::BrowserCommand::Eval {
            expression: "document.title".into(),
        },
    };
    let request = Ctl::Browser(call.clone());
    assert!(matches!(live.ctl(request.clone()), Response::Error(_)));
    let connect = |kind| {
        let mut conn = Raw::hello(&live.env.paths, kind, PROTOCOL, chasm_build::BUILD_SEQ);
        assert!(matches!(conn.recv(), Some(ServerMsg::Welcome { .. })));
        conn
    };
    let mut app = connect(ClientKind::App);
    let mut caller = connect(ClientKind::Ctl);
    let ask = |caller: &mut Raw, req| {
        caller.send(&ClientMsg::Ctl {
            req: FetchId(req),
            request: Box::new(request.clone()),
        })
    };
    ask(&mut caller, 1);
    let Some(ServerMsg::BrowserCall { call: id, request }) = app.recv() else {
        panic!("expected the call")
    };
    assert_eq!(request, call);
    // An answer to a call chasmd never made is ignored.
    app.send(&ClientMsg::BrowserReply {
        call: id + 100,
        result: Err("stray".into()),
    });
    let reply = chasm_protocol::BrowserReply {
        text: "\"Settings\"".into(),
        log: "[log] read".into(),
        picture: None,
    };
    app.send(&ClientMsg::BrowserReply {
        call: id,
        result: Ok(reply.clone()),
    });
    let Some(ServerMsg::CtlResult { req, response }) = caller.recv() else {
        panic!("expected the answer")
    };
    assert_eq!((req, *response), (FetchId(1), Response::Browser(reply)));

    ask(&mut caller, 2);
    assert!(matches!(app.recv(), Some(ServerMsg::BrowserCall { .. })));
    drop(app);
    let Some(ServerMsg::CtlResult { req, response }) = caller.recv() else {
        panic!("expected the failure")
    };
    assert_eq!(req, FetchId(2));
    let Response::Error(told) = *response else {
        panic!("{response:?}")
    };
    assert!(
        told.contains("the connection to the Chasm app broke"),
        "{told}"
    );
}

/// Calls that wait for something on a page leave room for the others, and
/// the app hears when nobody waits for one any more.
#[test]
fn browser_waits_hold_up_nothing_and_end_with_their_caller() {
    let live = Live::new(&[&script(1, 1, 0)]);
    let (session, _) = live.new_session();
    let connect = |kind| {
        let mut conn = Raw::hello(&live.env.paths, kind, PROTOCOL, chasm_build::BUILD_SEQ);
        assert!(matches!(conn.recv(), Some(ServerMsg::Welcome { .. })));
        conn
    };
    let mut app = connect(ClientKind::App);
    let ask = |caller: &mut Raw, req, command| {
        let session = sid_of(&session);
        caller.send(&ClientMsg::Ctl {
            req: FetchId(req),
            request: Box::new(Ctl::Browser(chasm_protocol::BrowserCall {
                session,
                command,
            })),
        })
    };
    let asked = |app: &mut Raw| match app.recv() {
        Some(ServerMsg::BrowserCall { call, .. }) => call,
        other => panic!("expected a call, got {other:?}"),
    };
    let mut waiting = connect(ClientKind::Ctl);
    // More than chasmd takes of any other browser call at once.
    let waits: Vec<u64> = (0..12)
        .map(|req| {
            let what = chasm_protocol::PageSight::Text {
                text: "Saved".into(),
            };
            let command = chasm_protocol::BrowserCommand::Wait {
                what,
                gone: false,
                limit_ms: chasm_protocol::BrowserCommand::MAX_WAIT_MS,
            };
            ask(&mut waiting, req, command);
            asked(&mut app)
        })
        .collect();

    let mut caller = connect(ClientKind::Ctl);
    ask(&mut caller, 1, chasm_protocol::BrowserCommand::Snapshot {});
    let call = asked(&mut app);
    let reply = chasm_protocol::BrowserReply {
        text: "heading".into(),
        log: String::new(),
        picture: None,
    };
    app.send(&ClientMsg::BrowserReply {
        call,
        result: Ok(reply.clone()),
    });
    let Some(ServerMsg::CtlResult { response, .. }) = caller.recv() else {
        panic!("expected the answer")
    };
    assert_eq!(*response, Response::Browser(reply));

    drop(waiting);
    let mut ended: Vec<u64> = (waits.iter())
        .map(|_| match app.recv() {
            Some(ServerMsg::BrowserCallEnded { call }) => call,
            other => panic!("expected an end, got {other:?}"),
        })
        .collect();
    ended.sort();
    assert_eq!(ended, waits);
}

/// chasmd refuses to stop for an older build, welcomes an older client, and
/// refuses a protocol it doesn't speak; an app is refused while another
/// holds the UI lock; unknown and terminal actions are unsupported.
#[test]
fn skew_ui_lock_and_actions() {
    let live = Live::new(&[]);
    let paths = &live.env.paths;
    let ours = chasm_build::BUILD_SEQ;

    // An older ctl is welcomed; its upgrade request is refused, judged by
    // the build its hello named.
    let mut old = Raw::hello(paths, ClientKind::Ctl, PROTOCOL, 0);
    assert!(matches!(old.recv(), Some(ServerMsg::Welcome { build_seq, .. }) if build_seq == ours));
    old.send(&ClientMsg::ShutdownForUpgrade {
        build_seq: ours + 1,
    });
    assert_eq!(
        old.recv(),
        Some(ServerMsg::Refused {
            reason: Refusal::OlderBuild { build_seq: ours }
        })
    );
    assert_eq!(old.recv(), None, "closed after the refusal");

    // Another protocol is refused, and so is its older build's upgrade.
    let mut other = Raw::hello(paths, ClientKind::App, PROTOCOL + 1, 0);
    assert!(matches!(
        other.recv(),
        Some(ServerMsg::Refused {
            reason: Refusal::Protocol {
                min: PROTOCOL,
                max: PROTOCOL,
                ..
            }
        })
    ));
    other.send(&ClientMsg::ShutdownForUpgrade { build_seq: 0 });
    assert!(matches!(
        other.recv(),
        Some(ServerMsg::Refused {
            reason: Refusal::OlderBuild { .. }
        })
    ));
    assert_eq!(other.recv(), None);

    // A client of protocol 1, which can't decode terminal rows, is refused
    // before it can subscribe the index.
    let mut v1 = Raw::hello(paths, ClientKind::App, 1, ours);
    assert!(matches!(
        v1.recv(),
        Some(ServerMsg::Refused {
            reason: Refusal::Protocol {
                min: PROTOCOL,
                max: PROTOCOL,
                ..
            }
        })
    ));
    v1.try_send(&ClientMsg::Subscribe {
        sub: chasm_protocol::SubId(1),
        topic: chasm_protocol::Topic::Index {},
    });
    assert!(v1.closed(), "closed without a snapshot");

    // Another channel's client can't stop this chasmd.
    let mut stranger = Raw::connect(paths);
    stranger.send(&ClientMsg::Hello {
        protocol_min: PROTOCOL,
        protocol_max: PROTOCOL,
        channel: "elsewhere".into(),
        client: ClientKind::App,
        build_id: "test".into(),
        build_seq: u64::MAX,
    });
    assert!(matches!(
        stranger.recv(),
        Some(ServerMsg::Refused {
            reason: Refusal::WrongChannel { .. }
        })
    ));
    stranger.try_send(&ClientMsg::ShutdownForUpgrade {
        build_seq: u64::MAX,
    });
    assert!(stranger.closed());

    // One app per channel, and a second can't stop chasmd under the first.
    let mut app = Raw::hello(paths, ClientKind::App, PROTOCOL, ours);
    assert!(matches!(app.recv(), Some(ServerMsg::Welcome { .. })));
    let mut second = Raw::hello(paths, ClientKind::App, PROTOCOL, u64::MAX);
    assert_eq!(
        second.recv(),
        Some(ServerMsg::Refused {
            reason: Refusal::UiLocked {}
        })
    );
    second.try_send(&ClientMsg::ShutdownForUpgrade {
        build_seq: u64::MAX,
    });
    assert!(second.closed());
    assert!(live.env.status().is_some(), "chasmd still serves");

    // An action on an unknown target is rejected, and one chasmd can't
    // decode is unsupported.
    let action_id = chasm_client::new_action_id();
    app.send(&ClientMsg::Act {
        action_id,
        action: Action::CreateWorktree {
            start: None,
            project: chasm_protocol::ProjectId("p".into()),
            name: "w".into(),
            base: None,
            pr: None,
            prompt: None,
            attachments: Vec::new(),
            agent: false,
            harness: chasm_model::Harness::Claude,
            from: None,
            model: None,
            effort: None,
            issue: None,
            issue_title: None,
            mode: None,
            last_picked: false,
        },
    });
    assert_eq!(
        app.recv(),
        Some(ServerMsg::Ack {
            action_id,
            result: ActResult::Rejected {
                reason: Rejection::NotFound {}
            }
        })
    );
    let future = format!(r#"{{"Act":{{"action_id":"{action_id}","action":{{"Teleport":{{}}}}}}}}"#);
    let mut frame = Vec::new();
    chasm_shim_protocol::framing::write_frame(&mut frame, future.as_bytes()).unwrap();
    std::io::Write::write_all(&mut app.write, &frame).unwrap();
    assert!(matches!(
        app.recv(),
        Some(ServerMsg::Ack {
            result: ActResult::Rejected {
                reason: Rejection::Unsupported {}
            },
            ..
        })
    ));
    // So is a fetch chasmd can't decode, which leaves the connection open.
    let future = r#"{"Fetch":{"req":77,"what":{"Teleport":{}}}}"#;
    let mut frame = Vec::new();
    chasm_shim_protocol::framing::write_frame(&mut frame, future.as_bytes()).unwrap();
    std::io::Write::write_all(&mut app.write, &frame).unwrap();
    assert!(matches!(
        app.recv(),
        Some(ServerMsg::FetchResult {
            body: Err(chasm_protocol::FetchError::Internal { .. }),
            ..
        })
    ));

    // Terminal actions on an unknown project or terminal are rejected.
    let worktree = chasm_protocol::WorktreeRef {
        project: chasm_protocol::ProjectId("p".into()),
        path: "/w".into(),
    };
    for action in [
        Action::CreateShell {
            worktree: worktree.clone(),
        },
        Action::EnsurePopup { worktree },
        Action::CloseTerminal {
            terminal: chasm_protocol::TerminalId(ulid::Ulid(1)),
        },
    ] {
        let action_id = chasm_client::new_action_id();
        app.send(&ClientMsg::Act { action_id, action });
        assert_eq!(
            app.recv(),
            Some(ServerMsg::Ack {
                action_id,
                result: ActResult::Rejected {
                    reason: Rejection::NotFound {}
                }
            })
        );
    }
    // A command terminal for an unknown worktree is rejected too.
    let action_id = chasm_client::new_action_id();
    let layout = Action::Layout(chasm_protocol::layout::LayoutAction::Place {
        target: chasm_protocol::layout::LayoutTarget {
            worktree: chasm_protocol::WorktreeRef {
                project: chasm_protocol::ProjectId("p".into()),
                path: "/w".into(),
            },
            base_rev: None,
        },
        resource: chasm_protocol::layout::PlaceResource::Command {
            command: "true".into(),
            cwd: None,
            remain_on_exit: false,
            env: Vec::new(),
        },
        at: chasm_protocol::layout::Placement::NewTab {
            name: None,
            activate: false,
        },
    });
    app.send(&ClientMsg::Act {
        action_id,
        action: layout,
    });
    assert_eq!(
        app.recv(),
        Some(ServerMsg::Ack {
            action_id,
            result: ActResult::Rejected {
                reason: Rejection::NotFound {}
            }
        })
    );

    // The lock goes with the connection, and an app reconnecting while it
    // is still held is welcomed once it goes.
    drop(app);
    let lock = std::fs::File::open(paths.data_dir.join(chasm_daemon::publish::UI_LOCK)).unwrap();
    wait_until("the UI lock to be free", || lock.try_lock().is_ok());
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(lock);
    });
    let mut again = Raw::hello(paths, ClientKind::App, PROTOCOL, ours);
    assert!(matches!(again.recv(), Some(ServerMsg::Welcome { .. })));
    release.join().unwrap();
    drop(again);

    // An upgrade from this build or a newer one stops chasmd.
    let mut newer = Raw::hello(paths, ClientKind::Ctl, PROTOCOL, ours + 1);
    assert!(matches!(newer.recv(), Some(ServerMsg::Welcome { .. })));
    newer.send(&ClientMsg::ShutdownForUpgrade {
        build_seq: ours + 1,
    });
    wait_until("chasmd to stop", || live.env.status().is_none());
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// The index shows sessions as they start and exit, a project added by
/// `chasm ctl project add` with its worktrees, and which sessions are in it.
#[test]
fn the_index_follows_sessions_and_projects() {
    let live = Live::new(&[&format!(
        ">>> {INIT}\n{}\n### exit 0\n",
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{}}}"#
    )]);
    let (client, events) = client(&live, ClientKind::Ctl);
    let index = client.subscribe(Topic::Index {});
    let mut store = Store::new();
    store.track(index, Topic::Index {});
    let wait = |store: &mut Store, what: &str, cond: &dyn Fn(&BTreeMap<String, Row>) -> bool| {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let View::Index(rows) = &store.get(index).unwrap().view {
                let rows = rows
                    .iter()
                    .map(|(k, r)| (format!("{k:?}"), r.clone()))
                    .collect();
                if cond(&rows) {
                    return rows;
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let event = events
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
            apply(store, &event, what);
        }
    };
    wait(&mut store, "the daemon row", &|rows| {
        rows.values().any(
            |r| matches!(r, Row::Daemon(d) if d.phase == chasm_protocol::DaemonPhase::Ready {}),
        )
    });

    let repo = live.env.home.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    );
    git(
        &repo,
        &["worktree", "add", "-q", "../repo-wt", "-b", "feature"],
    );
    let Response::ProjectAdded {
        project_id,
        worktrees,
        ..
    } = live.ctl(Ctl::ProjectAdd {
        path: repo.clone(),
        name: None,
    })
    else {
        panic!("not added");
    };
    assert_eq!(worktrees.len(), 2, "{worktrees:?}");
    let rows = wait(&mut store, "the project and its worktrees", &|rows| {
        rows.values()
            .filter(|r| matches!(r, Row::Worktree(_)))
            .count()
            == 2
    });
    assert!(
        rows.values()
            .any(|r| matches!(r, Row::Project(p) if p.id.0 == project_id))
    );

    // Diff stats follow the worktrees, and change on refresh after an edit.
    let clean = Some(chasm_protocol::DiffStat::default());
    wait(&mut store, "clean diff stats", &|rows| {
        rows.values()
            .filter(|r| matches!(r, Row::Worktree(w) if w.diff == clean))
            .count()
            == 2
    });
    let linked = live.env.home.path().join("repo-wt");
    fs::write(linked.join("new.txt"), "one\ntwo\n").unwrap();
    git(&linked, &["add", "new.txt"]);
    assert_eq!(live.ctl(Ctl::ProjectRefresh), Response::Done);
    let edited = Some(chasm_protocol::DiffStat {
        files: 1,
        added: 2,
        deleted: 0,
    });
    wait(&mut store, "the edited worktree's diff stat", &|rows| {
        rows.values()
            .any(|r| matches!(r, Row::Worktree(w) if !w.main && w.diff == edited))
    });

    // The main checkout's stat follows its files with no refresh.
    fs::write(repo.join("live.txt"), "a\nb\nc\n").unwrap();
    let live_edit = Some(chasm_protocol::DiffStat {
        files: 1,
        added: 3,
        deleted: 0,
    });
    wait(
        &mut store,
        "the main checkout's uncommitted stat",
        &|rows| {
            rows.values().any(|r| {
                matches!(r, Row::Worktree(w) if w.main
                && w.uncommitted == live_edit && w.diff == live_edit)
            })
        },
    );
    fs::write(repo.join("live.txt"), "a\n").unwrap();
    let live_edit = Some(chasm_protocol::DiffStat {
        files: 1,
        added: 1,
        deleted: 0,
    });
    wait(
        &mut store,
        "the main checkout's stat after another edit",
        &|rows| {
            rows.values()
                .any(|r| matches!(r, Row::Worktree(w) if w.main && w.uncommitted == live_edit))
        },
    );
    fs::remove_file(repo.join("live.txt")).unwrap();

    // A session in the linked worktree belongs to the project.
    let cwd = live.env.home.path().join("repo-wt").canonicalize().unwrap();
    let Response::SessionStarted { session_id, .. } = live.ctl(Ctl::SessionNew {
        cwd,
        harness: chasm_model::Harness::Claude,
        ask_approvals: false,
    }) else {
        panic!("not started");
    };
    let sid = sid_of(&session_id);
    wait(&mut store, "the session in the project", &|rows| {
        rows.values().any(|r| {
            matches!(r, Row::Session(s) if s.id == sid
                && s.project.as_ref().is_some_and(|p| p.0 == project_id))
        })
    });
    live.sent(&session_id, INIT);
    wait(&mut store, "the session to end", &|rows| {
        rows.values().any(
            |r| matches!(r, Row::Session(s) if s.id == sid && matches!(s.status, SessionStatus::Ended { .. })),
        )
    });

    // Worktrees removed and added outside chasm follow without a refresh,
    // each within a couple of seconds.
    let branches = |rows: &BTreeMap<String, Row>| -> Vec<String> {
        let mut out: Vec<String> = rows
            .values()
            .filter_map(|r| match r {
                Row::Worktree(w) => w.branch.clone(),
                _ => None,
            })
            .collect();
        out.sort();
        out
    };
    let mut outside = |what: &str, change: &dyn Fn(), want: &[&str]| {
        let at = Instant::now();
        change();
        wait(&mut store, what, &|rows| branches(rows) == want);
        let took = at.elapsed();
        assert!(took < Duration::from_secs(3), "{what} took {took:?}");
    };
    let home = live.env.home.path().to_owned();
    outside(
        "a second linked worktree to appear",
        &|| {
            git(
                &repo,
                &["worktree", "add", "-q", "../repo-wt2", "-b", "two"],
            )
        },
        &["feature", "main", "two"],
    );
    outside(
        "a removed worktree to go while another stays",
        &|| git(&repo, &["worktree", "remove", "--force", "../repo-wt"]),
        &["main", "two"],
    );
    // A checkout deleted without git is gone before git prunes it, and
    // one added while its entry remains still appears.
    outside(
        "the deleted checkout to go",
        &|| fs::remove_dir_all(home.join("repo-wt2")).unwrap(),
        &["main"],
    );
    outside(
        "a worktree added beside an unpruned one to appear",
        &|| {
            git(
                &repo,
                &["worktree", "add", "-q", "../repo-wt3", "-b", "three"],
            )
        },
        &["main", "three"],
    );
}

/// One welcomed connection's peeks at `sessions`, each answered under its
/// own request ID.
fn peeks(live: &Live, sessions: &[SessionId]) -> Vec<Result<FetchBody, FetchError>> {
    let (client, events) = client(live, ClientKind::Ctl);
    let deadline = Instant::now() + TIMEOUT;
    let next = || {
        events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("a peek")
    };
    while !matches!(next(), Event::Welcome { .. }) {}
    let reqs: Vec<FetchId> = sessions
        .iter()
        .map(|&session| {
            client.fetch(FetchReq::Peek {
                session,
                tail: 0,
                preview: true,
                before: None,
            })
        })
        .collect();
    let mut got = std::collections::HashMap::new();
    while got.len() < reqs.len() {
        if let Event::Fetched { req, body } = next() {
            assert!(reqs.contains(&req), "a reply to {req:?}");
            got.insert(req, body);
        }
    }
    reqs.iter().map(|req| got.remove(req).unwrap()).collect()
}

/// Whether a fresh Index shows the session unseen, once it shows the
/// session with its finished turn.
fn unseen(live: &Live, session: SessionId) -> bool {
    let (client, events) = client(live, ClientKind::Ctl);
    let index = client.subscribe(Topic::Index {});
    let mut store = Store::new();
    store.track(index, Topic::Index {});
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the index");
        apply(&mut store, &event, "index");
        if let Some(View::Index(rows)) = store.get(index).map(|s| &s.view)
            && let Some(Row::Session(row)) = rows.get(&Key::Session { id: session })
            && row.effective_attention.is_some()
        {
            return row.unseen;
        }
    }
}

fn preview_of(body: &Result<FetchBody, FetchError>) -> (Option<&str>, Option<&str>) {
    match body {
        Ok(FetchBody::Peek {
            rows,
            preview: Some(p),
        }) => {
            assert!(rows.is_empty());
            (
                p.prompt.as_ref().map(|e| e.text.as_str()),
                p.assistant.as_ref().map(|e| e.text.as_str()),
            )
        }
        other => panic!("{other:?}"),
    }
}

/// A peek shows a session's latest prompt and reply past its tool calls,
/// while the run is live, after it ended and after chasmd restarted; it
/// marks nothing seen, and a missing session is not found.
#[test]
fn peeks_preview_sessions_without_marking_them_seen() {
    // Claude echoes each prompt, which makes its item.
    let mut echoed = script(2, 3, 0);
    for t in 0..2 {
        let line = format!(">>> {}\n", user(t));
        let echo = user(t).replacen('{', r#"{"isReplay":true,"#, 1);
        echoed = echoed.replace(&line, &format!("{line}{echo}\n"));
    }
    let echoed = echoed.replace("### eof\n", "### exit 0\n");
    let mut live = Live::new(&[&echoed]);
    let (session, _) = live.new_session();
    let sid = sid_of(&session);
    let missing = sid_of("01M91M5TCT9HJRT52DHQ2HS1QE");
    let seen_marks = |live: &Live| -> i64 {
        live.env
            .db()
            .query_row("SELECT COUNT(*) FROM seen_marks", [], |r| r.get(0))
            .unwrap()
    };
    live.sent(&session, INIT);
    live.sent(&session, &user(0));
    wait_until("the first turn ends", || {
        let state = live.live_state(&session);
        state.last_turn.is_some() && state.turn == TurnState::Idle {}
    });
    assert!(unseen(&live, sid));
    let got = peeks(&live, &[sid, missing]);
    assert_eq!(preview_of(&got[0]), (Some("turn 0"), Some("done 0")));
    assert!(unseen(&live, sid), "a peek marked the session seen");
    assert_eq!(got[1], Err(FetchError::NotFound {}));

    live.sent(&session, &user(1));
    wait_until("the run ends", || {
        matches!(live.live_state(&session).run, RunState::Ended { .. })
    });
    let ended = (Some("turn 1"), Some("done 1"));
    assert_eq!(preview_of(&peeks(&live, &[sid])[0]), ended);
    live.kill9();
    live.start();
    assert_eq!(preview_of(&peeks(&live, &[sid])[0]), ended);
    assert_eq!(seen_marks(&live), 0);
}

/// A test's fetch right after a restart is answered by chasmd, however long
/// the client takes to connect.
#[test]
fn a_fetch_waits_for_the_client_to_be_welcomed() {
    let mut live = Live::new(&[]);
    live.kill9();
    let mut app = support::app::App::new(&live);
    std::thread::scope(|s| {
        s.spawn(|| live.start());
        app.fetch(FetchReq::Repos {}).unwrap();
    });
}

/// A dying app connection frees `ui.lock` within the bounded retry window,
/// a second live app gets an explicit `UiLocked` refusal, and CLI (`Ctl`)
/// clients stay completely independent of `ui.lock`.
#[test]
fn ui_lock_retries_dying_app_refuses_second_live_app_and_leaves_ctl_free() {
    let live = Live::new(&[]);
    let paths = &live.env.paths;
    let ours = chasm_build::BUILD_SEQ;

    let mut app1 = Raw::hello(paths, ClientKind::App, PROTOCOL, ours);
    assert!(matches!(app1.recv(), Some(ServerMsg::Welcome { .. })));

    // CLI client connects and queries status while app1 holds ui.lock.
    let status = chasm_client::ctl::request(paths, &chasm_client::ctl::Request::Status).unwrap();
    assert!(matches!(status, chasm_client::ctl::Response::Status(_)));

    // A second live app gets an explicit UiLocked conflict.
    let mut app2 = Raw::hello(paths, ClientKind::App, PROTOCOL, ours);
    assert_eq!(
        app2.recv(),
        Some(ServerMsg::Refused {
            reason: Refusal::UiLocked {}
        })
    );

    // Dropping app1 shortly after app3 says Hello simulates a reconnecting
    // bridge racing with a dying bridge: bounded retry succeeds cleanly.
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        drop(app1);
    });
    let mut app3 = Raw::hello(paths, ClientKind::App, PROTOCOL, ours);
    assert!(
        matches!(app3.recv(), Some(ServerMsg::Welcome { .. })),
        "reconnecting app should acquire ui.lock once dying bridge closes"
    );
    releaser.join().unwrap();
}
