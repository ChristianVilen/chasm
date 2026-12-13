//! JSON messages in `chasm_shim_protocol` frames.
//!
//! The frame layout and its checks are the shim protocol's; only the payload
//! encoding differs: JSON here, CBOR there. Errors are the shim protocol's
//! [`Error`], so a payload that isn't a known message is a non-fatal
//! [`Error::Decode`] and the next frame can still be read.

use std::io::{self, Read, Write};

use chasm_model::ActionId;
pub use chasm_shim_protocol::framing::{Error, MAX_FRAME_LEN};
use chasm_shim_protocol::framing::{HEADER_LEN, read_frame, seal};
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
    let mut frame = Vec::new();
    encode_into(&mut frame, msg)?;
    Ok(frame)
}

/// [`encode`] into `frame`, replacing what it held, so a writer can reuse
/// one buffer for every message.
pub fn encode_into<T: Serialize>(frame: &mut Vec<u8>, msg: &T) -> Result<(), Error> {
    frame.clear();
    frame.resize(HEADER_LEN, 0);
    serde_json::to_writer(&mut *frame, msg).map_err(|e| Error::Encode(e.to_string()))?;
    seal(frame)
}

/// The length of the frame [`encode`] would make of `msg`, header
/// included, without building it.
pub fn encoded_len<T: Serialize + ?Sized>(msg: &T) -> Result<usize, Error> {
    Ok(HEADER_LEN + json_len(msg)?)
}

/// The length of `value` as JSON, counted without building it.
pub fn json_len<T: Serialize + ?Sized>(value: &T) -> Result<usize, Error> {
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).map_err(|e| Error::Encode(e.to_string()))?;
    Ok(count.0)
}

/// Decodes a message from a verified frame payload.
pub fn decode<T: DeserializeOwned>(payload: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(payload).map_err(|_| Error::Decode("invalid protocol message".into()))
}

/// Encodes `msg` and writes it as one frame. Doesn't flush.
pub fn write<T: Serialize>(w: &mut impl Write, msg: &T) -> Result<(), Error> {
    write_with(w, &mut Vec::new(), msg)
}

/// The most a writer's reused frame buffer keeps between frames: a rare
/// large message's buffer is let go.
const FRAME_KEEP: usize = 1 << 20;

/// [`write`], encoding into `frame`, a buffer the caller reuses.
pub fn write_with<T: Serialize>(
    w: &mut impl Write,
    frame: &mut Vec<u8>,
    msg: &T,
) -> Result<(), Error> {
    let written = encode_into(frame, msg).and_then(|()| Ok(w.write_all(frame)?));
    if frame.capacity() > FRAME_KEEP {
        *frame = Vec::new();
    }
    written
}

/// The fields a receiver needs to answer a message whose body failed to
/// decode, such as one carrying a newer action or op: the action to reject,
/// or the subscription to reset. Decoded from the same payload.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub enum Routing {
    Act { action_id: ActionId },
    Fetch { req: FetchId },
    Ctl { req: FetchId },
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
