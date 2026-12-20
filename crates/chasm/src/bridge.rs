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
//! - `chasm bridge --terminal <id> --run <seq>` attaches to the verified
//!   terminal run's live PTY shim socket on its own stream.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::net::Shutdown;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chasm_client::bridge::{
    BRIDGE_PROTOCOL, BRIDGE_READY_MAGIC, BULK_ACK_INTERVAL, BridgeErrorCode, BridgeFrame,
    BridgeHandshake, BridgeMode, BridgeReady, BridgeStatus, BridgeTiming, BulkAck, BulkComplete,
    BulkError, BulkFinish, BulkFrame, BulkResume, DaemonState, MAX_BULK_BUNDLE_BYTES,
    MAX_BULK_CHUNK_LEN, MAX_DATA_PAYLOAD_LEN, encode_bridge_frame, encode_ping_frame,
    encode_pong_frame, read_bounded_payload, validate_sha256_hex, validate_store_id,
    validate_transfer_id, write_bulk_frame, write_handshake,
};
use chasm_core::channel::{Channel, ChannelPaths};
use chasm_core::daemon::{self, DaemonLock};
use chasm_core::ipc::IpcStream;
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
const MAX_OUT_FRAMES: usize = 1024;
const MAX_OUT_BYTES: usize = 32 << 20;
const EXIT_HANDSHAKE: u8 = 2;
const EXIT_HEARTBEAT_TIMEOUT: u8 = 3;
const EXIT_PEER_STALLED: u8 = 4;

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

fn run_status(args: &BridgeCmd) -> ExitCode {
    let channel_label = args.channel.clone().unwrap_or_default();
    let paths = match resolve_paths(args.channel.as_deref()) {
        Ok(paths) => paths,
        Err(err) => {
            print_status(&BridgeStatus {
                bridge_protocol: BRIDGE_PROTOCOL,
                channel: channel_label,
                daemon_state: DaemonState::UnsafeChannel,
                compatible: false,
                client_protocol: PROTOCOL,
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
                error: Some(err),
                hostname: hostname(),
                platform: Some(platform()),
            });
            return ExitCode::SUCCESS;
        }
    };
    let channel = paths.channel.to_string();
    let service_state = probe_service_state(&channel);
    let socket = match verified_daemon_socket(&paths) {
        Ok(socket) => socket,
        Err((BridgeErrorCode::DaemonUnavailable, msg)) => {
            print_status(&BridgeStatus {
                bridge_protocol: BRIDGE_PROTOCOL,
                channel,
                daemon_state: DaemonState::NotRunning,
                compatible: false,
                client_protocol: PROTOCOL,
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
                service_state,
                error: Some(msg),
                hostname: hostname(),
                platform: Some(platform()),
            });
            return ExitCode::SUCCESS;
        }
        Err((_, msg)) => {
            print_status(&BridgeStatus {
                bridge_protocol: BRIDGE_PROTOCOL,
                channel,
                daemon_state: DaemonState::UnsafeChannel,
                compatible: false,
                client_protocol: PROTOCOL,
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
                service_state,
                error: Some(msg),
                hostname: hostname(),
                platform: Some(platform()),
            });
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
            BridgeStatus {
                bridge_protocol: BRIDGE_PROTOCOL,
                channel,
                daemon_state: DaemonState::Running,
                compatible: info.protocol == PROTOCOL,
                client_protocol: PROTOCOL,
                daemon_protocol: Some(info.protocol),
                protocol_min: Some(info.protocol),
                protocol_max: Some(info.protocol),
                store_id,
                instance,
                build_id,
                build_seq,
                phase,
                scheduler_enabled,
                refusal: None,
                service_state,
                error: None,
                hostname: hostname(),
                platform: Some(platform()),
            }
        }
        DaemonProbe::ProtocolMismatch {
            min,
            max,
            build_id,
            build_seq,
        } => BridgeStatus {
            bridge_protocol: BRIDGE_PROTOCOL,
            channel,
            daemon_state: DaemonState::ProtocolMismatch,
            compatible: false,
            client_protocol: PROTOCOL,
            daemon_protocol: (min == max).then_some(min),
            protocol_min: Some(min),
            protocol_max: Some(max),
            store_id: None,
            instance: None,
            build_id: Some(build_id),
            build_seq: Some(build_seq),
            phase: None,
            scheduler_enabled: None,
            refusal: Some(format!(
                "daemon speaks protocol {min}..={max}, client speaks {PROTOCOL}"
            )),
            service_state,
            error: None,
            hostname: hostname(),
            platform: Some(platform()),
        },
        DaemonProbe::WrongChannel { channel: actual } => BridgeStatus {
            bridge_protocol: BRIDGE_PROTOCOL,
            channel,
            daemon_state: DaemonState::WrongChannel,
            compatible: false,
            client_protocol: PROTOCOL,
            daemon_protocol: None,
            protocol_min: None,
            protocol_max: None,
            store_id: None,
            instance: None,
            build_id: None,
            build_seq: None,
            phase: None,
            scheduler_enabled: None,
            refusal: Some(format!("daemon serves channel {actual}")),
            service_state,
            error: None,
            hostname: hostname(),
            platform: Some(platform()),
        },
        DaemonProbe::Refused(reason) => BridgeStatus {
            bridge_protocol: BRIDGE_PROTOCOL,
            channel,
            daemon_state: DaemonState::Unreachable,
            compatible: false,
            client_protocol: PROTOCOL,
            daemon_protocol: None,
            protocol_min: None,
            protocol_max: None,
            store_id: None,
            instance: None,
            build_id: None,
            build_seq: None,
            phase: None,
            scheduler_enabled: None,
            refusal: Some(format!("{reason:?}")),
            service_state,
            error: None,
            hostname: hostname(),
            platform: Some(platform()),
        },
        DaemonProbe::Unavailable(msg) => BridgeStatus {
            bridge_protocol: BRIDGE_PROTOCOL,
            channel,
            daemon_state: DaemonState::Unreachable,
            compatible: false,
            client_protocol: PROTOCOL,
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
            service_state,
            error: Some(msg),
            hostname: hostname(),
            platform: Some(platform()),
        },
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

fn run_daemon(
    paths: &ChannelPaths,
    expected_store_id: Option<&str>,
    timing: BridgeTiming,
) -> ExitCode {
    let channel = paths.channel.to_string();
    let socket = match verified_daemon_socket(paths) {
        Ok(socket) => socket,
        Err((code, msg)) => {
            emit_error(code, msg, Some(channel), None, None, None);
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let info = match verify_daemon_identity(paths, &socket, expected_store_id) {
        Ok(info) => info,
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
    if forward_socket != socket {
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
        let socket = match verified_daemon_socket(paths) {
            Ok(s) => s,
            Err((code, msg)) => {
                emit_error(code, msg, Some(channel), None, None, None);
                return ExitCode::from(EXIT_HANDSHAKE);
            }
        };
        match verify_daemon_identity(paths, &socket, Some(expected)) {
            Ok(info) => verified_store_id = Some(info.store_id),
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

struct OutQueue {
    frames: VecDeque<Vec<u8>>,
    bytes: usize,
    closed: bool,
}

struct RelayState {
    stop: AtomicBool,
    writer_done: AtomicBool,
    started: Instant,
    last_client_ms: AtomicU64,
    write_started_ms: AtomicU64,
    next_ping_seq: AtomicU64,
    out: Mutex<OutQueue>,
    out_wake: Condvar,
    ipc_ctl: IpcStream,
}

impl RelayState {
    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis().max(1) as u64
    }

    fn note_client_activity(&self) {
        self.last_client_ms.store(self.now_ms(), Ordering::Release);
    }

    fn client_deadline(&self, timeout: Duration) -> Instant {
        let now = self.now_ms();
        let last = self.last_client_ms.load(Ordering::Acquire);
        let due = last.saturating_add(timeout.as_millis().max(1) as u64);
        if due <= now {
            Instant::now()
        } else {
            Instant::now() + Duration::from_millis(due - now)
        }
    }

    fn heartbeat_expired(&self, timeout: Duration) -> bool {
        let last = self.last_client_ms.load(Ordering::Acquire);
        self.now_ms().saturating_sub(last) >= timeout.as_millis().max(1) as u64
    }

    fn write_stalled(&self, timeout: Duration) -> bool {
        let started = self.write_started_ms.load(Ordering::Acquire);
        started != 0 && self.now_ms().saturating_sub(started) >= timeout.as_millis().max(1) as u64
    }

    fn enqueue_control(&self, frame: Vec<u8>) -> bool {
        let mut q = self.out.lock().unwrap_or_else(|e| e.into_inner());
        if q.closed {
            return false;
        }
        q.bytes += frame.len();
        q.frames.push_front(frame);
        self.out_wake.notify_all();
        true
    }

    fn enqueue_data(&self, frame: Vec<u8>) -> bool {
        let mut q = self.out.lock().unwrap_or_else(|e| e.into_inner());
        if q.closed || q.frames.len() >= MAX_OUT_FRAMES || q.bytes + frame.len() > MAX_OUT_BYTES {
            return false;
        }
        q.bytes += frame.len();
        q.frames.push_back(frame);
        self.out_wake.notify_all();
        true
    }

    fn stop_and_close_ipc(&self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.ipc_ctl.shutdown(Shutdown::Both);
        let mut q = self.out.lock().unwrap_or_else(|e| e.into_inner());
        q.closed = true;
        q.frames.clear();
        q.bytes = 0;
        self.out_wake.notify_all();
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
    let _ = ipc_reader.set_read_timeout(Some(Duration::from_millis(200)));

    let state = Arc::new(RelayState {
        stop: AtomicBool::new(false),
        writer_done: AtomicBool::new(false),
        started: Instant::now(),
        last_client_ms: AtomicU64::new(1),
        write_started_ms: AtomicU64::new(0),
        next_ping_seq: AtomicU64::new(0),
        out: Mutex::new(OutQueue {
            frames: VecDeque::new(),
            bytes: 0,
            closed: false,
        }),
        out_wake: Condvar::new(),
        ipc_ctl,
    });

    // Dedicated stdout writer thread: sends queued data frames, pongs, and
    // periodic pings. `write_started_ms` lets the watchdog detect stalled
    // peers and hard-exit to immediately release the IPC socket.
    let writer_state = state.clone();
    let hb_interval = timing.heartbeat_interval.max(Duration::from_millis(25));
    let stdout_writer = thread::spawn(move || {
        let mut stdout = io::stdout();
        let mut last_ping = Instant::now();
        loop {
            let next = {
                let mut q = writer_state.out.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(frame) = q.frames.pop_front() {
                        q.bytes -= frame.len();
                        break Some(frame);
                    }
                    if q.closed || writer_state.stop.load(Ordering::Acquire) {
                        writer_state.writer_done.store(true, Ordering::Release);
                        return;
                    }
                    let wait = hb_interval.saturating_sub(last_ping.elapsed());
                    if wait.is_zero() {
                        break None;
                    }
                    q = writer_state
                        .out_wake
                        .wait_timeout(q, wait)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            };
            let frame = match next {
                Some(frame) => frame,
                None => {
                    last_ping = Instant::now();
                    let seq = writer_state.next_ping_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    encode_ping_frame(seq)
                }
            };
            writer_state
                .write_started_ms
                .store(writer_state.now_ms(), Ordering::Release);
            let res = stdout.write_all(&frame).and_then(|()| stdout.flush());
            writer_state.write_started_ms.store(0, Ordering::Release);
            if res.is_err() {
                writer_state.stop_and_close_ipc();
                writer_state.writer_done.store(true, Ordering::Release);
                return;
            }
        }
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
                Ok(None) => break,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(_) => break,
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
        // IPC EOF without clearing the queue first.
        down_state.stop.store(true, Ordering::Release);
        down_state.out_wake.notify_all();
        ExitCode::SUCCESS
    });

    // stdin -> IPC loop on the main thread.
    let exit_code = read_stdin_loop(&state, &mut ipc_writer, mode, hb_timeout);
    state.stop.store(true, Ordering::Release);
    let _ = state.ipc_ctl.shutdown(Shutdown::Both);
    state.out_wake.notify_all();
    let down_exit = ipc_to_stdout.join().unwrap_or(ExitCode::FAILURE);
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

fn is_shutdown_for_upgrade(payload: &[u8]) -> bool {
    (payload.windows(18).any(|w| w == b"ShutdownForUpgrade") || payload.contains(&b'\\'))
        && matches!(
            wire::decode::<ClientMsg>(payload),
            Ok(ClientMsg::ShutdownForUpgrade { .. })
        )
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

    let socket = match verified_daemon_socket(paths) {
        Ok(s) => s,
        Err((code, msg)) => {
            emit_error(code, msg, Some(channel), None, None, None);
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let info = match verify_daemon_identity(paths, &socket, Some(expected_store_id)) {
        Ok(info) => info,
        Err(code) => return code,
    };

    let staging_dir = paths.data_dir.join("transfers").join("staging");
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
            && hash_file(&bundle_path, expected_bytes).ok().as_deref()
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
            match hash_file(&part_path, len) {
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
        && let Err(e) = feed_prefix_into_hasher(&part_path, resume_offset, &mut hasher)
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
    loop {
        let deadline = Instant::now() + hb_timeout;
        #[cfg(unix)]
        let read_res =
            chasm_client::bridge::polled::read_bulk_frame(stdin_fd, || Some(deadline), &stop);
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
    let bucket = match transfer_kind {
        "returns" => "returns",
        "staging" => "staging",
        other => {
            emit_error(
                BridgeErrorCode::InvalidTransfer,
                format!("invalid transfer bucket {other:?}"),
                Some(channel),
                None,
                None,
                None,
            );
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let socket = match verified_daemon_socket(paths) {
        Ok(s) => s,
        Err((code, msg)) => {
            emit_error(code, msg, Some(channel), None, None, None);
            return ExitCode::from(EXIT_HANDSHAKE);
        }
    };
    let info = match verify_daemon_identity(paths, &socket, Some(expected_store_id)) {
        Ok(info) => info,
        Err(code) => return code,
    };

    let bundle_path = paths
        .data_dir
        .join("transfers")
        .join(bucket)
        .join(format!("{transfer_id}.bundle"));
    let meta = match fs::symlink_metadata(&bundle_path) {
        Ok(m) if m.is_file() => m,
        _ => {
            emit_error(
                BridgeErrorCode::TransferNotFound,
                format!("staged bundle {transfer_id} not found in {bucket}"),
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
    let sha256 = match hash_file(&bundle_path, total_bytes) {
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

fn hash_file(path: &Path, max_len: u64) -> io::Result<String> {
    let mut hasher = Sha256::new();
    feed_prefix_into_hasher(path, max_len, &mut hasher)?;
    Ok(hex_lower(&hasher.finalize()))
}

fn feed_prefix_into_hasher(path: &Path, max_len: u64, hasher: &mut Sha256) -> io::Result<()> {
    let mut file = File::open(path)?;
    let mut remaining = max_len;
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }
    Ok(())
}

fn empty_sha256() -> String {
    hex_lower(&Sha256::digest([]))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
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

fn hostname() -> Option<String> {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: `gethostname` writes at most `buf.len()` bytes into `buf`.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if rc != 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let name = std::str::from_utf8(&buf[..end]).ok()?.trim();
        (!name.is_empty()).then(|| name.to_owned())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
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
