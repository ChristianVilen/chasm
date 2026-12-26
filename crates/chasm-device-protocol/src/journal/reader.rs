//! Reading a journal, finished or still being written.

use std::io;
use std::path::{Path, PathBuf};

use chasm_shim_protocol::framing;
use serde::{Deserialize, Serialize};

use super::segment::{self, SegmentReader, Step};
use super::{Entry, Envelope, Kinds, Record};

/// How many bytes of records one [`JournalReader::read`] passes over at
/// most, wanted or not.
const READ_WORK: usize = 4 << 20;

/// A place in a journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cursor {
    /// The oldest record there is.
    Start,
    /// After the newest record there is.
    End,
    /// The record with this number, or the first after it.
    Seq(u64),
    /// The first record at this time or later.
    Time(u64),
}

/// Records that should be here and aren't.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    /// The first missing number.
    pub from_seq: u64,
    pub reason: GapReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GapReason {
    /// Deleted to keep the journal within its cap.
    Deleted,
    Damaged,
}

/// Part of a journal in a message.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    /// Records missing before this chunk's first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<Gap>,
    /// The records as the journal has them, frames included. Kept encoded,
    /// so that one a client can't decode doesn't cost it the others.
    #[serde(with = "serde_bytes")]
    pub frames: Vec<u8>,
    /// Where to read on: every asked for record below it was in this chunk
    /// or an earlier one.
    pub next_seq: u64,
    /// This was all there is for now.
    pub end: bool,
}

impl Chunk {
    pub fn records(&self) -> Result<Vec<Record>, framing::Error> {
        self.records_outlining(Kinds(0))
    }

    /// The same, but of records of the `outlined` kinds only the number,
    /// time and kind are read: their entry is [`Entry::Unknown`].
    pub fn records_outlining(&self, outlined: Kinds) -> Result<Vec<Record>, framing::Error> {
        let mut rest = self.frames.as_slice();
        let mut records = Vec::new();
        while let Some(payload) = framing::read_frame(&mut rest)? {
            if outlined != Kinds(0) {
                let Envelope { seq, t, kind, .. } = framing::decode_msg(&payload)?;
                if kind.intersects(outlined) {
                    let entry = Entry::Unknown;
                    records.push(Record {
                        seq,
                        t,
                        kind,
                        entry,
                    });
                    continue;
                }
            }
            records.push(Record::decode(&payload)?);
        }
        Ok(records)
    }
}

/// What a reader finds.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Record(Box<Record>),
    Gap(Gap),
}

/// A record not yet decoded.
struct Raw {
    seq: u64,
    t: u64,
    kind: Kinds,
    payload: Vec<u8>,
}

impl Raw {
    fn new(payload: Vec<u8>) -> Option<Self> {
        let Envelope { seq, t, kind, .. } = framing::decode_msg(&payload).ok()?;
        Some(Self {
            seq,
            t,
            kind,
            payload,
        })
    }
}

enum Found {
    Raw(Raw),
    Gap(Gap),
}

/// Reads a journal from a place on. Reading never disturbs the shim that
/// writes the journal, and a reader at the end finds what is written later.
pub struct JournalReader {
    dir: PathBuf,
    segment: Option<(u64, SegmentReader)>,
    /// The number the next record should have, once that is known.
    next_seq: Option<u64>,
    /// Read, but not given out yet.
    held: Option<Raw>,
    /// Damage was passed over since the last record given out.
    damaged: bool,
}

impl JournalReader {
    /// Opens the journal in directory `dir` at `from`.
    pub fn open(dir: &Path, from: Cursor) -> io::Result<Self> {
        let mut reader = Self {
            dir: dir.to_owned(),
            segment: None,
            next_seq: None,
            held: None,
            damaged: false,
        };
        match from {
            Cursor::Start => {}
            Cursor::End => {
                if let Some(&last) = segment::list(dir)?.last() {
                    reader.enter(last)?;
                }
                reader.skip_while(|_| true)?;
            }
            Cursor::Seq(seq) => {
                reader.enter_at(|header| header.seq <= seq)?;
                reader.skip_while(|e| e.seq < seq)?;
                // Records missing from there on were asked for too.
                if reader.held.as_ref().is_some_and(|raw| raw.seq > seq) {
                    reader.next_seq = Some(seq);
                }
            }
            Cursor::Time(t) => {
                reader.enter_at(|header| header.t < t)?;
                reader.skip_while(|e| e.t < t)?;
            }
        }
        Ok(reader)
    }

    /// The number of the next record.
    pub fn next_seq(&self) -> u64 {
        self.next_seq.unwrap_or(0)
    }

    /// The next record, or `None` at the end. A later call looks again.
    pub fn read_next(&mut self) -> io::Result<Option<Item>> {
        Ok(match self.find()? {
            None => None,
            Some(Found::Gap(gap)) => Some(Item::Gap(gap)),
            Some(Found::Raw(raw)) => Some(Item::Record(Box::new(
                Record::decode(&raw.payload).map_err(io::Error::other)?,
            ))),
        })
    }

    /// The next records of `kinds`, about `max_bytes` of them at most but at
    /// least one if there is any. A gap ends a chunk, so that it is always
    /// before the records of the next one.
    pub fn read(&mut self, kinds: Kinds, max_bytes: usize) -> io::Result<Chunk> {
        let mut chunk = Chunk::default();
        let mut passed = 0;
        loop {
            match self.find()? {
                None => chunk.end = true,
                Some(Found::Gap(gap)) if chunk.gap.is_none() && chunk.frames.is_empty() => {
                    chunk.gap = Some(gap);
                    continue;
                }
                Some(Found::Gap(gap)) => {
                    // Put back for the next read to find.
                    self.next_seq = Some(gap.from_seq);
                    self.damaged = gap.reason == GapReason::Damaged;
                }
                Some(Found::Raw(raw)) => {
                    passed += raw.payload.len();
                    let wanted = raw.kind.intersects(kinds);
                    let fits = chunk.frames.is_empty()
                        || chunk.frames.len() + raw.payload.len() <= max_bytes;
                    if wanted && !fits {
                        self.next_seq = Some(raw.seq);
                        self.held = Some(raw);
                    } else {
                        if wanted {
                            framing::write_frame(&mut chunk.frames, &raw.payload)
                                .map_err(io::Error::other)?;
                        }
                        // Bounds the work of one call when few records are
                        // wanted.
                        if passed < READ_WORK {
                            continue;
                        }
                    }
                }
            }
            chunk.next_seq = self.next_seq();
            return Ok(chunk);
        }
    }

    /// The next record, after any gap before it.
    fn find(&mut self) -> io::Result<Option<Found>> {
        let raw = match self.held.take() {
            Some(raw) => raw,
            None => match self.advance()? {
                Some(raw) => raw,
                None => return Ok(None),
            },
        };
        let damaged = std::mem::take(&mut self.damaged);
        if let Some(from_seq) = self.next_seq.filter(|&expected| raw.seq > expected) {
            self.next_seq = Some(raw.seq);
            self.held = Some(raw);
            let reason = if damaged {
                GapReason::Damaged
            } else {
                GapReason::Deleted
            };
            return Ok(Some(Found::Gap(Gap { from_seq, reason })));
        }
        self.next_seq = Some(raw.seq + 1);
        Ok(Some(Found::Raw(raw)))
    }

    /// The next intact record in the files, whatever its number.
    fn advance(&mut self) -> io::Result<Option<Raw>> {
        loop {
            let Some((index, reader)) = &mut self.segment else {
                if !self.enter_after(None)? {
                    return Ok(None);
                }
                continue;
            };
            let index = *index;
            match reader.step()? {
                Step::Record(payload) => {
                    // One whose envelope doesn't decode shows as a gap.
                    if let Some(raw) = Raw::new(payload) {
                        return Ok(Some(raw));
                    }
                    self.damaged = true;
                }
                Step::End { .. } => {
                    if self.segment_after(index)?.is_none() {
                        return Ok(None);
                    }
                    // The writer finishes a segment before it starts the
                    // next, so now this one is whole.
                    let (_, reader) = self.segment.as_mut().expect("just read");
                    if let Step::Record(payload) = reader.step()? {
                        if let Some(raw) = Raw::new(payload) {
                            return Ok(Some(raw));
                        }
                        self.damaged = true;
                    } else if !self.enter_after(Some(index))? {
                        return Ok(None);
                    }
                }
                Step::Damaged => {
                    self.damaged = true;
                    if !self.enter_after(Some(index))? {
                        return Ok(None);
                    }
                }
            }
        }
    }

    fn segment_after(&self, index: u64) -> io::Result<Option<u64>> {
        Ok(segment::list(&self.dir)?.into_iter().find(|&i| i > index))
    }

    /// Goes to the start of the first segment after `index`, or of the
    /// oldest one. Whether there is one.
    fn enter_after(&mut self, index: Option<u64>) -> io::Result<bool> {
        for next in segment::list(&self.dir)? {
            if index.is_none_or(|i| next > i) && self.enter(next)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Goes to the start of segment `index`, unless it was deleted.
    fn enter(&mut self, index: u64) -> io::Result<bool> {
        match SegmentReader::open(&segment::path(&self.dir, index)) {
            Ok(reader) => {
                self.segment = Some((index, reader));
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Goes to the last segment whose first record is `before` the place
    /// looked for, or to the oldest one.
    fn enter_at(&mut self, before: impl Fn(&Record) -> bool) -> io::Result<()> {
        let segments = segment::list(&self.dir)?;
        let first = |i: usize| -> io::Result<bool> {
            // One without an intact first record stands with the segment
            // before it.
            for &index in segments[..=i].iter().rev() {
                match segment::header(&segment::path(&self.dir, index)) {
                    Ok(Some((record, _))) => return Ok(before(&record)),
                    Ok(None) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(true)
        };
        let (mut low, mut high) = (0, segments.len());
        while low < high {
            let middle = (low + high) / 2;
            if first(middle)? {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        if let Some(&index) = segments.get(low.saturating_sub(1)) {
            self.enter(index)?;
        }
        Ok(())
    }

    /// Passes over records while `early` holds for them.
    fn skip_while(&mut self, early: impl Fn(&Raw) -> bool) -> io::Result<()> {
        while let Some(raw) = self.advance()? {
            if early(&raw) {
                self.next_seq = Some(raw.seq + 1);
                self.damaged = false;
            } else {
                self.next_seq = Some(raw.seq);
                self.held = Some(raw);
                break;
            }
        }
        Ok(())
    }
}
