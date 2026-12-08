//! Oracle property test: random publisher histories delivered to a client
//! through a conflating queue with tight byte bounds, and to another
//! through an unconflated one, under random resets, page loads, lost acks,
//! lost requests, disconnects, epoch changes with recovery, and injected
//! faults (a `seq` gap, an undecodable delta) that the client must recover
//! from by resubscribing. At every quiescent point both stores equal the
//! reference publisher's truth, a fresh subscription agrees, and every
//! action took effect exactly once and was acknowledged.
//!
//! Single-threaded and deterministic: `ORACLE_SEED=<n>` replays one seed,
//! `ORACLE_SEEDS` and `ORACLE_STEPS` change the run's size.

mod support;

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use chasm_client::{
    ClientCore, Config, ConnState, DesyncKind, Effects, Event, RESYNC_HEALTHY, Store, TopicHandle,
    View,
};
use chasm_model::ActionId;
use chasm_protocol::queue::{Limits, Pop};
use chasm_protocol::wire::Routing;
use chasm_protocol::{
    ActResult, Action, ClientKind, ClientMsg, DraftRev, ResetReason, SendMode, ServerMsg,
    TimelinePos,
};
use support::{Change, Publisher, Stats, session, topics};

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn text(&mut self) -> String {
        const PIECES: [&str; 7] = ["a", "é", "日本", "🙂", "\"q\"", "\n", "token "];
        (0..1 + self.below(4))
            .map(|_| PIECES[self.below(PIECES.len() as u64) as usize])
            .collect()
    }
}

/// One simulated client and its connection.
struct Client {
    ix: usize,
    limits: Limits,
    core: ClientCore,
    store: Store,
    handles: Vec<TopicHandle>,
    /// Sent but not yet read by the publisher; lost on disconnect.
    inbox: VecDeque<ClientMsg>,
    connected: bool,
    acks: HashMap<ActionId, ActResult>,
    /// Desyncs that weren't injected.
    desyncs: Vec<String>,
    /// Injected `seq` gaps not yet detected.
    gaps: u64,
    /// The core's clock: each resync moves it on far enough for the
    /// resubscribe to go at once, as the oracle doesn't wait.
    now: Instant,
    stats: Stats,
}

impl Client {
    fn new(ix: usize, limits: Limits) -> Self {
        let mut core = ClientCore::new(Config {
            channel: "oracle".into(),
            kind: ClientKind::App,
            build_id: "oracle".into(),
            build_seq: 1,
        });
        let mut store = Store::new();
        let mut handles = Vec::new();
        for topic in topics() {
            let (handle, fx) = core.subscribe(topic.clone());
            assert!(fx.send.is_empty() && fx.events.is_empty());
            store.track(handle, topic);
            handles.push(handle);
        }
        Self {
            ix,
            limits,
            core,
            store,
            handles,
            inbox: VecDeque::new(),
            connected: false,
            acks: HashMap::new(),
            desyncs: Vec::new(),
            gaps: 0,
            now: Instant::now(),
            stats: Stats::new(),
        }
    }

    fn connect(&mut self, publisher: &mut Publisher) {
        if self.connected {
            return;
        }
        let fx = self.core.connecting();
        self.effects(fx, publisher);
        publisher.connect(self.ix, self.limits);
        self.connected = true;
        let fx = self.core.connected();
        self.effects(fx, publisher);
    }

    fn disconnect(&mut self, publisher: &mut Publisher) {
        if !self.connected {
            return;
        }
        publisher.disconnect(self.ix);
        self.inbox.clear();
        self.connected = false;
        let fx = self.core.disconnected();
        self.effects(fx, publisher);
    }

    fn effects(&mut self, fx: Effects, publisher: &mut Publisher) {
        if self.connected {
            self.inbox.extend(fx.send);
        }
        for event in fx.events {
            self.event(event, publisher);
        }
        if fx.disconnect {
            *self.stats.entry("client disconnect").or_default() += 1;
            self.disconnect(publisher);
        }
    }

    fn event(&mut self, event: Event, publisher: &mut Publisher) {
        match &event {
            Event::Ack { action_id, result } => {
                self.check_ack_follows_state(result);
                let prev = self.acks.insert(*action_id, result.clone());
                assert!(prev.is_none(), "second ack for {action_id}");
            }
            Event::DaemonReady => self.count("daemon ready"),
            Event::Topic {
                msg:
                    ServerMsg::Snapshot {
                        body: chasm_protocol::TopicSnapshot::Building { .. },
                        ..
                    },
                ..
            } => self.count("building snapshot"),
            _ => {}
        }
        if let Err(desync) = self.store.apply(event) {
            if matches!(desync.kind, DesyncKind::SeqGap { .. }) && self.gaps > 0 {
                self.gaps -= 1;
                self.count("recovered seq gap");
            } else {
                self.desyncs.push(desync.to_string());
            }
            let now = self.tick();
            let fx = self.core.resync(desync.handle, desync.sub, now);
            self.effects(fx, publisher);
        }
    }

    fn tick(&mut self) -> Instant {
        self.now += RESYNC_HEALTHY;
        self.now
    }

    fn count(&mut self, what: &'static str) {
        *self.stats.entry(what).or_default() += 1;
    }

    /// An `Ack` arrives after the state its action caused, on a view whose
    /// subscription outlived the action. (A resubscribed view's snapshot
    /// may follow the `Ack`.)
    fn check_ack_follows_state(&self, result: &ActResult) {
        let ActResult::Done {
            draft_rev: Some(rev),
            ..
        } = result
        else {
            return;
        };
        let state = self.store.get(self.handles[1]).unwrap();
        if !state.is_current() {
            return;
        }
        let View::Live(Some(live)) = &state.view else {
            panic!("live view missing at ack");
        };
        assert!(
            live.draft.rev >= *rev,
            "ack for draft rev {rev:?} before the draft: {:?}",
            live.draft.rev
        );
    }

    /// Delivers up to `n` of the client's messages to the publisher.
    fn deliver_in(&mut self, n: usize, publisher: &mut Publisher, now: Instant) {
        for _ in 0..n {
            let Some(msg) = self.inbox.pop_front() else {
                break;
            };
            publisher.handle(self.ix, msg, now);
        }
        self.check_dead(publisher);
    }

    /// Delivers up to `n` queued messages to the client; with `drop_ack`
    /// the first `Ack` is lost along with the connection. With `faults`,
    /// a delta is now and then corrupted.
    fn deliver_out(
        &mut self,
        n: usize,
        publisher: &mut Publisher,
        now: Instant,
        drop_ack: bool,
        mut faults: Option<&mut Rng>,
    ) {
        for _ in 0..n {
            if !self.connected {
                return;
            }
            let Some(conn) = publisher.conns.get_mut(&self.ix) else {
                return;
            };
            let msg = match conn.queue.pop(now) {
                Pop::Msg(msg) => msg,
                Pop::Idle if conn.closing => {
                    *self.stats.entry("closed after epoch").or_default() += 1;
                    self.disconnect(publisher);
                    return;
                }
                _ => return,
            };
            if drop_ack && matches!(msg, ServerMsg::Ack { .. }) {
                *self.stats.entry("lost ack").or_default() += 1;
                self.disconnect(publisher);
                return;
            }
            let kind = match &msg {
                ServerMsg::Reset {
                    reason: ResetReason::SlowConsumer {},
                    ..
                } => "slow consumer reset",
                ServerMsg::Reset {
                    reason: ResetReason::EpochChanged {},
                    ..
                } => "epoch reset",
                ServerMsg::PageAdded { .. } => "page",
                ServerMsg::Ack {
                    result: ActResult::Rejected { .. },
                    ..
                } => "rejected action",
                _ => "",
            };
            *self.stats.entry(kind).or_default() += 1;
            let fault = faults
                .as_deref_mut()
                .filter(|_| matches!(msg, ServerMsg::Delta { .. }));
            let fx = match (fault.map(|rng| rng.below(50)), msg) {
                (Some(0), ServerMsg::Delta { sub, seq, ops }) => {
                    // Counted when the store detects it: a delta of a
                    // replaced subscription is ignored.
                    self.gaps += 1;
                    self.count("injected seq gap");
                    self.core.on_msg(ServerMsg::Delta {
                        sub,
                        seq: seq + 1,
                        ops,
                    })
                }
                (Some(1), ServerMsg::Delta { sub, .. }) => {
                    self.count("injected undecodable delta");
                    let now = self.tick();
                    self.core.on_undecodable(Some(Routing::Delta { sub }), now)
                }
                (_, msg) => self.core.on_msg(msg),
            };
            self.effects(fx, publisher);
        }
    }

    fn check_dead(&mut self, publisher: &mut Publisher) {
        if publisher.conns.get(&self.ix).is_some_and(|c| c.dead) {
            *self.stats.entry("connection dropped").or_default() += 1;
            self.disconnect(publisher);
        }
    }

    fn quiet(&self, publisher: &Publisher) -> bool {
        self.connected
            && self.inbox.is_empty()
            && publisher
                .conns
                .get(&self.ix)
                .is_some_and(|c| c.queue.is_empty() && !c.dead)
            && self.core.pending().is_empty()
            && *self.core.state() == ConnState::Ready
    }

    /// Runs the connection until nothing is in flight.
    fn settle(&mut self, publisher: &mut Publisher, now: &mut Instant) {
        for _ in 0..1000 {
            if self.quiet(publisher) {
                return;
            }
            self.connect(publisher);
            self.deliver_in(usize::MAX, publisher, *now);
            *now += Duration::from_secs(1);
            self.deliver_out(usize::MAX, publisher, *now, false, None);
            self.check_dead(publisher);
        }
        panic!("client {} never settled", self.ix);
    }

    fn act(&mut self, id: ActionId, action: Action, publisher: &mut Publisher) {
        let fx = self.core.act(id, action);
        self.effects(fx, publisher);
    }

    fn load_older(&mut self, publisher: &mut Publisher) {
        let handle = self.handles[2];
        if let Some((sub, cursor)) = self.store.begin_load_older(handle) {
            let fx = self.core.load_older(handle, sub, cursor);
            self.effects(fx, publisher);
        }
    }

    fn draft_rev(&self) -> DraftRev {
        match &self.store.get(self.handles[1]).unwrap().view {
            View::Live(Some(live)) => live.draft.rev,
            _ => DraftRev(0),
        }
    }
}

/// Checks a settled client against the truth.
fn check(client: &Client, publisher: &Publisher, ctx: &str) {
    let ctx = &format!("{ctx} client {}", client.ix);
    for &handle in &client.handles {
        let state = client.store.get(handle).unwrap();
        assert!(state.is_current(), "{ctx}: {handle:?} not current");
        match &state.view {
            View::Index(rows) => assert_eq!(rows, &publisher.index, "{ctx}: index"),
            View::Live(live) => {
                assert_eq!(live.as_deref(), Some(&publisher.live), "{ctx}: live");
            }
            View::Timeline(view) => {
                let low = view.low();
                let sub = state.sub().unwrap();
                assert_eq!(
                    publisher.window(client.ix, sub),
                    Some(low),
                    "{ctx}: publisher and store windows differ"
                );
                let expected: Vec<_> = publisher.timeline.range(low..).map(|(_, r)| r).collect();
                let got: Vec<_> = view.rows.values().collect();
                assert_eq!(got, expected, "{ctx}: timeline rows from {low:?}");
                assert_eq!(view.len, publisher.len(), "{ctx}: timeline len");
            }
            View::Workspace(view) => assert_eq!(view, &publisher.workspace, "{ctx}: workspace"),
            View::Empty => panic!("{ctx}: {handle:?} has no view"),
            View::Jobs(_) => unreachable!("the oracle publishes no jobs"),
        }
    }
}

fn timeline_from(client: &Client, from: TimelinePos) -> Vec<chasm_protocol::TimelineRow> {
    match &client.store.get(client.handles[2]).unwrap().view {
        View::Timeline(v) => v.rows.range(from..).map(|(_, r)| r.clone()).collect(),
        _ => unreachable!(),
    }
}

fn low_of(client: &Client) -> TimelinePos {
    match &client.store.get(client.handles[2]).unwrap().view {
        View::Timeline(v) => v.low(),
        _ => unreachable!(),
    }
}

fn run(seed: u64, steps: usize) -> Stats {
    let mut rng = Rng(seed);
    let mut publisher = Publisher::new();
    let mut now = Instant::now();
    let tight = Limits {
        sub_bytes: 600 + rng.below(1500) as usize,
        conn_bytes: 6_000 + rng.below(20_000) as usize,
        ..Limits::default()
    };
    let lossless = Limits {
        sub_bytes: usize::MAX / 4,
        conn_bytes: usize::MAX / 4,
        conflate: false,
        ..Limits::default()
    };
    let mut clients = [Client::new(0, tight), Client::new(1, lossless)];
    for client in &mut clients {
        client.connect(&mut publisher);
    }
    let mut issued: Vec<ActionId> = Vec::new();
    let mut next_action = 1u128;
    for step in 0..steps {
        now += Duration::from_millis(rng.below(30));
        let ctx = format!("seed {seed} step {step}");
        match rng.below(100) {
            0..=29 => {
                let changes = match rng.below(9) {
                    0 => publisher.start_text(rng.chance(30)),
                    1 => publisher.add_notice(),
                    2..=4 => {
                        let text = rng.text();
                        publisher.append(rng.below(8) as usize, &text)
                    }
                    5 => publisher.complete(rng.below(8) as usize),
                    6 => publisher.patch(rng.below(64) as usize),
                    7 => {
                        if rng.chance(30) {
                            publisher.remove(rng.below(64) as usize)
                        } else {
                            publisher.patch(rng.below(64) as usize)
                        }
                    }
                    _ => publisher.outbox(step as u64),
                };
                publisher.publish(&changes, now);
            }
            30..=37 => {
                let n = rng.below(4) as u8;
                let changes: Vec<Change> = match rng.below(6) {
                    0 if rng.chance(20) => publisher.remove_session(n),
                    0 => publisher.set_session(n, rng.below(4) as u8),
                    1 if rng.chance(20) => publisher.remove_terminal(n),
                    1 => publisher.set_terminal(n, rng.below(4) as u8),
                    2 | 3 => {
                        let mut changes = publisher.set_layout(n % 3, rng.below(8) as u8);
                        // Sometimes two rows change in one delta.
                        if rng.chance(30) {
                            changes.extend(publisher.select(Some(n % 3)));
                        }
                        changes
                    }
                    4 => publisher.select((!rng.chance(20)).then_some(n % 3)),
                    _ => publisher.set_ui_state(rng.text()),
                };
                publisher.publish(&changes, now);
            }
            38..=45 => {
                let client = &mut clients[rng.below(2) as usize];
                let id = ActionId(ulid::Ulid(next_action));
                next_action += 1;
                let action = if rng.chance(50) {
                    Action::SetDraft {
                        attachments: Vec::new(),
                        session: session(0),
                        text: rng.text(),
                        base_rev: client.draft_rev(),
                    }
                } else {
                    Action::Send {
                        attachments: Vec::new(),
                        session: session(0),
                        text: rng.text(),
                        mode: SendMode::Queue,
                        consumes_draft_rev: None,
                        from: None,
                    }
                };
                issued.push(id);
                client.act(id, action, &mut publisher);
            }
            46..=50 => clients[rng.below(2) as usize].load_older(&mut publisher),
            51..=70 => {
                let client = &mut clients[rng.below(2) as usize];
                let n = 1 + rng.below(4) as usize;
                client.deliver_in(n, &mut publisher, now);
            }
            71..=90 => {
                let client = &mut clients[rng.below(2) as usize];
                let n = 1 + rng.below(6) as usize;
                client.deliver_out(n, &mut publisher, now, false, Some(&mut rng));
            }
            91..=93 => {
                let client = &mut clients[rng.below(2) as usize];
                client.deliver_out(usize::MAX, &mut publisher, now, true, None);
            }
            94..=95 => clients[rng.below(2) as usize].disconnect(&mut publisher),
            96 => {
                let ix = rng.below(2) as usize;
                let reason = if rng.chance(50) {
                    ResetReason::SlowConsumer {}
                } else {
                    ResetReason::Bug {
                        detail: "oracle".into(),
                    }
                };
                publisher.reset_all(ix, reason);
                clients[ix].check_dead(&mut publisher);
            }
            97 => {
                if publisher.recovering {
                    if rng.chance(50) {
                        publisher.recovery_progress();
                    } else {
                        publisher.finish_recovery();
                    }
                } else {
                    publisher.bump_epoch(rng.chance(50));
                }
                for client in &mut clients {
                    client.check_dead(&mut publisher);
                }
            }
            _ => {
                publisher.finish_recovery();
                for client in &mut clients {
                    client.settle(&mut publisher, &mut now);
                    check(client, &publisher, &ctx);
                }
            }
        }
        for client in &mut clients {
            if !client.connected && rng.chance(30) {
                client.connect(&mut publisher);
            }
        }
    }

    let ctx = format!("seed {seed} end");
    publisher.finish_recovery();
    for client in &mut clients {
        client.settle(&mut publisher, &mut now);
    }
    // Settling one client can publish to the other.
    for client in &mut clients {
        client.settle(&mut publisher, &mut now);
        check(client, &publisher, &ctx);
        assert!(client.desyncs.is_empty(), "{ctx}: {:?}", client.desyncs);
    }

    // Conflated and unconflated agree where both show rows.
    let from = low_of(&clients[0]).max(low_of(&clients[1]));
    assert_eq!(
        timeline_from(&clients[0], from),
        timeline_from(&clients[1], from),
        "{ctx}: conflated and unconflated timelines differ"
    );

    // A fresh subscription agrees with both.
    let mut fresh = Client::new(2, Limits::default());
    fresh.settle(&mut publisher, &mut now);
    check(&fresh, &publisher, &ctx);
    for client in &clients {
        // Removals can leave a window starting above a fresh tail.
        let from = low_of(&fresh).max(low_of(client));
        assert_eq!(
            timeline_from(client, from),
            timeline_from(&fresh, from),
            "{ctx}: client {} and a fresh subscription differ",
            client.ix
        );
    }

    for id in &issued {
        assert_eq!(
            publisher.effects.get(id),
            Some(&1),
            "{ctx}: effects of {id}"
        );
        let acked = clients.iter().filter(|c| c.acks.contains_key(id)).count();
        assert_eq!(acked, 1, "{ctx}: acks of {id}");
    }
    let mut stats = publisher.final_stats();
    for client in &clients {
        for (k, v) in &client.stats {
            *stats.entry(k).or_default() += v;
        }
    }
    stats
}

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[test]
fn conflated_equals_unconflated_equals_snapshot() {
    let steps = env("ORACLE_STEPS", 400) as usize;
    if let Ok(seed) = std::env::var("ORACLE_SEED") {
        run(seed.parse().unwrap(), steps);
        return;
    }
    let mut stats = Stats::new();
    for seed in 0..env("ORACLE_SEEDS", 300) {
        for (k, v) in run(seed, steps) {
            *stats.entry(k).or_default() += v;
        }
    }
    eprintln!("{stats:#?}");
    for kind in [
        "overflow reset",
        "slow consumer reset",
        "merged ops",
        "page",
        "stale load older ignored",
        "rejected action",
        "lost ack",
        "connection dropped",
        "client disconnect",
        "epoch reset",
        "closed after epoch",
        "building snapshot",
        "daemon ready",
        "recovered seq gap",
        "injected undecodable delta",
        "ui state snapshot",
    ] {
        assert!(stats.get(kind).is_some_and(|&n| n > 0), "never: {kind}");
    }
}
