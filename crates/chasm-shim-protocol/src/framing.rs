//! Checksummed frames over blocking byte streams.
//!
//! A frame is an 8-byte header followed by the payload:
//!
//! ```text
//! offset 0  u32 LE  payload length, 1..=MAX_FRAME_LEN
//! offset 4  u32 LE  CRC-32 (IEEE) of the length bytes, then the payload
//! offset 8          payload
//! ```
//!
//! The checksum covers the length too, so a damaged length is caught rather
//! than read as a different frame boundary. A reader reports a stream that
//! ends inside a frame as [`Error::Truncated`] and a damaged frame as
//! [`Error::Checksum`]; neither is ever decoded. The layout is part of the
//! protocol and never changes; it also suits append-only logs, where a
//! truncated final record marks a torn write.

use std::fmt;
use std::io::{self, Read, Write};

use serde::Serialize;
use serde::de::DeserializeOwned;

pub const HEADER_LEN: usize = 8;

/// Largest payload a frame may carry, enforced on both ends.
pub const MAX_FRAME_LEN: u32 = 16 << 20;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The stream ended inside a frame.
    Truncated,
    /// A received header gives a length of zero or above [`MAX_FRAME_LEN`].
    BadLength(u64),
    /// An outgoing payload is empty or above [`MAX_FRAME_LEN`]. Nothing was
    /// written.
    BadPayloadLen(u64),
    Checksum {
        expected: u32,
        actual: u32,
    },
    /// The message could not be encoded. Nothing was written.
    Encode(String),
    /// The frame is intact but its payload is not a message this peer knows.
    Decode(String),
    /// The message needs features the connection didn't negotiate. Nothing
    /// was written.
    NotNegotiated(crate::Features),
}

impl Error {
    /// Whether the stream is no longer usable: its position or integrity is
    /// unknown. After a non-fatal error the next frame can still be read.
    pub fn is_fatal(&self) -> bool {
        !matches!(
            self,
            Error::BadPayloadLen(_) | Error::Encode(_) | Error::Decode(_) | Error::NotNegotiated(_)
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "i/o error: {e}"),
            Error::Truncated => f.write_str("stream ended inside a frame"),
            Error::BadLength(len) => write!(f, "invalid frame length {len}"),
            Error::BadPayloadLen(len) => write!(f, "cannot send a {len}-byte frame"),
            Error::Checksum { expected, actual } => write!(
                f,
                "frame checksum mismatch: header {expected:#010x}, payload {actual:#010x}"
            ),
            Error::Encode(e) => write!(f, "cannot encode message: {e}"),
            Error::Decode(e) => write!(f, "cannot decode message: {e}"),
            Error::NotNegotiated(features) => {
                write!(f, "message needs unnegotiated features {:#x}", features.0)
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            Error::Truncated
        } else {
            Error::Io(e)
        }
    }
}

/// Encodes `msg` and writes it as one frame with a single `write_all`.
/// Doesn't flush.
pub fn write_msg<T: Serialize>(w: &mut impl Write, msg: &T) -> Result<(), Error> {
    w.write_all(&encode_msg(msg)?)?;
    Ok(())
}

/// Reads and decodes one message. Returns `Ok(None)` when the stream ends
/// cleanly between frames.
pub fn read_msg<T: DeserializeOwned>(r: &mut impl Read) -> Result<Option<T>, Error> {
    read_frame(r)?
        .map(|payload| decode_msg(&payload))
        .transpose()
}

/// Encodes `msg` as a complete frame, header included.
pub fn encode_msg<T: Serialize>(msg: &T) -> Result<Vec<u8>, Error> {
    let mut buf = vec![0; HEADER_LEN];
    ciborium::into_writer(msg, &mut buf).map_err(|e| Error::Encode(e.to_string()))?;
    seal(&mut buf)?;
    Ok(buf)
}

/// Decodes a message from a verified frame payload.
pub fn decode_msg<T: DeserializeOwned>(payload: &[u8]) -> Result<T, Error> {
    let mut rest = payload;
    let msg = ciborium::from_reader(&mut rest).map_err(|e| Error::Decode(e.to_string()))?;
    if !rest.is_empty() {
        return Err(Error::Decode(format!(
            "{} trailing bytes after message",
            rest.len()
        )));
    }
    Ok(msg)
}

/// Writes `payload` as one frame with a single `write_all`. Doesn't flush.
pub fn write_frame(w: &mut impl Write, payload: &[u8]) -> Result<(), Error> {
    payload_len(payload.len(), MAX_FRAME_LEN)?;
    let mut buf = Vec::with_capacity(HEADER_LEN + payload.len());
    buf.extend_from_slice(&[0; HEADER_LEN]);
    buf.extend_from_slice(payload);
    seal(&mut buf)?;
    w.write_all(&buf)?;
    Ok(())
}

/// Reads one frame and returns its verified payload. Returns `Ok(None)` when
/// the stream ends cleanly between frames.
pub fn read_frame(r: &mut impl Read) -> Result<Option<Vec<u8>>, Error> {
    let mut header = [0; HEADER_LEN];
    let mut filled = 0;
    while filled < HEADER_LEN {
        match r.read(&mut header[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => return Err(Error::Truncated),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    let len = frame_len(&header, MAX_FRAME_LEN)?;

    // Grow the buffer as bytes arrive rather than trusting the unverified
    // length for one large allocation.
    let mut payload = Vec::new();
    r.take(len.into()).read_to_end(&mut payload)?;
    if payload.len() < len as usize {
        return Err(Error::Truncated);
    }

    verify(&header, &payload)?;
    Ok(Some(payload))
}

/// The payload length that `header` gives, if it is within `1..=max_len`.
pub fn frame_len(header: &[u8; HEADER_LEN], max_len: u32) -> Result<u32, Error> {
    let len = u32::from_le_bytes(header[..4].try_into().unwrap());
    if len == 0 || len > max_len {
        return Err(Error::BadLength(len.into()));
    }
    Ok(len)
}

/// Checks `payload` against the checksum in `header`.
pub fn verify(header: &[u8; HEADER_LEN], payload: &[u8]) -> Result<(), Error> {
    let expected = u32::from_le_bytes(header[4..].try_into().unwrap());
    let actual = checksum(&header[..4], payload);
    if actual != expected {
        return Err(Error::Checksum { expected, actual });
    }
    Ok(())
}

/// Fills in the header of `buf`, a frame whose payload starts at
/// [`HEADER_LEN`], so an encoder can write the payload in place. Fails if
/// the payload is empty or longer than [`MAX_FRAME_LEN`], or `buf` is
/// shorter than a header.
pub fn seal(buf: &mut [u8]) -> Result<(), Error> {
    seal_within(buf, MAX_FRAME_LEN)
}

/// [`seal`] for a stream whose payloads may be up to `max_len` long.
pub fn seal_within(buf: &mut [u8], max_len: u32) -> Result<(), Error> {
    let len = payload_len(buf.len().saturating_sub(HEADER_LEN), max_len)?;
    let (header, payload) = buf.split_at_mut(HEADER_LEN);
    let len_bytes = len.to_le_bytes();
    header[..4].copy_from_slice(&len_bytes);
    header[4..].copy_from_slice(&checksum(&len_bytes, payload).to_le_bytes());
    Ok(())
}

fn payload_len(len: usize, max_len: u32) -> Result<u32, Error> {
    match u32::try_from(len) {
        Ok(len) if (1..=max_len).contains(&len) => Ok(len),
        _ => Err(Error::BadPayloadLen(len as u64)),
    }
}

fn checksum(len_bytes: &[u8], payload: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(len_bytes);
    hasher.update(payload);
    hasher.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(payload: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        write_frame(&mut buf, payload).unwrap();
        buf
    }

    #[test]
    fn reads_frames_back_to_back_then_clean_eof() {
        let mut stream = frame(b"one");
        stream.extend(frame(b"two"));
        let mut r = stream.as_slice();
        assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"one");
        assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"two");
        assert!(read_frame(&mut r).unwrap().is_none());
    }

    #[test]
    fn every_proper_prefix_is_truncated() {
        let stream = frame(b"a payload long enough to cut in many places");
        for cut in 1..stream.len() {
            let err = read_frame(&mut &stream[..cut]).unwrap_err();
            assert!(matches!(err, Error::Truncated), "cut at {cut}: {err}");
        }
    }

    #[test]
    fn every_bit_flip_is_detected() {
        let payload = b"a payload of modest length";
        let stream = frame(payload);
        for bit in 0..stream.len() * 8 {
            let mut damaged = stream.clone();
            damaged[bit / 8] ^= 1 << (bit % 8);
            match read_frame(&mut damaged.as_slice()) {
                Err(Error::Checksum { .. } | Error::BadLength(_) | Error::Truncated) => {}
                // A smaller length leaves the rest as a further frame, but
                // the checksum still has to fail on this one.
                other => panic!("bit {bit}: {other:?}"),
            }
        }
    }

    #[test]
    fn rejects_bad_lengths_without_reading_payload() {
        let mut header = [0u8; HEADER_LEN];
        assert!(matches!(
            read_frame(&mut header.as_slice()),
            Err(Error::BadLength(0))
        ));
        header[..4].copy_from_slice(&(MAX_FRAME_LEN + 1).to_le_bytes());
        assert!(matches!(
            read_frame(&mut header.as_slice()),
            Err(Error::BadLength(_))
        ));
    }

    #[test]
    fn refusing_to_write_bad_lengths_keeps_the_stream_usable() {
        let mut out = Vec::new();
        let big = vec![0; MAX_FRAME_LEN as usize + 1];
        for payload in [&b""[..], &big] {
            let err = write_frame(&mut out, payload).unwrap_err();
            assert!(matches!(err, Error::BadPayloadLen(_)), "{err}");
            assert!(!err.is_fatal());
        }
        assert!(out.is_empty());
        write_frame(&mut out, b"ok").unwrap();
        assert_eq!(read_frame(&mut out.as_slice()).unwrap().unwrap(), b"ok");
    }

    /// The layout is frozen; this pins it against an independently computed
    /// CRC-32 so the writer and reader can't drift together.
    #[test]
    fn wire_layout_is_pinned() {
        let wire = [3, 0, 0, 0, 0x00, 0x9a, 0xa9, 0x29, b'o', b'n', b'e'];
        assert_eq!(frame(b"one"), wire);
        assert_eq!(read_frame(&mut wire.as_slice()).unwrap().unwrap(), b"one");
    }

    #[test]
    fn intact_frame_with_unknown_payload_is_not_fatal() {
        // `0xff` alone is not a CBOR value.
        let mut stream = frame(&[0xff]);
        write_msg(&mut stream, &7u32).unwrap();
        let mut r = stream.as_slice();
        let err = read_msg::<u32>(&mut r).unwrap_err();
        assert!(!err.is_fatal(), "{err}");
        assert_eq!(read_msg::<u32>(&mut r).unwrap(), Some(7));
    }

    #[test]
    fn trailing_bytes_after_message_are_rejected() {
        let mut payload = Vec::new();
        ciborium::into_writer(&7u32, &mut payload).unwrap();
        payload.push(0);
        let err = read_msg::<u32>(&mut frame(&payload).as_slice()).unwrap_err();
        assert!(matches!(err, Error::Decode(_)), "{err}");
    }
}
