#![cfg(unix)]
//! A chasmd that keeps sending a timeline snapshot the store rejects (one
//! item ID at two positions): the client resubscribes less and less
//! often, while the peer says nothing in between.

use std::io::BufReader;
use std::os::unix::net::{UnixListener, UnixStream};
use std::thread;
use std::time::{Duration, Instant};

use chasm_client::{Client, Config, DesyncKind, Event, RESYNC_MIN, Store};
use chasm_model::{Item, ItemBody, ItemId, ItemStatus, RunSeq, ScopeId, SessionId};
use chasm_protocol::{
    ClientKind, ClientMsg, DaemonPhase, ItemRev, PROTOCOL, ServerMsg, TimelinePos, TimelineRow,
    Topic, TopicSnapshot, wire,
};

/// Subscribes the peer answers before the test ends.
const SUBSCRIBES: usize = 4;

fn row(pos: u64) -> TimelineRow {
    TimelineRow {
        pos: TimelinePos(pos),
        rev: ItemRev { epoch: 1, n: 1 },
        item: Item {
            id: ItemId::message_block(RunSeq(1), "msg_1", 0),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: 0,
            body: ItemBody::AssistantText {
                text: "hi".into(),
                resume_at: None,
            },
        },
        text_total: None,
    }
}

/// Welcomes one client and answers each `Subscribe` with the bad snapshot.
/// Returns when each `Subscribe` arrived.
fn peer(listener: &UnixListener) -> Vec<Instant> {
    let (stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut recv = || wire::read::<ClientMsg>(&mut reader).unwrap().unwrap();
    assert!(matches!(recv(), ClientMsg::Hello { .. }));
    wire::write(
        &mut writer,
        &ServerMsg::Welcome {
            protocol: PROTOCOL,
            instance: "01ARZ3NDEKTSV4RRFFQ69G5FAW".parse().unwrap(),
            build_id: "peer".into(),
            build_seq: 1,
            projection_epoch: 1,
            phase: DaemonPhase::Ready {},
            store_id: String::new(),
        },
    )
    .unwrap();
    let mut at = Vec::new();
    while at.len() < SUBSCRIBES {
        match recv() {
            ClientMsg::Subscribe { sub, .. } => {
                at.push(Instant::now());
                let body = TopicSnapshot::Timeline {
                    rows: vec![row(1), row(2)],
                    len: 2,
                    older: None,
                };
                let snapshot = ServerMsg::Snapshot { sub, seq: 0, body };
                wire::write(&mut writer, &snapshot).unwrap();
            }
            ClientMsg::Unsubscribe { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    at
}

#[test]
fn a_snapshot_rejected_again_and_again_is_asked_for_less_often() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chasmd.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let peer = thread::spawn(move || peer(&listener));
    let config = Config {
        channel: "test".into(),
        kind: ClientKind::App,
        build_id: "b".into(),
        build_seq: 1,
    };
    let (client, events) = Client::start(config, move || UnixStream::connect(&path));
    let topic = Topic::Timeline {
        session: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse::<SessionId>().unwrap(),
        scope: ScopeId::Main {},
        tail: 10,
    };
    let mut store = Store::new();
    let handle = client.subscribe(topic.clone());
    store.track(handle, topic);
    let mut desyncs = 0;
    while !peer.is_finished() {
        let Ok(event) = events.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        if let Event::State(_) = event {
            continue;
        }
        if let Err(desync) = store.apply(event) {
            assert!(matches!(desync.kind, DesyncKind::PosMoved(_)), "{desync}");
            desyncs += 1;
            client.resync(desync.handle, desync.sub);
        }
    }
    let at = peer.join().unwrap();
    drop(client);
    assert!(desyncs >= SUBSCRIBES - 1);
    let gaps: Vec<_> = at.windows(2).map(|w| w[1] - w[0]).collect();
    // Each resubscribe after the first waits twice as long as the one
    // before. (That the first goes at once is the core's test: a socket
    // round trip has no deadline.)
    for (n, gap) in gaps.iter().enumerate().skip(1) {
        let floor = RESYNC_MIN * (1 << (n - 1));
        assert!(*gap >= floor, "resubscribe {n} after {gap:?}: {gaps:?}");
    }
}
