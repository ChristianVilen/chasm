//! The compressed form of an ended run's output, `out.bin.zst`, which is
//! read by the offsets of the output itself.
//!
//! It is Zstandard's [seekable format][1]: the output in blocks, each a frame
//! of its own with a checksum, then a table of their lengths in a frame that
//! decoders skip. So the `zstd` tool reads it too, and a read decompresses
//! only the blocks it falls in. Blocks are [`BLOCK`] bytes long but for the
//! first, which is [`FIRST`]; a reader takes any lengths, as files whose first
//! block is as long as the others exist.
//!
//! A chat's reads come in runs: its tool outputs and images one after the
//! other. So the blocks last read in part are [kept](Kept) for a while,
//! decompressed and checked.
//!
//! An image or a long tool result is often in the output twice, one near the
//! other, which a window as large as the block finds.
//!
//! [1]: https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md

use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use chasm_core::os::FileExt;
use zstd::bulk::{Compressor, Decompressor};
use zstd::zstd_safe::CParameter;

/// Output in one block. Reading any of it decompresses all of it, which
/// takes milliseconds.
pub const BLOCK: usize = 1 << WINDOW_LOG;
const WINDOW_LOG: u32 = 23;
const LEVEL: i32 = 3;

/// Output in the first block. What an agent says of itself as it starts is
/// looked for in every run of a chat that opens, and comes well within this.
pub const FIRST: usize = 256 << 10;

/// Bytes of output [`Kept`] holds at most.
const KEPT: usize = 4 * BLOCK;
/// How long a block is kept after its last read.
const KEPT_FOR: Duration = Duration::from_secs(30);

/// The most a block of a readable file holds, whoever wrote it.
const MAX_BLOCK: u32 = 1 << 27;

/// Starts the frame with the table, and ends it.
const SKIPPABLE: u32 = 0x184D_2A5E;
const SEEKABLE: u32 = 0x8F92_EAB1;
/// The frame's header, and the table's footer: blocks, a flag byte, and
/// [`SEEKABLE`].
const HEADER: usize = 8;
const FOOTER: usize = 9;
/// A block in the table: its length in the file, and of its output.
const ENTRY: usize = 8;

/// Compresses the rest of `src` to `to` in blocks of `block` bytes, the first
/// at most [`FIRST`]; the length of what it read.
pub fn compress(mut src: impl Read, mut to: impl Write, block: usize) -> io::Result<u64> {
    let mut compressor = Compressor::new(LEVEL)?;
    compressor.set_parameter(CParameter::WindowLog(WINDOW_LOG))?;
    compressor.set_parameter(CParameter::ChecksumFlag(true))?;
    let mut table = Vec::new();
    let (mut raw, mut len) = (Vec::with_capacity(block), 0);
    let mut packed = Vec::with_capacity(zstd::zstd_safe::compress_bound(block));
    loop {
        raw.clear();
        let size = if len == 0 { block.min(FIRST) } else { block };
        (&mut src).take(size as u64).read_to_end(&mut raw)?;
        if raw.is_empty() {
            break;
        }
        packed.clear();
        compressor.compress_to_buffer(&raw, &mut packed)?;
        to.write_all(&packed)?;
        for n in [packed.len(), raw.len()] {
            table.extend((n as u32).to_le_bytes());
        }
        len += raw.len() as u64;
    }
    let blocks = (table.len() / ENTRY) as u32;
    let mut frame = Vec::with_capacity(HEADER + table.len() + FOOTER);
    frame.extend(SKIPPABLE.to_le_bytes());
    frame.extend(((table.len() + FOOTER) as u32).to_le_bytes());
    frame.extend(table);
    frame.extend(blocks.to_le_bytes());
    frame.push(0);
    frame.extend(SEEKABLE.to_le_bytes());
    to.write_all(&frame)?;
    Ok(len)
}

/// A compressed output, open for reading.
#[derive(Debug)]
pub struct Packed {
    file: File,
    blocks: Vec<Block>,
    len: u64,
    /// What its blocks are kept as, if they are.
    name: Option<Name>,
}

/// A compressed file as it was when opened.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Name {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

/// The blocks last read in part, the latest last.
static KEEPER: Mutex<Kept> = Mutex::new(Kept(Vec::new()));

struct Kept(Vec<KeptBlock>);

struct KeptBlock {
    file: Name,
    at: u64,
    raw: Arc<Vec<u8>>,
    used: Instant,
}

impl Kept {
    fn lock() -> MutexGuard<'static, Self> {
        KEEPER.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn get(&mut self, file: &Name, at: u64) -> Option<Arc<Vec<u8>>> {
        let i = (self.0.iter()).position(|b| b.at == at && b.file == *file)?;
        let mut block = self.0.remove(i);
        block.used = Instant::now();
        let raw = block.raw.clone();
        self.0.push(block);
        Some(raw)
    }

    fn put(&mut self, file: &Name, at: u64, raw: Vec<u8>) {
        if raw.len() > KEPT || self.get(file, at).is_some() {
            return;
        }
        self.0.push(KeptBlock {
            file: file.clone(),
            at,
            raw: Arc::new(raw),
            used: Instant::now(),
        });
        let mut bytes: usize = self.0.iter().map(|b| b.raw.len()).sum();
        while bytes > KEPT {
            bytes -= self.0.remove(0).raw.len();
        }
    }
}

/// Frees the blocks not read for a while.
pub fn forget_unused() {
    let now = Instant::now();
    Kept::lock()
        .0
        .retain(|b| now.duration_since(b.used) < KEPT_FOR);
}

#[derive(Debug)]
struct Block {
    /// Where it is in the file, and how long there.
    at: u64,
    packed: u32,
    /// Where its output starts, and how long that is.
    from: u64,
    len: u32,
}

impl Packed {
    /// Reads the table of `file`. A file that isn't whole is an
    /// `InvalidData` error.
    pub fn open(file: File) -> io::Result<Self> {
        let size = file.metadata()?.len();
        let ends = size
            .checked_sub((HEADER + FOOTER) as u64)
            .ok_or_else(|| damaged("too short"))?;
        let mut footer = [0; FOOTER];
        file.read_exact_at(&mut footer, size - FOOTER as u64)?;
        let count = word(&footer, 0);
        if word(&footer, 5) != SEEKABLE || footer[4] != 0 {
            return Err(damaged("no table at its end"));
        }
        let start = (count as u64)
            .checked_mul(ENTRY as u64)
            .and_then(|table| ends.checked_sub(table))
            .ok_or_else(|| damaged("a table longer than the file"))?;
        let mut frame = vec![0; (size - start) as usize - FOOTER];
        file.read_exact_at(&mut frame, start)?;
        if word(&frame, 0) != SKIPPABLE || word(&frame, 4) as usize != frame.len() - HEADER + FOOTER
        {
            return Err(damaged("a table that doesn't fit"));
        }
        let mut blocks = Vec::with_capacity(count as usize);
        let (mut at, mut from) = (0, 0);
        for entry in frame[HEADER..].as_chunks::<ENTRY>().0 {
            let (packed, len) = (word(entry, 0), word(entry, 4));
            if len == 0 || len > MAX_BLOCK {
                return Err(damaged("a block of a wrong length"));
            }
            blocks.push(Block {
                at,
                packed,
                from,
                len,
            });
            at += u64::from(packed);
            from += u64::from(len);
        }
        if at != start {
            return Err(damaged("blocks that don't fill it"));
        }
        Ok(Self {
            file,
            blocks,
            len: from,
            name: None,
        })
    }

    /// [`Packed::open`] of the file at `path`, whose blocks are kept.
    pub fn open_kept(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        let name = Name {
            path: path.to_owned(),
            size: meta.len(),
            modified: meta.modified()?,
        };
        Ok(Self {
            name: Some(name),
            ..Self::open(file)?
        })
    }

    /// The output's length.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn metadata(&self) -> io::Result<Metadata> {
        self.file.metadata()
    }

    /// Calls `each` with the output from offset `from` to `to`, or what
    /// there is of it, a part of a block at a time; the offset reached. Each
    /// block is checked whole before any of it is given.
    pub fn read(
        &self,
        from: u64,
        to: u64,
        mut each: impl FnMut(u64, &[u8]) -> io::Result<()>,
    ) -> io::Result<u64> {
        let mut offset = from;
        let end = to.min(self.len);
        let first = self
            .blocks
            .partition_point(|b| b.from + u64::from(b.len) <= from);
        let mut decompressor = None;
        let (mut packed, mut raw) = (Vec::new(), Vec::new());
        for block in &self.blocks[first..] {
            if offset >= end {
                break;
            }
            let start = (offset - block.from) as usize;
            let stop = (end - block.from).min(u64::from(block.len)) as usize;
            let kept = (self.name.as_ref()).and_then(|name| Kept::lock().get(name, block.at));
            if let Some(kept) = kept {
                each(offset, &kept[start..stop])?;
                offset = block.from + stop as u64;
                continue;
            }
            let decompressor = match &mut decompressor {
                Some(decompressor) => decompressor,
                none => none.insert(Decompressor::new()?),
            };
            self.unpack(block, decompressor, &mut packed, &mut raw)?;
            let read = each(offset, &raw[start..stop]);
            // One read whole isn't read again soon.
            if let Some(name) = &self.name
                && (read.is_err() || stop - start < raw.len())
            {
                Kept::lock().put(name, block.at, std::mem::take(&mut raw));
            }
            read?;
            offset = block.from + stop as u64;
        }
        Ok(offset)
    }

    /// Reads `block` into `raw`, through `packed`.
    fn unpack(
        &self,
        block: &Block,
        decompressor: &mut Decompressor,
        packed: &mut Vec<u8>,
        raw: &mut Vec<u8>,
    ) -> io::Result<()> {
        #[cfg(test)]
        tests::UNPACKED.with(|n| n.set(n.get() + u64::from(block.len)));
        packed.resize(block.packed as usize, 0);
        self.file.read_exact_at(packed, block.at)?;
        raw.clear();
        raw.reserve_exact(block.len as usize);
        decompressor
            .decompress_to_buffer(packed, raw)
            .map_err(|e| damaged(&format!("block at {}: {e}", block.at)))?;
        if raw.len() != block.len as usize {
            return Err(damaged(&format!("block at {}: wrong length", block.at)));
        }
        Ok(())
    }
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn damaged(why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the compressed output is damaged: {why}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Bytes of output this thread decompressed.
        pub static UNPACKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    /// Lines, some of them a repeat of one before and some random.
    fn output(len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut x = 1u32;
        while out.len() < len {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            out.extend(format!("{{\"n\":{x},\"same\":\"{}\"}}\n", "ab".repeat(9)).bytes());
        }
        out.truncate(len);
        out
    }

    fn file(bytes: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        file
    }

    fn packed(raw: &[u8], block: usize) -> Vec<u8> {
        let mut out = Vec::new();
        assert_eq!(compress(raw, &mut out, block).unwrap(), raw.len() as u64);
        out
    }

    fn read(packed: &Packed, from: u64, to: u64) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let end = packed.read(from, to, |at, bytes| {
            assert_eq!(at, from + out.len() as u64);
            out.extend_from_slice(bytes);
            Ok(())
        })?;
        assert_eq!(end, from.max(from + out.len() as u64));
        Ok(out)
    }

    #[test]
    fn every_range_reads_as_the_output_does() {
        for len in [0, 1, 99, 100, 101, 300, 350] {
            let raw = output(len);
            let packed = Packed::open(file(&packed(&raw, 100))).unwrap();
            assert_eq!(packed.len(), len as u64);
            for from in 0..=len {
                for to in from..=len + 1 {
                    let got = read(&packed, from as u64, to as u64).unwrap();
                    assert_eq!(got, &raw[from..to.min(len)], "{from}..{to} of {len}");
                }
            }
        }
    }

    #[test]
    fn the_standard_decoder_reads_it() {
        let raw = output(BLOCK + 1000);
        let packed = packed(&raw, BLOCK);
        assert!(zstd::decode_all(&packed[..]).unwrap() == raw);
    }

    /// Reading a chat's tool outputs one by one decompresses their block once,
    /// and what a run says as it starts takes only the short first block.
    #[test]
    fn small_reads_do_not_decompress_a_block_again() {
        let raw = output(FIRST + BLOCK + 1000);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.bin.zst");
        std::fs::write(&path, packed(&raw, BLOCK)).unwrap();
        let unpacked = |from: usize, to: usize| {
            let before = UNPACKED.get();
            let packed = Packed::open_kept(&path).unwrap();
            let got = read(&packed, from as u64, to as u64).unwrap();
            assert!(got == raw[from..to], "{from}..{to}");
            (UNPACKED.get() - before) as usize
        };
        assert_eq!(unpacked(0, 100_000), FIRST);
        assert_eq!(unpacked(FIRST, FIRST + 10), BLOCK);
        for from in (FIRST..FIRST + BLOCK).step_by(BLOCK / 50 + 1) {
            assert_eq!(unpacked(from, from + 5000), 0);
        }
        // Another file in its place is not the same.
        let other = output(FIRST + 5000);
        std::fs::write(&path, packed(&other, FIRST + 5000)).unwrap();
        let packed = Packed::open_kept(&path).unwrap();
        assert!(read(&packed, 0, u64::MAX).unwrap() == other);
    }

    /// Damage anywhere is an error, never other output.
    #[test]
    fn damage_is_an_error() {
        let raw = output(1000);
        let whole = packed(&raw, 300);
        let same = |bytes: &[u8]| match Packed::open(file(bytes)).and_then(|p| read(&p, 0, 2000)) {
            Ok(got) => got == raw,
            Err(_) => true,
        };
        for cut in 0..whole.len() {
            assert!(Packed::open(file(&whole[..cut])).is_err(), "cut at {cut}");
        }
        for at in 0..whole.len() {
            for bit in [1, 0x80] {
                let mut bad = whole.clone();
                bad[at] ^= bit;
                assert!(same(&bad), "byte {at}");
            }
        }
    }
}
