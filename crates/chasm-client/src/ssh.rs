//! SSH-backed [`Connector`] and terminal-stream opener with pre-`ClientCore`
//! identity verification.
//!
//! [`SshConnector`] invokes `chasm bridge` over a locked-down `ssh -T` exec
//! session (strict host key verification, batch mode, no agent/X11/port
//! forwarding, bounded connect/startup timeouts, optional ControlMaster reuse,
//! stderr drained separately). For tests, [`SshTransport::Command`] runs a
//! custom local command speaking the same bridge protocol.
//!
//! Identity enforcement happens **before** `ClientCore` ever receives
//! `ServerMsg::Welcome`, so pending actions are never replayed to a changed
//! store or channel. A same-store daemon restart (`Welcome.instance` changes
//! while `store_id` stays pinned) reconnects cleanly. Automatic
//! `ShutdownForUpgrade` and local daemon startup are never attempted.

mod failure;

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chasm_core::channel::Channel;
use chasm_core::ipc::IpcStream;
use chasm_model::{InstanceId, RunSeq, TerminalId};
use chasm_protocol::{ClientMsg, Refusal, ServerMsg};
use chasm_shim_protocol::framing::write_frame;
use sha2::{Digest, Sha256};

use crate::bridge::{
    BRIDGE_PROTOCOL, BRIDGE_READY_MAGIC, BridgeErrorCode, BridgeFrame, BridgeHandshake, BridgeMode,
    BridgeReady, BridgeStatus, BridgeTiming, BulkFinish, BulkFrame, HeartbeatState,
    MAX_ATTACHMENT_BYTES, MAX_BULK_BUNDLE_BYTES, MAX_BULK_CHUNK_LEN, MAX_DATA_PAYLOAD_LEN,
    OUTPUT_MARKER, Outbox, QueueLimits, ShutdownMode, encode_bridge_frame, encode_ping_frame,
    encode_pong_frame, feed_file_prefix_into_hasher, hex_lower, is_shutdown_for_upgrade,
    run_outbox_writer, sanitize_snippet, skip_shell_noise, validate_destination,
    validate_sha256_hex, validate_store_id, validate_transfer_id, write_bulk_frame,
};
use crate::conn::Connector;
use crate::core::IdentityMismatch;
use crate::terminal::{ShimConnector, Target as TerminalTarget};

pub use failure::SshFailure;

/// Maximum bytes retained from remote stderr for diagnostics.
const MAX_STDERR_TAIL: usize = 16 << 10;
/// Bounded wait for a wake-probe pong before tearing down a half-open stream.
const WAKE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Argument that starts a bridge in [`BridgeMode::Tunnel`].
const TUNNEL_ARG: &str = "--tunnel";
/// Argument that starts a bridge in [`BridgeMode::Attachment`].
const ATTACHMENT_ARG: &str = "--attachment";
/// Argument that starts a bridge in [`BridgeMode::Picture`].
const PICTURE_ARG: &str = "--picture";
/// Argument that starts a bridge in [`BridgeMode::File`].
const FILE_ARG: &str = "--file";
/// Argument that starts a bridge in [`BridgeMode::Read`].
const READ_ARG: &str = "--read";
/// Grace wait for a bridge child to exit on clean EOF before SIGKILL.
const CHILD_EXIT_GRACE: Duration = Duration::from_millis(500);

/// Persistent identity of a remote Chasm daemon store.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HostIdentity {
    pub store_id: String,
    pub channel: String,
}

/// Outcome of registering an SSH alias in [`AliasRegistry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AliasOutcome {
    Added,
    Duplicate { existing_alias: String },
}

/// Tracks SSH aliases by resolved [`HostIdentity`] so aliases pointing at the
/// same `(store_id, channel)` are deduplicated.
#[derive(Clone, Debug, Default)]
pub struct AliasRegistry {
    by_identity: BTreeMap<HostIdentity, String>,
}

impl AliasRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `alias` for `identity`. If another alias already maps to the
    /// same `(store_id, channel)`, returns [`AliasOutcome::Duplicate`] with
    /// the canonical existing alias.
    pub fn register(&mut self, alias: impl Into<String>, identity: HostIdentity) -> AliasOutcome {
        let alias = alias.into();
        if let Some(existing) = self.by_identity.get(&identity) {
            if existing == &alias {
                AliasOutcome::Added
            } else {
                AliasOutcome::Duplicate {
                    existing_alias: existing.clone(),
                }
            }
        } else {
            self.by_identity.insert(identity, alias);
            AliasOutcome::Added
        }
    }

    pub fn canonical_alias(&self, identity: &HostIdentity) -> Option<&str> {
        self.by_identity.get(identity).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.by_identity.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_identity.is_empty()
    }
}

/// OpenSSH transport options for [`SshTransport::Ssh`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshOptions {
    pub destination: String,
    pub remote_bin: String,
    pub ssh_bin: PathBuf,
    pub connect_timeout: Duration,
    pub server_alive_interval: Duration,
    pub server_alive_count_max: u32,
    /// Optional OpenSSH `ControlPath` for reusing authenticated connections.
    pub control_path: Option<PathBuf>,
    pub control_persist: Duration,
}

impl SshOptions {
    pub fn new(destination: impl Into<String>) -> Self {
        Self {
            destination: destination.into(),
            remote_bin: "chasm".into(),
            ssh_bin: PathBuf::from("ssh"),
            connect_timeout: Duration::from_secs(10),
            server_alive_interval: Duration::from_secs(5),
            server_alive_count_max: 3,
            control_path: None,
            control_persist: Duration::from_secs(60),
        }
    }
}

/// How [`SshConnector`] spawns `chasm bridge`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshTransport {
    /// Fixed hardened `ssh -T` exec invocation.
    Ssh(SshOptions),
    /// Direct custom command for tests (receives bridge arguments appended).
    Command {
        program: PathBuf,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
}

/// Configuration for [`SshConnector`], [`fetch_status`], and
/// [`open_terminal_stream`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshConfig {
    pub transport: SshTransport,
    pub channel: String,
    /// Pinned remote `store_id`. When set, connecting to any daemon reporting
    /// a different or empty `store_id` fails closed before `ClientCore` sees
    /// `Welcome`.
    pub pinned_store_id: Option<String>,
    pub timing: BridgeTiming,
}

impl SshConfig {
    pub fn new(transport: SshTransport, channel: impl Into<String>) -> Self {
        Self {
            transport,
            channel: channel.into(),
            pinned_store_id: None,
            timing: BridgeTiming::default(),
        }
    }

    pub fn with_pinned_store_id(mut self, store_id: impl Into<String>) -> Self {
        self.pinned_store_id = Some(store_id.into());
        self
    }

    pub fn with_timing(mut self, timing: BridgeTiming) -> Self {
        self.timing = timing;
        self
    }

    fn validate(&self) -> Result<(), String> {
        Channel::parse(&self.channel).map_err(|e| e.to_string())?;
        if let Some(pin) = &self.pinned_store_id {
            validate_store_id(pin)?;
        }
        if let SshTransport::Ssh(opts) = &self.transport {
            validate_destination(&opts.destination)?;
            if opts.remote_bin.is_empty()
                || opts
                    .remote_bin
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\0'))
            {
                return Err(format!("invalid remote chasm path {:?}", opts.remote_bin));
            }
        }
        Ok(())
    }

    fn destination_label(&self) -> String {
        match &self.transport {
            SshTransport::Ssh(opts) => opts.destination.clone(),
            SshTransport::Command { program, .. } => program.display().to_string(),
        }
    }
}

/// Errors produced by [`fetch_status`] and [`open_terminal_stream`].
#[derive(Debug)]
pub enum SshError {
    InvalidConfig(String),
    Identity(IdentityMismatch),
    ProtocolMismatch {
        message: String,
        protocol: Option<u16>,
        build_seq: Option<u64>,
    },
    Bridge {
        code: BridgeErrorCode,
        message: String,
    },
    /// The server's `chasm` is too old for what was asked of it.
    Outdated,
    Io(io::Error),
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid SSH config: {msg}"),
            Self::Identity(mismatch) => write!(f, "{mismatch}"),
            Self::ProtocolMismatch { message, .. } => write!(f, "protocol mismatch: {message}"),
            Self::Bridge { message, .. } => write!(f, "{message}"),
            Self::Outdated => f.write_str("the server's chasm is too old for this"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for SshError {}

impl From<io::Error> for SshError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Shared state between [`SshConnector`], its [`SshHandle`], and the active
/// bridge proxy.
#[derive(Default)]
struct SharedState {
    identity_mismatch: Option<IdentityMismatch>,
    observed_identity: Option<HostIdentity>,
    last_instance: Option<InstanceId>,
    stderr_tail: String,
    active: Option<Arc<ActiveProxy>>,
}

/// Control handle for probing or inspecting an active [`SshConnector`].
#[derive(Clone, Default)]
pub struct SshHandle {
    shared: Arc<Mutex<SharedState>>,
}

impl SshHandle {
    /// Sends an immediate bridge-level heartbeat ping on the active stream and
    /// arms a bounded pong deadline so a half-open connection closes promptly
    /// after wake. Returns `true` if a live proxy was probed.
    pub fn probe_wake(&self) -> bool {
        let active = self.lock().active.clone();
        match active {
            Some(proxy) => proxy.probe_wake(),
            None => false,
        }
    }

    pub fn identity_mismatch(&self) -> Option<IdentityMismatch> {
        self.lock().identity_mismatch.clone()
    }

    pub fn observed_identity(&self) -> Option<HostIdentity> {
        self.lock().observed_identity.clone()
    }

    pub fn last_instance(&self) -> Option<InstanceId> {
        self.lock().last_instance
    }

    pub fn stderr_tail(&self) -> String {
        self.lock().stderr_tail.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SharedState> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Connects to a remote `chasmd` over `ssh -T <dest> chasm bridge`.
pub struct SshConnector {
    config: SshConfig,
    handle: SshHandle,
}

impl SshConnector {
    pub fn new(config: SshConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            config,
            handle: SshHandle::default(),
        })
    }

    pub fn handle(&self) -> SshHandle {
        self.handle.clone()
    }

    pub fn config(&self) -> &SshConfig {
        &self.config
    }

    /// Updates the pinned `store_id` for deliberate re-pairing and clears any
    /// prior identity mismatch.
    pub fn re_pair(&mut self, store_id: String) -> Result<(), String> {
        validate_store_id(&store_id)?;
        self.config.pinned_store_id = Some(store_id);
        self.handle.lock().identity_mismatch = None;
        Ok(())
    }

    /// Opens a separate verified SSH stream attached to a remote terminal run.
    pub fn open_terminal_stream(
        &self,
        terminal: TerminalId,
        run: RunSeq,
    ) -> Result<RemoteTerminalStream, SshError> {
        open_terminal_stream(&self.config, terminal, run)
    }

    /// Runs `chasm bridge --status` over the configured transport.
    pub fn fetch_status(&self) -> Result<BridgeStatus, SshError> {
        fetch_status(&self.config)
    }
}

impl Connector for SshConnector {
    fn connect(&mut self) -> io::Result<IpcStream> {
        if let Some(mismatch) = self.handle.identity_mismatch() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                mismatch.to_string(),
            ));
        }
        match open_bridge(
            &self.config,
            BridgeMode::Daemon,
            None,
            Some(self.handle.clone()),
        ) {
            Ok((stream, _ready)) => Ok(stream),
            Err(SshError::Identity(mismatch)) => {
                self.handle.lock().identity_mismatch = Some(mismatch.clone());
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    mismatch.to_string(),
                ))
            }
            Err(err) => Err(io::Error::other(err.to_string())),
        }
    }

    fn reset(&mut self) {
        self.handle.lock().identity_mismatch = None;
    }

    fn identity_mismatch(&self) -> Option<IdentityMismatch> {
        self.handle.identity_mismatch()
    }

    /// Bounded stale-lock retry window exceeding `DEFAULT_HEARTBEAT_TIMEOUT`
    /// so a dying half-open remote bridge expires and releases `ui.lock`
    /// before a second-app conflict is reported.
    fn ui_lock_retry_window(&self) -> Option<Duration> {
        Some(
            self.config
                .timing
                .heartbeat_timeout
                .saturating_add(Duration::from_secs(10)),
        )
    }

    /// Remote connectors never trigger automatic `ShutdownForUpgrade`.
    fn upgrade(&mut self, _hello: &ClientMsg, _refusal: &Refusal) -> bool {
        false
    }
}

/// Active verified bridge stream to a remote terminal PTY shim.
pub struct RemoteTerminalStream {
    pub stream: IpcStream,
    pub ready: BridgeReady,
    pub handle: SshHandle,
}

/// Implements [`ShimConnector`] over `chasm bridge --terminal`.
pub struct RemoteTerminalConnector {
    config: SshConfig,
    handle: SshHandle,
}

impl RemoteTerminalConnector {
    pub fn new(config: SshConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            config,
            handle: SshHandle::default(),
        })
    }

    pub fn handle(&self) -> SshHandle {
        self.handle.clone()
    }
}

impl ShimConnector for RemoteTerminalConnector {
    fn connect(&mut self, target: &TerminalTarget) -> io::Result<IpcStream> {
        if target.channel != self.config.channel {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                IdentityMismatch::ChannelChanged {
                    expected: self.config.channel.clone(),
                    actual: target.channel.clone(),
                }
                .to_string(),
            ));
        }
        let terminal: TerminalId = target
            .session_id
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid terminal id"))?;
        let run_num: u32 = target
            .run_id
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid run sequence"))?;
        let run = RunSeq(run_num);
        let remote = open_terminal_with_handle(&self.config, terminal, run, self.handle.clone())
            .map_err(|e| match e {
                SshError::Identity(_) => {
                    io::Error::new(io::ErrorKind::PermissionDenied, e.to_string())
                }
                SshError::InvalidConfig(_) => {
                    io::Error::new(io::ErrorKind::InvalidInput, e.to_string())
                }
                other => io::Error::other(other.to_string()),
            })?;
        Ok(remote.stream)
    }

    fn should_retry(&self, err: &io::Error) -> bool {
        !matches!(
            err.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidInput
        )
    }
}

/// Opens a separate verified SSH stream attached to a remote terminal run's
/// live PTY shim.
pub fn open_terminal_stream(
    config: &SshConfig,
    terminal: TerminalId,
    run: RunSeq,
) -> Result<RemoteTerminalStream, SshError> {
    open_terminal_with_handle(config, terminal, run, SshHandle::default())
}

fn open_terminal_with_handle(
    config: &SshConfig,
    terminal: TerminalId,
    run: RunSeq,
    handle: SshHandle,
) -> Result<RemoteTerminalStream, SshError> {
    config.validate().map_err(SshError::InvalidConfig)?;
    let (stream, ready) = open_bridge(
        config,
        BridgeMode::Terminal,
        Some((terminal, run)),
        Some(handle.clone()),
    )?;
    Ok(RemoteTerminalStream {
        stream,
        ready,
        handle,
    })
}

/// Verified receipt returned by [`upload_transfer_bundle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferUploadReceipt {
    pub transfer_id: String,
    pub received_bytes: u64,
    pub sha256: String,
    pub resumed_from: u64,
}

/// Verified receipt returned by [`download_transfer_bundle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferDownloadReceipt {
    pub transfer_id: String,
    pub received_bytes: u64,
    pub sha256: String,
}

/// Uploads a local bundle file over a dedicated `chasm bridge --transfer-upload`
/// stream, keeping bulk bytes completely off the interactive `chasmd` command
/// stream. Verifies `store_id`/channel, supports prefix-SHA256 resume, and
/// waits for atomic staging confirmation.
pub fn upload_transfer_bundle(
    config: &SshConfig,
    transfer_id: &str,
    local_bundle: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
    max_bytes: u64,
    on_progress: impl FnMut(u64),
) -> Result<TransferUploadReceipt, SshError> {
    upload_transfer_bundle_with_cancel(
        config,
        transfer_id,
        local_bundle,
        expected_bytes,
        expected_sha256,
        max_bytes,
        None,
        on_progress,
    )
}

/// Like [`upload_transfer_bundle`], with an optional cancellation flag that
/// stops streaming and terminates the remote bridge process promptly so the
/// remote `.lock` file is released.
#[allow(clippy::too_many_arguments)]
pub fn upload_transfer_bundle_with_cancel(
    config: &SshConfig,
    transfer_id: &str,
    local_bundle: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
    max_bytes: u64,
    cancel: Option<Arc<AtomicBool>>,
    mut on_progress: impl FnMut(u64),
) -> Result<TransferUploadReceipt, SshError> {
    let cancel = cancel.unwrap_or_default();
    let is_canceled = || cancel.load(Ordering::Acquire);
    let canceled_err = || {
        SshError::Io(io::Error::new(
            io::ErrorKind::Interrupted,
            "bulk transfer upload canceled",
        ))
    };
    if is_canceled() {
        return Err(canceled_err());
    }
    config.validate().map_err(SshError::InvalidConfig)?;
    if config.pinned_store_id.is_none() {
        return Err(SshError::InvalidConfig(
            "pinned_store_id is required for bulk transfer uploads".into(),
        ));
    }
    validate_transfer_id(transfer_id).map_err(SshError::InvalidConfig)?;
    let expected_sha256 = validate_sha256_hex(expected_sha256).map_err(SshError::InvalidConfig)?;
    let cap = max_bytes.min(MAX_BULK_BUNDLE_BYTES);
    if expected_bytes == 0 || expected_bytes > cap {
        return Err(SshError::Bridge {
            code: BridgeErrorCode::BundleTooLarge,
            message: format!("bundle size {expected_bytes} exceeds cap {cap}"),
        });
    }
    let meta = fs::metadata(local_bundle)?;
    if meta.len() != expected_bytes {
        return Err(SshError::InvalidConfig(format!(
            "local bundle length {} does not match expected {expected_bytes}",
            meta.len()
        )));
    }
    let store_id = config.pinned_store_id.clone().expect("checked");
    let args = vec![
        "bridge".to_owned(),
        "--channel".to_owned(),
        config.channel.clone(),
        "--store-id".to_owned(),
        store_id,
        "--transfer-upload".to_owned(),
        transfer_id.to_owned(),
        "--expected-bytes".to_owned(),
        expected_bytes.to_string(),
        "--expected-sha256".to_owned(),
        expected_sha256.clone(),
        "--max-bytes".to_owned(),
        cap.to_string(),
    ];
    let or_canceled = |err| if is_canceled() { canceled_err() } else { err };
    let (mut proc, ready) = handshake_bridge(
        config,
        BridgeMode::TransferUpload,
        None,
        &args,
        None,
        &cancel,
    )
    .map_err(or_canceled)?;
    if is_canceled() {
        return Err(canceled_err());
    }
    let mut child_stdin = proc
        .take_stdin()
        .ok_or_else(|| io::Error::other("missing bridge stdin pipe"))?;
    let child_stdout = proc
        .take_stdout()
        .ok_or_else(|| io::Error::other("missing bridge stdout pipe"))?;
    let stop = Arc::new(AtomicBool::new(false));
    if ready.transfer_id.as_deref() != Some(transfer_id)
        || ready.total_bytes != Some(expected_bytes)
        || ready
            .sha256
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
            != Some(expected_sha256.as_str())
    {
        return Err(SshError::Bridge {
            code: BridgeErrorCode::InvalidTransfer,
            message: "bridge ready frame did not match requested transfer identity or digest"
                .into(),
        });
    }

    // First frame is either BulkFrame::Complete (already staged) or Resume.
    let first = next_bulk_frame(
        config,
        &mut proc,
        &child_stdout,
        &cancel,
        "bridge closed before resume frame",
    )
    .map_err(or_canceled)?;
    let start_offset = match first {
        BulkFrame::Complete(done) => {
            proc.wait_disarm();
            if done.received_bytes != expected_bytes || done.sha256 != expected_sha256 {
                return Err(SshError::Bridge {
                    code: BridgeErrorCode::Internal,
                    message: "bridge returned mismatched completion receipt".into(),
                });
            }
            on_progress(done.received_bytes);
            return Ok(TransferUploadReceipt {
                transfer_id: transfer_id.to_owned(),
                received_bytes: done.received_bytes,
                sha256: done.sha256,
                resumed_from: expected_bytes,
            });
        }
        BulkFrame::Resume(resume) => {
            if resume.offset > 0 && resume.offset <= expected_bytes {
                let local_prefix = hash_local_prefix(local_bundle, resume.offset)?;
                if local_prefix == resume.prefix_sha256.to_ascii_lowercase() {
                    resume.offset
                } else {
                    0
                }
            } else {
                0
            }
        }
        BulkFrame::Error(err) => {
            return Err(SshError::Bridge {
                code: BridgeErrorCode::Internal,
                message: format!("{}: {}", err.code, err.message),
            });
        }
        other => {
            return Err(SshError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected bulk frame {other:?}"),
            )));
        }
    };

    let mut file = File::open(local_bundle)?;
    file.seek(SeekFrom::Start(start_offset))?;
    let expected_sha_writer = expected_sha256.clone();
    let max_reported = std::sync::atomic::AtomicU64::new(start_offset);
    let mut emit_progress = |bytes: u64| {
        let prev = max_reported.fetch_max(bytes, Ordering::AcqRel);
        if bytes > prev {
            on_progress(bytes);
        }
    };
    if start_offset > 0 {
        emit_progress(start_offset);
    }

    // Stream chunks on a dedicated writer thread while reading Ack/Ping/Error/
    // Complete concurrently so early server errors are never masked by BrokenPipe.
    let writer_stop = stop.clone();
    let writer_cancel = cancel.clone();
    let writer = thread::spawn(move || -> io::Result<()> {
        let mut offset = start_offset;
        let mut buf = vec![0u8; MAX_BULK_CHUNK_LEN];
        while offset < expected_bytes {
            if writer_stop.load(Ordering::Acquire) || writer_cancel.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "bulk transfer upload canceled",
                ));
            }
            let want = ((expected_bytes - offset) as usize).min(buf.len());
            let n = file.read(&mut buf[..want])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "local bundle ended early",
                ));
            }
            write_bulk_frame(
                &mut child_stdin,
                &BulkFrame::Chunk {
                    offset,
                    data: buf[..n].to_vec(),
                },
            )?;
            offset += n as u64;
        }
        if writer_stop.load(Ordering::Acquire) || writer_cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "bulk transfer upload canceled",
            ));
        }
        write_bulk_frame(
            &mut child_stdin,
            &BulkFrame::Finish(BulkFinish {
                total_bytes: expected_bytes,
                sha256: expected_sha_writer,
            }),
        )?;
        Ok(())
    });

    let read_res: Result<TransferUploadReceipt, SshError> = loop {
        if is_canceled() {
            break Err(canceled_err());
        }
        let frame = match next_bulk_frame(
            config,
            &mut proc,
            &child_stdout,
            &cancel,
            "bridge closed before completion receipt",
        ) {
            Ok(frame) => frame,
            Err(e) => break Err(or_canceled(e)),
        };
        match frame {
            BulkFrame::Ack(ack) => emit_progress(ack.received_bytes),
            BulkFrame::Ping(_) | BulkFrame::Pong(_) => {}
            BulkFrame::Complete(done) => {
                if done.received_bytes != expected_bytes || done.sha256 != expected_sha256 {
                    break Err(SshError::Bridge {
                        code: BridgeErrorCode::Internal,
                        message: "bridge returned mismatched completion receipt".into(),
                    });
                }
                emit_progress(done.received_bytes);
                break Ok(TransferUploadReceipt {
                    transfer_id: transfer_id.to_owned(),
                    received_bytes: done.received_bytes,
                    sha256: done.sha256,
                    resumed_from: start_offset,
                });
            }
            BulkFrame::Error(err) => {
                break Err(SshError::Bridge {
                    code: BridgeErrorCode::Internal,
                    message: format!("{}: {}", err.code, err.message),
                });
            }
            other => {
                break Err(SshError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected bulk frame {other:?}"),
                )));
            }
        }
    };
    match read_res {
        Ok(receipt) => {
            // Do not set `stop` on success so a finishing writer thread never
            // produces a spurious `Interrupted` error after server verification.
            let write_res = writer.join();
            proc.wait_disarm();
            if let Ok(Err(e)) = write_res {
                return Err(SshError::Io(e));
            }
            Ok(receipt)
        }
        Err(err) => {
            // Kill the child before joining the writer so a stalled remote peer
            // that stopped reading stdin cannot deadlock `writer.join()`.
            stop.store(true, Ordering::Release);
            proc.terminate();
            let _ = writer.join();
            Err(err)
        }
    }
}

/// Downloads a staged bundle over a dedicated `chasm bridge --transfer-download`
/// stream, verifying byte length and SHA-256 before atomically renaming into
/// `dest_path`.
pub fn download_transfer_bundle(
    config: &SshConfig,
    transfer_id: &str,
    transfer_kind: &str,
    dest_path: &Path,
    max_bytes: u64,
    on_progress: impl FnMut(u64),
) -> Result<TransferDownloadReceipt, SshError> {
    download_transfer_bundle_with_cancel(
        config,
        transfer_id,
        transfer_kind,
        dest_path,
        max_bytes,
        None,
        on_progress,
    )
}

/// Like [`download_transfer_bundle`], with an optional cancellation flag that
/// terminates the remote bridge promptly. If an existing local `.part` is
/// larger than the remote bundle (or rejected as an invalid offset), it is
/// removed and retried cleanly from offset 0.
pub fn download_transfer_bundle_with_cancel(
    config: &SshConfig,
    transfer_id: &str,
    transfer_kind: &str,
    dest_path: &Path,
    max_bytes: u64,
    cancel: Option<Arc<AtomicBool>>,
    mut on_progress: impl FnMut(u64),
) -> Result<TransferDownloadReceipt, SshError> {
    let cancel = cancel.unwrap_or_default();
    let is_canceled = || cancel.load(Ordering::Acquire);
    let canceled_err = || {
        SshError::Io(io::Error::new(
            io::ErrorKind::Interrupted,
            "bulk transfer download canceled",
        ))
    };
    if is_canceled() {
        return Err(canceled_err());
    }
    config.validate().map_err(SshError::InvalidConfig)?;
    if config.pinned_store_id.is_none() {
        return Err(SshError::InvalidConfig(
            "pinned_store_id is required for bulk transfer downloads".into(),
        ));
    }
    validate_transfer_id(transfer_id).map_err(SshError::InvalidConfig)?;
    let cap = max_bytes.min(MAX_BULK_BUNDLE_BYTES);
    let part_path = dest_path.with_extension("part");

    for attempt in 0..2 {
        if is_canceled() {
            return Err(canceled_err());
        }
        let resume_offset = if attempt == 0 {
            match fs::symlink_metadata(&part_path) {
                Ok(m) if m.is_file() && m.len() <= cap => m.len(),
                Ok(_) => {
                    let _ = fs::remove_file(&part_path);
                    0
                }
                Err(_) => 0,
            }
        } else {
            let _ = fs::remove_file(&part_path);
            0
        };
        let store_id = config.pinned_store_id.clone().expect("checked");
        let args = vec![
            "bridge".to_owned(),
            "--channel".to_owned(),
            config.channel.clone(),
            "--store-id".to_owned(),
            store_id,
            "--transfer-download".to_owned(),
            transfer_id.to_owned(),
            "--transfer-kind".to_owned(),
            transfer_kind.to_owned(),
            "--offset".to_owned(),
            resume_offset.to_string(),
            "--max-bytes".to_owned(),
            cap.to_string(),
        ];
        let (mut proc, ready) = match handshake_bridge(
            config,
            BridgeMode::TransferDownload,
            None,
            &args,
            None,
            &cancel,
        ) {
            Ok(started) => started,
            Err(_) if is_canceled() => return Err(canceled_err()),
            Err(SshError::Bridge {
                code: BridgeErrorCode::InvalidTransfer,
                ..
            }) if attempt == 0 && resume_offset > 0 => {
                let _ = fs::remove_file(&part_path);
                continue;
            }
            Err(err) => return Err(err),
        };
        if is_canceled() {
            return Err(canceled_err());
        }
        let _child_stdin = proc.take_stdin();
        let child_stdout = proc
            .take_stdout()
            .ok_or_else(|| io::Error::other("missing bridge stdout pipe"))?;
        if ready.transfer_id.as_deref() != Some(transfer_id) {
            return Err(SshError::Bridge {
                code: BridgeErrorCode::InvalidTransfer,
                message: "download ready frame did not match requested transfer_id".into(),
            });
        }
        let total_bytes = ready.total_bytes.ok_or_else(|| {
            SshError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "download ready frame omitted total_bytes",
            ))
        })?;
        if attempt == 0 && resume_offset > total_bytes {
            proc.terminate();
            let _ = fs::remove_file(&part_path);
            continue;
        }
        let expected_sha = ready
            .sha256
            .as_deref()
            .ok_or_else(|| {
                SshError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "download ready frame omitted sha256",
                ))
            })?
            .to_ascii_lowercase();
        if total_bytes > cap {
            return Err(SshError::Bridge {
                code: BridgeErrorCode::BundleTooLarge,
                message: format!("download bundle size {total_bytes} exceeds cap {cap}"),
            });
        }

        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut hasher = Sha256::new();
        let (mut file, mut received) = if resume_offset > 0 && resume_offset <= total_bytes {
            feed_file_prefix_into_hasher(&part_path, resume_offset, &mut hasher)?;
            let mut f = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&part_path)?;
            f.seek(SeekFrom::Start(resume_offset))?;
            (f, resume_offset)
        } else {
            (File::create(&part_path)?, 0u64)
        };
        loop {
            if is_canceled() {
                let _ = file.sync_all();
                return Err(canceled_err());
            }
            let frame = match next_bulk_frame(
                config,
                &mut proc,
                &child_stdout,
                &cancel,
                "download stream ended before Finish frame",
            ) {
                Ok(frame) => frame,
                Err(e) => {
                    // Keep partial file on transport interruption so retry can resume.
                    let _ = file.sync_all();
                    return Err(if is_canceled() { canceled_err() } else { e });
                }
            };
            match frame {
                BulkFrame::Chunk { offset, data } => {
                    if offset != received
                        || received.saturating_add(data.len() as u64) > total_bytes
                    {
                        let _ = fs::remove_file(&part_path);
                        return Err(SshError::Io(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "download chunk offset or length mismatch",
                        )));
                    }
                    file.write_all(&data)?;
                    hasher.update(&data);
                    received += data.len() as u64;
                    on_progress(received);
                }
                BulkFrame::Finish(fin) => {
                    let actual_sha = hex_lower(&hasher.finalize());
                    if received != total_bytes
                        || fin.total_bytes != total_bytes
                        || actual_sha != expected_sha
                        || fin.sha256.to_ascii_lowercase() != expected_sha
                    {
                        let _ = fs::remove_file(&part_path);
                        return Err(SshError::Bridge {
                            code: BridgeErrorCode::Internal,
                            message: "downloaded bundle failed length or SHA-256 verification"
                                .into(),
                        });
                    }
                    file.sync_all()?;
                    drop(file);
                    fs::rename(&part_path, dest_path)?;
                    proc.wait_disarm();
                    return Ok(TransferDownloadReceipt {
                        transfer_id: transfer_id.to_owned(),
                        received_bytes: received,
                        sha256: actual_sha,
                    });
                }
                BulkFrame::Error(err) => {
                    let _ = fs::remove_file(&part_path);
                    return Err(SshError::Bridge {
                        code: BridgeErrorCode::Internal,
                        message: format!("{}: {}", err.code, err.message),
                    });
                }
                BulkFrame::Ping(_) | BulkFrame::Pong(_) => {}
                other => {
                    let _ = fs::remove_file(&part_path);
                    return Err(SshError::Io(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unexpected download frame {other:?}"),
                    )));
                }
            }
        }
    }
    Err(SshError::Bridge {
        code: BridgeErrorCode::InvalidTransfer,
        message: "download failed after retrying from offset 0".into(),
    })
}

/// The next frame of a bulk transfer from `stdout` of `proc`, or `ended` and
/// what the process printed if there is none.
fn next_bulk_frame(
    config: &SshConfig,
    proc: &mut BridgeProcess,
    stdout: &std::process::ChildStdout,
    cancel: &AtomicBool,
    ended: &str,
) -> Result<BulkFrame, SshError> {
    match read_transfer_frame(config, stdout, cancel) {
        Ok(Some(frame)) => Ok(frame),
        Ok(None) => Err(proc.failed(io::Error::new(io::ErrorKind::UnexpectedEof, ended))),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Err(proc.failed(e)),
        Err(e) => Err(SshError::Io(e)),
    }
}

#[cfg(unix)]
fn read_transfer_frame(
    config: &SshConfig,
    stdout: &std::process::ChildStdout,
    cancel: &AtomicBool,
) -> io::Result<Option<BulkFrame>> {
    use std::os::unix::io::AsRawFd;
    crate::bridge::polled::read_bulk_frame(
        stdout.as_raw_fd(),
        config.timing.heartbeat_timeout,
        || false,
        cancel,
    )
}

#[cfg(not(unix))]
fn read_transfer_frame(
    _config: &SshConfig,
    stdout: &std::process::ChildStdout,
    _cancel: &AtomicBool,
) -> io::Result<Option<BulkFrame>> {
    crate::bridge::read_bulk_frame(&mut crate::bridge::readable(stdout)?)
}

fn hash_local_prefix(path: &Path, len: u64) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let read = feed_file_prefix_into_hasher(path, len, &mut hasher)?;
    if read < len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "local bundle shorter than resume offset",
        ));
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// Runs read-only `chasm bridge --status` over the configured transport and
/// decodes the returned [`BridgeStatus`] JSON.
pub fn fetch_status(config: &SshConfig) -> Result<BridgeStatus, SshError> {
    config.validate().map_err(SshError::InvalidConfig)?;
    let args = vec![
        "bridge".to_owned(),
        "--status".to_owned(),
        "--channel".to_owned(),
        config.channel.clone(),
    ];
    let mut cmd = build_command(&config.transport, &args).map_err(SshError::InvalidConfig)?;
    let mut child = chasm_core::spawn::spawn(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout pipe"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing stderr pipe"))?;
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    let stderr_thread = spawn_stderr_drain(stderr, stderr_tail.clone(), None);

    let ssh = matches!(config.transport, SshTransport::Ssh(_));
    let out_bytes = Arc::new(Mutex::new((Vec::new(), None)));
    let out_clone = out_bytes.clone();
    let out_thread = thread::spawn(move || {
        let mut stdout = stdout;
        let mut buf = Vec::new();
        let skipped = match ssh {
            true => skip_shell_noise(&mut stdout),
            false => Ok(()),
        };
        if skipped.is_ok() {
            let _ = stdout.take(256 << 10).read_to_end(&mut buf);
        }
        *out_clone.lock().unwrap_or_else(|e| e.into_inner()) = (buf, skipped.err());
    });

    let deadline = Instant::now() + config.timing.startup_timeout;
    let status = wait_child_timeout(&mut child, deadline)?;
    let _ = out_thread.join();
    let _ = stderr_thread.join();
    let stderr_text = stderr_tail
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let (stdout_bytes, skip_error) =
        std::mem::take(&mut *out_bytes.lock().unwrap_or_else(|e| e.into_inner()));

    if stdout_bytes.is_empty() {
        if let Some(detail) = detect_host_key_mismatch(&stderr_text) {
            return Err(SshError::Identity(IdentityMismatch::HostKeyChanged {
                destination: config.destination_label(),
                detail,
            }));
        }
        if let Some(err) = skip_error.filter(|e| e.kind() == io::ErrorKind::InvalidData) {
            return Err(SshError::Io(err));
        }
        return Err(SshError::Io(io::Error::other(format!(
            "bridge --status exited with {status} without output{}",
            format_stderr_suffix(&stderr_text)
        ))));
    }
    serde_json::from_slice(&stdout_bytes).map_err(|e| {
        SshError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "invalid bridge --status JSON: {e} ({}){}",
                sanitize_snippet(&stdout_bytes),
                format_stderr_suffix(&stderr_text)
            ),
        ))
    })
}

/// Builds the hardened `ssh -T` command or the injected test command.
pub fn build_command(transport: &SshTransport, remote_args: &[String]) -> Result<Command, String> {
    match transport {
        SshTransport::Ssh(opts) => build_ssh_command(opts, remote_args),
        SshTransport::Command { program, args, env } => {
            let mut cmd = Command::new(program);
            cmd.args(args);
            cmd.args(remote_args);
            for (k, v) in env {
                cmd.env(k, v);
            }
            Ok(cmd)
        }
    }
}

/// Builds the fixed OpenSSH exec command with strict host verification,
/// forwarding disabled, batch mode, bounded timeouts, and optional
/// ControlMaster reuse. Its output starts after [`OUTPUT_MARKER`], up to
/// which [`skip_shell_noise`] reads.
pub fn build_ssh_command(opts: &SshOptions, remote_args: &[String]) -> Result<Command, String> {
    validate_destination(&opts.destination)?;
    let mut cmd = Command::new(&opts.ssh_bin);
    cmd.arg("-T")
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("StrictHostKeyChecking=yes")
        .arg("-o")
        .arg("ForwardAgent=no")
        .arg("-o")
        .arg("ForwardX11=no")
        .arg("-o")
        .arg("ClearAllForwardings=yes")
        .arg("-o")
        .arg(format!(
            "ConnectTimeout={}",
            opts.connect_timeout.as_secs().max(1)
        ))
        .arg("-o")
        .arg(format!(
            "ServerAliveInterval={}",
            opts.server_alive_interval.as_secs().max(1)
        ))
        .arg("-o")
        .arg(format!(
            "ServerAliveCountMax={}",
            opts.server_alive_count_max.max(1)
        ));
    if let Some(control_path) = &opts.control_path {
        let path_str = control_path
            .to_str()
            .ok_or_else(|| "SSH ControlPath must be valid UTF-8".to_owned())?;
        if path_str.is_empty() || path_str.chars().any(char::is_control) {
            return Err("invalid SSH ControlPath".into());
        }
        cmd.arg("-o")
            .arg("ControlMaster=auto")
            .arg("-o")
            .arg(format!("ControlPath={path_str}"))
            .arg("-o")
            .arg(format!(
                "ControlPersist={}",
                opts.control_persist.as_secs().max(1)
            ));
    }
    cmd.arg("--").arg(&opts.destination);

    let mut quoted = Vec::with_capacity(1 + remote_args.len());
    quoted.push(shell_quote(&opts.remote_bin));
    for arg in remote_args {
        quoted.push(shell_quote(arg));
    }
    // Any login shell runs this, also fish and csh.
    cmd.arg(format!("echo {OUTPUT_MARKER}; {}", quoted.join(" ")));
    Ok(cmd)
}

/// `arg` as one word of a POSIX shell's command line.
pub fn shell_quote(arg: &str) -> String {
    // zsh looks up a word that starts with `=` as a command.
    if !arg.is_empty()
        && !arg.starts_with('=')
        && arg.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b'=' | b'@' | b':')
        })
    {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// What `ssh` said of the server's host key, if it isn't the known one. A
/// key that was never known is no mismatch.
fn detect_host_key_mismatch(stderr: &str) -> Option<String> {
    let Some(SshFailure::HostKeyChanged { host }) = SshFailure::of(stderr) else {
        return None;
    };
    let says = match &host {
        Some(host) => format!("{host} has changed"),
        None => "HAS CHANGED".to_owned(),
    };
    (stderr.lines().map(str::trim))
        .find(|l| l.contains(&says))
        .map(str::to_owned)
}

fn format_stderr_suffix(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        let snippet = sanitize_snippet(trimmed.as_bytes());
        format!(" (stderr: {snippet})")
    }
}

fn bridge_args(
    config: &SshConfig,
    mode: BridgeMode,
    terminal: Option<(TerminalId, RunSeq)>,
) -> Vec<String> {
    let mut args = vec![
        "bridge".to_owned(),
        "--channel".to_owned(),
        config.channel.clone(),
        "--heartbeat-ms".to_owned(),
        config
            .timing
            .heartbeat_interval
            .as_millis()
            .max(50)
            .to_string(),
        "--heartbeat-timeout-ms".to_owned(),
        config
            .timing
            .heartbeat_timeout
            .as_millis()
            .max(150)
            .to_string(),
    ];
    if let Some(store_id) = &config.pinned_store_id {
        args.push("--store-id".to_owned());
        args.push(store_id.clone());
    }
    if mode == BridgeMode::Terminal
        && let Some((term, run)) = terminal
    {
        args.push("--terminal".to_owned());
        args.push(term.to_string());
        args.push("--run".to_owned());
        args.push(run.to_string());
    }
    args.extend(mode_arg(mode).map(str::to_owned));
    args
}

/// The argument that alone starts a bridge in `mode`, which a server's
/// `chasm` from before it refuses.
fn mode_arg(mode: BridgeMode) -> Option<&'static str> {
    match mode {
        BridgeMode::Tunnel => Some(TUNNEL_ARG),
        BridgeMode::Attachment => Some(ATTACHMENT_ARG),
        BridgeMode::Picture => Some(PICTURE_ARG),
        BridgeMode::File => Some(FILE_ARG),
        BridgeMode::Read => Some(READ_ARG),
        _ => None,
    }
}

/// Puts `bytes` in the attachment store of the server's channel, under
/// their SHA-256, so that a prompt sent there can name them. Blocks until
/// the server has them.
pub fn put_attachment(config: &SshConfig, bytes: &[u8]) -> Result<(), SshError> {
    put_file(config, BridgeMode::Attachment, bytes)
}

/// Puts `bytes`, a picture of a page that an agent on the server asked
/// for, among the server's page pictures under their SHA-256, over a
/// connection of its own. Blocks until the server has them.
pub fn put_picture(config: &SshConfig, bytes: &[u8]) -> Result<(), SshError> {
    put_file(config, BridgeMode::Picture, bytes)
}

fn put_file(config: &SshConfig, mode: BridgeMode, bytes: &[u8]) -> Result<(), SshError> {
    if bytes.is_empty() || bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(SshError::InvalidConfig(format!(
            "a file of {} bytes can't be sent",
            bytes.len()
        )));
    }
    config.validate().map_err(SshError::InvalidConfig)?;
    let (proc, _) = start_bridge(config, mode, None, None)?;
    let (child, stdin, stdout) = proc.into_proxy_parts()?;
    let sha256 = hex_lower(&Sha256::digest(bytes));
    let mut frames = Vec::new();
    for (i, data) in bytes.chunks(MAX_BULK_CHUNK_LEN).enumerate() {
        frames.push(BulkFrame::Chunk {
            offset: (i * MAX_BULK_CHUNK_LEN) as u64,
            data: data.to_vec(),
        });
    }
    frames.push(BulkFrame::Finish(BulkFinish {
        total_bytes: bytes.len() as u64,
        sha256: sha256.clone(),
    }));
    // On a thread of its own, as a server that stops reading would hold it.
    let over = Arc::new(AtomicBool::new(false));
    let mut stdin = crate::bridge::StoppableStdin::new(stdin, over.clone())?;
    let writing = thread::Builder::new()
        .name("chasm-attachment".into())
        .spawn(move || (frames.iter()).try_for_each(|frame| write_bulk_frame(&mut stdin, frame)))?;
    let answer = read_bulk_answer(&stdout);
    over.store(true, Ordering::Release);
    drop(child);
    let _ = writing.join();
    match answer? {
        Some(BulkFrame::Complete(done)) if done.sha256 == sha256 => Ok(()),
        Some(BulkFrame::Error(e)) => Err(SshError::Io(io::Error::other(e.message))),
        _ => Err(SshError::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the server didn't confirm the file",
        ))),
    }
}

#[cfg(unix)]
fn read_bulk_answer(stdout: &std::process::ChildStdout) -> io::Result<Option<BulkFrame>> {
    use std::os::unix::io::AsRawFd;
    let deadline = Instant::now() + crate::bridge::ATTACHMENT_TIMEOUT;
    let going = AtomicBool::new(false);
    crate::bridge::polled::read_bulk_frame_by(stdout.as_raw_fd(), deadline, &going)
}

#[cfg(not(unix))]
fn read_bulk_answer(stdout: &std::process::ChildStdout) -> io::Result<Option<BulkFrame>> {
    crate::bridge::read_bulk_frame(&mut crate::bridge::readable(stdout)?)
}

/// A verified `chasm bridge` process in `mode` and its two ends, unless
/// `stop` is set before it is up.
pub(crate) fn open_file_bridge(
    config: &SshConfig,
    mode: BridgeMode,
    stop: &AtomicBool,
) -> Result<BridgeEnds, SshError> {
    config.validate().map_err(SshError::InvalidConfig)?;
    let (proc, _) = start_bridge_until(config, mode, None, None, stop)?;
    let (child, stdin, stdout) = proc.into_proxy_parts()?;
    Ok(BridgeEnds {
        stdin,
        stdout,
        child,
    })
}

/// A verified `chasm bridge` process and its two ends. Dropping it ends the
/// process.
pub(crate) struct BridgeEnds {
    pub stdin: std::process::ChildStdin,
    pub stdout: std::process::ChildStdout,
    pub child: ChildGuard,
}

pub(crate) fn open_tunnel(config: &SshConfig) -> Result<BridgeEnds, SshError> {
    config.validate().map_err(SshError::InvalidConfig)?;
    let (proc, _) = start_bridge(config, BridgeMode::Tunnel, None, None)?;
    let (child, stdin, stdout) = proc.into_proxy_parts()?;
    Ok(BridgeEnds {
        stdin,
        stdout,
        child,
    })
}

/// Whether a server's `chasm` ended at once because it doesn't know `arg`.
fn rejects_argument(stderr: &str, arg: &str) -> bool {
    stderr
        .lines()
        .any(|l| l.contains("unexpected argument") && l.contains(arg))
}

/// Starts `chasm bridge` in `mode` and verifies its handshake.
fn start_bridge(
    config: &SshConfig,
    mode: BridgeMode,
    terminal: Option<(TerminalId, RunSeq)>,
    handle: Option<SshHandle>,
) -> Result<(BridgeProcess, BridgeReady), SshError> {
    start_bridge_until(config, mode, terminal, handle, &AtomicBool::new(false))
}

/// [`start_bridge`], given up once `stop` is set.
fn start_bridge_until(
    config: &SshConfig,
    mode: BridgeMode,
    terminal: Option<(TerminalId, RunSeq)>,
    handle: Option<SshHandle>,
    stop: &AtomicBool,
) -> Result<(BridgeProcess, BridgeReady), SshError> {
    let args = bridge_args(config, mode, terminal);
    handshake_bridge(config, mode, terminal, &args, handle, stop)
}

/// Starts `chasm bridge` with `args`, which put it in `mode`, and verifies
/// its handshake, unless `stop` is set before that.
fn handshake_bridge(
    config: &SshConfig,
    mode: BridgeMode,
    terminal: Option<(TerminalId, RunSeq)>,
    args: &[String],
    handle: Option<SshHandle>,
    stop: &AtomicBool,
) -> Result<(BridgeProcess, BridgeReady), SshError> {
    let mut proc = BridgeProcess::spawn(config, args, handle)?;

    let deadline = Instant::now() + config.timing.startup_timeout;
    let handshake = match proc
        .stdout
        .as_ref()
        .ok_or_else(|| io::Error::other("missing bridge stdout pipe"))
        .and_then(|stdout| read_handshake(config, stdout, deadline, stop))
    {
        Ok(hs) => hs,
        Err(err) => {
            proc.terminate();
            proc.wait_stderr();
            let stderr = proc.stderr_snapshot();
            if let Some(detail) = detect_host_key_mismatch(&stderr) {
                return Err(SshError::Identity(IdentityMismatch::HostKeyChanged {
                    destination: config.destination_label(),
                    detail,
                }));
            }
            if mode_arg(mode).is_some_and(|arg| rejects_argument(&stderr, arg)) {
                return Err(SshError::Outdated);
            }
            return Err(proc.failed(err));
        }
    };

    let ready = validate_handshake(config, mode, terminal, handshake).inspect_err(|_| {
        proc.terminate();
    })?;
    Ok((proc, ready))
}

fn open_bridge(
    config: &SshConfig,
    mode: BridgeMode,
    terminal: Option<(TerminalId, RunSeq)>,
    handle: Option<SshHandle>,
) -> Result<(IpcStream, BridgeReady), SshError> {
    let (proc, ready) = start_bridge(config, mode, terminal, handle.clone())?;

    let (client_stream, proxy_stream) = IpcStream::pair()?;
    let expected_store_id = ready.store_id.clone();
    if let Some(h) = &handle {
        let mut st = h.lock();
        if let Some(store_id) = &ready.store_id {
            st.observed_identity = Some(HostIdentity {
                store_id: store_id.clone(),
                channel: ready.channel.clone(),
            });
        }
        if let Some(inst) = ready.instance.as_deref().and_then(|s| s.parse().ok()) {
            st.last_instance = Some(inst);
        }
    }

    let (child, child_stdin, child_stdout) = proc.into_proxy_parts()?;
    start_proxy(
        child,
        child_stdin,
        child_stdout,
        proxy_stream,
        ProxyConfig {
            mode,
            expected_channel: config.channel.clone(),
            expected_store_id,
            timing: config.timing,
        },
        handle,
    )?;
    Ok((client_stream, ready))
}

/// Reads the handshake of a `chasm bridge` that `config` started from its
/// `stdout`, giving up at `deadline` or once `stop` is set.
#[cfg(unix)]
fn read_handshake(
    config: &SshConfig,
    stdout: &std::process::ChildStdout,
    deadline: Instant,
    stop: &AtomicBool,
) -> io::Result<BridgeHandshake> {
    use crate::bridge::polled;
    use std::os::unix::io::AsRawFd;
    let fd = stdout.as_raw_fd();
    if matches!(config.transport, SshTransport::Ssh(_)) {
        polled::skip_shell_noise(fd, || Some(deadline), stop)?;
    }
    polled::read_handshake(fd, || Some(deadline), stop)
}

#[cfg(not(unix))]
fn read_handshake(
    config: &SshConfig,
    stdout: &std::process::ChildStdout,
    _deadline: Instant,
    _stop: &AtomicBool,
) -> io::Result<BridgeHandshake> {
    let mut stdout = crate::bridge::readable(stdout)?;
    if matches!(config.transport, SshTransport::Ssh(_)) {
        skip_shell_noise(&mut stdout)?;
    }
    crate::bridge::read_handshake(&mut stdout)
}

fn validate_handshake(
    config: &SshConfig,
    mode: BridgeMode,
    terminal: Option<(TerminalId, RunSeq)>,
    handshake: BridgeHandshake,
) -> Result<BridgeReady, SshError> {
    match handshake {
        BridgeHandshake::Error {
            code,
            message,
            channel,
            store_id,
            protocol,
            build_seq,
        } => match code {
            BridgeErrorCode::StoreMismatch => {
                Err(SshError::Identity(IdentityMismatch::StoreChanged {
                    expected: config.pinned_store_id.clone().unwrap_or_default(),
                    actual: store_id.unwrap_or_default(),
                }))
            }
            BridgeErrorCode::WrongChannel => {
                Err(SshError::Identity(IdentityMismatch::ChannelChanged {
                    expected: config.channel.clone(),
                    actual: channel.unwrap_or_default(),
                }))
            }
            BridgeErrorCode::ProtocolMismatch => Err(SshError::ProtocolMismatch {
                message,
                protocol,
                build_seq,
            }),
            other => Err(SshError::Bridge {
                code: other,
                message,
            }),
        },
        BridgeHandshake::Ready(ready) => {
            if ready.magic != BRIDGE_READY_MAGIC {
                return Err(SshError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected bridge magic {:?}", ready.magic),
                )));
            }
            if ready.bridge_protocol != BRIDGE_PROTOCOL {
                return Err(SshError::ProtocolMismatch {
                    message: format!(
                        "unsupported bridge protocol {} (expected {BRIDGE_PROTOCOL})",
                        ready.bridge_protocol
                    ),
                    protocol: Some(ready.bridge_protocol),
                    build_seq: ready.build_seq,
                });
            }
            if ready.mode != mode {
                return Err(SshError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected bridge mode {:?}", ready.mode),
                )));
            }
            if ready.channel != config.channel {
                return Err(SshError::Identity(IdentityMismatch::ChannelChanged {
                    expected: config.channel.clone(),
                    actual: ready.channel,
                }));
            }
            match (mode, &config.pinned_store_id, &ready.store_id) {
                (
                    BridgeMode::Daemon
                    | BridgeMode::TransferUpload
                    | BridgeMode::TransferDownload
                    | BridgeMode::Tunnel
                    | BridgeMode::Attachment
                    | BridgeMode::Picture
                    | BridgeMode::File
                    | BridgeMode::Read,
                    _,
                    None,
                ) => {
                    return Err(SshError::Identity(IdentityMismatch::MissingStoreId));
                }
                (BridgeMode::Daemon, _, Some(actual)) if actual.is_empty() => {
                    return Err(SshError::Identity(IdentityMismatch::MissingStoreId));
                }
                (_, Some(expected), Some(actual)) if expected != actual => {
                    return Err(SshError::Identity(IdentityMismatch::StoreChanged {
                        expected: expected.clone(),
                        actual: actual.clone(),
                    }));
                }
                (BridgeMode::Terminal, Some(_), None) => {
                    return Err(SshError::Identity(IdentityMismatch::MissingStoreId));
                }
                _ => {}
            }
            if let Some((term, run)) = terminal {
                if ready.terminal_id.as_deref() != Some(&term.to_string()) {
                    return Err(SshError::Io(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("bridge attached to wrong terminal {:?}", ready.terminal_id),
                    )));
                }
                if ready.run_id.as_deref() != Some(&run.to_string()) {
                    return Err(SshError::Io(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("bridge attached to wrong run {:?}", ready.run_id),
                    )));
                }
            }
            Ok(ready)
        }
    }
}

struct ProxyConfig {
    mode: BridgeMode,
    expected_channel: String,
    expected_store_id: Option<String>,
    timing: BridgeTiming,
}

struct ActiveProxy {
    stop: AtomicBool,
    heartbeat: HeartbeatState,
    outbox: Outbox,
    local_ctl: IpcStream,
}

impl ActiveProxy {
    fn note_peer_activity(&self) {
        self.heartbeat.note_peer_activity();
    }

    fn note_pong(&self, seq: u64) {
        self.heartbeat.note_pong(seq);
    }

    fn probe_wake(&self) -> bool {
        if self.stop.load(Ordering::Acquire) {
            return false;
        }
        let seq = self.heartbeat.arm_wake_probe(WAKE_PROBE_TIMEOUT);
        self.outbox.enqueue_control(encode_ping_frame(seq))
    }

    fn enqueue_control(&self, frame: Vec<u8>) -> bool {
        self.outbox.enqueue_control(frame)
    }

    fn enqueue_data(&self, frame: Vec<u8>) -> bool {
        self.outbox.enqueue_data(frame)
    }

    fn close(&self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.local_ctl.shutdown(Shutdown::Both);
        self.outbox.close(ShutdownMode::Abort);
    }

    /// When the connection counts as lost unless the server is heard before.
    /// It is past once a write has stalled.
    #[cfg(unix)]
    fn deadline(&self, timing: &BridgeTiming) -> Instant {
        if self.heartbeat.write_stalled(timing.write_timeout) {
            return Instant::now();
        }
        self.heartbeat.deadline(timing.heartbeat_timeout)
    }
}

fn clear_active_if_same(handle: &Option<SshHandle>, proxy: &Arc<ActiveProxy>) {
    if let Some(h) = handle {
        let mut st = h.lock();
        if st.active.as_ref().is_some_and(|a| Arc::ptr_eq(a, proxy)) {
            st.active = None;
        }
    }
}

fn start_proxy(
    mut child: ChildGuard,
    child_stdin: std::process::ChildStdin,
    child_stdout: std::process::ChildStdout,
    local: IpcStream,
    cfg: ProxyConfig,
    handle: Option<SshHandle>,
) -> io::Result<()> {
    let local_ctl = local.try_clone()?;
    let local_reader = local.try_clone()?;
    let mut local_writer = local;

    let proxy = Arc::new(ActiveProxy {
        stop: AtomicBool::new(false),
        heartbeat: HeartbeatState::new(),
        outbox: Outbox::new(QueueLimits::default()),
        local_ctl,
    });

    if let Some(h) = &handle {
        h.lock().active = Some(proxy.clone());
    }

    // Thread 1: write queued frames and periodic heartbeat pings to bridge stdin.
    let writer_proxy = proxy.clone();
    let hb_interval = cfg.timing.heartbeat_interval.max(Duration::from_millis(25));
    if let Err(err) = thread::Builder::new()
        .name("chasm-ssh-writer".into())
        .spawn(move || {
            run_outbox_writer(
                child_stdin,
                &writer_proxy.outbox,
                &writer_proxy.heartbeat,
                &writer_proxy.stop,
                hb_interval,
                || writer_proxy.close(),
            );
        })
    {
        proxy.close();
        clear_active_if_same(&handle, &proxy);
        return Err(err);
    }

    // Thread 2: read IPC frames from local Client/Viewer and enqueue for bridge stdin.
    let up_proxy = proxy.clone();
    let mode = cfg.mode;
    if let Err(err) = thread::Builder::new()
        .name("chasm-ssh-up".into())
        .spawn(move || {
            let _ = local_reader.set_read_timeout(None);
            let mut reader = local_reader;
            while !up_proxy.stop.load(Ordering::Acquire) {
                let payload =
                    match crate::bridge::read_bounded_payload(&mut reader, MAX_DATA_PAYLOAD_LEN) {
                        Ok(Some(payload)) => payload,
                        Ok(None) | Err(_) => break,
                    };
                if mode == BridgeMode::Daemon && is_shutdown_for_upgrade(&payload) {
                    // Never forward ShutdownForUpgrade on a remote connector.
                    break;
                }
                let Ok(frame) = encode_bridge_frame(&BridgeFrame::Data(payload)) else {
                    break;
                };
                if !up_proxy.enqueue_data(frame) {
                    break;
                }
            }
            up_proxy.close();
        })
    {
        proxy.close();
        clear_active_if_same(&handle, &proxy);
        return Err(err);
    }

    // Thread 3: read tagged frames from bridge stdout, enforce pre-ClientCore
    // Welcome identity verification, handle heartbeat pings/pongs, and reap
    // the child process on exit.
    let down_proxy = proxy.clone();
    let rollback_handle = handle.clone();
    if let Err(err) = thread::Builder::new()
        .name("chasm-ssh-down".into())
        .spawn(move || {
            let _ = local_writer.set_write_timeout(Some(cfg.timing.write_timeout));
            let mut welcome_verified = mode != BridgeMode::Daemon;
            while !down_proxy.stop.load(Ordering::Acquire) {
                let frame = match read_next_frame(&child_stdout, &down_proxy, &cfg.timing) {
                    Ok(Some(frame)) => frame,
                    Ok(None) | Err(_) => break,
                };
                down_proxy.note_peer_activity();
                match frame {
                    BridgeFrame::Ping(seq) => {
                        if !down_proxy.enqueue_control(encode_pong_frame(seq)) {
                            break;
                        }
                    }
                    BridgeFrame::Pong(seq) => {
                        down_proxy.note_pong(seq);
                    }
                    BridgeFrame::Data(payload) => {
                        if !welcome_verified {
                            match verify_first_server_msg(
                                &payload,
                                &cfg.expected_channel,
                                cfg.expected_store_id.as_deref(),
                                handle.as_ref(),
                            ) {
                                FirstMsgAction::Verified => {
                                    welcome_verified = true;
                                }
                                FirstMsgAction::ForwardRefusal => {}
                                FirstMsgAction::Reject => {
                                    break;
                                }
                            }
                        }
                        if write_frame(&mut local_writer, &payload).is_err() {
                            break;
                        }
                    }
                }
            }
            down_proxy.close();
            clear_active_if_same(&handle, &down_proxy);
            child.terminate();
        })
    {
        proxy.close();
        clear_active_if_same(&rollback_handle, &proxy);
        return Err(err);
    }

    Ok(())
}

#[cfg(unix)]
fn read_next_frame(
    stdout: &std::process::ChildStdout,
    proxy: &ActiveProxy,
    timing: &BridgeTiming,
) -> io::Result<Option<BridgeFrame>> {
    use std::os::unix::io::AsRawFd;
    crate::bridge::polled::read_bridge_frame(
        stdout.as_raw_fd(),
        || Some(proxy.deadline(timing)),
        || proxy.note_peer_activity(),
        &proxy.stop,
    )
}

#[cfg(not(unix))]
fn read_next_frame(
    stdout: &std::process::ChildStdout,
    _proxy: &ActiveProxy,
    _timing: &BridgeTiming,
) -> io::Result<Option<BridgeFrame>> {
    crate::bridge::read_bridge_frame(&mut crate::bridge::readable(stdout)?)
}

enum FirstMsgAction {
    Verified,
    ForwardRefusal,
    Reject,
}

fn verify_first_server_msg(
    payload: &[u8],
    expected_channel: &str,
    expected_store_id: Option<&str>,
    handle: Option<&SshHandle>,
) -> FirstMsgAction {
    let Ok(msg) = chasm_protocol::wire::decode::<ServerMsg>(payload) else {
        return FirstMsgAction::Reject;
    };
    match msg {
        ServerMsg::Welcome {
            store_id, instance, ..
        } => {
            if store_id.is_empty() {
                if let Some(h) = handle {
                    h.lock().identity_mismatch = Some(IdentityMismatch::MissingStoreId);
                }
                return FirstMsgAction::Reject;
            }
            if let Some(expected) = expected_store_id
                && store_id != expected
            {
                if let Some(h) = handle {
                    h.lock().identity_mismatch = Some(IdentityMismatch::StoreChanged {
                        expected: expected.to_owned(),
                        actual: store_id,
                    });
                }
                return FirstMsgAction::Reject;
            }
            if let Some(h) = handle {
                let mut st = h.lock();
                st.observed_identity = Some(HostIdentity {
                    store_id,
                    channel: expected_channel.to_owned(),
                });
                st.last_instance = Some(instance);
            }
            FirstMsgAction::Verified
        }
        ServerMsg::Refused {
            reason: Refusal::WrongChannel { channel },
        } => {
            if let Some(h) = handle {
                h.lock().identity_mismatch = Some(IdentityMismatch::ChannelChanged {
                    expected: expected_channel.to_owned(),
                    actual: channel,
                });
            }
            FirstMsgAction::Reject
        }
        ServerMsg::Refused { .. } => FirstMsgAction::ForwardRefusal,
        _ => FirstMsgAction::Reject,
    }
}

fn spawn_stderr_drain(
    mut stderr: std::process::ChildStderr,
    tail: Arc<Mutex<String>>,
    handle: Option<SshHandle>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match stderr.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = String::from_utf8_lossy(&buf[..n]);
                    let updated = {
                        let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
                        guard.push_str(&chunk);
                        if guard.len() > MAX_STDERR_TAIL {
                            let drop_to = guard.len() - MAX_STDERR_TAIL;
                            let mut idx = drop_to;
                            while !guard.is_char_boundary(idx) {
                                idx += 1;
                            }
                            guard.drain(..idx);
                        }
                        guard.clone()
                    };
                    if let Some(h) = &handle {
                        h.lock().stderr_tail = updated;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    })
}

fn wait_child_timeout(
    child: &mut Child,
    deadline: Instant,
) -> io::Result<std::process::ExitStatus> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "bridge --status timed out",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Owns a spawned `chasm bridge` subprocess with an immediate [`ChildGuard`]
/// and stderr drain thread so any fallible setup step kills and reaps the
/// child cleanly. Fields are ordered so stdio pipes drop before `child`.
struct BridgeProcess {
    stdin: Option<std::process::ChildStdin>,
    stdout: Option<std::process::ChildStdout>,
    stderr_tail: Arc<Mutex<String>>,
    stderr_thread: Option<thread::JoinHandle<()>>,
    child: ChildGuard,
}

impl BridgeProcess {
    fn spawn(
        config: &SshConfig,
        args: &[String],
        handle: Option<SshHandle>,
    ) -> Result<Self, SshError> {
        let mut cmd = build_command(&config.transport, args).map_err(SshError::InvalidConfig)?;
        let mut child = chasm_core::spawn::spawn(
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let guard = ChildGuard::new(child);
        if stdin.is_none() {
            return Err(SshError::Io(io::Error::other("missing bridge stdin pipe")));
        }
        if stdout.is_none() {
            return Err(SshError::Io(io::Error::other("missing bridge stdout pipe")));
        }
        let stderr = stderr.ok_or_else(|| io::Error::other("missing bridge stderr pipe"))?;
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_thread = Some(spawn_stderr_drain(stderr, stderr_tail.clone(), handle));
        Ok(Self {
            stdin,
            stdout,
            stderr_tail,
            stderr_thread,
            child: guard,
        })
    }

    fn take_stdin(&mut self) -> Option<std::process::ChildStdin> {
        self.stdin.take()
    }

    fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.stdout.take()
    }

    fn wait_stderr(&mut self) {
        if let Some(t) = self.stderr_thread.take() {
            let _ = t.join();
        }
    }

    fn stderr_snapshot(&self) -> String {
        self.stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// `err` with what the process, which is ended, printed to stderr.
    fn failed(&mut self, err: io::Error) -> SshError {
        self.terminate();
        self.wait_stderr();
        let stderr = format_stderr_suffix(&self.stderr_snapshot());
        SshError::Io(io::Error::new(err.kind(), format!("{err}{stderr}")))
    }

    fn wait_disarm(&mut self) {
        self.stdin.take();
        self.stdout.take();
        self.child.wait_disarm();
    }

    fn terminate(&mut self) {
        self.stdin.take();
        self.stdout.take();
        self.child.terminate();
    }

    fn into_proxy_parts(
        mut self,
    ) -> io::Result<(
        ChildGuard,
        std::process::ChildStdin,
        std::process::ChildStdout,
    )> {
        let stdin = self
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing bridge stdin pipe"))?;
        let stdout = self
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing bridge stdout pipe"))?;
        Ok((self.child, stdin, stdout))
    }
}

pub(crate) struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn wait_disarm(&mut self) {
        if let Some(mut child) = self.0.take() {
            let deadline = Instant::now() + CHILD_EXIT_GRACE;
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    _ => {
                        terminate_child(&mut child);
                        return;
                    }
                }
            }
        }
    }

    pub(crate) fn terminate(&mut self) {
        if let Some(mut child) = self.0.take() {
            terminate_child(&mut child);
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn terminate_child(child: &mut Child) {
    let deadline = Instant::now() + CHILD_EXIT_GRACE;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_command_locks_down_forwarding_and_host_checking() {
        let mut opts = SshOptions::new("dev@build.example");
        opts.control_path = Some(PathBuf::from("/tmp/chasm-ssh-%C"));
        let cmd = build_ssh_command(
            &opts,
            &[
                "bridge".into(),
                "--channel".into(),
                "stable".into(),
                "--store-id".into(),
                "abc123".into(),
            ],
        )
        .unwrap();
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"-T".into()));
        assert!(args.contains(&"BatchMode=yes".into()));
        assert!(args.contains(&"StrictHostKeyChecking=yes".into()));
        assert!(args.contains(&"ForwardAgent=no".into()));
        assert!(args.contains(&"ForwardX11=no".into()));
        assert!(args.contains(&"ClearAllForwardings=yes".into()));
        assert!(args.contains(&"ControlMaster=auto".into()));
        assert!(args.contains(&"ControlPath=/tmp/chasm-ssh-%C".into()));
        let sep = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[sep + 1], "dev@build.example");
        assert!(args[sep + 2].contains("chasm bridge --channel stable --store-id abc123"));
    }

    #[test]
    fn ssh_command_rejects_option_injection() {
        let opts = SshOptions::new("-oProxyCommand=id");
        assert!(build_ssh_command(&opts, &["bridge".into()]).is_err());
    }

    #[test]
    fn alias_registry_keeps_first_alias_per_store_and_channel() {
        let id_a = HostIdentity {
            store_id: "store-a".into(),
            channel: "stable".into(),
        };
        let id_b = HostIdentity {
            store_id: "store-a".into(),
            channel: "nightly".into(),
        };
        let mut registry = AliasRegistry::new();
        assert_eq!(
            registry.register("build", id_a.clone()),
            AliasOutcome::Added
        );
        assert_eq!(
            registry.register("build-ip", id_a.clone()),
            AliasOutcome::Duplicate {
                existing_alias: "build".into()
            }
        );
        assert_eq!(
            registry.register("build-nightly", id_b.clone()),
            AliasOutcome::Added
        );
        assert_eq!(registry.canonical_alias(&id_a), Some("build"));
        assert_eq!(registry.canonical_alias(&id_b), Some("build-nightly"));
        assert_eq!(registry.len(), 2);
    }

    #[test]
    fn validate_handshake_fails_closed_on_identity_change() {
        let cfg = SshConfig::new(SshTransport::Ssh(SshOptions::new("build")), "stable")
            .with_pinned_store_id("expected-store");
        let wrong_store = BridgeHandshake::Ready(BridgeReady {
            magic: BRIDGE_READY_MAGIC.into(),
            bridge_protocol: BRIDGE_PROTOCOL,
            mode: BridgeMode::Daemon,
            channel: "stable".into(),
            store_id: Some("other-store".into()),
            instance: Some("inst-1".into()),
            protocol: Some(chasm_protocol::PROTOCOL),
            build_id: Some("b".into()),
            build_seq: Some(1),
            terminal_id: None,
            run_id: None,
            transfer_id: None,
            total_bytes: None,
            sha256: None,
            heartbeat_interval_ms: 5000,
            heartbeat_timeout_ms: 20000,
        });
        assert!(matches!(
            validate_handshake(&cfg, BridgeMode::Daemon, None, wrong_store),
            Err(SshError::Identity(IdentityMismatch::StoreChanged { .. }))
        ));

        let wrong_channel = BridgeHandshake::Ready(BridgeReady {
            magic: BRIDGE_READY_MAGIC.into(),
            bridge_protocol: BRIDGE_PROTOCOL,
            mode: BridgeMode::Daemon,
            channel: "other".into(),
            store_id: Some("expected-store".into()),
            instance: Some("inst-1".into()),
            protocol: Some(chasm_protocol::PROTOCOL),
            build_id: Some("b".into()),
            build_seq: Some(1),
            terminal_id: None,
            run_id: None,
            transfer_id: None,
            total_bytes: None,
            sha256: None,
            heartbeat_interval_ms: 5000,
            heartbeat_timeout_ms: 20000,
        });
        assert!(matches!(
            validate_handshake(&cfg, BridgeMode::Daemon, None, wrong_channel),
            Err(SshError::Identity(IdentityMismatch::ChannelChanged { .. }))
        ));
    }

    #[cfg(unix)]
    fn write_test_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn upload_error_does_not_deadlock_writer_join_when_peer_stops_reading() {
        // Fake bridge prints Ready + Resume + immediate Error, then sleeps
        // without reading stdin while the client writes > pipe buffer bytes.
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("big.bundle");
        let payload = vec![0x42u8; 2 * 1024 * 1024];
        fs::write(&bundle, &payload).unwrap();
        let sha = hex_lower(&Sha256::digest(&payload));

        let ready = BridgeHandshake::Ready(BridgeReady {
            magic: BRIDGE_READY_MAGIC.into(),
            bridge_protocol: BRIDGE_PROTOCOL,
            mode: BridgeMode::TransferUpload,
            channel: "test-ch".into(),
            store_id: Some("store-1".into()),
            instance: Some("inst-1".into()),
            protocol: Some(chasm_protocol::PROTOCOL),
            build_id: Some("b".into()),
            build_seq: Some(1),
            terminal_id: None,
            run_id: None,
            transfer_id: Some("tx-stall".into()),
            total_bytes: Some(payload.len() as u64),
            sha256: Some(sha.clone()),
            heartbeat_interval_ms: 5000,
            heartbeat_timeout_ms: 20000,
        });
        let mut server_out = Vec::new();
        crate::bridge::write_handshake(&mut server_out, &ready).unwrap();
        write_bulk_frame(
            &mut server_out,
            &BulkFrame::Resume(crate::bridge::BulkResume {
                offset: 0,
                prefix_sha256: hex_lower(&Sha256::digest([])),
            }),
        )
        .unwrap();
        write_bulk_frame(
            &mut server_out,
            &BulkFrame::Error(crate::bridge::BulkError {
                code: "disk_full".into(),
                message: "no space".into(),
                retryable: false,
            }),
        )
        .unwrap();
        let out_file = tmp.path().join("server.out");
        fs::write(&out_file, &server_out).unwrap();
        let script = write_test_script(
            tmp.path(),
            "fake-bridge.sh",
            &format!("#!/bin/sh\ncat '{}'\nexec sleep 30\n", out_file.display()),
        );
        let cfg = SshConfig::new(
            SshTransport::Command {
                program: script,
                args: Vec::new(),
                env: Vec::new(),
            },
            "test-ch",
        )
        .with_pinned_store_id("store-1");
        let cancel = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let err = upload_transfer_bundle_with_cancel(
            &cfg,
            "tx-stall",
            &bundle,
            payload.len() as u64,
            &sha,
            10 << 20,
            Some(cancel.clone()),
            |_| {},
        )
        .unwrap_err();
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "deadlocked on writer.join()"
        );
        assert!(matches!(err, SshError::Bridge { .. }));
        assert!(
            !cancel.load(Ordering::Acquire),
            "non-cancel error must not flip cancel"
        );
    }

    #[cfg(unix)]
    #[test]
    fn upload_and_download_cancel_promptly() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("small.bundle");
        let payload = vec![0x55u8; 4096];
        fs::write(&bundle, &payload).unwrap();
        let sha = hex_lower(&Sha256::digest(&payload));

        let ready_up = BridgeHandshake::Ready(BridgeReady {
            magic: BRIDGE_READY_MAGIC.into(),
            bridge_protocol: BRIDGE_PROTOCOL,
            mode: BridgeMode::TransferUpload,
            channel: "test-ch".into(),
            store_id: Some("store-1".into()),
            instance: Some("inst-1".into()),
            protocol: Some(chasm_protocol::PROTOCOL),
            build_id: Some("b".into()),
            build_seq: Some(1),
            terminal_id: None,
            run_id: None,
            transfer_id: Some("tx-cancel".into()),
            total_bytes: Some(payload.len() as u64),
            sha256: Some(sha.clone()),
            heartbeat_interval_ms: 5000,
            heartbeat_timeout_ms: 20000,
        });
        let mut up_out = Vec::new();
        crate::bridge::write_handshake(&mut up_out, &ready_up).unwrap();
        write_bulk_frame(
            &mut up_out,
            &BulkFrame::Resume(crate::bridge::BulkResume {
                offset: 0,
                prefix_sha256: hex_lower(&Sha256::digest([])),
            }),
        )
        .unwrap();
        let up_file = tmp.path().join("up.out");
        fs::write(&up_file, &up_out).unwrap();
        let up_script = write_test_script(
            tmp.path(),
            "cancel-up.sh",
            &format!("#!/bin/sh\ncat '{}'\nexec sleep 30\n", up_file.display()),
        );
        let up_cfg = SshConfig::new(
            SshTransport::Command {
                program: up_script,
                args: Vec::new(),
                env: Vec::new(),
            },
            "test-ch",
        )
        .with_pinned_store_id("store-1");
        let cancel_up = Arc::new(AtomicBool::new(false));
        let trigger = cancel_up.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            trigger.store(true, Ordering::Release);
        });
        let start = Instant::now();
        let err = upload_transfer_bundle_with_cancel(
            &up_cfg,
            "tx-cancel",
            &bundle,
            payload.len() as u64,
            &sha,
            10 << 20,
            Some(cancel_up),
            |_| {},
        )
        .unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(matches!(err, SshError::Io(e) if e.kind() == io::ErrorKind::Interrupted));

        let ready_dl = BridgeHandshake::Ready(BridgeReady {
            magic: BRIDGE_READY_MAGIC.into(),
            bridge_protocol: BRIDGE_PROTOCOL,
            mode: BridgeMode::TransferDownload,
            channel: "test-ch".into(),
            store_id: Some("store-1".into()),
            instance: Some("inst-1".into()),
            protocol: Some(chasm_protocol::PROTOCOL),
            build_id: Some("b".into()),
            build_seq: Some(1),
            terminal_id: None,
            run_id: None,
            transfer_id: Some("tx-cancel".into()),
            total_bytes: Some(payload.len() as u64),
            sha256: Some(sha.clone()),
            heartbeat_interval_ms: 5000,
            heartbeat_timeout_ms: 20000,
        });
        let mut dl_out = Vec::new();
        crate::bridge::write_handshake(&mut dl_out, &ready_dl).unwrap();
        let dl_file = tmp.path().join("dl.out");
        fs::write(&dl_file, &dl_out).unwrap();
        let dl_script = write_test_script(
            tmp.path(),
            "cancel-dl.sh",
            &format!("#!/bin/sh\ncat '{}'\nexec sleep 30\n", dl_file.display()),
        );
        let dl_cfg = SshConfig::new(
            SshTransport::Command {
                program: dl_script,
                args: Vec::new(),
                env: Vec::new(),
            },
            "test-ch",
        )
        .with_pinned_store_id("store-1");
        let cancel_dl = Arc::new(AtomicBool::new(false));
        let trigger = cancel_dl.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            trigger.store(true, Ordering::Release);
        });
        let start = Instant::now();
        let err = download_transfer_bundle_with_cancel(
            &dl_cfg,
            "tx-cancel",
            "returns",
            &tmp.path().join("out.bundle"),
            10 << 20,
            Some(cancel_dl),
            |_| {},
        )
        .unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(matches!(err, SshError::Io(e) if e.kind() == io::ErrorKind::Interrupted));
    }

    /// The error of an upload and of a download whose bridge runs `script`,
    /// which can print a ready frame with `cat "$ready"`.
    #[cfg(unix)]
    fn bulk_errors(script: &str) -> [SshError; 2] {
        let tmp = tempfile::tempdir().unwrap();
        let payload = b"bundle";
        let bundle = tmp.path().join("up.bundle");
        fs::write(&bundle, payload).unwrap();
        let sha = hex_lower(&Sha256::digest(payload));
        let config = |mode| {
            let ready = BridgeHandshake::Ready(BridgeReady {
                magic: BRIDGE_READY_MAGIC.into(),
                bridge_protocol: BRIDGE_PROTOCOL,
                mode,
                channel: "test-ch".into(),
                store_id: Some("store-1".into()),
                instance: None,
                protocol: None,
                build_id: None,
                build_seq: None,
                terminal_id: None,
                run_id: None,
                transfer_id: Some("tx-1".into()),
                total_bytes: Some(payload.len() as u64),
                sha256: Some(sha.clone()),
                heartbeat_interval_ms: 5000,
                heartbeat_timeout_ms: 20000,
            });
            let mut out = Vec::new();
            crate::bridge::write_handshake(&mut out, &ready).unwrap();
            let file = tmp.path().join(format!("{mode:?}.ready"));
            fs::write(&file, &out).unwrap();
            let program = write_test_script(
                tmp.path(),
                &format!("{mode:?}.sh"),
                &format!("#!/bin/sh\nready='{}'\n{script}\n", file.display()),
            );
            let transport = SshTransport::Command {
                program,
                args: Vec::new(),
                env: Vec::new(),
            };
            SshConfig::new(transport, "test-ch").with_pinned_store_id("store-1")
        };
        let size = payload.len() as u64;
        let up = config(BridgeMode::TransferUpload);
        let down = config(BridgeMode::TransferDownload);
        let dest = tmp.path().join("down.bundle");
        [
            upload_transfer_bundle(&up, "tx-1", &bundle, size, &sha, size, |_| {}).unwrap_err(),
            download_transfer_bundle(&down, "tx-1", "returns", &dest, size, |_| {}).unwrap_err(),
        ]
    }

    #[cfg(unix)]
    #[test]
    fn a_bulk_transfer_says_why_it_could_not_start() {
        for err in bulk_errors("echo 'chasm: command not found' >&2; exit 127") {
            assert!(
                err.to_string().contains("chasm: command not found"),
                "{err}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_bulk_transfer_notices_a_changed_host_key() {
        let script = "cat >&2 <<'END'\n\
            @    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n\
            Host key for build has changed and you have requested strict checking.\n\
            Host key verification failed.\nEND\nexit 255";
        for err in bulk_errors(script) {
            assert!(
                matches!(
                    err,
                    SshError::Identity(IdentityMismatch::HostKeyChanged { .. })
                ),
                "{err}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_bulk_transfer_that_ends_midway_says_why() {
        for err in bulk_errors("cat \"$ready\"; echo 'disk went away' >&2; exit 1") {
            assert!(err.to_string().contains("disk went away"), "{err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn download_retries_from_zero_when_existing_part_exceeds_bundle_size() {
        let tmp = tempfile::tempdir().unwrap();
        let payload = b"clean bundle bytes!".to_vec();
        let sha = hex_lower(&Sha256::digest(&payload));

        let mut err_frame = Vec::new();
        crate::bridge::write_handshake(
            &mut err_frame,
            &BridgeHandshake::Error {
                code: BridgeErrorCode::InvalidTransfer,
                message: "offset exceeds bundle length".into(),
                channel: Some("test-ch".into()),
                store_id: Some("store-1".into()),
                protocol: None,
                build_seq: None,
            },
        )
        .unwrap();
        let err_file = tmp.path().join("err.out");
        fs::write(&err_file, &err_frame).unwrap();

        let mut ok_frame = Vec::new();
        crate::bridge::write_handshake(
            &mut ok_frame,
            &BridgeHandshake::Ready(BridgeReady {
                magic: BRIDGE_READY_MAGIC.into(),
                bridge_protocol: BRIDGE_PROTOCOL,
                mode: BridgeMode::TransferDownload,
                channel: "test-ch".into(),
                store_id: Some("store-1".into()),
                instance: Some("inst-1".into()),
                protocol: Some(chasm_protocol::PROTOCOL),
                build_id: Some("b".into()),
                build_seq: Some(1),
                terminal_id: None,
                run_id: None,
                transfer_id: Some("tx-oversized".into()),
                total_bytes: Some(payload.len() as u64),
                sha256: Some(sha.clone()),
                heartbeat_interval_ms: 5000,
                heartbeat_timeout_ms: 20000,
            }),
        )
        .unwrap();
        write_bulk_frame(
            &mut ok_frame,
            &BulkFrame::Chunk {
                offset: 0,
                data: payload.clone(),
            },
        )
        .unwrap();
        write_bulk_frame(
            &mut ok_frame,
            &BulkFrame::Finish(BulkFinish {
                total_bytes: payload.len() as u64,
                sha256: sha.clone(),
            }),
        )
        .unwrap();
        let ok_file = tmp.path().join("ok.out");
        fs::write(&ok_file, &ok_frame).unwrap();

        let script = write_test_script(
            tmp.path(),
            "dl-retry.sh",
            &format!(
                "#!/bin/sh\ncase \"$*\" in\n  *\"--offset 0 \"*) cat '{}' ;;\n  *) cat '{}' ;;\nesac\n",
                ok_file.display(),
                err_file.display()
            ),
        );
        let dest = tmp.path().join("ret.bundle");
        let part = dest.with_extension("part");
        // Seed an oversized `.part` larger than payload (but well under cap).
        fs::write(&part, vec![0xEEu8; 4096]).unwrap();

        let cfg = SshConfig::new(
            SshTransport::Command {
                program: script,
                args: Vec::new(),
                env: Vec::new(),
            },
            "test-ch",
        )
        .with_pinned_store_id("store-1");
        let receipt =
            download_transfer_bundle(&cfg, "tx-oversized", "returns", &dest, 10 << 20, |_| {})
                .unwrap();
        assert_eq!(receipt.received_bytes, payload.len() as u64);
        assert_eq!(receipt.sha256, sha);
        assert_eq!(fs::read(&dest).unwrap(), payload);
        assert!(!part.exists());
    }

    #[cfg(unix)]
    #[test]
    fn remote_terminal_connector_handle_tracks_live_updates() {
        let tmp = tempfile::tempdir().unwrap();
        let term = TerminalId(ulid::Ulid::generate());
        let run = RunSeq(1);
        let ready = BridgeHandshake::Ready(BridgeReady {
            magic: BRIDGE_READY_MAGIC.into(),
            bridge_protocol: BRIDGE_PROTOCOL,
            mode: BridgeMode::Terminal,
            channel: "test-ch".into(),
            store_id: Some("store-1".into()),
            instance: None,
            protocol: Some(chasm_shim_protocol::PROTOCOL),
            build_id: Some("b".into()),
            build_seq: Some(1),
            terminal_id: Some(term.to_string()),
            run_id: Some(run.to_string()),
            transfer_id: None,
            total_bytes: None,
            sha256: None,
            heartbeat_interval_ms: 5000,
            heartbeat_timeout_ms: 20000,
        });
        let mut out = Vec::new();
        crate::bridge::write_handshake(&mut out, &ready).unwrap();
        let out_file = tmp.path().join("term.out");
        fs::write(&out_file, &out).unwrap();
        let flag_file = tmp.path().join("go");
        // Emit stderr and exit only after `flag_file` appears so both updates
        // happen strictly after `RemoteTerminalConnector::connect` returns.
        let script = write_test_script(
            tmp.path(),
            "fake-term.sh",
            &format!(
                "#!/bin/sh\ncat '{}'\nwhile [ ! -e '{}' ]; do sleep 0.02; done\necho 'late-stderr-line' >&2\nexit 0\n",
                out_file.display(),
                flag_file.display()
            ),
        );
        let cfg = SshConfig::new(
            SshTransport::Command {
                program: script,
                args: Vec::new(),
                env: Vec::new(),
            },
            "test-ch",
        )
        .with_pinned_store_id("store-1");
        let mut connector = RemoteTerminalConnector::new(cfg).unwrap();
        let handle = connector.handle();
        let target = TerminalTarget {
            channel: "test-ch".into(),
            session_id: term.to_string(),
            run_id: run.to_string(),
        };
        let stream = connector.connect(&target).unwrap();
        assert!(handle.lock().active.is_some());

        fs::write(&flag_file, b"go").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if handle.stderr_tail().contains("late-stderr-line") && handle.lock().active.is_none() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            handle.stderr_tail().contains("late-stderr-line"),
            "stderr_tail missing live update: {:?}",
            handle.stderr_tail()
        );
        assert!(
            handle.lock().active.is_none(),
            "active proxy was not cleared on handle after exit"
        );
        drop(stream);
    }
}
