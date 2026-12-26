//! Taking up a journal an earlier shim left.

use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::Path;

use chasm_device_protocol::journal::segment::{self, SegmentReader, Step};
use chasm_device_protocol::journal::{Cursor, Entry, Envelope, FORMAT, JournalReader, Kinds};
use chasm_device_protocol::{Act, ActionResult, Delivered, Stop};
use chasm_run::session_dir::SessionLock;
use chasm_shim_protocol::decode_msg;

use super::writer::Position;

const CHUNK_BYTES: usize = 1 << 20;

/// What the journal says about the run so far.
#[derive(Debug, Default)]
pub(crate) struct Recovered {
    pub at: Position,
    /// The sizes of the segments, oldest first.
    pub segments: VecDeque<(u64, u64)>,
    /// How many shims wrote to it.
    pub instances: u32,
    /// The latest actions and their results, oldest first. One that was cut
    /// off is [`Stop::Interrupted`].
    pub actions: VecDeque<(u128, ActionResult)>,
    /// The cut off ones among them, whose end isn't in the journal yet.
    pub interrupted: Vec<u128>,
}

#[derive(Debug)]
pub enum RecoverError {
    Io(io::Error),
    /// The machine restarted since, so the clock isn't the same anymore.
    Rebooted,
    /// A newer build wrote the journal, in a layout this one can't read.
    NewerFormat(u32),
}

impl fmt::Display for RecoverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecoverError::Io(e) => write!(f, "cannot read the journal: {e}"),
            RecoverError::Rebooted => f.write_str("the run is from before the machine restarted"),
            RecoverError::NewerFormat(format) => {
                write!(f, "the journal has the newer format {format}")
            }
        }
    }
}

impl std::error::Error for RecoverError {}

impl From<io::Error> for RecoverError {
    fn from(e: io::Error) -> Self {
        RecoverError::Io(e)
    }
}

/// Repairs the end of the journal in `dir` and reads where it stopped. Only
/// the holder of the run's lock may, since nobody else writes to it.
pub(crate) fn recover(
    dir: &Path,
    boot_uuid: &str,
    _lock: &SessionLock,
) -> Result<Recovered, RecoverError> {
    let mut found = Recovered::default();
    (found.at.next_seq, found.at.t) = repair_tail(dir)?;
    let mut reader = JournalReader::open(dir, Cursor::Start)?;
    let kinds = Kinds::JOURNAL
        .or(Kinds::DEVICE)
        .or(Kinds::CONTROL)
        .or(Kinds::ACTION);
    loop {
        let chunk = reader.read(kinds, CHUNK_BYTES)?;
        for record in chunk.records().map_err(io::Error::other)? {
            found.note(record.entry, boot_uuid)?;
        }
        if chunk.end {
            break;
        }
    }
    for index in segment::list(dir)? {
        let len = fs::metadata(segment::path(dir, index))?.len();
        found.segments.push_back((index, len));
        found.at.segment = index;
    }
    Ok(found)
}

impl Recovered {
    fn note(&mut self, entry: Entry, boot_uuid: &str) -> Result<(), RecoverError> {
        match entry {
            Entry::Header(header) => {
                if header.format > FORMAT {
                    return Err(RecoverError::NewerFormat(header.format));
                }
                if header.boot_uuid != boot_uuid {
                    return Err(RecoverError::Rebooted);
                }
                self.instances = header.instance;
                self.at.control = header.control;
                self.at.device = header.device;
                self.at.paused = header.paused;
            }
            Entry::Control { to, .. } => self.at.control = to,
            Entry::Device(device) => self.at.device = device,
            Entry::Paused { paused } => self.at.paused = paused,
            Entry::ActionStarted { id, .. } => {
                if self.actions.len() == Act::REMEMBERED {
                    self.actions.pop_front();
                }
                // Its input may have been delivered and not recorded.
                let cut_off = ActionResult::stopped(Stop::Interrupted, Delivered::Partly);
                self.actions.push_back((id, cut_off));
                self.interrupted.push(id);
            }
            Entry::ActionFinished { id, result } => {
                self.interrupted.retain(|i| *i != id);
                if let Some((_, known)) = self.actions.iter_mut().find(|(i, _)| *i == id) {
                    *known = *result;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Cuts a torn record off the last segment and returns the number after its
/// last record and that one's time. A segment without a whole record goes away, and the one
/// before it is looked at.
fn repair_tail(dir: &Path) -> io::Result<(u64, u64)> {
    while let Some(index) = segment::list(dir)?.pop() {
        let path = segment::path(dir, index);
        let mut reader = SegmentReader::open(&path)?;
        let mut last = None;
        loop {
            match reader.step()? {
                Step::Record(payload) => {
                    if let Ok(Envelope { seq, t, .. }) = decode_msg(&payload) {
                        last = Some((seq + 1, t));
                    }
                }
                Step::End { torn: false } => break,
                Step::End { torn: true } => {
                    let file = File::options().write(true).open(&path)?;
                    file.set_len(reader.offset())?;
                    file.sync_all()?;
                    break;
                }
                Step::Damaged => {
                    // The lost records had numbers that must not be used
                    // again. There were fewer of them than bytes.
                    let lost = fs::metadata(&path)?.len() - reader.offset();
                    last = last.map(|(next_seq, t)| (next_seq + lost, t));
                    break;
                }
            }
        }
        match last {
            Some(last) => return Ok(last),
            None => fs::remove_file(&path)?,
        }
    }
    Ok((1, 0))
}
