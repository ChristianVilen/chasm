//! Reading and writing messages on a connection.

use std::fmt;
use std::io::{Read, Write};

use chasm_shim_protocol::framing;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{Features, Gated, MAX_MESSAGE};

#[derive(Debug)]
pub enum Error {
    /// See [`framing::Error::is_fatal`] for what the stream is good for.
    Frame(framing::Error),
    /// The message is larger than [`MAX_MESSAGE`]. Nothing was written.
    TooLarge(usize),
    /// The message needs features the connection didn't negotiate. Nothing
    /// was written.
    NotNegotiated(Features),
}

impl Error {
    /// Whether the stream is no longer usable.
    pub fn is_fatal(&self) -> bool {
        matches!(self, Error::Frame(e) if e.is_fatal())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Frame(e) => e.fmt(f),
            Error::TooLarge(len) => write!(f, "message of {len} bytes is too large"),
            Error::NotNegotiated(features) => {
                write!(f, "message needs unnegotiated features {:#x}", features.0)
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Frame(e) => Some(e),
            _ => None,
        }
    }
}

impl From<framing::Error> for Error {
    fn from(e: framing::Error) -> Self {
        Error::Frame(e)
    }
}

/// Writes `msg` as one frame on a connection that negotiated `features`.
/// Before the handshake completes, pass [`Features::EMPTY`].
pub fn write_gated<T: Gated + Serialize>(
    w: &mut impl Write,
    features: Features,
    msg: &T,
) -> Result<(), Error> {
    let required = msg.required_features();
    if !features.contains(required) {
        return Err(Error::NotNegotiated(required));
    }
    let frame = framing::encode_msg(msg)?;
    if frame.len() > MAX_MESSAGE {
        return Err(Error::TooLarge(frame.len()));
    }
    w.write_all(&frame).map_err(framing::Error::from)?;
    Ok(())
}

/// Reads one message. `Ok(None)` when the stream ends between messages.
///
/// A larger message than [`MAX_MESSAGE`] is read up to the bound of the
/// framing, which is above it, so that the limit can be raised.
pub fn read_msg<T: DeserializeOwned>(r: &mut impl Read) -> Result<Option<T>, Error> {
    Ok(framing::read_msg(r)?)
}
