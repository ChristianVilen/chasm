//! What a session is for ([`SessionRole`]), as its `sessions` row stores
//! it: `side_chat_of` names a side chat's parent, `automation_run` marks an
//! automation's run. Written with the row
//! ([`crate::command::insert_with_role`]) and never changed.

use chasm_protocol::SessionRole;
use rusqlite::{Connection, OptionalExtension, Row};

/// Whether session `s` is an ordinary chat: what the lists of chats have, as
/// side chats show beside their parents and runs under their automations.
pub(crate) const ORDINARY: &str = "(s.side_chat_of IS NULL AND s.automation_run = 0)";

/// The role in the columns `side_chat_of, automation_run`, the first at
/// `at`. A parent that is no session ID counts as none, so that one bad row
/// doesn't fail a query of them all.
pub(crate) fn of_row(row: &Row<'_>, at: usize) -> rusqlite::Result<SessionRole> {
    let parent = row.get::<_, Option<String>>(at)?;
    if let Some(of) = parent.and_then(|p| p.parse().ok()) {
        return Ok(SessionRole::SideChat { of });
    }
    Ok(match row.get(at + 1)? {
        true => SessionRole::AutomationRun {},
        false => SessionRole::Ordinary {},
    })
}

/// `session`'s role; `None` for no session.
pub(crate) fn read(db: &Connection, session: &str) -> rusqlite::Result<Option<SessionRole>> {
    db.prepare_cached("SELECT side_chat_of, automation_run FROM sessions WHERE session_id = ?1")?
        .query_row([session], |r| of_row(r, 0))
        .optional()
}
