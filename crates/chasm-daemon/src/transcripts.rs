//! What `run_jsonl` says of the session file each ended run left, whatever
//! its harness. [`crate::claude_jsonl`] also copies Claude's.

use std::path::Path;

use chasm_model::RunSeq;
use rusqlite::{Connection, OptionalExtension, params};

use crate::now_ms;

/// Whether the transcript of `run` has been recorded, copied or not.
pub fn is_recorded(db: &Connection, session: &str, run: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT 1 FROM run_jsonl WHERE session_id = ?1 AND run_id = ?2",
        [session, run],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
}

/// Records where the agent keeps `run`'s session `provider`, at `path`
/// if it was found there, without copying it: for a harness whose own
/// store is what a resume reads. A run recorded already is left alone.
pub fn record_linked(
    db: &Connection,
    session: &str,
    run: RunSeq,
    provider: Option<&str>,
    path: Option<&Path>,
) -> Result<(), String> {
    let state = match (provider, path) {
        (None, _) => "none",
        (Some(_), Some(_)) => "linked",
        (Some(_), None) => "missing",
    };
    db.execute(
        "INSERT OR IGNORE INTO run_jsonl \
         (session_id, run_id, provider_session_id, state, source_path, recorded_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            session,
            run.to_string(),
            provider,
            state,
            path.map(|p| p.to_string_lossy().into_owned()),
            now_ms()
        ],
    )
    .map(drop)
    .map_err(|e| format!("cannot record the session of run {run}: {e}"))
}

/// Where the latest run that linked this provider session found its transcript.
pub(crate) fn last_linked_transcript(
    db: &Connection,
    session: &str,
    provider_session: &str,
) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT source_path FROM run_jsonl \
         WHERE session_id = ?1 AND provider_session_id = ?2 AND state = 'linked' \
         ORDER BY recorded_at DESC LIMIT 1",
        params![session, provider_session],
        |r| r.get(0),
    )
    .optional()
}
