//! Retention: what chasmd deletes once nothing it serves needs it.
//!
//! A pass runs every `retention.prune_every` of the config file
//! ([`crate::config`]) on a thread of its own, once
//! recovery has finished with nothing blocking the scheduler, and on
//! `chasm ctl prune`. Each rule deletes in batches of [`BATCH`] rows, one
//! short transaction each, so client actions never wait long for the
//! database; files are read and unlinked with no lock held. Freed pages
//! are reused by later writes, so the file stops growing rather than
//! shrinking.
//!
//! Everything older than the config's `retention.keep` (seven days by
//! default) goes, except what the product still reads:
//!
//! - **receipts** stored, and of actions whose IDs were made, before the
//!   window, except the one of the action a session's disposition names,
//!   which its undo looks up. An action with no receipt whose ID was made
//!   before the latest cutoff is refused as `Expired` ([`expired`]), so a
//!   client retrying it late can't carry it out twice.
//! - **outbox rows** past pending, with their prompts: every written or
//!   retired row of a run that ended and isn't its session's current run;
//!   of a current run only prompts and context probes, keeping
//!   the latest prompt that waited for a turn (the scheduler's
//!   [`in_flight`](crate::scheduler::in_flight) reads it) and the latest
//!   context probe (it stops the scheduler probing that turn again).
//!   A prompt with attachments or sent by another agent is kept with its
//!   row: a transcript rebuilt from the runs' files finds its attachments
//!   and its sender through them. So is one that carried a rewind's
//!   earlier conversation: the transcript shows only what was typed, and
//!   the rewind isn't owed it again. So is one too long to go in full
//!   ([`chasm_model::by_file`]): the agent was given a file of it, which
//!   lasts as long as its row. A prompt row that is uncertain,
//!   failed or unsent and not retired is kept: it still offers Resend or
//!   Discard. Only prompts offer them, so a settled row of any other kind
//!   goes whatever its status, once its run ended. A current run's answers
//!   are kept: one to a request the agent
//!   hasn't closed tells a second answer it was answered. A written row's
//!   payload is dropped when it is written
//!   ([`crate::outbox::resolve`]).
//! - **rate-limit continuation records** of runs that aren't their
//!   session's current run, and **stopped-command notes** a written prompt
//!   carried: neither is read again.
//! - **resume attempts**, except the one that started a session's current
//!   run, which names the provider session it continues, and the latest
//!   from its current run, which says why a resume is blocked.
//! - **Claude transcript copies** a later run of the same provider session
//!   superseded with its own copy: a resume compares only the latest.
//!   Their rows stay, so the run isn't captured again.
//! - **attachment files** no draft, prompt, worktree operation or
//!   conversation a fork or handover copied names, nor any prompt too long
//!   to go in full is the content of,
//!   last stored or sent to an agent before the window, and temporary
//!   files left by a writer that died. An agent sees each file's path and
//!   may pass it on to another agent in text no list names: a send
//!   refreshes the file ([`attachments::refresh`]), so it lasts as long as
//!   the prompt that sent it and at least a window past its last send. A file is moved aside before it is deleted and put back if
//!   it was stored or named meanwhile. The name an agent reads a text by
//!   ([`attachments::text_file`]) goes as its file does, and a file from
//!   another machine ([`attachments::Incoming`]) by the same rules.
//! - **checkpoints** of the prompts a rewind discarded, and its undo ref,
//!   once it can't be undone ([`crate::checkpoints::stale`]), whatever
//!   their age.
//! - **uncommitted changes** a discard or a rebase of the git tool took,
//!   after thirty days, but not those a rebase set aside that never went
//!   back ([`crate::worktree::git::prune`]).
//!
//! Transcripts (the runs' files) and rows bounded by the number of
//! sessions, terminals and projects are kept: sessions are deleted only by
//! discarding or deleting them, and an archived one can be restored. Among
//! them is each session's prompt history ([`crate::prompts`]), which the
//! composer recalls after the prompts' own rows are gone.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::thread;
use std::time::{Duration, SystemTime};

use chasm_core::attachments;
use chasm_model::{ActionId, INLINE_TEXT};
use rusqlite::{Connection, TransactionBehavior, params};

use crate::outbox::IntentId;
use crate::{Shared, now_ms};

/// Rows deleted per transaction.
pub const BATCH: usize = 500;

/// How long, in ms, what isn't kept for a reason survives.
fn retain_ms(shared: &Shared) -> i64 {
    i64::try_from(shared.settings.config().retention.keep.as_millis()).unwrap_or(i64::MAX)
}

/// Whether `action`, which has no receipt, is too old to be decided: a
/// receipt it had may be gone, so carrying it out now could repeat it. An
/// action ID carries the time its client made it, and receipts are deleted
/// only for IDs made before the latest cutoff, which never moves back.
pub fn expired(db: &Connection, action: ActionId) -> rusqlite::Result<bool> {
    let before: i64 = db.query_row(
        "SELECT receipts_pruned_before FROM daemon WHERE id = 1",
        [],
        |r| r.get(0),
    )?;
    Ok(i64::try_from(action.0.timestamp_ms()).unwrap_or(i64::MAX) < before)
}

pub use chasm_protocol::ctl::Pruned;

/// Runs a pass every `retention.prune_every` while chasmd runs, the
/// interval read again after each wait.
pub(crate) fn spawn(shared: Weak<Shared>) {
    let _ = thread::Builder::new()
        .name("chasmd-prune".into())
        .spawn(move || {
            loop {
                let Some(interval) = shared
                    .upgrade()
                    .map(|s| s.settings.config().retention.prune_every)
                else {
                    return;
                };
                thread::sleep(interval);
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if !shared.state().global_blockers().is_empty() {
                    continue;
                }
                match run(&shared, now_ms()) {
                    Ok(p) if !p.is_empty() => eprintln!("chasmd: pruned {p}"),
                    Ok(_) => {}
                    Err(e) => eprintln!("chasmd: cannot prune: {e}"),
                }
            }
        });
}

/// One pass at `now`.
pub fn run(shared: &Shared, now: i64) -> Result<Pruned, String> {
    let cutoff = now - retain_ms(shared);
    let mut pruned = Pruned::default();
    let db = |f: &mut dyn FnMut(&Connection) -> rusqlite::Result<usize>| {
        batched(shared, f).map_err(|e| e.to_string())
    };
    pruned.payloads = db(&mut |tx| release_payloads(tx))?;
    pruned.receipts = db(&mut |tx| receipts(tx, cutoff))?;
    let mut prompts = 0;
    pruned.outbox = db(&mut |tx| {
        let (rows, p) = outbox(tx, cutoff)?;
        prompts += p;
        Ok(rows)
    })?;
    pruned.prompts = prompts;
    pruned.resume_attempts = db(&mut |tx| resume_attempts(tx, cutoff))?;
    db(&mut |tx| crate::schedule::prune(tx, cutoff))?;
    db(&mut |tx| auto_continues(tx, cutoff))?;
    db(&mut |tx| reports(tx, cutoff))?;
    db(&mut |tx| crate::remote::prune_activity(tx, cutoff))?;
    db(&mut |tx| crate::report::prune_obligations(tx, cutoff))?;
    crate::transfer::cleanup_abandoned_staging_at(
        shared,
        now,
        crate::transfer::DEFAULT_STAGING_TTL_MS,
    )
    .map_err(|e| format!("cleanup abandoned staging: {e:?}"))?;
    db(&mut |tx| stopped_jobs(tx, cutoff))?;
    db(&mut |tx| blank_wake_prompts(tx, cutoff))?;
    let (copies, bytes) = transcript_copies(shared).map_err(|e| e.to_string())?;
    pruned.transcript_copies = copies;
    pruned.file_bytes += bytes;
    let (files, bytes) = attachment_files(shared, cutoff).map_err(|e| e.to_string())?;
    pruned.attachments = files;
    pruned.file_bytes += bytes;
    pruned.checkpoints = crate::checkpoints::stale(shared)?
        + crate::rewind::delete_dropped(shared)
        + crate::worktree::git::prune(shared, now)?;
    Ok(pruned)
}

/// Runs `f`, which deletes at most [`BATCH`] rows, in transactions of
/// its own until it deletes fewer, letting go of the database between
/// them. Returns the rows deleted.
fn batched(
    shared: &Shared,
    f: &mut dyn FnMut(&Connection) -> rusqlite::Result<usize>,
) -> rusqlite::Result<u64> {
    let mut total = 0;
    loop {
        let mut db = shared.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let n = f(&tx)?;
        tx.commit()?;
        drop(db);
        total += n as u64;
        if n < BATCH {
            return Ok(total);
        }
    }
}

/// Drops the payloads of rows retired, and of any written row still holding
/// one. A retired row keeps its payload until this runs.
fn release_payloads(tx: &Connection) -> rusqlite::Result<usize> {
    tx.execute(
        &format!(
            "UPDATE outbox SET payload = x'' WHERE rowid IN (SELECT rowid FROM outbox \
             WHERE (status = 'written' OR retired_by IS NOT NULL) AND length(payload) > 0 \
             LIMIT {BATCH})"
        ),
        [],
    )
}

/// Deletes receipts stored before `cutoff` whose action IDs were made
/// before it too, but those an undo looks for, and records the cutoff for
/// [`expired`].
fn receipts(tx: &Connection, cutoff: i64) -> rusqlite::Result<usize> {
    tx.execute(
        "UPDATE daemon SET receipts_pruned_before = max(receipts_pruned_before, ?1) \
         WHERE id = 1",
        [cutoff],
    )?;
    // ULIDs sort as their times do: every ID made before the cutoff sorts
    // before the cutoff's first.
    let first = ActionId(ulid::Ulid::from_parts(cutoff.max(0) as u64, 0)).to_string();
    tx.execute(
        &format!(
            "DELETE FROM receipts WHERE rowid IN (SELECT rowid FROM receipts \
             WHERE created_at < ?1 AND action_id < ?2 AND action_id NOT IN \
             (SELECT action_id FROM dispositions WHERE action_id IS NOT NULL) LIMIT {BATCH})"
        ),
        params![cutoff, first],
    )
}

/// Deletes a batch of outbox rows and their prompts. Returns the rows and
/// the prompts deleted. A prompt with a `turn_checkpoints` row can be
/// rewound to, which needs its row: it stays until the row goes
/// ([`crate::checkpoints`]).
fn outbox(tx: &Connection, cutoff: i64) -> rusqlite::Result<(usize, u64)> {
    // A row's run is current while its session's current_run names it,
    // ended or not: a resume starts from there, and the scheduler reads
    // it.
    let context = IntentId::like_sql(IntentId::CONTEXT);
    let dispatch = IntentId::like_sql(IntentId::DISPATCH);
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT o.intent_id FROM outbox o \
         WHERE o.created_at < ?1 AND o.status <> 'pending' \
         AND (o.status = 'written' OR o.retired_by IS NOT NULL \
           OR NOT EXISTS (SELECT 1 FROM prompts p WHERE p.intent_id = o.intent_id)) \
         AND NOT EXISTS (SELECT 1 FROM prompts p WHERE p.intent_id = o.intent_id \
           AND (p.attachments <> '[]' OR p.source IS NOT NULL \
             OR p.catch_up IS NOT NULL OR p.notes <> 0 \
             OR length(CAST(p.text AS BLOB)) > {INLINE_TEXT} OR EXISTS (SELECT 1 FROM turn_checkpoints c \
               WHERE c.session_id = p.session_id AND c.action_id = p.action_id))) \
         AND ( \
           (EXISTS (SELECT 1 FROM runs r WHERE r.session_id = o.session_id \
              AND r.run_id = o.run_id) \
            AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.session_id = o.session_id \
              AND s.current_run = o.run_id)) \
           OR (o.intent_id LIKE {context} AND EXISTS (SELECT 1 FROM outbox c \
              WHERE c.session_id = o.session_id AND c.run_id = o.run_id \
              AND c.intent_id LIKE {context} AND c.seq > o.seq)) \
           OR (o.intent_id LIKE {dispatch} AND NOT EXISTS (SELECT 1 FROM prompts p \
              WHERE p.intent_id = o.intent_id AND p.wait_turn IS NOT NULL \
              AND NOT EXISTS (SELECT 1 FROM prompts p2 JOIN outbox o2 \
                ON o2.intent_id = p2.intent_id WHERE p2.session_id = p.session_id \
                AND p2.run = p.run AND p2.status = 'dispatched' \
                AND p2.wait_turn IS NOT NULL AND o2.seq > o.seq))) \
         ) LIMIT {BATCH}"
    ))?;
    let intents: Vec<String> = stmt
        .query_map([cutoff], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut prompts = 0;
    for intent in &intents {
        prompts += tx.execute(
            &format!(
                "DELETE FROM prompts WHERE intent_id = ?1 AND status = 'dispatched' \
                 AND attachments = '[]' AND source IS NULL AND catch_up IS NULL AND notes = 0 \
                 AND length(CAST(text AS BLOB)) <= {INLINE_TEXT}"
            ),
            [intent],
        )? as u64;
        tx.execute("DELETE FROM outbox WHERE intent_id = ?1", [intent])?;
    }
    Ok((intents.len(), prompts))
}

/// Deletes the records of rate-limit continuations made before `cutoff`,
/// except those of a session's current run, whose episode may still be
/// seen again: a record only stops an episode being continued twice, and
/// the prompt that continued it starts a turn that ends an earlier run's.
fn auto_continues(tx: &Connection, cutoff: i64) -> rusqlite::Result<usize> {
    tx.execute(
        &format!(
            "DELETE FROM auto_continues WHERE rowid IN (SELECT a.rowid FROM auto_continues a \
             WHERE a.at_ms < ?1 AND NOT EXISTS (SELECT 1 FROM sessions s \
               WHERE s.session_id = a.session_id \
               AND a.cause_id LIKE 'limit:' || s.session_id || ':' || s.current_run || ':%') \
             LIMIT {BATCH})"
        ),
        [cutoff],
    )
}

/// Deletes the records of reports made before `cutoff`: a turn is reported
/// only within [`crate::report::RECENT`] of its end, its agent's last
/// activity or [`crate::report::WORK_WAIT`], which the retention outlasts.
fn reports(tx: &Connection, cutoff: i64) -> rusqlite::Result<usize> {
    tx.execute(
        &format!(
            "DELETE FROM reports WHERE rowid IN \
             (SELECT rowid FROM reports WHERE at_ms < ?1 LIMIT {BATCH})"
        ),
        [cutoff],
    )
}

/// Deletes the notes of stopped commands stopped before `cutoff` that no
/// prompt owes the agent again: those carried by a prompt written to it. A
/// note not yet carried, or whose prompt is not written, stays: the next
/// prompt tells it.
fn stopped_jobs(tx: &Connection, cutoff: i64) -> rusqlite::Result<usize> {
    tx.execute(
        &format!(
            "DELETE FROM stopped_jobs WHERE id IN (SELECT n.id FROM stopped_jobs n \
             WHERE n.stopped_at < ?1 AND n.carried_by IS NOT NULL \
             AND NOT EXISTS (SELECT 1 FROM prompts p JOIN outbox o ON o.intent_id = p.intent_id \
               WHERE p.session_id = n.session_id AND p.action_id = n.carried_by \
               AND o.status <> 'written') LIMIT {BATCH})"
        ),
        [cutoff],
    )
}

/// Blanks the text of the prompts chasm sent on its own, written to the
/// agent before `cutoff`: a heartbeat's prompt is the user's own words, and
/// the transcript, not this row, is where it stays. The row itself stays
/// (nothing else holds its `source`, and the outbox row that points at it
/// is kept for as long as it is). A prompt that carries attachments, a
/// catch-up, notes or a rewind checkpoint keeps its text: those read it back.
fn blank_wake_prompts(tx: &Connection, cutoff: i64) -> rusqlite::Result<usize> {
    tx.execute(
        &format!(
            "UPDATE prompts SET text = '' WHERE seq IN (SELECT p.seq FROM prompts p \
             WHERE p.status = 'dispatched' AND p.text <> '' \
             AND p.source LIKE '{{\"Chasm\":%' AND p.attachments = '[]' \
             AND p.catch_up IS NULL AND p.notes = 0 \
             AND EXISTS (SELECT 1 FROM outbox o WHERE o.intent_id = p.intent_id \
               AND o.status = 'written' AND o.created_at < ?1) \
             AND NOT EXISTS (SELECT 1 FROM turn_checkpoints c \
               WHERE c.session_id = p.session_id AND c.action_id = p.action_id) \
             LIMIT {BATCH})"
        ),
        [cutoff],
    )
}

fn resume_attempts(tx: &Connection, cutoff: i64) -> rusqlite::Result<usize> {
    tx.execute(
        &format!(
            "DELETE FROM resume_attempts WHERE attempt_id IN (SELECT a.attempt_id \
             FROM resume_attempts a WHERE a.created_at < ?1 AND NOT EXISTS \
             (SELECT 1 FROM sessions s WHERE s.session_id = a.session_id \
              AND (s.current_run = a.new_run OR (s.current_run = a.from_run \
                AND NOT EXISTS (SELECT 1 FROM resume_attempts b \
                  WHERE b.session_id = a.session_id AND b.from_run = a.from_run \
                  AND b.attempt_id > a.attempt_id)))) LIMIT {BATCH})"
        ),
        [cutoff],
    )
}

/// Deletes the Claude transcript copies that a later run's copy of the same
/// provider session begins with, and forgets their paths. A later copy that
/// doesn't, as of a transcript Claude started over after its cleanup deleted
/// the first, leaves the earlier one the only one of its conversation.
fn transcript_copies(shared: &Shared) -> io::Result<(u64, u64)> {
    let _deleting = shared.pruning.lock().unwrap_or_else(|e| e.into_inner());
    let pairs: Vec<(String, String, PathBuf, PathBuf)> = shared
        .with_db(|db| {
            let mut stmt = db.prepare(
                "SELECT j.session_id, j.run_id, j.copy_path, k.copy_path FROM run_jsonl j \
                 JOIN run_jsonl k ON k.session_id = j.session_id \
                   AND k.provider_session_id = j.provider_session_id AND k.state = 'copied' \
                   AND k.copy_path IS NOT NULL AND k.len >= j.len \
                   AND CAST(k.run_id AS INTEGER) > CAST(j.run_id AS INTEGER) \
                 WHERE j.state = 'copied' AND j.copy_path IS NOT NULL \
                 ORDER BY j.rowid, CAST(k.run_id AS INTEGER)",
            )?;
            stmt.query_map([], |r| {
                let path = |i| Ok::<_, rusqlite::Error>(PathBuf::from(r.get::<_, String>(i)?));
                Ok((r.get(0)?, r.get(1)?, path(2)?, path(3)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(io::Error::other)?;
    let mut superseded: Vec<(String, String, PathBuf)> = Vec::new();
    for (session, run, path, later) in pairs {
        let is_last = |(s, r, _): &(String, String, PathBuf)| *s == session && *r == run;
        if superseded.last().is_some_and(is_last) {
            continue;
        }
        match begins_with(&later, &path) {
            Ok(true) => superseded.push((session, run, path)),
            Ok(false) => {}
            Err(e) => eprintln!("chasmd: keeping {}: {e}", path.display()),
        }
    }
    let (mut n, mut bytes) = (0, 0);
    for (session, run, path) in superseded {
        let len = fs::symlink_metadata(&path).map_or(0, |m| m.len());
        match fs::remove_file(&path) {
            Ok(()) => bytes += len,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        shared
            .with_db(|db| {
                db.execute(
                    "UPDATE run_jsonl SET copy_path = NULL WHERE session_id = ?1 \
                     AND run_id = ?2",
                    params![session, run],
                )
            })
            .map_err(io::Error::other)?;
        n += 1;
    }
    Ok((n, bytes))
}

/// Whether the file `later` begins with all of `earlier`, which counts as
/// empty if it is gone.
fn begins_with(later: &Path, earlier: &Path) -> io::Result<bool> {
    let open = |path: &Path| match fs::File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        file => file.map(Some),
    };
    let Some(later) = open(later)? else {
        return Ok(false);
    };
    let Some(earlier) = open(earlier)? else {
        return Ok(true);
    };
    let len = earlier.metadata()?.len();
    crate::slim::same_bytes(&earlier, io::Read::take(&later, len))
}

/// The timelines sessions were started with, copied from another's.
const COPIED: &str =
    "SELECT items FROM session_forks UNION ALL SELECT items FROM session_handovers";

/// The attachment files every draft, stashed draft, prompt, queued prompt
/// being edited or taken off the queue, worktree
/// operation's first prompt and copied conversation names, and those of
/// the prompts too long to go in full. `None` if one of their lists
/// doesn't decode: then nothing is known to be unused.
fn named_attachments(db: &Connection) -> rusqlite::Result<Option<HashSet<String>>> {
    let mut stmt = db.prepare(&format!(
        "SELECT attachments FROM drafts WHERE attachments <> '[]' \
         UNION ALL SELECT attachments FROM draft_stash WHERE attachments <> '[]' \
         UNION ALL SELECT attachments FROM queue_edits WHERE attachments <> '[]' \
         UNION ALL SELECT attachments FROM removed_prompts WHERE attachments <> '[]' \
         UNION ALL SELECT attachments FROM prompts WHERE attachments <> '[]' \
         UNION ALL SELECT json_extract(request, '$.attachments') FROM worktree_ops \
           WHERE json_type(request, '$.attachments') = 'array' \
         UNION ALL SELECT json_extract(i.value, '$.body.UserMessage.attachments') \
           FROM ({COPIED}) f, json_each(f.items) i \
           WHERE json_type(i.value, '$.body.UserMessage.attachments') = 'array'"
    ))?;
    let mut named = HashSet::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let json: String = row.get(0)?;
        let Ok(list) = serde_json::from_str::<Vec<chasm_model::Attachment>>(&json) else {
            return Ok(None);
        };
        named.extend(
            list.iter()
                .filter_map(|a| Some(a.blob()?.as_str().to_owned())),
        );
        // The directory a file is in, which is the ID of one from another
        // machine.
        let dir = |path| Path::new(path).parent()?.file_name()?.to_str();
        named.extend(
            (list.iter().filter_map(chasm_model::Attachment::path))
                .filter_map(|path| Some(dir(path)?.to_owned())),
        );
    }
    let mut stmt = db.prepare(&format!(
        "SELECT text FROM prompts WHERE length(CAST(text AS BLOB)) > {INLINE_TEXT} \
         UNION ALL SELECT json_extract(i.value, '$.body.UserMessage.text') \
           FROM ({COPIED}) f, json_each(f.items) i \
           WHERE length(CAST(json_extract(i.value, '$.body.UserMessage.text') AS BLOB)) \
             > {INLINE_TEXT}"
    ))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        named.insert(attachments::id_of(row.get_ref(0)?.as_bytes()?));
    }
    Ok(Some(named))
}

/// Whether a draft, stashed draft, prompt, worktree operation or copied
/// conversation names attachment file `id`, or the file from another
/// machine with that ID. A list that doesn't decode may
/// name it.
fn named(db: &Connection, id: &str) -> rusqlite::Result<bool> {
    db.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM drafts WHERE instr(attachments, ?1) > 0) \
         OR EXISTS (SELECT 1 FROM draft_stash WHERE instr(attachments, ?1) > 0) \
         OR EXISTS (SELECT 1 FROM queue_edits WHERE instr(attachments, ?1) > 0) \
         OR EXISTS (SELECT 1 FROM removed_prompts WHERE instr(attachments, ?1) > 0) \
         OR EXISTS (SELECT 1 FROM prompts WHERE instr(attachments, ?1) > 0) \
         OR EXISTS (SELECT 1 FROM worktree_ops WHERE instr(request, ?1) > 0) \
         OR EXISTS (SELECT 1 FROM ({COPIED}) WHERE instr(items, ?1) > 0)"
        ),
        [id],
        |r| r.get(0),
    )
}

/// Prefix of a file [`attachment_files`] moved aside to delete.
const ASIDE: &str = ".gc-";

/// Deletes the attachment files nothing names that were last stored or
/// sent before `cutoff`: the app stores a file before a draft names it,
/// and storing it again or sending it refreshes its time
/// ([`attachments::store`], [`attachments::refresh`]).
///
/// A file is first moved aside, so a store from then on writes it anew,
/// and deleted only if, moved, it is still old and unnamed, with the
/// database held so nothing names it meanwhile; otherwise it is put back.
/// One a pass left aside is put back if named, else deleted.
///
/// The names agents read texts by go the same way, uncounted: each is
/// another name of a file counted here.
fn attachment_files(shared: &Shared, cutoff: i64) -> io::Result<(u64, u64)> {
    let Some(listed) = shared
        .with_db(named_attachments)
        .map_err(io::Error::other)?
    else {
        eprintln!("chasmd: an attachment list doesn't decode; no attachment file is pruned");
        return Ok((0, 0));
    };
    files_in(
        shared,
        &attachments::texts_dir(&shared.paths.data_dir),
        &listed,
        cutoff,
    )?;
    let (files, bytes) = files_in(shared, &attachments::dir(&shared.paths), &listed, cutoff)?;
    let (incoming, incoming_bytes) = incoming_files(shared, &listed, cutoff)?;
    Ok((files + incoming, bytes + incoming_bytes))
}

/// Deletes the files from other machines ([`attachments::Incoming`]) that
/// nothing in `listed` names and that arrived or were last sent before
/// `cutoff`, and those whose arrival broke off. Each has a directory of its
/// own, which its ID names. Nothing brings one back, so it goes with the
/// database held, in which nothing names it.
fn incoming_files(
    shared: &Shared,
    listed: &HashSet<String>,
    cutoff: i64,
) -> io::Result<(u64, u64)> {
    let texts = attachments::texts_dir(&shared.paths.data_dir);
    attachments::sweep_partial(&texts);
    let entries = match fs::read_dir(&texts) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(e) => return Err(e),
    };
    let cutoff = SystemTime::UNIX_EPOCH + Duration::from_millis(cutoff.max(0) as u64);
    let (mut n, mut bytes) = (0, 0);
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|n| attachments::is_incoming_id(n)) else {
            continue;
        };
        let stale = |path: &Path| {
            fs::symlink_metadata(path)
                .is_ok_and(|m| m.is_dir() && m.modified().is_ok_and(|at| at < cutoff))
        };
        let path = entry.path();
        if listed.contains(id) || !stale(&path) {
            continue;
        }
        let db = shared.db();
        if named(&db, id).map_err(io::Error::other)? || !stale(&path) {
            continue;
        }
        bytes += (fs::read_dir(&path)?.flatten())
            .filter_map(|e| Some(e.metadata().ok()?.len()))
            .sum::<u64>();
        fs::remove_dir_all(&path)?;
        drop(db);
        n += 1;
    }
    Ok((n, bytes))
}

/// [`attachment_files`] of one directory, whose files are named by their
/// attachment's ID, or by it and `.txt`.
fn files_in(
    shared: &Shared,
    dir: &Path,
    listed: &HashSet<String>,
    cutoff: i64,
) -> io::Result<(u64, u64)> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(e) => return Err(e),
    };
    let cutoff = SystemTime::UNIX_EPOCH + Duration::from_millis(cutoff.max(0) as u64);
    let stale = |path: &Path| {
        fs::symlink_metadata(path)
            .ok()
            .filter(|m| m.file_type().is_file())
            .and_then(|m| Some((m.modified().ok()?, m.len())))
            .filter(|(at, _)| *at < cutoff)
    };
    let (mut n, mut bytes) = (0, 0);
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let (file, aside) = match name.strip_prefix(ASIDE) {
            Some(file) => (file, true),
            None => (name, false),
        };
        let id = file.strip_suffix(".txt").unwrap_or(file);
        let is_listed = listed.contains(id);
        if is_listed && !aside {
            continue;
        }
        let path = dir.join(file);
        let moved = dir.join(format!("{ASIDE}{file}"));
        if !aside {
            if stale(&path).is_none() {
                continue;
            }
            match fs::rename(&path, &moved) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
        }
        // A store that kept the file refreshed it before it was moved, or
        // finds it gone and writes it again.
        let db = shared.db();
        let unnamed = !is_listed && !named(&db, id).map_err(io::Error::other)?;
        match stale(&moved) {
            Some((_, len)) if unnamed => {
                fs::remove_file(&moved)?;
                n += 1;
                bytes += len;
            }
            _ => {
                drop(db);
                // One stored anew since is the same bytes.
                if fs::symlink_metadata(&path).is_ok() {
                    fs::remove_file(&moved)?;
                } else {
                    fs::rename(&moved, &path)?;
                }
            }
        }
    }
    Ok((n, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        (dir, db)
    }

    fn count(db: &Connection, table: &str) -> i64 {
        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn ids(db: &Connection, sql: &str) -> Vec<String> {
        let mut stmt = db.prepare(sql).unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn action(ms: i64) -> String {
        ActionId(ulid::Ulid::from_parts(ms as u64, 1)).to_string()
    }

    #[test]
    fn old_receipts_go_but_a_disposition_keeps_its_own() {
        let (_dir, db) = db();
        let (old, snooze, new, ahead) = (action(10), action(11), action(1000), action(9000));
        for (id, at) in [(&old, 10), (&snooze, 10), (&new, 1000), (&ahead, 10)] {
            db.execute(
                "INSERT INTO receipts (action_id, payload_hash, result, created_at) \
                 VALUES (?1, zeroblob(32), '{}', ?2)",
                params![id, at],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO dispositions (session_id, generation, kind, since_ms, baseline, \
             action_id) VALUES ('s', 1, 'snoozed', 10, '[]', ?1)",
            [&snooze],
        )
        .unwrap();
        assert_eq!(receipts(&db, 500).unwrap(), 1);
        // A receipt stored early for an ID made later stays until the ID
        // is past the cutoff too.
        let mut want = vec![snooze, new, ahead];
        want.sort();
        assert_eq!(
            ids(&db, "SELECT action_id FROM receipts ORDER BY action_id"),
            want
        );
    }

    #[test]
    fn an_action_made_before_the_latest_cutoff_is_expired() {
        let (_dir, db) = db();
        let at = |ms: i64| ActionId(ulid::Ulid::from_parts(ms as u64, 1));
        assert!(!expired(&db, at(1)).unwrap(), "nothing pruned yet");
        receipts(&db, 500).unwrap();
        assert!(expired(&db, at(499)).unwrap());
        assert!(!expired(&db, at(500)).unwrap());
        // A later pass with an earlier cutoff, as after the clock moved
        // back or the window grew, doesn't bring older IDs back.
        receipts(&db, 100).unwrap();
        assert!(expired(&db, at(499)).unwrap());
    }

    /// Enqueues prompt `action` dispatched to `run` with `status`, and its
    /// outbox row, at `at`.
    fn prompt(db: &Connection, run: &str, action: &str, status: &str, wait: bool, at: i64) {
        let intent = format!("dispatch:s:{run}:{action}");
        crate::outbox::enqueue_action(
            db,
            crate::outbox::Intent {
                id: &intent,
                session: "s",
                run,
                kind: "user",
                payload: b"x",
                action: None,
            },
            at,
        )
        .unwrap();
        db.execute(
            "UPDATE outbox SET status = ?1 WHERE intent_id = ?2",
            [status, &intent],
        )
        .unwrap();
        db.execute(
            "INSERT INTO prompts (action_id, session_id, text, mode, status, run, intent_id, \
             wait_turn, queued_at) VALUES (?1, 's', 'hi', 'queue', 'dispatched', ?2, ?3, ?4, ?5)",
            rusqlite::params![action, run, intent, wait.then_some(""), at],
        )
        .unwrap();
    }

    #[test]
    fn written_prompts_go_with_their_rows_but_the_latest_of_the_current_run_stays() {
        let (_dir, db) = db();
        db.execute_batch(
            "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
             VALUES ('s', 'p', '/', '2', 0); \
             INSERT INTO runs (session_id, run_id, end_reason, ended_at) \
             VALUES ('s', '1', 'exited', 0);",
        )
        .unwrap();
        // Run 1 ended and isn't current: everything written goes.
        prompt(&db, "1", "a", "written", true, 10);
        prompt(&db, "1", "b", "written", true, 10);
        // Offered for Resend: kept.
        prompt(&db, "1", "c", "uncertain", true, 10);
        // Run 2 is current: the latest that waited for a turn stays, and
        // what is pending.
        prompt(&db, "2", "d", "written", true, 10);
        prompt(&db, "2", "e", "written", true, 10);
        prompt(&db, "2", "f", "written", false, 10);
        prompt(&db, "2", "g", "written", true, 1000);
        prompt(&db, "2", "h", "pending", true, 10);
        assert_eq!(outbox(&db, 500).unwrap(), (5, 5));
        assert_eq!(
            ids(&db, "SELECT action_id FROM prompts ORDER BY action_id"),
            ["c", "g", "h"]
        );
        assert_eq!(count(&db, "outbox"), 3);
        // Once past the window g goes too: h, still on its way, is the
        // latest that waited for a turn.
        assert_eq!(outbox(&db, 5000).unwrap(), (1, 1));
        assert_eq!(
            ids(&db, "SELECT action_id FROM prompts ORDER BY action_id"),
            ["c", "h"]
        );
    }

    #[test]
    fn a_worktree_operations_first_prompt_names_its_attachments() {
        let (_dir, db) = db();
        let blob = "a".repeat(64);
        let request = format!(
            r#"{{"prompt":"x","attachments":[{{"Text":{{"blob":"{blob}","bytes":1,"lines":1}}}}]}}"#
        );
        db.execute(
            "INSERT INTO worktree_ops (op_id, kind, project_id, state, plan, request, step, \
             started_at, updated_at) VALUES ('o', 'create', 'p', 'failed', '{}', ?1, 0, 0, 0)",
            [&request],
        )
        .unwrap();
        db.execute(
            "INSERT INTO worktree_ops (op_id, kind, project_id, state, plan, request, step, \
             started_at, updated_at) VALUES ('q', 'create', 'p', 'failed', '{}', '{}', 0, 0, 0)",
            [],
        )
        .unwrap();
        let named_all = named_attachments(&db).unwrap().unwrap();
        assert_eq!(named_all, HashSet::from([blob.clone()]));
        assert!(named(&db, &blob).unwrap());
        assert!(!named(&db, &"b".repeat(64)).unwrap());
    }

    #[test]
    fn a_copied_conversation_names_its_attachments_and_long_prompts() {
        let (_dir, db) = db();
        let blob = "a".repeat(64);
        let long = "é".repeat(INLINE_TEXT as usize / 2 + 1);
        let said = |text: &str, attachments: Vec<chasm_model::Attachment>| chasm_model::Item {
            id: chasm_model::ItemId::user("u"),
            scope: chasm_model::ScopeId::Main {},
            parent: None,
            turn: None,
            status: chasm_model::ItemStatus::Complete,
            at_ms: 0,
            body: chasm_model::ItemBody::UserMessage {
                text: text.into(),
                action: None,
                attachments,
                source: None,
                steers: None,
            },
        };
        let paste = chasm_model::Attachment::Text {
            blob: blob.parse().unwrap(),
            bytes: 1,
            lines: 1,
            terminal: None,
        };
        let items = serde_json::to_string(&[said("x", vec![paste]), said(&long, vec![])]).unwrap();
        db.execute(
            "INSERT INTO session_forks (session_id, source_session, resume_at, items) \
             VALUES ('f', 'gone', '', ?1)",
            [&items],
        )
        .unwrap();
        let handed = "c".repeat(64);
        db.execute(
            "INSERT INTO session_handovers (session_id, action_id, source_session, \
             source_harness, items) VALUES ('h', 'a', 'gone', 'codex', ?1)",
            [items.replace(&blob, &handed)],
        )
        .unwrap();
        let listed = named_attachments(&db).unwrap().unwrap();
        let long = attachments::id_of(long.as_bytes());
        assert_eq!(listed, HashSet::from([blob.clone(), handed.clone(), long]));
        assert!(named(&db, &blob).unwrap() && named(&db, &handed).unwrap());
    }

    #[test]
    fn a_prompt_that_went_by_file_keeps_its_row_and_names_its_file() {
        let (_dir, db) = db();
        db.execute_batch(
            "INSERT INTO runs (session_id, run_id, end_reason, ended_at) \
             VALUES ('s', '1', 'exited', 0);",
        )
        .unwrap();
        let long = "x".repeat(INLINE_TEXT as usize + 1);
        for (action, text) in [("a", &long[1..]), ("b", &long[..])] {
            prompt(&db, "1", action, "written", true, 10);
            db.execute(
                "UPDATE prompts SET text = ?1 WHERE action_id = ?2",
                [text, action],
            )
            .unwrap();
        }
        outbox(&db, 100).unwrap();
        assert_eq!(ids(&db, "SELECT action_id FROM prompts"), ["b"]);
        assert_eq!(
            named_attachments(&db).unwrap().unwrap(),
            HashSet::from([attachments::id_of(long.as_bytes())])
        );
    }

    #[test]
    fn a_prompt_with_attachments_keeps_its_row() {
        let (_dir, db) = db();
        db.execute_batch(
            "INSERT INTO runs (session_id, run_id, end_reason, ended_at) \
             VALUES ('s', '1', 'exited', 0);",
        )
        .unwrap();
        prompt(&db, "1", "a", "written", true, 10);
        db.execute(
            "UPDATE prompts SET attachments = '[{\"x\":1}]' WHERE action_id = 'a'",
            [],
        )
        .unwrap();
        assert_eq!(outbox(&db, 500).unwrap(), (0, 0));
    }

    /// A prompt that can still be rewound to keeps its row, beside
    /// another of the same text that can't.
    #[test]
    fn a_prompt_with_a_checkpoint_keeps_its_row() {
        let (_dir, db) = db();
        db.execute_batch(
            "INSERT INTO runs (session_id, run_id, end_reason, ended_at) \
             VALUES ('s', '1', 'exited', 0);",
        )
        .unwrap();
        prompt(&db, "1", "a", "written", true, 10);
        prompt(&db, "1", "b", "written", true, 10);
        db.execute(
            "INSERT INTO turn_checkpoints (session_id, action_id, status, created_at) \
             VALUES ('s', 'a', 'not_git', 10)",
            [],
        )
        .unwrap();
        assert_eq!(outbox(&db, 500).unwrap(), (1, 1));
        assert_eq!(ids(&db, "SELECT action_id FROM prompts"), ["a"]);
        assert_eq!(count(&db, "outbox"), 1);
    }

    #[test]
    fn a_prompt_from_another_agent_keeps_its_row() {
        let (_dir, db) = db();
        db.execute_batch(
            "INSERT INTO runs (session_id, run_id, end_reason, ended_at) \
             VALUES ('s', '1', 'exited', 0);",
        )
        .unwrap();
        prompt(&db, "1", "a", "written", true, 10);
        prompt(&db, "1", "b", "written", true, 10);
        db.execute(
            "UPDATE prompts SET source = 'other' WHERE action_id = 'a'",
            [],
        )
        .unwrap();
        assert_eq!(outbox(&db, 500).unwrap(), (1, 1));
        assert_eq!(ids(&db, "SELECT action_id FROM prompts"), ["a"]);
    }

    #[test]
    fn a_wake_prompt_loses_its_text_after_the_cutoff_and_keeps_its_row() {
        let (_dir, db) = db();
        db.execute_batch(
            "INSERT INTO runs (session_id, run_id, end_reason, ended_at) \
             VALUES ('s', '1', 'exited', 0);",
        )
        .unwrap();
        for name in ["old", "new", "checked", "agent", "user"] {
            prompt(
                &db,
                "1",
                name,
                "written",
                true,
                if name == "new" { 900 } else { 10 },
            );
        }
        let chasm = r#"{"Chasm":{"reason":{"Heartbeat":{"id":"k3x9ab","once":true,"run":1}}}}"#;
        for name in ["old", "new", "checked"] {
            db.execute(
                "UPDATE prompts SET source = ?1 WHERE action_id = ?2",
                [chasm, name],
            )
            .unwrap();
        }
        db.execute(
            "UPDATE prompts SET source = '{\"Agent\":{\"session\":\"x\"}}' WHERE action_id = 'agent'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO turn_checkpoints (session_id, action_id, status, created_at) \
             SELECT session_id, action_id, 'ok', 0 FROM prompts WHERE action_id = 'checked'",
            [],
        )
        .unwrap();
        assert_eq!(blank_wake_prompts(&db, 500).unwrap(), 1);
        let text = |name: &str| -> String {
            db.query_row(
                "SELECT text FROM prompts WHERE action_id = ?1",
                [name],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(text("old"), "");
        // Too recent, rewindable, another agent's, the user's: untouched.
        for name in ["new", "checked", "agent", "user"] {
            assert_ne!(text(name), "", "{name}");
        }
        assert_eq!(count(&db, "prompts"), 5);
        assert_eq!(blank_wake_prompts(&db, 500).unwrap(), 0);
    }

    #[test]
    fn settled_rows_that_are_not_prompts_go_with_their_dead_run() {
        let (_dir, db) = db();
        db.execute_batch(
            "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
             VALUES ('s', 'p', '/', '2', 0); \
             INSERT INTO runs (session_id, run_id, end_reason, ended_at) \
             VALUES ('s', '1', 'exited', 0);",
        )
        .unwrap();
        for (intent, run, status) in [
            ("approve:s:1:a", "1", "uncertain"),
            ("raw:s:1:b", "1", "failed"),
            ("model:s:1:c", "1", "unsent"),
            ("approve:s:1:d", "1", "pending"),
            ("approve:s:2:e", "2", "uncertain"),
        ] {
            crate::outbox::enqueue(&db, intent, "s", run, "control", b"x", 10).unwrap();
            db.execute(
                "UPDATE outbox SET status = ?1 WHERE intent_id = ?2",
                [status, intent],
            )
            .unwrap();
        }
        // A prompt that offers Resend stays.
        prompt(&db, "1", "p", "uncertain", false, 10);
        assert_eq!(outbox(&db, 500).unwrap(), (3, 0));
        assert_eq!(
            ids(&db, "SELECT intent_id FROM outbox ORDER BY intent_id"),
            ["approve:s:1:d", "approve:s:2:e", "dispatch:s:1:p"]
        );
    }

    #[test]
    fn old_continuation_records_of_past_runs_and_carried_notes_go() {
        let (_dir, db) = db();
        db.execute_batch(
            "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
             VALUES ('s', 'p', '/', '2', 0); \
             INSERT INTO auto_continues (cause_id, session_id, action_id, at_ms) VALUES \
               ('limit:s:1:5', 's', 'a', 10), ('limit:s:2:5', 's', 'b', 10), \
               ('limit:s:1:6', 's', 'c', 1000);",
        )
        .unwrap();
        assert_eq!(auto_continues(&db, 500).unwrap(), 1);
        assert_eq!(
            ids(&db, "SELECT cause_id FROM auto_continues ORDER BY cause_id"),
            ["limit:s:1:6", "limit:s:2:5"]
        );

        prompt(&db, "2", "w", "written", false, 10);
        prompt(&db, "2", "u", "uncertain", false, 10);
        for (pid, by) in [(1, Some("w")), (2, Some("u")), (3, None), (4, Some("w"))] {
            db.execute(
                "INSERT INTO stopped_jobs (session_id, pid, start_us, command, stopped_at, \
                 carried_by) VALUES ('s', ?1, 0, 'c', ?2, ?3)",
                rusqlite::params![pid, if pid == 4 { 1000 } else { 10 }, by],
            )
            .unwrap();
        }
        assert_eq!(stopped_jobs(&db, 500).unwrap(), 1);
        assert_eq!(
            ids(
                &db,
                "SELECT CAST(pid AS TEXT) FROM stopped_jobs ORDER BY pid"
            ),
            ["2", "3", "4"]
        );
    }

    #[test]
    fn of_a_current_run_only_older_context_probes_go() {
        let (_dir, db) = db();
        db.execute(
            "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
             VALUES ('s', 'p', '/', '1', 0)",
            [],
        )
        .unwrap();
        for intent in [
            "context:s:1:1",
            "context:s:1:2",
            "approve:s:1:req",
            "model:s:1:act",
            "agy:s:1:init",
        ] {
            crate::outbox::enqueue(&db, intent, "s", "1", "control", b"x", 10).unwrap();
        }
        db.execute("UPDATE outbox SET status = 'written'", [])
            .unwrap();
        assert_eq!(outbox(&db, 500).unwrap(), (1, 0));
        assert_eq!(
            ids(&db, "SELECT intent_id FROM outbox ORDER BY intent_id"),
            [
                "agy:s:1:init",
                "approve:s:1:req",
                "context:s:1:2",
                "model:s:1:act"
            ]
        );
    }

    #[test]
    fn written_payloads_are_released() {
        let (_dir, db) = db();
        let row = crate::outbox::enqueue(&db, "a", "s", "1", "user", b"xyz", 1).unwrap();
        crate::outbox::enqueue(&db, "b", "s", "1", "user", b"xyz", 1).unwrap();
        // As a database from before resolve released them.
        db.execute(
            "UPDATE outbox SET status = 'uncertain', retired_by = 'r' WHERE intent_id = 'b'",
            [],
        )
        .unwrap();
        assert!(crate::outbox::resolve(&db, row.req_id, crate::outbox::Status::Written).unwrap());
        assert_eq!(release_payloads(&db).unwrap(), 1);
        assert_eq!(
            count(&db, "outbox WHERE length(payload) > 0"),
            0,
            "both released"
        );
        // Enqueueing a written intent again changes nothing.
        crate::outbox::enqueue(&db, "a", "s", "1", "user", b"xyz", 2).unwrap();
    }

    #[test]
    fn resume_attempts_keep_the_current_runs() {
        let (_dir, db) = db();
        db.execute_batch(
            "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
             VALUES ('s', 'p', '/', '3', 0); \
             INSERT INTO resume_attempts (session_id, from_run, new_run, check_result, \
             created_at) VALUES ('s', '1', '2', 'match', 10), ('s', '2', NULL, 'diverged', 10), \
             ('s', '2', '3', 'match', 10), ('s', '3', NULL, 'diverged', 10), \
             ('s', '3', NULL, 'diverged', 20), ('s', '3', NULL, 'diverged', 1000);",
        )
        .unwrap();
        assert_eq!(resume_attempts(&db, 500).unwrap(), 4);
        // The one that started run 3, and the latest from it, which says
        // why it can't resume.
        assert_eq!(
            ids(
                &db,
                "SELECT CAST(created_at AS TEXT) FROM resume_attempts ORDER BY attempt_id"
            ),
            ["10", "1000"]
        );
        // Kept past the window while the run is current.
        assert_eq!(resume_attempts(&db, 5000).unwrap(), 0);
    }
}
