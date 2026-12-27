//! `usage.sqlite`: what the harnesses' own logs say model calls used, and
//! how full the weekly limits were.
//!
//! It is a file of its own rather than part of `history.sqlite`, which is
//! built again from the logs that are there: harnesses delete their logs
//! after some weeks, and what was used then still counts.
//!
//! - `sessions`: the sessions logs tell of, with the title, directory and
//!   profile the history last gave them. `parent` is the harness's ID of the
//!   session that started one as a subagent.
//! - `files`: how far each log is read ([`Cursor`]), and what its lines so
//!   far say of the next ([`State`]).
//! - `calls`: each model call, once for each session whose logs have it: a
//!   fork's repeat its source's. A call stays when its log goes or shrinks.
//! - `limits`: when each percent of a profile's weekly limit was first
//!   reported, by the week's end.
//! - `runs`: when chasm's runs started, and whether their limit reports are
//!   read.
//! - `facts`: what else is to be remembered, by name.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use chasm_history::cursor::Cursor;
use chasm_history::usage::{Call, State};
use chasm_model::Harness;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

pub(crate) const FILE: &str = "usage.sqlite";

/// Each takes the schema one version further.
const MIGRATIONS: &[&str] = &["
CREATE TABLE sessions (
  id         INTEGER PRIMARY KEY,
  harness    TEXT NOT NULL,
  native_id  TEXT NOT NULL,
  parent     TEXT,
  cwd        TEXT NOT NULL DEFAULT '',
  title      TEXT NOT NULL DEFAULT '',
  profile_id TEXT,
  UNIQUE (harness, native_id)
);
CREATE TABLE files (
  path   TEXT PRIMARY KEY,
  cursor TEXT NOT NULL,
  state  TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE calls (
  key            INTEGER NOT NULL,
  session        INTEGER NOT NULL,
  at_ms          INTEGER NOT NULL,
  model          TEXT NOT NULL,
  input          INTEGER NOT NULL,
  cache_read     INTEGER NOT NULL,
  cache_write    INTEGER NOT NULL,
  -- What of cache_write was written to be kept for an hour.
  cache_write_1h INTEGER NOT NULL,
  output         INTEGER NOT NULL,
  -- Whether it was served faster; NULL if at a speed of unknown price.
  fast           INTEGER,
  cost_usd       REAL,
  PRIMARY KEY (key, session)
) WITHOUT ROWID;
CREATE INDEX calls_at ON calls (at_ms);
CREATE TABLE limits (
  profile_id TEXT NOT NULL,
  harness    TEXT NOT NULL,
  resets_ms  INTEGER NOT NULL,
  used_pct   INTEGER NOT NULL,
  at_ms      INTEGER NOT NULL,
  PRIMARY KEY (profile_id, harness, resets_ms, used_pct)
) WITHOUT ROWID;
CREATE TABLE runs (
  session_id  TEXT NOT NULL,
  run         INTEGER NOT NULL,
  started_ms  INTEGER NOT NULL,
  PRIMARY KEY (session_id, run)
) WITHOUT ROWID;
CREATE TABLE facts (
  name  TEXT PRIMARY KEY,
  value INTEGER NOT NULL
) WITHOUT ROWID;
"];

pub(crate) type Result<T> = rusqlite::Result<T>;

/// Opens the store at `path`, brought up to this build's schema.
pub(crate) fn open(path: &Path) -> std::result::Result<Connection, String> {
    let text = |e: rusqlite::Error| e.to_string();
    let mut db = Connection::open(path).map_err(text)?;
    db.busy_timeout(Duration::from_secs(5)).map_err(text)?;
    let version: usize = db
        .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
        .map_err(text)? as usize;
    if version > MIGRATIONS.len() {
        return Err(format!("a newer chasm wrote it (version {version})"));
    }
    db.pragma_update(None, "journal_mode", "WAL")
        .map_err(text)?;
    db.pragma_update(None, "synchronous", "NORMAL")
        .map_err(text)?;
    let tx = db.transaction().map_err(text)?;
    for migration in &MIGRATIONS[version..] {
        tx.execute_batch(migration).map_err(text)?;
    }
    tx.pragma_update(None, "user_version", MIGRATIONS.len() as u32)
        .map_err(text)?;
    tx.commit().map_err(text)?;
    Ok(db)
}

/// Every log read, with how far.
pub(crate) fn files(db: &Connection) -> Result<HashMap<String, (Cursor, State)>> {
    let mut stmt = db.prepare("SELECT path, cursor, state FROM files")?;
    let mut rows = stmt.query([])?;
    let mut out = HashMap::new();
    while let Some(r) = rows.next()? {
        let (cursor, state): (String, String) = (r.get(1)?, r.get(2)?);
        // One that doesn't read has its log read again.
        if let (Ok(cursor), Ok(state)) =
            (serde_json::from_str(&cursor), serde_json::from_str(&state))
        {
            out.insert(r.get(0)?, (cursor, state));
        }
    }
    Ok(out)
}

pub(crate) fn save_file(
    tx: &Transaction,
    path: &str,
    cursor: &Cursor,
    state: &State,
) -> Result<()> {
    let cursor = serde_json::to_string(cursor).expect("a cursor serializes");
    let state = serde_json::to_string(state).expect("a state serializes");
    tx.prepare_cached("INSERT OR REPLACE INTO files (path, cursor, state) VALUES (?1, ?2, ?3)")?
        .execute(params![path, cursor, state])
        .map(drop)
}

/// The row of `harness`'s session `native_id`, made if there is none.
pub(crate) fn session(
    tx: &Transaction,
    harness: Harness,
    native_id: &str,
    parent: Option<&str>,
    cwd: Option<&str>,
) -> Result<i64> {
    tx.prepare_cached(
        "INSERT INTO sessions (harness, native_id, parent, cwd) \
         VALUES (?1, ?2, ?3, coalesce(?4, '')) \
         ON CONFLICT (harness, native_id) DO UPDATE SET \
           parent = coalesce(parent, excluded.parent), \
           cwd = CASE cwd WHEN '' THEN excluded.cwd ELSE cwd END \
         RETURNING id",
    )?
    .query_row(params![harness.as_str(), native_id, parent, cwd], |r| {
        r.get(0)
    })
}

/// Notes the session that started each of `harness`'s subagents, by the
/// subagent's ID.
pub(crate) fn parents(
    db: &Connection,
    harness: Harness,
    parents: &HashMap<String, String>,
) -> Result<()> {
    let mut stmt = db.prepare(
        "UPDATE sessions SET parent = ?3 \
         WHERE harness = ?1 AND native_id = ?2 AND parent IS NOT ?3",
    )?;
    for (child, parent) in parents {
        stmt.execute([harness.as_str(), child, parent])?;
    }
    Ok(())
}

/// Keeps `call` of `session`. A log may tell of one several times, each with
/// its tokens so far.
pub(crate) fn add(tx: &Transaction, session: i64, call: &Call) -> Result<()> {
    let t = &call.tokens;
    tx.prepare_cached(
        "INSERT INTO calls (key, session, at_ms, model, input, cache_read, cache_write, \
         cache_write_1h, output, fast, cost_usd) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT (key, session) DO UPDATE SET \
           input = max(input, excluded.input), \
           cache_read = max(cache_read, excluded.cache_read), \
           cache_write = max(cache_write, excluded.cache_write), \
           cache_write_1h = max(cache_write_1h, excluded.cache_write_1h), \
           output = max(output, excluded.output), \
           cost_usd = coalesce(excluded.cost_usd, cost_usd)",
    )?
    .execute(params![
        call.key,
        session,
        call.at_ms,
        call.model,
        t.input as i64,
        t.cache_read as i64,
        t.cache_write as i64,
        t.cache_write_1h as i64,
        t.output as i64,
        call.fast,
        call.cost_usd,
    ])
    .map(drop)
}

/// Notes that `used_pct` of the week ending at `resets_ms` was reported used
/// at `at_ms`.
pub(crate) fn limit(
    db: &Connection,
    profile: &str,
    harness: Harness,
    resets_ms: i64,
    used_pct: u16,
    at_ms: i64,
) -> Result<()> {
    const MINUTE: i64 = 60_000;
    // Reports of one reset differ by a moment.
    let resets_ms = (resets_ms + MINUTE / 2).div_euclid(MINUTE) * MINUTE;
    db.prepare_cached(
        "INSERT INTO limits (profile_id, harness, resets_ms, used_pct, at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT DO UPDATE SET at_ms = min(at_ms, excluded.at_ms) \
         WHERE excluded.at_ms < at_ms",
    )?
    .execute(params![
        profile,
        harness.as_str(),
        resets_ms,
        used_pct,
        at_ms
    ])
    .map(drop)
}

pub(crate) fn fact(db: &Connection, name: &str) -> Result<Option<i64>> {
    db.query_row("SELECT value FROM facts WHERE name = ?1", [name], |r| {
        r.get(0)
    })
    .optional()
}

pub(crate) fn set_fact(db: &Connection, name: &str, value: i64) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO facts (name, value) VALUES (?1, ?2)",
        params![name, value],
    )
    .map(drop)
}

/// Forgets what was used before `before_ms`, which no range reaches.
pub(crate) fn prune(db: &Connection, before_ms: i64) -> Result<()> {
    db.execute("DELETE FROM calls WHERE at_ms < ?1", [before_ms])?;
    db.execute("DELETE FROM limits WHERE resets_ms < ?1", [before_ms])?;
    Ok(())
}
