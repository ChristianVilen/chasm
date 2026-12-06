//! The prompts a user sent, for the composer to recall
//! ([`FetchReq::PromptHistory`](chasm_protocol::FetchReq::PromptHistory)).

use std::collections::HashSet;

use chasm_model::SessionId;
use rusqlite::Connection;

/// The most bytes of prompts one answer carries: a prompt that would pass
/// it ends the list rather than arrive cut, unless it alone is longer,
/// which is passed over.
const MAX_BYTES: usize = 1 << 20;

/// Up to `limit` prompts sent to `sessions`: each session's latest queued
/// first,
/// the sessions in the order given, a text sent again only where it first
/// appears, and none that is only whitespace.
pub fn recall(
    db: &Connection,
    sessions: &[SessionId],
    limit: u32,
) -> rusqlite::Result<Vec<String>> {
    let limit = limit as usize;
    let mut stmt = db.prepare_cached(
        "SELECT text FROM prompts WHERE session_id = ?1 ORDER BY queued_at DESC, seq DESC",
    )?;
    let mut seen = HashSet::new();
    let mut prompts = Vec::new();
    let mut bytes = 0;
    for session in sessions {
        let mut rows = stmt.query([session.to_string()])?;
        while let Some(row) = rows.next()? {
            if prompts.len() == limit {
                return Ok(prompts);
            }
            let text: String = row.get(0)?;
            if text.trim().is_empty() || text.len() > MAX_BYTES || seen.contains(&text) {
                continue;
            }
            bytes += text.len();
            if bytes > MAX_BYTES {
                return Ok(prompts);
            }
            seen.insert(text.clone());
            prompts.push(text);
        }
    }
    Ok(prompts)
}
