//! `chasm bridge`: single-stream framed relay between SSH stdio and a local
//! `chasmd` or terminal `chasm-shim` socket.
//!
//! - `chasm bridge` connects to the validated channel's live `chasmd` socket
//!   (never starting, stopping, or replacing `chasmd`), checks `store_id` and
//!   `channel`, emits one versioned [`BridgeHandshake::Ready`] frame on
//!   stdout, then forwards bounded tagged frames bidirectionally. Bridge-level
//!   heartbeats expire the bridge and close its IPC socket promptly if the
//!   client stops responding or stalls.
//! - `chasm bridge --status` performs a read-only probe and prints JSON
//!   [`BridgeStatus`], working even when `chasmd` speaks a different protocol.
//! - `chasm bridge --tunnel` verifies the channel's daemon likewise, then
//!   carries TCP streams the client opens to this machine's loopback ports.
//! - `chasm bridge --attachment` verifies the channel's daemon likewise, then
//!   stores one file the client sends in the channel's attachment store.
//!   `--picture` does the same with a picture of a page, for the agent that
//!   asked for it ([`chasm_core::pictures`]).
//! - `chasm bridge --file` verifies the channel's daemon likewise, then
//!   writes one file of any size to disk as it arrives, for agents to read
//!   by its path ([`chasm_core::attachments::Incoming`]).
//! - `chasm bridge --read` verifies the channel's daemon likewise, then
//!   gives the client one file, or the list of a folder's files, if it is in
//!   a project's folder ([`chasm_core::project_files`]).
//! - `chasm bridge --terminal <id> --run <seq>` attaches to the verified
//!   terminal run's live PTY shim socket on its own stream.

mod read;

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::net::Shutdown;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use chasm_client::bridge::{
    ATTACHMENT_TIMEOUT, BRIDGE_PROTOCOL, BRIDGE_READY_MAGIC, BULK_ACK_INTERVAL, BridgeErrorCode,
    BridgeFrame, BridgeHandshake, BridgeMode, BridgeReady, BridgeStatus, BridgeTiming, BulkAck,
    BulkComplete, BulkError, BulkFile, BulkFinish, BulkFrame, BulkResume, BulkStored, DaemonState,
    HeartbeatState, MAX_ATTACHMENT_BYTES, MAX_BULK_BUNDLE_BYTES, MAX_BULK_CHUNK_LEN,
    MAX_DATA_PAYLOAD_LEN, Outbox, QueueLimits, ShutdownMode, encode_bridge_frame,
    encode_pong_frame, feed_file_prefix_into_hasher, file_stall, hash_file_prefix, hex_lower,
    is_shutdown_for_upgrade, read_bounded_payload, read_bulk_frame, run_outbox_writer,
    validate_sha256_hex, validate_store_id, validate_transfer_id, write_bulk_frame,
    write_handshake,
};
use chasm_client::tunnel::{
    self,
    mux::{Limits, Mux},
};
use chasm_core::attachments::Incoming;
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_core::daemon::{self, DaemonLock};
use chasm_core::ipc::IpcStream;
use chasm_core::remote::{hostname, platform};
use chasm_model::{RunSeq, TerminalId};
use chasm_protocol::ctl::{self, Phase as CtlPhase};
use chasm_protocol::{ClientKind, ClientMsg, FetchId, PROTOCOL, Refusal, ServerMsg, wire};
use chasm_run::session_dir::{self, ExitInfo, Intent};
use chasm_shim_protocol::ShimKind;
use chasm_shim_protocol::framing::write_frame;
use clap::Args;
use sha2::{Digest, Sha256};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const WATCHDOG_TICK: Duration = Duration::from_millis(100);
const EXIT_HANDSHAKE: u8 = 2;
const EXIT_HEARTBEAT_TIMEOUT: u8 = 3;
const EXIT_PEER_STALLED: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransferBucket {
    Returns,
    Staging,
}

impl TransferBucket {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "returns" => Ok(Self::Returns),
            "staging" => Ok(Self::Staging),
            other => Err(format!("invalid transfer bucket {other:?}")),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Returns => "returns",
            Self::Staging => "staging",
        }
    }

    fn dir(self, paths: &ChannelPaths) -> std::path::PathBuf {
        paths.data_dir.join("transfers").join(self.as_str())
    }
}

#[derive(Args)]
pub(crate) struct BridgeCmd {
    /// Channel to bridge; defaults to this binary's resolved channel.
    #[arg(long)]
    channel: Option<String>,
    /// Require the live daemon's persistent store_id to match this value.
    #[arg(long)]
    store_id: Option<String>,
    /// Print read-only JSON status (works across protocol mismatches).
    #[arg(long, conflicts_with_all = ["terminal", "run"])]
    status: bool,
    /// Attach to a terminal run's live PTY shim socket instead of chasmd.
    #[arg(long, requires = "run")]
    terminal: Option<String>,
    /// Run sequence for `--terminal`.
    #[arg(long, requires = "terminal")]
    run: Option<String>,
    /// Stage an incoming bundle off the command stream into the channel's
    /// private transfer staging directory.
    #[arg(
        long,
        conflicts_with_all = ["status", "terminal", "run", "transfer_download"],
        requires_all = ["expected_bytes", "expected_sha256"]
    )]
    transfer_upload: Option<String>,
    /// Stream a staged return/outgoing bundle off the command stream.
    #[arg(
        long,
        conflicts_with_all = ["status", "terminal", "run", "transfer_upload"]
    )]
    transfer_download: Option<String>,
    /// Carry TCP streams to this machine's loopback ports.
    #[arg(
        long,
        conflicts_with_all = ["status", "terminal", "run", "transfer_upload", "transfer_download"]
    )]
    tunnel: bool,
    /// Store a file from the client in the channel's attachment store.
    #[arg(
        long,
        conflicts_with_all = [
            "status", "terminal", "run", "transfer_upload", "transfer_download", "tunnel"
        ]
    )]
    attachment: bool,
    /// Store a picture of a page for the agent that asked for it.
    #[arg(
        long,
        conflicts_with_all = [
            "status", "terminal", "run", "transfer_upload", "transfer_download", "tunnel",
            "attachment"
        ]
    )]
    picture: bool,
    /// Take a file of any size, for agents to read by its path.
    #[arg(
        long,
        conflicts_with_all = [
            "status", "terminal", "run", "transfer_upload", "transfer_download", "tunnel",
            "attachment", "picture"
        ]
    )]
    file: bool,
    /// Give the client a file, or a list of files, of the projects' folders.
    #[arg(
        long,
        conflicts_with_all = [
            "status", "terminal", "run", "transfer_upload", "transfer_download", "tunnel",
            "attachment", "picture", "file"
        ]
    )]
    read: bool,
    /// Expected exact bundle byte length for `--transfer-upload`.
    #[arg(long, requires = "transfer_upload")]
    expected_bytes: Option<u64>,
    /// Expected lowercase SHA-256 hex digest for `--transfer-upload`.
    #[arg(long, requires = "transfer_upload")]
    expected_sha256: Option<String>,
    /// Maximum allowed bundle size in bytes for `--transfer-upload`.
    #[arg(long, default_value_t = MAX_BULK_BUNDLE_BYTES)]
    max_bytes: u64,
    /// Starting byte offset for `--transfer-download`.
    #[arg(long, default_value_t = 0)]
    offset: u64,
    /// Bundle bucket for `--transfer-download` (`returns` or `staging`).
    #[arg(long, default_value = "returns")]
    transfer_kind: String,
    /// Heartbeat ping interval in milliseconds.
    #[arg(long)]
    heartbeat_ms: Option<u64>,
    /// Heartbeat expiration timeout in milliseconds.
    #[arg(long)]
    heartbeat_timeout_ms: Option<u64>,
    /// Stalled stdout write timeout in milliseconds.
    #[arg(long)]
    write_timeout_ms: Option<u64>,
}

impl BridgeCmd {
    fn timing(&self) -> BridgeTiming {
        let mut timing = BridgeTiming::default();
        if let Some(ms) = self.heartbeat_ms {
            timing.heartbeat_interval = Duration::from_millis(ms.max(25));
        }
        if let Some(ms) = self.heartbeat_timeout_ms {
            timing.heartbeat_timeout = Duration::from_millis(ms.max(75));
        }
        if let Some(ms) = self.write_timeout_ms {
            timing.write_timeout = Duration::from_millis(ms.max(75));
        }
        timing
    }
}

pub(crate) fn run(args: BridgeCmd) -> ExitCode {
    if args.status {
        return run_status(&args);
    }
    let timing = args.timing();
    let paths = match resolve_paths(args.channel.as_deref()) {
        Ok(paths) => paths,
        Err(msg) => {
            emit_error(
                BridgeErrorCode::ChannelUnsafe,
                msg,
                args.channel,
                None,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    if let Some(expected) = &args.store_id
        && let Err(msg) = validate_store_id(expected)
    {
        emit_error(
            BridgeErrorCode::StoreMismatch,
            msg,
            Some(paths.channel.to_string()),
            None,
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }

    if let Some(transfer_id) = &args.transfer_upload {
        return run_transfer_upload(
            &paths,
            args.store_id.as_deref(),
            transfer_id,
            args.expected_bytes.expect("clap requires"),
            args.expected_sha256.as_deref().expect("clap requires"),
            args.max_bytes,
            timing,
        );
    }
    if let Some(transfer_id) = &args.transfer_download {
        return run_transfer_download(
            &paths,
            args.store_id.as_deref(),
            transfer_id,
            &args.transfer_kind,
            args.offset,
            args.max_bytes,
            timing,
        );
    }

    if args.tunnel {
        return run_tunnel(&paths, args.store_id.as_deref(), timing);
    }
    if args.attachment {
        let mode = BridgeMode::Attachment;
        return run_file(&paths, args.store_id.as_deref(), mode, timing);
    }
    if args.picture {
        return run_file(
            &paths,
            args.store_id.as_deref(),
            BridgeMode::Picture,
            timing,
        );
    }
    if args.file {
        return run_incoming(&paths, args.store_id.as_deref(), timing);
    }
    if args.read {
        return read::run(&paths, args.store_id.as_deref(), timing);
    }
    if let (Some(terminal), Some(run)) = (&args.terminal, &args.run) {
        run_terminal(&paths, args.store_id.as_deref(), terminal, run, timing)
    } else {
        run_daemon(&paths, args.store_id.as_deref(), timing)
    }
}

fn resolve_paths(requested: Option<&str>) -> Result<ChannelPaths, String> {
    match requested {
        Some(name) => {
            let channel = Channel::parse(name).map_err(|e| e.to_string())?;
            ChannelPaths::for_channel(channel).map_err(|e| e.to_string())
        }
        None => ChannelPaths::current().map_err(|e| e.to_string()),
    }
}

/// Checks whether the channel's persistent `chasmd.lock` is held by a live
/// daemon. A socket present while the lock is free is a stale or stray socket
/// and must never be adopted.
fn daemon_lock_held(paths: &ChannelPaths) -> Result<bool, String> {
    if !paths.data_dir.exists() {
        return Ok(false);
    }
    match DaemonLock::try_acquire(&paths.data_dir) {
        Ok(Some(_lock)) => Ok(false),
        Ok(None) => Ok(true),
        Err(e) => Err(format!("cannot check chasmd.lock: {e}")),
    }
}

fn verified_daemon_socket(
    paths: &ChannelPaths,
) -> Result<std::path::PathBuf, (BridgeErrorCode, String)> {
    let held = daemon_lock_held(paths).map_err(|e| (BridgeErrorCode::ChannelUnsafe, e))?;
    if !held {
        return Err((
            BridgeErrorCode::DaemonUnavailable,
            format!("no live chasmd holds channel {}", paths.channel),
        ));
    }
    let conn_paths = paths
        .connection_paths()
        .map_err(|e| (BridgeErrorCode::ChannelUnsafe, e.to_string()))?;
    if !conn_paths.runtime_dir.exists() {
        return Err((
            BridgeErrorCode::DaemonUnavailable,
            format!("no runtime directory for channel {}", paths.channel),
        ));
    }
    let socket = conn_paths
        .socket_path(daemon::SOCKET)
        .map_err(|e| (BridgeErrorCode::ChannelUnsafe, e.to_string()))?;
    Ok(socket)
}

struct ProbedWelcome {
    store_id: String,
    instance: String,
    protocol: u16,
    build_id: String,
    build_seq: u64,
    phase: String,
}

enum DaemonProbe {
    Welcomed {
        info: ProbedWelcome,
        stream: IpcStream,
        reader: BufReader<IpcStream>,
    },
    ProtocolMismatch {
        min: u16,
        max: u16,
        build_id: String,
        build_seq: u64,
    },
    WrongChannel {
        channel: String,
    },
    Refused(Refusal),
    Unavailable(String),
}

fn probe_daemon(paths: &ChannelPaths, socket: &std::path::Path) -> DaemonProbe {
    let stream = match IpcStream::connect(socket) {
        Ok(s) => s,
        Err(e) => return DaemonProbe::Unavailable(format!("cannot connect to chasmd: {e}")),
    };
    let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PROBE_TIMEOUT));
    let Ok(mut writer) = stream.try_clone() else {
        return DaemonProbe::Unavailable("cannot clone daemon socket".into());
    };
    let hello = ClientMsg::Hello {
        protocol_min: PROTOCOL,
        protocol_max: PROTOCOL,
        channel: paths.channel.to_string(),
        client: ClientKind::Ctl,
        build_id: chasm_build::BUILD_ID.to_owned(),
        build_seq: chasm_build::BUILD_SEQ,
    };
    if let Err(e) = wire::write(&mut writer, &hello).map_err(wire::io_error) {
        return DaemonProbe::Unavailable(format!("failed to send Hello: {e}"));
    }
    let mut reader = BufReader::new(stream);
    loop {
        match wire::read::<ServerMsg>(&mut reader).map_err(wire::io_error) {
            Ok(Some(ServerMsg::Welcome {
                protocol,
                instance,
                build_id,
                build_seq,
                phase,
                store_id,
                ..
            })) => {
                let info = ProbedWelcome {
                    store_id,
                    instance: instance.to_string(),
                    protocol,
                    build_id,
                    build_seq,
                    phase: format!("{phase:?}"),
                };
                return DaemonProbe::Welcomed {
                    info,
                    stream: writer,
                    reader,
                };
            }
            Ok(Some(ServerMsg::Refused {
                reason:
                    Refusal::Protocol {
                        min,
                        max,
                        build_id,
                        build_seq,
                    },
            })) => {
                return DaemonProbe::ProtocolMismatch {
                    min,
                    max,
                    build_id,
                    build_seq,
                };
            }
            Ok(Some(ServerMsg::Refused {
                reason: Refusal::WrongChannel { channel },
            })) => {
                return DaemonProbe::WrongChannel { channel };
            }
            Ok(Some(ServerMsg::Refused { reason })) => return DaemonProbe::Refused(reason),
            Ok(Some(_)) => continue,
            Ok(None) => return DaemonProbe::Unavailable("chasmd closed before Welcome".into()),
            Err(e) => return DaemonProbe::Unavailable(format!("error reading Welcome: {e}")),
        }
    }
}

fn base_status(
    channel: String,
    daemon_state: DaemonState,
    service_state: Option<String>,
) -> BridgeStatus {
    let mut status = BridgeStatus::unavailable(channel, daemon_state, PROTOCOL);
    status.service_state = service_state;
    status.hostname = hostname();
    status.platform = Some(platform());
    status.headless = std::env::current_exe()
        .and_then(fs::canonicalize)
        .ok()
        .and_then(|exe| exe.parent().and_then(install_kind));
    status
}

/// Whether the installation in `dir`, the directory of the running `chasm`,
/// is headless: `Some(true)` for a tree `install --headless` made, which it
/// marks with a `.chasm-headless` file; `Some(false)` for a desktop
/// installation, with its app or the links `install` records; `None` for a
/// checkout or a layout of the user's own.
fn install_kind(dir: &Path) -> Option<bool> {
    if fs::symlink_metadata(dir.join(".chasm-headless")).is_ok_and(|m| m.is_file()) {
        Some(true)
    } else if [".chasm-links", "chasm-app"]
        .iter()
        .any(|name| fs::symlink_metadata(dir.join(name)).is_ok())
    {
        Some(false)
    } else {
        None
    }
}

fn run_status(args: &BridgeCmd) -> ExitCode {
    let channel_label = args.channel.clone().unwrap_or_default();
    let paths = match resolve_paths(args.channel.as_deref()) {
        Ok(paths) => paths,
        Err(err) => {
            let mut status = base_status(channel_label, DaemonState::UnsafeChannel, None);
            status.error = Some(err);
            print_status(&status);
            return ExitCode::SUCCESS;
        }
    };
    let channel = paths.channel.to_string();
    let service_state = probe_service_state(&channel);
    let socket = match verified_daemon_socket(&paths) {
        Ok(socket) => socket,
        Err((BridgeErrorCode::DaemonUnavailable, msg)) => {
            let mut status = base_status(channel, DaemonState::NotRunning, service_state);
            status.error = Some(msg);
            print_status(&status);
            return ExitCode::SUCCESS;
        }
        Err((_, msg)) => {
            let mut status = base_status(channel, DaemonState::UnsafeChannel, service_state);
            status.error = Some(msg);
            print_status(&status);
            return ExitCode::SUCCESS;
        }
    };

    let status = match probe_daemon(&paths, &socket) {
        DaemonProbe::Welcomed {
            info,
            mut stream,
            mut reader,
        } => {
            let mut scheduler_enabled = None;
            let mut phase = Some(info.phase);
            let mut store_id = (!info.store_id.is_empty()).then_some(info.store_id);
            let mut instance = Some(info.instance);
            let mut build_id = Some(info.build_id);
            let mut build_seq = Some(info.build_seq);
            let req = FetchId(1);
            if wire::write(
                &mut stream,
                &ClientMsg::Ctl {
                    req,
                    request: Box::new(ctl::Request::Status),
                },
            )
            .is_ok()
            {
                let deadline = Instant::now() + PROBE_TIMEOUT;
                while Instant::now() < deadline {
                    match wire::read::<ServerMsg>(&mut reader) {
                        Ok(Some(ServerMsg::CtlResult { req: r, response })) if r == req => {
                            if let ctl::Response::Status(st) = *response {
                                scheduler_enabled = Some(st.scheduler_enabled);
                                phase = Some(format_ctl_phase(st.phase).to_owned());
                                if !st.store_id.is_empty() {
                                    store_id = Some(st.store_id);
                                }
                                if let Some(inst) = st.instance {
                                    instance = Some(inst.to_string());
                                }
                                if let Some(bid) = st.build_id {
                                    build_id = Some(bid);
                                }
                                if st.build_seq != 0 {
                                    build_seq = Some(st.build_seq);
                                }
                            }
                            break;
                        }
                        Ok(Some(_)) => continue,
                        _ => break,
                    }
                }
            }
            let _ = stream.shutdown(Shutdown::Both);
            let mut status = base_status(channel, DaemonState::Running, service_state);
            status.compatible = info.protocol == PROTOCOL;
            status.daemon_protocol = Some(info.protocol);
            status.protocol_min = Some(info.protocol);
            status.protocol_max = Some(info.protocol);
            status.store_id = store_id;
            status.instance = instance;
            status.build_id = build_id;
            status.build_seq = build_seq;
            status.phase = phase;
            status.scheduler_enabled = scheduler_enabled;
            status
        }
        DaemonProbe::ProtocolMismatch {
            min,
            max,
            build_id,
            build_seq,
        } => {
            let mut status = base_status(channel, DaemonState::ProtocolMismatch, service_state);
            status.daemon_protocol = (min == max).then_some(min);
            status.protocol_min = Some(min);
            status.protocol_max = Some(max);
            status.build_id = Some(build_id);
            status.build_seq = Some(build_seq);
            status.refusal = Some(format!(
                "daemon speaks protocol {min}..={max}, client speaks {PROTOCOL}"
            ));
            status
        }
        DaemonProbe::WrongChannel { channel: actual } => {
            let mut status = base_status(channel, DaemonState::WrongChannel, service_state);
            status.refusal = Some(format!("daemon serves channel {actual}"));
            status
        }
        DaemonProbe::Refused(reason) => {
            let mut status = base_status(channel, DaemonState::Unreachable, service_state);
            status.refusal = Some(format!("{reason:?}"));
            status
        }
        DaemonProbe::Unavailable(msg) => {
            let mut status = base_status(channel, DaemonState::Unreachable, service_state);
            status.error = Some(msg);
            status
        }
    };
    print_status(&status);
    ExitCode::SUCCESS
}

fn format_ctl_phase(phase: CtlPhase) -> &'static str {
    match phase {
        CtlPhase::Recovering => "recovering",
        CtlPhase::Ready => "ready",
        CtlPhase::Failed => "failed",
        CtlPhase::ShuttingDown => "shutting_down",
    }
}

fn print_status(status: &BridgeStatus) {
    if let Ok(json) = serde_json::to_string(status) {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "{json}");
        let _ = stdout.flush();
    }
}

struct VerifiedEndpoint {
    socket: std::path::PathBuf,
    info: ProbedWelcome,
}

fn verify_endpoint(
    paths: &ChannelPaths,
    expected_store_id: Option<&str>,
) -> Result<VerifiedEndpoint, ExitCode> {
    let channel = paths.channel.to_string();
    let socket = match verified_daemon_socket(paths) {
        Ok(socket) => socket,
        Err((code, msg)) => {
            emit_error(code, msg, Some(channel), None, None, None);
            return Err(ExitCode::from(EXIT_HANDSHAKE));
        }
    };
    let info = verify_daemon_identity(paths, &socket, expected_store_id)?;
    Ok(VerifiedEndpoint { socket, info })
}

fn run_daemon(
    paths: &ChannelPaths,
    expected_store_id: Option<&str>,
    timing: BridgeTiming,
) -> ExitCode {
    let channel = paths.channel.to_string();
    let endpoint = match verify_endpoint(paths, expected_store_id) {
        Ok(endpoint) => endpoint,
        Err(code) => return code,
    };

    // Re-check ownership/runtime path before opening the forwarding endpoint.
    let forward_socket = match verified_daemon_socket(paths) {
        Ok(s) => s,
        Err((code, msg)) => {
            emit_error(code, msg, Some(channel), None, None, None);
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    if forward_socket != endpoint.socket {
        emit_error(
            BridgeErrorCode::ChannelUnsafe,
            "daemon runtime socket changed during bridge startup".into(),
            Some(channel),
            None,
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }
    let ipc = match IpcStream::connect(&forward_socket) {
        Ok(s) => s,
        Err(e) => {
            emit_error(
                BridgeErrorCode::DaemonUnavailable,
                format!("cannot connect to chasmd: {e}"),
                Some(channel),
                None,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };

    let info = endpoint.info;
    let ready = BridgeHandshake::Ready(BridgeReady {
        magic: BRIDGE_READY_MAGIC.into(),
        bridge_protocol: BRIDGE_PROTOCOL,
        mode: BridgeMode::Daemon,
        channel: channel.clone(),
        store_id: Some(info.store_id.clone()),
        instance: Some(info.instance),
        protocol: Some(info.protocol),
        build_id: Some(info.build_id),
        build_seq: Some(info.build_seq),
        terminal_id: None,
        run_id: None,
        transfer_id: None,
        total_bytes: None,
        sha256: None,
        heartbeat_interval_ms: timing.heartbeat_interval.as_millis() as u64,
        heartbeat_timeout_ms: timing.heartbeat_timeout.as_millis() as u64,
    });
    if let Err(e) = write_handshake(&mut io::stdout().lock(), &ready) {
        eprintln!("chasm bridge: failed to write ready frame: {e}");
        return ExitCode::FAILURE;
    }

    run_forward_loop(ipc, BridgeMode::Daemon, Some(info.store_id), timing)
}

/// Writes the frame that says a bridge in `mode`, which only asked chasmd
/// who it is, is ready.
fn write_ready(
    paths: &ChannelPaths,
    mode: BridgeMode,
    info: ProbedWelcome,
    timing: BridgeTiming,
) -> io::Result<()> {
    let ready = BridgeHandshake::Ready(BridgeReady {
        magic: BRIDGE_READY_MAGIC.into(),
        bridge_protocol: BRIDGE_PROTOCOL,
        mode,
        channel: paths.channel.to_string(),
        store_id: Some(info.store_id),
        instance: Some(info.instance),
        protocol: Some(info.protocol),
        build_id: Some(chasm_build::BUILD_ID.to_owned()),
        build_seq: Some(chasm_build::BUILD_SEQ),
        terminal_id: None,
        run_id: None,
        transfer_id: None,
        total_bytes: None,
        sha256: None,
        heartbeat_interval_ms: timing.heartbeat_interval.as_millis() as u64,
        heartbeat_timeout_ms: timing.heartbeat_timeout.as_millis() as u64,
    });
    write_handshake(&mut io::stdout().lock(), &ready)
        .inspect_err(|e| eprintln!("chasm bridge: failed to write ready frame: {e}"))
}

/// Stores the file the client sends where `mode` says, and answers once it
/// is there whole.
fn run_file(
    paths: &ChannelPaths,
    expected_store_id: Option<&str>,
    mode: BridgeMode,
    timing: BridgeTiming,
) -> ExitCode {
    let info = match verify_endpoint(paths, expected_store_id) {
        Ok(endpoint) => endpoint.info,
        Err(code) => return code,
    };
    if write_ready(paths, mode, info, timing).is_err() {
        return ExitCode::FAILURE;
    }
    // A client that goes quiet would hold the reads below.
    thread::spawn(|| {
        thread::sleep(ATTACHMENT_TIMEOUT);
        eprintln!("chasm bridge: the file took too long");
        std::process::exit(i32::from(EXIT_HEARTBEAT_TIMEOUT));
    });
    let stored = receive_file(&mut io::stdin().lock()).and_then(|bytes| {
        let sha256 = match mode {
            BridgeMode::Picture => chasm_core::pictures::put(paths, &bytes)?,
            _ => chasm_core::attachments::store(paths, &bytes)?,
        };
        Ok(BulkComplete {
            received_bytes: bytes.len() as u64,
            sha256,
        })
    });
    let (answer, code) = match stored {
        Ok(done) => (BulkFrame::Complete(done), ExitCode::SUCCESS),
        Err(e) => {
            let error = BulkError {
                code: "file".into(),
                message: format!("cannot store the file: {e}"),
                retryable: false,
            };
            (BulkFrame::Error(error), ExitCode::FAILURE)
        }
    };
    match write_bulk_frame(&mut io::stdout().lock(), &answer) {
        Ok(()) => code,
        Err(_) => ExitCode::FAILURE,
    }
}

/// The file whose chunks arrive on `from`, as long as and with the digest
/// that its end says.
fn receive_file(from: &mut impl Read) -> io::Result<Vec<u8>> {
    let invalid = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what);
    let mut bytes = Vec::new();
    loop {
        match read_bulk_frame(from)? {
            Some(BulkFrame::Chunk { offset, data }) => {
                if offset != bytes.len() as u64 {
                    return Err(invalid("a chunk is out of order"));
                }
                if bytes.len() + data.len() > MAX_ATTACHMENT_BYTES {
                    return Err(invalid("it is too large"));
                }
                bytes.extend_from_slice(&data);
            }
            Some(BulkFrame::Finish(end)) => {
                let whole = end.total_bytes == bytes.len() as u64
                    && end.sha256 == chasm_core::attachments::id_of(&bytes);
                return match whole && !bytes.is_empty() {
                    true => Ok(bytes),
                    false => Err(invalid("it isn't whole")),
                };
            }
            Some(_) => return Err(invalid("an unexpected frame")),
            None => return Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
}

/// What stays free on the disk that a file from a client goes to, so that
/// chasmd and the agents can go on writing.
const DISK_RESERVE: u64 = 512 << 20;
/// How much of a file waits to be written to the disk.
const SYNC_EVERY: u64 = 16 << 20;

/// Takes the file the client sends, and answers with its path once it is
/// there whole. What there is of one that breaks off is deleted.
fn run_incoming(
    paths: &ChannelPaths,
    expected_store_id: Option<&str>,
    timing: BridgeTiming,
) -> ExitCode {
    let info = match verify_endpoint(paths, expected_store_id) {
        Ok(endpoint) => endpoint.info,
        Err(code) => return code,
    };
    if write_ready(paths, BridgeMode::File, info, timing).is_err() {
        return ExitCode::FAILURE;
    }
    let (answer, code) = match take_incoming(paths, file_stall(&timing)) {
        Ok(stored) => (BulkFrame::Stored(stored), ExitCode::SUCCESS),
        Err(e) => {
            eprintln!("chasm bridge: cannot take the file: {e}");
            let error = BulkError {
                code: "file".into(),
                message: match e.kind() {
                    io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                        "the disk there is full".into()
                    }
                    io::ErrorKind::UnexpectedEof => "the connection broke".into(),
                    io::ErrorKind::TimedOut => "the connection stalled".into(),
                    _ => e.to_string(),
                },
                retryable: false,
            };
            (BulkFrame::Error(error), ExitCode::FAILURE)
        }
    };
    match write_bulk_frame(&mut io::stdout().lock(), &answer) {
        Ok(()) => code,
        Err(_) => ExitCode::FAILURE,
    }
}

fn take_incoming(paths: &ChannelPaths, stall: Duration) -> io::Result<BulkStored> {
    let invalid = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what);
    let mut stdout = io::stdout().lock();
    let mut acknowledge =
        |received_bytes| write_bulk_frame(&mut stdout, &BulkFrame::Ack(BulkAck { received_bytes }));
    let Some(BulkFrame::File(BulkFile { name, bytes })) = next_bulk_frame(stall)? else {
        return Err(invalid("the file wasn't named"));
    };
    let mut file = Incoming::new(paths, &name)?;
    if let Some(free) = free_bytes(&paths.data_dir)
        && free.saturating_sub(DISK_RESERVE) < bytes
    {
        return Err(io::Error::other(format!(
            "the disk there has too little space left ({} MB)",
            free / 1_000_000
        )));
    }
    acknowledge(0)?;
    let (mut received, mut synced) = (0u64, 0u64);
    let mut hasher = Sha256::new();
    loop {
        match next_bulk_frame(stall)? {
            Some(BulkFrame::Chunk { offset, data }) => {
                if offset != received {
                    return Err(invalid("a part of it is out of order"));
                }
                received += data.len() as u64;
                if received > bytes {
                    return Err(invalid("it is larger than was said"));
                }
                file.write_all(&data)?;
                hasher.update(&data);
                if received - synced >= SYNC_EVERY {
                    file.sync()?;
                    synced = received;
                }
                acknowledge(received)?;
            }
            Some(BulkFrame::Finish(end)) => {
                let sha256 = hex_lower(&hasher.finalize());
                if received != bytes || end.total_bytes != bytes || end.sha256 != sha256 {
                    return Err(invalid("it didn't arrive whole"));
                }
                let path = file.finish()?;
                let path = (path.to_str()).ok_or_else(|| invalid("its path isn't UTF-8"))?;
                return Ok(BulkStored {
                    path: path.to_owned(),
                    sha256,
                });
            }
            Some(_) => return Err(invalid("an unexpected frame")),
            None => return Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
}

/// The client's next frame, waited for as long as `stall`.
fn next_bulk_frame(stall: Duration) -> io::Result<Option<BulkFrame>> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let stop = AtomicBool::new(false);
        let stdin = io::stdin().as_raw_fd();
        chasm_client::bridge::polled::read_bulk_frame(stdin, stall, || false, &stop)
    }
    #[cfg(not(unix))]
    {
        let _ = stall;
        read_bulk_frame(&mut io::stdin().lock())
    }
}

/// Carries the client's TCP streams until it goes. chasmd is only asked who
/// it is first, so a restart of it doesn't break them off.
fn run_tunnel(
    paths: &ChannelPaths,
    expected_store_id: Option<&str>,
    timing: BridgeTiming,
) -> ExitCode {
    let info = match verify_endpoint(paths, expected_store_id) {
        Ok(endpoint) => endpoint.info,
        Err(code) => return code,
    };
    if write_ready(paths, BridgeMode::Tunnel, info, timing).is_err() {
        return ExitCode::FAILURE;
    }

    let mux = Mux::server(Limits::for_server());
    let writer = mux.clone();
    thread::spawn(move || {
        let _ = writer.run_writer(io::stdout(), timing.heartbeat_interval);
        writer.close();
    });
    // The client's silence ends the read below, but not a write it leaves
    // stuck.
    let watched = mux.clone();
    thread::spawn(move || {
        while !watched.stalled(timing.write_timeout) {
            thread::sleep(Duration::from_secs(1).min(timing.write_timeout));
        }
        eprintln!("chasm bridge: peer stalled on stdout write");
        std::process::exit(i32::from(EXIT_PEER_STALLED));
    });
    let ended = tunnel::read_frames(&io::stdin(), &mux, || {
        mux.deadline(timing.heartbeat_timeout, timing.write_timeout)
    });
    mux.close();
    // Exiting closes the streams' sockets, whatever their threads wait for.
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            eprintln!("chasm bridge: client heartbeat timed out");
            ExitCode::from(EXIT_HEARTBEAT_TIMEOUT)
        }
        Err(e) => {
            eprintln!("chasm bridge: tunnel: {e}");
            ExitCode::FAILURE
        }
    }
}

fn verify_daemon_identity(
    paths: &ChannelPaths,
    socket: &std::path::Path,
    expected_store_id: Option<&str>,
) -> Result<ProbedWelcome, ExitCode> {
    let channel = paths.channel.to_string();
    match probe_daemon(paths, socket) {
        DaemonProbe::Welcomed { info, stream, .. } => {
            let _ = stream.shutdown(Shutdown::Both);
            if info.store_id.is_empty() {
                emit_error(
                    BridgeErrorCode::StoreMismatch,
                    "remote daemon did not report a store_id".into(),
                    Some(channel),
                    None,
                    Some(info.protocol),
                    Some(info.build_seq),
                );
                return Err(ExitCode::from(EXIT_HANDSHAKE));
            }
            if let Some(expected) = expected_store_id
                && info.store_id != expected
            {
                emit_error(
                    BridgeErrorCode::StoreMismatch,
                    format!(
                        "store_id mismatch: expected {expected}, got {}",
                        info.store_id
                    ),
                    Some(channel),
                    Some(info.store_id),
                    Some(info.protocol),
                    Some(info.build_seq),
                );
                return Err(ExitCode::from(EXIT_HANDSHAKE));
            }
            Ok(info)
        }
        DaemonProbe::ProtocolMismatch {
            min,
            max,
            build_id,
            build_seq,
        } => {
            emit_error(
                BridgeErrorCode::ProtocolMismatch,
                format!(
                    "daemon ({build_id}) speaks protocol {min}..={max}, bridge speaks {PROTOCOL}"
                ),
                Some(channel),
                None,
                (min == max).then_some(min),
                Some(build_seq),
            );
            Err(ExitCode::from(EXIT_HANDSHAKE))
        }
        DaemonProbe::WrongChannel { channel: actual } => {
            emit_error(
                BridgeErrorCode::WrongChannel,
                format!("daemon serves channel {actual}, expected {channel}"),
                Some(actual),
                None,
                None,
                None,
            );
            Err(ExitCode::from(EXIT_HANDSHAKE))
        }
        DaemonProbe::Refused(reason) => {
            emit_error(
                BridgeErrorCode::Internal,
                format!("daemon refused bridge probe: {reason:?}"),
                Some(channel),
                None,
                None,
                None,
            );
            Err(ExitCode::from(EXIT_HANDSHAKE))
        }
        DaemonProbe::Unavailable(msg) => {
            emit_error(
                BridgeErrorCode::DaemonUnavailable,
                msg,
                Some(channel),
                None,
                None,
                None,
            );
            Err(ExitCode::from(EXIT_HANDSHAKE))
        }
    }
}

fn run_terminal(
    paths: &ChannelPaths,
    expected_store_id: Option<&str>,
    terminal_arg: &str,
    run_arg: &str,
    timing: BridgeTiming,
) -> ExitCode {
    let channel = paths.channel.to_string();
    let terminal: TerminalId = match terminal_arg.parse() {
        Ok(id) => id,
        Err(_) => {
            emit_error(
                BridgeErrorCode::TerminalNotFound,
                format!("invalid terminal id {terminal_arg:?}"),
                Some(channel),
                None,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let run_seq: RunSeq = match run_arg.parse::<u32>() {
        Ok(r) if r > 0 => RunSeq(r),
        _ => {
            emit_error(
                BridgeErrorCode::TerminalNotFound,
                format!("invalid run sequence {run_arg:?}"),
                Some(channel),
                None,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let terminal_str = terminal.to_string();
    let run_str = run_seq.to_string();

    let mut verified_store_id = None;
    if let Some(expected) = expected_store_id {
        match verify_endpoint(paths, Some(expected)) {
            Ok(endpoint) => verified_store_id = Some(endpoint.info.store_id),
            Err(code) => return code,
        }
    }

    let run_dir = chasm_run::run_dir(paths, &terminal_str, &run_str);
    if !run_dir.is_dir() {
        emit_error(
            BridgeErrorCode::TerminalNotFound,
            format!("terminal run {terminal_str}/{run_str} not found"),
            Some(channel),
            verified_store_id,
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }
    if let Ok(Some(intent)) = session_dir::read_json::<Intent>(&run_dir, session_dir::INTENT) {
        if intent.channel != channel {
            emit_error(
                BridgeErrorCode::WrongChannel,
                format!(
                    "terminal run belongs to channel {}, expected {channel}",
                    intent.channel
                ),
                Some(intent.channel),
                verified_store_id,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
        if intent.kind != ShimKind::Pty {
            emit_error(
                BridgeErrorCode::TerminalNotFound,
                format!("run {terminal_str}/{run_str} is not a PTY terminal"),
                Some(channel),
                verified_store_id,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
        if intent.session_id != terminal_str || intent.run_id != run_str {
            emit_error(
                BridgeErrorCode::TerminalNotFound,
                "terminal run intent does not match requested IDs".into(),
                Some(channel),
                verified_store_id,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    }

    let conn_paths = match paths.connection_paths() {
        Ok(p) => p,
        Err(e) => {
            emit_error(
                BridgeErrorCode::ChannelUnsafe,
                e.to_string(),
                Some(channel),
                verified_store_id,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let shim_socket = match conn_paths.shim_socket_path(&terminal_str, &run_str) {
        Ok(s) => s,
        Err(e) => {
            emit_error(
                BridgeErrorCode::ChannelUnsafe,
                e.to_string(),
                Some(channel),
                verified_store_id,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let ipc = match IpcStream::connect(&shim_socket) {
        Ok(s) => s,
        Err(e) => {
            let exit_note = session_dir::read_json::<ExitInfo>(&run_dir, session_dir::EXIT)
                .ok()
                .flatten()
                .map(|ex| format!(" (exited status={:?} signal={:?})", ex.status, ex.signal))
                .unwrap_or_default();
            emit_error(
                BridgeErrorCode::TerminalNotFound,
                format!("terminal shim {terminal_str}/{run_str} unavailable: {e}{exit_note}"),
                Some(channel),
                verified_store_id,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };

    let ready = BridgeHandshake::Ready(BridgeReady {
        magic: BRIDGE_READY_MAGIC.into(),
        bridge_protocol: BRIDGE_PROTOCOL,
        mode: BridgeMode::Terminal,
        channel,
        store_id: verified_store_id,
        instance: None,
        protocol: Some(chasm_shim_protocol::PROTOCOL),
        build_id: Some(chasm_build::BUILD_ID.to_owned()),
        build_seq: Some(chasm_build::BUILD_SEQ),
        terminal_id: Some(terminal_str),
        run_id: Some(run_str),
        transfer_id: None,
        total_bytes: None,
        sha256: None,
        heartbeat_interval_ms: timing.heartbeat_interval.as_millis() as u64,
        heartbeat_timeout_ms: timing.heartbeat_timeout.as_millis() as u64,
    });
    if let Err(e) = write_handshake(&mut io::stdout().lock(), &ready) {
        eprintln!("chasm bridge: failed to write ready frame: {e}");
        return ExitCode::FAILURE;
    }

    run_forward_loop(ipc, BridgeMode::Terminal, None, timing)
}

struct RelayState {
    stop: AtomicBool,
    writer_done: AtomicBool,
    heartbeat: HeartbeatState,
    outbox: Outbox,
    ipc_ctl: IpcStream,
}

impl RelayState {
    fn note_client_activity(&self) {
        self.heartbeat.note_peer_activity();
    }

    fn client_deadline(&self, timeout: Duration) -> Instant {
        self.heartbeat.deadline(timeout)
    }

    fn heartbeat_expired(&self, timeout: Duration) -> bool {
        self.heartbeat.heartbeat_expired(timeout)
    }

    fn write_stalled(&self, timeout: Duration) -> bool {
        self.heartbeat.write_stalled(timeout)
    }

    fn enqueue_control(&self, frame: Vec<u8>) -> bool {
        self.outbox.enqueue_control(frame)
    }

    fn enqueue_data(&self, frame: Vec<u8>) -> bool {
        self.outbox.enqueue_data(frame)
    }

    fn stop_and_close_ipc(&self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.ipc_ctl.shutdown(Shutdown::Both);
        self.outbox.close(ShutdownMode::Abort);
    }
}

fn run_forward_loop(
    ipc: IpcStream,
    mode: BridgeMode,
    expected_store_id: Option<String>,
    timing: BridgeTiming,
) -> ExitCode {
    let Ok(ipc_ctl) = ipc.try_clone() else {
        return ExitCode::FAILURE;
    };
    let Ok(ipc_reader) = ipc.try_clone() else {
        return ExitCode::FAILURE;
    };
    let mut ipc_writer = ipc;
    let _ = ipc_writer.set_write_timeout(Some(timing.write_timeout));
    // Keep the IPC reader blocking so partial frames are never dropped on a
    // read timeout; every shutdown path closes `ipc_ctl` to unblock reads.
    let _ = ipc_reader.set_read_timeout(None);

    let state = Arc::new(RelayState {
        stop: AtomicBool::new(false),
        writer_done: AtomicBool::new(false),
        heartbeat: HeartbeatState::new(),
        outbox: Outbox::new(QueueLimits::default()),
        ipc_ctl,
    });

    // Dedicated stdout writer thread: sends queued control/data frames and
    // periodic pings. The watchdog detects stalled writes and hard-exits to
    // immediately release the IPC socket.
    let writer_state = state.clone();
    let hb_interval = timing.heartbeat_interval.max(Duration::from_millis(25));
    let stdout_writer = thread::spawn(move || {
        run_outbox_writer(
            io::stdout(),
            &writer_state.outbox,
            &writer_state.heartbeat,
            &writer_state.stop,
            hb_interval,
            || writer_state.stop_and_close_ipc(),
        );
        writer_state.writer_done.store(true, Ordering::Release);
    });

    // Watchdog thread: enforces heartbeat expiration and stalled stdout writes
    // even when both reader and writer threads are blocked in the kernel.
    let wd_state = state.clone();
    let hb_timeout = timing.heartbeat_timeout;
    let write_timeout = timing.write_timeout;
    let _watchdog = thread::spawn(move || {
        while !wd_state.writer_done.load(Ordering::Acquire) {
            thread::sleep(WATCHDOG_TICK);
            if wd_state.write_stalled(write_timeout) {
                wd_state.stop_and_close_ipc();
                eprintln!("chasm bridge: peer stalled on stdout write");
                std::process::exit(i32::from(EXIT_PEER_STALLED));
            }
            if !wd_state.stop.load(Ordering::Acquire) && wd_state.heartbeat_expired(hb_timeout) {
                wd_state.stop_and_close_ipc();
                eprintln!("chasm bridge: client heartbeat timed out");
                std::process::exit(i32::from(EXIT_HEARTBEAT_TIMEOUT));
            }
        }
    });

    // IPC -> stdout reader thread.
    let down_state = state.clone();
    let down_expected_store = expected_store_id;
    let ipc_to_stdout = thread::spawn(move || {
        let mut reader = ipc_reader;
        let mut welcome_verified = mode != BridgeMode::Daemon;
        while !down_state.stop.load(Ordering::Acquire) {
            let payload = match read_bounded_payload(&mut reader, MAX_DATA_PAYLOAD_LEN) {
                Ok(Some(payload)) => payload,
                Ok(None) | Err(_) => break,
            };
            if !welcome_verified {
                match verify_daemon_welcome(&payload, down_expected_store.as_deref()) {
                    WelcomeCheck::Ok => welcome_verified = true,
                    WelcomeCheck::Refusal => {}
                    WelcomeCheck::Reject(reason) => {
                        eprintln!("chasm bridge: {reason}");
                        down_state.stop_and_close_ipc();
                        return ExitCode::from(EXIT_HANDSHAKE);
                    }
                }
            }
            let Ok(frame) = encode_bridge_frame(&BridgeFrame::Data(payload)) else {
                break;
            };
            if !down_state.enqueue_data(frame) {
                eprintln!("chasm bridge: stdout queue overflowed");
                down_state.stop_and_close_ipc();
                return ExitCode::from(EXIT_PEER_STALLED);
            }
        }
        // Allow queued final frames (e.g. Exited or Refused) to flush on clean
        // IPC EOF without discarding them.
        down_state.stop.store(true, Ordering::Release);
        down_state.outbox.close(ShutdownMode::Drain);
        ExitCode::SUCCESS
    });

    // stdin -> IPC loop on the main thread.
    let exit_code = read_stdin_loop(&state, &mut ipc_writer, mode, hb_timeout);
    state.stop.store(true, Ordering::Release);
    let _ = state.ipc_ctl.shutdown(Shutdown::Both);
    let down_exit = ipc_to_stdout.join().unwrap_or(ExitCode::FAILURE);
    state.outbox.close(ShutdownMode::Drain);
    let _ = stdout_writer.join();
    if exit_code != ExitCode::SUCCESS {
        exit_code
    } else {
        down_exit
    }
}

fn read_stdin_loop(
    state: &RelayState,
    ipc_writer: &mut IpcStream,
    mode: BridgeMode,
    hb_timeout: Duration,
) -> ExitCode {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let stdin_fd = io::stdin().as_raw_fd();
        loop {
            let frame = match chasm_client::bridge::polled::read_bridge_frame(
                stdin_fd,
                || Some(state.client_deadline(hb_timeout)),
                || state.note_client_activity(),
                &state.stop,
            ) {
                Ok(Some(frame)) => frame,
                Ok(None) => return ExitCode::SUCCESS,
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                    state.stop_and_close_ipc();
                    eprintln!("chasm bridge: client heartbeat timed out");
                    return ExitCode::from(EXIT_HEARTBEAT_TIMEOUT);
                }
                Err(e)
                    if state.stop.load(Ordering::Acquire)
                        && e.kind() == io::ErrorKind::Interrupted =>
                {
                    return ExitCode::SUCCESS;
                }
                Err(e) => {
                    eprintln!("chasm bridge: stdin error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            state.note_client_activity();
            if !dispatch_client_frame(state, ipc_writer, mode, frame) {
                return ExitCode::SUCCESS;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let mut stdin = io::stdin().lock();
        loop {
            let frame = match chasm_client::bridge::read_bridge_frame(&mut stdin) {
                Ok(Some(frame)) => frame,
                Ok(None) => return ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("chasm bridge: stdin error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            state.note_client_activity();
            if !dispatch_client_frame(state, ipc_writer, mode, frame) {
                return ExitCode::SUCCESS;
            }
        }
    }
}

fn dispatch_client_frame(
    state: &RelayState,
    ipc_writer: &mut IpcStream,
    mode: BridgeMode,
    frame: BridgeFrame,
) -> bool {
    match frame {
        BridgeFrame::Ping(seq) => state.enqueue_control(encode_pong_frame(seq)),
        BridgeFrame::Pong(_) => true,
        BridgeFrame::Data(payload) => {
            if mode == BridgeMode::Daemon && is_shutdown_for_upgrade(&payload) {
                eprintln!("chasm bridge: refusing ShutdownForUpgrade on bridge stream");
                state.stop_and_close_ipc();
                return false;
            }
            write_frame(ipc_writer, &payload).is_ok()
        }
    }
}

enum WelcomeCheck {
    Ok,
    Refusal,
    Reject(String),
}

fn verify_daemon_welcome(payload: &[u8], expected_store_id: Option<&str>) -> WelcomeCheck {
    let Ok(msg) = wire::decode::<ServerMsg>(payload) else {
        return WelcomeCheck::Reject("invalid server handshake frame".into());
    };
    match msg {
        ServerMsg::Welcome { store_id, .. } => {
            if store_id.is_empty() {
                return WelcomeCheck::Reject("daemon Welcome omitted store_id".into());
            }
            if let Some(expected) = expected_store_id
                && store_id != expected
            {
                return WelcomeCheck::Reject(format!(
                    "daemon Welcome store_id changed (expected {expected}, got {store_id})"
                ));
            }
            WelcomeCheck::Ok
        }
        ServerMsg::Refused { .. } => WelcomeCheck::Refusal,
        _ => WelcomeCheck::Reject("unexpected message before Welcome".into()),
    }
}

fn run_transfer_upload(
    paths: &ChannelPaths,
    expected_store_id: Option<&str>,
    transfer_id: &str,
    expected_bytes: u64,
    expected_sha256: &str,
    max_bytes: u64,
    timing: BridgeTiming,
) -> ExitCode {
    let channel = paths.channel.to_string();
    let Some(expected_store_id) = expected_store_id else {
        emit_error(
            BridgeErrorCode::StoreMismatch,
            "--store-id is required for bulk transfer uploads".into(),
            Some(channel),
            None,
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    };
    if let Err(msg) = validate_transfer_id(transfer_id) {
        emit_error(
            BridgeErrorCode::InvalidTransfer,
            msg,
            Some(channel),
            None,
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }
    let expected_sha256 = match validate_sha256_hex(expected_sha256) {
        Ok(s) => s,
        Err(msg) => {
            emit_error(
                BridgeErrorCode::InvalidTransfer,
                msg,
                Some(channel),
                None,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let cap = max_bytes.min(MAX_BULK_BUNDLE_BYTES);
    if expected_bytes == 0 || expected_bytes > cap {
        emit_error(
            BridgeErrorCode::BundleTooLarge,
            format!("bundle size {expected_bytes} exceeds cap {cap}"),
            Some(channel),
            None,
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }

    let endpoint = match verify_endpoint(paths, Some(expected_store_id)) {
        Ok(endpoint) => endpoint,
        Err(code) => return code,
    };
    let info = endpoint.info;

    let staging_dir = TransferBucket::Staging.dir(paths);
    if let Err(e) = ensure_private_dir(&staging_dir) {
        emit_error(
            BridgeErrorCode::Internal,
            format!("cannot prepare staging directory: {e}"),
            Some(channel),
            Some(info.store_id),
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }
    let bundle_path = staging_dir.join(format!("{transfer_id}.bundle"));
    let part_path = staging_dir.join(format!("{transfer_id}.part"));
    let lock_path = staging_dir.join(format!(".{transfer_id}.lock"));
    let _upload_lock = match try_lock_transfer(&lock_path) {
        Ok(Some(f)) => f,
        Ok(None) => {
            emit_error(
                BridgeErrorCode::InvalidTransfer,
                format!("another upload is already active for transfer {transfer_id}"),
                Some(channel),
                Some(info.store_id),
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
        Err(e) => {
            emit_error(
                BridgeErrorCode::Internal,
                format!("cannot acquire upload lock: {e}"),
                Some(channel),
                Some(info.store_id),
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };

    // Idempotent completion if the exact verified bundle is already staged.
    // Refuse to overwrite an existing completed bundle with different bytes/digest.
    if let Ok(meta) = fs::symlink_metadata(&bundle_path) {
        if meta.is_file()
            && meta.len() == expected_bytes
            && hash_file_prefix(&bundle_path, expected_bytes)
                .ok()
                .as_deref()
                == Some(expected_sha256.as_str())
        {
            let ready = BridgeHandshake::Ready(BridgeReady {
                magic: BRIDGE_READY_MAGIC.into(),
                bridge_protocol: BRIDGE_PROTOCOL,
                mode: BridgeMode::TransferUpload,
                channel,
                store_id: Some(info.store_id),
                instance: Some(info.instance),
                protocol: Some(info.protocol),
                build_id: Some(info.build_id),
                build_seq: Some(info.build_seq),
                terminal_id: None,
                run_id: None,
                transfer_id: Some(transfer_id.to_owned()),
                total_bytes: Some(expected_bytes),
                sha256: Some(expected_sha256.clone()),
                heartbeat_interval_ms: timing.heartbeat_interval.as_millis() as u64,
                heartbeat_timeout_ms: timing.heartbeat_timeout.as_millis() as u64,
            });
            let mut stdout = io::stdout().lock();
            if write_handshake(&mut stdout, &ready).is_err() {
                return ExitCode::FAILURE;
            }
            let _ = write_bulk_frame(
                &mut stdout,
                &BulkFrame::Complete(BulkComplete {
                    received_bytes: expected_bytes,
                    sha256: expected_sha256,
                }),
            );
            return ExitCode::SUCCESS;
        }
        emit_error(
            BridgeErrorCode::InvalidTransfer,
            format!(
                "transfer {transfer_id} already has an immutable staged bundle with different content"
            ),
            Some(channel),
            Some(info.store_id),
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }

    // Check existing partial file for resume.
    let (resume_offset, prefix_sha) = match fs::symlink_metadata(&part_path) {
        Ok(meta) if meta.is_file() && meta.len() <= expected_bytes => {
            let len = meta.len();
            match hash_file_prefix(&part_path, len) {
                Ok(sha) => (len, sha),
                Err(_) => {
                    let _ = fs::remove_file(&part_path);
                    (0, empty_sha256())
                }
            }
        }
        Ok(_) => {
            let _ = fs::remove_file(&part_path);
            (0, empty_sha256())
        }
        Err(_) => (0, empty_sha256()),
    };

    // Free-disk-space check for remaining bytes (plus small headroom).
    let remaining = expected_bytes.saturating_sub(resume_offset);
    if let Some(free) = free_bytes(&staging_dir)
        && free < remaining.saturating_add(4 << 20)
    {
        emit_error(
            BridgeErrorCode::InsufficientSpace,
            format!(
                "insufficient disk space in staging directory (need {remaining} bytes, free {free} bytes)"
            ),
            Some(channel),
            Some(info.store_id),
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }

    let mut file = match open_part_file(&part_path, resume_offset) {
        Ok(f) => f,
        Err(e) => {
            emit_error(
                BridgeErrorCode::Internal,
                format!("cannot open staging file: {e}"),
                Some(channel),
                Some(info.store_id),
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };

    let ready = BridgeHandshake::Ready(BridgeReady {
        magic: BRIDGE_READY_MAGIC.into(),
        bridge_protocol: BRIDGE_PROTOCOL,
        mode: BridgeMode::TransferUpload,
        channel,
        store_id: Some(info.store_id),
        instance: Some(info.instance),
        protocol: Some(info.protocol),
        build_id: Some(info.build_id),
        build_seq: Some(info.build_seq),
        terminal_id: None,
        run_id: None,
        transfer_id: Some(transfer_id.to_owned()),
        total_bytes: Some(expected_bytes),
        sha256: Some(expected_sha256.clone()),
        heartbeat_interval_ms: timing.heartbeat_interval.as_millis() as u64,
        heartbeat_timeout_ms: timing.heartbeat_timeout.as_millis() as u64,
    });
    let mut stdout = io::stdout().lock();
    if write_handshake(&mut stdout, &ready).is_err() {
        return ExitCode::FAILURE;
    }
    if write_bulk_frame(
        &mut stdout,
        &BulkFrame::Resume(BulkResume {
            offset: resume_offset,
            prefix_sha256: prefix_sha,
        }),
    )
    .is_err()
    {
        return ExitCode::FAILURE;
    }

    let mut current_offset = resume_offset;
    let mut last_ack = resume_offset;
    let mut hasher = Sha256::new();
    if resume_offset > 0
        && let Err(e) = feed_file_prefix_into_hasher(&part_path, resume_offset, &mut hasher)
    {
        let _ = write_bulk_frame(
            &mut stdout,
            &BulkFrame::Error(BulkError {
                code: "io_error".into(),
                message: e.to_string(),
                retryable: true,
            }),
        );
        return ExitCode::FAILURE;
    }

    let stdin = io::stdin();
    #[cfg(unix)]
    let stdin_fd = {
        use std::os::unix::io::AsRawFd;
        stdin.as_raw_fd()
    };
    #[cfg(not(unix))]
    let mut stdin_lock = stdin.lock();
    let stop = AtomicBool::new(false);
    let hb_timeout = timing.heartbeat_timeout;
    let mut pinged = Instant::now();
    loop {
        #[cfg(unix)]
        let read_res =
            chasm_client::bridge::polled::read_bulk_frame(stdin_fd, hb_timeout, || false, &stop);
        #[cfg(not(unix))]
        let read_res = chasm_client::bridge::read_bulk_frame(&mut stdin_lock);
        let frame = match read_res {
            Ok(Some(f)) => f,
            Ok(None) => {
                // Interrupted upload: leave `.part` intact for future resume.
                let _ = file.sync_all();
                return ExitCode::FAILURE;
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                let _ = file.sync_all();
                let _ = write_bulk_frame(
                    &mut stdout,
                    &BulkFrame::Error(BulkError {
                        code: "timeout".into(),
                        message: "upload timed out waiting for peer".into(),
                        retryable: true,
                    }),
                );
                return ExitCode::FAILURE;
            }
            Err(e) => {
                let _ = file.sync_all();
                let _ = write_bulk_frame(
                    &mut stdout,
                    &BulkFrame::Error(BulkError {
                        code: "frame_error".into(),
                        message: e.to_string(),
                        retryable: true,
                    }),
                );
                return ExitCode::FAILURE;
            }
        };
        match frame {
            BulkFrame::Ping(seq) => {
                if write_bulk_frame(&mut stdout, &BulkFrame::Pong(seq)).is_err() {
                    return ExitCode::FAILURE;
                }
            }
            BulkFrame::Pong(_) => {}
            BulkFrame::Chunk { offset, data } => {
                // Client signals prefix mismatch by restarting at offset 0.
                if offset == 0 && current_offset > 0 {
                    if let Err(e) = file.set_len(0).and_then(|()| file.seek(SeekFrom::Start(0))) {
                        let _ = write_bulk_frame(
                            &mut stdout,
                            &BulkFrame::Error(BulkError {
                                code: "io_error".into(),
                                message: e.to_string(),
                                retryable: true,
                            }),
                        );
                        return ExitCode::FAILURE;
                    }
                    current_offset = 0;
                    last_ack = 0;
                    hasher = Sha256::new();
                }
                if offset != current_offset {
                    let _ = write_bulk_frame(
                        &mut stdout,
                        &BulkFrame::Error(BulkError {
                            code: "offset_mismatch".into(),
                            message: format!("expected offset {current_offset}, got {offset}"),
                            retryable: true,
                        }),
                    );
                    return ExitCode::FAILURE;
                }
                let next = match current_offset.checked_add(data.len() as u64) {
                    Some(n) if n <= expected_bytes => n,
                    _ => {
                        let _ = write_bulk_frame(
                            &mut stdout,
                            &BulkFrame::Error(BulkError {
                                code: "bundle_too_large".into(),
                                message: "chunk exceeds expected bundle length".into(),
                                retryable: false,
                            }),
                        );
                        return ExitCode::FAILURE;
                    }
                };
                if let Err(e) = file.write_all(&data) {
                    let _ = write_bulk_frame(
                        &mut stdout,
                        &BulkFrame::Error(BulkError {
                            code: "write_error".into(),
                            message: e.to_string(),
                            retryable: true,
                        }),
                    );
                    return ExitCode::FAILURE;
                }
                hasher.update(&data);
                current_offset = next;
                // On a slow connection acknowledgements are further apart
                // than the client waits for a sign of life.
                if pinged.elapsed() >= timing.heartbeat_interval {
                    pinged = Instant::now();
                    if write_bulk_frame(&mut stdout, &BulkFrame::Ping(0)).is_err() {
                        return ExitCode::FAILURE;
                    }
                }
                if current_offset.saturating_sub(last_ack) >= BULK_ACK_INTERVAL {
                    if let Err(e) = file.sync_data() {
                        let _ = write_bulk_frame(
                            &mut stdout,
                            &BulkFrame::Error(BulkError {
                                code: "sync_error".into(),
                                message: e.to_string(),
                                retryable: true,
                            }),
                        );
                        return ExitCode::FAILURE;
                    }
                    last_ack = current_offset;
                    if write_bulk_frame(
                        &mut stdout,
                        &BulkFrame::Ack(BulkAck {
                            received_bytes: current_offset,
                        }),
                    )
                    .is_err()
                    {
                        return ExitCode::FAILURE;
                    }
                }
            }
            BulkFrame::Finish(BulkFinish {
                total_bytes,
                sha256,
            }) => {
                let actual_sha = hex_lower(&hasher.finalize());
                let finish_sha = sha256.to_ascii_lowercase();
                if total_bytes != expected_bytes || current_offset != expected_bytes {
                    let _ = fs::remove_file(&part_path);
                    let _ = write_bulk_frame(
                        &mut stdout,
                        &BulkFrame::Error(BulkError {
                            code: "length_mismatch".into(),
                            message: format!(
                                "expected {expected_bytes} bytes, received {current_offset} (finish declared {total_bytes})"
                            ),
                            retryable: true,
                        }),
                    );
                    return ExitCode::FAILURE;
                }
                if actual_sha != expected_sha256 || finish_sha != expected_sha256 {
                    let _ = fs::remove_file(&part_path);
                    let _ = write_bulk_frame(
                        &mut stdout,
                        &BulkFrame::Error(BulkError {
                            code: "digest_mismatch".into(),
                            message: format!(
                                "expected SHA-256 {expected_sha256}, got {actual_sha}"
                            ),
                            retryable: true,
                        }),
                    );
                    return ExitCode::FAILURE;
                }
                if let Err(e) = file.sync_all() {
                    let _ = write_bulk_frame(
                        &mut stdout,
                        &BulkFrame::Error(BulkError {
                            code: "sync_error".into(),
                            message: e.to_string(),
                            retryable: true,
                        }),
                    );
                    return ExitCode::FAILURE;
                }
                drop(file);
                if let Err(e) = fs::rename(&part_path, &bundle_path) {
                    let _ = write_bulk_frame(
                        &mut stdout,
                        &BulkFrame::Error(BulkError {
                            code: "rename_error".into(),
                            message: e.to_string(),
                            retryable: true,
                        }),
                    );
                    return ExitCode::FAILURE;
                }
                sync_dir(&staging_dir);
                let _ = write_bulk_frame(
                    &mut stdout,
                    &BulkFrame::Complete(BulkComplete {
                        received_bytes: expected_bytes,
                        sha256: expected_sha256,
                    }),
                );
                return ExitCode::SUCCESS;
            }
            BulkFrame::Error(_)
            | BulkFrame::File(_)
            | BulkFrame::Stored(_)
            | BulkFrame::Read(_)
            | BulkFrame::Found(_)
            | BulkFrame::Resume(_)
            | BulkFrame::Ack(_)
            | BulkFrame::Complete(_) => {
                let _ = file.sync_all();
                let _ = write_bulk_frame(
                    &mut stdout,
                    &BulkFrame::Error(BulkError {
                        code: "unexpected_frame".into(),
                        message: "unexpected bulk frame from uploader".into(),
                        retryable: false,
                    }),
                );
                return ExitCode::FAILURE;
            }
        }
    }
}

fn run_transfer_download(
    paths: &ChannelPaths,
    expected_store_id: Option<&str>,
    transfer_id: &str,
    transfer_kind: &str,
    offset: u64,
    max_bytes: u64,
    timing: BridgeTiming,
) -> ExitCode {
    let channel = paths.channel.to_string();
    let Some(expected_store_id) = expected_store_id else {
        emit_error(
            BridgeErrorCode::StoreMismatch,
            "--store-id is required for bulk transfer downloads".into(),
            Some(channel),
            None,
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    };
    if let Err(msg) = validate_transfer_id(transfer_id) {
        emit_error(
            BridgeErrorCode::InvalidTransfer,
            msg,
            Some(channel),
            None,
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }
    let bucket = match TransferBucket::parse(transfer_kind) {
        Ok(bucket) => bucket,
        Err(msg) => {
            emit_error(
                BridgeErrorCode::InvalidTransfer,
                msg,
                Some(channel),
                None,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let endpoint = match verify_endpoint(paths, Some(expected_store_id)) {
        Ok(endpoint) => endpoint,
        Err(code) => return code,
    };
    let info = endpoint.info;

    let bundle_path = bucket.dir(paths).join(format!("{transfer_id}.bundle"));
    let meta = match fs::symlink_metadata(&bundle_path) {
        Ok(m) if m.is_file() => m,
        _ => {
            emit_error(
                BridgeErrorCode::TransferNotFound,
                format!(
                    "staged bundle {transfer_id} not found in {}",
                    bucket.as_str()
                ),
                Some(channel),
                Some(info.store_id),
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let total_bytes = meta.len();
    let cap = max_bytes.min(MAX_BULK_BUNDLE_BYTES);
    if total_bytes > cap {
        emit_error(
            BridgeErrorCode::BundleTooLarge,
            format!("bundle size {total_bytes} exceeds cap {cap}"),
            Some(channel),
            Some(info.store_id),
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }
    if offset > total_bytes {
        emit_error(
            BridgeErrorCode::InvalidTransfer,
            format!("offset {offset} exceeds bundle length {total_bytes}"),
            Some(channel),
            Some(info.store_id),
            None,
            None,
        );
        return ExitCode::from(EXIT_HANDSHAKE);
    }
    let sha256 = match hash_file_prefix(&bundle_path, total_bytes) {
        Ok(s) => s,
        Err(e) => {
            emit_error(
                BridgeErrorCode::Internal,
                format!("cannot hash bundle: {e}"),
                Some(channel),
                Some(info.store_id),
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let mut file = match File::open(&bundle_path) {
        Ok(f) => f,
        Err(e) => {
            emit_error(
                BridgeErrorCode::Internal,
                format!("cannot open bundle: {e}"),
                Some(channel),
                Some(info.store_id),
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return ExitCode::FAILURE;
    }

    let ready = BridgeHandshake::Ready(BridgeReady {
        magic: BRIDGE_READY_MAGIC.into(),
        bridge_protocol: BRIDGE_PROTOCOL,
        mode: BridgeMode::TransferDownload,
        channel,
        store_id: Some(info.store_id),
        instance: Some(info.instance),
        protocol: Some(info.protocol),
        build_id: Some(info.build_id),
        build_seq: Some(info.build_seq),
        terminal_id: None,
        run_id: None,
        transfer_id: Some(transfer_id.to_owned()),
        total_bytes: Some(total_bytes),
        sha256: Some(sha256.clone()),
        heartbeat_interval_ms: timing.heartbeat_interval.as_millis() as u64,
        heartbeat_timeout_ms: timing.heartbeat_timeout.as_millis() as u64,
    });
    let mut stdout = io::stdout().lock();
    if write_handshake(&mut stdout, &ready).is_err() {
        return ExitCode::FAILURE;
    }

    let mut cur = offset;
    let mut buf = vec![0u8; MAX_BULK_CHUNK_LEN];
    while cur < total_bytes {
        let want = ((total_bytes - cur) as usize).min(buf.len());
        let n = match file.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = write_bulk_frame(
                    &mut stdout,
                    &BulkFrame::Error(BulkError {
                        code: "read_error".into(),
                        message: e.to_string(),
                        retryable: true,
                    }),
                );
                return ExitCode::FAILURE;
            }
        };
        if write_bulk_frame(
            &mut stdout,
            &BulkFrame::Chunk {
                offset: cur,
                data: buf[..n].to_vec(),
            },
        )
        .is_err()
        {
            return ExitCode::FAILURE;
        }
        cur += n as u64;
    }
    if write_bulk_frame(
        &mut stdout,
        &BulkFrame::Finish(BulkFinish {
            total_bytes,
            sha256,
        }),
    )
    .is_err()
    {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn try_lock_transfer(path: &Path) -> io::Result<Option<File>> {
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        // SAFETY: `file.as_raw_fd()` is a valid open file descriptor.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::WouldBlock {
                return Ok(None);
            }
            return Err(err);
        }
    }
    Ok(Some(file))
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn open_part_file(path: &Path, offset: u64) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.set_len(offset)?;
    file.seek(SeekFrom::Start(offset))?;
    Ok(file)
}

fn empty_sha256() -> String {
    hex_lower(&Sha256::digest([]))
}

fn sync_dir(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        let _ = f.sync_all();
    }
}

fn free_bytes(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        #[allow(clippy::unnecessary_cast)]
        Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn emit_error(
    code: BridgeErrorCode,
    message: String,
    channel: Option<String>,
    store_id: Option<String>,
    protocol: Option<u16>,
    build_seq: Option<u64>,
) {
    eprintln!("chasm bridge: {message}");
    let hs = BridgeHandshake::Error {
        code,
        message,
        channel,
        store_id,
        protocol,
        build_seq,
    };
    let _ = write_handshake(&mut io::stdout().lock(), &hs);
}

fn probe_service_state(channel: &str) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let unit = if channel == "stable" {
            "chasmd.service".to_owned()
        } else {
            format!("chasmd-{channel}.service")
        };
        let config_home = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::home_dir().map(|h| h.join(".config")))?;
        let unit_path = config_home.join("systemd/user").join(&unit);
        if !unit_path.is_file() {
            return None;
        }
        let out = chasm_core::spawn::output(std::process::Command::new("systemctl").args([
            "--user",
            "is-active",
            &unit,
        ]))
        .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = channel;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_kind_tells_headless_desktop_and_unknown_trees_apart() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path();
        assert_eq!(install_kind(tree), None, "a checkout or custom layout");

        fs::write(tree.join("chasm-app"), "").unwrap();
        assert_eq!(install_kind(tree), Some(false), "a desktop tree");
        fs::remove_file(tree.join("chasm-app")).unwrap();
        fs::write(tree.join(".chasm-links"), "").unwrap();
        assert_eq!(install_kind(tree), Some(false), "an installed desktop tree");

        // install --headless records its links too.
        fs::write(tree.join(".chasm-headless"), "1\n").unwrap();
        assert_eq!(install_kind(tree), Some(true));

        fs::remove_file(tree.join(".chasm-headless")).unwrap();
        fs::create_dir(tree.join(".chasm-headless")).unwrap();
        assert_eq!(
            install_kind(tree),
            Some(false),
            "only a regular file marks a headless tree"
        );
    }
}
