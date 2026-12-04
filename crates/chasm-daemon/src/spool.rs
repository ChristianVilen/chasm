//! Streaming reads of a run's spool: `out.bin` by byte range and the framed
//! logs (`in.log`, `out.idx`, `life.log`) record by record, so recovery's
//! memory doesn't grow with a run's length.
//!
//! [`visit_log`] follows the rules of [`chasm_run::session_dir::scan_log`]
//! and [`recover_log`](chasm_run::session_dir::recover_log) exactly: a
//! final record cut short, or damaged with nothing but zeros after it, is a
//! torn tail; any other damage, or an intact record that doesn't decode, is
//! an `InvalidData` error.

use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;
use std::path::Path;

use chasm_run::session_dir::SessionLock;
use chasm_shim_protocol::framing::{self, HEADER_LEN};
use chasm_shim_protocol::{Error, decode_msg};
use serde::de::DeserializeOwned;

const CHUNK: usize = 64 * 1024;

/// Where a framed log's intact records end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogEnd {
    /// Length of the intact records: where the next one starts.
    pub valid_len: u64,
    /// Length of the file when it was read. More than `valid_len` if the
    /// final record is torn.
    pub file_len: u64,
}

/// Calls `visit` with each intact record of the framed log at `path`, in
/// order. A missing file has none. Only the file's length when it was opened
/// is read, so a record a writer appends meanwhile is left for the next
/// read.
///
/// With `lock`, the run's lock, a torn final record is truncated and the
/// file synced, as [`chasm_run::session_dir::recover_log`] does; without it
/// the file is never modified.
pub fn visit_log<T: DeserializeOwned>(
    path: &Path,
    lock: Option<&SessionLock>,
    visit: impl FnMut(T),
) -> io::Result<LogEnd> {
    visit_log_from(path, lock, 0, visit)
}

/// [`visit_log`] starting at `from`, the `valid_len` of an earlier read, so
/// a log being appended to can be followed without reading it again from
/// the start.
pub fn visit_log_from<T: DeserializeOwned>(
    path: &Path,
    lock: Option<&SessionLock>,
    from: u64,
    mut visit: impl FnMut(T),
) -> io::Result<LogEnd> {
    let file = match OpenOptions::new()
        .read(true)
        .write(lock.is_some())
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(LogEnd {
                valid_len: 0,
                file_len: 0,
            });
        }
        Err(e) => return Err(e),
    };
    let file_len = file.metadata()?.len();
    if from > file_len {
        return Err(invalid(format!(
            "log is {file_len} bytes, read up to {from}"
        )));
    }
    let mut start = &file;
    start.seek(SeekFrom::Start(from))?;
    let mut reader = BufReader::with_capacity(CHUNK, start.take(file_len - from));
    let mut pos = from;
    let torn = loop {
        match framing::read_frame(&mut reader) {
            Ok(None) => break false,
            Ok(Some(payload)) => {
                let record = decode_msg(&payload)
                    .map_err(|e| invalid(format!("record at offset {pos}: {e}")))?;
                visit(record);
                pos += (HEADER_LEN + payload.len()) as u64;
            }
            Err(Error::Truncated) => break true,
            // A complete frame failing its checksum is torn only if nothing
            // but zeros (unwritten blocks after a power loss) follows it.
            Err(Error::Checksum { .. }) => {
                if zeros(&mut reader)? {
                    break true;
                }
                return Err(damaged(pos, file_len));
            }
            Err(Error::BadLength(_)) => {
                let mut rest = &file;
                rest.seek(SeekFrom::Start(pos))?;
                if zeros(&mut rest.take(file_len - pos))? {
                    break true;
                }
                return Err(damaged(pos, file_len));
            }
            Err(Error::Io(e)) => return Err(e),
            Err(e) => return Err(invalid(format!("record at offset {pos}: {e}"))),
        }
    };
    if torn && lock.is_some() {
        file.set_len(pos)?;
        file.sync_all()?;
    }
    Ok(LogEnd {
        valid_len: pos,
        file_len,
    })
}

/// Calls `chunk` with the bytes of `out.bin` at `path` from offset `from`,
/// in order, up to `to` or, without it, the end of the file. Returns the
/// offset reached. A missing file reads as empty; a file that ends before
/// `to` is an `UnexpectedEof` error.
pub fn read_out(
    path: &Path,
    from: u64,
    to: Option<u64>,
    mut chunk: impl FnMut(u64, &[u8]) -> io::Result<()>,
) -> io::Result<u64> {
    if to.is_some_and(|to| to <= from) {
        return Ok(from);
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound && to.is_none() && from == 0 => {
            return Ok(0);
        }
        Err(e) => return Err(e),
    };
    let end = match to {
        Some(to) => to,
        None => file.metadata()?.len(),
    };
    let mut buf = vec![0; CHUNK];
    let mut offset = from;
    while offset < end {
        let len = (end - offset).min(CHUNK as u64) as usize;
        let n = match file.read_at(&mut buf[..len], offset) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            n => n?,
        };
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("out.bin ends at {offset}, before {end}"),
            ));
        }
        chunk(offset, &buf[..n])?;
        offset += n as u64;
    }
    Ok(offset)
}

fn zeros(reader: &mut impl Read) -> io::Result<bool> {
    let mut buf = vec![0; CHUNK];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(true);
        }
        if buf[..n].iter().any(|&b| b != 0) {
            return Ok(false);
        }
    }
}

fn damaged(pos: u64, file_len: u64) -> io::Error {
    invalid(format!(
        "damaged record at offset {pos} with {} bytes after it",
        file_len - pos
    ))
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use chasm_run::session_dir::{self, IN_LOG, InRecord};
    use chasm_shim_protocol::encode_msg;

    use super::*;

    fn records() -> Vec<InRecord> {
        (0..3)
            .map(|i| InRecord::Accepted {
                req_id: i,
                epoch: 1,
                out_offset: i as u64,
                obs_seq: i as u64,
                wall_ms: 0,
                payload: vec![b'x'; 10 + i as usize],
            })
            .collect()
    }

    fn log() -> Vec<u8> {
        records()
            .iter()
            .flat_map(|r| encode_msg(r).unwrap())
            .collect()
    }

    /// The streaming reader and chasm-run's whole-file reader agree on the
    /// records, the lengths and the errors.
    fn same_as_scan_log(bytes: &[u8]) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(IN_LOG);
        fs::write(&path, bytes).unwrap();
        let expected = session_dir::scan_log::<InRecord>(&path);
        let mut got = Vec::new();
        let end = visit_log::<InRecord>(&path, None, |r| got.push(r));
        match (expected, end) {
            (Ok(scan), Ok(end)) => {
                assert_eq!(got, scan.records);
                assert_eq!(
                    (end.valid_len, end.file_len),
                    (scan.valid_len, scan.file_len)
                );
            }
            (Err(a), Err(b)) => assert_eq!(a.kind(), b.kind(), "{a} / {b}"),
            (a, b) => panic!("scan_log {a:?}, visit_log {b:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), bytes, "a scan never truncates");
    }

    #[test]
    fn agrees_with_scan_log_on_every_cut_and_damage() {
        let full = log();
        for cut in 0..=full.len() {
            same_as_scan_log(&full[..cut]);
        }
        for i in 0..full.len() {
            let mut damaged = full.clone();
            damaged[i] ^= 0x40;
            same_as_scan_log(&damaged);
        }
        let mut zero_filled = full.clone();
        zero_filled.extend([0; 300]);
        same_as_scan_log(&zero_filled);
        let first = encode_msg(&records()[0]).unwrap().len();
        let mut zero_payload = full[..first + HEADER_LEN].to_vec();
        zero_payload.extend([0; 200]);
        same_as_scan_log(&zero_payload);
    }

    #[test]
    fn with_the_lock_a_torn_tail_is_truncated() {
        let tmp = tempfile::tempdir().unwrap();
        let lock = SessionLock::try_acquire(tmp.path()).unwrap().unwrap();
        let path = tmp.path().join(IN_LOG);
        let full = log();
        fs::write(&path, &full[..full.len() - 3]).unwrap();
        let mut n = 0;
        let end = visit_log::<InRecord>(&path, Some(&lock), |_| n += 1).unwrap();
        assert_eq!(n, 2);
        assert!(end.valid_len < end.file_len);
        assert_eq!(fs::metadata(&path).unwrap().len(), end.valid_len);
    }

    #[test]
    fn a_log_is_followed_from_where_a_read_ended() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(IN_LOG);
        let full = log();
        let first = encode_msg(&records()[0]).unwrap().len();
        fs::write(&path, &full[..first + 5]).unwrap();
        let mut got = Vec::new();
        let end = visit_log::<InRecord>(&path, None, |r| got.push(r)).unwrap();
        assert_eq!(end.valid_len, first as u64);
        fs::write(&path, &full).unwrap();
        let end = visit_log_from::<InRecord>(&path, None, end.valid_len, |r| got.push(r)).unwrap();
        assert_eq!(got, records());
        assert_eq!(end.valid_len, full.len() as u64);
        assert!(visit_log_from::<InRecord>(&path, None, end.file_len + 1, |_| {}).is_err());
    }

    #[test]
    fn missing_log_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let end = visit_log::<InRecord>(&tmp.path().join(IN_LOG), None, |_| panic!()).unwrap();
        assert_eq!(end.file_len, 0);
    }

    #[test]
    fn out_is_read_by_range() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("out.bin");
        assert_eq!(read_out(&path, 0, None, |_, _| unreachable!()).unwrap(), 0);
        let bytes: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        fs::write(&path, &bytes).unwrap();
        let mut got = Vec::new();
        let end = read_out(&path, 10, Some(150_000), |offset, chunk| {
            assert_eq!(offset, 10 + got.len() as u64);
            got.extend_from_slice(chunk);
            Ok(())
        })
        .unwrap();
        assert_eq!(end, 150_000);
        assert_eq!(got, bytes[10..150_000]);
        let mut rest = 0;
        let end = read_out(&path, 150_000, None, |_, c| {
            rest += c.len();
            Ok(())
        })
        .unwrap();
        assert_eq!((end, rest), (200_000, 50_000));
        let err = read_out(&path, 0, Some(200_001), |_, _| Ok(())).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }
}
