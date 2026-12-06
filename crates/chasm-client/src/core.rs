//! The connection state machine without I/O: it consumes what the socket
//! delivers and the consumer asks for, and returns what to send and what to
//! tell the consumer. [`Client`](crate::Client) drives it over a socket;
//! tests drive it directly.
//!
//! - Every connection starts with `Hello`. After `Welcome` every topic the
//!   consumer subscribed is subscribed again under a fresh [`SubId`]; there
//!   is no resume. Subscription IDs only grow, so a message for an old one is
//!   recognizably stale.
//! - Actions stay pending, in submission order, until their `Ack` or
//!   [`ClientCore::discard`]. They are sent while chasmd is ready and sent
//!   again, under the same ID, on every connection until acknowledged;
//!   chasmd's receipts make that idempotent. `Rejected { NotReady }` keeps an
//!   action pending until `DaemonReady`.
//! - A `Reset { EpochChanged }` closes the connection: the next `Welcome`
//!   carries the new epoch, and every view is snapshotted again.

use std::collections::{BTreeMap, HashMap, HashSet};

use chasm_model::{ActionId, InstanceId, SessionId};
use chasm_protocol::wire::{self, Routing};
use chasm_protocol::{
    ActResult, Action, AttentionLevel, AttentionReason, ClientKind, ClientMsg, DaemonPhase,
    FetchBody, FetchError, FetchId, FetchReq, PROTOCOL, PageCursor, Refusal, Rejection,
    ResetReason, ServerMsg, SubId, Topic, TopicSnapshot,
};

/// Who the client is, as told in `Hello`.
#[derive(Clone, Debug)]
pub struct Config {
    pub channel: String,
    pub kind: ClientKind,
    pub build_id: String,
    pub build_seq: u64,
}

impl Config {
    /// The `Hello` that opens each connection.
    pub fn hello(&self) -> ClientMsg {
        ClientMsg::Hello {
            protocol_min: PROTOCOL,
            protocol_max: PROTOCOL,
            channel: self.channel.clone(),
            client: self.kind,
            build_id: self.build_id.clone(),
            build_seq: self.build_seq,
        }
    }
}

/// A topic the consumer subscribed, stable across reconnects and
/// resubscribes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TopicHandle(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnState {
    Disconnected,
    Connecting,
    /// `Hello` sent, waiting for `Welcome`.
    Negotiating,
    /// Welcomed; waiting for the first snapshot of every topic.
    Synchronizing,
    Ready,
    /// chasmd refused the client or speaks no common protocol. The client
    /// stops connecting until [`ClientCore::retry`].
    Incompatible(Incompatible),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Incompatible {
    Refused(Refusal),
    /// The `Welcome` named a protocol this client doesn't speak.
    Protocol(u16),
}

/// What the consumer hears.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    State(ConnState),
    Welcome {
        instance: InstanceId,
        build_id: String,
        build_seq: u64,
        projection_epoch: u64,
        phase: DaemonPhase,
    },
    /// The handle's topic is subscribed again under `sub`; its next
    /// message is a snapshot.
    Resubscribed {
        handle: TopicHandle,
        sub: SubId,
    },
    /// A `Snapshot`, `Delta`, `PageAdded` or `Reset` of the handle's current
    /// subscription.
    Topic {
        handle: TopicHandle,
        msg: ServerMsg,
    },
    Ack {
        action_id: ActionId,
        result: ActResult,
    },
    Fetched {
        req: FetchId,
        body: Result<FetchBody, FetchError>,
    },
    /// A new attention cause: [`ServerMsg::AttentionRaised`].
    Attention {
        cause_id: String,
        session: SessionId,
        level: AttentionLevel,
        at_ms: i64,
        reason: Option<AttentionReason>,
    },
    /// An attention cause went: [`ServerMsg::AttentionCleared`].
    AttentionCleared {
        cause_id: String,
        session: SessionId,
        at_ms: i64,
    },
    DaemonReady,
    /// A connection attempt failed; told once per distinct error in a row,
    /// and again after a welcome, a refusal or a retry.
    ConnectFailed(String),
}

/// What a step of the core asks of its driver.
#[derive(Debug, Default)]
pub struct Effects {
    pub send: Vec<ClientMsg>,
    pub events: Vec<Event>,
    /// Close the connection.
    pub disconnect: bool,
}

#[derive(Debug)]
struct Mounted {
    topic: Topic,
    sub: Option<SubId>,
    /// The current subscription delivered a usable snapshot.
    synced: bool,
}

#[derive(Debug)]
pub struct ClientCore {
    config: Config,
    state: ConnState,
    daemon_ready: bool,
    next_handle: u32,
    next_sub: u32,
    next_fetch: u32,
    topics: BTreeMap<TopicHandle, Mounted>,
    by_sub: HashMap<SubId, TopicHandle>,
    pending: Vec<(ActionId, Action)>,
    fetches: HashSet<FetchId>,
}

impl ClientCore {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            state: ConnState::Disconnected,
            daemon_ready: false,
            next_handle: 0,
            next_sub: 0,
            next_fetch: 0,
            topics: BTreeMap::new(),
            by_sub: HashMap::new(),
            pending: Vec::new(),
            fetches: HashSet::new(),
        }
    }

    pub fn state(&self) -> &ConnState {
        &self.state
    }

    /// Whether chasmd accepts actions on the current connection.
    pub fn daemon_ready(&self) -> bool {
        self.is_welcomed() && self.daemon_ready
    }

    /// Actions not acknowledged yet, oldest first.
    pub fn pending(&self) -> &[(ActionId, Action)] {
        &self.pending
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn is_incompatible(&self) -> bool {
        matches!(self.state, ConnState::Incompatible(_))
    }

    /// A connection attempt starts.
    pub fn connecting(&mut self) -> Effects {
        let mut fx = Effects::default();
        self.set_state(ConnState::Connecting, &mut fx);
        fx
    }

    /// The socket is open: say hello.
    pub fn connected(&mut self) -> Effects {
        let mut fx = Effects::default();
        fx.send.push(self.config.hello());
        self.set_state(ConnState::Negotiating, &mut fx);
        fx
    }

    /// The connection is gone, or the attempt failed. Subscriptions and
    /// fetches end with it; pending actions stay.
    pub fn disconnected(&mut self) -> Effects {
        let mut fx = Effects::default();
        self.daemon_ready = false;
        self.by_sub.clear();
        for mounted in self.topics.values_mut() {
            mounted.sub = None;
            mounted.synced = false;
        }
        for req in self.fetches.drain() {
            fx.events.push(Event::Fetched {
                req,
                body: Err(FetchError::Internal {
                    message: "disconnected".into(),
                }),
            });
        }
        if !self.is_incompatible() {
            self.set_state(ConnState::Disconnected, &mut fx);
        }
        fx
    }

    /// Leaves [`ConnState::Incompatible`], so the driver connects again.
    pub fn retry(&mut self) -> Effects {
        let mut fx = Effects::default();
        if self.is_incompatible() {
            self.set_state(ConnState::Disconnected, &mut fx);
        }
        fx
    }

    pub fn on_msg(&mut self, msg: ServerMsg) -> Effects {
        let mut fx = Effects::default();
        let negotiating = self.state == ConnState::Negotiating;
        match msg {
            ServerMsg::Welcome {
                protocol,
                instance,
                build_id,
                build_seq,
                projection_epoch,
                phase,
            } => {
                if !negotiating {
                    fx.disconnect = true;
                    return fx;
                }
                if protocol != PROTOCOL {
                    self.set_state(
                        ConnState::Incompatible(Incompatible::Protocol(protocol)),
                        &mut fx,
                    );
                    fx.disconnect = true;
                    return fx;
                }
                self.daemon_ready = matches!(phase, DaemonPhase::Ready {});
                fx.events.push(Event::Welcome {
                    instance,
                    build_id,
                    build_seq,
                    projection_epoch,
                    phase,
                });
                self.set_state(ConnState::Synchronizing, &mut fx);
                let handles: Vec<_> = self.topics.keys().copied().collect();
                for handle in handles {
                    self.subscribe_handle(handle, &mut fx);
                }
                self.send_pending(&mut fx);
                self.check_synced(&mut fx);
            }
            ServerMsg::Refused { reason } => {
                self.set_state(
                    ConnState::Incompatible(Incompatible::Refused(reason)),
                    &mut fx,
                );
                fx.disconnect = true;
            }
            _ if negotiating => fx.disconnect = true,
            ServerMsg::Snapshot { sub, .. }
            | ServerMsg::Delta { sub, .. }
            | ServerMsg::PageAdded { sub, .. }
            | ServerMsg::Reset { sub, .. } => {
                // An epoch change ends the connection, whichever
                // subscription it names.
                if let ServerMsg::Reset {
                    reason: ResetReason::EpochChanged {},
                    ..
                } = msg
                {
                    fx.disconnect = true;
                    return fx;
                }
                let Some(&handle) = self.by_sub.get(&sub) else {
                    return fx;
                };
                if let Some(mounted) = self.topics.get_mut(&handle) {
                    match &msg {
                        ServerMsg::Snapshot { body, .. }
                            if !matches!(body, TopicSnapshot::Building { .. }) =>
                        {
                            mounted.synced = true;
                        }
                        ServerMsg::Reset { .. } => mounted.synced = false,
                        _ => {}
                    }
                }
                fx.events.push(Event::Topic { handle, msg });
                self.check_synced(&mut fx);
            }
            ServerMsg::Ack { action_id, result } => {
                let Some(ix) = self.pending.iter().position(|(id, _)| *id == action_id) else {
                    return fx;
                };
                if let ActResult::Rejected {
                    reason: Rejection::NotReady {},
                } = result
                {
                    // Sent again on `DaemonReady`.
                    self.daemon_ready = false;
                    return fx;
                }
                self.pending.remove(ix);
                fx.events.push(Event::Ack { action_id, result });
            }
            ServerMsg::FetchResult { req, body } => {
                if self.fetches.remove(&req) {
                    fx.events.push(Event::Fetched { req, body });
                }
            }
            ServerMsg::AttentionRaised {
                cause_id,
                session,
                level,
                at_ms,
                reason,
            } => fx.events.push(Event::Attention {
                cause_id,
                session,
                level,
                at_ms,
                reason,
            }),
            ServerMsg::AttentionCleared {
                cause_id,
                session,
                at_ms,
            } => fx.events.push(Event::AttentionCleared {
                cause_id,
                session,
                at_ms,
            }),
            // Ctl's requests aren't made through the core.
            ServerMsg::CtlResult { .. } => {}
            ServerMsg::DaemonReady {} => {
                let was_ready = self.daemon_ready;
                self.daemon_ready = true;
                fx.events.push(Event::DaemonReady);
                if !was_ready {
                    self.send_pending(&mut fx);
                }
            }
        }
        fx
    }

    /// A verified frame that didn't decode, such as a message with an op
    /// this build doesn't know: resubscribe its topic. Anything else closes
    /// the connection.
    pub fn on_undecodable(&mut self, routing: Option<Routing>) -> Effects {
        match routing {
            Some(
                Routing::Snapshot { sub } | Routing::Delta { sub } | Routing::PageAdded { sub },
            ) => match self.by_sub.get(&sub) {
                Some(&handle) => self.resync(handle, sub),
                None => Effects::default(),
            },
            _ => Effects {
                disconnect: true,
                ..Effects::default()
            },
        }
    }

    /// Subscribes `topic` now, if connected, and on every connection after.
    /// The consumer tracks the handle in its store before applying the
    /// returned events.
    pub fn subscribe(&mut self, topic: Topic) -> (TopicHandle, Effects) {
        let handle = TopicHandle(self.next_handle);
        self.next_handle += 1;
        self.topics.insert(
            handle,
            Mounted {
                topic,
                sub: None,
                synced: false,
            },
        );
        let mut fx = Effects::default();
        if self.is_welcomed() {
            self.subscribe_handle(handle, &mut fx);
        }
        (handle, fx)
    }

    pub fn unsubscribe(&mut self, handle: TopicHandle) -> Effects {
        let mut fx = Effects::default();
        if let Some(mounted) = self.topics.remove(&handle)
            && let Some(sub) = mounted.sub
        {
            self.by_sub.remove(&sub);
            fx.send.push(ClientMsg::Unsubscribe { sub });
        }
        self.check_synced(&mut fx);
        fx
    }

    /// Replaces the handle's subscription `sub` with a fresh one, after its
    /// view desynced. Does nothing if `sub` was replaced already, such as
    /// by a reconnect.
    pub fn resync(&mut self, handle: TopicHandle, sub: SubId) -> Effects {
        let mut fx = Effects::default();
        let Some(mounted) = self.topics.get_mut(&handle) else {
            return fx;
        };
        if mounted.sub != Some(sub) {
            return fx;
        }
        let Some(old) = mounted.sub.take() else {
            return fx;
        };
        mounted.synced = false;
        self.by_sub.remove(&old);
        fx.send.push(ClientMsg::Unsubscribe { sub: old });
        self.subscribe_handle(handle, &mut fx);
        fx
    }

    /// Asks for the page before `cursor` on the handle's subscription
    /// `sub`, if that is still current; the answer arrives as its
    /// `PageAdded`.
    pub fn load_older(&mut self, handle: TopicHandle, sub: SubId, cursor: PageCursor) -> Effects {
        let mut fx = Effects::default();
        if self.topics.get(&handle).and_then(|m| m.sub) == Some(sub) {
            fx.send.push(ClientMsg::LoadOlder { sub, cursor });
        }
        fx
    }

    /// Submits an action. It is sent once chasmd is ready, and again on
    /// every connection until acknowledged. Submitting a pending ID again
    /// does nothing. An action too large for a frame is rejected at once.
    pub fn act(&mut self, action_id: ActionId, action: Action) -> Effects {
        let mut fx = Effects::default();
        if self.pending.iter().any(|(id, _)| *id == action_id) {
            return fx;
        }
        let msg = ClientMsg::Act { action_id, action };
        if wire::encode(&msg).map_or(true, |p| p.len() > wire::MAX_FRAME_LEN as usize) {
            fx.events.push(Event::Ack {
                action_id,
                result: ActResult::Rejected {
                    reason: Rejection::Internal {
                        message: "the action is too large to send".into(),
                    },
                },
            });
            return fx;
        }
        let ClientMsg::Act { action, .. } = msg else {
            unreachable!()
        };
        if self.daemon_ready() {
            fx.send.push(ClientMsg::Act {
                action_id,
                action: action.clone(),
            });
        }
        self.pending.push((action_id, action));
        fx
    }

    /// Stops sending a pending action, such as one the user gave up on or
    /// resends under a new ID. Its `Ack`, if one still arrives, is
    /// dropped. Returns whether it was pending.
    pub fn discard(&mut self, action_id: ActionId) -> bool {
        let before = self.pending.len();
        self.pending.retain(|(id, _)| *id != action_id);
        self.pending.len() != before
    }

    /// Sends a fetch; while not connected it fails at once.
    pub fn fetch(&mut self, what: FetchReq) -> (FetchId, Effects) {
        let req = FetchId(self.next_fetch);
        self.next_fetch += 1;
        let mut fx = Effects::default();
        if self.is_welcomed() {
            self.fetches.insert(req);
            fx.send.push(ClientMsg::Fetch { req, what });
        } else {
            fx.events.push(Event::Fetched {
                req,
                body: Err(FetchError::Internal {
                    message: "disconnected".into(),
                }),
            });
        }
        (req, fx)
    }

    /// Tells chasmd a window became active; dropped while not connected.
    pub fn focused(&mut self) -> Effects {
        let mut fx = Effects::default();
        if self.is_welcomed() {
            fx.send.push(ClientMsg::Focused {});
        }
        fx
    }

    /// Whether chasmd welcomed the current connection.
    pub fn is_welcomed(&self) -> bool {
        matches!(self.state, ConnState::Synchronizing | ConnState::Ready)
    }

    fn set_state(&mut self, state: ConnState, fx: &mut Effects) {
        if self.state != state {
            self.state = state.clone();
            fx.events.push(Event::State(state));
        }
    }

    fn subscribe_handle(&mut self, handle: TopicHandle, fx: &mut Effects) {
        let sub = SubId(self.next_sub);
        self.next_sub += 1;
        let mounted = self.topics.get_mut(&handle).expect("mounted handle");
        mounted.sub = Some(sub);
        mounted.synced = false;
        self.by_sub.insert(sub, handle);
        fx.send.push(ClientMsg::Subscribe {
            sub,
            topic: mounted.topic.clone(),
        });
        fx.events.push(Event::Resubscribed { handle, sub });
    }

    fn send_pending(&mut self, fx: &mut Effects) {
        if !self.daemon_ready {
            return;
        }
        for (action_id, action) in &self.pending {
            fx.send.push(ClientMsg::Act {
                action_id: *action_id,
                action: action.clone(),
            });
        }
    }

    fn check_synced(&mut self, fx: &mut Effects) {
        if self.state == ConnState::Synchronizing && self.topics.values().all(|m| m.synced) {
            self.set_state(ConnState::Ready, fx);
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{DraftRev, SendMode};

    use super::*;

    fn core() -> ClientCore {
        ClientCore::new(Config {
            channel: "test".into(),
            kind: ClientKind::App,
            build_id: "b".into(),
            build_seq: 1,
        })
    }

    fn welcome(epoch: u64, phase: DaemonPhase) -> ServerMsg {
        ServerMsg::Welcome {
            protocol: PROTOCOL,
            instance: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
            build_id: "b".into(),
            build_seq: 1,
            projection_epoch: epoch,
            phase,
        }
    }

    fn id(n: u8) -> ActionId {
        format!("01ARZ3NDEKTSV4RRFFQ69G5FA{}", (b'0' + n) as char)
            .parse()
            .unwrap()
    }

    fn send(n: u8) -> Action {
        Action::Send {
            attachments: Vec::new(),
            session: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
            text: format!("prompt {n}"),
            mode: SendMode::Queue,
            consumes_draft_rev: Some(DraftRev(1)),
        }
    }

    fn acts(fx: &Effects) -> Vec<ActionId> {
        fx.send
            .iter()
            .filter_map(|m| match m {
                ClientMsg::Act { action_id, .. } => Some(*action_id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn resubscribes_with_fresh_ids_and_resends_pending_actions() {
        let mut c = core();
        let (h, fx) = c.subscribe(Topic::Index {});
        assert!(fx.send.is_empty());
        c.connected();
        let fx = c.on_msg(welcome(1, DaemonPhase::Ready {}));
        assert_eq!(
            fx.send,
            [ClientMsg::Subscribe {
                sub: SubId(0),
                topic: Topic::Index {}
            }]
        );
        assert_eq!(c.state(), &ConnState::Synchronizing);
        assert_eq!(acts(&c.act(id(1), send(1))), [id(1)]);
        let fx = c.on_msg(ServerMsg::Snapshot {
            sub: SubId(0),
            seq: 0,
            body: TopicSnapshot::Index { rows: vec![] },
        });
        assert!(fx.events.contains(&Event::State(ConnState::Ready)));

        // The ack is lost with the connection.
        c.disconnected();
        assert_eq!(acts(&c.act(id(2), send(2))), []);
        c.connected();
        let fx = c.on_msg(welcome(1, DaemonPhase::Ready {}));
        assert!(fx.events.contains(&Event::Resubscribed {
            handle: h,
            sub: SubId(1)
        }));
        assert_eq!(acts(&fx), [id(1), id(2)]);
        // A message for the old subscription is dropped.
        let fx = c.on_msg(ServerMsg::Delta {
            sub: SubId(0),
            seq: 1,
            ops: vec![],
        });
        assert!(fx.events.is_empty());
        let done = ActResult::Done {
            created: None,
            draft_rev: None,
        };
        let fx = c.on_msg(ServerMsg::Ack {
            action_id: id(1),
            result: done.clone(),
        });
        assert_eq!(fx.events.len(), 1);
        assert_eq!(c.pending().len(), 1);

        // A discarded action is no longer sent.
        assert!(c.discard(id(2)));
        c.disconnected();
        c.connected();
        assert_eq!(acts(&c.on_msg(welcome(1, DaemonPhase::Ready {}))), []);
    }

    #[test]
    fn a_reset_unsyncs_its_topic_and_oversized_actions_are_rejected() {
        let mut c = core();
        let (_, _) = c.subscribe(Topic::Index {});
        let (_, _) = c.subscribe(Topic::Index {});
        c.connected();
        c.on_msg(welcome(1, DaemonPhase::Ready {}));
        let snapshot = |sub, seq| ServerMsg::Snapshot {
            sub: SubId(sub),
            seq,
            body: TopicSnapshot::Index { rows: vec![] },
        };
        c.on_msg(snapshot(0, 0));
        c.on_msg(ServerMsg::Reset {
            sub: SubId(0),
            reason: ResetReason::SlowConsumer {},
        });
        c.on_msg(snapshot(1, 0));
        assert_eq!(c.state(), &ConnState::Synchronizing);
        c.on_msg(snapshot(0, 1));
        assert_eq!(c.state(), &ConnState::Ready);

        let huge = Action::Send {
            attachments: Vec::new(),
            session: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
            text: "x".repeat(wire::MAX_FRAME_LEN as usize),
            mode: SendMode::Queue,
            consumes_draft_rev: None,
        };
        let fx = c.act(id(1), huge);
        assert!(fx.send.is_empty());
        assert!(matches!(
            fx.events[..],
            [Event::Ack {
                result: ActResult::Rejected { .. },
                ..
            }]
        ));
        assert!(c.pending().is_empty());
    }

    #[test]
    fn actions_wait_for_daemon_ready() {
        let mut c = core();
        c.connected();
        c.on_msg(welcome(1, DaemonPhase::Recovering { done: 0, total: 1 }));
        assert_eq!(c.state(), &ConnState::Ready);
        assert_eq!(acts(&c.act(id(1), send(1))), []);
        assert_eq!(acts(&c.on_msg(ServerMsg::DaemonReady {})), [id(1)]);
        let fx = c.on_msg(ServerMsg::Ack {
            action_id: id(1),
            result: ActResult::Rejected {
                reason: Rejection::NotReady {},
            },
        });
        assert!(fx.events.is_empty());
        assert_eq!(acts(&c.on_msg(ServerMsg::DaemonReady {})), [id(1)]);
    }

    #[test]
    fn refusal_and_foreign_protocol_are_incompatible() {
        let mut c = core();
        c.connected();
        let fx = c.on_msg(ServerMsg::Refused {
            reason: Refusal::UiLocked {},
        });
        assert!(fx.disconnect);
        c.disconnected();
        assert!(c.is_incompatible());
        c.retry();
        c.connected();
        let ServerMsg::Welcome {
            instance,
            build_id,
            build_seq,
            projection_epoch,
            phase,
            ..
        } = welcome(1, DaemonPhase::Ready {})
        else {
            unreachable!()
        };
        let fx = c.on_msg(ServerMsg::Welcome {
            protocol: PROTOCOL + 1,
            instance,
            build_id,
            build_seq,
            projection_epoch,
            phase,
        });
        assert!(fx.disconnect);
        assert_eq!(
            c.state(),
            &ConnState::Incompatible(Incompatible::Protocol(PROTOCOL + 1))
        );
    }

    #[test]
    fn epoch_reset_reconnects_and_undecodable_delta_resyncs() {
        let mut c = core();
        let (h, _) = c.subscribe(Topic::Index {});
        c.connected();
        c.on_msg(welcome(1, DaemonPhase::Ready {}));
        // A resync of a replaced subscription does nothing.
        assert!(c.resync(h, SubId(9)).send.is_empty());
        let fx = c.on_undecodable(Some(Routing::Delta { sub: SubId(0) }));
        assert_eq!(
            fx.send,
            [
                ClientMsg::Unsubscribe { sub: SubId(0) },
                ClientMsg::Subscribe {
                    sub: SubId(1),
                    topic: Topic::Index {}
                }
            ]
        );
        assert_eq!(
            fx.events,
            [Event::Resubscribed {
                handle: h,
                sub: SubId(1)
            }]
        );
        // Even for a subscription the consumer replaced meanwhile.
        let fx = c.on_msg(ServerMsg::Reset {
            sub: SubId(0),
            reason: ResetReason::EpochChanged {},
        });
        assert!(fx.disconnect);
        assert!(c.on_undecodable(None).disconnect);
    }
}
