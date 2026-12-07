//! Sessions other tools started, kept out of lists and search.
//!
//! A tool that runs a harness for its own ends (consult-llm asking Codex
//! for a review) leaves a session like any other. Such a tool's log names
//! each session it started ([`HiddenSource`]); [`Index::sync_hidden`] reads
//! the logs on from where it left them, as transcripts are read
//! ([`cursor`]), into `hidden`, without touching the sessions themselves.
//! A log rewritten or replaced is read again from its start, and what it
//! named before stays hidden; a log no longer configured hides nothing.
//!
//! Sessions chasm runs are `kept` ([`Index::keep`]) and never hidden. Lists
//! and search leave out the rest of `hidden` with [`VISIBLE`]; a lookup of
//! one session still finds it.

use std::path::Path;

use chasm_config::HiddenSource;
use rusqlite::{OptionalExtension, params};

use super::{Index, Result};
use crate::Harness;
use crate::cursor::{self, Cursor, Lines, Plan, Stat};

/// A condition on session `s`: it is listed, not hidden or kept.
pub(crate) const VISIBLE: &str = "(NOT EXISTS (SELECT 1 FROM hidden h \
     WHERE h.harness = s.harness AND h.native_id = s.native_id) \
     OR EXISTS (SELECT 1 FROM kept k WHERE k.harness = s.harness AND k.native_id = s.native_id))";

/// What one [`Index::sync_hidden`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HiddenStats {
    /// Logs read, in part or whole.
    pub read: usize,
    /// Sessions newly hidden.
    pub hidden: usize,
}

impl Index {
    /// Reads what `sources` logged since the last call: the sessions they
    /// name are hidden from then on. Forgets what logs no longer among
    /// `sources` named. A log that is missing or can't be read is left as
    /// it was.
    pub fn sync_hidden(&mut self, sources: &[HiddenSource]) -> Result<HiddenStats> {
        let mut stats = HiddenStats::default();
        // What tells one log, and how its lines read, from another.
        let keys: Vec<String> = sources.iter().map(|s| format!("{s:?}")).collect();
        let gone: Vec<String> = {
            let mut stmt = self.conn.prepare_cached("SELECT log FROM hidden_logs")?;
            let logs = stmt.query_map([], |r| r.get::<_, String>(0))?;
            logs.filter(|log| log.as_ref().map_or(true, |l| !keys.contains(l)))
                .collect::<Result<_>>()?
        };
        if !gone.is_empty() {
            let tx = self.conn.transaction()?;
            for log in gone {
                tx.execute("DELETE FROM hidden WHERE log = ?1", [&log])?;
                tx.execute("DELETE FROM hidden_logs WHERE log = ?1", [&log])?;
            }
            tx.commit()?;
        }
        for (source, key) in sources.iter().zip(&keys) {
            // Only a regular file: opening a pipe would wait for a writer.
            if !source.path.is_file() {
                continue;
            }
            let Ok(stat) = Stat::of(&source.path) else {
                continue;
            };
            let prev: Option<Cursor> = self
                .conn
                .query_row(
                    "SELECT cursor FROM hidden_logs WHERE log = ?1",
                    [key],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .and_then(|c| serde_json::from_str(&c).ok());
            let Ok(Some((cursor, sessions))) = read_log(source, &stat, prev.as_ref()) else {
                continue;
            };
            let tx = self.conn.transaction()?;
            {
                let mut insert = tx.prepare_cached(
                    "INSERT OR IGNORE INTO hidden (harness, native_id, log) VALUES (?1, ?2, ?3)",
                )?;
                for (harness, id) in &sessions {
                    stats.hidden += insert.execute(params![harness.as_str(), id, key])?;
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO hidden_logs (log, cursor) VALUES (?1, ?2)",
                params![
                    key,
                    serde_json::to_string(&cursor).expect("a cursor serializes")
                ],
            )?;
            tx.commit()?;
            stats.read += 1;
        }
        Ok(stats)
    }

    /// Keeps `sessions`, ones chasm runs, from ever being hidden. Returns
    /// how many weren't kept already.
    pub fn keep(&mut self, sessions: &[(Harness, String)]) -> Result<usize> {
        if sessions.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let mut added = 0;
        {
            let mut insert =
                tx.prepare("INSERT OR IGNORE INTO kept (harness, native_id) VALUES (?1, ?2)")?;
            for (harness, id) in sessions {
                added += insert.execute(params![harness.as_str(), id])?;
            }
        }
        tx.commit()?;
        Ok(added)
    }
}

/// The sessions newly logged in `source`, now `stat`, and the cursor after
/// them; `None` when it is unchanged.
#[allow(clippy::type_complexity)]
fn read_log(
    source: &HiddenSource,
    stat: &Stat,
    prev: Option<&Cursor>,
) -> std::io::Result<Option<(Cursor, Vec<(Harness, String)>)>> {
    let lines = Lines {
        path: Path::new(&source.path),
        compressed: false,
        // Every byte read is checked again: a log rewritten in place, even
        // to the same size, is read again from its start.
        rewrites_in_place: true,
    };
    let plan = cursor::plan_lines(&lines, stat, prev)?;
    if plan == Plan::Unchanged {
        return Ok(None);
    }
    let mut sessions = Vec::new();
    let cursor = cursor::read_lines(&lines, stat, plan, prev, &mut |line, _| {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
            return;
        };
        if let Some((harness, id)) = source.session_of(&value)
            && crate::native_id_ok(&id)
        {
            sessions.push((harness, id));
        }
    })?;
    Ok(Some((cursor, sessions)))
}
