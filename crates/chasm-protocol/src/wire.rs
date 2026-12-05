//! JSON messages in `chasm_shim_protocol` frames.
//!
//! The frame layout and its checks are the shim protocol's; only the payload
//! encoding differs: JSON here, CBOR there. Errors are the shim protocol's
//! [`Error`], so a payload that isn't a known message is a non-fatal
//! [`Error::Decode`] and the next frame can still be read.

use std::io::{self, Read, Write};

use chasm_model::ActionId;
pub use chasm_shim_protocol::framing::{Error, MAX_FRAME_LEN};
use chasm_shim_protocol::framing::{HEADER_LEN, read_frame, write_frame};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{FetchId, SubId};

/// `e` as an I/O error of the same kind, so a caller can tell a peer that
/// went away from one that sent something wrong.
pub fn io_error(e: Error) -> io::Error {
    match e {
        Error::Io(e) => e,
        Error::Truncated => io::Error::new(io::ErrorKind::UnexpectedEof, e),
        e => io::Error::other(e),
    }
}

/// Encodes `msg` as a complete frame, header included, so a writer can
/// measure it before sending it with one `write_all`.
pub fn encode<T: Serialize>(msg: &T) -> Result<Vec<u8>, Error> {
    let payload = serde_json::to_vec(msg).map_err(|e| Error::Encode(e.to_string()))?;
    let mut frame = Vec::with_capacity(HEADER_LEN + payload.len());
    write_frame(&mut frame, &payload)?;
    Ok(frame)
}

/// Decodes a message from a verified frame payload.
pub fn decode<T: DeserializeOwned>(payload: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(payload).map_err(|e| Error::Decode(e.to_string()))
}

/// Encodes `msg` and writes it as one frame. Doesn't flush.
pub fn write<T: Serialize>(w: &mut impl Write, msg: &T) -> Result<(), Error> {
    let payload = serde_json::to_vec(msg).map_err(|e| Error::Encode(e.to_string()))?;
    write_frame(w, &payload)
}

/// The fields a receiver needs to answer a message whose body failed to
/// decode, such as one carrying a newer action or op: the action to reject,
/// or the subscription to reset. Decoded from the same payload.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub enum Routing {
    Act { action_id: ActionId },
    Fetch { req: FetchId },
    Snapshot { sub: SubId },
    Delta { sub: SubId },
    PageAdded { sub: SubId },
}

/// Reads one frame's verified payload, for callers that decode it
/// themselves and fall back to [`routing`] on failure.
pub fn read_payload(r: &mut impl Read) -> Result<Option<Vec<u8>>, Error> {
    read_frame(r)
}

/// The routing fields of `payload`, if it is a message that has them.
pub fn routing(payload: &[u8]) -> Option<Routing> {
    serde_json::from_slice(payload).ok()
}

/// Reads and decodes one message. Returns `Ok(None)` when the stream ends
/// cleanly between frames.
pub fn read<T: DeserializeOwned>(r: &mut impl Read) -> Result<Option<T>, Error> {
    read_frame(r)?.map(|payload| decode(&payload)).transpose()
}
