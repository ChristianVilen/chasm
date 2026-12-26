//! Reads one file from a server's projects' folders, over a `chasm bridge --read` of its own, so that a
//! chat's connection doesn't wait for it.

use std::io::Write;
use std::sync::atomic::AtomicBool;

use crate::bridge::{
    BridgeMode, BulkAck, BulkFound, BulkFrame, BulkRead, file_stall, write_bulk_frame,
};
use crate::send_file::{read_answer, refusal};
use crate::ssh::{BridgeEnds, SshConfig, SshError, open_file_bridge};

/// A file on the server, as it was when it was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    /// Its whole size, which is more than was read of one cut short.
    pub size: u64,
    /// When it was last written, in milliseconds since 1970.
    pub modified_ms: i64,
}

/// Reads the server's file at `path` into `into`. Of one larger than `max`
/// bytes it reads the first `max` if `cut`, else fails. Blocks until it is
/// whole, or until soon after `stop` is set.
pub fn read_file(
    config: &SshConfig,
    path: &str,
    max: u64,
    cut: bool,
    into: &mut impl Write,
    stop: &AtomicBool,
) -> Result<Facts, SshError> {
    let wanted = BulkRead::File {
        path: path.to_owned(),
        max,
        cut,
    };
    let found = read(config, wanted, max, into, stop)?;
    Ok(Facts {
        size: found.size,
        modified_ms: found.modified_ms,
    })
}

fn read(
    config: &SshConfig,
    wanted: BulkRead,
    max: u64,
    into: &mut impl Write,
    stop: &AtomicBool,
) -> Result<BulkFound, SshError> {
    let stall = file_stall(&config.timing);
    // The process ends as `child` is dropped, which waits for it: after its
    // ends, whose closing it ends by.
    let BridgeEnds {
        child: _child,
        mut stdin,
        stdout,
    } = open_file_bridge(config, BridgeMode::Read, stop)?;
    write_bulk_frame(&mut stdin, &BulkFrame::Read(wanted))?;
    let found = match read_answer(&stdout, stall, stop)? {
        BulkFrame::Found(found) if found.bytes <= max => found,
        other => return Err(refusal(other)),
    };
    let mut received = 0;
    while received < found.bytes {
        match read_answer(&stdout, stall, stop)? {
            BulkFrame::Chunk { offset, data }
                if offset == received && data.len() as u64 <= found.bytes - received =>
            {
                into.write_all(&data)?;
                received += data.len() as u64;
                // The server doesn't wait for the last ones.
                let ack = BulkAck {
                    received_bytes: received,
                };
                let _ = write_bulk_frame(&mut stdin, &BulkFrame::Ack(ack));
            }
            other => return Err(refusal(other)),
        }
    }
    Ok(found)
}
