//! The compressed form of an ended run's output, `out.bin.zst`, which is
//! read by the offsets of the output itself.
//!
//! It is Zstandard's [seekable format][1]: the output in blocks of
//! [`BLOCK`] bytes, each a frame of its own with a checksum, then a table of
//! their lengths in a frame that decoders skip. So the `zstd` tool reads it
//! too, and a read decompresses only the blocks it falls in.
//!
//! An image or a long tool result is often in the output twice, one near the
//! other, which a window as large as the block finds.
//!
//! [1]: https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md

use std::fs::{File, Metadata};
use std::io::{self, Read, Write};

use chasm_core::os::FileExt;
use zstd::bulk::{Compressor, Decompressor};
use zstd::zstd_safe::CParameter;

/// Output in one block. Reading any of it decompresses all of it, which
/// takes milliseconds.
pub const BLOCK: usize = 1 << WINDOW_LOG;
const WINDOW_LOG: u32 = 23;
const LEVEL: i32 = 3;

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

/// Compresses the rest of `src` to `to` in blocks of `block` bytes; the
/// length of what it read.
pub fn compress(mut src: impl Read, mut to: impl Write, block: usize) -> io::Result<u64> {
    let mut compressor = Compressor::new(LEVEL)?;
    compressor.set_parameter(CParameter::WindowLog(WINDOW_LOG))?;
    compressor.set_parameter(CParameter::ChecksumFlag(true))?;
    let mut table = Vec::new();
    let (mut raw, mut len) = (Vec::with_capacity(block), 0);
    let mut packed = Vec::with_capacity(zstd::zstd_safe::compress_bound(block));
    loop {
        raw.clear();
        (&mut src).take(block as u64).read_to_end(&mut raw)?;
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
    /// there is of it, a part of a block at a time; the offset reached.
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
        let mut decompressor = Decompressor::new()?;
        let (mut packed, mut raw) = (Vec::new(), Vec::new());
        for block in &self.blocks[first..] {
            if offset >= end {
                break;
            }
            packed.resize(block.packed as usize, 0);
            self.file.read_exact_at(&mut packed, block.at)?;
            raw.clear();
            raw.reserve(block.len as usize);
            decompressor
                .decompress_to_buffer(&packed, &mut raw)
                .map_err(|e| damaged(&format!("block at {}: {e}", block.at)))?;
            if raw.len() != block.len as usize {
                return Err(damaged(&format!("block at {}: wrong length", block.at)));
            }
            let start = (offset - block.from) as usize;
            let stop = (end - block.from).min(u64::from(block.len)) as usize;
            each(offset, &raw[start..stop])?;
            offset = block.from + stop as u64;
        }
        Ok(offset)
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
