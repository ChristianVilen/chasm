//! Times the client's side of recorded chasmd traffic: decoding each
//! message, applying it to a [`Store`], and how long the consumer's
//! `try_recv` waits while a [`Client`] reads it from a socket.
//!
//! cargo run --profile perf -p chasm-client --example client_bench -- \
//!     [--reps N] TOPIC=FILE...
//!
//! Each FILE is a `chasm ctl watch` recording of one topic: its `Welcome`,
//! then the topic's messages, all from one chasmd: the socket peer sends the
//! first recording's `Welcome` only. TOPIC is `index`, `workspace` or
//! `timeline`.
//!
//! - Store: each recording applied in order to a fresh store `--reps` times
//!   (default 20). Per kind of message: its decode time (the work the
//!   connection thread did under the client's lock before it decoded first),
//!   its apply time, and the allocations and bytes apply made.
//! - Socket: a peer serves the recordings in turn to a real [`Client`]
//!   subscribed to each topic, each recording `--reps` times, while the
//!   consumer drains events with `try_recv` and applies them, as the app
//!   does. Reports how long `try_recv` calls took: the time the consumer
//!   waited on the connection thread's lock.

use chasm_core::ipc::IpcStream;
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::io::BufReader;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chasm_client::{Applied, Client, Config, Desync, Event, Store, TopicHandle};
use chasm_model::ScopeId;
use chasm_protocol::{
    ClientKind, ClientMsg, Op, PROTOCOL, ServerMsg, SubId, Topic, TopicSnapshot, wire,
};

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const H: TopicHandle = TopicHandle(1);

/// Applies `event` and drops what is left of it.
fn apply(store: &mut Store, event: Event) -> Result<Applied, Desync> {
    store.apply(event)
}

struct Recording {
    name: String,
    topic: Topic,
    welcome: ServerMsg,
    /// Each message and its JSON.
    msgs: Vec<(ServerMsg, Vec<u8>)>,
}

fn load(arg: &str) -> Recording {
    let (kind, path) = arg.split_once('=').expect("TOPIC=FILE");
    let topic = match kind {
        "index" => Topic::Index {},
        "workspace" => Topic::Workspace {},
        "timeline" => Topic::Timeline {
            session: "01M9407Q002BJ2EVR8GC9545GJ".parse().unwrap(),
            scope: ScopeId::Main {},
            tail: 100_000,
        },
        other => panic!("unknown topic {other}"),
    };
    let text = std::fs::read_to_string(path).expect("readable recording");
    let mut lines = text.lines();
    let mut welcome: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    welcome["Welcome"]["protocol"] = PROTOCOL.into();
    let welcome = serde_json::from_value(welcome).expect("a Welcome");
    let msgs = lines
        .map(|line| {
            (
                serde_json::from_str::<ServerMsg>(line).unwrap(),
                line.as_bytes().to_vec(),
            )
        })
        .filter(|(msg, _)| matches!(msg, ServerMsg::Snapshot { .. } | ServerMsg::Delta { .. }))
        .collect();
    Recording {
        name: kind.to_owned(),
        topic,
        welcome,
        msgs,
    }
}

/// The message with its subscription and sequence number replaced.
fn renumber(msg: &ServerMsg, sub: SubId, n: u64) -> ServerMsg {
    let mut msg = msg.clone();
    match &mut msg {
        ServerMsg::Snapshot { sub: s, seq, .. } | ServerMsg::Delta { sub: s, seq, .. } => {
            *s = sub;
            *seq = n;
        }
        _ => {}
    }
    msg
}

fn kind(name: &str, msg: &ServerMsg) -> String {
    let what = match msg {
        ServerMsg::Snapshot { body, .. } => match body {
            TopicSnapshot::Timeline { rows, .. } => format!("snapshot ({} rows)", rows.len()),
            TopicSnapshot::Index { rows } => format!("snapshot ({} rows)", rows.len()),
            TopicSnapshot::Workspace { rows, .. } => format!("snapshot ({} rows)", rows.len()),
            _ => "snapshot".into(),
        },
        ServerMsg::Delta { ops, .. } => match ops.first() {
            Some(Op::Append { .. }) if ops.len() == 1 => "delta append".into(),
            Some(Op::Upsert(_)) if ops.len() == 1 => "delta upsert".into(),
            _ => format!("delta {} ops", ops.len()),
        },
        _ => "other".into(),
    };
    format!("{name} {what}")
}

fn welcome_event(msg: &ServerMsg) -> Event {
    let ServerMsg::Welcome {
        instance,
        build_id,
        build_seq,
        projection_epoch,
        phase,
        store_id,
        ..
    } = msg.clone()
    else {
        unreachable!()
    };
    Event::Welcome {
        instance,
        build_id,
        build_seq,
        projection_epoch,
        phase,
        store_id,
    }
}

#[derive(Default)]
struct Row {
    n: u64,
    bytes: u64,
    decode: Vec<Duration>,
    apply: Vec<Duration>,
    allocs: u64,
    alloc_bytes: u64,
}

fn store_bench(recordings: &[Recording], reps: usize) {
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    for rec in recordings {
        for rep in 0..reps {
            let mut store = Store::new();
            store.track(H, rec.topic.clone());
            apply(&mut store, welcome_event(&rec.welcome)).unwrap();
            apply(
                &mut store,
                Event::Resubscribed {
                    handle: H,
                    sub: SubId(1),
                },
            )
            .unwrap();
            let mut per: BTreeMap<String, (Duration, Duration, u64, u64, u64, u64)> =
                BTreeMap::new();
            for (n, (msg, json)) in rec.msgs.iter().enumerate() {
                let t0 = Instant::now();
                let decoded: ServerMsg = wire::decode(json).unwrap();
                let decode = t0.elapsed();
                drop(decoded);
                let event = Event::Topic {
                    handle: H,
                    msg: renumber(msg, SubId(1), n as u64),
                };
                let (a0, b0) = (
                    ALLOCS.load(Ordering::Relaxed),
                    BYTES.load(Ordering::Relaxed),
                );
                let t0 = Instant::now();
                apply(&mut store, event).expect("applies");
                let apply = t0.elapsed();
                let (a1, b1) = (
                    ALLOCS.load(Ordering::Relaxed),
                    BYTES.load(Ordering::Relaxed),
                );
                let e = per.entry(kind(&rec.name, msg)).or_default();
                e.0 += decode;
                e.1 += apply;
                e.2 += 1;
                e.3 += json.len() as u64;
                e.4 += a1 - a0;
                e.5 += b1 - b0;
            }
            for (k, (decode, apply, n, bytes, allocs, alloc_bytes)) in per {
                let row = rows.entry(k).or_default();
                row.decode.push(decode);
                row.apply.push(apply);
                if rep == 0 {
                    row.n = n;
                    row.bytes = bytes;
                    row.allocs = allocs;
                    row.alloc_bytes = alloc_bytes;
                }
            }
        }
    }
    let median = |v: &mut Vec<Duration>| {
        v.sort();
        v[v.len() / 2]
    };
    println!(
        "{:<34} {:>5} {:>9} {:>12} {:>12} {:>9} {:>11}",
        "store: kind", "msgs", "bytes", "decode µs/m", "apply µs/m", "allocs/m", "B alloc/m"
    );
    for (k, mut row) in rows {
        let n = row.n as f64;
        println!(
            "{:<34} {:>5} {:>9} {:>12.2} {:>12.2} {:>9.1} {:>11.0}",
            k,
            row.n,
            row.bytes,
            median(&mut row.decode).as_secs_f64() * 1e6 / n,
            median(&mut row.apply).as_secs_f64() * 1e6 / n,
            row.allocs as f64 / n,
            row.alloc_bytes as f64 / n,
        );
    }
}

/// Serves `recordings` to one client connection, each `reps` times.
fn serve(stream: IpcStream, recordings: &[Recording], reps: usize) {
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let Some(ClientMsg::Hello { .. }) = wire::read::<ClientMsg>(&mut reader).unwrap() else {
        panic!("no Hello");
    };
    wire::write(&mut writer, &recordings[0].welcome).unwrap();
    for rec in recordings {
        let Some(ClientMsg::Subscribe { sub, .. }) = wire::read::<ClientMsg>(&mut reader).unwrap()
        else {
            panic!("no Subscribe");
        };
        // Each repeat starts again from the recording's snapshot.
        let msgs = rec.msgs.iter().cycle().take(rec.msgs.len() * reps);
        for (n, (msg, _)) in msgs.enumerate() {
            wire::write(&mut writer, &renumber(msg, sub, n as u64)).unwrap();
        }
    }
    // Wait for the client to hang up.
    while let Ok(Some(_)) = wire::read::<ClientMsg>(&mut reader) {}
}

fn socket_bench(recordings: &[Recording], reps: usize) {
    let (ours, theirs) = IpcStream::pair().unwrap();
    let total: usize = recordings.iter().map(|r| r.msgs.len() * reps).sum();
    std::thread::scope(|s| {
        s.spawn(|| serve(theirs, recordings, reps));
        let mut slot = Some(ours);
        let connector = move || {
            slot.take()
                .ok_or_else(|| std::io::Error::other("one connection only"))
        };
        let config = Config {
            channel: "bench".into(),
            kind: ClientKind::App,
            build_id: "bench".into(),
            build_seq: 0,
        };
        let (client, events) = Client::start(config, connector);
        let mut store = Store::new();
        let mut waits = Vec::new();
        let t0 = Instant::now();
        for rec in recordings {
            let handle = client.subscribe(rec.topic.clone());
            store.track(handle, rec.topic.clone());
            let want = rec.msgs.len() * reps;
            let mut got = 0;
            while got < want {
                let w0 = Instant::now();
                let event = events.try_recv();
                waits.push(w0.elapsed());
                match event {
                    Some(event) => {
                        if matches!(&event, Event::Topic { handle: h, .. } if *h == handle) {
                            got += 1;
                        }
                        // A desync would time a different workload.
                        apply(&mut store, event).expect("applies");
                    }
                    None => std::thread::yield_now(),
                }
                assert!(t0.elapsed() < Duration::from_secs(120), "stuck");
            }
        }
        let wall = t0.elapsed();
        drop(client);
        drop(events);
        waits.sort();
        let pct = |q: f64| waits[((waits.len() - 1) as f64 * q) as usize];
        let over = |limit: Duration| waits.iter().filter(|w| **w > limit).count();
        let sum: Duration = waits.iter().sum();
        println!(
            "socket: {total} msgs in {:.1} ms; try_recv calls {}: p50 {:.1} µs, p99 {:.1} µs, \
             p99.9 {:.1} µs, max {:.2} ms, >0.5 ms {}, >1 ms {}, total over all calls {:.1} ms",
            wall.as_secs_f64() * 1e3,
            waits.len(),
            pct(0.5).as_secs_f64() * 1e6,
            pct(0.99).as_secs_f64() * 1e6,
            pct(0.999).as_secs_f64() * 1e6,
            waits.last().unwrap().as_secs_f64() * 1e3,
            over(Duration::from_micros(500)),
            over(Duration::from_millis(1)),
            sum.as_secs_f64() * 1e3,
        );
    });
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut reps = 20;
    let mut recordings = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--reps" {
            reps = args.next().and_then(|n| n.parse().ok()).expect("--reps N");
        } else {
            recordings.push(load(&arg));
        }
    }
    if recordings.is_empty() {
        eprintln!("usage: client_bench [--reps N] TOPIC=FILE...");
        std::process::exit(2);
    }
    store_bench(&recordings, reps);
    socket_bench(&recordings, reps);
}
