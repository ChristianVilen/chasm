//! `chasm ctl bridge`: one long-running process through which another
//! program follows chasmd's topics, sends it actions and fetches, and hears
//! of its connection, over JSON lines on stdin and stdout.
//!
//! Each line is one value, externally tagged as [`chasm_protocol`]'s
//! messages are and made of its types. Stdout carries nothing else; what is
//! meant for a person goes to stderr.
//!
//! # Commands
//!
//! ```text
//! {"Subscribe":{"id":1,"topic":<Topic>}}
//! {"Unsubscribe":{"id":1}}
//! {"LoadOlder":{"id":1}}
//! {"Fetch":{"id":7,"what":<FetchReq>}}
//! {"Act":{"action_id":"<ULID>","action":<Action>}}
//! ```
//!
//! The caller chooses each `id`, a `u32`. A subscription holds its ID until
//! it is unsubscribed and a fetch until it is answered; the two share one
//! set of IDs, so an `Error` line's `id` names one thing.
//!
//! - `Subscribe` follows the topic on this connection and every later one.
//! - `Unsubscribe` ends it. Lines printed before the command was read may
//!   still be on their way, so a caller that takes the ID again at once
//!   can't tell them from the new subscription's; a new ID avoids that.
//! - `LoadOlder` asks for the page before the oldest row a timeline shows,
//!   answered by a `PageAdded`. It does nothing while there is none to ask
//!   for: the last snapshot or page had no `older`, a page is already on
//!   its way, or a new snapshot is. A snapshot ends the wait for a page.
//! - `Fetch` is answered once, by `Fetched`; at once with an error while
//!   not connected, as is one the connection is lost under.
//! - `Act` is answered by `Ack`. The action is sent when chasmd is ready and
//!   again after a reconnect until acknowledged. chasmd runs an ID once and
//!   answers a repeat with the stored result, so a caller that isn't sure
//!   of an action sends it again, from another process too, with its ID
//!   unchanged. Repeating an ID that still waits for its `Ack` does
//!   nothing.
//!
//! # Output
//!
//! ```text
//! {"Welcome":{"protocol":…,"instance":…,"build_id":…,"build_seq":…,"projection_epoch":…,"phase":…}}
//! {"Disconnected":{}}
//! {"Topic":{"id":1,"msg":<ServerMsg>}}
//! {"Fetched":{"id":7,"body":{"Ok":<FetchBody>}}}
//! {"Fetched":{"id":7,"body":{"Err":<FetchError>}}}
//! {"Ack":{"action_id":"<ULID>","result":<ActResult>}}
//! {"Error":{"message":"…","id":1}}
//! {"Error":{"message":"…","action_id":"<ULID>"}}
//! ```
//!
//! - `Welcome` comes on every connection, and `Disconnected` when a welcomed
//!   one is lost. The bridge connects again by itself and subscribes every
//!   open topic again, so each gets a new `Snapshot` after the next
//!   `Welcome`. It never starts, stops or replaces a chasmd; one that
//!   won't serve this build ends the process with failure.
//! - `Topic` carries a `Snapshot`, `Delta`, `PageAdded` or `Reset`. Each is
//!   checked against a [`Store`]: one that doesn't fit isn't printed, and
//!   the topic is subscribed again, so a `Snapshot` follows instead.
//! - [`ServerMsg`]'s `AttentionRaised`, `AttentionCleared`,
//!   `TerminalNotice`, `WorktreeRemoved` and `DaemonReady` come as they are.
//! - `Error` answers a line that isn't JSON, isn't a command, or names an ID
//!   that is taken or unknown, with the line's `id` or `action_id` where it
//!   has one. The next line is read as usual. [`MAX_OPEN`] subscriptions,
//!   fetches and unacknowledged actions may be open at once; one more is
//!   an `Error`.
//!
//! # Ending
//!
//! The end of stdin ends the process with success once the lines before it
//! are handled, without waiting for any answer and perhaps in the middle of
//! a line it is printing. A closed stdout ends it as it does other
//! commands. While stdout isn't read the bridge stops reading stdin and the
//! socket, so what it holds stays bounded: the caller must read stdout while
//! it writes.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Write as _};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use anyhow::{Result, bail};
use chasm_client::{
    Applied, ChannelConnector, Client, ConnState, Event, Events, Store, TopicHandle,
};
use chasm_core::channel::ChannelPaths;
use chasm_model::{ActionId, InstanceId};
use chasm_protocol::{
    ActResult, Action, DaemonPhase, FetchBody, FetchError, FetchId, FetchReq, PROTOCOL, ServerMsg,
    Topic,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Subscriptions, fetches and unacknowledged actions open at once.
const MAX_OPEN: usize = 1024;

#[derive(Deserialize)]
enum Command {
    Subscribe { id: u32, topic: Topic },
    Unsubscribe { id: u32 },
    LoadOlder { id: u32 },
    Fetch { id: u32, what: FetchReq },
    Act { action_id: ActionId, action: Action },
}

#[derive(Serialize)]
enum Line<'a> {
    Welcome {
        protocol: u16,
        instance: &'a InstanceId,
        build_id: &'a str,
        build_seq: u64,
        projection_epoch: u64,
        phase: &'a DaemonPhase,
    },
    Disconnected {},
    Topic {
        id: u32,
        msg: &'a ServerMsg,
    },
    Fetched {
        id: u32,
        body: &'a Result<FetchBody, FetchError>,
    },
    Ack {
        action_id: ActionId,
        result: &'a ActResult,
    },
    Error(Failure),
}

/// Why a line wasn't done, and what it was about.
#[derive(Debug, Serialize)]
struct Failure {
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    action_id: Option<Value>,
}

impl Failure {
    fn id(id: u32, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            id: Some(id.into()),
            action_id: None,
        }
    }

    /// For a line that isn't a command, with the IDs it has all the same.
    fn unreadable(line: &[u8], error: &serde_json::Error) -> Self {
        let value: Option<Value> = serde_json::from_slice(line).ok();
        let fields = (value.as_ref())
            .and_then(Value::as_object)
            .and_then(|command| command.values().next());
        let field = |name| fields.and_then(|f| f.get(name)).cloned();
        Self {
            message: format!("cannot read the line: {error}"),
            id: field("id"),
            action_id: field("action_id"),
        }
    }
}

/// What a caller's ID stands for.
#[derive(Clone, Copy, PartialEq)]
enum Open {
    Topic(TopicHandle),
    Fetch(FetchId),
}

#[derive(Default)]
struct State {
    store: Store,
    ids: HashMap<u32, Open>,
    unacknowledged: HashSet<ActionId>,
}

impl State {
    fn check_room(&self) -> Result<(), String> {
        if self.ids.len() + self.unacknowledged.len() < MAX_OPEN {
            return Ok(());
        }
        Err(format!(
            "{MAX_OPEN} subscriptions, fetches and actions are open already"
        ))
    }

    /// Checks that `id` can be taken.
    fn check_free(&self, id: u32) -> Result<(), Failure> {
        if self.ids.contains_key(&id) {
            return Err(Failure::id(id, format!("id {id} is in use")));
        }
        self.check_room().map_err(|e| Failure::id(id, e))
    }

    fn topic(&self, id: u32) -> Result<TopicHandle, Failure> {
        match self.ids.get(&id) {
            Some(Open::Topic(handle)) => Ok(*handle),
            _ => Err(Failure::id(id, format!("no subscription has id {id}"))),
        }
    }

    /// The caller's ID for `open`, unless it gave it up.
    fn id_of(&self, open: Open) -> Option<u32> {
        (self.ids.iter()).find_map(|(id, o)| (*o == open).then_some(*id))
    }
}

struct Bridge {
    client: Client,
    /// Held while the client is asked for something and what it returns is
    /// recorded, so the thread that takes the events, which locks it for
    /// each, finds the caller's ID even for an answer that came at once.
    /// Never held while writing to stdout, which may block.
    state: Mutex<State>,
}

pub fn run(paths: &ChannelPaths) -> Result<()> {
    let connector = ChannelConnector::new(paths.clone(), false);
    let (client, events) = Client::start(crate::config(paths), connector);
    let bridge = Arc::new(Bridge {
        client,
        state: Mutex::default(),
    });
    let commands = bridge.clone();
    // Ends the process itself: the main thread may be waiting for an event,
    // or for stdout to be read.
    thread::spawn(move || {
        let code = match commands.read_commands(io::stdin().lock()) {
            Ok(()) => 0,
            Err(error) => {
                crate::closed_stdout::check(&error);
                eprintln!("Error: {error:?}");
                1
            }
        };
        std::process::exit(code);
    });
    bridge.print_events(&events)
}

impl Bridge {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Does each line of `input` until its end.
    fn read_commands(&self, mut input: impl BufRead) -> Result<()> {
        let mut line = Vec::new();
        while input.read_until(b'\n', &mut line)? > 0 {
            self.client.wait_for_room();
            if let Err(failure) = self.command(&line) {
                print(&serde_json::to_string(&Line::Error(failure))?)?;
            }
            line.clear();
        }
        Ok(())
    }

    fn command(&self, line: &[u8]) -> Result<(), Failure> {
        let command = serde_json::from_slice(line).map_err(|e| Failure::unreadable(line, &e))?;
        let mut state = self.lock();
        match command {
            Command::Subscribe { id, topic } => {
                state.check_free(id)?;
                let handle = self.client.subscribe(topic.clone());
                state.store.track(handle, topic);
                state.ids.insert(id, Open::Topic(handle));
            }
            Command::Unsubscribe { id } => {
                let handle = state.topic(id)?;
                self.client.unsubscribe(handle);
                state.store.untrack(handle);
                state.ids.remove(&id);
            }
            Command::LoadOlder { id } => {
                let handle = state.topic(id)?;
                let topic = state.store.get(handle).map(|t| &t.topic);
                if !matches!(topic, Some(Topic::Timeline { .. })) {
                    return Err(Failure::id(id, "only a timeline has older pages"));
                }
                if let Some((sub, cursor)) = state.store.begin_load_older(handle) {
                    self.client.load_older(handle, sub, cursor, None);
                }
            }
            Command::Fetch { id, what } => {
                state.check_free(id)?;
                let req = self.client.fetch(what);
                state.ids.insert(id, Open::Fetch(req));
            }
            Command::Act { action_id, action } => {
                if state.unacknowledged.contains(&action_id) {
                    return Ok(());
                }
                state.check_room().map_err(|message| Failure {
                    message,
                    id: None,
                    action_id: Some(action_id.to_string().into()),
                })?;
                state.unacknowledged.insert(action_id);
                self.client.act_with_id(action_id, action);
            }
        }
        Ok(())
    }

    /// Prints what chasmd sends until it refuses this build.
    fn print_events(&self, events: &Events) -> Result<()> {
        let mut welcomed = false;
        while let Some(event) = events.recv() {
            crate::connection_event(&event)?;
            let was_welcomed = welcomed;
            match &event {
                Event::Welcome { .. } => welcomed = true,
                Event::State(state) => {
                    welcomed &= matches!(state, ConnState::Synchronizing | ConnState::Ready);
                }
                _ => {}
            }
            let line = self.apply(event)?;
            if was_welcomed && !welcomed {
                print(&serde_json::to_string(&Line::Disconnected {})?)?;
            }
            if let Some(line) = line {
                print(&line)?;
            }
        }
        bail!("the connection to chasmd ended for good")
    }

    /// Takes `event` into the state and returns the line it is told by, if
    /// any.
    fn apply(&self, event: Event) -> Result<Option<String>> {
        let mut state = self.lock();
        let line = match &event {
            Event::Welcome {
                instance,
                build_id,
                build_seq,
                projection_epoch,
                phase,
                ..
            } => Some(Line::Welcome {
                // The client takes a `Welcome` of no other.
                protocol: PROTOCOL,
                instance,
                build_id,
                build_seq: *build_seq,
                projection_epoch: *projection_epoch,
                phase,
            }),
            Event::Topic { handle, msg } => {
                let id = state.id_of(Open::Topic(*handle));
                id.map(|id| Line::Topic { id, msg })
            }
            Event::Fetched { req, body } => {
                let id = state.id_of(Open::Fetch(*req));
                id.map(|id| {
                    state.ids.remove(&id);
                    Line::Fetched { id, body }
                })
            }
            Event::Ack { action_id, result } => {
                state.unacknowledged.remove(action_id);
                Some(Line::Ack {
                    action_id: *action_id,
                    result,
                })
            }
            _ => None,
        };
        let line = match (line, crate::watch::edge_event(&event)) {
            (Some(line), _) => Some(serde_json::to_string(&line)?),
            (None, Some(msg)) => Some(chasm_protocol::wire::to_json_string(&msg)?),
            (None, None) => None,
        };
        let of_topic = matches!(event, Event::Topic { .. });
        Ok(match state.store.apply(event) {
            Err(desync) => {
                eprintln!("chasm: out of sync ({:?}); subscribing again", desync.kind);
                self.client.resync(desync.handle, desync.sub);
                None
            }
            // Of a subscription since replaced.
            Ok(Applied::Ignored) if of_topic => None,
            Ok(_) => line,
        })
    }
}

/// Prints one line, whole and at once.
fn print(line: &str) -> Result<()> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{line}")?;
    Ok(stdout.flush()?)
}
