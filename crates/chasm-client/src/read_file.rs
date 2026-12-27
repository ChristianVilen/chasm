//! Reads one file, or the list of a folder's files, from a server's
//! projects' folders, over a `chasm bridge --read` of its own, so that a
//! chat's connection doesn't wait for it.

use std::io::{self, Read, Write};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chasm_core::files::Changed;
use chasm_core::text::hex_lower;
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::bridge::{
    BridgeMode, BulkAck, BulkFound, BulkFrame, BulkRead, file_stall, write_bulk_frame,
};
use crate::send_file::{read_answer, refusal};
use crate::ssh::{BridgeEnds, SshConfig, SshError, open_file_bridge};

/// The most bytes a list has, on its way and as JSON.
const MAX_LIST_BYTES: u64 = 256 << 20;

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

/// Reads the file at `path` as `rev` of the server's repository at `root` has
/// it into `into`, unless it is larger than `max` bytes. Blocks as
/// [`read_file`] does.
pub fn read_revision(
    config: &SshConfig,
    (root, rev, path): (&str, &str, &str),
    max: u64,
    into: &mut impl Write,
    stop: &AtomicBool,
) -> Result<Facts, SshError> {
    let wanted = BulkRead::Revision {
        root: root.to_owned(),
        rev: rev.to_owned(),
        path: path.to_owned(),
        max,
    };
    let found = read(config, wanted, max, into, stop)?;
    Ok(Facts {
        size: found.size,
        modified_ms: found.modified_ms,
    })
}

/// The files under a folder, as [`chasm_core::files`] lists them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub files: Vec<String>,
    pub changed: Vec<Changed>,
    /// Tells two lists apart.
    pub digest: String,
}

#[derive(Serialize, Deserialize)]
struct Wire {
    files: Vec<String>,
    changed: Vec<WireChanged>,
}

#[derive(Serialize, Deserialize)]
struct WireChanged {
    path: String,
    added: bool,
    /// In milliseconds since 1970.
    modified_ms: Option<u64>,
}

/// Packs a list for its way. Gives its digest too.
pub fn pack_list(files: Vec<String>, changed: Vec<Changed>) -> io::Result<(String, Vec<u8>)> {
    let since = |at: SystemTime| Some(at.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64);
    let wire = Wire {
        files,
        changed: (changed.into_iter())
            .map(|c| WireChanged {
                path: c.path,
                added: c.added,
                modified_ms: c.modified.and_then(since),
            })
            .collect(),
    };
    let json = serde_json::to_vec(&wire)?;
    let mut packed = ZlibEncoder::new(Vec::new(), Compression::fast());
    packed.write_all(&json)?;
    Ok((hex_lower(&Sha256::digest(&json)), packed.finish()?))
}

fn unpack_list(packed: &[u8], digest: String) -> io::Result<Listing> {
    let mut json = Vec::new();
    ZlibDecoder::new(packed)
        .take(MAX_LIST_BYTES)
        .read_to_end(&mut json)?;
    let wire: Wire = serde_json::from_slice(&json)?;
    let at = |ms| UNIX_EPOCH.checked_add(Duration::from_millis(ms));
    Ok(Listing {
        files: wire.files,
        changed: (wire.changed.into_iter())
            .map(|c| Changed {
                path: c.path,
                added: c.added,
                modified: c.modified_ms.and_then(at),
            })
            .collect(),
        digest,
    })
}

/// Lists the files under the server's folder `root`; `None` if they are as
/// in the list whose digest is `seen`. Blocks as [`read_file`] does.
pub fn list_files(
    config: &SshConfig,
    root: &str,
    seen: Option<&str>,
    stop: &AtomicBool,
) -> Result<Option<Listing>, SshError> {
    let wanted = BulkRead::List {
        root: root.to_owned(),
        seen: seen.map(str::to_owned),
    };
    let mut packed = Vec::new();
    let found = read(config, wanted, MAX_LIST_BYTES, &mut packed, stop)?;
    let digest = found.digest.unwrap_or_default();
    if packed.is_empty() && Some(digest.as_str()) == seen {
        return Ok(None);
    }
    Ok(Some(unpack_list(&packed, digest)?))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_unpacks_as_it_was_packed() {
        let files = vec!["src/".to_owned(), "src/ä b.rs".to_owned()];
        let changed = vec![
            Changed {
                path: "src/ä b.rs".into(),
                added: true,
                modified: Some(UNIX_EPOCH + Duration::from_millis(1_234)),
            },
            Changed {
                path: "a".into(),
                added: false,
                modified: None,
            },
        ];
        let (digest, packed) = pack_list(files.clone(), changed.clone()).unwrap();
        let listing = unpack_list(&packed, digest.clone()).unwrap();
        assert_eq!((listing.files, listing.changed), (files, changed));
        assert_ne!(digest, pack_list(Vec::new(), Vec::new()).unwrap().0);
    }
}
