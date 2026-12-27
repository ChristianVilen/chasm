//! Reads what was used into `usage.sqlite`, and counts chats' usage
//! ([`crate::spent`]) that nothing has counted yet.
//!
//! The first pass goes as far back as the logs do, which may take minutes:
//! the latest first, so that what was used of late is right early. Each log
//! is kept with how far it is read, so the next chasmd goes on from there.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use chasm_history::adapters::Stores;
use chasm_history::cursor::{self, Lines, Plan, Stat};
use chasm_history::usage::{self, State};
use chasm_history::{Harness, Source};
use chasm_model::{PlanSpan, PlanWindow, RunSeq, parse_time};
use chasm_protocol::UsageReading;
use chasm_run::lines::{LineSplitter, Record};
use chasm_run::session_dir::{CHILD, ChildInfo};
use memchr::memmem;
use rusqlite::{Connection, OptionalExtension};

use super::prices::Prices;
use super::{Flags, Msg, store, totals};
use crate::Shared;
use crate::source::RunSource;
use crate::spool::{self, OutStat};

/// How often it all is looked over while nobody asks: often enough that no
/// harness deletes a log unread.
const INTERVAL: Duration = Duration::from_secs(3600);
/// How long to wait for the history before looking whether it is ready.
const WAIT: Duration = Duration::from_secs(1);
/// The least time between two passes.
const MIN_GAP: Duration = Duration::from_secs(5);
/// How often what is read so far is named and totalled in a pass.
const STEP: Duration = Duration::from_secs(10);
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
    pub prices: Arc<Mutex<Arc<Prices>>>,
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
                Ok(()) => {
                    if self.flags.reading.lock().unwrap().take().is_some() {
                        eprintln!("chasmd: read what agents used in {:.1?}", started.elapsed());
                    }
                }
                Err(Halt::Stop) => return,
                Err(Halt::Failed(e)) => eprintln!("chasmd: cannot read what agents used: {e}"),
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
        let done: store::Result<()> = match msg {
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
        let source = shared.engine().source().clone();
        let chasm = shared.paths.data_dir.join(crate::db::DB_FILE);
        let history = shared.paths.data_dir.join(chasm_history::index::INDEX_FILE);
        let stores = shared.history.stores();
        drop(shared);
        self.read(&source, &chasm, &history, stores)
    }

    /// Reads the logs in `stores` and the runs in `source`; `chasm` and
    /// `history` are the databases.
    pub(super) fn read(
        &mut self,
        source: &RunSource,
        chasm: &Path,
        history: &Path,
        stores: Stores,
    ) -> Result<(), Halt> {
        let adapters = chasm_history::adapters_with(stores.clone());
        let read = store::files(&self.db)?;
        let logs = changed(usage::logs(&adapters, &stores), &read);
        let chasm = Connection::open(chasm)?;
        chasm.busy_timeout(Duration::from_secs(5))?;
        let chats = chats(&chasm, source)?;

        let total = chats.iter().filter(|c| c.stale).count() + logs.len();
        let mut done = 0;
        self.progress(done, total);
        // The chats first, which show with or without their logs.
        for chat in &chats {
            runs(&mut self.db, source, &chat.session, &chat.runs)?;
        }
        for chat in chats.iter().filter(|c| c.stale) {
            self.attend()?;
            if let Err(e) = crate::spent::count(&chasm, source, &chat.session) {
                eprintln!(
                    "chasmd: session {}: cannot count its usage: {e}",
                    chat.session
                );
            }
            done += 1;
            self.progress(done, total);
        }
        if store::fact(&self.db, READ_LIMITS)?.is_none() {
            self.limits(&chats, source)?;
            store::set_fact(&self.db, READ_LIMITS, 1)?;
        }
        for path in adapters.iter().filter_map(|a| a.database()) {
            self.database(path)?;
        }
        let mut stepped = Instant::now();
        for (log_source, stat) in &logs {
            self.attend()?;
            if stepped.elapsed() > STEP {
                describe(&mut self.db, history, None)?;
                // The logs to come end before this one.
                self.total(&chasm, stat.mtime_ns / 1_000_000)?;
                stepped = Instant::now();
            }
            // One that can't be read now may be on the next pass.
            let _ = log(&mut self.db, log_source, stat, &read)?;
            done += 1;
            self.progress(done, total);
        }
        store::parents(&self.db, Harness::Agy, &agy_parents())?;
        describe(&mut self.db, history, None)?;
        self.total(&chasm, i64::MIN)?;
        store::set_fact(&self.db, READ_ALL, 1)?;
        Ok(())
    }

    fn total(&mut self, chasm: &Connection, after_ms: i64) -> store::Result<()> {
        let prices = self.prices.lock().unwrap().clone();
        totals::update(&mut self.db, chasm, &prices, after_ms, crate::now_ms())
    }

    /// Reads the calls OpenCode's database at `path` got since the last pass.
    pub(super) fn database(&mut self, path: &Path) -> Result<(), Halt> {
        const READ_TO: &str = "opencode_ms";
        /// A message is written before its tokens are known.
        const AGAIN_MS: i64 = 86_400_000;
        if !path.exists() {
            return Ok(());
        }
        let from = store::fact(&self.db, READ_TO)?.map_or(0, |to| to - AGAIN_MS);
        // Read first: a deletion may be waiting to write.
        let mut found = Vec::new();
        let read = usage::opencode(path, from, &mut |session, call| {
            found.push((session.clone(), call));
        });
        let mut latest = from;
        let tx = self.db.transaction()?;
        for (session, call) in &found {
            latest = latest.max(call.at_ms);
            let of = store::Of {
                harness: Harness::OpenCode,
                native_id: &session.native_id,
                parent: session.parent.as_deref(),
                cwd: Some(&session.cwd),
                born_ms: session.created_ms,
            };
            store::add(&tx, store::session(&tx, &of)?, call)?;
        }
        // A database that is busy or of another version is left for later.
        if read.is_ok() {
            store::set_fact(&tx, READ_TO, latest)?;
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
                let out = spool::out_stat(&source.dir(&chat.session, *run));
                if out.map_or(i64::MIN, |out| written_ms(&out)) < since {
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
}

/// Reads on in one log. The inner error is the log's.
pub(super) fn log(
    db: &mut Connection,
    source: &Source,
    stat: &Stat,
    read: &HashMap<String, (cursor::Cursor, State)>,
) -> store::Result<std::io::Result<()>> {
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
        if let Some(call) = usage::line(source, line, &mut state) {
            // The parts of one reply are lines after each other.
            match calls.entry(call.key) {
                Entry::Vacant(e) => drop(e.insert(call)),
                Entry::Occupied(mut e) => {
                    let first = call.at_ms.min(e.get().at_ms);
                    if call.tokens.output >= e.get().tokens.output {
                        e.insert(call);
                    }
                    e.get_mut().at_ms = first;
                }
            }
        }
    });
    let cursor = match cursor {
        Ok(cursor) => cursor,
        Err(e) => return Ok(Err(e)),
    };
    let native = source.native_id.as_deref().unwrap_or_default();
    let tx = db.transaction()?;
    if !calls.is_empty() {
        let cwd = state.cwd.as_deref().map(chasm_history::canonical_dir);
        let session = store::session(
            &tx,
            &store::Of {
                harness: source.harness,
                native_id: native,
                parent: state.parent.as_deref(),
                cwd: cwd.as_deref(),
                born_ms: born_ms(&source.path),
            },
        )?;
        for call in calls.values() {
            store::add(&tx, session, call)?;
        }
    }
    store::save_file(&tx, &path, &cursor, &state)?;
    tx.commit()?;
    Ok(Ok(()))
}

/// The conversation that started each of Antigravity's subagents.
fn agy_parents() -> HashMap<String, String> {
    chasm_history::agy::root().map_or_else(HashMap::new, |root| usage::agy_parents(&root))
}

/// Notes when `session`'s `runs` started.
fn runs(
    db: &mut Connection,
    source: &RunSource,
    session: &str,
    runs: &[RunSeq],
) -> store::Result<()> {
    let known: HashSet<u32> = (db.prepare_cached("SELECT run FROM runs WHERE session_id = ?1")?)
        .query_map([session], |r| r.get(0))?
        .collect::<store::Result<_>>()?;
    for run in runs.iter().filter(|r| !known.contains(&r.0)) {
        let dir = source.dir(session, *run);
        let child = chasm_run::session_dir::read_json::<ChildInfo>(&dir, CHILD);
        if let Ok(Some(child)) = child
            && child.start_us > 0
        {
            db.prepare_cached(
                "INSERT OR IGNORE INTO runs (session_id, run, started_ms) VALUES (?1, ?2, ?3)",
            )?
            .execute(rusqlite::params![
                session,
                run.0,
                (child.start_us / 1000) as i64
            ])?;
        }
    }
    Ok(())
}

/// Takes sessions' titles, directories and profiles from the history, and
/// whether it has them: all sessions', or those called `only`. One it no
/// longer has keeps its last, and a deleted one stays without a title.
pub(super) fn describe(
    db: &mut Connection,
    history: &Path,
    only: Option<&str>,
) -> store::Result<()> {
    let index = Connection::open_with_flags(
        history,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    index.busy_timeout(Duration::from_secs(1))?;
    let mut find = index.prepare(
        "SELECT title, cwd, profile_id FROM sessions WHERE harness = ?1 AND native_id = ?2",
    )?;
    let tx = db.transaction()?;
    {
        let mut stmt = tx.prepare(
            "SELECT id, harness, native_id FROM sessions WHERE ?1 IS NULL OR native_id = ?1",
        )?;
        let mut update = tx.prepare(
            "UPDATE sessions SET title = iif(deleted, '', ?2), \
             cwd = CASE ?3 WHEN '' THEN cwd ELSE ?3 END, \
             profile_id = coalesce(?4, profile_id), listed = 1 \
             WHERE id = ?1 AND (NOT listed OR (title != ?2 AND NOT deleted) \
               OR (?3 != '' AND cwd != ?3) OR (?4 IS NOT NULL AND profile_id IS NOT ?4))",
        )?;
        let mut missing = tx.prepare("UPDATE sessions SET listed = 0 WHERE id = ?1 AND listed")?;
        let mut rows = stmt.query([only])?;
        while let Some(r) = rows.next()? {
            let (id, harness, native): (i64, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let found: Option<(String, String, Option<String>)> = find
                .query_row([harness, native], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            match found {
                Some((title, cwd, profile)) => {
                    update.execute(rusqlite::params![id, title, cwd, profile])?
                }
                None => missing.execute([id])?,
            };
        }
    }
    tx.commit()
}

/// Reads all there is to know of what `sessions` of chasm and the harnesses'
/// `natives` used, before they are deleted.
pub(super) fn keep(shared: &Shared, natives: &[String], sessions: &[String]) -> Result<(), String> {
    let text = |e: rusqlite::Error| e.to_string();
    let dir = &shared.paths.data_dir;
    let chasm = Connection::open(dir.join(crate::db::DB_FILE)).map_err(text)?;
    chasm.busy_timeout(Duration::from_secs(5)).map_err(text)?;
    let mut db = store::open(&dir.join(store::FILE))?;
    let source = shared.engine().source().clone();
    let mut natives: HashSet<String> = natives.iter().cloned().collect();
    for session in sessions {
        let ran = source.runs(session).unwrap_or_default();
        if ran.is_empty() {
            continue;
        }
        // The logs are kept even so.
        if let Err(e) = crate::spent::count(&chasm, &source, session) {
            eprintln!("chasmd: session {session}: cannot count its usage: {e}");
        }
        runs(&mut db, &source, session, &ran).map_err(text)?;
        natives.extend(crate::history_delete::natives(&chasm, session).map_err(text)?);
    }
    // Their directories, which go with them, alone say which subagents they
    // started.
    let parents = agy_parents();
    while let Some((child, _)) = (parents.iter())
        .find(|(child, parent)| natives.contains(*parent) && !natives.contains(*child))
    {
        natives.insert(child.clone());
    }
    let stores = shared.history.stores();
    let read = store::files(&db).map_err(text)?;
    let logs = usage::logs(&chasm_history::adapters_with(stores.clone()), &stores);
    for source in
        (logs.iter()).filter(|s| s.native_id.as_ref().is_some_and(|id| natives.contains(id)))
    {
        if let Ok(stat) = Stat::of(&source.path) {
            let _ = log(&mut db, source, &stat, &read).map_err(text)?;
        }
    }
    store::parents(&db, Harness::Agy, &parents).map_err(text)?;
    let history = dir.join(chasm_history::index::INDEX_FILE);
    for native in &natives {
        describe(&mut db, &history, Some(native)).map_err(text)?;
    }
    Ok(())
}

/// When the file at `path` was made. One put back from elsewhere may be older
/// than that.
fn born_ms(path: &Path) -> i64 {
    let ms = |at: std::time::SystemTime| {
        let since = at.duration_since(std::time::UNIX_EPOCH).ok()?;
        i64::try_from(since.as_millis()).ok()
    };
    let Ok(meta) = std::fs::metadata(path) else {
        return i64::MAX;
    };
    [meta.created(), meta.modified()]
        .into_iter()
        .filter_map(|at| ms(at.ok()?))
        .min()
        .unwrap_or(i64::MAX)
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

fn written_ms(out: &OutStat) -> i64 {
    let since = out.modified.duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |t| t.as_millis() as i64)
}

/// Those of `logs` that aren't as they were `read`, latest first.
fn changed(
    logs: Vec<Source>,
    read: &HashMap<String, (cursor::Cursor, State)>,
) -> Vec<(Source, Stat)> {
    let mut out: Vec<(Source, Stat)> = (logs.into_iter())
        .filter_map(|source| {
            let stat = Stat::of(&source.path).ok()?;
            let now = (stat.dev, stat.ino, stat.size, stat.mtime_ns);
            let same = read
                .get(&*chasm_core::os::path_key(&source.path))
                .is_some_and(|(c, _)| (c.dev, c.ino, c.size, c.mtime_ns) == now);
            (!same).then_some((source, stat))
        })
        .collect();
    out.sort_by_key(|(_, stat)| std::cmp::Reverse(stat.mtime_ns));
    out
}

/// A chasm session with something written.
struct Chat {
    session: String,
    profile: String,
    harness: Harness,
    runs: Vec<RunSeq>,
    /// Its usage isn't counted to its end.
    stale: bool,
    written_ms: i64,
}

/// The chasm sessions whose runs wrote something, latest first.
fn chats(chasm: &Connection, source: &RunSource) -> Result<Vec<Chat>, Halt> {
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
        let Ok(out_stat) = spool::out_stat(&source.dir(&session, *last)) else {
            continue;
        };
        let written_ms = written_ms(&out_stat);
        let counted: Option<(u32, i64)> = (r.get::<_, Option<u32>>(3)?).zip(r.get(4)?);
        out.push(Chat {
            stale: counted != Some((last.0, out_stat.len as i64)),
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
