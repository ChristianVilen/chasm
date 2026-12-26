//! The messages themselves.

use serde::{Deserialize, Serialize};

use crate::journal::{Chunk, Cursor, EndReason, Kinds};
use crate::{
    Action, ActionResult, Actor, DeviceState, Expectation, Features, FrameService, InputEvent,
    Step, TypedText, UiTree, is_default,
};

/// A message from a client to a shim.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Request {
    /// The first message on every connection, and only there.
    Hello(Hello),
    /// Viewer: whether it shows the device now. A connection starts out not
    /// showing it. While none does, the user's control lapses. It doesn't
    /// decide whether pictures are made: a viewer says that to the
    /// [`FrameService`] it takes them from.
    Show { visible: bool },
    /// One event of input, answered only if it is refused. A viewer's is
    /// always the user's.
    Input { actor: Actor, event: InputEvent },
    /// Daemon: perform an action, answered by [`Event::ActDone`].
    Act(Box<Act>),
    /// Daemon: end the action `id` now. The agent keeps control.
    CancelAct { id: u128 },
    /// Give up `actor`'s control, leaving nobody in control. Without effect
    /// if it has none. chasmd may release the user's, on the user's word.
    Release { actor: Actor },
    /// Read the interface, answered by [`Event::Tree`].
    Tree {
        req: u64,
        /// Include elements outside the screen.
        #[serde(default, skip_serializing_if = "is_default")]
        offscreen: bool,
    },
    /// Take a picture of the screen, answered by [`Event::Screenshot`].
    Screenshot { req: u64 },
    /// Follow the journal from here on with [`Event::Tailed`]. Replaces the
    /// connection's earlier tail.
    Tail {
        from: Cursor,
        #[serde(default)]
        kinds: Kinds,
    },
    /// Daemon: end the run. The device is left as it is.
    Shutdown {},
    /// Viewer: stop recording what happens on the device, or go on. See
    /// [`crate::journal::Entry::Paused`].
    Pause { paused: bool },
    /// Daemon: let nobody use the device, or let them again. While it is
    /// locked its pictures are shown, and every request that would enter,
    /// take control or read the interface is refused as [`Refusal::Busy`],
    /// but for the daemon's own [`Request::Tree`], which tells when there is
    /// something to use.
    Lock { locked: bool },
    /// Viewer: the user copies or cuts with the keys that follow. Answered by
    /// [`Event::Copied`] once the device has taken it, or shortly after if it
    /// takes nothing, and refused as [`Refusal::NotAllowed`] where it may be
    /// a secret.
    Copy { req: u64 },
    /// Daemon: record this of a step, for people to follow it by. One that
    /// begins takes control for its actor as an [`Act`] does if it acts on
    /// the device by another way than input.
    Step(Box<Step>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u16,
    /// The client's channel. The shim refuses another than its own.
    pub channel: String,
    pub role: Role,
    /// Daemon: raised on every start of chasmd. The shim refuses one below
    /// the highest it has seen.
    #[serde(default)]
    pub epoch: u64,
    /// The device and run the client means to reach.
    pub device_id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Features::is_empty")]
    pub features: Features,
}

/// Who a connection belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    /// chasmd, one connection at a time. It speaks for agents, and for the
    /// user where the user asked it to.
    Daemon,
    /// The app, for the user.
    Viewer,
}

/// An action to perform at most once. Sending the same `id` again doesn't
/// repeat it: the answer is the result it had or will have. So a restarted
/// chasmd asks for the result of an action it sent before by sending it
/// again. The shim remembers the last [`Act::REMEMBERED`] actions, also
/// across its own restart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Act {
    pub id: u128,
    pub actor: Actor,
    pub action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expectation>,
    /// How long to wait for the interface to settle and the expectation to
    /// be met; [`Act::DEFAULT_LIMIT_MS`] if absent, and at most
    /// [`Act::MAX_LIMIT_MS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_ms: Option<u32>,
    /// The [`Step`] it is part of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<u128>,
}

impl Act {
    pub const REMEMBERED: usize = 64;
    pub const DEFAULT_LIMIT_MS: u32 = 10_000;
    pub const MAX_LIMIT_MS: u32 = 120_000;

    pub fn limit(&self) -> std::time::Duration {
        let ms = self.limit_ms.unwrap_or(Self::DEFAULT_LIMIT_MS);
        std::time::Duration::from_millis(ms.min(Self::MAX_LIMIT_MS).into())
    }
}

/// A message from a shim to a client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    /// Accepts the `Hello`.
    Welcome(Box<Welcome>),
    /// The state changed.
    State(Box<DeviceState>),
    /// Where to get the picture, or that there is none now. Sent after
    /// `Welcome` and on every change. Needs [`Features::FRAMES`].
    Frames {
        service: Option<FrameService>,
    },
    ActDone {
        id: u128,
        result: Box<ActionResult>,
    },
    Tree {
        req: u64,
        tree: Box<UiTree>,
    },
    /// The picture is the PNG file `file` in the run's
    /// [media directory](crate::run::MEDIA_DIR).
    Screenshot {
        req: u64,
        file: String,
    },
    /// The text the user copied, empty if they copied nothing. It is in no
    /// journal.
    Copied {
        req: u64,
        text: TypedText,
    },
    /// More of the journal, following on the previous one.
    Tailed(Chunk),
    /// The run ended and the connection closes.
    Ended {
        reason: EndReason,
    },
    /// The shim declined a request, or the connection as a whole.
    Refused {
        reason: Refusal,
        /// The request it answers, if that has an ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestId>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestId {
    /// The `req` of a read.
    Req(u64),
    /// The `id` of an [`Act`].
    Act(u128),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub protocol: u16,
    pub build_id: String,
    pub device_id: String,
    pub run_id: String,
    /// How many shims have served the run, this one included.
    pub instance: u32,
    #[serde(default, skip_serializing_if = "Features::is_empty")]
    pub features: Features,
    /// The number the next journal record gets.
    pub next_seq: u64,
    pub state: DeviceState,
}

/// Why a shim refused. After a refusal of the `Hello`, and after `Fenced`,
/// it closes the connection. The others refuse one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// `Hello`: the shim doesn't speak the client's protocol.
    UnsupportedProtocol,
    /// `Hello`: the shim belongs to another channel.
    WrongChannel,
    /// `Hello`: the shim serves another device or run.
    WrongRun,
    /// `Hello`: the epoch is below one the shim has accepted.
    StaleEpoch,
    /// A later chasmd took over this connection's role.
    Fenced,
    /// The connection's role may not do this.
    NotAllowed,
    /// The agent can't have control now: the user or another agent has it.
    NotInControl,
    /// Something else is in the way that will pass, such as an action in
    /// progress. It may be tried again.
    Busy,
    /// The device can't do it, or it failed.
    Unavailable,
    /// The request needs features the connection didn't negotiate.
    Unsupported,
    /// The request is malformed or out of range.
    BadRequest,
}
