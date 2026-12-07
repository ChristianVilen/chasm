//! The prompts a user sent, for the composer to recall
//! ([`FetchReq::PromptHistory`](chasm_protocol::FetchReq::PromptHistory)).
//!
//! Kept in `prompt_history` apart from `prompts`, whose rows retention
//! deletes with their outbox rows: a session keeps its latest [`KEEP`]
//! texts, each once.

use std::collections::HashSet;

use chasm_model::SessionId;
use rusqlite::{Connection, params};

/// The most texts a session keeps, as many as the composer asks for.
pub const KEEP: usize = 200;

/// The most bytes of prompts one answer carries: a prompt that would pass
/// it ends the list rather than arrive cut. A longer prompt isn't kept.
const MAX_BYTES: usize = 1 << 20;

/// Records `text` as the latest sent to `session`, past any earlier
/// sending of it, and lets the session's oldest beyond [`KEEP`] go. A text
/// that is only whitespace, or longer than an answer carries, isn't kept.
pub fn remember(tx: &Connection, session: &str, text: &str) -> rusqlite::Result<()> {
    if text.trim().is_empty() || text.len() > MAX_BYTES {
        return Ok(());
    }
    tx.execute(
        "DELETE FROM prompt_history WHERE session_id = ?1 AND text = ?2",
        params![session, text],
    )?;
    tx.execute(
        "INSERT INTO prompt_history (session_id, text) VALUES (?1, ?2)",
        params![session, text],
    )?;
    tx.execute(
        "DELETE FROM prompt_history WHERE session_id = ?1 AND seq <= (SELECT seq \
         FROM prompt_history WHERE session_id = ?1 ORDER BY seq DESC LIMIT 1 OFFSET ?2)",
        params![session, KEEP as i64],
    )?;
    Ok(())
}

/// Up to `limit` prompts sent to `sessions`: each session's latest sent
/// first, the sessions in the order given, a text sent to several only
/// where it first appears.
pub fn recall(
    db: &Connection,
    sessions: &[SessionId],
    limit: u32,
) -> rusqlite::Result<Vec<String>> {
    let limit = limit as usize;
    let mut stmt = db.prepare_cached(
        "SELECT text FROM prompt_history WHERE session_id = ?1 ORDER BY seq DESC",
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
            if seen.contains(&text) {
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

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "01HZY3J9Q4K8M2N5P7R9T1V3W5";

    #[test]
    fn a_session_keeps_its_latest_texts_each_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        for n in 0..KEEP + 5 {
            remember(&db, SESSION, &format!("p{n}")).unwrap();
        }
        remember(&db, SESSION, "p10").unwrap();
        remember(&db, SESSION, "  \n").unwrap();
        let session: SessionId = SESSION.parse().unwrap();
        let all = recall(&db, &[session], u32::MAX).unwrap();
        assert_eq!(all.len(), KEEP);
        assert_eq!(all[..3], ["p10", "p204", "p203"]);
        // Sent again, p10 moved rather than took another place.
        assert_eq!(all.last().unwrap(), "p5");
    }
}

/// Who sent a prompt the user didn't.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sender {
    /// The agent of chasm session `session`.
    Agent { session: SessionId },
    /// chasm itself, as to continue a turn once a rate limit reset.
    Chasm {},
}

impl Sender {
    /// The session whose agent sent it, if an agent did.
    pub fn session(self) -> Option<SessionId> {
        match self {
            Self::Agent { session } => Some(session),
            Self::Chasm {} => None,
        }
    }
}

/// How `prompts.from_session` stores a prompt's sender: the sending
/// agent's session, or `chasm`.
pub fn sender_text(from: Sender) -> String {
    match from {
        Sender::Agent { session } => session.to_string(),
        Sender::Chasm {} => CHASM.to_owned(),
    }
}

/// The sender `prompts.from_session` holds ([`sender_text`]).
pub fn sender(text: &str) -> Option<Sender> {
    match text {
        CHASM => Some(Sender::Chasm {}),
        _ => text.parse().ok().map(|session| Sender::Agent { session }),
    }
}

const CHASM: &str = "chasm";
