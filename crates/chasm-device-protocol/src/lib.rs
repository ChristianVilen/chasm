//! What a device shim (`chasm-device-shim`) shares with its clients:
//! chasmd, which speaks for agents, and the app, whose pane shows a device
//! and takes the user's input.
//!
//! A device shim is one long-lived process per device in use. It is the only
//! process that touches the device, so it is the only one that sees all
//! input and the only one that can say who is in control.
//!
//! # Connection
//!
//! The shim listens on [`run::socket_path`]. Messages are CBOR values in the
//! checksummed frames of [`chasm_shim_protocol::framing`]; [`read_msg`] and
//! [`write_gated`] do both steps over blocking streams.
//!
//! 1. The client sends [`Request::Hello`]. The shim answers
//!    [`Event::Welcome`] with the negotiated [`Features`] and the whole
//!    [`DeviceState`], or [`Event::Refused`] and closes.
//! 2. The client sends [`Request`]s. A request that asks for an answer
//!    carries an ID the answer repeats. Other requests are answered only if
//!    they are refused.
//! 3. The shim sends [`Event::State`] when the state changed. States may be
//!    skipped, never reordered: the last one received is the current one.
//!
//! What happens on the device (input, logs, crashes, actions, control)
//! isn't an event of its own. It is in the [`journal`], which a client
//! follows with [`Request::Tail`]: one ordered stream, live and past alike.
//! A slow client falls behind in it at its own pace, and one that fell so
//! far behind that records were deleted is told so by a [`journal::Gap`].
//!
//! # Roles and control
//!
//! [`Role`] says who a connection belongs to. chasmd connects as
//! [`Role::Daemon`] with an epoch it raises on every start, and a higher
//! epoch closes the older connection. Any number of [`Role::Viewer`]s may
//! connect.
//!
//! *Control* is who may send input, one [`Actor`] at a time:
//!
//! - A user's input takes control at once from whoever has it, even in the
//!   middle of an action. The shim lifts the fingers and keys the agent
//!   held, and its action ends with [`Stop::TakenOver`]. No input of the
//!   agent reaches the device after the user's first.
//! - An agent gets control by acting while nobody has it. Otherwise it is
//!   refused.
//! - Control ends with [`Request::Release`]. The user's also lapses
//!   ([`journal::ControlCause::Lapsed`]) once no viewer has shown the device
//!   for [`run::Intent::user_away_ms`], as when the pane is hidden or closed
//!   or the app has quit. Idle time in a pane that shows it ends nothing. A
//!   restarted chasmd leaves control as it was, and so does a restarted
//!   shim, which waits for the user's viewer anew.
//!
//! # Versioning
//!
//! [`PROTOCOL`] is independent of the build. Peers of different builds talk
//! to each other routinely, because a shim runs the build that started it
//! until its run ends. The messages and journal records evolve by the rules
//! of [`chasm_shim_protocol`], additively only:
//!
//! - Fields are added to structs and struct variants as optional fields
//!   with defaults, and never renamed, removed or retyped. Decoders ignore
//!   fields they don't know.
//! - A new variant of an enum in a message needs a [`Features`] bit, which
//!   [`Gated`] states and [`write_gated`] enforces. So does a new field that
//!   changes what a request does, as an older shim would leave it out and
//!   say that all was done.
//! - A new kind of journal record needs nothing: a reader that doesn't know
//!   it gets [`journal::Entry::Unknown`] with its time and number.
//!
//! # Bounds
//!
//! No message is larger than [`MAX_MESSAGE`], nor a client's than
//! [`MAX_REQUEST`]. Text is cut and lists are
//! shortened to fit, and the message says so.

mod act;
mod bound;
mod features;
mod input;
mod io;
pub mod journal;
mod link;
mod messages;
pub mod run;
mod state;
mod step;
mod tree;

pub use act::*;
pub use bound::{MAX_COPIED, MAX_DETAIL, MAX_MESSAGE, MAX_NODES, MAX_REQUEST, MAX_TEXT, clip};
pub use features::{Features, Gated};
pub use input::*;
pub use io::{Error, read_msg, write_gated};
pub use link::shown_link;
pub use messages::*;
pub use state::*;
pub use step::*;
pub use tree::*;

/// Version of this protocol, exchanged in `Hello` and `Welcome`.
pub const PROTOCOL: u16 = 1;

/// Whether this build can talk to a peer that speaks `protocol`.
pub fn speaks(protocol: u16) -> bool {
    protocol == PROTOCOL
}

pub(crate) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}
