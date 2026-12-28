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
//!   action pending, to be sent again on the next `DaemonReady`; it doesn't
//!   change whether chasmd is ready, which only its phase does.
//! - A handle whose view desyncs is unsubscribed at once and subscribed
//!   again: at once the first time, then after a delay that doubles with
//!   each desync that follows its resubscribe within [`RESYNC_HEALTHY`],
//!   up to [`RESYNC_MAX`]. So a snapshot the consumer keeps rejecting is
//!   asked for again at most every [`RESYNC_MAX`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use chasm_model::status_bar::Focus;
use chasm_model::{ActionId, InstanceId, SessionId, TerminalId};
use chasm_protocol::wire::{self, Routing};
use chasm_protocol::{
    ActResult, Action, AttentionReason, ClientKind, ClientMsg, DaemonPhase, FetchBody, FetchError,
    FetchId, FetchReq, PROTOCOL, PageCursor, Refusal, Rejection, ServerMsg, SubId, Topic,
    TopicSnapshot, WorktreeRef,
};

/// The delay before a second resubscribe in a row; it doubles for each
/// one after.
pub const RESYNC_MIN: Duration = Duration::from_millis(250);
/// The longest delay before a resubscribe.
pub const RESYNC_MAX: Duration = Duration::from_secs(10);
/// A resubscribe that lasts this long before its view desyncs again
/// worked: the next one goes at once.
pub const RESYNC_HEALTHY: Duration = Duration::from_secs(30);

/// What chasmd is asked to sample often: the jobs of some worktrees, or of
/// every one, and the ports of chasm's jobs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobsWatch {
    /// The worktrees whose jobs are sampled often.
    pub worktrees: Vec<WorktreeRef>,
    /// Every worktree's jobs are sampled often, whatever `worktrees` says.
    pub all_worktrees: bool,
    /// The ports of chasm's jobs are read often.
    pub ports: bool,
}

impl JobsWatch {
    /// Whether nothing is sampled often.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn msg(&self) -> ClientMsg {
        ClientMsg::WatchJobs {
            worktrees: self.worktrees.clone(),
            all: self.all_worktrees,
            ports: self.ports,
        }
    }
}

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
    /// chasmd exited too often and the connector stopped starting it until
    /// [`ClientCore::retry`]. The driver still connects to a chasmd started
    /// by someone else.
    CrashLoop {
        detail: String,
    },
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

/// Why a remote host's identity failed verification before replaying pending
/// actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityMismatch {
    HostKeyChanged { destination: String, detail: String },
    StoreChanged { expected: String, actual: String },
    ChannelChanged { expected: String, actual: String },
    MissingStoreId,
}

impl std::fmt::Display for IdentityMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HostKeyChanged {
                destination,
                detail,
            } => write!(
                f,
                "SSH host key changed for {destination}: {detail}; re-pair this server before reconnecting"
            ),
            Self::StoreChanged { expected, actual } => write!(
                f,
                "remote store identity changed (expected {expected}, got {actual}); re-pair this server before replaying pending actions"
            ),
            Self::ChannelChanged { expected, actual } => write!(
                f,
                "remote channel changed (expected {expected}, got {actual}); re-pair this server before replaying pending actions"
            ),
            Self::MissingStoreId => f.write_str(
                "remote daemon did not report a store identity; re-pair or upgrade the server",
            ),
        }
    }
}

/// What the consumer hears.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    OpenBrowser(chasm_protocol::OpenBrowser),
    /// An agent's browser call, to answer with
    /// [`ClientCore::browser_reply`].
    BrowserCall {
        call: u64,
        request: chasm_protocol::BrowserCall,
    },
    /// Nobody waits for the answer to this [`Self::BrowserCall`] any more.
    BrowserCallEnded {
        call: u64,
    },
    /// [`ServerMsg::MachineCall`].
    MachineCall(Box<chasm_protocol::MachineCall>),
    State(ConnState),
    /// A remote host's identity changed (host key, store ID, or channel).
    /// Automatic retries stop and pending actions are held until deliberate
    /// re-pairing or [`ClientCore::retry`].
    IdentityChanged(IdentityMismatch),
    Welcome {
        instance: InstanceId,
        build_id: String,
        build_seq: u64,
        projection_epoch: u64,
        phase: DaemonPhase,
        store_id: String,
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
    MergeWaiting {
        action_id: ActionId,
        into: String,
        ahead: usize,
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
        at_ms: i64,
        reason: Option<AttentionReason>,
    },
    /// An attention cause went: [`ServerMsg::AttentionCleared`].
    AttentionCleared {
        cause_id: String,
        session: SessionId,
        at_ms: i64,
    },
    /// A program in a terminal asked for a desktop notification:
    /// [`ServerMsg::TerminalNotice`].
    TerminalNotice {
        terminal: TerminalId,
        title: String,
        body: String,
    },
    DaemonReady,
    /// [`ServerMsg::WorktreeRemoved`].
    WorktreeRemoved {
        worktree: WorktreeRef,
        branch: String,
        pr: u64,
        pr_url: String,
        snapshot: String,
    },
    /// A connection attempt failed; told once per distinct error in a row,
    /// and again after a welcome, a refusal or a retry.
    ConnectFailed(String),
    /// Another app's connection holds the UI lock, which may be this
    /// client's own last one: the client tries again until it is let go or
    /// the refusal stands. Told at each such attempt, before it ends.
    Locked,
    /// chasmd isn't up yet and is starting; told once until an attempt
    /// comes to something else.
    DaemonStarting,
    /// Whether the client is replacing an older chasmd that refused it: it
    /// waits for that one to exit.
    Replacing(bool),
}

/// What a step of the core asks of its driver.
#[derive(Debug, Default)]
pub struct Effects {
    pub send: Vec<ClientMsg>,
    pub events: Vec<Event>,
    /// Close the connection.
    pub disconnect: bool,
    /// A resubscribe is due later: see [`ClientCore::next_resync`].
    pub resync_later: bool,
}

#[derive(Debug)]
struct Mounted {
    topic: Topic,
    sub: Option<SubId>,
    /// The current subscription delivered a usable snapshot.
    synced: bool,
    /// Resubscribes after a desync in a row, each soon after the last.
    resyncs: u32,
    /// When the latest resubscribe after a desync was sent.
    resynced_at: Option<Instant>,
    /// When `sub`, announced after a desync but not sent yet, is
    /// subscribed.
    resync_at: Option<Instant>,
}

#[derive(Debug)]
pub struct ClientCore {
    config: Config,
    state: ConnState,
    identity_mismatch: Option<IdentityMismatch>,
    daemon_ready: bool,
    next_handle: u32,
    next_sub: u32,
    next_fetch: u32,
    topics: BTreeMap<TopicHandle, Mounted>,
    by_sub: HashMap<SubId, TopicHandle>,
    pending: Vec<(ActionId, Action)>,
    fetches: HashSet<FetchId>,
    /// What chasmd is to sample often; sent again on every connection.
    watch: JobsWatch,
    /// What [`Self::showing`] last said, sent again on each welcome.
    showing: Option<Showing>,
    /// What [`Self::status_focus`] last said, sent again on each welcome.
    status_focus: Option<Focus>,
    /// The browser calls this connection's chasmd waits on, by the number
    /// [`Event::BrowserCall`] gave each, which no other call shares; a
    /// chasmd numbers its own calls afresh.
    browser_calls: HashMap<u64, u64>,
    next_browser_call: u64,
}

impl ClientCore {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            state: ConnState::Disconnected,
            identity_mismatch: None,
            daemon_ready: false,
            next_handle: 0,
            next_sub: 0,
            next_fetch: 0,
            topics: BTreeMap::new(),
            by_sub: HashMap::new(),
            pending: Vec::new(),
            fetches: HashSet::new(),
            watch: JobsWatch::default(),
            showing: None,
            status_focus: None,
            browser_calls: HashMap::new(),
            next_browser_call: 0,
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

    pub fn identity_mismatch(&self) -> Option<&IdentityMismatch> {
        self.identity_mismatch.as_ref()
    }

    /// Whether automatic reconnects are stopped until [`Self::retry`] or
    /// re-pairing.
    pub fn is_blocked(&self) -> bool {
        self.is_incompatible() || self.identity_mismatch.is_some()
    }

    /// Records a verified identity change, holds pending actions untouched,
    /// and stops automatic retries until explicit re-pairing / retry.
    pub fn identity_changed(&mut self, mismatch: IdentityMismatch) -> Effects {
        let mut fx = self.disconnect_to(ConnState::Disconnected);
        self.identity_mismatch = Some(mismatch.clone());
        fx.events.push(Event::IdentityChanged(mismatch));
        fx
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
        self.disconnect_to(ConnState::Disconnected)
    }

    /// Like [`Self::disconnected`], but the connector stopped starting
    /// chasmd after repeated exits until [`Self::retry`].
    pub fn crash_loop(&mut self, detail: String) -> Effects {
        self.disconnect_to(ConnState::CrashLoop { detail })
    }

    fn disconnect_to(&mut self, next: ConnState) -> Effects {
        let mut fx = Effects::default();
        self.daemon_ready = false;
        self.by_sub.clear();
        self.browser_calls.clear();
        for mounted in self.topics.values_mut() {
            mounted.sub = None;
            mounted.synced = false;
            // The next welcome subscribes every handle, and a desync on
            // the new connection starts a new streak.
            mounted.resync_at = None;
            mounted.resyncs = 0;
            mounted.resynced_at = None;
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
            self.set_state(next, &mut fx);
        }
        fx
    }

    /// Leaves [`ConnState::Incompatible`], [`ConnState::CrashLoop`], or an
    /// identity-mismatch stop so the driver connects again.
    pub fn retry(&mut self) -> Effects {
        let mut fx = Effects::default();
        self.identity_mismatch = None;
        if matches!(
            self.state,
            ConnState::Incompatible(_) | ConnState::CrashLoop { .. }
        ) {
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
                store_id,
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
                    store_id,
                });
                self.set_state(ConnState::Synchronizing, &mut fx);
                let handles: Vec<_> = self.topics.keys().copied().collect();
                for handle in handles {
                    self.subscribe_handle(handle, &mut fx);
                }
                if self.watch != JobsWatch::default() {
                    fx.send.push(self.watch.msg());
                }
                if let Some(showing) = &self.showing {
                    fx.send.push(showing.msg());
                }
                if let Some(focus) = self.status_focus.clone() {
                    fx.send.push(ClientMsg::StatusFocus { focus });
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
            ServerMsg::MergeWaiting {
                action_id,
                into,
                ahead,
            } => {
                fx.events.push(Event::MergeWaiting {
                    action_id,
                    into,
                    ahead,
                });
            }
            ServerMsg::Ack { action_id, result } => {
                let Some(ix) = self.pending.iter().position(|(id, _)| *id == action_id) else {
                    return fx;
                };
                if let ActResult::Rejected {
                    reason: Rejection::NotReady {},
                } = result
                {
                    // Kept, and sent again on `DaemonReady`. Whether
                    // chasmd accepts actions is what its phase says, not
                    // one action's answer.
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
                at_ms,
                reason,
            } => fx.events.push(Event::Attention {
                cause_id,
                session,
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
            ServerMsg::TerminalNotice {
                terminal,
                title,
                body,
            } => fx.events.push(Event::TerminalNotice {
                terminal,
                title,
                body,
            }),
            ServerMsg::OpenBrowser(mut open) => {
                open.call = open.call.map(|call| self.browser_call(call));
                fx.events.push(Event::OpenBrowser(open))
            }
            ServerMsg::MachineCall(call) => fx.events.push(Event::MachineCall(call)),
            ServerMsg::BrowserCall { call, request } => {
                let call = self.browser_call(call);
                fx.events.push(Event::BrowserCall { call, request })
            }
            ServerMsg::BrowserCallEnded { call: theirs } => {
                let ours = (self.browser_calls.iter())
                    .find_map(|(&ours, &call)| (call == theirs).then_some(ours));
                if let Some(call) = ours {
                    self.browser_calls.remove(&call);
                    fx.events.push(Event::BrowserCallEnded { call })
                }
            }
            ServerMsg::WorktreeRemoved {
                worktree,
                branch,
                pr,
                pr_url,
                snapshot,
            } => fx.events.push(Event::WorktreeRemoved {
                worktree,
                branch,
                pr,
                pr_url,
                snapshot,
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
    pub fn on_undecodable(&mut self, routing: Option<Routing>, now: Instant) -> Effects {
        match routing {
            Some(
                Routing::Snapshot { sub } | Routing::Delta { sub } | Routing::PageAdded { sub },
            ) => match self.by_sub.get(&sub) {
                Some(&handle) => self.resync(handle, sub, now),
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
                resyncs: 0,
                resynced_at: None,
                resync_at: None,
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
            // One waiting to be subscribed was never sent.
            if mounted.resync_at.is_none() {
                fx.send.push(ClientMsg::Unsubscribe { sub });
            }
        }
        self.check_synced(&mut fx);
        fx
    }

    /// Replaces the handle's subscription `sub` with a fresh one, after its
    /// view desynced at `now`: `sub` ends at once and the fresh one is
    /// announced at once, but after desyncs in a row it is only subscribed
    /// once [`Self::resync_due`] says so. Does nothing if `sub` was replaced
    /// already, such as by a reconnect.
    pub fn resync(&mut self, handle: TopicHandle, sub: SubId, now: Instant) -> Effects {
        let mut fx = Effects::default();
        let Some(mounted) = self.topics.get_mut(&handle) else {
            return fx;
        };
        if mounted.sub != Some(sub) || mounted.resync_at.is_some() {
            return fx;
        }
        self.by_sub.remove(&sub);
        fx.send.push(ClientMsg::Unsubscribe { sub });
        if mounted
            .resynced_at
            .is_none_or(|at| now.saturating_duration_since(at) >= RESYNC_HEALTHY)
        {
            mounted.resyncs = 0;
        }
        let delay = resync_delay(mounted.resyncs);
        mounted.resyncs = mounted.resyncs.saturating_add(1);
        if delay.is_zero() {
            mounted.resynced_at = Some(now);
            self.subscribe_handle(handle, &mut fx);
        } else {
            self.assign_sub(handle, &mut fx);
            let mounted = self.topics.get_mut(&handle).expect("mounted handle");
            mounted.resync_at = Some(now + delay);
            fx.resync_later = true;
        }
        fx
    }

    /// When the next delayed resubscribe is due.
    pub fn next_resync(&self) -> Option<Instant> {
        self.topics.values().filter_map(|m| m.resync_at).min()
    }

    /// Subscribes the handles whose delayed resubscribe is due.
    pub fn resync_due(&mut self, now: Instant) -> Effects {
        let mut fx = Effects::default();
        let welcomed = self.is_welcomed();
        for mounted in self.topics.values_mut() {
            if mounted.resync_at.is_none_or(|at| at > now) {
                continue;
            }
            mounted.resync_at = None;
            mounted.resynced_at = Some(now);
            if welcomed && let Some(sub) = mounted.sub {
                fx.send.push(ClientMsg::Subscribe {
                    sub,
                    topic: mounted.topic.clone(),
                });
            }
        }
        fx
    }

    /// Asks for the page before `cursor` on the handle's subscription
    /// `sub`, if that is still current; the answer arrives as its
    /// `PageAdded`.
    pub fn load_older(
        &mut self,
        handle: TopicHandle,
        sub: SubId,
        cursor: PageCursor,
        until: Option<chasm_protocol::TimelinePos>,
    ) -> Effects {
        let mut fx = Effects::default();
        if self
            .topics
            .get(&handle)
            .is_some_and(|m| m.sub == Some(sub) && m.resync_at.is_none())
        {
            fx.send.push(ClientMsg::LoadOlder { sub, cursor, until });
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
        let msg = ClientMsg::Act {
            action_id,
            action: action.clone(),
        };
        if wire::encoded_len(&msg).map_or(true, |len| len > wire::MAX_FRAME_LEN as usize) {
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
        if self.daemon_ready() {
            fx.send.push(msg);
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

    /// The number the app knows chasmd's browser call `call` by, which no
    /// other call has, on any connection.
    fn browser_call(&mut self, call: u64) -> u64 {
        self.next_browser_call += 1;
        self.browser_calls.insert(self.next_browser_call, call);
        self.next_browser_call
    }

    /// Answers a [`Event::MachineCall`]. chasmd ignores an answer nobody
    /// waits for.
    pub fn machine_reply(
        &mut self,
        id: ActionId,
        result: Result<chasm_protocol::MachineAnswer, String>,
    ) -> Effects {
        let mut fx = Effects::default();
        if self.is_welcomed() {
            let result = Box::new(result);
            fx.send.push(ClientMsg::MachineReply { id, result });
        }
        fx
    }

    /// Answers browser call `call`, once, on the connection it came on;
    /// chasmd forgets the calls of a connection that closed.
    pub fn browser_reply(
        &mut self,
        call: u64,
        result: Result<chasm_protocol::BrowserReply, String>,
    ) -> Effects {
        let mut fx = Effects::default();
        if self.is_welcomed()
            && let Some(call) = self.browser_calls.remove(&call)
        {
            fx.send.push(ClientMsg::BrowserReply { call, result });
        }
        fx
    }

    /// Has chasmd sample what `watch` names often, on this connection and
    /// those after it, until the next call.
    pub fn watch_jobs(&mut self, watch: JobsWatch) -> Effects {
        let mut fx = Effects::default();
        if self.watch == watch {
            return fx;
        }
        self.watch = watch;
        if self.is_welcomed() {
            fx.send.push(self.watch.msg());
        }
        fx
    }

    /// Tells chasmd what the app shows, on this connection and those after
    /// it, until the next call.
    pub fn showing(&mut self, showing: Showing) -> Effects {
        let mut fx = Effects::default();
        if self.showing.as_ref() == Some(&showing) {
            return fx;
        }
        if self.is_welcomed() {
            fx.send.push(showing.msg());
        }
        self.showing = Some(showing);
        fx
    }

    /// Tells chasmd where the user is, on this connection and those after
    /// it, until the next call.
    pub fn status_focus(&mut self, focus: Focus) -> Effects {
        let mut fx = Effects::default();
        if self.status_focus.as_ref() == Some(&focus) {
            return fx;
        }
        self.status_focus = Some(focus.clone());
        if self.is_welcomed() {
            fx.send.push(ClientMsg::StatusFocus { focus });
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
        let sub = self.assign_sub(handle, fx);
        let topic = self.topics[&handle].topic.clone();
        fx.send.push(ClientMsg::Subscribe { sub, topic });
    }

    /// Gives the handle a fresh subscription ID and announces it; the
    /// caller sends its `Subscribe`.
    fn assign_sub(&mut self, handle: TopicHandle, fx: &mut Effects) -> SubId {
        let sub = SubId(self.next_sub);
        self.next_sub += 1;
        let mounted = self.topics.get_mut(&handle).expect("mounted handle");
        // A delayed resubscribe pending is this one.
        mounted.resync_at = None;
        mounted.sub = Some(sub);
        mounted.synced = false;
        self.by_sub.insert(sub, handle);
        fx.events.push(Event::Resubscribed { handle, sub });
        sub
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
        // Jobs are sampled on their own schedule: the first sample, slow
        // while chasmd recovers, holds nothing else up. Nor do the user's
        // status bar items, which nothing else depends on, or devices, which
        // the system's simulators may keep waiting.
        if self.state == ConnState::Synchronizing
            && self.topics.values().all(|m| {
                m.synced
                    || matches!(
                        m.topic,
                        Topic::Jobs {} | Topic::StatusBar {} | Topic::Devices {}
                    )
            })
        {
            self.set_state(ConnState::Ready, fx);
        }
    }
}

/// The delay before resubscribing after `resyncs` resubscribes in a row.
fn resync_delay(resyncs: u32) -> Duration {
    match resyncs {
        0 => Duration::ZERO,
        n => RESYNC_MIN
            .saturating_mul(1 << (n - 1).min(16))
            .min(RESYNC_MAX),
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{DraftRev, ResetReason, SendMode, TimelinePos};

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
            store_id: "0123456789abcdef0123456789abcdef".into(),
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
            from: None,
            no_report: false,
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
    fn secret_answers_are_never_replayed() {
        use chasm_protocol::secret::{Answer, Request};
        let mut c = core();
        c.connected();
        c.on_msg(welcome(1, DaemonPhase::Ready {}));
        let (req, fx) = c.fetch(FetchReq::Secret {
            session: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
            request: Request::Provide {
                id: "example".into(),
                answer: Answer::try_from("synthetic".to_owned()).unwrap(),
            },
        });
        assert_eq!(fx.send.len(), 1);
        assert!(
            c.disconnected()
                .events
                .iter()
                .any(|e| matches!(e,Event::Fetched{req:r,body:Err(_)} if *r==req))
        );
        c.connected();
        assert!(c.on_msg(welcome(1, DaemonPhase::Ready {})).send.is_empty());
    }

    #[test]
    fn a_jobs_watch_is_sent_on_every_connection_until_changed() {
        let mut c = core();
        let wt = WorktreeRef {
            project: chasm_protocol::ProjectId("/code/web".into()),
            path: "/code/web".into(),
        };
        let watch_of = |wt: &WorktreeRef| JobsWatch {
            worktrees: vec![wt.clone()],
            all_worktrees: false,
            ports: true,
        };
        // Kept while disconnected, sent once welcomed.
        assert!(c.watch_jobs(watch_of(&wt)).send.is_empty());
        c.connected();
        let watch = ClientMsg::WatchJobs {
            worktrees: vec![wt.clone()],
            all: false,
            ports: true,
        };
        assert_eq!(
            c.on_msg(welcome(1, DaemonPhase::Ready {})).send,
            std::slice::from_ref(&watch)
        );
        assert!(c.watch_jobs(watch_of(&wt)).send.is_empty(), "unchanged");
        c.disconnected();
        c.connected();
        assert_eq!(c.on_msg(welcome(1, DaemonPhase::Ready {})).send, [watch]);
        let none = ClientMsg::WatchJobs {
            worktrees: vec![],
            all: false,
            ports: false,
        };
        assert_eq!(c.watch_jobs(JobsWatch::default()).send, [none]);
        c.disconnected();
        c.connected();
        assert!(c.on_msg(welcome(1, DaemonPhase::Ready {})).send.is_empty());
    }

    #[test]
    fn the_focus_is_told_as_it_changes_and_again_on_each_connection() {
        let mut c = core();
        let focus = |project: &str| Focus {
            project: Some(project.to_owned()),
            ..Focus::default()
        };
        let told = |focus| [ClientMsg::StatusFocus { focus }];
        assert!(c.status_focus(focus("a")).send.is_empty());
        c.connected();
        let fx = c.on_msg(welcome(1, DaemonPhase::Ready {}));
        assert_eq!(fx.send, told(focus("a")));
        assert!(c.status_focus(focus("a")).send.is_empty(), "unchanged");
        assert_eq!(c.status_focus(focus("b")).send, told(focus("b")));
        c.disconnected();
        c.connected();
        let fx = c.on_msg(welcome(1, DaemonPhase::Ready {}));
        assert_eq!(fx.send, told(focus("b")));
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
            from: None,
            no_report: false,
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
        assert_eq!(c.pending().len(), 1);
    }

    #[test]
    fn a_not_ready_answer_doesnt_stop_later_actions() {
        let mut c = core();
        c.connected();
        c.on_msg(welcome(1, DaemonPhase::Ready {}));
        assert_eq!(acts(&c.act(id(1), send(1))), [id(1)]);
        let fx = c.on_msg(ServerMsg::Ack {
            action_id: id(1),
            result: ActResult::Rejected {
                reason: Rejection::NotReady {},
            },
        });
        assert!(fx.events.is_empty());
        assert!(c.daemon_ready());
        assert_eq!(acts(&c.act(id(2), send(2))), [id(2)]);
    }

    #[test]
    fn a_browser_call_is_answered_once_on_its_own_connection() {
        let mut c = core();
        let call = |c: &mut ClientCore, n| {
            let fx = c.on_msg(ServerMsg::BrowserCall {
                call: n,
                request: chasm_protocol::BrowserCall {
                    session: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
                    command: chasm_protocol::BrowserCommand::Reload {},
                },
            });
            match fx.events[..] {
                [Event::BrowserCall { call, .. }] => call,
                _ => panic!("{:?}", fx.events),
            }
        };
        let reply = |text: &str| {
            Ok(chasm_protocol::BrowserReply {
                text: text.into(),
                ..Default::default()
            })
        };
        let sent = |fx: Effects| match &fx.send[..] {
            [] => None,
            [ClientMsg::BrowserReply { call, .. }] => Some(*call),
            other => panic!("{other:?}"),
        };
        c.connected();
        c.on_msg(welcome(1, DaemonPhase::Ready {}));
        let first = call(&mut c, 1);
        assert_eq!(sent(c.browser_reply(first, reply("first"))), Some(1));
        assert_eq!(sent(c.browser_reply(first, reply("again"))), None);
        // A call outlives its chasmd, and the next chasmd numbers its calls
        // from the start.
        let old = call(&mut c, 2);
        c.disconnected();
        c.connected();
        c.on_msg(welcome(2, DaemonPhase::Ready {}));
        let new = call(&mut c, 2);
        assert_eq!(sent(c.browser_reply(old, reply("late"))), None);
        assert_eq!(sent(c.browser_reply(new, reply("new"))), Some(2));
        // One whose caller left is known by the same number, and not
        // answered.
        let left = call(&mut c, 3);
        let ended = |c: &mut ClientCore| c.on_msg(ServerMsg::BrowserCallEnded { call: 3 }).events;
        assert_eq!(ended(&mut c), [Event::BrowserCallEnded { call: left }]);
        assert_eq!(sent(c.browser_reply(left, reply("late"))), None);
        assert!(ended(&mut c).is_empty());
    }

    #[test]
    fn a_request_to_open_a_browser_is_answered_as_a_call_is() {
        let mut c = core();
        c.connected();
        c.on_msg(welcome(1, DaemonPhase::Ready {}));
        let mut open = |call| {
            let fx = c.on_msg(ServerMsg::OpenBrowser(chasm_protocol::OpenBrowser {
                session: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
                split: None,
                url: None,
                call,
            }));
            match &fx.events[..] {
                [Event::OpenBrowser(open)] => open.call,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(open(None), None);
        let ours = open(Some(9)).unwrap();
        let sent = c.browser_reply(ours, Ok(Default::default())).send;
        assert!(matches!(
            sent[..],
            [ClientMsg::BrowserReply { call: 9, .. }]
        ));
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
            store_id,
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
            store_id,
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
        let now = Instant::now();
        assert!(c.resync(h, SubId(9), now).send.is_empty());
        let fx = c.on_undecodable(Some(Routing::Delta { sub: SubId(0) }), now);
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
        assert!(c.on_undecodable(None, now).disconnect);
    }

    #[test]
    fn repeated_desyncs_resubscribe_with_a_capped_backoff() {
        let mut c = core();
        let (h, _) = c.subscribe(Topic::Index {});
        let (other, _) = c.subscribe(Topic::Workspace {});
        c.connected();
        c.on_msg(welcome(1, DaemonPhase::Ready {}));
        let t0 = Instant::now();
        let mut sub = SubId(0);
        let subscribed = |fx: &Effects| {
            fx.send.iter().find_map(|m| match m {
                ClientMsg::Subscribe { sub, .. } => Some(*sub),
                _ => None,
            })
        };
        // The first desync resubscribes at once.
        let fx = c.resync(h, sub, t0);
        assert_eq!(fx.send[0], ClientMsg::Unsubscribe { sub });
        sub = subscribed(&fx).expect("resubscribed at once");
        assert!(!fx.resync_later);
        // Each rejected snapshot after waits twice as long, up to the cap.
        let mut now = t0;
        let mut delays = Vec::new();
        for _ in 0..9 {
            let fx = c.resync(h, sub, now);
            assert_eq!(fx.send, [ClientMsg::Unsubscribe { sub }]);
            assert!(fx.resync_later);
            // The fresh subscription is announced at once, so the store
            // stops showing the view as current, but not sent yet.
            let [Event::Resubscribed { handle, sub: next }] = fx.events[..] else {
                panic!("{:?}", fx.events);
            };
            assert_eq!(handle, h);
            // Another report about the ended subscription changes nothing,
            // nor one about the fresh one before it is sent.
            assert!(c.resync(h, sub, now).send.is_empty());
            assert!(c.resync(h, next, now).send.is_empty());
            assert!(
                c.load_older(
                    h,
                    next,
                    PageCursor {
                        epoch: 1,
                        before: TimelinePos(1)
                    },
                    None,
                )
                .send
                .is_empty()
            );
            let due = c.next_resync().unwrap();
            assert!(subscribed(&c.resync_due(due - Duration::from_millis(1))).is_none());
            delays.push(due - now);
            now = due;
            let fx = c.resync_due(now);
            assert_eq!(subscribed(&fx), Some(next), "resubscribed when due");
            assert!(fx.events.is_empty());
            sub = next;
            assert_eq!(c.next_resync(), None);
        }
        let ms: Vec<_> = delays.iter().map(Duration::as_millis).collect();
        assert_eq!(
            ms,
            [250, 500, 1000, 2000, 4000, 8000, 10_000, 10_000, 10_000]
        );
        // Other handles keep their subscription meanwhile.
        assert!(c.by_sub.values().any(|&x| x == other));
        // A resubscribe that lasted resets the backoff.
        let later = now + RESYNC_HEALTHY;
        let fx = c.resync(h, sub, later);
        assert!(subscribed(&fx).is_some());
        // A disconnect drops a pending resubscribe, the welcome does it,
        // and the streak starts again.
        let sub = subscribed(&fx).unwrap();
        assert!(c.resync(h, sub, later).resync_later);
        c.disconnected();
        assert_eq!(c.next_resync(), None);
        c.connected();
        let fx = c.on_msg(welcome(1, DaemonPhase::Ready {}));
        let sub = fx
            .send
            .iter()
            .find_map(|m| match m {
                ClientMsg::Subscribe {
                    sub,
                    topic: Topic::Index {},
                } => Some(*sub),
                _ => None,
            })
            .unwrap();
        assert!(subscribed(&c.resync(h, sub, later)).is_some());
        // Ending a handle whose resubscribe waits sends nothing for it.
        let sub = c.topics[&h].sub.unwrap();
        assert!(c.resync(h, sub, later).resync_later);
        assert!(c.unsubscribe(h).send.is_empty());
        assert_eq!(c.next_resync(), None);
    }
}

/// What an app shows: see [`ClientMsg::Showing`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Showing {
    pub worktrees: Vec<WorktreeRef>,
    pub sessions: Vec<chasm_model::SessionId>,
    pub terminals: Vec<chasm_model::TerminalId>,
}

impl Showing {
    fn msg(&self) -> ClientMsg {
        ClientMsg::Showing {
            worktrees: self.worktrees.clone(),
            sessions: self.sessions.clone(),
            terminals: self.terminals.clone(),
        }
    }
}
