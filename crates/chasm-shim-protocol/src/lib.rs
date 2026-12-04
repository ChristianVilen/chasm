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
//!   [`Error::Decode`]), so a peer sends it only when the `protocol` its
//!   peer reported in `Hello` or `HelloAck` includes it.
//! - The frame layout in [`framing`] never changes.

pub mod framing;
mod messages;
mod screen;

pub use framing::{Error, MAX_FRAME_LEN, decode_msg, encode_msg, read_msg, write_msg};
pub use messages::*;
pub use screen::{OutOfSync, Screen};

/// Largest `Request::Write` payload a shim accepts, leaving room in its
/// `in.log` frame for the record's other fields.
pub const MAX_WRITE: usize = MAX_FRAME_LEN as usize - 4096;

/// Version of this protocol, exchanged in `Hello` and `HelloAck`.
pub const PROTOCOL: u16 = 1;
