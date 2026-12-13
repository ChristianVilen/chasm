//! Wire protocol between `chasm-shim` and its clients (chasmd and the UI).
//!
//! A client sends [`Request`]s and the shim answers with [`Event`]s. Each
//! message is one CBOR value inside a checksummed frame (see [`framing`]);
//! [`write_msg`] and [`read_msg`] do both steps over blocking `std::io`
//! streams, so the shim needs no async runtime.
//!
//! # Versioning
//!
//! [`PROTOCOL`] is independent of the build ID. A shim outlives the chasmd and
//! UI builds that started it, so peers from different builds talk to each
//! other routinely; a new build does not imply a new protocol version.
//! `docs/compatibility.md` describes how upgrades rely on this.
//!
//! Within a protocol version the messages evolve additively only:
//!
//! - Fields may only be added, to structs and struct variants, as optional
//!   fields with defaults: `#[serde(default)]` on an `Option<T>` or on a type
//!   whose default keeps the previous behavior. Existing fields are never
//!   renamed, removed or retyped, and no required field is ever added.
//! - Decoders ignore fields they don't know, so an older peer decodes a
//!   message from a newer one. Never use `#[serde(deny_unknown_fields)]`.
//! - Tuple variants and tuples cannot gain fields. Put new data in a struct.
//! - A new enum variant fails to decode on an older peer (a non-fatal
//!   [`Error::Decode`]), so it is sent only on connections that negotiated
//!   a [`Features`] bit for it. The same goes for a new field an older peer
//!   would decode but misread, such as a key release it would take for a
//!   press. [`Gated::required_features`] states each message's needs, and
//!   [`write_gated`] refuses to send what the connection didn't negotiate.
//!   A peer acknowledges a feature only once it implements it.
//! - The frame layout in [`framing`] never changes.

mod features;
pub mod framing;
mod messages;
pub mod packed;
mod screen;

pub use features::{CLAUDE_DIALOGS, Features, Gated, write_gated};
pub use framing::{Error, MAX_FRAME_LEN, decode_msg, encode_msg, read_msg, write_msg};
pub use messages::*;
pub use screen::{OutOfSync, Screen};

/// Largest `Request::Write` payload a shim accepts, leaving room in its
/// `in.log` frame for the record's other fields.
pub const MAX_WRITE: usize = MAX_FRAME_LEN as usize - 4096;

/// Widest terminal, in columns, a shim accepts.
pub const MAX_COLS: u16 = 1000;
/// Tallest terminal, in rows, a shim accepts.
pub const MAX_ROWS: u16 = 1000;
/// Most cells a terminal, a frame or a `Rows` page has: the bound that
/// keeps those messages, at ordinary cell sizes, well within
/// [`MAX_FRAME_LEN`].
pub const MAX_CELLS: usize = 100_000;

/// Version of this protocol, exchanged in `Hello` and `HelloAck`.
pub const PROTOCOL: u16 = 1;

/// Whether this build can talk to a peer whose `Hello` or `HelloAck` says
/// `protocol`. A shim refuses a `Hello` it can't, with
/// [`Refusal::UnsupportedProtocol`], and a client drops a shim it can't
/// talk to. A build that speaks more than one version says so here.
pub fn speaks(protocol: u16) -> bool {
    protocol == PROTOCOL
}
