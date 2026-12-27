//! Streaming reads of a run's spool: its output by byte range, from
//! `out.bin` or its compressed form ([`crate::packed`]), and the framed
//! logs (`in.log`, `out.idx`, `life.log`) record by record, so recovery's
//! memory doesn't grow with a run's length.
//!
//! [`visit_log`] follows the rules of [`chasm_run::session_dir::scan_log`]
//! and [`recover_log`](chasm_run::session_dir::recover_log) exactly: a
//! final record cut short, or damaged with nothing but zeros after it, is a
//! torn tail; any other damage, or an intact record that doesn't decode, is
//! an `InvalidData` error.

use chasm_core::os::FileExt;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chasm_run::session_dir::{OUT, OUT_PACKED, SessionLock};
use chasm_shim_protocol::framing::{self, HEADER_LEN};
use chasm_shim_protocol::{Error, decode_msg};
use serde::de::DeserializeOwned;

use crate::packed::Packed;

const CHUNK: usize = 64 * 1024;

/// Where a framed log's intact records end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogEnd {
    /// Length of the intact records: where the next one starts.
    pub valid_len: u64,
    /// Length of the file when it was read. More than `valid_len` if the
    /// final record is torn or a batch stopped early.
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
    let zeros_from = |pos: u64| {
        let mut rest = &file;
        rest.seek(SeekFrom::Start(pos))?;
        zeros(&mut rest.take(file_len - pos))
    };
    let (pos, torn) = frames(
        &mut reader,
        from,
        file_len,
        zeros_from,
        usize::MAX,
        &mut visit,
    )?;
    if torn && lock.is_some() {
        file.set_len(pos)?;
        file.sync_all()?;
    }
    Ok(LogEnd {
        valid_len: pos,
        file_len,
    })
}

/// Decodes the frames `reader` yields from offset `from` of a log
/// `file_len` long, calling `visit` with each record. Returns where the
/// batch ends and whether a torn record was encountered. `zeros_from`
/// reads whether nothing but zeros follows an offset.
fn frames<T: DeserializeOwned>(
    reader: &mut impl Read,
    from: u64,
    file_len: u64,
    zeros_from: impl Fn(u64) -> io::Result<bool>,
    limit: usize,
    visit: &mut impl FnMut(T),
) -> io::Result<(u64, bool)> {
    let mut pos = from;
    for _ in 0..limit {
        match framing::read_frame(reader) {
            Ok(None) => break,
            Ok(Some(payload)) => {
                let record = decode_msg(&payload)
                    .map_err(|e| invalid(format!("record at offset {pos}: {e}")))?;
                visit(record);
                pos += (HEADER_LEN + payload.len()) as u64;
            }
            Err(Error::Truncated) => return Ok((pos, true)),
            // A complete frame failing its checksum is torn only if nothing
            // but zeros (unwritten blocks after a power loss) follows it.
            Err(Error::Checksum { .. }) => {
                if zeros(reader)? {
                    return Ok((pos, true));
                }
                return Err(damaged(pos, file_len));
            }
            Err(Error::BadLength(_)) => {
                if zeros_from(pos)? {
                    return Ok((pos, true));
                }
                return Err(damaged(pos, file_len));
            }
            Err(Error::Io(e)) => return Err(e),
            Err(e) => return Err(invalid(format!("record at offset {pos}: {e}"))),
        }
    }
    Ok((pos, false))
}

/// A framed log a writer appends to, followed with
/// [`Follower::visit_from`]: the file is kept open between reads, and the
/// buffer they read into.
#[derive(Default)]
pub struct Follower {
    file: Option<File>,
    buf: Vec<u8>,
}

impl Follower {
    /// [`visit_log_from`] without a lock, of the log at `path`. The log is
    /// opened by the first read that finds it, and `path` only called then.
    pub fn visit_from<T: DeserializeOwned>(
        &mut self,
        path: impl FnOnce() -> PathBuf,
        from: u64,
        visit: impl FnMut(T),
    ) -> io::Result<LogEnd> {
        self.visit_batch(path, from, usize::MAX, visit)
    }

    /// Visits at most `limit` complete records. Resume at `valid_len`,
    /// including when a partial frame needs to be retried.
    pub fn visit_batch<T: DeserializeOwned>(
        &mut self,
        path: impl FnOnce() -> PathBuf,
        from: u64,
        limit: usize,
        mut visit: impl FnMut(T),
    ) -> io::Result<LogEnd> {
        let file = match self.file.take() {
            Some(file) => file,
            None => match File::open(path()) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Ok(LogEnd {
                        valid_len: 0,
                        file_len: 0,
                    });
                }
                Err(e) => return Err(e),
            },
        };
        let file = self.file.insert(file);
        let file_len = file.metadata()?.len();
        if from > file_len {
            return Err(invalid(format!(
                "log is {file_len} bytes, read up to {from}"
            )));
        }
        let file = &*file;
        let zeros_from = |pos: u64| {
            zeros(&mut At {
                file,
                pos,
                end: file_len,
            })
        };
        // An appended tail is read into the kept buffer whole; a longer
        // one, such as a whole run's, through a buffer of its own.
        if file_len - from > CHUNK as u64 {
            let at = At {
                file,
                pos: from,
                end: file_len,
            };
            // Unconsumed bytes are read again on the next batch.
            let capacity = if limit == usize::MAX { CHUNK } else { 8192 };
            let mut reader = BufReader::with_capacity(capacity, at);
            let (valid_len, _) =
                frames(&mut reader, from, file_len, zeros_from, limit, &mut visit)?;
            return Ok(LogEnd {
                valid_len,
                file_len,
            });
        }
        let buf = &mut self.buf;
        buf.clear();
        buf.resize((file_len - from) as usize, 0);
        let mut at = At {
            file,
            pos: from,
            end: file_len,
        };
        // A writer rolling back a failed write shortens the log meanwhile:
        // what's left of it ends the read.
        let read = io::copy(&mut at, &mut &mut buf[..])? as usize;
        buf.truncate(read);
        let (valid_len, _) = frames(&mut &buf[..], from, file_len, zeros_from, limit, &mut visit)?;
        Ok(LogEnd {
            valid_len,
            file_len: from + read as u64,
        })
    }
}

/// The bytes of `file` from `pos` up to `end`, read at their offsets.
struct At<'f> {
    file: &'f File,
    pos: u64,
    end: u64,
}

impl Read for At<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = (self.end.saturating_sub(self.pos)).min(out.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        let read = self.file.read_at(&mut out[..n], self.pos)?;
        self.pos += read as u64;
        Ok(read)
    }
}

/// The output of a run, open for reading.
enum Out {
    Raw(File),
    Packed(Packed),
}

/// Opens the output of the run in `dir`: `out.bin`, or `out.bin.zst` once it
/// took its place. `out.bin` is deleted last, so it is looked for first.
fn open_out(dir: &Path) -> io::Result<Out> {
    match File::open(dir.join(OUT)) {
        Ok(file) => Ok(Out::Raw(file)),
        // On a Windows file system without POSIX deletion, a deleted file that
        // another reader has open can't be opened, and isn't gone yet.
        Err(e)
            if e.kind() == io::ErrorKind::NotFound
                || cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied =>
        {
            match File::open(dir.join(OUT_PACKED)) {
                Ok(file) => Packed::open(file).map(Out::Packed),
                Err(none) if none.kind() == io::ErrorKind::NotFound => Err(e),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

/// How much output a run has, and when it was last written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutStat {
    pub len: u64,
    pub modified: SystemTime,
}

/// [`OutStat`] of the run in `dir`, compressed or not.
pub fn out_stat(dir: &Path) -> io::Result<OutStat> {
    let (len, meta) = match open_out(dir)? {
        Out::Raw(file) => {
            let meta = file.metadata()?;
            (meta.len(), meta)
        }
        Out::Packed(packed) => (packed.len(), packed.metadata()?),
    };
    Ok(OutStat {
        len,
        modified: meta.modified()?,
    })
}

/// The file holding the output of the run in `dir`.
pub fn out_path(dir: &Path) -> PathBuf {
    let (raw, packed) = (dir.join(OUT), dir.join(OUT_PACKED));
    if !raw.exists() && packed.exists() {
        return packed;
    }
    raw
}

/// Calls `chunk` with the output of the run in `dir` from offset `from`, in
/// order, up to `to` or, without it, the end, whether it is compressed or
/// not. Returns the offset reached. A missing file reads as empty; output
/// that ends before `to` is an `UnexpectedEof` error.
pub fn read_out(
    dir: &Path,
    from: u64,
    to: Option<u64>,
    mut chunk: impl FnMut(u64, &[u8]) -> io::Result<()>,
) -> io::Result<u64> {
    if to.is_some_and(|to| to <= from) {
        return Ok(from);
    }
    let out = match open_out(dir) {
        Ok(out) => out,
        Err(e) if e.kind() == io::ErrorKind::NotFound && to.is_none() && from == 0 => {
            return Ok(0);
        }
        Err(e) => return Err(e),
    };
    let ends = |at: u64, end: u64| {
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("the output ends at {at}, before {end}"),
        )
    };
    let file = match out {
        Out::Raw(file) => file,
        Out::Packed(packed) => {
            let end = to.unwrap_or(packed.len());
            let reached = packed.read(from, end, |at, block| {
                for (i, part) in block.chunks(CHUNK).enumerate() {
                    chunk(at + (i * CHUNK) as u64, part)?;
                }
                Ok(())
            })?;
            return match reached < end {
                true => Err(ends(reached, end)),
                false => Ok(reached),
            };
        }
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
            return Err(ends(offset, end));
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

    /// The streaming reader, the follower and chasm-run's whole-file reader
    /// agree on the records, the lengths and the errors.
    fn same_as_scan_log(bytes: &[u8]) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(IN_LOG);
        fs::write(&path, bytes).unwrap();
        let expected = session_dir::scan_log::<InRecord>(&path);
        let mut got = Vec::new();
        let end = visit_log::<InRecord>(&path, None, |r| got.push(r));
        let mut followed = Vec::new();
        let follower_end = Follower::default().visit_from(|| path.clone(), 0, |r| followed.push(r));
        let mut batched = Vec::new();
        let mut follower = Follower::default();
        let mut pos = 0;
        let batch_end = loop {
            let before = batched.len();
            match follower.visit_batch(|| path.clone(), pos, 1, |r| batched.push(r)) {
                Ok(end) if end.valid_len > pos => {
                    assert_eq!(batched.len(), before + 1);
                    pos = end.valid_len;
                }
                result => break result,
            }
        };
        for (got, end) in [(got, end), (followed, follower_end), (batched, batch_end)] {
            match (&expected, end) {
                (Ok(scan), Ok(end)) => {
                    assert_eq!(got, scan.records);
                    assert_eq!(
                        (end.valid_len, end.file_len),
                        (scan.valid_len, scan.file_len)
                    );
                }
                (Err(a), Err(b)) => assert_eq!(a.kind(), b.kind(), "{a} / {b}"),
                (a, b) => panic!("scan_log {a:?}, visit {b:?}"),
            }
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
    fn a_follower_reads_on_as_the_log_is_created_and_grows() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(IN_LOG);
        let full = log();
        let first = encode_msg(&records()[0]).unwrap().len();
        let mut follower = Follower::default();
        let mut got = Vec::new();
        let end = follower
            .visit_from(|| path.clone(), 0, |r: InRecord| got.push(r))
            .unwrap();
        assert_eq!((end.valid_len, end.file_len), (0, 0), "not created yet");
        let mut writer = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        writer.write_all(&full[..first + 5]).unwrap();
        let end = follower
            .visit_from(|| path.clone(), 0, |r| got.push(r))
            .unwrap();
        assert_eq!(end.valid_len, first as u64, "the torn record waits");
        writer.write_all(&full[first + 5..]).unwrap();
        let end = follower
            .visit_from(|| unreachable!("kept open"), end.valid_len, |r| got.push(r))
            .unwrap();
        assert_eq!(got, records());
        assert_eq!(end.valid_len, full.len() as u64);
        assert!(
            follower
                .visit_from(|| unreachable!(), end.file_len + 1, |_: InRecord| {})
                .is_err()
        );
    }

    #[test]
    fn a_follower_reads_a_tail_longer_than_its_buffer() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(IN_LOG);
        let many: Vec<InRecord> = (0..2000)
            .map(|i| InRecord::Accepted {
                req_id: i,
                epoch: 1,
                out_offset: i as u64,
                obs_seq: i as u64,
                wall_ms: 0,
                payload: vec![b'x'; 100],
            })
            .collect();
        let bytes: Vec<u8> = many.iter().flat_map(|r| encode_msg(r).unwrap()).collect();
        assert!(bytes.len() > 2 * CHUNK);
        fs::write(&path, &bytes[..bytes.len() - 7]).unwrap();
        let mut follower = Follower::default();
        let mut got = Vec::new();
        let end = follower
            .visit_from(|| path.clone(), 0, |r: InRecord| got.push(r))
            .unwrap();
        assert_eq!(got, many[..many.len() - 1]);
        assert_eq!(end.file_len, bytes.len() as u64 - 7);
        fs::write(&path, &bytes).unwrap();
        follower
            .visit_from(|| unreachable!(), end.valid_len, |r| got.push(r))
            .unwrap();
        assert_eq!(got, many);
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
        assert_eq!(
            read_out(tmp.path(), 0, None, |_, _| unreachable!()).unwrap(),
            0
        );
        let bytes: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        fs::write(&path, &bytes).unwrap();
        let mut got = Vec::new();
        let end = read_out(tmp.path(), 10, Some(150_000), |offset, chunk| {
            assert_eq!(offset, 10 + got.len() as u64);
            got.extend_from_slice(chunk);
            Ok(())
        })
        .unwrap();
        assert_eq!(end, 150_000);
        assert_eq!(got, bytes[10..150_000]);
        let mut rest = 0;
        let end = read_out(tmp.path(), 150_000, None, |_, c| {
            rest += c.len();
            Ok(())
        })
        .unwrap();
        assert_eq!((end, rest), (200_000, 50_000));
        let err = read_out(tmp.path(), 0, Some(200_001), |_, _| Ok(())).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }
}
