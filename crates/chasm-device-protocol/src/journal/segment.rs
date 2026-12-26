//! The files of a journal.

use std::fs::{self, File};
use std::io::{self, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use chasm_shim_protocol::framing::{self, HEADER_LEN};

use super::{Entry, Header, Record};

const EXTENSION: &str = "journal";

/// The file of segment `index` in journal directory `dir`.
pub fn path(dir: &Path, index: u64) -> PathBuf {
    dir.join(format!("{index:010}.{EXTENSION}"))
}

/// The segments in `dir`, oldest first. Other files are passed over.
pub fn list(dir: &Path) -> io::Result<Vec<u64>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let name = PathBuf::from(entry?.file_name());
        if name.extension().is_some_and(|e| e == EXTENSION)
            && let Some(index) = name.file_stem().and_then(|s| s.to_str()?.parse().ok())
        {
            found.push(index);
        }
    }
    found.sort_unstable();
    Ok(found)
}

/// What comes next in a segment.
#[derive(Debug)]
pub enum Step {
    /// A verified record, as its frame's payload.
    Record(Vec<u8>),
    /// The end for now: nothing more, or a record cut short, which the
    /// writer may be in the middle of.
    End { torn: bool },
    /// Bytes that aren't a record. What follows can't be found.
    Damaged,
}

/// Reads a segment's records in order, also while it is being written.
#[derive(Debug)]
pub struct SegmentReader {
    file: BufReader<File>,
    offset: u64,
}

impl SegmentReader {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: BufReader::with_capacity(64 << 10, File::open(path)?),
            offset: 0,
        })
    }

    /// Where the next record starts.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// The next record. At the end it can be called again later, for what
    /// was written meanwhile.
    pub fn step(&mut self) -> io::Result<Step> {
        match framing::read_frame(&mut self.file) {
            Ok(Some(payload)) => {
                self.offset += (HEADER_LEN + payload.len()) as u64;
                Ok(Step::Record(payload))
            }
            Ok(None) => Ok(Step::End { torn: false }),
            Err(framing::Error::Truncated) => {
                self.file.seek(SeekFrom::Start(self.offset))?;
                Ok(Step::End { torn: true })
            }
            Err(framing::Error::Io(e)) => Err(e),
            Err(_) => {
                self.file.seek(SeekFrom::Start(self.offset))?;
                Ok(Step::Damaged)
            }
        }
    }
}

/// The record a segment starts with, or `None` if it has no intact one.
pub fn header(path: &Path) -> io::Result<Option<(Record, Header)>> {
    let Step::Record(payload) = SegmentReader::open(path)?.step()? else {
        return Ok(None);
    };
    let Ok(record) = Record::decode(&payload) else {
        return Ok(None);
    };
    let Entry::Header(header) = record.entry.clone() else {
        return Ok(None);
    };
    Ok(Some((record, header)))
}
