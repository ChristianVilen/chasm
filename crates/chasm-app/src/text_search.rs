//! Finds lines in a worktree's files, for the window that searches them.
//!
//! ripgrep's own libraries read the files and match the lines, so nothing
//! has to be installed. Files are streamed, never mapped or read whole: a
//! line longer than [`LONGEST`] ends its file's search, which the answer
//! counts, and a file with a NUL byte is binary and left out.
//!
//! A few threads of their own, below the app's in priority, take the files
//! in order, and what they find is handed on in that order, so the list only
//! ever grows at its end. A search ends once it has [`LIMIT`] lines, and
//! soon after it is told to stop: that is looked at with every read.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::SystemTime;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use grep_matcher::{LineTerminator, Matcher as _};
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkFinish, SinkMatch};

/// The most lines a search finds.
pub const LIMIT: usize = 2_000;

/// The longest line read, in bytes: what a thread's buffer grows to.
const LONGEST: usize = 8 << 20;

/// The most threads a search runs on.
const THREADS: usize = 4;

/// Files a thread takes at a time.
const CHUNK: usize = 16;

/// The most memory a pattern's program and each thread's cache for it take.
const PATTERN_BYTES: usize = 8 << 20;

/// The most of a line kept to show, in bytes.
const SHOWN: usize = 400;

/// A match further into its line than this is shown from [`BEFORE`] it.
const FAR: usize = 80;

/// What is kept before a match far into its line, in bytes.
const BEFORE: usize = 30;

/// How much of a line tells it from others, besides its length.
const TOLD_BY: usize = 4096;

/// How far around a line its neighbours are looked for, in bytes.
const AROUND: usize = 64 << 10;

/// How a search takes its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

/// What a line has to match.
#[derive(Clone, Debug)]
pub struct Pattern(RegexMatcher);

impl Pattern {
    /// Reads `text`; why not, for a regular expression that isn't one.
    pub fn new(text: &str, options: Options) -> Result<Self, String> {
        RegexMatcherBuilder::new()
            .case_insensitive(!options.case)
            .word(options.word)
            .fixed_strings(!options.regex)
            .multi_line(true)
            .crlf(true)
            .size_limit(PATTERN_BYTES)
            .dfa_size_limit(PATTERN_BYTES)
            .build(text)
            .map(Self)
            .map_err(|e| {
                let why = e.to_string();
                let last = why.lines().last().unwrap_or_default().trim();
                last.strip_prefix("error: ").unwrap_or(last).to_owned()
            })
    }

    /// Where it matches in `line`, up to byte `end`.
    fn matches(&self, line: &[u8], end: usize) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let _ = self.0.find_iter(line, |m| {
            if m.start() < end && !m.is_empty() {
                found.push(m.start()..m.end());
            }
            m.start() < end
        });
        found
    }
}

/// The paths a search is limited to: globs parted by commas, those after a
/// `!` left out. One matches a file or a folder at any depth, or from the
/// top if it starts with a slash.
#[derive(Clone, Debug)]
pub struct Within {
    only: Option<GlobSet>,
    not: GlobSet,
}

impl Within {
    pub fn new(text: &str) -> Result<Self, String> {
        let (mut only, mut not) = (GlobSetBuilder::new(), GlobSetBuilder::new());
        let mut limits = false;
        for part in split(text) {
            let (leaves_out, part) = match part.strip_prefix('!') {
                Some(rest) => (true, rest.trim()),
                None => (false, part),
            };
            let from_top = part.starts_with('/') || part.starts_with("./");
            let part = part.trim_start_matches("./").trim_matches('/');
            if part.is_empty() {
                continue;
            }
            limits |= !leaves_out;
            let set = if leaves_out { &mut not } else { &mut only };
            let at = if from_top { "" } else { "**/" };
            for glob in [format!("{at}{part}"), format!("{at}{part}/**")] {
                let glob = GlobBuilder::new(&glob)
                    .literal_separator(true)
                    .case_insensitive(true)
                    .build()
                    .map_err(|e| e.kind().to_string())?;
                set.add(glob);
            }
        }
        let build = |set: GlobSetBuilder| set.build().map_err(|e| e.kind().to_string());
        Ok(Self {
            only: limits.then(|| build(only)).transpose()?,
            not: build(not)?,
        })
    }

    fn has(&self, path: &str) -> bool {
        self.only.as_ref().is_none_or(|only| only.is_match(path)) && !self.not.is_match(path)
    }
}

/// `text` at its commas, but for those between braces.
fn split(text: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    text.split(move |c| {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        c == ',' && depth == 0
    })
    .map(str::trim)
    .filter(|part| !part.is_empty())
}

/// A file as it was when it was searched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

/// What tells a line from others: its length and its start, hashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Told(u64, u64);

impl Told {
    fn by(start: &[u8], len: u64) -> Self {
        use std::hash::{DefaultHasher, Hash as _, Hasher as _};
        let mut hasher = DefaultHasher::new();
        start[..start.len().min(TOLD_BY)].hash(&mut hasher);
        Self(len, hasher.finish())
    }
}

/// A line that matched.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Counted from 1.
    pub number: u32,
    /// Where it starts in the file, in bytes.
    offset: u64,
    told: Told,
    /// What is shown of it, without its indent.
    pub text: String,
    /// The characters of `text` that matched, by index.
    pub hits: Vec<usize>,
}

/// A file with lines that matched.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// Relative to the folder searched.
    pub path: String,
    pub stamp: Stamp,
    pub lines: Vec<Line>,
}

/// How a search ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ended {
    /// More lines match than the [`LIMIT`] found.
    pub cut: bool,
    /// Files that couldn't be read, or only up to a line too long.
    pub unread: usize,
}

/// Searches `files`, paths under `root`, handing on what it finds in their
/// order, until `stop` is set. Blocks, so it runs off the main thread.
pub fn search(
    root: &Path,
    files: &[&str],
    pattern: &Pattern,
    within: &Within,
    stop: &AtomicBool,
    found: impl FnMut(Vec<Found>),
) -> Ended {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let next = AtomicUsize::new(0);
    // Lines found so far, in files not handed on yet too. Files are taken
    // in order, so with enough of them no later file can add one shown.
    let total = AtomicUsize::new(0);
    let unread = AtomicUsize::new(0);
    let mut out = InOrder {
        next: 0,
        waiting: BTreeMap::new(),
        lines: 0,
        cut: false,
        found,
    };
    std::thread::scope(|threads| {
        let (done, chunks) = mpsc::channel();
        let (next, total, unread) = (&next, &total, &unread);
        for _ in 0..(cores / 2).clamp(1, THREADS) {
            let done = done.clone();
            threads.spawn(move || {
                lower_priority();
                let mut searcher = SearcherBuilder::new()
                    .line_terminator(LineTerminator::crlf())
                    .binary_detection(BinaryDetection::quit(0))
                    .bom_sniffing(false)
                    .heap_limit(Some(LONGEST))
                    .build();
                while !stop.load(Ordering::Relaxed) && total.load(Ordering::Relaxed) <= LIMIT {
                    let chunk = next.fetch_add(1, Ordering::Relaxed);
                    let start = chunk * CHUNK;
                    if start >= files.len() {
                        return;
                    }
                    let mut room = LIMIT + 1;
                    let mut all = Vec::new();
                    for path in &files[start..files.len().min(start + CHUNK)] {
                        if room == 0 || stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if path.ends_with('/') || !within.has(path) {
                            continue;
                        }
                        let (file, whole) =
                            search_file(&mut searcher, root, path, pattern, room, stop);
                        unread.fetch_add(usize::from(!whole), Ordering::Relaxed);
                        if let Some(file) = file {
                            room -= file.lines.len();
                            total.fetch_add(file.lines.len(), Ordering::Relaxed);
                            all.push(file);
                        }
                    }
                    if !stop.load(Ordering::Relaxed) {
                        let _ = done.send((chunk, all));
                    }
                }
            });
        }
        drop(done);
        for (chunk, all) in chunks {
            if !stop.load(Ordering::Relaxed) {
                out.take(chunk, all);
            }
        }
    });
    Ended {
        cut: out.cut,
        unread: unread.into_inner(),
    }
}

/// Puts what the threads find back in the files' order.
struct InOrder<F> {
    /// The chunk handed on next.
    next: usize,
    waiting: BTreeMap<usize, Vec<Found>>,
    /// Lines handed on.
    lines: usize,
    cut: bool,
    found: F,
}

impl<F: FnMut(Vec<Found>)> InOrder<F> {
    fn take(&mut self, chunk: usize, files: Vec<Found>) {
        self.waiting.insert(chunk, files);
        let mut ready = Vec::new();
        while let Some(files) = self.waiting.remove(&self.next) {
            self.next += 1;
            for mut file in files {
                let room = LIMIT - self.lines;
                if file.lines.len() > room {
                    self.cut = true;
                    file.lines.truncate(room);
                }
                self.lines += file.lines.len();
                if !file.lines.is_empty() {
                    ready.push(file);
                }
            }
        }
        if !ready.is_empty() {
            (self.found)(ready);
        }
    }
}

/// Runs below the app's own threads.
fn lower_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: changes only the calling thread's QoS class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
    #[cfg(target_os = "linux")]
    // SAFETY: on Linux, process 0 is the calling thread alone.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
}

/// A file's reads, which fail once the search is to stop.
struct Stoppable<'a>(File, &'a AtomicBool);

impl Read for Stoppable<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.1.load(Ordering::Relaxed) {
            // `Interrupted` would be tried again.
            true => Err(io::ErrorKind::Other.into()),
            false => self.0.read(buf),
        }
    }
}

/// Opens the regular file at `path`; nothing for a link, a folder or a
/// file that is gone.
fn open(path: &Path) -> io::Result<Option<(File, Stamp)>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    // Neither following a link nor waiting on a pipe.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Ok(None);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    let stamp = Stamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    };
    Ok(meta.is_file().then_some((file, stamp)))
}

/// The first `room` lines of a file that match, and whether all of it that
/// was wanted could be read.
fn search_file(
    searcher: &mut Searcher,
    root: &Path,
    path: &str,
    pattern: &Pattern,
    room: usize,
    stop: &AtomicBool,
) -> (Option<Found>, bool) {
    let (file, stamp) = match open(&root.join(path)) {
        Ok(Some(opened)) => opened,
        Ok(None) => return (None, true),
        Err(_) => return (None, false),
    };
    let mut lines = Lines {
        pattern,
        room,
        found: Vec::new(),
        binary: false,
    };
    let whole = searcher
        .search_reader(&pattern.0, Stoppable(file, stop), &mut lines)
        .is_ok();
    if lines.binary {
        return (None, true);
    }
    let found = (!lines.found.is_empty()).then(|| Found {
        path: path.to_owned(),
        stamp,
        lines: lines.found,
    });
    (found, whole)
}

/// Keeps the lines a file's search finds.
struct Lines<'a> {
    pattern: &'a Pattern,
    room: usize,
    found: Vec<Line>,
    binary: bool,
}

impl Sink for &mut Lines<'_> {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, m: &SinkMatch<'_>) -> io::Result<bool> {
        let line = trimmed(m.bytes());
        let indent = line.iter().take_while(|b| b.is_ascii_whitespace()).count();
        let first = (self.pattern.matches(line, line.len()).first()).map_or(indent, |m| m.start);
        let start = from(line, indent, first);
        let (text, hits) = shown(line, start, self.pattern);
        self.found.push(Line {
            number: m.line_number().unwrap_or(1).try_into().unwrap_or(u32::MAX),
            offset: m.absolute_byte_offset(),
            told: Told::by(line, line.len() as u64),
            text,
            hits,
        });
        Ok(self.found.len() < self.room)
    }

    fn finish(&mut self, _: &Searcher, end: &SinkFinish) -> io::Result<()> {
        self.binary = end.binary_byte_offset().is_some();
        Ok(())
    }
}

/// `line` without its end.
fn trimmed(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Where a line is shown from: `start`, or shortly before a match at `at`
/// far from it.
fn from(line: &[u8], start: usize, at: usize) -> usize {
    match at > start + FAR {
        true => boundary(line, at - BEFORE),
        false => start.min(at),
    }
}

/// `at`, or the next byte that starts a character.
fn boundary(line: &[u8], at: usize) -> usize {
    let rest = line[at.min(line.len())..].iter();
    at + rest.take_while(|b| **b & 0xc0 == 0x80).count()
}

/// What is shown of `line` from byte `start` on, and its characters that
/// match, by index.
fn shown(line: &[u8], start: usize, pattern: &Pattern) -> (String, Vec<usize>) {
    let end = boundary(line, line.len().min(start + SHOWN));
    let mut text = String::new();
    let mut chars = 0;
    let mut hits = Vec::new();
    let mut add = |part: &[u8], hit: bool| {
        for c in String::from_utf8_lossy(part).chars() {
            let (c, n) = match c {
                '\t' => (' ', 4),
                c if c.is_control() => ('\u{fffd}', 1),
                c => (c, 1),
            };
            for _ in 0..n {
                text.push(c);
                if hit {
                    hits.push(chars);
                }
                chars += 1;
            }
        }
    };
    if start > 0 && !line[..start].iter().all(u8::is_ascii_whitespace) {
        add("…".as_bytes(), false);
    }
    let mut at = start;
    for m in pattern.matches(line, end) {
        let (from, to) = (m.start.clamp(at, end), m.end.clamp(at, end));
        add(&line[at..from], false);
        add(&line[from..to], true);
        at = to;
    }
    add(&line[at..end], false);
    if end < line.len() {
        add("…".as_bytes(), false);
    }
    (text, hits)
}

/// Where a line found is now.
#[derive(Clone, Debug, PartialEq)]
pub enum Now {
    /// At this line, which is another than found if the file changed.
    At(u32),
    /// The file changed and no line of it reads the same.
    Gone,
    /// The file itself is gone or can't be read.
    NoFile,
}

/// A line of a file and those around it, to show.
#[derive(Clone, Debug, PartialEq)]
pub struct Context {
    /// The first line's number.
    pub first: u32,
    pub lines: Vec<(String, Vec<usize>)>,
    /// The line found, by index.
    pub at: usize,
}

/// Looks up where `line`, found in the file at `path`, is now: where it
/// was unless the file changed, else the nearest line that reads the same.
pub fn now(path: &Path, stamp: Stamp, line: &Line) -> Now {
    match locate(path, stamp, line) {
        Ok(Some((_, number, _))) => Now::At(number),
        Ok(None) => Now::Gone,
        Err(_) => Now::NoFile,
    }
}

fn locate(path: &Path, stamp: Stamp, line: &Line) -> io::Result<Option<(File, u32, u64)>> {
    let (file, stamp_now) = open(path)?.ok_or(io::ErrorKind::NotFound)?;
    if stamp_now == stamp {
        return Ok(Some((file, line.number, line.offset)));
    }
    let mut reader = BufReader::with_capacity(AROUND, file);
    let mut best: Option<(u32, u64)> = None;
    let (mut number, mut offset) = (1u32, 0u64);
    // A line's start and its length, however long it is.
    let mut start = Vec::new();
    let (mut len, mut last) = (0u64, 0u8);
    loop {
        let read = reader.fill_buf()?;
        let end = memchr::memchr(b'\n', read);
        let part = &read[..end.unwrap_or(read.len())];
        start.extend_from_slice(&part[..part.len().min(TOLD_BY + 1 - start.len())]);
        len += part.len() as u64;
        last = part.last().copied().unwrap_or(last);
        let (used, done) = (part.len() + usize::from(end.is_some()), read.is_empty());
        reader.consume(used);
        if end.is_none() && !done {
            continue;
        }
        let text = len - u64::from(last == b'\r');
        start.truncate(text.min(start.len() as u64) as usize);
        if Told::by(&start, text) == line.told {
            if best.is_none_or(|(b, _)| number.abs_diff(line.number) < b.abs_diff(line.number)) {
                best = Some((number, offset));
            }
            if number >= line.number {
                break;
            }
        }
        if done {
            break;
        }
        offset += len + 1;
        number = number.saturating_add(1);
        start.clear();
        (len, last) = (0, 0);
    }
    Ok(best.map(|(number, offset)| (reader.into_inner(), number, offset)))
}

/// `line`, found in the file at `path`, with up to `before` lines above it
/// and `after` below, as they are now; or [`Now::Gone`] or
/// [`Now::NoFile`].
pub fn context(
    path: &Path,
    stamp: Stamp,
    line: &Line,
    pattern: &Pattern,
    before: usize,
    after: usize,
) -> Result<Context, Now> {
    let (mut file, number, offset) = match locate(path, stamp, line) {
        Ok(Some(at)) => at,
        Ok(None) => return Err(Now::Gone),
        Err(_) => return Err(Now::NoFile),
    };
    let ahead = offset.min(AROUND as u64) as usize;
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(offset - ahead as u64))
        .and_then(|_| file.take((ahead + AROUND) as u64).read_to_end(&mut bytes))
        .map_err(|_| Now::NoFile)?;
    let (above, rest) = bytes.split_at(ahead.min(bytes.len()));
    let mut lines: Vec<&[u8]> = (above.strip_suffix(b"\n").filter(|_| offset > 0))
        .map(|above| above.rsplit(|b| *b == b'\n').take(before).collect())
        .unwrap_or_default();
    lines.reverse();
    let at = lines.len();
    let ends_file = rest.ends_with(b"\n");
    let below = rest.split(|b| *b == b'\n').take(after + 1);
    lines.extend(below);
    if ends_file && lines.len() <= at + after && lines.len() > at + 1 {
        lines.pop();
    }
    let chosen = trimmed(lines.get(at).copied().unwrap_or_default());
    let first = pattern.matches(chosen, chosen.len());
    // Every line is cut alike, so that they stay under one another.
    let cut = from(chosen, 0, first.first().map_or(0, |m| m.start));
    let shown = (lines.iter()).map(|line| {
        let line = trimmed(line);
        shown(line, boundary(line, cut.min(line.len())), pattern)
    });
    Ok(Context {
        first: number - at as u32,
        lines: shown.collect(),
        at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(files: &[(&str, &[u8])]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn run(
        root: &Path,
        files: &[&str],
        text: &str,
        options: Options,
        within: &str,
    ) -> (Vec<Found>, Ended) {
        let mut all = Vec::new();
        let ended = search(
            root,
            files,
            &Pattern::new(text, options).unwrap(),
            &Within::new(within).unwrap(),
            &AtomicBool::new(false),
            |found| all.extend(found),
        );
        (all, ended)
    }

    /// Each line found, as `path:number:text`.
    fn told(found: &[Found]) -> Vec<String> {
        (found.iter())
            .flat_map(|f| {
                f.lines
                    .iter()
                    .map(|l| format!("{}:{}:{}", f.path, l.number, l.text))
            })
            .collect()
    }

    #[test]
    fn each_option_changes_what_matches() {
        let text = b"\tThe cat\nconcat(a)\nCAT\r\ncart\n";
        let dir = folder(&[("a.txt", text)]);
        let on = |case, word, regex| Options { case, word, regex };
        for (query, options, numbers) in [
            ("cat", on(false, false, false), &[1, 2, 3][..]),
            ("cat", on(true, false, false), &[1, 2]),
            ("cat", on(false, true, false), &[1, 3]),
            ("cat", on(true, true, false), &[1]),
            ("ca.?t$", on(false, false, true), &[1, 3, 4]),
            ("ca.t", on(false, false, false), &[]),
            ("(a)", on(false, false, false), &[2]),
        ] {
            let (found, _) = run(dir.path(), &["a.txt"], query, options, "");
            let lines: Vec<u32> = (found.iter())
                .flat_map(|f| f.lines.iter().map(|l| l.number))
                .collect();
            assert_eq!(lines, numbers, "{query} {options:?}");
        }
        let (found, _) = run(dir.path(), &["a.txt"], "cat", Options::default(), "");
        assert_eq!(found[0].lines[0].text, "The cat");
        assert_eq!(found[0].lines[0].hits, [4, 5, 6]);
    }

    #[test]
    fn a_broken_pattern_says_why() {
        let regex = Options {
            regex: true,
            ..Options::default()
        };
        assert_eq!(Pattern::new("foo(", regex).unwrap_err(), "unclosed group");
        assert!(Pattern::new("foo(", Options::default()).is_ok());
        assert!(Within::new("src/[a").is_err());
        assert!(Pattern::new(r"(\w{500}){500}", regex).is_err());
    }

    #[test]
    fn paths_limit_the_files() {
        let files = ["README.md", "app/src/a.rs", "app/tests/b.rs", "src/c.ts"];
        for (text, wanted) in [
            ("", &files[..]),
            ("src", &["app/src/a.rs", "src/c.ts"]),
            ("/src", &["src/c.ts"]),
            ("*.rs", &["app/src/a.rs", "app/tests/b.rs"]),
            ("*.{rs,ts}, !tests", &["app/src/a.rs", "src/c.ts"]),
            ("app/src/", &["app/src/a.rs"]),
            ("!*.md, !app", &["src/c.ts"]),
            ("readme.md", &["README.md"]),
            (" , ", &files),
        ] {
            let within = Within::new(text).unwrap();
            let kept: Vec<&str> = files.into_iter().filter(|f| within.has(f)).collect();
            assert_eq!(kept, wanted, "{text}");
        }
    }

    #[test]
    fn binary_files_folders_and_missing_ones_are_left_out() {
        let mut late = b"cat\n".to_vec();
        late.extend(b"dog\n".repeat(50_000));
        late.push(0);
        let dir = folder(&[
            ("a.bin", b"cat\0cat\n"),
            ("late.bin", &late),
            ("latin.txt", b"caf\xe9 cat\n"),
        ]);
        let files = ["", "a.bin", "gone.txt", "late.bin", "latin.txt", "sub/"];
        let (found, ended) = run(dir.path(), &files, "cat", Options::default(), "");
        assert_eq!(told(&found), ["latin.txt:1:caf\u{fffd} cat"]);
        assert_eq!(ended, Ended::default());
    }

    #[test]
    fn results_keep_the_files_order_and_are_cut_at_the_limit() {
        let names: Vec<String> = (0..300).map(|i| format!("{i:03}.txt")).collect();
        let text = b"a line\n".repeat(10);
        let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &text[..])).collect();
        let dir = folder(&files);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let (found, ended) = run(dir.path(), &names, "line", Options::default(), "");
        let lines: usize = found.iter().map(|f| f.lines.len()).sum();
        assert_eq!((lines, ended.cut), (LIMIT, true));
        assert!(
            found
                .iter()
                .map(|f| f.path.as_str())
                .eq(names[..200].iter().copied())
        );
        // Exactly the limit isn't cut.
        let (_, ended) = run(dir.path(), &names[..200], "line", Options::default(), "");
        assert!(!ended.cut);
    }

    #[test]
    fn a_stopped_search_reads_no_further() {
        let dir = folder(&[("a.txt", b"cat\n")]);
        let ended = search(
            dir.path(),
            &["a.txt"],
            &Pattern::new("cat", Options::default()).unwrap(),
            &Within::new("").unwrap(),
            &AtomicBool::new(true),
            |_| panic!("found something"),
        );
        assert_eq!(ended, Ended::default());
    }

    #[test]
    fn long_lines_show_the_part_that_matches() {
        let long = format!("x\n{}é cat {}\n", "é".repeat(5_000), "y".repeat(90_000));
        let too_long = format!("cat\n{}\ncat\n", "z".repeat(LONGEST + 1));
        let dir = folder(&[("a", long.as_bytes()), ("b", too_long.as_bytes())]);
        let (found, ended) = run(dir.path(), &["a", "b"], "cat", Options::default(), "");
        let line = &found[0].lines[0];
        assert!(line.text.starts_with("…é") && line.text.ends_with("y…"));
        assert!(line.text.len() < SHOWN + 20);
        let hit: String = (line.hits.iter())
            .map(|i| line.text.chars().nth(*i).unwrap())
            .collect();
        assert_eq!(hit, "cat");
        assert_eq!((found[1].lines.len(), ended.unread), (1, 1));
    }

    #[test]
    fn a_line_is_followed_through_changes() {
        let dir = folder(&[("a", b"one\ntwo\ncat\r\nfour\nfive\n")]);
        let path = dir.path().join("a");
        let pattern = Pattern::new("cat", Options::default()).unwrap();
        let (found, _) = run(dir.path(), &["a"], "cat", Options::default(), "");
        let (stamp, line) = (found[0].stamp, &found[0].lines[0]);
        let around = |before, after| {
            context(&path, stamp, line, &pattern, before, after).map(|c| {
                let lines: Vec<String> = c.lines.into_iter().map(|(text, _)| text).collect();
                (c.first, c.at, lines.join("|"))
            })
        };
        assert_eq!(now(&path, stamp, line), Now::At(3));
        assert_eq!(around(1, 1), Ok((2, 1, "two|cat|four".into())));
        assert_eq!(around(9, 9), Ok((1, 2, "one|two|cat|four|five".into())));

        std::fs::write(&path, "cat\n0\none\ntwo\nx\ncat\nfour").unwrap();
        assert_eq!(now(&path, stamp, line), Now::At(1));
        std::fs::write(&path, "0\none\ntwo\ncat\nfour").unwrap();
        assert_eq!(now(&path, stamp, line), Now::At(4));
        assert_eq!(around(1, 5), Ok((3, 1, "two|cat|four".into())));
        std::fs::write(&path, "one\ntwo\ncats\n").unwrap();
        assert_eq!(now(&path, stamp, line), Now::Gone);
        assert_eq!(around(1, 1), Err(Now::Gone));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(now(&path, stamp, line), Now::NoFile);
    }
}
