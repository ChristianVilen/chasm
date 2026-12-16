//! How far a transcript was read, and whether what was read is still
//! there.
//!
//! A [`Cursor`] records the file's identity (device and inode), its size
//! and modification time when read, the offset after its last complete
//! line, hashes of the first and last bytes before that offset, and the
//! adapter's [`LineState`]. A file whose identity, size and time are the
//! same is unchanged. One that grew with the same identity and the same
//! hashed bytes was appended to, and only the new bytes are read. Anything
//! else (a new inode, a shorter file, different bytes) is a rewrite, and
//! the whole file is read again. For a harness that rewrites files in
//! place ([`Adapter::rewrites_in_place`]) every byte before the offset is
//! hashed, since an edit in the middle followed by growth keeps the first
//! and last bytes.
//!
//! A compressed file is read whole whenever it changes.

use chasm_core::os::MetadataExt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::adapters::{Adapter, LineState};
use crate::{Parsed, Source};

/// Bytes hashed at each end of what was read.
const WINDOW: u64 = 16 * 1024;

/// A file's identity and state, from one `stat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_ns: i64,
}

impl Stat {
    pub fn of(path: &Path) -> io::Result<Self> {
        let m = std::fs::metadata(path)?;
        Ok(Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.len(),
            mtime_ns: mtime_ns(&m),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_ns: i64,
    /// Bytes read, through the last complete line; a compressed file's
    /// size.
    pub offset: u64,
    /// SHA-256 of the first bytes before `offset`, up to [`WINDOW`].
    pub head: String,
    /// SHA-256 of the last bytes before `offset`, up to [`WINDOW`].
    pub tail: String,
    /// SHA-256 of every byte before `offset`, for a harness that rewrites
    /// files in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole: Option<String>,
    #[serde(default)]
    pub state: LineState,
}

/// What reading a file again has to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    Unchanged,
    /// Read on from the cursor's offset.
    Append,
    /// Read the whole file, replacing what it gave before.
    Replace,
}

fn hex(d: impl AsRef<[u8]>) -> String {
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_range(file: &mut File, start: u64, end: u64) -> io::Result<String> {
    file.seek(SeekFrom::Start(start))?;
    let mut h = Sha256::new();
    let mut take = (&mut *file).take(end - start);
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = take.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(h.finalize()))
}

fn head_range(offset: u64) -> (u64, u64) {
    (0, offset.min(WINDOW))
}

fn tail_range(offset: u64) -> (u64, u64) {
    (offset.saturating_sub(WINDOW), offset)
}

/// What reading `source`, now `stat`, has to do, given the cursor it was
/// last read to.
pub fn plan(
    source: &Source,
    adapter: &dyn Adapter,
    stat: &Stat,
    prev: Option<&Cursor>,
) -> io::Result<Plan> {
    let lines = Lines {
        path: &source.path,
        compressed: source.compressed,
        rewrites_in_place: adapter.rewrites_in_place(),
    };
    plan_lines(&lines, stat, prev)
}

/// A file of lines, as [`plan_lines`] and [`read_lines`] read it.
pub struct Lines<'a> {
    pub path: &'a Path,
    /// zstd-compressed: it is read whole whenever it changes.
    pub compressed: bool,
    /// Its writer may change earlier bytes in place
    /// ([`Adapter::rewrites_in_place`]).
    pub rewrites_in_place: bool,
}

/// [`plan`] for any file of lines.
pub fn plan_lines(lines: &Lines<'_>, stat: &Stat, prev: Option<&Cursor>) -> io::Result<Plan> {
    let Some(prev) = prev else {
        return Ok(Plan::Replace);
    };
    if (prev.dev, prev.ino) != (stat.dev, stat.ino) {
        return Ok(Plan::Replace);
    }
    if (prev.size, prev.mtime_ns) == (stat.size, stat.mtime_ns) {
        return Ok(Plan::Unchanged);
    }
    if lines.compressed || stat.size < prev.offset {
        return Ok(Plan::Replace);
    }
    let mut file = File::open(lines.path)?;
    if !same_file(&file, stat)? {
        return Ok(Plan::Replace);
    }
    let (s, e) = head_range(prev.offset);
    if hash_range(&mut file, s, e)? != prev.head {
        return Ok(Plan::Replace);
    }
    let (s, e) = tail_range(prev.offset);
    if hash_range(&mut file, s, e)? != prev.tail {
        return Ok(Plan::Replace);
    }
    if lines.rewrites_in_place
        && prev.whole.as_deref() != Some(&hash_range(&mut file, 0, prev.offset)?)
    {
        return Ok(Plan::Replace);
    }
    Ok(Plan::Append)
}

/// Reads `source` as `plan` says, up to the size `stat` gave: from the
/// cursor's offset for an append, else from the start. Returns what the
/// read lines told and the cursor after them. An unterminated last line
/// is read only if it is whole JSON; otherwise it is left for the next
/// read, when its writer has finished it. A file that is no longer the
/// one `stat` describes, or one rewritten in place while it was read, is
/// an error: its cursor would vouch for bytes that weren't read, so it is
/// read again next time.
pub fn read(
    source: &Source,
    adapter: &dyn Adapter,
    stat: &Stat,
    plan: Plan,
    prev: Option<&Cursor>,
) -> io::Result<(Parsed, Cursor)> {
    let lines = Lines {
        path: &source.path,
        compressed: source.compressed,
        rewrites_in_place: adapter.rewrites_in_place(),
    };
    let mut parsed = Parsed::default();
    let cursor = read_lines(&lines, stat, plan, prev, &mut |line, state| {
        adapter.line(source, line, state, &mut parsed)
    })?;
    Ok((parsed, cursor))
}

/// [`read`] for any file of lines: hands each line read, without its
/// newline, to `line` with the state carried from the line before.
pub fn read_lines(
    lines: &Lines<'_>,
    stat: &Stat,
    plan: Plan,
    prev: Option<&Cursor>,
    line: &mut dyn FnMut(&[u8], &mut LineState),
) -> io::Result<Cursor> {
    let mut file = File::open(lines.path)?;
    if !same_file(&file, stat)? {
        return Err(changed());
    }
    let append = plan == Plan::Append && prev.is_some();
    let mut state = match (append, prev) {
        (true, Some(p)) => p.state.clone(),
        _ => LineState::default(),
    };
    let rewrites_in_place = lines.rewrites_in_place;
    if lines.compressed {
        let mut lines = BufReader::new(zstd::Decoder::new(&mut file)?);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            if lines.read_until(b'\n', &mut buf)? == 0 {
                break;
            }
            line(trim_newline(&buf), &mut state);
        }
        return Ok(Cursor {
            dev: stat.dev,
            ino: stat.ino,
            size: stat.size,
            mtime_ns: stat.mtime_ns,
            offset: stat.size,
            head: String::new(),
            tail: String::new(),
            whole: None,
            state,
        });
    }
    let start = match (append, prev) {
        (true, Some(p)) => p.offset,
        _ => 0,
    };
    let end = stat.size.max(start);
    file.seek(SeekFrom::Start(start))?;
    let mut lines = BufReader::with_capacity(256 * 1024, (&mut file).take(end - start));
    let mut offset = start;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = lines.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        let whole =
            buf.ends_with(b"\n") || serde_json::from_slice::<serde::de::IgnoredAny>(&buf).is_ok();
        if !whole {
            break;
        }
        line(trim_newline(&buf), &mut state);
        offset += n as u64;
    }
    drop(lines);
    let (s, e) = head_range(offset);
    let head = match (append, prev) {
        (true, Some(p)) if p.offset >= WINDOW => p.head.clone(),
        _ => hash_range(&mut file, s, e)?,
    };
    let (s, e) = tail_range(offset);
    let tail = hash_range(&mut file, s, e)?;
    let whole = match rewrites_in_place {
        true => {
            let whole = hash_range(&mut file, 0, offset)?;
            let now = file.metadata()?;
            if (now.len(), mtime_ns(&now)) != (stat.size, stat.mtime_ns) {
                return Err(changed());
            }
            Some(whole)
        }
        false => None,
    };
    Ok(Cursor {
        dev: stat.dev,
        ino: stat.ino,
        size: stat.size,
        mtime_ns: stat.mtime_ns,
        offset,
        head,
        tail,
        whole,
        state,
    })
}

fn mtime_ns(m: &std::fs::Metadata) -> i64 {
    #[cfg(unix)]
    {
        m.mtime() * 1_000_000_000 + m.mtime_nsec()
    }
    #[cfg(windows)]
    {
        m.mtime()
            .saturating_mul(1_000_000_000)
            .saturating_add(m.mtime_nsec())
    }
}

/// Whether the open `file` is the one `stat` describes.
fn same_file(file: &File, stat: &Stat) -> io::Result<bool> {
    let m = file.metadata()?;
    Ok((m.dev(), m.ino()) == (stat.dev, stat.ino))
}

fn changed() -> io::Error {
    io::Error::other("the file changed while it was read")
}

fn trim_newline(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

#[cfg(test)]
mod tests;
