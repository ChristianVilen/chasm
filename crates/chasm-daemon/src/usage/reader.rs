//! Reads what was used into `usage.sqlite`, and counts chats' usage
//! ([`crate::spent`]) that nothing has counted yet.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use chasm_history::cursor::{self, Lines, Plan, Stat};
use chasm_history::usage::{self, State};
use chasm_history::{Harness, Source};
use chasm_model::{PlanSpan, PlanWindow, RunSeq, parse_time};
use chasm_protocol::UsageReading;
use chasm_run::lines::{LineSplitter, Record};
use chasm_run::session_dir::{CHILD, ChildInfo, OUT};
use memchr::memmem;
use rusqlite::{Connection, OptionalExtension};

use super::store;
use super::{Flags, KEEP_MS, Msg};
use crate::Shared;
use crate::source::RunSource;

/// How often it all is looked over while nobody asks: often enough that no
/// harness deletes a log unread.
const INTERVAL: Duration = Duration::from_secs(3600);
/// How long to wait for the history before looking whether it is ready.
const WAIT: Duration = Duration::from_secs(1);
/// The least time between two passes.
const MIN_GAP: Duration = Duration::from_secs(5);
/// How far back limit reports are read out of runs: this week's and the
/// last's.
const LIMITS_BACK_MS: i64 = 15 * 86_400_000;
/// The fact set once a pass went over everything.
const READ_ALL: &str = "read_all";
/// The fact set once the runs' earlier limit reports are read.
const READ_LIMITS: &str = "read_limits";

pub(super) struct Reader {
    pub shared: Weak<Shared>,
    pub flags: Arc<Flags>,
    pub inbox: Receiver<Msg>,
    pub db: Connection,
}

/// Why a pass ended early.
pub(super) enum Halt {
    /// chasmd is going away.
    Stop,
    Failed(String),
}

impl From<rusqlite::Error> for Halt {
    fn from(e: rusqlite::Error) -> Self {
        Self::Failed(e.to_string())
    }
}

impl Reader {
    pub fn run(mut self) {
        crate::history::lower_priority();
        let read_all = store::fact(&self.db, READ_ALL).ok().flatten().is_some();
        *self.flags.reading.lock().unwrap() = (!read_all).then(UsageReading::default);
        // Until the history is read, which has the same disk to itself, and
        // knows the sessions' titles and profiles then.
        while !self.shared.upgrade().is_some_and(|s| s.history.settled()) {
            if !self.wait(WAIT) || self.shared.strong_count() == 0 {
                return;
            }
        }
        loop {
            let started = Instant::now();
            match self.pass() {
                Ok(()) => {}
                Err(Halt::Stop) => return,
                Err(Halt::Failed(e)) => eprintln!("chasmd: cannot read what agents used: {e}"),
            }
            if self.flags.reading.lock().unwrap().take().is_some() {
                eprintln!("chasmd: read what agents used in {:.1?}", started.elapsed());
            }
            let next = Instant::now() + INTERVAL;
            // A pass asked for before this one began is this one.
            while !self.flags.asked() && Instant::now() < next {
                if !self.wait(next.saturating_duration_since(Instant::now())) {
                    return;
                }
            }
            while started.elapsed() < MIN_GAP {
                if !self.wait(MIN_GAP.saturating_sub(started.elapsed())) {
                    return;
                }
            }
        }
    }

    /// Takes one message, waiting for it at most `timeout`; `false` once
    /// chasmd is going away.
    fn wait(&mut self, timeout: Duration) -> bool {
        match self.inbox.recv_timeout(timeout) {
            Ok(msg) => self.take(msg),
            Err(RecvTimeoutError::Timeout) => true,
            Err(RecvTimeoutError::Disconnected) => false,
        }
    }

    fn take(&mut self, msg: Msg) -> bool {
        let done = match msg {
            Msg::Stop => return false,
            Msg::Look => Ok(()),
            Msg::Limit {
                profile,
                harness,
                usage,
            } => (|| {
                for w in &usage.windows {
                    self.limit(&profile, harness, w, usage.at_ms)?;
                }
                Ok(())
            })(),
            Msg::Forget { harness, native_id } => (self.db)
                .execute(
                    "UPDATE sessions SET title = '', cwd = '' \
                     WHERE harness = ?1 AND native_id = ?2",
                    [harness.as_str(), &native_id],
                )
                .map(drop),
        };
        if let Err(e) = done {
            eprintln!("chasmd: cannot keep what agents used: {e}");
        }
        true
    }

    /// Takes what was sent meanwhile.
    fn attend(&mut self) -> Result<(), Halt> {
        while let Ok(msg) = self.inbox.try_recv() {
            if !self.take(msg) {
                return Err(Halt::Stop);
            }
        }
        Ok(())
    }

    fn limit(
        &self,
        profile: &str,
        harness: Harness,
        window: &PlanWindow,
        at_ms: i64,
    ) -> store::Result<()> {
        match (window.span, &window.group, window.resets_at_ms) {
            (PlanSpan::SevenDays, None, Some(resets)) => {
                store::limit(&self.db, profile, harness, resets, window.used_pct, at_ms)
            }
            _ => Ok(()),
        }
    }

    fn progress(&self, done: usize, total: usize) {
        if let Some(reading) = &mut *self.flags.reading.lock().unwrap() {
            *reading = UsageReading {
                done: done as u32,
                total: total as u32,
            };
        }
    }

    /// Reads all that was written since the last pass.
    fn pass(&mut self) -> Result<(), Halt> {
        let shared = self.shared.upgrade().ok_or(Halt::Stop)?;
        let since = crate::now_ms() - KEEP_MS;
        let source = shared.engine().source().clone();
        let chasm = shared.paths.data_dir.join(crate::db::DB_FILE);
        let history = shared.paths.data_dir.join(chasm_history::index::INDEX_FILE);
        let stores = shared.history.stores();
        drop(shared);

        let adapters = chasm_history::adapters_with(stores.clone());
        let read = store::files(&self.db)?;
        let logs = changed(usage::logs(&adapters, &stores), &read, since);
        let chasm = Connection::open(chasm)?;
        chasm.busy_timeout(Duration::from_secs(5))?;
        let chats = chats(&chasm, &source, since)?;

        let total = chats.iter().filter(|c| c.stale).count() + logs.len();
        let mut done = 0;
        self.progress(done, total);
        // The chats first, which show with or without their logs.
        self.runs(&chats, &source)?;
        for chat in chats.iter().filter(|c| c.stale) {
            self.attend()?;
            if let Err(e) = crate::spent::count(&chasm, &source, &chat.session) {
                eprintln!(
                    "chasmd: session {}: cannot count its usage: {e}",
                    chat.session
                );
            }
            done += 1;
            self.progress(done, total);
        }
        if store::fact(&self.db, READ_LIMITS)?.is_none() {
            self.limits(&chats, &source)?;
            store::set_fact(&self.db, READ_LIMITS, 1)?;
        }
        for (source, stat) in &logs {
            self.attend()?;
            // One that can't be read now may be on the next pass.
            let _ = self.log(source, stat, &read, since)?;
            done += 1;
            self.progress(done, total);
        }
        if let Some(root) = chasm_history::agy::root() {
            store::parents(&self.db, Harness::Agy, &usage::agy_parents(&root))?;
        }
        for path in adapters.iter().filter_map(|a| a.database()) {
            self.database(path, since)?;
        }
        self.describe(&history)?;
        store::prune(&self.db, since)?;
        store::set_fact(&self.db, READ_ALL, 1)?;
        Ok(())
    }

    /// Reads on in one log. The inner error is the log's.
    pub(super) fn log(
        &mut self,
        source: &Source,
        stat: &Stat,
        read: &HashMap<String, (cursor::Cursor, State)>,
        since: i64,
    ) -> Result<std::io::Result<()>, Halt> {
        let path = chasm_core::os::path_key(&source.path).into_owned();
        let prev = read.get(&path);
        let lines = Lines {
            path: &source.path,
            compressed: source.compressed,
            // Reading one again counts nothing twice.
            rewrites_in_place: false,
        };
        let prev_cursor = prev.map(|(c, _)| c);
        let plan = match cursor::plan_lines(&lines, stat, prev_cursor) {
            Ok(plan) => plan,
            Err(e) => return Ok(Err(e)),
        };
        let mut state = match (plan, prev) {
            (Plan::Append, Some((_, state))) => state.clone(),
            _ => State::default(),
        };
        let mut calls = HashMap::new();
        let cursor = cursor::read_lines(&lines, stat, plan, prev_cursor, &mut |line, _| {
            if let Some(call) = usage::line(source, line, &mut state)
                && call.at_ms >= since
            {
                // The parts of one reply are lines after each other.
                match calls.entry(call.key) {
                    std::collections::hash_map::Entry::Vacant(e) => drop(e.insert(call)),
                    std::collections::hash_map::Entry::Occupied(mut e) => {
                        if call.tokens.output >= e.get().tokens.output {
                            e.insert(call);
                        }
                    }
                }
            }
        });
        let cursor = match cursor {
            Ok(cursor) => cursor,
            Err(e) => return Ok(Err(e)),
        };
        let native = source.native_id.as_deref().unwrap_or_default();
        let tx = self.db.transaction()?;
        if !calls.is_empty() {
            let cwd = state.cwd.as_deref().map(chasm_history::canonical_dir);
            let session = store::session(
                &tx,
                source.harness,
                native,
                state.parent.as_deref(),
                cwd.as_deref(),
            )?;
            for call in calls.values() {
                store::add(&tx, session, call)?;
            }
        }
        store::save_file(&tx, &path, &cursor, &state)?;
        tx.commit()?;
        Ok(Ok(()))
    }

    /// Reads the calls OpenCode's database at `path` got since the last pass.
    fn database(&mut self, path: &Path, since: i64) -> Result<(), Halt> {
        const READ_TO: &str = "opencode_ms";
        /// A message is written before its tokens are known.
        const AGAIN_MS: i64 = 86_400_000;
        if !path.exists() {
            return Ok(());
        }
        let from = store::fact(&self.db, READ_TO)?.map_or(since, |to| (to - AGAIN_MS).max(since));
        let mut latest = from;
        let tx = self.db.transaction()?;
        let mut kept = Ok(());
        let read = usage::opencode(path, from, &mut |session, call| {
            latest = latest.max(call.at_ms);
            if kept.is_ok() {
                kept = store::session(
                    &tx,
                    Harness::OpenCode,
                    &session.native_id,
                    session.parent.as_deref(),
                    Some(&session.cwd),
                )
                .and_then(|id| store::add(&tx, id, &call));
            }
        });
        kept?;
        // A database that is busy or of another version is left for later.
        if read.is_ok() {
            store::set_fact(&tx, READ_TO, latest)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Notes when `chats`' runs started.
    fn runs(&mut self, chats: &[Chat], source: &RunSource) -> Result<(), Halt> {
        let known: HashSet<(String, u32)> = (self.db)
            .prepare("SELECT session_id, run FROM runs")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<store::Result<_>>()?;
        let tx = self.db.transaction()?;
        for chat in chats {
            for run in &chat.runs {
                if known.contains(&(chat.session.clone(), run.0)) {
                    continue;
                }
                let dir = source.dir(&chat.session, *run);
                let child = chasm_run::session_dir::read_json::<ChildInfo>(&dir, CHILD);
                if let Ok(Some(child)) = child
                    && child.start_us > 0
                {
                    tx.execute(
                        "INSERT OR IGNORE INTO runs (session_id, run, started_ms) \
                         VALUES (?1, ?2, ?3)",
                        rusqlite::params![chat.session, run.0, (child.start_us / 1000) as i64],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Reads how full Claude's weekly limit was when its runs of late
    /// reported it.
    fn limits(&mut self, chats: &[Chat], source: &RunSource) -> Result<(), Halt> {
        let since = crate::now_ms() - LIMITS_BACK_MS;
        for chat in chats.iter().filter(|c| c.harness == Harness::Claude) {
            self.attend()?;
            for run in &chat.runs {
                if written_ms(&source.dir(&chat.session, *run).join(OUT)) < since {
                    continue;
                }
                let mut found = Vec::new();
                let mut lines = LineSplitter::at(0);
                let _ = source.read_out(&chat.session, *run, 0, None, &mut |_, chunk| {
                    lines.push(chunk, |_, record| {
                        if let Record::Line(line) = record
                            && memmem::find(line, b"\"rate_limit_event\"").is_some()
                        {
                            found.extend(limit_report(line));
                        }
                    });
                    Ok(())
                });
                for (at_ms, windows) in found {
                    for w in windows.iter().filter(|_| at_ms >= since) {
                        self.limit(&chat.profile, Harness::Claude, w, at_ms)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Takes sessions' titles, directories and profiles from the history. One
    /// it no longer has keeps its last.
    fn describe(&mut self, history: &Path) -> Result<(), Halt> {
        let index = Connection::open_with_flags(
            history,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        index.busy_timeout(Duration::from_secs(1))?;
        let mut find = index.prepare(
            "SELECT title, cwd, profile_id FROM sessions WHERE harness = ?1 AND native_id = ?2",
        )?;
        let tx = self.db.transaction()?;
        {
            let mut stmt = tx.prepare("SELECT id, harness, native_id FROM sessions")?;
            let mut update = tx.prepare(
                "UPDATE sessions SET title = ?2, cwd = CASE ?3 WHEN '' THEN cwd ELSE ?3 END, \
                 profile_id = coalesce(?4, profile_id) \
                 WHERE id = ?1 AND (title != ?2 OR (?3 != '' AND cwd != ?3) \
                   OR (?4 IS NOT NULL AND profile_id IS NOT ?4))",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let (id, harness, native): (i64, String, String) =
                    (r.get(0)?, r.get(1)?, r.get(2)?);
                let found: Option<(String, String, Option<String>)> = find
                    .query_row([harness, native], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .optional()?;
                if let Some((title, cwd, profile)) = found {
                    update.execute(rusqlite::params![id, title, cwd, profile])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
}

/// When a line reporting limits was written, and what it reports.
fn limit_report(line: &[u8]) -> Option<(i64, Vec<PlanWindow>)> {
    let line: serde_json::Value = serde_json::from_slice(line).ok()?;
    if line["type"] != "rate_limit_event" {
        return None;
    }
    let at = parse_time(line["written_at"].as_str()?)?;
    Some((at, chasm_claude::plan_windows(&line["rate_limit_info"])))
}

fn written_ms(path: &Path) -> i64 {
    Stat::of(path).map_or(i64::MIN, |s| s.mtime_ns / 1_000_000)
}

/// Those of `logs` written since `since` that aren't as they were `read`,
/// latest first.
fn changed(
    logs: Vec<Source>,
    read: &HashMap<String, (cursor::Cursor, State)>,
    since: i64,
) -> Vec<(Source, Stat)> {
    let mut out: Vec<(Source, Stat)> = (logs.into_iter())
        .filter_map(|source| {
            let stat = Stat::of(&source.path).ok()?;
            let now = (stat.dev, stat.ino, stat.size, stat.mtime_ns);
            let same = read
                .get(&*chasm_core::os::path_key(&source.path))
                .is_some_and(|(c, _)| (c.dev, c.ino, c.size, c.mtime_ns) == now);
            (!same && stat.mtime_ns / 1_000_000 >= since).then_some((source, stat))
        })
        .collect();
    out.sort_by_key(|(_, stat)| std::cmp::Reverse(stat.mtime_ns));
    out
}

/// A chasm session with something written since a time.
struct Chat {
    session: String,
    profile: String,
    harness: Harness,
    runs: Vec<RunSeq>,
    /// Its usage isn't counted to its end.
    stale: bool,
    written_ms: i64,
}

/// The chasm sessions whose runs wrote something since `since`, latest
/// first.
fn chats(chasm: &Connection, source: &RunSource, since: i64) -> Result<Vec<Chat>, Halt> {
    let mut stmt = chasm.prepare(
        "SELECT s.session_id, s.profile_id, s.harness, r.run, r.out_offset \
         FROM sessions s LEFT JOIN chat_usage_read r USING (session_id)",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let (session, harness): (String, String) = (r.get(0)?, r.get(2)?);
        let Some(harness) = Harness::parse(&harness) else {
            continue;
        };
        let runs = source.runs(&session).unwrap_or_default();
        let Some(last) = runs.last() else {
            continue;
        };
        let end: PathBuf = source.dir(&session, *last).join(OUT);
        let Ok(stat) = Stat::of(&end) else {
            continue;
        };
        let written_ms = stat.mtime_ns / 1_000_000;
        if written_ms < since {
            continue;
        }
        let counted: Option<(u32, i64)> = (r.get::<_, Option<u32>>(3)?).zip(r.get(4)?);
        out.push(Chat {
            stale: counted != Some((last.0, stat.size as i64)),
            profile: r.get(1)?,
            session,
            harness,
            runs,
            written_ms,
        });
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.written_ms));
    Ok(out)
}
