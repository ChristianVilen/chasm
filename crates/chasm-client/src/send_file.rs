//! Sends one file of any size from this machine's disk to a server's, over
//! a `chasm bridge --file` of its own, for agents there to read by its path.
//!
//! No more of it is in memory than a chunk, nor on its way than
//! [`FILE_WINDOW`]. The server deletes what it has of one that breaks off.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use chasm_core::text::hex_lower;
use sha2::{Digest, Sha256};

use crate::bridge::{
    BridgeMode, BulkFile, BulkFinish, BulkFrame, FILE_CHUNK, FILE_WINDOW, StoppableStdin,
    file_stall, write_bulk_frame,
};
use crate::ssh::{BridgeEnds, SshConfig, SshError, open_file_bridge};

/// How often a full window is looked at again.
const WINDOW_POLL: Duration = Duration::from_millis(5);

/// How far a file is on its way, and the way to stop it from another thread.
#[derive(Debug, Default)]
pub struct Transfer {
    arrived: AtomicU64,
    canceled: AtomicBool,
}

impl Transfer {
    /// How many of its bytes the server has.
    pub fn arrived(&self) -> u64 {
        self.arrived.load(Ordering::Acquire)
    }

    /// Makes [`send_file`] end soon, as [`io::ErrorKind::Interrupted`],
    /// leaving nothing on the server.
    pub fn cancel(&self) {
        self.canceled.store(true, Ordering::Release);
    }

    pub fn is_canceled(&self) -> bool {
        self.canceled.load(Ordering::Acquire)
    }
}

/// Copies the file at `path` to the server as `name`. Returns its path
/// there once it is whole. Blocks until then.
pub fn send_file(
    config: &SshConfig,
    path: &Path,
    name: &str,
    transfer: &Transfer,
) -> Result<String, SshError> {
    let unreadable = |e: io::Error| io::Error::other(format!("it can't be read ({e})"));
    let mut file = File::open(path).map_err(unreadable)?;
    let before = file.metadata().map_err(unreadable)?;
    if !before.is_file() {
        return Err(io::Error::other("it isn't a file").into());
    }
    let bytes = before.len();
    let stall = file_stall(&config.timing);
    let BridgeEnds {
        mut stdin,
        stdout,
        mut child,
    } = open_file_bridge(config, BridgeMode::File, &transfer.canceled)?;
    let named = BulkFrame::File(BulkFile {
        name: name.to_owned(),
        bytes,
    });
    write_bulk_frame(&mut stdin, &named)?;
    match read_answer(&stdout, stall, &transfer.canceled)? {
        BulkFrame::Ack(_) => {}
        other => return Err(refusal(other)),
    }

    let over = AtomicBool::new(false);
    let stdin = StoppableStdin::new(stdin, &over)?;
    thread::scope(|scope| {
        let sending = scope.spawn(|| {
            // Ends the server's input when this ends, whatever the reason.
            let mut stdin = stdin;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; FILE_CHUNK];
            let mut offset = 0u64;
            while offset < bytes {
                while offset.saturating_sub(transfer.arrived()) >= FILE_WINDOW {
                    if over.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    thread::sleep(WINDOW_POLL);
                }
                if over.load(Ordering::Acquire) {
                    return Ok(());
                }
                let want = usize::try_from(bytes - offset).map_or(buf.len(), |n| n.min(buf.len()));
                let n = file.read(&mut buf[..want]).map_err(unreadable)?;
                if n == 0 {
                    return Err(changed());
                }
                hasher.update(&buf[..n]);
                let chunk = BulkFrame::Chunk {
                    offset,
                    data: buf[..n].to_vec(),
                };
                if write_bulk_frame(&mut stdin, &chunk).is_err() {
                    // Why is for the server to say, or its silence.
                    return Ok(());
                }
                offset += n as u64;
            }
            let after = file.metadata().map_err(unreadable)?;
            if after.len() != bytes || after.modified().ok() != before.modified().ok() {
                return Err(changed());
            }
            let _ = write_bulk_frame(
                &mut stdin,
                &BulkFrame::Finish(BulkFinish {
                    total_bytes: bytes,
                    sha256: hex_lower(&hasher.finalize()),
                }),
            );
            Ok(())
        });
        let answer = loop {
            match read_answer(&stdout, stall, &transfer.canceled) {
                Ok(BulkFrame::Ack(ack)) => {
                    transfer
                        .arrived
                        .store(ack.received_bytes.min(bytes), Ordering::Release);
                }
                Ok(BulkFrame::Stored(stored)) => break Ok(stored.path),
                Ok(other) => break Err(refusal(other)),
                Err(e) => break Err(e),
            }
        };
        // Also ends a write that a server that stopped reading holds.
        over.store(true, Ordering::Release);
        child.terminate();
        let sent = (sending.join()).unwrap_or_else(|_| Err(io::Error::other("sending it failed")));
        match (answer, sent) {
            // The server only saw its input end.
            (Err(_), Err(e)) if !transfer.is_canceled() => Err(e.into()),
            (Ok(path), _) if !path.starts_with('/') || path.contains(['\n', '\r']) => Err(
                io::Error::new(io::ErrorKind::InvalidData, "the server gave no path for it").into(),
            ),
            (answer, _) => answer,
        }
    })
}

fn changed() -> io::Error {
    io::Error::other("it changed while it was being sent")
}

/// What an answer other than the one expected says went wrong.
pub(crate) fn refusal(answer: BulkFrame) -> SshError {
    match answer {
        BulkFrame::Error(e) => io::Error::other(e.message),
        _ => io::Error::new(io::ErrorKind::InvalidData, "an unexpected answer"),
    }
    .into()
}

#[cfg(unix)]
pub(crate) fn read_answer(
    stdout: &std::process::ChildStdout,
    stall: Duration,
    canceled: &AtomicBool,
) -> Result<BulkFrame, SshError> {
    use std::os::unix::io::AsRawFd;
    let frame = crate::bridge::polled::read_bulk_frame(stdout.as_raw_fd(), stall, canceled)?;
    frame.ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof).into())
}

#[cfg(not(unix))]
pub(crate) fn read_answer(
    stdout: &std::process::ChildStdout,
    _stall: Duration,
    canceled: &AtomicBool,
) -> Result<BulkFrame, SshError> {
    if canceled.load(Ordering::Acquire) {
        return Err(io::Error::from(io::ErrorKind::Interrupted).into());
    }
    let frame = crate::bridge::read_bulk_frame(&mut crate::bridge::readable(stdout)?)?;
    frame.ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof).into())
}
