//! Transfer bundles in bulk, each over a `chasm bridge` connection of its own.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use chasm_core::text::hex_lower;
use sha2::{Digest, Sha256};

use super::{BridgeProcess, SshConfig, SshError, handshake_bridge};
use crate::bridge::{
    BridgeErrorCode, BridgeMode, BulkFinish, BulkFrame, MAX_BULK_BUNDLE_BYTES, MAX_BULK_CHUNK_LEN,
    feed_file_prefix_into_hasher, validate_sha256_hex, validate_transfer_id, write_bulk_frame,
};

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

#[cfg(all(test, unix))]
mod tests {
    use std::time::{Duration, Instant};

    use super::super::SshTransport;
    use super::super::tests::write_test_script;
    use super::*;
    use crate::bridge::{BRIDGE_PROTOCOL, BRIDGE_READY_MAGIC, BridgeHandshake, BridgeReady};
    use crate::core::IdentityMismatch;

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

    #[test]
    fn a_bulk_transfer_says_why_it_could_not_start() {
        for err in bulk_errors("echo 'chasm: command not found' >&2; exit 127") {
            assert!(
                err.to_string().contains("chasm: command not found"),
                "{err}"
            );
        }
    }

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

    #[test]
    fn a_bulk_transfer_that_ends_midway_says_why() {
        for err in bulk_errors("cat \"$ready\"; echo 'disk went away' >&2; exit 1") {
            assert!(err.to_string().contains("disk went away"), "{err}");
        }
    }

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
}
