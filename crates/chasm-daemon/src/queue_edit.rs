//! Edits of queued prompts, and prompts taken off the queue that can be put
//! back.
//!
//! `EditQueued` opens an edit: a copy of the prompt that the client changes
//! and saves as it does a draft, under revisions of its own. The prompt
//! keeps its place and its text until `SaveQueuedEdit`, and the session's
//! draft isn't touched. A session has one edit at most.
//!
//! While an edit holds its prompt ([`holds`]), the scheduler sends neither
//! that prompt nor what waits behind it; prompts before it go as usual. It
//! holds for [`HOLD`] from its start and from each change. Past that it is
//! taken as abandoned: the queue goes on with the prompt as it was. The
//! rule is the same whether the user went to another chat, closed the app
//! or left the edit open, and the deadline is stored, so it survives a
//! restart of chasmd. An abandoned edit stays open until its prompt goes,
//! and a change to it holds the prompt again.
//!
//! An edit whose prompt leaves the queue, sent, removed or taken back into
//! the draft, ends with it. What it changed goes to the session's stashed
//! drafts under the edit's ID, by triggers on `prompts`, so no way out of
//! the queue can lose it. A change that arrives after its edit ended goes
//! there too.

use std::time::Duration;

use chasm_model::{ActionId, Attachment};
use chasm_protocol::{Draft, DraftRev, QueuedEdit, Rejection};
use rusqlite::{Connection, OptionalExtension, params};

use crate::attach;

/// How long an edit holds its prompt without a change.
const HOLD: Duration = Duration::from_secs(10 * 60);

/// How long a prompt taken off the queue can be put back.
const KEEP_REMOVED: i64 = 24 * 60 * 60 * 1000;

/// Which queued prompts can be edited, as SQL on `prompts`: the user's own.
/// What an agent or chasm sent says who wrote it, so it isn't rewritten,
/// and a goal's text is part of a request rather than a prompt.
pub(crate) const EDITABLE: &str = "(source IS NULL AND goal = 0)";

fn held_until(now: i64) -> i64 {
    let hold = crate::test_time::or_env("CHASM_TEST_EDIT_HOLD_MS", HOLD);
    now + hold.as_millis() as i64
}

/// The session's open edit.
pub(crate) fn open(db: &Connection, session: &str) -> rusqlite::Result<Option<QueuedEdit>> {
    db.prepare_cached(
        "SELECT edit_id, prompt, rev, text, attachments, held_until IS NOT NULL \
         FROM queue_edits WHERE session_id = ?1",
    )?
    .query_row([session], |r| {
        let (id, prompt): (String, String) = (r.get(0)?, r.get(1)?);
        let (text, attachments) =
            attach::editable(r.get(3)?, attach::from_json(&r.get::<_, String>(4)?));
        let draft = Draft {
            rev: DraftRev(r.get::<_, i64>(2)? as u64),
            text,
            attachments,
        };
        let holds = r.get(5)?;
        Ok(id
            .parse()
            .ok()
            .zip(prompt.parse().ok())
            .map(|(id, prompt)| QueuedEdit {
                id,
                prompt,
                draft,
                holds,
            }))
    })
    .optional()
    .map(Option::flatten)
}

/// The queued prompt the session's edit holds, if it holds one.
pub(crate) fn holds(db: &Connection, session: &str) -> rusqlite::Result<Option<ActionId>> {
    let prompt: Option<String> = db
        .prepare_cached(
            "SELECT prompt FROM queue_edits WHERE session_id = ?1 AND held_until IS NOT NULL",
        )?
        .query_row([session], |r| r.get(0))
        .optional()?;
    Ok(prompt.and_then(|p| p.parse().ok()))
}

/// Opens the edit `id` of the queued `prompt`, whose text and attachments
/// are given. One already open on that prompt stays, and holds it again;
/// one of another prompt ends, what it changed going to the stash.
pub(crate) fn begin(
    tx: &Connection,
    session: &str,
    id: ActionId,
    prompt: ActionId,
    text: &str,
    attachments: &[Attachment],
    now: i64,
) -> rusqlite::Result<()> {
    let again = tx.execute(
        "UPDATE queue_edits SET held_until = ?3 WHERE session_id = ?1 AND prompt = ?2",
        params![session, prompt.to_string(), held_until(now)],
    )?;
    if again > 0 {
        return Ok(());
    }
    stash(tx, session)?;
    tx.execute(
        "INSERT INTO queue_edits \
         (session_id, edit_id, prompt, rev, text, attachments, edited_at, held_until) \
         VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7)",
        params![
            session,
            id.to_string(),
            prompt.to_string(),
            text,
            attach::to_json(attachments),
            now,
            held_until(now),
        ],
    )?;
    Ok(())
}

/// Ends the session's edit, if one is open, its changes going to the
/// stash.
fn stash(tx: &Connection, session: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO draft_stash (stash_id, session_id, text, attachments, stashed_at) \
         SELECT edit_id, session_id, text, attachments, edited_at FROM queue_edits \
         WHERE session_id = ?1 AND changed = 1",
        [session],
    )?;
    tx.execute("DELETE FROM queue_edits WHERE session_id = ?1", [session])
        .map(drop)
}

/// Lets the queued `prompt` go as it is: an edit of it ends, its changes
/// going to the stash.
pub(crate) fn let_go(tx: &Connection, session: &str, prompt: ActionId) -> rusqlite::Result<()> {
    match open(tx, session)? {
        Some(edit) if edit.prompt == prompt => stash(tx, session),
        _ => Ok(()),
    }
}

/// The open edit `id`, if `base` is its revision.
pub(crate) fn at(
    tx: &Connection,
    session: &str,
    id: ActionId,
    base: DraftRev,
) -> rusqlite::Result<Result<QueuedEdit, Rejection>> {
    Ok(match open(tx, session)?.filter(|e| e.id == id) {
        None => Err(Rejection::NotFound {}),
        Some(edit) if edit.draft.rev != base => Err(Rejection::DraftConflict {
            current: edit.draft,
        }),
        Some(edit) => Ok(edit),
    })
}

/// Changes the open `edit` to `text` and `attachments`, `was` being what
/// its prompt holds, and has it hold the prompt from now. Its new revision.
pub(crate) fn change(
    tx: &Connection,
    edit: &QueuedEdit,
    was: &(String, Vec<Attachment>),
    text: &str,
    attachments: &[Attachment],
    now: i64,
) -> rusqlite::Result<DraftRev> {
    let rev = DraftRev(edit.draft.rev.0 + 1);
    let blank = text.trim().is_empty() && attachments.is_empty();
    let changed = !blank && (was.0 != text || was.1 != attachments);
    tx.execute(
        "UPDATE queue_edits SET rev = ?2, text = ?3, attachments = ?4, changed = ?5, \
         edited_at = ?6, held_until = ?7 WHERE edit_id = ?1",
        params![
            edit.id.to_string(),
            rev.0 as i64,
            text,
            attach::to_json(attachments),
            changed,
            now,
            held_until(now),
        ],
    )?;
    Ok(rev)
}

/// Keeps a change that came once its edit `id` had ended with the stashed
/// drafts, in place of what the edit left there.
pub(crate) fn keep_late(
    tx: &Connection,
    session: &str,
    id: ActionId,
    text: &str,
    attachments: &[Attachment],
    now: i64,
) -> rusqlite::Result<()> {
    if text.trim().is_empty() && attachments.is_empty() {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO draft_stash (stash_id, session_id, text, attachments, stashed_at) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (stash_id) DO UPDATE SET text = excluded.text, \
         attachments = excluded.attachments",
        params![
            id.to_string(),
            session,
            text,
            attach::to_json(attachments),
            now
        ],
    )
    .map(drop)
}

/// Ends the session's edit `id`, dropping what it holds; whether it was
/// open.
pub(crate) fn end(tx: &Connection, session: &str, id: ActionId) -> rusqlite::Result<bool> {
    tx.execute(
        "DELETE FROM queue_edits WHERE session_id = ?1 AND edit_id = ?2",
        [session, &id.to_string()],
    )
    .map(|n| n > 0)
}

/// Lets go of the prompts whose edits were abandoned: their sessions.
pub(crate) fn release_abandoned(db: &Connection, now: i64) -> rusqlite::Result<Vec<String>> {
    db.prepare_cached(
        "UPDATE queue_edits SET held_until = NULL WHERE held_until <= ?1 RETURNING session_id",
    )?
    .query_map([now], |r| r.get(0))?
    .collect()
}

/// How long until the next edit is abandoned, if one holds a prompt.
pub(crate) fn next_release(db: &Connection, now: i64) -> rusqlite::Result<Option<Duration>> {
    let at: Option<i64> = db
        .prepare_cached("SELECT min(held_until) FROM queue_edits")?
        .query_row([], |r| r.get(0))?;
    Ok(at.map(|at| Duration::from_millis(at.saturating_sub(now).max(0) as u64)))
}

/// Takes the queued `prompt` off the queue, kept for [`restore`].
pub(crate) fn remove(
    tx: &Connection,
    session: &str,
    prompt: ActionId,
    now: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM removed_prompts WHERE removed_at < ?1",
        [now - KEEP_REMOVED],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO removed_prompts (action_id, seq, session_id, text, attachments, \
         mode, queued_at, source, catch_up, goal, finding_cutoff, removed_at) \
         SELECT action_id, seq, session_id, text, attachments, mode, queued_at, source, \
         catch_up, goal, finding_cutoff, ?3 FROM prompts \
         WHERE session_id = ?1 AND action_id = ?2 AND status = 'queued'",
        params![session, prompt.to_string(), now],
    )?;
    tx.execute(
        "DELETE FROM prompts WHERE session_id = ?1 AND action_id = ?2 AND status = 'queued'",
        [session, &prompt.to_string()],
    )
    .map(drop)
}

/// The text and attachments of `prompt`, which [`remove`] took off the queue.
pub(crate) fn removed(
    tx: &Connection,
    session: &str,
    prompt: ActionId,
) -> rusqlite::Result<Option<(String, Vec<Attachment>)>> {
    tx.query_row(
        "SELECT text, attachments FROM removed_prompts WHERE session_id = ?1 AND action_id = ?2",
        [session, &prompt.to_string()],
        |r| {
            let attachments = attach::from_json(&r.get::<_, String>(1)?);
            Ok(attach::editable(r.get(0)?, attachments))
        },
    )
    .optional()
}

/// Puts `prompt`, which [`remove`] took off the queue, back in its place,
/// to resume the session from `resume_from` if its run has ended. Whether
/// it was there.
pub(crate) fn restore(
    tx: &Connection,
    session: &str,
    prompt: ActionId,
    resume_from: Option<&str>,
) -> rusqlite::Result<bool> {
    let restored = tx.execute(
        "INSERT INTO prompts (action_id, seq, session_id, text, attachments, mode, status, \
         queued_at, source, catch_up, goal, finding_cutoff, resume_from) \
         SELECT action_id, seq, session_id, text, attachments, mode, 'queued', queued_at, \
         source, catch_up, goal, finding_cutoff, ?3 FROM removed_prompts \
         WHERE session_id = ?1 AND action_id = ?2",
        params![session, prompt.to_string(), resume_from],
    )?;
    tx.execute(
        "DELETE FROM removed_prompts WHERE session_id = ?1 AND action_id = ?2",
        [session, &prompt.to_string()],
    )?;
    Ok(restored > 0)
}
