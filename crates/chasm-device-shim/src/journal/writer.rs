//! Appending to the journal, within its size.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chasm_device_protocol::journal::{
    DeviceEntry, EndReason, Entry, FORMAT, Header, Record, segment,
};
use chasm_device_protocol::{ActionResult, Actor, MAX_DETAIL, MAX_MESSAGE, UiTree};
use chasm_run::session_dir;
use chasm_shim_protocol::encode_msg;

use super::redact;
use crate::clock::{Clock, lock};
use crate::secrets::Secrets;

/// Log text the journal takes per second of the run's clock, in bytes. An
/// app that logs without end would otherwise push everything else out.
const LOG_RATE: usize = 256 << 10;
const SECOND_NS: u64 = 1_000_000_000;
/// The largest record, leaving room for the message that carries it.
const MAX_RECORD: usize = MAX_MESSAGE - (64 << 10);
const MAX_SEGMENT: u64 = 4 << 20;

/// Whether an input may be told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Privacy {
    Open,
    /// It may have entered a secret.
    #[default]
    Secret,
}

/// What every segment's header repeats.
#[derive(Clone, Debug)]
pub(crate) struct Origin {
    pub device_id: String,
    pub run_id: String,
    pub instance: u32,
    pub build_id: String,
    pub boot_uuid: String,
}

/// Where the journal goes on.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Position {
    /// The last segment there is, or 0.
    pub segment: u64,
    pub next_seq: u64,
    pub t: u64,
    pub control: Option<Actor>,
    pub device: DeviceEntry,
    pub paused: bool,
}

impl Position {
    /// Goes by what `entry` says the state is now. Whether it says any.
    fn take_in(&mut self, entry: Entry) -> bool {
        match entry {
            Entry::Control { to, .. } => self.control = to,
            Entry::Device(device) => self.device = device,
            Entry::Paused { paused } => self.paused = paused,
            _ => return false,
        }
        true
    }
}

pub(crate) struct Journal(Mutex<Writer>);

struct Writer {
    dir: PathBuf,
    origin: Origin,
    clock: Arc<dyn Clock>,
    max_bytes: u64,
    /// The segment being written; `None` if none can be, or not yet.
    current: Option<Segment>,
    /// The finished segments and their sizes, oldest first.
    finished: VecDeque<(u64, u64)>,
    at: Position,
    /// `at` has a state that couldn't be recorded. A segment's header says
    /// what it is, so another is needed.
    behind: bool,
    secrets: Secrets,
    /// Why the last record couldn't be written, and how many couldn't since
    /// one could.
    error: Option<String>,
    lost: u64,
    /// The last entry was a `SecureInput` of this actor and action.
    secure: Option<(Actor, Option<u128>)>,
    /// The last interface, as it was written.
    tree: Option<UiTree>,
    log_second: u64,
    log_bytes: usize,
    logs_dropped: u64,
    logs_untold: u64,
    dirty: bool,
    closed: bool,
}

struct Segment {
    file: File,
    index: u64,
    len: u64,
}

impl Journal {
    /// Goes on from `at` with a new segment. `finished` are the sizes of
    /// the segments there are.
    pub fn resume(
        dir: PathBuf,
        origin: Origin,
        clock: Arc<dyn Clock>,
        max_bytes: u64,
        at: Position,
        finished: VecDeque<(u64, u64)>,
    ) -> io::Result<Self> {
        let mut writer = Writer {
            dir,
            origin,
            clock,
            max_bytes,
            current: None,
            finished,
            at,
            behind: false,
            secrets: Secrets::default(),
            error: None,
            lost: 0,
            secure: None,
            tree: None,
            log_second: 0,
            log_bytes: 0,
            logs_dropped: 0,
            logs_untold: 0,
            dirty: false,
            closed: false,
        };
        writer.roll()?;
        Ok(Self(Mutex::new(writer)))
    }

    /// Appends `entry` and returns its number, or why it couldn't be
    /// written. Input is taken for secret.
    pub fn append(&self, entry: Entry) -> Result<u64, String> {
        lock(&self.0).append(entry, Privacy::Secret)
    }

    /// Appends an [`Entry::Input`] that is as private as `privacy` says.
    pub fn append_input(&self, entry: Entry, privacy: Privacy) -> Result<u64, String> {
        lock(&self.0).append(entry, privacy)
    }

    /// Appends the interface if it isn't the one appended last. Whether it
    /// did.
    pub fn append_tree(&self, tree: &UiTree) -> Result<bool, String> {
        let mut writer = lock(&self.0);
        if writer.at.paused {
            return Ok(false);
        }
        let mut tree = tree.clone();
        redact::clean_tree(&writer.secrets.known(), &mut tree);
        if writer.tree.as_ref() == Some(&tree) {
            return Ok(false);
        }
        writer.append(Entry::Tree(Box::new(tree.clone())), Privacy::Secret)?;
        writer.tree = Some(tree);
        Ok(true)
    }

    /// Leaves out from here on what [`Entry::Paused`] says, or no longer.
    /// It does so even if it can't be recorded.
    pub fn pause(&self, paused: bool) -> Result<u64, String> {
        self.append(Entry::Paused { paused })
    }

    /// Records the state again if it couldn't be when it changed, so that
    /// the next shim goes by it. `None` if there is nothing to make up for.
    pub fn catch_up(&self) -> Option<Result<(), String>> {
        let mut writer = lock(&self.0);
        if !writer.behind || writer.closed {
            return None;
        }
        let t = writer.now();
        Some(writer.write_missing(t))
    }

    pub fn is_paused(&self) -> bool {
        lock(&self.0).at.paused
    }

    /// Appends the last record. Whatever comes after it is dropped.
    pub fn close(&self, reason: EndReason) {
        let mut writer = lock(&self.0);
        writer.logs_untold += std::mem::take(&mut writer.logs_dropped);
        if let Err(e) = writer.append(Entry::Ended { reason }, Privacy::Secret) {
            log!("cannot record the end of the run: {e}");
        }
        writer.closed = true;
    }

    /// What is looked for in all later records.
    pub fn secrets(&self) -> Secrets {
        lock(&self.0).secrets.clone()
    }

    /// Hides the secrets it knows from a client that gets `tree`.
    pub fn hide_in_tree(&self, tree: &mut UiTree) {
        let secrets = self.secrets();
        let known = secrets.known();
        (tree.nodes.iter_mut()).for_each(|n| redact::hide_in_answered_node(&known, n));
    }

    pub fn hide_in_result(&self, result: &mut ActionResult) {
        redact::hide_in_answer(&self.secrets().known(), result);
    }

    pub fn next_seq(&self) -> u64 {
        lock(&self.0).at.next_seq
    }

    /// Makes what was written survive a power loss. A record survives the
    /// shim's death as soon as it is appended.
    pub fn sync(&self) -> io::Result<()> {
        let file = {
            let mut writer = lock(&self.0);
            if !std::mem::take(&mut writer.dirty) {
                return Ok(());
            }
            writer.current.as_ref().map(|s| s.file.try_clone())
        };
        file.transpose()?.map_or(Ok(()), |file| file.sync_data())
    }
}

impl Writer {
    fn append(&mut self, entry: Entry, privacy: Privacy) -> Result<u64, String> {
        if self.closed {
            return Ok(self.at.next_seq);
        }
        let Some(entry) = (match self.at.paused {
            true => while_paused(entry),
            false => Some(entry),
        }) else {
            return Ok(self.at.next_seq);
        };
        let t = self.now();
        self.begin_second(t);
        if let Entry::Log(line) = &entry
            && !self.admit_log(line.message.len().min(MAX_DETAIL))
        {
            return Ok(self.at.next_seq);
        }
        let entry = redact::entry(&self.secrets.known(), entry, privacy);
        if let Entry::SecureInput { actor, action } = &entry {
            let this = Some((actor.clone(), *action));
            // How many there are would tell how long the text is.
            if self.secure == this {
                return Ok(self.at.next_seq);
            }
            self.write_all(t, entry)?;
            self.secure = this;
            return Ok(self.at.next_seq - 1);
        }
        // Other input, another action or a change of control ends what one
        // `SecureInput` stands for.
        if matches!(
            entry,
            Entry::Input { .. } | Entry::Control { .. } | Entry::ActionStarted { .. }
        ) {
            self.secure = None;
        }
        self.write_all(t, entry)?;
        Ok(self.at.next_seq - 1)
    }

    fn now(&self) -> u64 {
        self.clock.now_ns().max(self.at.t)
    }

    /// Starts a new log budget when a second is over. What the last one
    /// left out is told then, once for all of it.
    fn begin_second(&mut self, t: u64) {
        if t / SECOND_NS != self.log_second {
            self.log_second = t / SECOND_NS;
            self.log_bytes = 0;
            self.logs_untold += std::mem::take(&mut self.logs_dropped);
        }
    }

    /// Whether the second's budget has room for a line of `len` bytes.
    fn admit_log(&mut self, len: usize) -> bool {
        const LINE: usize = 100;
        self.log_bytes += len + LINE;
        let fits = self.log_bytes <= LOG_RATE;
        self.logs_dropped += u64::from(!fits);
        fits
    }

    /// Writes `entry` after the records that say what is missing before it.
    fn write_all(&mut self, t: u64, entry: Entry) -> Result<(), String> {
        let written = self.write_missing(t).and_then(|()| self.write(t, &entry));
        // It is so whether or not it could be written.
        let changes = self.at.take_in(entry);
        match &written {
            Ok(()) => self.error = None,
            Err(e) => {
                self.behind |= changes;
                self.lost += 1;
                self.error = Some(e.clone());
            }
        }
        written
    }

    fn write_missing(&mut self, t: u64) -> Result<(), String> {
        if self.behind {
            self.start_segment()?;
        }
        if self.lost > 0 {
            self.write(t, &Entry::Lost { count: self.lost })?;
            self.lost = 0;
        }
        if self.logs_untold > 0 {
            let count = self.logs_untold;
            self.write(t, &Entry::LogsDropped { count })?;
            self.logs_untold = 0;
        }
        Ok(())
    }

    fn write(&mut self, t: u64, entry: &Entry) -> Result<(), String> {
        let mut frame = self.encode(t, entry)?;
        let full = self
            .current
            .as_ref()
            .is_none_or(|s| s.len + frame.len() as u64 > self.max_segment());
        if full {
            self.start_segment()?;
            // The new segment's header took the number.
            frame = self.encode(t, entry)?;
        }
        self.put(&frame)?;
        self.at.next_seq += 1;
        self.at.t = t;
        Ok(())
    }

    fn start_segment(&mut self) -> Result<(), String> {
        self.roll()
            .map_err(|e| format!("cannot start a segment: {e}"))
    }

    fn encode(&self, t: u64, entry: &Entry) -> Result<Vec<u8>, String> {
        let record = Record::new(self.at.next_seq, t, entry.clone());
        let frame = encode_msg(&record).map_err(|e| e.to_string())?;
        if frame.len() > MAX_RECORD {
            return Err(format!("a record of {} bytes is too large", frame.len()));
        }
        Ok(frame)
    }

    /// Writes `frame` to the current segment whole or not at all.
    fn put(&mut self, frame: &[u8]) -> Result<(), String> {
        let segment = self.current.as_mut().expect("rolled before");
        if let Err(e) = segment.file.write_all(frame) {
            // A segment that can't be cut back to its last whole record is
            // given up; the next record starts another.
            if segment.file.set_len(segment.len).is_err() {
                self.finish_current();
            }
            return Err(format!("cannot write to the journal: {e}"));
        }
        segment.len += frame.len() as u64;
        self.dirty = true;
        Ok(())
    }

    /// Each segment is a small part of the cap, since they are deleted
    /// whole.
    fn max_segment(&self) -> u64 {
        MAX_SEGMENT.min(self.max_bytes / 8)
    }

    fn finish_current(&mut self) {
        if let Some(segment) = self.current.take() {
            let _ = segment.file.sync_data();
            self.finished.push_back((segment.index, segment.len));
        }
    }

    /// Starts a new segment with its header, and deletes the oldest ones
    /// that are over the cap with room for this one.
    fn roll(&mut self) -> io::Result<()> {
        self.finish_current();
        let index = self.at.segment + 1;
        let path = segment::path(&self.dir, index);
        let file = session_dir::open_append(&path)?;
        // One that couldn't get its header before is started over.
        file.set_len(0)?;
        let t = self.now();
        let header = Entry::Header(Header {
            format: FORMAT,
            device_id: self.origin.device_id.clone(),
            run_id: self.origin.run_id.clone(),
            instance: self.origin.instance,
            build_id: self.origin.build_id.clone(),
            wall_ms: self.clock.wall_ms(),
            boot_uuid: self.origin.boot_uuid.clone(),
            control: self.at.control.clone(),
            device: self.at.device.clone(),
            paused: self.at.paused,
        });
        let frame = self.encode(t, &header).map_err(io::Error::other)?;
        let mut segment = Segment {
            file,
            index,
            len: frame.len() as u64,
        };
        if let Err(e) = segment.file.write_all(&frame) {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        self.current = Some(segment);
        self.at.segment = index;
        self.behind = false;
        self.at.next_seq += 1;
        self.at.t = t;
        self.dirty = true;
        self.make_room();
        Ok(())
    }

    fn make_room(&mut self) {
        let max = self.max_bytes.saturating_sub(self.max_segment());
        let mut total: u64 = self.finished.iter().map(|(_, len)| len).sum();
        while total > max
            && let Some(&(index, len)) = self.finished.front()
        {
            match fs::remove_file(segment::path(&self.dir, index)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    log!("cannot delete journal segment {index}: {e}");
                    return;
                }
                _ => {}
            }
            self.finished.pop_front();
            total -= len;
        }
    }
}

/// What is recorded of `entry` during a pause.
fn while_paused(entry: Entry) -> Option<Entry> {
    match entry {
        Entry::Tree(_)
        | Entry::Log(_)
        | Entry::LogsDropped { .. }
        | Entry::Input { .. }
        | Entry::SecureInput { .. }
        | Entry::Aimed { .. } => None,
        Entry::ActionFinished { id, mut result } => {
            result.diff = Default::default();
            result.unseen.clear();
            result.noisy.clear();
            result.errors.clear();
            result.times.clear();
            Some(Entry::ActionFinished { id, result })
        }
        other => Some(other),
    }
}
