//! Reads a run's files for the timeline, on a thread of its own, also while
//! the shim writes them. Nothing is read while the timeline isn't shown.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use chasm_device_capture::Index;
use chasm_device_protocol::journal::{Cursor, Entry, JournalReader, Kinds, LogLevel};
use chasm_device_protocol::run::{JOURNAL_DIR, MEDIA_DIR};
use gpui::SharedString;

use super::super::is_plain;
use super::story::{LATE, Named, SECOND, Scribe, Story};

/// How often to look for more.
const POLL: Duration = Duration::from_millis(500);
/// How often to look whether files were deleted.
const CHECK: Duration = Duration::from_secs(5);
/// How far behind the present the videos are written: what the screen
/// showed waits to be cleared of secrets, and then for a second to be full.
const BEHIND: u64 = 4 * SECOND;
const CHUNK: usize = 1 << 20;
/// Log lines given before and after a time.
const LINES: (usize, usize) = (150, 80);
const LINE: usize = 600;

/// What the reader has found.
pub(in crate::shell::device) enum Found {
    Story(Arc<Story>),
    Logs(Logs),
    /// The run can't be read.
    Failed(SharedString),
}

/// Log lines around a time.
#[derive(Clone, Debug, Default)]
pub(in crate::shell::device) struct Logs {
    pub around: u64,
    pub lines: Vec<LogRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::shell::device) struct LogRow {
    pub t: u64,
    pub seq: u64,
    pub level: LogLevel,
    pub crash: bool,
    pub process: SharedString,
    pub message: SharedString,
}

impl Logs {
    /// The number of the last line by the time asked for.
    pub fn current(&self) -> usize {
        (self.lines.partition_point(|l| l.t <= self.around)).saturating_sub(1)
    }
}

#[derive(Default)]
struct Desk {
    shown: bool,
    /// The run goes on.
    live: bool,
    logs: Option<u64>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    desk: Mutex<Desk>,
    changed: Condvar,
}

impl Shared {
    fn desk(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, f: impl FnOnce(&mut Desk)) {
        f(&mut self.desk());
        self.changed.notify_all();
    }
}

/// Reads until dropped.
pub(in crate::shell::device) struct Reader(Arc<Shared>);

impl Reader {
    /// Reads the run in `dir`, once it is shown.
    pub fn open(dir: PathBuf, live: bool) -> (Self, Receiver<Found>) {
        let shared = Arc::<Shared>::default();
        shared.desk().live = live;
        let (found, heard) = async_channel::unbounded();
        let mut work = Work::new(shared.clone(), found, dir);
        thread::Builder::new()
            .name("device-timeline".into())
            .spawn(move || work.run())
            .expect("a thread");
        (Self(shared), heard)
    }

    pub fn show(&self, shown: bool) {
        self.0.set(|desk| desk.shown = shown);
    }

    /// Whether the run goes on.
    pub fn set_live(&self, live: bool) {
        self.0.set(|desk| desk.live = live);
    }

    /// Asks for the log around `t`.
    pub fn logs(&self, t: u64) {
        self.0.set(|desk| desk.logs = Some(t));
    }
}

/// A run read when it is asked about, and not on its own.
#[cfg(target_os = "macos")]
pub(super) struct Glance {
    work: Work,
    found: Receiver<Found>,
    story: Option<Arc<Story>>,
}

#[cfg(target_os = "macos")]
impl Glance {
    pub fn new(dir: PathBuf) -> Self {
        let (sender, found) = async_channel::unbounded();
        Self {
            work: Work::new(Arc::default(), sender, dir),
            found,
            story: None,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.work.dir
    }

    /// The run up to the time of day `wall_ms` and beyond, unless that isn't
    /// known yet.
    pub fn story_until(&mut self, wall_ms: u64) -> Option<Arc<Story>> {
        let reaches = |story: &Arc<Story>| story.at_wall(wall_ms) + BEHIND <= story.end;
        if !self.story.as_ref().is_some_and(reaches) {
            let live = !self.work.scribe.over;
            self.work.look(live).ok()?;
            while let Ok(found) = self.found.try_recv() {
                if let Found::Story(story) = found {
                    self.story = Some(story);
                }
            }
        }
        let known =
            |story: &Arc<Story>| self.work.scribe.over || story.at_wall(wall_ms) <= story.end;
        self.story.clone().filter(known)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.set(|desk| desk.closed = true);
    }
}

struct Film {
    named: Named,
    index: Option<Index>,
    /// All of it was read.
    whole: bool,
    gone: bool,
}

struct Work {
    shared: Arc<Shared>,
    found: Sender<Found>,
    dir: PathBuf,
    journal: Option<JournalReader>,
    scribe: Scribe,
    films: Vec<Film>,
    checked: Option<Instant>,
    /// Until when the last story given goes.
    told: u64,
}

impl Work {
    fn new(shared: Arc<Shared>, found: Sender<Found>, dir: PathBuf) -> Self {
        Self {
            shared,
            found,
            journal: None,
            scribe: Scribe::default(),
            films: Vec::new(),
            checked: None,
            told: 0,
            dir,
        }
    }

    fn run(&mut self) {
        loop {
            let (live, logs) = {
                let desk = self.shared.desk();
                let mut desk = (self.shared.changed)
                    .wait_while(desk, |d| !d.closed && !d.shown && d.logs.is_none())
                    .unwrap_or_else(PoisonError::into_inner);
                if desk.closed {
                    return;
                }
                (desk.live, desk.logs.take())
            };
            if let Some(around) = logs {
                let journal = self.dir.join(JOURNAL_DIR);
                let lines = lines(&journal, &self.scribe.story, around).unwrap_or_default();
                self.tell(Found::Logs(Logs { around, lines }));
            }
            match self.look(live) {
                Ok(()) => {}
                // The run is made before its journal.
                Err(e) if e.kind() == io::ErrorKind::NotFound && live => {}
                Err(e) => {
                    self.tell(Found::Failed(
                        format!("The recording can't be read: {e}").into(),
                    ));
                    self.shared.desk().shown = false;
                    continue;
                }
            }
            let desk = self.shared.desk();
            let still = |d: &mut Desk| !d.closed && d.shown && d.logs.is_none() && d.live == live;
            drop(
                (self.shared.changed)
                    .wait_timeout_while(desk, POLL, still)
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }

    fn tell(&self, found: Found) {
        let _ = self.found.try_send(found);
    }

    fn look(&mut self, live: bool) -> io::Result<()> {
        let mut news = self.read()?;
        news |= self.index();
        let story = &self.scribe.story;
        let now = match live && !self.scribe.over {
            true => {
                let wall = chasm_core::clock::system_ms().max(0) as u64;
                story.at_wall(wall).saturating_sub(BEHIND).max(story.end)
            }
            false => story.end,
        };
        // While nothing happens the present moves on, and little else does.
        let soon = SECOND
            * if self.told < story.end + 5 * SECOND {
                1
            } else {
                10
            };
        if !news && now < self.told + soon {
            return Ok(());
        }
        let known = self.scribe.story.end;
        self.scribe.settle(now);
        self.told = now;
        let story = Arc::new(self.scribe.story.clone());
        // What is known goes only as far as the journal does.
        self.scribe.story.end = known;
        self.tell(Found::Story(story));
        Ok(())
    }

    /// Reads what is new in the journal. Whether anything is.
    fn read(&mut self) -> io::Result<bool> {
        let journal = match &mut self.journal {
            Some(journal) => journal,
            none => {
                let dir = self.dir.join(JOURNAL_DIR);
                none.insert(JournalReader::open(&dir, Cursor::Start)?)
            }
        };
        let mut news = false;
        loop {
            let chunk = journal.read(Kinds::ALL, CHUNK)?;
            // Interfaces are large, and that there was one is all it takes.
            let records = chunk.records_outlining(Kinds::TREE);
            for record in records.map_err(io::Error::other)? {
                news = true;
                self.films
                    .extend(self.scribe.note(record).map(|named| Film {
                        named,
                        index: None,
                        whole: false,
                        gone: false,
                    }));
            }
            if chunk.end || self.shared.desk().closed {
                return Ok(news);
            }
        }
    }

    /// Finds the pictures of the videos. Whether there are new ones.
    fn index(&mut self) -> bool {
        let dir = self.dir.join(MEDIA_DIR);
        let there: Option<HashSet<String>> =
            self.checked.is_none_or(|at| at.elapsed() > CHECK).then(|| {
                self.checked = Some(Instant::now());
                let entries = fs::read_dir(&dir).into_iter().flatten().flatten();
                entries
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            });
        let mut news = false;
        for film in &mut self.films {
            if film.gone {
                continue;
            }
            let gone = there
                .as_ref()
                .is_some_and(|t| !t.contains(&film.named.file));
            if gone {
                film.gone = true;
                film.index = None;
                self.scribe.film_is_gone(&film.named);
                news = true;
                continue;
            }
            if film.whole {
                continue;
            }
            // Asked first: what is written until then is read below.
            let open = self.scribe.open_film() == Some(film.named.file.as_str());
            let grew = match &mut film.index {
                Some(index) => index.refresh().unwrap_or(false),
                none => {
                    *none = match is_plain(&film.named.file) {
                        true => Index::open(&dir.join(&film.named.file)).ok().flatten(),
                        false => None,
                    };
                    none.is_some()
                }
            };
            film.whole = !open;
            if let Some(index) = film.index.as_ref().filter(|_| grew || film.whole) {
                self.scribe.film(&film.named, Arc::new(index.clone()));
                news = true;
            }
            if film.whole {
                // The story has it.
                film.index = None;
            }
        }
        news
    }
}

/// The log around `t` of the run that `story` is of, in order of time.
pub(super) fn lines(journal: &Path, story: &Story, t: u64) -> io::Result<Vec<LogRow>> {
    let mut back = 10 * SECOND;
    loop {
        let from = t.saturating_sub(back);
        let (rows, at) = lines_from(journal, story, from, t)?;
        // There may be little before, and looking far takes long.
        if at >= LINES.0 || from == 0 || back > 3600 * SECOND {
            let first = at.saturating_sub(LINES.0);
            return Ok(rows.into_iter().skip(first).collect());
        }
        back *= 6;
    }
}

/// The lines from `from` on until enough after `t`, and how many are by `t`.
fn lines_from(
    journal: &Path,
    story: &Story,
    from: u64,
    t: u64,
) -> io::Result<(Vec<LogRow>, usize)> {
    let mut crashes = crashes(journal, story, from, t)?.into_iter().peekable();
    let mut reader = JournalReader::open(journal, Cursor::Time(from))?;
    let mut rows: Vec<LogRow> = Vec::new();
    let mut before = 0;
    loop {
        let chunk = reader.read(Kinds::LOG, CHUNK)?;
        let mut news: Vec<LogRow> = Vec::new();
        for record in chunk.records().map_err(io::Error::other)? {
            let (level, process, message) = match record.entry {
                Entry::Log(line) => (line.level, line.process, line.message),
                Entry::LogsDropped { count } => {
                    let said = format!("{count} lines weren't kept: there were too many");
                    (LogLevel::Info, "Chasm".to_owned(), said)
                }
                _ => continue,
            };
            news.extend(std::iter::from_fn(|| {
                crashes.next_if(|crash| crash.t <= record.t)
            }));
            news.push(LogRow {
                t: record.t,
                seq: record.seq,
                level,
                crash: false,
                process: clipped(process),
                message: clipped(message),
            });
        }
        if chunk.end {
            news.extend(crashes.by_ref());
        }
        for row in news {
            if row.t <= t {
                before += 1;
                // Only the last of them are given.
                if before > 4 * LINES.0 {
                    rows.drain(..2 * LINES.0);
                    before -= 2 * LINES.0;
                }
            } else if rows.len() >= before + LINES.1 {
                return Ok((rows, before));
            }
            rows.push(row);
        }
        if chunk.end {
            return Ok((rows, before));
        }
    }
}

/// The crashes from `from` on until some time after `t`, each at the time the
/// process died, as the timeline has it.
fn crashes(journal: &Path, story: &Story, from: u64, t: u64) -> io::Result<Vec<LogRow>> {
    let mut reader = JournalReader::open(journal, Cursor::Time(from))?;
    let mut rows = Vec::new();
    loop {
        let chunk = reader.read(Kinds::CRASH, CHUNK)?;
        let records = chunk.records().map_err(io::Error::other)?;
        let over = chunk.end || records.last().is_some_and(|last| last.t > t + 2 * LATE);
        for record in records {
            if let Entry::Crash(crash) = record.entry {
                rows.push(LogRow {
                    t: story.died(record.t, &crash.report),
                    seq: record.seq,
                    level: LogLevel::Fault,
                    crash: true,
                    process: clipped(crash.process),
                    message: clipped(crash.reason),
                });
            }
        }
        if over {
            rows.retain(|row| row.t >= from);
            rows.sort_by_key(|row| row.t);
            return Ok(rows);
        }
    }
}

fn clipped(mut text: String) -> SharedString {
    text.truncate(text.floor_char_boundary(LINE));
    text.into()
}

#[cfg(test)]
mod tests {
    use chasm_device_protocol::journal::{Crash, LogLine, Record, segment};
    use chasm_shim_protocol::framing::write_msg;

    use super::super::story::tests::header;
    use super::*;

    #[test]
    fn a_crash_is_in_the_log_when_the_app_died() {
        let line = |message: &str| {
            Entry::Log(LogLine {
                message: message.into(),
                ..LogLine::default()
            })
        };
        // The run begins at 1,700,000,000 s since 1970: 00:13:20. The app
        // dies three seconds later, and its report comes six after that.
        let crash = Entry::Crash(Crash {
            process: "App".into(),
            reason: "SIGABRT".into(),
            report: "{ \"captureTime\" : \"2023-11-15 00:13:23 +0200\" }".into(),
            ..Crash::default()
        });
        let entries = [
            (0, header()),
            (2, line("before it")),
            (4, line("after it")),
            (9, crash),
            (10, line("much later")),
        ];
        let dir = tempfile::tempdir().unwrap();
        let mut file = fs::File::create(segment::path(dir.path(), 1)).unwrap();
        let mut scribe = Scribe::default();
        for (seq, (s, entry)) in (1..).zip(entries) {
            let record = Record::new(seq, s * SECOND, entry);
            write_msg(&mut file, &record).unwrap();
            scribe.note(record);
        }
        let story = &scribe.story;
        let told = story
            .moments
            .iter()
            .find(|m| m.crash().is_some())
            .unwrap()
            .t;
        assert_eq!(told, 3 * SECOND);
        for t in [0, 3, 10] {
            let lines = lines(dir.path(), story, t * SECOND).unwrap();
            let said: Vec<_> = lines
                .iter()
                .map(|l| (l.t / SECOND, l.message.as_ref()))
                .collect();
            assert_eq!(
                said,
                [
                    (2, "before it"),
                    (3, "SIGABRT"),
                    (4, "after it"),
                    (10, "much later")
                ]
            );
            assert!(lines[1].crash);
        }
        // Looked at from where the report came on, it isn't there again.
        let (rows, _) = lines_from(dir.path(), story, 9 * SECOND, 10 * SECOND).unwrap();
        assert!(rows.iter().all(|row| !row.crash));
    }
}
