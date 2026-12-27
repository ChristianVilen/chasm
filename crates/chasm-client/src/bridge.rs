//! Wire envelope for `chasm bridge` and [`crate::ssh::SshConnector`].
//!
//! All messages on the SSH stdio stream use the checksummed 8-byte header
//! layout from [`chasm_shim_protocol::framing`] (`u32 LE len`, `u32 LE CRC-32`
//! over the length bytes and payload):
//!
//! Over SSH the server's shell comes first: what it prints when it starts is
//! skipped up to [`OUTPUT_MARKER`], which every remote command begins with.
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
//! A `--tunnel` bridge carries TCP streams instead, in the frames of
//! [`crate::tunnel::mux`], under the same envelope and handshake. An
//! `--attachment` bridge takes one file as [`BulkFrame`]s: its chunks in
//! order, then [`BulkFinish`], answered by [`BulkComplete`] or [`BulkError`].
//! A `--file` bridge takes one file of any size: [`BulkFile`] names it, and
//! once that is answered by a [`BulkAck`] of nothing its chunks follow, each
//! acknowledged, then [`BulkFinish`], answered by [`BulkStored`].
//! A `--read` bridge is asked for one file or list with [`BulkRead`] and
//! answers with [`BulkFound`] and the chunks, which the client acknowledges.
//! [`BulkError`] answers any of them instead.
//!
//! Because heartbeats are stripped by the bridge and never forwarded onto the
//! daemon or shim IPC socket, neither `chasmd` nor `chasm-shim` changes wire
//! format and heartbeat timeout enforcement lives strictly on the bridge.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use chasm_shim_protocol::framing::{HEADER_LEN, MAX_FRAME_LEN};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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
/// Frame tag naming the file a `--file` bridge is to take.
pub const TAG_BULK_FILE: u8 = 0x16;
/// Frame tag saying where a `--file` bridge put the file.
pub const TAG_BULK_STORED: u8 = 0x17;

/// First byte tag for [`BulkRead`].
pub const TAG_BULK_READ: u8 = 0x18;
/// First byte tag for [`BulkFound`].
pub const TAG_BULK_FOUND: u8 = 0x19;
/// The largest file a server gives, in bytes.
pub const MAX_READ_BYTES: u64 = 32 << 20;
/// How far a server is ahead of what the client says it has. Small, as a
/// chat's connection may share the way.
pub const READ_WINDOW: u64 = 512 << 10;

/// Maximum raw data bytes in a single [`TAG_BULK_CHUNK`] frame (256 KiB).
pub const MAX_BULK_CHUNK_LEN: usize = 256 << 10;
/// Default maximum compressed bundle size allowed on the bulk bridge (512 MiB).
pub const MAX_BULK_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
/// The largest file an `--attachment` bridge takes (32 MiB).
pub const MAX_ATTACHMENT_BYTES: usize = 32 << 20;
/// How long an `--attachment` bridge may take in all.
pub const ATTACHMENT_TIMEOUT: Duration = Duration::from_secs(60);
/// The bytes of a file in one chunk to a `--file` bridge. Small, so that a
/// slow connection still brings one within [`file_stall`].
pub const FILE_CHUNK: usize = 64 << 10;
/// How far a file's chunks go ahead of their acknowledgements. It bounds
/// what waits in the connection's buffers, which others may share.
pub const FILE_WINDOW: u64 = 4 << 20;
/// Interval between durable [`TAG_BULK_ACK`] progress frames (4 MiB).
pub const BULK_ACK_INTERVAL: u64 = 4 * 1024 * 1024;

/// Default interval between bridge heartbeat pings.
pub const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
/// Default idle duration after which the bridge expires and closes IPC.
pub const DEFAULT_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(20);
/// Default timeout for SSH connection setup and the bridge ready frame. Setup
/// takes about ten round trips, so this has to leave room for slow ones; ssh's
/// own `ConnectTimeout` gives up on a host that doesn't answer sooner.
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(45);
/// Default timeout for a stalled write on the bridge transport.
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(15);

/// How much of a frame is written at once. Small, so that a slow connection
/// takes one well within the write timeout.
const WRITE_PIECE: usize = 4 << 10;

/// Default maximum queued data frames in a bridge [`Outbox`].
pub const DEFAULT_MAX_DATA_FRAMES: usize = 1024;
/// Default maximum queued data bytes in a bridge [`Outbox`].
pub const DEFAULT_MAX_DATA_BYTES: usize = 32 << 20;
/// Default maximum queued control frames (pings/pongs) in a bridge [`Outbox`].
pub const DEFAULT_MAX_CONTROL_FRAMES: usize = 256;
/// Default maximum queued control bytes in a bridge [`Outbox`].
pub const DEFAULT_MAX_CONTROL_BYTES: usize = 64 << 10;

/// How long a `--file` bridge and its client wait for a sign of each other
/// before the transfer counts as stalled, however long it takes in all.
pub fn file_stall(timing: &BridgeTiming) -> Duration {
    timing.heartbeat_timeout * 3
}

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
    /// TCP streams to the server's loopback ports.
    Tunnel,
    /// One file for the channel's attachment store.
    Attachment,
    /// One picture of a page, for the agent that asked for it.
    Picture,
    /// One file of any size, for agents to read by its path.
    File,
    /// One file, or the list of a folder's files, for the client.
    Read,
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
    /// How the reporting `chasm` was installed: `Some(true)` from a headless
    /// archive, `Some(false)` as part of a desktop install, `None` when it
    /// can't tell (a checkout or custom layout) or the CLI predates the
    /// field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headless: Option<bool>,
}

impl BridgeStatus {
    /// Builds a non-compatible status snapshot for channels where no live,
    /// compatible daemon is reachable.
    pub fn unavailable(channel: String, daemon_state: DaemonState, client_protocol: u16) -> Self {
        Self {
            bridge_protocol: BRIDGE_PROTOCOL,
            channel,
            daemon_state,
            compatible: false,
            client_protocol,
            daemon_protocol: None,
            protocol_min: None,
            protocol_max: None,
            store_id: None,
            instance: None,
            build_id: None,
            build_seq: None,
            phase: None,
            scheduler_enabled: None,
            refusal: None,
            service_state: None,
            error: None,
            hostname: None,
            platform: None,
            headless: None,
        }
    }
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

/// The file a `--file` bridge is to take.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkFile {
    /// What it is called on the machine it comes from.
    pub name: String,
    pub bytes: u64,
}

/// Where a `--file` bridge put the file, once it is there whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkStored {
    /// Its absolute path on the server.
    pub path: String,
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

/// What the client wants of the server's projects' folders. Paths are
/// absolute or start with `~/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BulkRead {
    /// The file at `path`. Of one larger than `max` bytes only the first
    /// `max` if `cut`, else nothing.
    File { path: String, max: u64, cut: bool },
    /// The file at `path` as `rev`, a commit's or tree's hash, of the
    /// repository at `root` has it, unless it is larger than `max` bytes.
    /// Its path is relative to `root`.
    Revision {
        root: String,
        rev: String,
        path: String,
        max: u64,
    },
    /// The files under the folder `root`, as [`crate::read_file::Listing`],
    /// unless they are as in the one whose digest is `seen`.
    List {
        root: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<String>,
    },
}

/// What the server found, before its chunks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkFound {
    /// How many bytes the chunks have.
    pub bytes: u64,
    /// The file's whole size.
    #[serde(default)]
    pub size: u64,
    /// When the file was last written, in milliseconds since 1970.
    #[serde(default)]
    pub modified_ms: i64,
    /// A list's digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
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
    File(BulkFile),
    Stored(BulkStored),
    Read(BulkRead),
    Found(BulkFound),
    Ping(u64),
    Pong(u64),
}

/// Validates a transfer ID for safe use as both a ref component and filename.
pub fn validate_transfer_id(id: &str) -> Result<(), String> {
    chasm_core::remote::validate_transfer_id(id)
        .map_err(|reason| format!("invalid transfer_id {id:?}: {reason}"))
}

/// Formats raw bytes as lowercase hexadecimal.
pub fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Feeds up to `max_len` bytes from `path` into `hasher`, returning the number
/// of bytes read.
pub fn feed_file_prefix_into_hasher(
    path: &Path,
    max_len: u64,
    hasher: &mut Sha256,
) -> io::Result<u64> {
    let mut file = File::open(path)?;
    let mut read_total = 0u64;
    let mut buf = [0u8; 64 * 1024];
    while read_total < max_len {
        let want = ((max_len - read_total) as usize).min(buf.len());
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        read_total += n as u64;
    }
    Ok(read_total)
}

/// Computes the lowercase SHA-256 hex digest of up to the first `max_len`
/// bytes of `path`.
pub fn hash_file_prefix(path: &Path, max_len: u64) -> io::Result<String> {
    let mut hasher = Sha256::new();
    feed_file_prefix_into_hasher(path, max_len, &mut hasher)?;
    Ok(hex_lower(&hasher.finalize()))
}

/// Returns whether an inner daemon IPC payload decodes to
/// [`chasm_protocol::ClientMsg::ShutdownForUpgrade`].
pub fn is_shutdown_for_upgrade(payload: &[u8]) -> bool {
    // Fast skip before JSON decode for normal traffic; also check escaped JSON.
    (payload.windows(18).any(|w| w == b"ShutdownForUpgrade") || payload.contains(&b'\\'))
        && matches!(
            chasm_protocol::wire::decode::<chasm_protocol::ClientMsg>(payload),
            Ok(chasm_protocol::ClientMsg::ShutdownForUpgrade { .. })
        )
}

/// Capacity limits for a bridge [`Outbox`], with separate bounds so control
/// frames have reserved headroom during data bursts yet cannot grow unboundedly
/// under ping floods.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueLimits {
    pub max_data_frames: usize,
    pub max_data_bytes: usize,
    pub max_control_frames: usize,
    pub max_control_bytes: usize,
}

impl Default for QueueLimits {
    fn default() -> Self {
        Self {
            max_data_frames: DEFAULT_MAX_DATA_FRAMES,
            max_data_bytes: DEFAULT_MAX_DATA_BYTES,
            max_control_frames: DEFAULT_MAX_CONTROL_FRAMES,
            max_control_bytes: DEFAULT_MAX_CONTROL_BYTES,
        }
    }
}

/// How closing an [`Outbox`] handles frames that are already queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownMode {
    /// Deliver already-queued frames before stopping the writer.
    Drain,
    /// Discard queued frames immediately so the writer exits promptly.
    Abort,
}

/// Outbound framed bridge message with control priority over data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outbound {
    Control(Vec<u8>),
    Data(Vec<u8>),
}

struct OutboxState {
    control: VecDeque<Vec<u8>>,
    control_bytes: usize,
    data: VecDeque<Vec<u8>>,
    data_bytes: usize,
    closed: bool,
}

impl OutboxState {
    fn pop_next(&mut self) -> Option<Vec<u8>> {
        if let Some(frame) = self.control.pop_front() {
            self.control_bytes -= frame.len();
            return Some(frame);
        }
        if let Some(frame) = self.data.pop_front() {
            self.data_bytes -= frame.len();
            return Some(frame);
        }
        None
    }
}

enum NextFrame {
    Frame(Vec<u8>),
    SendPing,
    Closed,
}

/// Shared bounded outbound frame queue used by both `chasm bridge` and
/// [`crate::ssh::SshConnector`].
pub struct Outbox {
    state: Mutex<OutboxState>,
    wake: Condvar,
    limits: QueueLimits,
}

impl Outbox {
    pub fn new(limits: QueueLimits) -> Self {
        Self {
            state: Mutex::new(OutboxState {
                control: VecDeque::new(),
                control_bytes: 0,
                data: VecDeque::new(),
                data_bytes: 0,
                closed: false,
            }),
            wake: Condvar::new(),
            limits,
        }
    }

    /// Enqueues a control or data frame if the queue is open and within its
    /// configured limits. Returns `false` if closed or at capacity.
    pub fn enqueue(&self, item: Outbound) -> bool {
        let mut q = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if q.closed {
            return false;
        }
        match item {
            Outbound::Control(frame) => {
                let Some(next_bytes) = q.control_bytes.checked_add(frame.len()) else {
                    return false;
                };
                if q.control.len() >= self.limits.max_control_frames
                    || next_bytes > self.limits.max_control_bytes
                {
                    return false;
                }
                q.control_bytes = next_bytes;
                q.control.push_back(frame);
            }
            Outbound::Data(frame) => {
                let Some(next_bytes) = q.data_bytes.checked_add(frame.len()) else {
                    return false;
                };
                if q.data.len() >= self.limits.max_data_frames
                    || next_bytes > self.limits.max_data_bytes
                {
                    return false;
                }
                q.data_bytes = next_bytes;
                q.data.push_back(frame);
            }
        }
        self.wake.notify_all();
        true
    }

    pub fn enqueue_control(&self, frame: Vec<u8>) -> bool {
        self.enqueue(Outbound::Control(frame))
    }

    pub fn enqueue_data(&self, frame: Vec<u8>) -> bool {
        self.enqueue(Outbound::Data(frame))
    }

    /// Closes the queue and wakes the writer thread.
    pub fn close(&self, mode: ShutdownMode) {
        let mut q = self.state.lock().unwrap_or_else(|e| e.into_inner());
        q.closed = true;
        if mode == ShutdownMode::Abort {
            q.control.clear();
            q.control_bytes = 0;
            q.data.clear();
            q.data_bytes = 0;
        }
        self.wake.notify_all();
    }

    fn wait_next(&self, stop: &AtomicBool, last_ping: Instant, hb_interval: Duration) -> NextFrame {
        let mut q = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(frame) = q.pop_next() {
                return NextFrame::Frame(frame);
            }
            if q.closed || stop.load(Ordering::Acquire) {
                return NextFrame::Closed;
            }
            let wait = hb_interval.saturating_sub(last_ping.elapsed());
            if wait.is_zero() {
                return NextFrame::SendPing;
            }
            q = self
                .wake
                .wait_timeout(q, wait)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// Shared heartbeat, wake-probe, and stalled-write timing state for a bridge
/// connection.
pub struct HeartbeatState {
    started: Instant,
    last_peer_ms: AtomicU64,
    write_started_ms: AtomicU64,
    next_ping_seq: AtomicU64,
    wake_seq: AtomicU64,
    wake_timeout_ms: AtomicU64,
    wake_deadline_ms: AtomicU64,
}

impl Default for HeartbeatState {
    fn default() -> Self {
        Self::new()
    }
}

impl HeartbeatState {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            last_peer_ms: AtomicU64::new(1),
            write_started_ms: AtomicU64::new(0),
            next_ping_seq: AtomicU64::new(0),
            wake_seq: AtomicU64::new(0),
            wake_timeout_ms: AtomicU64::new(0),
            wake_deadline_ms: AtomicU64::new(0),
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis().max(1) as u64
    }

    /// Notes that bytes arrived from the peer, of a whole frame or not.
    ///
    /// An awaited wake pong gets its time anew: it may be queued behind the
    /// frame that is arriving. Bytes don't replace it, because those that
    /// were buffered before a sleep still arrive over a dead connection.
    pub fn note_peer_activity(&self) {
        let now = self.now_ms();
        self.last_peer_ms.store(now, Ordering::Release);
        let due = self.wake_deadline_ms.load(Ordering::Acquire);
        if due != 0 {
            let renewed = now.saturating_add(self.wake_timeout_ms.load(Ordering::Acquire));
            // Leaves a deadline that was met or armed again meanwhile.
            let _ = self.wake_deadline_ms.compare_exchange(
                due,
                renewed,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }

    pub fn note_pong(&self, seq: u64) {
        let waiting = self.wake_seq.load(Ordering::Acquire);
        if waiting != 0 && seq >= waiting {
            self.wake_deadline_ms.store(0, Ordering::Release);
        }
    }

    pub fn next_ping_seq(&self) -> u64 {
        self.next_ping_seq.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Advances the ping sequence counter and arms a bounded pong deadline.
    pub fn arm_wake_probe(&self, timeout: Duration) -> u64 {
        let seq = self.next_ping_seq();
        let timeout = timeout.as_millis() as u64;
        let deadline = self.now_ms().saturating_add(timeout);
        self.wake_timeout_ms.store(timeout, Ordering::Release);
        self.wake_seq.store(seq, Ordering::Release);
        self.wake_deadline_ms.store(deadline, Ordering::Release);
        seq
    }

    pub fn deadline(&self, timeout: Duration) -> Instant {
        let now = self.now_ms();
        let last = self.last_peer_ms.load(Ordering::Acquire);
        let hb_due = last.saturating_add(timeout.as_millis().max(1) as u64);
        let wake_due = self.wake_deadline_ms.load(Ordering::Acquire);
        let due = if wake_due != 0 {
            hb_due.min(wake_due)
        } else {
            hb_due
        };
        if due <= now {
            Instant::now()
        } else {
            Instant::now() + Duration::from_millis(due - now)
        }
    }

    pub fn heartbeat_expired(&self, timeout: Duration) -> bool {
        let last = self.last_peer_ms.load(Ordering::Acquire);
        self.now_ms().saturating_sub(last) >= timeout.as_millis().max(1) as u64
    }

    fn mark_write_start(&self) {
        self.write_started_ms
            .store(self.now_ms(), Ordering::Release);
    }

    fn mark_write_end(&self) {
        self.write_started_ms.store(0, Ordering::Release);
    }

    /// Writes `frame` in pieces, so that [`Self::write_stalled`] counts from
    /// the last piece the transport took.
    pub fn write_frame(&self, to: &mut impl Write, frame: &[u8]) -> io::Result<()> {
        let wrote = frame
            .chunks(WRITE_PIECE)
            .try_for_each(|piece| {
                self.mark_write_start();
                to.write_all(piece)
            })
            .and_then(|()| {
                self.mark_write_start();
                to.flush()
            });
        self.mark_write_end();
        wrote
    }

    /// Whether the transport has taken nothing of a frame for `timeout`.
    pub fn write_stalled(&self, timeout: Duration) -> bool {
        let started = self.write_started_ms.load(Ordering::Acquire);
        started != 0 && self.now_ms().saturating_sub(started) >= timeout.as_millis().max(1) as u64
    }
}

/// Runs the outbound bridge writer loop, sending queued frames (control before
/// data) and periodic heartbeat pings until `outbox` drains/aborts or a write
/// fails. Calls `on_error` when writing or flushing fails.
pub fn run_outbox_writer<W: Write>(
    mut writer: W,
    outbox: &Outbox,
    heartbeat: &HeartbeatState,
    stop: &AtomicBool,
    heartbeat_interval: Duration,
    on_error: impl FnOnce(),
) {
    let hb_interval = heartbeat_interval.max(Duration::from_millis(25));
    let mut last_ping = Instant::now();
    loop {
        let frame = match outbox.wait_next(stop, last_ping, hb_interval) {
            NextFrame::Frame(frame) => frame,
            NextFrame::SendPing => {
                last_ping = Instant::now();
                encode_ping_frame(heartbeat.next_ping_seq())
            }
            NextFrame::Closed => break,
        };
        if heartbeat.write_frame(&mut writer, &frame).is_err() {
            on_error();
            break;
        }
    }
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
        BulkFrame::File(v) => {
            payload.push(TAG_BULK_FILE);
            serde_json::to_writer(&mut payload, v)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        BulkFrame::Stored(v) => {
            payload.push(TAG_BULK_STORED);
            serde_json::to_writer(&mut payload, v)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        BulkFrame::Read(v) => {
            payload.push(TAG_BULK_READ);
            serde_json::to_writer(&mut payload, v)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        BulkFrame::Found(v) => {
            payload.push(TAG_BULK_FOUND);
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
        TAG_BULK_FILE => Ok(BulkFrame::File(
            serde_json::from_slice(rest).map_err(json_err)?,
        )),
        TAG_BULK_STORED => Ok(BulkFrame::Stored(
            serde_json::from_slice(rest).map_err(json_err)?,
        )),
        TAG_BULK_READ => Ok(BulkFrame::Read(
            serde_json::from_slice(rest).map_err(json_err)?,
        )),
        TAG_BULK_FOUND => Ok(BulkFrame::Found(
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

/// `stdout` as a file, which unlike it can be read while only borrowed.
#[cfg(not(unix))]
pub(crate) fn readable(stdout: &std::process::ChildStdout) -> io::Result<File> {
    use std::os::windows::io::AsHandle;
    Ok(File::from(stdout.as_handle().try_clone_to_owned()?))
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

/// What a command run over SSH prints before its own output. The server's
/// shell may print anything before it, such as from a `.bashrc`.
pub const OUTPUT_MARKER: &str = "chasm-output-9d41c7e2b85f";

/// How much a server's shell may print before [`OUTPUT_MARKER`].
pub const MAX_SHELL_NOISE: usize = 64 << 10;

/// Reads from `r` up to and with the line of [`OUTPUT_MARKER`], and nothing
/// after it.
pub fn skip_shell_noise(r: &mut impl Read) -> io::Result<()> {
    skip_noise(|byte| {
        loop {
            match r.read(byte) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                read => return read,
            }
        }
    })
}

/// [`skip_shell_noise`] of what `read` gets, a byte at a time so that none
/// of what follows is taken.
fn skip_noise(mut read: impl FnMut(&mut [u8]) -> io::Result<usize>) -> io::Result<()> {
    let marker = format!("{OUTPUT_MARKER}\n").into_bytes();
    let mut seen = Vec::new();
    while !seen.ends_with(&marker) {
        if seen.len() >= MAX_SHELL_NOISE + marker.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the server's shell prints too much when it starts",
            ));
        }
        let mut byte = [0];
        if read(&mut byte)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the server closed the connection before it answered",
            ));
        }
        seen.push(byte[0]);
    }
    Ok(())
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

/// Input of a bridge process whose writes fail once `stop` is set, even while
/// nobody reads them. The process's end doesn't free a write by itself, as
/// one that it started can hold the pipe open.
pub(crate) struct StoppableStdin<S> {
    stdin: std::process::ChildStdin,
    #[cfg_attr(not(unix), allow(dead_code))]
    stop: S,
}

impl<S: std::ops::Deref<Target = AtomicBool>> StoppableStdin<S> {
    pub fn new(stdin: std::process::ChildStdin, stop: S) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let fd = stdin.as_raw_fd();
            // SAFETY: `fd` is open for as long as `stdin`. The flag is on this
            // end of the pipe only, which no other process has.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Self { stdin, stop })
    }
}

impl<S: std::ops::Deref<Target = AtomicBool>> Write for StoppableStdin<S> {
    #[cfg(unix)]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        use std::os::unix::io::AsRawFd;
        loop {
            if self.stop.load(Ordering::Acquire) {
                // Not `Interrupted`, which `write_all` tries again.
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            match self.stdin.write(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                done => return done,
            }
            let mut pfd = libc::pollfd {
                fd: self.stdin.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: `pfd` points to one valid `pollfd` for the duration of the call.
            if unsafe { libc::poll(&mut pfd, 1, 100) } < 0 {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err);
                }
            }
        }
    }

    #[cfg(not(unix))]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stdin.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stdin.flush()
    }
}

/// Reads from a Unix file descriptor using `poll()` so reads time out or abort
/// cleanly without mutating `O_NONBLOCK` on inherited pipes or over-reading
/// past frame boundaries.
#[cfg(unix)]
pub mod polled {
    use std::cell::Cell;
    use std::io;
    use std::os::unix::io::RawFd;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use chasm_shim_protocol::framing::HEADER_LEN;

    use super::{
        BridgeFrame, BridgeHandshake, BulkFrame, MAX_BRIDGE_PAYLOAD_LEN, MAX_BULK_CHUNK_LEN,
        MAX_HANDSHAKE_FRAME_LEN, decode_bridge_frame, decode_bulk_frame, decode_handshake,
        parse_header, skip_noise, verify_checksum,
    };

    const POLL_SLICE: Duration = Duration::from_millis(100);

    /// [`super::skip_shell_noise`], consulting `deadline()` on every poll
    /// slice.
    pub fn skip_shell_noise(
        fd: RawFd,
        deadline: impl Fn() -> Option<Instant>,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        skip_noise(|byte| read_some(fd, byte, &deadline, stop))
    }

    /// Reads one [`BridgeHandshake`] frame consulting `deadline()` on every
    /// poll slice so cancellation interrupts slow SSH startups promptly.
    pub fn read_handshake(
        fd: RawFd,
        deadline: impl Fn() -> Option<Instant>,
        stop: &AtomicBool,
    ) -> io::Result<BridgeHandshake> {
        let Some(payload) = read_payload(fd, MAX_HANDSHAKE_FRAME_LEN, deadline, || {}, stop)?
        else {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "bridge closed before ready frame",
            ));
        };
        decode_handshake(&payload)
    }

    /// Reads one tagged [`BridgeFrame`], consulting `deadline()` on every poll
    /// slice and calling `heard()` whenever bytes arrive, so a frame may take
    /// any time to cross a slow connection while one that stops partway
    /// expires.
    pub fn read_bridge_frame(
        fd: RawFd,
        deadline: impl Fn() -> Option<Instant>,
        heard: impl Fn(),
        stop: &AtomicBool,
    ) -> io::Result<Option<BridgeFrame>> {
        read_payload(fd, MAX_BRIDGE_PAYLOAD_LEN, deadline, heard, stop)?
            .map(|payload| decode_bridge_frame(&payload))
            .transpose()
    }

    /// Reads one [`BulkFrame`] that must be whole by `deadline`.
    pub fn read_bulk_frame_by(
        fd: RawFd,
        deadline: Instant,
        stop: &AtomicBool,
    ) -> io::Result<Option<BulkFrame>> {
        read_payload(
            fd,
            MAX_BULK_CHUNK_LEN as u32 + 9,
            || Some(deadline),
            || {},
            stop,
        )?
        .map(|payload| decode_bulk_frame(&payload))
        .transpose()
    }

    /// Reads one [`BulkFrame`], timing out once nothing arrived for
    /// `silence`, or as soon as `canceled()`.
    pub fn read_bulk_frame(
        fd: RawFd,
        silence: Duration,
        canceled: impl Fn() -> bool,
        stop: &AtomicBool,
    ) -> io::Result<Option<BulkFrame>> {
        let last = Cell::new(Instant::now());
        let deadline = || match canceled() {
            true => Some(Instant::now()),
            false => Some(last.get() + silence),
        };
        let heard = || last.set(Instant::now());
        read_payload(fd, MAX_BULK_CHUNK_LEN as u32 + 9, deadline, heard, stop)?
            .map(|payload| decode_bulk_frame(&payload))
            .transpose()
    }

    /// Reads one checksummed frame payload using `poll()` before every
    /// `read()`, and calling `heard()` after each that got something.
    pub fn read_payload(
        fd: RawFd,
        max_len: u32,
        deadline: impl Fn() -> Option<Instant>,
        heard: impl Fn(),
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
                n => {
                    heard();
                    filled += n;
                }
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
                    heard();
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
    fn status_headless_is_optional_and_read_from_older_bridges() {
        let legacy = r#"{"bridge_protocol":1,"channel":"stable","daemon_state":"running",
            "compatible":true,"client_protocol":3,"platform":"linux-x86_64"}"#;
        let status: BridgeStatus = serde_json::from_str(legacy).unwrap();
        assert_eq!(status.headless, None);
        assert_eq!(status.platform.as_deref(), Some("linux-x86_64"));
        let json = serde_json::to_string(&status).unwrap();
        assert!(!json.contains("headless"), "{json}");

        let mut headless = status;
        headless.headless = Some(true);
        let json = serde_json::to_string(&headless).unwrap();
        assert!(json.contains(r#""headless":true"#), "{json}");
        let back: BridgeStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back.headless, Some(true));
    }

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
    fn what_a_shell_prints_first_is_skipped_up_to_a_limit() {
        let output = b"\x02\0\0\0answer\n";
        let after = |noise: &[u8]| {
            let mut all = noise.to_vec();
            all.extend(OUTPUT_MARKER.as_bytes());
            all.push(b'\n');
            all.extend(output);
            let mut left = &all[..];
            skip_shell_noise(&mut left).map(|()| left.to_vec())
        };
        // A last line without its end, bytes that aren't text, and part of
        // the marker.
        let part = &OUTPUT_MARKER.as_bytes()[..9];
        for noise in [&b""[..], b"Welcome!\n\nno newline", b"\xff\0\x1b[0m", part] {
            assert_eq!(after(noise).unwrap(), output);
        }
        assert_eq!(after(&vec![b'x'; MAX_SHELL_NOISE]).unwrap(), output);
        let endless = after(&vec![b'x'; MAX_SHELL_NOISE + 1]).unwrap_err();
        assert_eq!(endless.kind(), io::ErrorKind::InvalidData);
        let nothing = skip_shell_noise(&mut &b"Welcome!\n"[..]).unwrap_err();
        assert_eq!(nothing.kind(), io::ErrorKind::UnexpectedEof);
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

    #[test]
    fn outbox_enforces_separate_bounded_control_and_data_queues() {
        let limits = QueueLimits {
            max_data_frames: 2,
            max_data_bytes: 100,
            max_control_frames: 2,
            max_control_bytes: 40,
        };
        let outbox = Outbox::new(limits);

        // Fill data queue to capacity; third data frame is rejected.
        assert!(outbox.enqueue_data(vec![1; 10]));
        assert!(outbox.enqueue_data(vec![2; 10]));
        assert!(!outbox.enqueue_data(vec![3; 10]));

        // Control frames still have reserved headroom even when data is full,
        // and are themselves bounded against flooding.
        assert!(outbox.enqueue_control(vec![9; 10]));
        assert!(outbox.enqueue_control(vec![8; 10]));
        assert!(!outbox.enqueue_control(vec![7; 10]));

        // Control frames drain first in FIFO order, followed by data.
        let stop = AtomicBool::new(false);
        let far = Duration::from_secs(60);
        let now = Instant::now();
        outbox.close(ShutdownMode::Drain);
        assert!(matches!(
            outbox.wait_next(&stop, now, far),
            NextFrame::Frame(v) if v == [9; 10]
        ));
        assert!(matches!(
            outbox.wait_next(&stop, now, far),
            NextFrame::Frame(v) if v == [8; 10]
        ));
        assert!(matches!(
            outbox.wait_next(&stop, now, far),
            NextFrame::Frame(v) if v == [1; 10]
        ));
        assert!(matches!(
            outbox.wait_next(&stop, now, far),
            NextFrame::Frame(v) if v == [2; 10]
        ));
        assert!(matches!(
            outbox.wait_next(&stop, now, far),
            NextFrame::Closed
        ));

        // Abort discards queued frames immediately.
        let outbox = Outbox::new(limits);
        assert!(outbox.enqueue_data(vec![1; 10]));
        assert!(outbox.enqueue_control(vec![9; 10]));
        outbox.close(ShutdownMode::Abort);
        assert!(matches!(
            outbox.wait_next(&stop, now, far),
            NextFrame::Closed
        ));
    }

    #[test]
    fn heartbeat_state_wake_probe_clears_on_matching_or_newer_pong() {
        let hb = HeartbeatState::new();
        let seq = hb.arm_wake_probe(Duration::from_millis(500));
        assert_eq!(seq, 1);
        let armed = hb.wake_deadline_ms.load(Ordering::Acquire);
        assert!(armed > 0);
        // Older pong (0) does not clear it.
        hb.note_pong(0);
        assert_eq!(hb.wake_deadline_ms.load(Ordering::Acquire), armed);
        // Matching pong clears it.
        hb.note_pong(seq);
        assert_eq!(hb.wake_deadline_ms.load(Ordering::Acquire), 0);
    }

    #[test]
    fn arriving_bytes_renew_a_wake_probe_without_meeting_it() {
        let hb = HeartbeatState::new();
        // Nothing waits for a pong, and bytes don't make it so.
        hb.note_peer_activity();
        assert_eq!(hb.wake_deadline_ms.load(Ordering::Acquire), 0);

        hb.arm_wake_probe(Duration::from_millis(500));
        let armed = hb.wake_deadline_ms.load(Ordering::Acquire);
        std::thread::sleep(Duration::from_millis(5));
        hb.note_peer_activity();
        let renewed = hb.wake_deadline_ms.load(Ordering::Acquire);
        assert!(renewed > armed);
        assert!(
            hb.deadline(Duration::from_secs(60)) <= Instant::now() + Duration::from_millis(500)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_frame_that_stops_partway_times_out_from_its_last_byte() {
        use std::os::unix::io::AsRawFd;
        let (ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let frame = encode_bulk_frame(&BulkFrame::Chunk {
            offset: 0,
            data: vec![7; 64],
        })
        .unwrap();
        let started = Instant::now();
        let sender = std::thread::spawn(move || {
            for piece in frame.chunks(16).take(3) {
                theirs.write_all(piece).unwrap();
                std::thread::sleep(Duration::from_millis(200));
            }
            (theirs, Instant::now())
        });
        let silence = Duration::from_millis(500);
        let stop = AtomicBool::new(false);
        let err = polled::read_bulk_frame(ours.as_raw_fd(), silence, || false, &stop).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= Duration::from_millis(400) + silence);
        let (_theirs, quiet) = sender.join().unwrap();
        assert!(quiet.elapsed() < silence + Duration::from_millis(500));
    }

    #[cfg(unix)]
    #[test]
    fn a_write_nobody_reads_ends_once_stopped() {
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("60").stdin(std::process::Stdio::piped());
        let mut child = chasm_core::spawn::spawn(&mut cmd).unwrap();
        let stop = AtomicBool::new(false);
        let mut stdin = StoppableStdin::new(child.stdin.take().unwrap(), &stop).unwrap();
        std::thread::scope(|scope| {
            let writing = scope.spawn(|| stdin.write_all(&vec![7; 4 << 20]));
            std::thread::sleep(Duration::from_millis(200));
            assert!(!writing.is_finished());
            stop.store(true, Ordering::Release);
            let stopped = Instant::now();
            let ended = writing.join().unwrap().unwrap_err();
            assert_eq!(ended.kind(), io::ErrorKind::BrokenPipe);
            assert!(stopped.elapsed() < Duration::from_secs(30));
        });
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn a_write_stalls_from_the_last_piece_taken() {
        /// Takes a few pieces slowly, then none.
        struct Slow<'a>(&'a HeartbeatState, usize);
        impl Write for Slow<'_> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                assert!(!self.0.write_stalled(Duration::from_millis(100)));
                if self.1 == 0 {
                    std::thread::sleep(Duration::from_millis(120));
                    assert!(self.0.write_stalled(Duration::from_millis(100)));
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                self.1 -= 1;
                std::thread::sleep(Duration::from_millis(40));
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let hb = HeartbeatState::new();
        let frame = vec![0; WRITE_PIECE * 8];
        assert!(hb.write_frame(&mut Slow(&hb, 5), &frame).is_err());
        assert!(!hb.write_stalled(Duration::from_millis(0)));
    }

    #[test]
    fn shutdown_for_upgrade_detection_handles_plain_and_escaped_json() {
        let plain = chasm_protocol::wire::encode(&chasm_protocol::ClientMsg::ShutdownForUpgrade {
            build_seq: 42,
        })
        .unwrap();
        // `wire::encode` prefixes the length/CRC header; pass just the JSON payload.
        assert!(is_shutdown_for_upgrade(&plain[HEADER_LEN..]));

        let escaped = br#"{"ShutdownFor\u0055pgrade":{"build_seq":42}}"#;
        assert!(is_shutdown_for_upgrade(escaped));

        let other = br#"{"Unsubscribe":{"sub":1}}"#;
        assert!(!is_shutdown_for_upgrade(other));
    }
}
