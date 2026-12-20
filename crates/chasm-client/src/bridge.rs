//! Wire envelope for `chasm bridge` and [`crate::ssh::SshConnector`].
//!
//! All messages on the SSH stdio stream use the checksummed 8-byte header
//! layout from [`chasm_shim_protocol::framing`] (`u32 LE len`, `u32 LE CRC-32`
//! over the length bytes and payload):
//!
//! 1. Handshake phase: `chasm bridge` emits exactly one JSON
//!    [`BridgeHandshake`] frame (capped at [`MAX_HANDSHAKE_FRAME_LEN`]) on
//!    stdout before forwarding begins. Diagnostic output stays on stderr.
//! 2. Forwarding phase: every frame payload begins with a 1-byte tag:
//!    - [`TAG_DATA`] (`0x01`): verbatim inner IPC payload (JSON for `chasmd`,
//!      CBOR for `chasm-shim`), length `1..=MAX_DATA_PAYLOAD_LEN`.
//!    - [`TAG_PING`] (`0x02`): bridge-only heartbeat request with optional
//!      8-byte little-endian sequence number.
//!    - [`TAG_PONG`] (`0x03`): bridge-only heartbeat reply with optional
//!      8-byte little-endian sequence number.
//!
//! Because heartbeats are stripped by the bridge and never forwarded onto the
//! daemon or shim IPC socket, neither `chasmd` nor `chasm-shim` changes wire
//! format and heartbeat timeout enforcement lives strictly on the bridge.

use std::io::{self, Read, Write};
use std::time::Duration;

use chasm_shim_protocol::framing::{HEADER_LEN, MAX_FRAME_LEN};
use serde::{Deserialize, Serialize};

/// Version of the `chasm bridge` handshake and tagged framing protocol.
pub const BRIDGE_PROTOCOL: u16 = 1;

/// Magic identifier carried by [`BridgeReady`] frames.
pub const BRIDGE_READY_MAGIC: &str = "chasm-bridge";

/// Maximum encoded payload size of a [`BridgeHandshake`] frame.
pub const MAX_HANDSHAKE_FRAME_LEN: u32 = 64 << 10;

/// Maximum inner IPC payload size forwarded through the bridge.
pub const MAX_DATA_PAYLOAD_LEN: u32 = MAX_FRAME_LEN;

/// Maximum tagged frame payload size on the bridge stdio stream (`tag + data`).
pub const MAX_BRIDGE_PAYLOAD_LEN: u32 = MAX_DATA_PAYLOAD_LEN + 1;

/// Frame tag for verbatim inner IPC payloads (JSON daemon or CBOR shim frames).
pub const TAG_DATA: u8 = 0x01;
/// Frame tag for bridge-level heartbeat requests.
pub const TAG_PING: u8 = 0x02;
/// Frame tag for bridge-level heartbeat replies.
pub const TAG_PONG: u8 = 0x03;

/// Frame tag for bulk transfer resume negotiation (offset + prefix SHA-256).
pub const TAG_BULK_RESUME: u8 = 0x10;
/// Frame tag for bulk transfer raw data chunks (`u64 LE offset` + bytes).
pub const TAG_BULK_CHUNK: u8 = 0x11;
/// Frame tag for durable bulk transfer progress acknowledgements.
pub const TAG_BULK_ACK: u8 = 0x12;
/// Frame tag marking the end of a bulk transfer stream with expected digest.
pub const TAG_BULK_FINISH: u8 = 0x13;
/// Frame tag confirming verified, atomically staged bulk transfer completion.
pub const TAG_BULK_COMPLETE: u8 = 0x14;
/// Frame tag reporting a structured bulk transfer error.
pub const TAG_BULK_ERROR: u8 = 0x15;

/// Maximum raw data bytes in a single [`TAG_BULK_CHUNK`] frame (256 KiB).
pub const MAX_BULK_CHUNK_LEN: usize = 256 << 10;
/// Default maximum compressed bundle size allowed on the bulk bridge (512 MiB).
pub const MAX_BULK_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
/// Interval between durable [`TAG_BULK_ACK`] progress frames (4 MiB).
pub const BULK_ACK_INTERVAL: u64 = 4 * 1024 * 1024;

/// Default interval between bridge heartbeat pings.
pub const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
/// Default idle duration after which the bridge expires and closes IPC.
pub const DEFAULT_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(20);
/// Default timeout for SSH connection setup and the bridge ready frame.
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
/// Default timeout for a stalled write on the bridge transport.
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(15);

/// Timing parameters for the bridge heartbeat and startup handshake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeTiming {
    pub heartbeat_interval: Duration,
    pub heartbeat_timeout: Duration,
    pub startup_timeout: Duration,
    pub write_timeout: Duration,
}

impl Default for BridgeTiming {
    fn default() -> Self {
        Self {
            heartbeat_interval: DEFAULT_HEARTBEAT_INTERVAL,
            heartbeat_timeout: DEFAULT_HEARTBEAT_TIMEOUT,
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
        }
    }
}

/// Which IPC endpoint a bridge session attaches to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeMode {
    Daemon,
    Terminal,
    TransferUpload,
    TransferDownload,
}

/// First frame emitted on stdout when a bridge session is verified and ready.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeReady {
    pub magic: String,
    pub bridge_protocol: u16,
    pub mode: BridgeMode,
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default)]
    pub heartbeat_interval_ms: u64,
    #[serde(default)]
    pub heartbeat_timeout_ms: u64,
}

/// Machine-readable failure codes returned in [`BridgeHandshake::Error`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeErrorCode {
    WrongChannel,
    StoreMismatch,
    ProtocolMismatch,
    DaemonUnavailable,
    ChannelUnsafe,
    TerminalNotFound,
    InvalidTransfer,
    TransferNotFound,
    InsufficientSpace,
    BundleTooLarge,
    Internal,
}

/// Initial handshake frame emitted by `chasm bridge` on stdout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BridgeHandshake {
    Ready(BridgeReady),
    Error {
        code: BridgeErrorCode,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        store_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        build_seq: Option<u64>,
    },
}

/// Daemon state reported by `chasm bridge --status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonState {
    Running,
    NotRunning,
    ProtocolMismatch,
    WrongChannel,
    UnsafeChannel,
    Unreachable,
}

/// JSON document printed by `chasm bridge --status` (read-only).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeStatus {
    pub bridge_protocol: u16,
    pub channel: String,
    pub daemon_state: DaemonState,
    pub compatible: bool,
    pub client_protocol: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_protocol: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_min: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_max: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduler_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

/// Decoded frame on the tagged bridge stream after the ready handshake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeFrame {
    Data(Vec<u8>),
    Ping(u64),
    Pong(u64),
}

/// Resume offset and prefix SHA-256 reported by the staging side.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkResume {
    pub offset: u64,
    pub prefix_sha256: String,
}

/// Durable contiguous byte count acknowledged by the staging receiver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkAck {
    pub received_bytes: u64,
}

/// End-of-stream marker carrying expected size and lowercase SHA-256 hex digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkFinish {
    pub total_bytes: u64,
    pub sha256: String,
}

/// Final completion confirmation after atomic staging and SHA-256 verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkComplete {
    pub received_bytes: u64,
    pub sha256: String,
}

/// Structured failure on the dedicated bulk transfer stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
}

/// Decoded frame on the dedicated off-command-stream bulk transfer bridge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BulkFrame {
    Resume(BulkResume),
    Chunk { offset: u64, data: Vec<u8> },
    Ack(BulkAck),
    Finish(BulkFinish),
    Complete(BulkComplete),
    Error(BulkError),
    Ping(u64),
    Pong(u64),
}

/// Validates a transfer ID for safe use as both a ref component and filename.
pub fn validate_transfer_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 128 {
        return Err(format!("invalid transfer_id {id:?}: bad length"));
    }
    if id.starts_with('.') || id.ends_with('.') || id.contains("..") {
        return Err(format!("invalid transfer_id {id:?}: unsafe dot sequence"));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(format!(
            "invalid transfer_id {id:?}: contains forbidden characters"
        ));
    }
    Ok(())
}

/// Validates a lowercase/hex SHA-256 digest string.
pub fn validate_sha256_hex(digest: &str) -> Result<String, String> {
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("invalid SHA-256 digest {digest:?}"));
    }
    Ok(digest.to_ascii_lowercase())
}

/// Encodes a [`BulkFrame`] using the checksummed bridge framing envelope.
pub fn encode_bulk_frame(frame: &BulkFrame) -> io::Result<Vec<u8>> {
    let mut payload = Vec::new();
    match frame {
        BulkFrame::Resume(v) => {
            payload.push(TAG_BULK_RESUME);
            serde_json::to_writer(&mut payload, v)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        BulkFrame::Chunk { offset, data } => {
            if data.is_empty() || data.len() > MAX_BULK_CHUNK_LEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("bulk chunk length {} out of bounds", data.len()),
                ));
            }
            payload.reserve(1 + 8 + data.len());
            payload.push(TAG_BULK_CHUNK);
            payload.extend_from_slice(&offset.to_le_bytes());
            payload.extend_from_slice(data);
        }
        BulkFrame::Ack(v) => {
            payload.push(TAG_BULK_ACK);
            serde_json::to_writer(&mut payload, v)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        BulkFrame::Finish(v) => {
            payload.push(TAG_BULK_FINISH);
            serde_json::to_writer(&mut payload, v)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        BulkFrame::Complete(v) => {
            payload.push(TAG_BULK_COMPLETE);
            serde_json::to_writer(&mut payload, v)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        BulkFrame::Error(v) => {
            payload.push(TAG_BULK_ERROR);
            serde_json::to_writer(&mut payload, v)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        BulkFrame::Ping(seq) => {
            payload.push(TAG_PING);
            payload.extend_from_slice(&seq.to_le_bytes());
        }
        BulkFrame::Pong(seq) => {
            payload.push(TAG_PONG);
            payload.extend_from_slice(&seq.to_le_bytes());
        }
    }
    encode_bounded_frame(&payload, MAX_BULK_CHUNK_LEN as u32 + 9)
}

/// Writes a [`BulkFrame`] and flushes `w`.
pub fn write_bulk_frame(w: &mut impl Write, frame: &BulkFrame) -> io::Result<()> {
    let encoded = encode_bulk_frame(frame)?;
    w.write_all(&encoded)?;
    w.flush()
}

/// Decodes a checksummed bulk transfer payload.
pub fn decode_bulk_frame(payload: &[u8]) -> io::Result<BulkFrame> {
    let (&tag, rest) = payload
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "empty bulk frame payload"))?;
    let json_err = |e: serde_json::Error| io::Error::new(io::ErrorKind::InvalidData, e);
    match tag {
        TAG_BULK_RESUME => Ok(BulkFrame::Resume(
            serde_json::from_slice(rest).map_err(json_err)?,
        )),
        TAG_BULK_CHUNK => {
            if rest.len() <= 8 || rest.len() > 8 + MAX_BULK_CHUNK_LEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid bulk chunk payload length {}", rest.len()),
                ));
            }
            let offset = u64::from_le_bytes(rest[..8].try_into().expect("8 bytes"));
            Ok(BulkFrame::Chunk {
                offset,
                data: rest[8..].to_vec(),
            })
        }
        TAG_BULK_ACK => Ok(BulkFrame::Ack(
            serde_json::from_slice(rest).map_err(json_err)?,
        )),
        TAG_BULK_FINISH => Ok(BulkFrame::Finish(
            serde_json::from_slice(rest).map_err(json_err)?,
        )),
        TAG_BULK_COMPLETE => Ok(BulkFrame::Complete(
            serde_json::from_slice(rest).map_err(json_err)?,
        )),
        TAG_BULK_ERROR => Ok(BulkFrame::Error(
            serde_json::from_slice(rest).map_err(json_err)?,
        )),
        TAG_PING | TAG_PONG => {
            let seq = match rest.len() {
                0 => 0,
                8 => u64::from_le_bytes(rest.try_into().expect("8 bytes")),
                n => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid heartbeat payload length {n}"),
                    ));
                }
            };
            Ok(if tag == TAG_PING {
                BulkFrame::Ping(seq)
            } else {
                BulkFrame::Pong(seq)
            })
        }
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown bulk frame tag {other:#04x}"),
        )),
    }
}

/// Reads a single [`BulkFrame`], returning `Ok(None)` on clean EOF.
pub fn read_bulk_frame(r: &mut impl Read) -> io::Result<Option<BulkFrame>> {
    read_bounded_payload(r, MAX_BULK_CHUNK_LEN as u32 + 9)?
        .map(|payload| decode_bulk_frame(&payload))
        .transpose()
}

/// Validates an SSH destination token so it cannot inject SSH CLI options.
pub fn validate_destination(dest: &str) -> Result<(), String> {
    if dest.is_empty() {
        return Err("SSH destination must not be empty".into());
    }
    if dest.starts_with('-') {
        return Err(format!("invalid SSH destination {dest:?}: starts with '-'"));
    }
    if dest
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\'' | '"' | ';' | '`' | '$'))
    {
        return Err(format!(
            "invalid SSH destination {dest:?}: contains forbidden characters"
        ));
    }
    Ok(())
}

/// Validates a pinned or reported store identifier.
pub fn validate_store_id(store_id: &str) -> Result<(), String> {
    if store_id.is_empty() {
        return Err("store_id must not be empty".into());
    }
    if store_id.len() > 128
        || !store_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!("invalid store_id {store_id:?}"));
    }
    Ok(())
}

/// Computes the IEEE CRC-32 used by `chasm_shim_protocol::framing`.
fn frame_checksum(len_bytes: &[u8; 4], payload: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(len_bytes);
    hasher.update(payload);
    hasher.finalize()
}

/// Encodes `payload` into a checksummed frame with `max_len` payload bound.
pub fn encode_bounded_frame(payload: &[u8], max_len: u32) -> io::Result<Vec<u8>> {
    let len = u32::try_from(payload.len())
        .ok()
        .filter(|&l| (1..=max_len).contains(&l))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "bridge frame payload length {} out of bounds",
                    payload.len()
                ),
            )
        })?;
    let len_bytes = len.to_le_bytes();
    let crc = frame_checksum(&len_bytes, payload).to_le_bytes();
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&len_bytes);
    out.extend_from_slice(&crc);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Writes a [`BridgeHandshake`] frame and flushes `w`.
pub fn write_handshake(w: &mut impl Write, handshake: &BridgeHandshake) -> io::Result<()> {
    let payload =
        serde_json::to_vec(handshake).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let frame = encode_bounded_frame(&payload, MAX_HANDSHAKE_FRAME_LEN)?;
    w.write_all(&frame)?;
    w.flush()
}

/// Reads a single [`BridgeHandshake`] frame capped at [`MAX_HANDSHAKE_FRAME_LEN`]
/// before allocating the payload buffer.
pub fn read_handshake(r: &mut impl Read) -> io::Result<BridgeHandshake> {
    let Some(payload) = read_bounded_payload(r, MAX_HANDSHAKE_FRAME_LEN)? else {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "bridge closed before ready frame",
        ));
    };
    decode_handshake(&payload)
}

/// Decodes a verified handshake payload into [`BridgeHandshake`].
pub fn decode_handshake(payload: &[u8]) -> io::Result<BridgeHandshake> {
    serde_json::from_slice(payload).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "malformed bridge ready frame: {e} ({})",
                sanitize_snippet(payload)
            ),
        )
    })
}

/// Encodes a verbatim IPC payload as a tagged bridge data frame.
pub fn encode_data_frame(payload: &[u8]) -> io::Result<Vec<u8>> {
    let len = u32::try_from(payload.len())
        .ok()
        .filter(|&l| (1..=MAX_DATA_PAYLOAD_LEN).contains(&l))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("bridge data payload length {} out of bounds", payload.len()),
            )
        })?;
    let total = len + 1;
    let len_bytes = total.to_le_bytes();
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&len_bytes);
    hasher.update(&[TAG_DATA]);
    hasher.update(payload);
    let crc = hasher.finalize().to_le_bytes();
    let mut out = Vec::with_capacity(HEADER_LEN + 1 + payload.len());
    out.extend_from_slice(&len_bytes);
    out.extend_from_slice(&crc);
    out.push(TAG_DATA);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Encodes a bridge heartbeat ping frame.
pub fn encode_ping_frame(seq: u64) -> Vec<u8> {
    encode_heartbeat(TAG_PING, seq)
}

/// Encodes a bridge heartbeat pong frame.
pub fn encode_pong_frame(seq: u64) -> Vec<u8> {
    encode_heartbeat(TAG_PONG, seq)
}

fn encode_heartbeat(tag: u8, seq: u64) -> Vec<u8> {
    let mut payload = [0u8; 9];
    payload[0] = tag;
    payload[1..].copy_from_slice(&seq.to_le_bytes());
    encode_bounded_frame(&payload, MAX_BRIDGE_PAYLOAD_LEN).expect("9-byte heartbeat fits")
}

/// Encodes a [`BridgeFrame`] into wire bytes.
pub fn encode_bridge_frame(frame: &BridgeFrame) -> io::Result<Vec<u8>> {
    match frame {
        BridgeFrame::Data(payload) => encode_data_frame(payload),
        BridgeFrame::Ping(seq) => Ok(encode_ping_frame(*seq)),
        BridgeFrame::Pong(seq) => Ok(encode_pong_frame(*seq)),
    }
}

/// Writes a [`BridgeFrame`] and flushes `w`.
pub fn write_bridge_frame(w: &mut impl Write, frame: &BridgeFrame) -> io::Result<()> {
    let encoded = encode_bridge_frame(frame)?;
    w.write_all(&encoded)?;
    w.flush()
}

/// Decodes a verified tagged frame payload into a [`BridgeFrame`].
pub fn decode_bridge_frame(payload: &[u8]) -> io::Result<BridgeFrame> {
    let (&tag, rest) = payload
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "empty bridge frame payload"))?;
    match tag {
        TAG_DATA => {
            if rest.is_empty() || rest.len() > MAX_DATA_PAYLOAD_LEN as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid bridge data payload length {}", rest.len()),
                ));
            }
            Ok(BridgeFrame::Data(rest.to_vec()))
        }
        TAG_PING | TAG_PONG => {
            let seq = match rest.len() {
                0 => 0,
                8 => u64::from_le_bytes(rest.try_into().expect("8 bytes")),
                n => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid bridge heartbeat payload length {n}"),
                    ));
                }
            };
            Ok(if tag == TAG_PING {
                BridgeFrame::Ping(seq)
            } else {
                BridgeFrame::Pong(seq)
            })
        }
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown bridge frame tag {other:#04x}"),
        )),
    }
}

/// Reads a single tagged [`BridgeFrame`]. Returns `Ok(None)` on clean EOF
/// between frames.
pub fn read_bridge_frame(r: &mut impl Read) -> io::Result<Option<BridgeFrame>> {
    read_bounded_payload(r, MAX_BRIDGE_PAYLOAD_LEN)?
        .map(|payload| decode_bridge_frame(&payload))
        .transpose()
}

/// Reads a checksummed frame payload enforcing `1..=max_len` before allocating.
pub fn read_bounded_payload(r: &mut impl Read, max_len: u32) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; HEADER_LEN];
    let mut filled = 0;
    while filled < HEADER_LEN {
        match r.read(&mut header[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "bridge stream ended inside frame header",
                ));
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let (len, expected) = parse_header(&header, max_len)?;
    let len_bytes: [u8; 4] = header[..4].try_into().unwrap();
    let mut payload = Vec::new();
    r.take(u64::from(len)).read_to_end(&mut payload)?;
    if payload.len() < len as usize {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "bridge stream ended inside frame payload",
        ));
    }
    verify_checksum(&len_bytes, expected, &payload)?;
    Ok(Some(payload))
}

fn parse_header(header: &[u8; HEADER_LEN], max_len: u32) -> io::Result<(u32, u32)> {
    let len_bytes: [u8; 4] = header[..4].try_into().unwrap();
    let expected = u32::from_le_bytes(header[4..].try_into().unwrap());
    let len = u32::from_le_bytes(len_bytes);
    if len == 0 || len > max_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "invalid bridge frame length {len} (max {max_len}; startup output={})",
                sanitize_snippet(header)
            ),
        ));
    }
    Ok((len, expected))
}

fn verify_checksum(len_bytes: &[u8; 4], expected: u32, payload: &[u8]) -> io::Result<()> {
    let actual = frame_checksum(len_bytes, payload);
    if actual != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "bridge frame checksum mismatch: expected {expected:#010x}, got {actual:#010x}"
            ),
        ));
    }
    Ok(())
}

/// Returns a bounded, printable excerpt of raw bytes for error messages.
pub fn sanitize_snippet(bytes: &[u8]) -> String {
    let limit = bytes.len().min(96);
    let mut out = String::new();
    for &b in &bytes[..limit] {
        if (0x20..=0x7e).contains(&b) {
            out.push(b as char);
        } else {
            out.push('.');
        }
    }
    if bytes.len() > limit {
        out.push_str("...");
    }
    out
}

/// Reads from a Unix file descriptor using `poll()` so reads time out or abort
/// cleanly without mutating `O_NONBLOCK` on inherited pipes or over-reading
/// past frame boundaries.
#[cfg(unix)]
pub mod polled {
    use std::io;
    use std::os::unix::io::RawFd;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use chasm_shim_protocol::framing::HEADER_LEN;

    use super::{
        BridgeFrame, BridgeHandshake, BulkFrame, MAX_BRIDGE_PAYLOAD_LEN, MAX_BULK_CHUNK_LEN,
        MAX_HANDSHAKE_FRAME_LEN, decode_bridge_frame, decode_bulk_frame, decode_handshake,
        parse_header, verify_checksum,
    };

    const POLL_SLICE: Duration = Duration::from_millis(100);

    /// Reads one [`BridgeHandshake`] frame before `deadline`.
    pub fn read_handshake(
        fd: RawFd,
        deadline: Instant,
        stop: &AtomicBool,
    ) -> io::Result<BridgeHandshake> {
        read_handshake_with(fd, || Some(deadline), stop)
    }

    /// Reads one [`BridgeHandshake`] frame consulting `deadline()` on every
    /// poll slice so cancellation interrupts slow SSH startups promptly.
    pub fn read_handshake_with(
        fd: RawFd,
        deadline: impl Fn() -> Option<Instant>,
        stop: &AtomicBool,
    ) -> io::Result<BridgeHandshake> {
        let Some(payload) = read_payload(fd, MAX_HANDSHAKE_FRAME_LEN, deadline, stop)? else {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "bridge closed before ready frame",
            ));
        };
        decode_handshake(&payload)
    }

    /// Reads one tagged [`BridgeFrame`], consulting `deadline()` on every poll
    /// slice so active heartbeat renewals can extend the deadline while a
    /// partial or stalled frame expires cleanly.
    pub fn read_bridge_frame(
        fd: RawFd,
        deadline: impl Fn() -> Option<Instant>,
        stop: &AtomicBool,
    ) -> io::Result<Option<BridgeFrame>> {
        read_payload(fd, MAX_BRIDGE_PAYLOAD_LEN, deadline, stop)?
            .map(|payload| decode_bridge_frame(&payload))
            .transpose()
    }

    /// Reads one [`BulkFrame`], consulting `deadline()` on every poll slice so
    /// half-open uploads time out and cancellations abort promptly.
    pub fn read_bulk_frame(
        fd: RawFd,
        deadline: impl Fn() -> Option<Instant>,
        stop: &AtomicBool,
    ) -> io::Result<Option<BulkFrame>> {
        read_payload(fd, MAX_BULK_CHUNK_LEN as u32 + 9, deadline, stop)?
            .map(|payload| decode_bulk_frame(&payload))
            .transpose()
    }

    /// Reads one checksummed frame payload using `poll()` before every `read()`.
    pub fn read_payload(
        fd: RawFd,
        max_len: u32,
        deadline: impl Fn() -> Option<Instant>,
        stop: &AtomicBool,
    ) -> io::Result<Option<Vec<u8>>> {
        let mut header = [0u8; HEADER_LEN];
        let mut filled = 0;
        while filled < HEADER_LEN {
            match read_some(fd, &mut header[filled..], &deadline, stop)? {
                0 if filled == 0 => return Ok(None),
                0 => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "bridge stream ended inside frame header",
                    ));
                }
                n => filled += n,
            }
        }
        let (len, expected) = parse_header(&header, max_len)?;
        let len_bytes: [u8; 4] = header[..4].try_into().unwrap();
        // Grow incrementally as bytes arrive instead of trusting `len` upfront.
        let mut payload = Vec::with_capacity((len as usize).min(64 << 10));
        let mut remaining = len as usize;
        let mut chunk = [0u8; 16 << 10];
        while remaining > 0 {
            let take = remaining.min(chunk.len());
            match read_some(fd, &mut chunk[..take], &deadline, stop)? {
                0 => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "bridge stream ended inside frame payload",
                    ));
                }
                n => {
                    payload.extend_from_slice(&chunk[..n]);
                    remaining -= n;
                }
            }
        }
        verify_checksum(&len_bytes, expected, &payload)?;
        Ok(Some(payload))
    }

    fn read_some(
        fd: RawFd,
        buf: &mut [u8],
        deadline: &impl Fn() -> Option<Instant>,
        stop: &AtomicBool,
    ) -> io::Result<usize> {
        loop {
            if stop.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "bridge shutting down",
                ));
            }
            let wait = match deadline() {
                Some(end) => {
                    let left = end.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "bridge timed out waiting for peer",
                        ));
                    }
                    left.min(POLL_SLICE)
                }
                None => POLL_SLICE,
            };
            let timeout_ms = wait.as_millis().clamp(1, i32::MAX as u128) as i32;
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to one valid `pollfd` for the duration of the call.
            let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if rc == 0 {
                continue;
            }
            if pfd.revents & libc::POLLIN == 0 && pfd.revents & (libc::POLLHUP | libc::POLLERR) != 0
            {
                return Ok(0);
            }
            if pfd.revents & libc::POLLNVAL != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "bridge input descriptor invalid",
                ));
            }
            // SAFETY: `buf` is valid writable memory of length `buf.len()`.
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            return Ok(n as usize);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_round_trips_and_rejects_garbage_and_oversized_frames() {
        let ready = BridgeHandshake::Ready(BridgeReady {
            magic: BRIDGE_READY_MAGIC.into(),
            bridge_protocol: BRIDGE_PROTOCOL,
            mode: BridgeMode::Daemon,
            channel: "test-ch".into(),
            store_id: Some("abc123".into()),
            instance: Some("inst-1".into()),
            protocol: Some(chasm_protocol::PROTOCOL),
            build_id: Some("b".into()),
            build_seq: Some(42),
            terminal_id: None,
            run_id: None,
            transfer_id: None,
            total_bytes: None,
            sha256: None,
            heartbeat_interval_ms: 5000,
            heartbeat_timeout_ms: 20000,
        });
        let mut buf = Vec::new();
        write_handshake(&mut buf, &ready).unwrap();
        assert_eq!(read_handshake(&mut buf.as_slice()).unwrap(), ready);

        // Plain shell banner / MOTD fails immediately.
        let err = read_handshake(&mut b"Welcome to Ubuntu 24.04\n".as_slice()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // Oversized header fails before attempting to read a huge payload.
        let mut bad = Vec::new();
        bad.extend_from_slice(&(MAX_HANDSHAKE_FRAME_LEN + 1).to_le_bytes());
        bad.extend_from_slice(&0u32.to_le_bytes());
        let err = read_handshake(&mut bad.as_slice()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn data_and_heartbeat_frames_round_trip() {
        let mut buf = Vec::new();
        write_bridge_frame(&mut buf, &BridgeFrame::Ping(7)).unwrap();
        write_bridge_frame(&mut buf, &BridgeFrame::Data(br#"{"hello":true}"#.to_vec())).unwrap();
        write_bridge_frame(&mut buf, &BridgeFrame::Pong(7)).unwrap();

        let mut reader = buf.as_slice();
        assert_eq!(
            read_bridge_frame(&mut reader).unwrap(),
            Some(BridgeFrame::Ping(7))
        );
        assert_eq!(
            read_bridge_frame(&mut reader).unwrap(),
            Some(BridgeFrame::Data(br#"{"hello":true}"#.to_vec()))
        );
        assert_eq!(
            read_bridge_frame(&mut reader).unwrap(),
            Some(BridgeFrame::Pong(7))
        );
        assert_eq!(read_bridge_frame(&mut reader).unwrap(), None);
    }

    #[test]
    fn destination_and_store_id_validation() {
        assert!(validate_destination("build").is_ok());
        assert!(validate_destination("dev@example.com").is_ok());
        assert!(validate_destination("-oProxyCommand=bad").is_err());
        assert!(validate_destination("host;rm -rf /").is_err());
        assert!(validate_destination("").is_err());

        assert!(validate_store_id("0123456789abcdef").is_ok());
        assert!(validate_store_id("").is_err());
        assert!(validate_store_id("bad id").is_err());
    }
}
