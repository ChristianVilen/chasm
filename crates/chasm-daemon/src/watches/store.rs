//! Persistence of watches, their item memory, runs and finding batches.
//!
//! A check is a **claim**: [`claim`] takes one due active watch in an
//! immediate transaction, opens its run and counts the attempt, snapshotting
//! the watch's generation. Everything after that happens without the
//! database until [`finish`], which in one transaction closes the run only
//! if it is still the watch's open claim at the same generation and the
//! watch is still active, then writes the item memory, at most one finding
//! batch, the outcome and the next slot. A caller whose `finish` failed
//! closes the claim with [`abandon`]. Pausing, resuming and ending bump the
//! generation and close any open claim ([`pause`], [`resume`], [`end`]), so
//! a check that outlives one commits nothing. [`recover`] closes the claims
//! a previous chasmd left open.
//!
//! The stored spec is the JSON of a [`WatchSpec`]. Run results, pause and
//! end reasons are stored as the JSON of [`WatchRunOutcome`], [`WatchPause`]
//! and [`WatchEnd`]; a finding batch as a [`Card`], a
//! [`WatchFinding`](chasm_protocol::WatchFinding)
//! without its row fields. Item keys are stored as [`item_key`].
//!
//! Item memory lives for the life of the watch: ending one deletes it.
//! Beyond [`MAX_KEYS`] items a scan forgets those least recently seen, never
//! its own, so an item that returns after being forgotten is unknown to the
//! watch again: a new arrival, eligible to alert once more.
//! Finding batches stay with the session. A watch keeps its latest
//! [`KEEP_RUNS`] run summaries.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chasm_protocol::{
    FindingId, FindingItem, Repeat, WatchEnd, WatchKey, WatchPause, WatchRunOutcome, WatchSpec,
    WatchStage, WatchTrigger,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::rule::{self, Memory, Observation, Rule};
use crate::schedule::next_slot;

/// The most item keys a watch remembers, and the most distinct seeds it
/// starts with. A scan past it forgets the least recently seen keys.
pub(crate) const MAX_KEYS: u32 = 50_000;

/// How many run summaries a watch keeps.
const KEEP_RUNS: i64 = 20;

/// Checks in a row that failed, or complete scans in a row that were
/// inconclusive (failed checks between them don't break the run), before a
/// watch pauses.
pub(crate) const PAUSE_AFTER: u32 = 3;

/// An item's key as `watch_items` stores it and as seeds and ignored keys
/// are matched: JSON `[source, id]`.
pub(crate) fn item_key(key: &WatchKey) -> String {
    serde_json::to_string(&(&key.source, &key.id)).expect("strings encode")
}

/// Reads a stored `WatchSpec`.
pub(crate) fn parse_spec(text: &str) -> Result<WatchSpec, String> {
    serde_json::from_str(text).map_err(|e| format!("unreadable watch spec: {e}"))
}

/// The next slot of `spec` after `after`, never past the watch's expiry,
/// so an expiring watch falls due to end. A cron expression with no slot
/// left leaves only the expiry, if any.
fn next(spec: &WatchSpec, anchor: i64, after: i64, expires: Option<i64>) -> i64 {
    let slot = next_slot(&spec.proposal.repeat, anchor, after).unwrap_or(i64::MAX);
    expires.map_or(slot, |e| slot.min(e))
}

/// A finding batch as stored in `watch_findings.body`: a `WatchFinding`
/// without the fields its row holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Card {
    pub title: String,
    pub items: Vec<FindingItem>,
    /// Its items changed rather than newly matched.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
}

/// One record of a complete, validated scan, in the order its sources gave
/// them. A scan holds each key once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub key: WatchKey,
    /// The checking agent's verdict, `None` for an explicit unknown.
    pub verdict: Option<bool>,
    pub summary: String,
    pub reason: String,
    /// Read from the record, HTTP(S) only.
    pub link: Option<String>,
    /// A hash of the record as judged ([`super::observations::content`]).
    pub content: i64,
}

/// What a check came to: what [`super::runner::check`] returns and
/// [`finish`] commits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// A complete, validated scan.
    Scan(Vec<Found>),
    /// A source needs a sign-in or refused: pauses at once.
    Blocked(String),
    /// A transient failure: backs off, pauses after [`PAUSE_AFTER`].
    Failed { stage: WatchStage, reason: String },
    /// A transient timeout, as [`Outcome::Failed`].
    TimedOut(WatchStage),
    /// A failure a retry won't fix, such as a changed program: pauses at
    /// once for `pause`.
    Halt {
        stage: WatchStage,
        reason: String,
        pause: WatchPause,
    },
}

/// A claimed check: what it runs and what [`finish`] checks it against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Claim {
    pub watch: String,
    pub run: i64,
    pub generation: i64,
    pub session: String,
    /// The watch's spec, which can't change while the claim holds.
    pub spec: Arc<WatchSpec>,
}

/// The result of [`claim`].
#[derive(Debug, Default)]
pub(crate) struct Claimed {
    pub claim: Option<Claim>,
    /// Sessions with a watch that ended or paused instead of being claimed:
    /// expired, out of runs or with an unreadable spec.
    pub changed: Vec<String>,
}

/// The result of [`finish`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Finished {
    /// The check committed. `batch_id` is its finding batch, if it found
    /// anything; publishing it is the caller's.
    Committed {
        session: String,
        batch_id: Option<i64>,
    },
    /// The claim was cancelled, finished already or its watch changed;
    /// nothing was written.
    Stale,
}

fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("watch rows encode")
}

fn spec_error(e: String) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(e.into())
}

/// Adds a draft watch of `session` with the `WatchSpec` JSON `spec`.
pub(crate) fn insert_draft(
    tx: &Connection,
    id: &str,
    session: &str,
    spec: &str,
    now: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO watches (id, session, spec, state, created_ms, state_ms) \
         VALUES (?1, ?2, ?3, 'draft', ?4, ?4)",
        params![id, session, spec, now],
    )
    .map(drop)
}

/// Starts draft `id` now: its first check is due at once, its expiry is
/// fixed and its seeds are written, standing for the first scan when they
/// are complete. Whether it was a draft. A spec with more than
/// [`MAX_KEYS`] distinct seeds is an error and starts nothing.
pub(crate) fn activate(tx: &Connection, id: &str, now: i64) -> rusqlite::Result<bool> {
    let Some(text) = tx
        .query_row(
            "SELECT spec FROM watches WHERE id = ?1 AND state = 'draft'",
            [id],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(false);
    };
    let spec = parse_spec(&text).map_err(spec_error)?;
    let seeds: Vec<(String, Option<bool>)> = spec
        .proposal
        .seeds
        .iter()
        .map(|seed| (item_key(&seed.key), seed.last))
        .collect();
    let mut distinct = HashSet::new();
    for (key, _) in &seeds {
        if distinct.insert(key.as_str()) && distinct.len() > MAX_KEYS as usize {
            return Err(spec_error(format!(
                "more than the {MAX_KEYS} distinct seeds a watch remembers"
            )));
        }
    }
    let expires = spec
        .proposal
        .expires_in_ms
        .map(|ms| now.saturating_add(i64::try_from(ms).unwrap_or(i64::MAX)));
    tx.execute(
        "UPDATE watches SET state = 'active', generation = generation + 1, state_ms = ?2, \
         reason = NULL, anchor_ms = ?2, next_ms = ?2, expires_ms = ?3, baseline_done = ?4 \
         WHERE id = ?1",
        params![id, now, expires, spec.proposal.seeds_complete],
    )?;
    for (key, last) in &seeds {
        write_item(tx, id, key, rule::seed(*last))?;
    }
    Ok(true)
}

/// Closes the open claim of watch `id`, if any, as `result`.
fn close_claim(
    tx: &Connection,
    id: &str,
    result: &WatchRunOutcome,
    now: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE watch_runs SET ended_ms = ?2, result = ?3 WHERE watch = ?1 AND ended_ms IS NULL",
        params![id, now, json(result)],
    )?;
    trim_runs(tx, id)
}

/// Pauses active watch `id` for `why`, cancelling its check. Whether it
/// was active.
pub(crate) fn pause(
    tx: &Connection,
    id: &str,
    why: &WatchPause,
    now: i64,
) -> rusqlite::Result<bool> {
    let paused = tx.execute(
        "UPDATE watches SET state = 'paused', generation = generation + 1, state_ms = ?2, \
         reason = ?3, next_ms = NULL WHERE id = ?1 AND state = 'active'",
        params![id, now, json(why)],
    )? > 0;
    if paused {
        close_claim(tx, id, &WatchRunOutcome::Cancelled {}, now)?;
    }
    Ok(paused)
}

/// Resumes paused watch `id` with its memory: it checks again at once,
/// then on a clock anchored now. Whether it was paused.
pub(crate) fn resume(tx: &Connection, id: &str, now: i64) -> rusqlite::Result<bool> {
    Ok(tx.execute(
        "UPDATE watches SET state = 'active', generation = generation + 1, state_ms = ?2, \
         reason = NULL, failures = 0, inconclusive = 0, anchor_ms = ?2, next_ms = ?2 \
         WHERE id = ?1 AND state = 'paused'",
        params![id, now],
    )? > 0)
}

/// Ends watch `id` for `why`, cancelling its check and forgetting its
/// items. Whether it hadn't ended.
pub(crate) fn end(tx: &Connection, id: &str, why: &WatchEnd, now: i64) -> rusqlite::Result<bool> {
    let ended = tx.execute(
        "UPDATE watches SET state = 'ended', generation = generation + 1, state_ms = ?2, \
         reason = ?3, next_ms = NULL WHERE id = ?1 AND state != 'ended'",
        params![id, now, json(why)],
    )? > 0;
    if ended {
        close_claim(tx, id, &WatchRunOutcome::Cancelled {}, now)?;
        tx.execute("DELETE FROM watch_items WHERE watch = ?1", [id])?;
    }
    Ok(ended)
}

/// Ends every watch of `session`, which is archived.
pub(crate) fn end_session(tx: &Connection, session: &str, now: i64) -> rusqlite::Result<()> {
    let ids: Vec<String> = tx
        .prepare("SELECT id FROM watches WHERE session = ?1 AND state != 'ended'")?
        .query_map([session], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        end(tx, &id, &WatchEnd::Archived {}, now)?;
    }
    Ok(())
}

/// Deletes every watch of `session` with its items, runs and findings.
pub(crate) fn delete_session(tx: &Connection, session: &str) -> rusqlite::Result<()> {
    for table in ["watch_items", "watch_runs", "watch_findings"] {
        tx.execute(
            &format!(
                "DELETE FROM {table} WHERE watch IN (SELECT id FROM watches WHERE session = ?1)"
            ),
            [session],
        )?;
    }
    tx.execute("DELETE FROM watches WHERE session = ?1", [session])
        .map(drop)
}

/// Closes the open claims of runs `runs` as interrupted by a clean stop of
/// chasmd; how many. Without penalty: nothing counts as failed, the
/// check doesn't count toward `max_runs`, and the watch stays due.
pub(crate) fn interrupt(db: &mut Connection, runs: &[i64], now: i64) -> rusqlite::Result<usize> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let watches: Vec<String> = tx
        .prepare(
            "UPDATE watch_runs SET ended_ms = ?2, result = ?3 \
             WHERE id IN (SELECT value FROM json_each(?1)) AND ended_ms IS NULL RETURNING watch",
        )?
        .query_map(
            params![json(&runs), now, json(&WatchRunOutcome::Interrupted {})],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?;
    for id in &watches {
        trim_runs(&tx, id)?;
    }
    tx.commit()?;
    Ok(watches.len())
}

/// Closes the claims a previous chasmd left open as interrupted; how many.
/// Call before claiming anything. A clean stop closes its claims
/// ([`interrupt`]), so these are a crash's: each counts as a failed check,
/// so a check that keeps taking chasmd down pauses its watch.
pub(crate) fn recover(db: &mut Connection, now: i64) -> rusqlite::Result<usize> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let open: Vec<(String, u32)> = tx
        .prepare(
            "UPDATE watches SET failures = failures + 1 WHERE id IN \
             (SELECT watch FROM watch_runs WHERE ended_ms IS NULL) RETURNING id, failures",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, count) in &open {
        close_claim(&tx, id, &WatchRunOutcome::Interrupted {}, now)?;
        if *count >= PAUSE_AFTER {
            let why = WatchPause::Failures {
                count: *count,
                last: "chasmd stopped during the check".into(),
            };
            pause(&tx, id, &why, now)?;
        }
    }
    tx.commit()?;
    Ok(open.len())
}

/// Whether run `run` still holds its watch's claim: open, its watch
/// active and of the run's generation.
pub(crate) fn holds(db: &Connection, run: i64) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT 1 FROM watch_runs r JOIN watches w ON w.id = r.watch \
         WHERE r.id = ?1 AND r.ended_ms IS NULL AND w.state = 'active' \
           AND w.generation = r.generation",
        [run],
        |_| Ok(()),
    )
    .optional()
    .map(|row| row.is_some())
}

/// When the earliest active watch without an open claim, and not in
/// `busy`, falls due.
pub(crate) fn next_due(db: &Connection, busy: &[String]) -> rusqlite::Result<Option<i64>> {
    db.query_row(
        "SELECT min(next_ms) FROM watches w WHERE state = 'active' AND next_ms IS NOT NULL \
         AND NOT EXISTS (SELECT 1 FROM watch_runs r WHERE r.watch = w.id AND r.ended_ms IS NULL) \
         AND w.id NOT IN (SELECT value FROM json_each(?1))",
        [json(&busy)],
        |r| r.get(0),
    )
}

/// Claims the earliest due active watch without an open claim, as of
/// `now`, skipping those in `busy`: watches whose cancelled check hasn't
/// stopped yet. A due watch past its expiry or out of runs ends instead,
/// and one whose spec can't be read pauses.
pub(crate) fn claim(db: &mut Connection, now: i64, busy: &[String]) -> rusqlite::Result<Claimed> {
    let busy = json(&busy);
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut out = Claimed::default();
    loop {
        let Some((id, session, text, generation, attempts, expires)) = tx
            .query_row(
                "SELECT id, session, spec, generation, attempts, expires_ms FROM watches w \
                 WHERE state = 'active' AND next_ms IS NOT NULL AND next_ms <= ?1 \
                 AND NOT EXISTS (SELECT 1 FROM watch_runs r \
                   WHERE r.watch = w.id AND r.ended_ms IS NULL) \
                 AND w.id NOT IN (SELECT value FROM json_each(?2)) \
                 ORDER BY next_ms, id LIMIT 1",
                params![now, busy],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, u32>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                    ))
                },
            )
            .optional()?
        else {
            break;
        };
        let spec = match parse_spec(&text) {
            Ok(spec) => spec,
            Err(detail) => {
                pause(&tx, &id, &WatchPause::Other { detail }, now)?;
                out.changed.push(session);
                continue;
            }
        };
        if expires.is_some_and(|e| e <= now) {
            end(&tx, &id, &WatchEnd::Expired {}, now)?;
            out.changed.push(session);
            continue;
        }
        if spec.proposal.max_runs.is_some_and(|max| attempts >= max) {
            end(&tx, &id, &WatchEnd::MaxRuns {}, now)?;
            out.changed.push(session);
            continue;
        }
        tx.execute(
            "INSERT INTO watch_runs (watch, generation, started_ms) VALUES (?1, ?2, ?3)",
            params![id, generation, now],
        )?;
        let run = tx.last_insert_rowid();
        out.claim = Some(Claim {
            watch: id,
            run,
            generation,
            session,
            spec: Arc::new(spec),
        });
        break;
    }
    tx.commit()?;
    out.changed.sort();
    out.changed.dedup();
    Ok(out)
}

fn write_item(tx: &Connection, watch: &str, key: &str, m: Memory) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "INSERT INTO watch_items (watch, item_key, last_yes, reported, pending_new, content) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (watch, item_key) DO UPDATE SET \
         last_yes = excluded.last_yes, reported = excluded.reported, \
         pending_new = excluded.pending_new, content = excluded.content",
    )?
    .execute(params![
        watch,
        key,
        m.last,
        m.reported,
        m.pending_new,
        m.content
    ])
    .map(drop)
}

fn read_item(tx: &Connection, watch: &str, key: &str) -> rusqlite::Result<Option<Memory>> {
    tx.prepare_cached(
        "SELECT last_yes, reported, pending_new, content FROM watch_items \
         WHERE watch = ?1 AND item_key = ?2",
    )?
    .query_row([watch, key], |r| {
        Ok(Memory {
            last: r.get(0)?,
            reported: r.get(1)?,
            pending_new: r.get(2)?,
            content: r.get(3)?,
        })
    })
    .optional()
}

/// What a scan commits once its claim holds.
struct Applied {
    writes: Vec<(String, Memory)>,
    /// The keys of the scan's watched records, marked seen by its run.
    seen: Vec<String>,
    /// The scan adds keys to the watch's memory.
    adds: bool,
    /// Every item the scan reported, in scan order.
    items: Vec<FindingItem>,
    /// The watch's lifetime is satisfied.
    matched: bool,
}

/// What the watch's row becomes after a check, unless it ends.
enum Next {
    /// Stays active, next due at the slot.
    Slot(i64),
    Pause(WatchPause),
}

/// Commits claim `claim` with `outcome` at `now`: closes its run, writes
/// item memory and at most one finding batch, schedules the next check or
/// pauses, and ends a satisfied once-watch or one out of runs, all in one
/// transaction and only if the claim still holds.
pub(crate) fn finish(
    db: &mut Connection,
    claim: &Claim,
    outcome: Outcome,
    now: i64,
) -> rusqlite::Result<Finished> {
    finish_with(db, claim, outcome, now, &|_, _| {})
}

/// [`finish`], calling `found` with the transaction and the watch's
/// session when it writes a finding batch, before it commits.
pub(crate) fn finish_with(
    db: &mut Connection,
    claim: &Claim,
    outcome: Outcome,
    now: i64,
    found: &dyn Fn(&Connection, &str),
) -> rusqlite::Result<Finished> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some((anchor, expires, attempts, failures, inconclusive, baseline_done)) = tx
        .query_row(
            "SELECT w.anchor_ms, w.expires_ms, w.attempts, w.failures, \
               w.inconclusive, w.baseline_done FROM watches w \
             JOIN watch_runs r ON r.watch = w.id \
             WHERE w.id = ?1 AND r.id = ?2 AND r.generation = ?3 AND r.ended_ms IS NULL \
               AND w.state = 'active' AND w.generation = r.generation",
            params![claim.watch, claim.run, claim.generation],
            |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, u32>(3)?,
                    r.get::<_, u32>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(Finished::Stale);
    };
    let spec = &*claim.spec;
    let anchor = anchor.unwrap_or(now);
    let slot = next(spec, anchor, now, expires);

    let mut applied = None;
    let (mut result, next) = match outcome {
        Outcome::Scan(found) => match scan(&tx, claim, baseline_done, &found)? {
            (a, c) if c.records > 0 && c.yes == 0 && c.no == 0 => {
                applied = Some(a);
                let count = inconclusive + 1;
                (
                    WatchRunOutcome::Inconclusive {
                        records: c.records,
                        unknown: c.unknown,
                    },
                    if count >= PAUSE_AFTER {
                        Next::Pause(WatchPause::Inconclusive { count })
                    } else {
                        Next::Slot(slot)
                    },
                )
            }
            (a, c) => {
                let result = WatchRunOutcome::Ok {
                    records: c.records,
                    yes: c.yes,
                    no: c.no,
                    unknown: c.unknown,
                    alerts: a.items.len() as u32,
                    finding: None,
                    baseline: c.baseline,
                };
                applied = Some(a);
                (result, Next::Slot(slot))
            }
        },
        Outcome::Blocked(reason) => (
            WatchRunOutcome::Blocked {
                reason: reason.clone(),
            },
            Next::Pause(WatchPause::Blocked { detail: reason }),
        ),
        Outcome::Failed { stage, reason } => (
            WatchRunOutcome::Failed {
                stage,
                reason: reason.clone(),
            },
            backoff(slot, now, failures + 1, reason),
        ),
        Outcome::TimedOut(stage) => (
            WatchRunOutcome::TimedOut { stage },
            backoff(slot, now, failures + 1, "timed out".into()),
        ),
        Outcome::Halt {
            stage,
            reason,
            pause,
        } => (
            WatchRunOutcome::Failed { stage, reason },
            Next::Pause(pause),
        ),
    };
    let ok = matches!(result, WatchRunOutcome::Ok { .. });
    // A complete scan uses up a run and clears the failures; only a
    // conclusive one clears the inconclusive scans. A failed check uses up
    // no run: failures pause the watch soon enough.
    let (attempts, failures, inconclusive) = match result {
        WatchRunOutcome::Ok { .. } => (attempts + 1, 0, 0),
        WatchRunOutcome::Inconclusive { .. } => (attempts + 1, 0, inconclusive + 1),
        WatchRunOutcome::Blocked { .. }
        | WatchRunOutcome::Failed { .. }
        | WatchRunOutcome::TimedOut { .. }
        | WatchRunOutcome::Cancelled {}
        | WatchRunOutcome::Interrupted {} => (attempts, failures + 1, inconclusive),
    };
    let matched = applied.as_ref().is_some_and(|a| a.matched);
    // The last run allowed ends the watch, whatever it found.
    let out_of_runs = spec.proposal.max_runs.is_some_and(|max| attempts >= max);

    let closed = tx.execute(
        "UPDATE watch_runs SET ended_ms = ?2, result = ?3 WHERE id = ?1 AND ended_ms IS NULL",
        params![claim.run, now, json(&result)],
    )?;
    debug_assert_eq!(closed, 1, "the claim held when read");

    let mut batch_id = None;
    if let Some(a) = applied {
        for (key, m) in &a.writes {
            write_item(&tx, &claim.watch, key, *m)?;
        }
        tx.execute(
            "UPDATE watch_items SET seen_run = ?3 \
             WHERE watch = ?1 AND item_key IN (SELECT value FROM json_each(?2))",
            params![claim.watch, json(&a.seen), claim.run],
        )?;
        if a.adds {
            forget(&tx, &claim.watch, claim.run)?;
        }
        tx.execute(
            "UPDATE watches SET baseline_done = 1 WHERE id = ?1",
            [&claim.watch],
        )?;
        if !a.items.is_empty() {
            let card = Card {
                title: spec.proposal.title.clone(),
                items: a.items,
                changed: spec.proposal.trigger == (WatchTrigger::Changed {}),
                ended: matched || out_of_runs,
            };
            tx.execute(
                "INSERT INTO watch_findings (watch, run_id, at_ms, body) VALUES (?1, ?2, ?3, ?4)",
                params![claim.watch, claim.run, now, json(&card)],
            )?;
            let id = tx.last_insert_rowid();
            batch_id = Some(id);
            if let WatchRunOutcome::Ok { finding, .. } = &mut result {
                *finding = Some(FindingId(id));
            }
            tx.execute(
                "UPDATE watch_runs SET result = ?2 WHERE id = ?1",
                params![claim.run, json(&result)],
            )?;
        }
    }
    tx.execute(
        "UPDATE watches SET failures = ?2, inconclusive = ?3, attempts = ?6, \
         last_ok_ms = CASE WHEN ?4 THEN ?5 ELSE last_ok_ms END WHERE id = ?1",
        params![claim.watch, failures, inconclusive, ok, now, attempts],
    )?;
    if let Some(finding) = batch_id.filter(|_| matched) {
        end(
            &tx,
            &claim.watch,
            &WatchEnd::Matched {
                finding: FindingId(finding),
            },
            now,
        )?;
    } else if out_of_runs {
        end(&tx, &claim.watch, &WatchEnd::MaxRuns {}, now)?;
    } else {
        match next {
            Next::Pause(why) => {
                pause(&tx, &claim.watch, &why, now)?;
            }
            Next::Slot(at) => {
                tx.execute(
                    "UPDATE watches SET next_ms = ?2 WHERE id = ?1",
                    params![claim.watch, at],
                )?;
            }
        }
    }
    trim_runs(&tx, &claim.watch)?;
    if batch_id.is_some() {
        found(&tx, &claim.session);
    }
    tx.commit()?;
    Ok(Finished::Committed {
        session: claim.session.clone(),
        batch_id,
    })
}

/// Closes claim `claim` as a check that failed to commit, for `reason`,
/// after [`finish`] returned an error: it counts as a failed check and
/// backs off, so the watch runs again without a restart. Writes nothing if
/// the claim no longer holds. It reads what `finish` reads, so a failure
/// there fails it too, and then only [`recover`] releases the claim.
pub(crate) fn abandon(
    db: &mut Connection,
    claim: &Claim,
    reason: String,
    now: i64,
) -> rusqlite::Result<Finished> {
    let outcome = Outcome::Failed {
        stage: WatchStage::Commit {},
        reason,
    };
    finish(db, claim, outcome, now)
}

/// Deletes the closed runs of `watch` beyond its latest [`KEEP_RUNS`].
fn trim_runs(tx: &Connection, watch: &str) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM watch_runs WHERE watch = ?1 AND ended_ms IS NOT NULL AND id NOT IN \
         (SELECT id FROM watch_runs WHERE watch = ?1 AND ended_ms IS NOT NULL \
          ORDER BY id DESC LIMIT ?2)",
        params![watch, KEEP_RUNS],
    )
    .map(drop)
}

/// How long a watch waits to retry after each transient failure in a row
/// before the one that pauses it ([`PAUSE_AFTER`]).
const RETRY_MS: [i64; PAUSE_AFTER as usize - 1] = [60_000, 5 * 60_000];

/// When to check again after the `count`th transient failure in a row, or
/// a pause after [`PAUSE_AFTER`]: after [`RETRY_MS`], never later than
/// `slot`, the next slot, so a daily or weekly watch loses minutes to a
/// failure rather than days. Slots stay on the anchor or the clock times,
/// so a retry that succeeds leaves the schedule as it was.
fn backoff(slot: i64, now: i64, count: u32, last: String) -> Next {
    if count >= PAUSE_AFTER {
        return Next::Pause(WatchPause::Failures { count, last });
    }
    let wait = RETRY_MS[count.saturating_sub(1) as usize];
    Next::Slot(slot.min(now + wait))
}

/// Recomputes, as of `now`, when each active cron watch next checks, for
/// the local time zone in force: a zone change moves its clock times. A
/// watch due already is left due, and one retrying a failure keeps its
/// retry unless its next slot now comes sooner. The sessions of the
/// watches that moved.
pub(crate) fn rezone(db: &mut Connection, now: i64) -> rusqlite::Result<Vec<String>> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Each cron watch whose next check moves: its ID, session and new time.
    let moves: Vec<(String, String, i64)> = tx
        .prepare(
            "SELECT id, session, spec, anchor_ms, expires_ms, next_ms, failures FROM watches \
             WHERE state = 'active' AND next_ms > ?1",
        )?
        .query_map([now], |r| {
            let Ok(spec) = parse_spec(&r.get::<_, String>(2)?) else {
                return Ok(None);
            };
            if !matches!(spec.proposal.repeat, Repeat::Cron { .. }) {
                return Ok(None);
            }
            let (anchor, expires): (Option<i64>, Option<i64>) = (r.get(3)?, r.get(4)?);
            let (at, failures): (i64, u32) = (r.get(5)?, r.get(6)?);
            let slot = next(&spec, anchor.unwrap_or(now), now, expires);
            let new = if failures > 0 { slot.min(at) } else { slot };
            Ok((new != at).then_some((r.get(0)?, r.get(1)?, new)))
        })?
        .filter_map(Result::transpose)
        .collect::<rusqlite::Result<_>>()?;
    let mut moved = Vec::new();
    for (id, session, new) in moves {
        tx.execute(
            "UPDATE watches SET next_ms = ?2 WHERE id = ?1",
            params![id, new],
        )?;
        moved.push(session);
    }
    tx.commit()?;
    Ok(moved)
}

/// A scan's verdicts over its distinct, not ignored keys.
struct Counts {
    records: u32,
    yes: u32,
    no: u32,
    unknown: u32,
    /// The scan records its keys without alerting.
    baseline: bool,
}

/// Forgets the keys of `watch` beyond [`MAX_KEYS`] that run `run` didn't
/// see, least recently seen first, then oldest first.
fn forget(tx: &Connection, watch: &str, run: i64) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "DELETE FROM watch_items WHERE rowid IN (\
           SELECT rowid FROM watch_items WHERE watch = ?1 AND seen_run < ?2 \
           ORDER BY seen_run, rowid \
           LIMIT max(0, (SELECT count(*) FROM watch_items WHERE watch = ?1) - ?3))",
    )?
    .execute(params![watch, run, MAX_KEYS])
    .map(drop)
}

/// Reconciles a complete scan against the watch's memory of its keys.
fn scan(
    tx: &Connection,
    claim: &Claim,
    baseline_done: bool,
    found: &[Found],
) -> rusqlite::Result<(Applied, Counts)> {
    let spec = &claim.spec.proposal;
    let keys: Vec<String> = found.iter().map(|f| item_key(&f.key)).collect();
    debug_assert_eq!(
        keys.iter().collect::<HashSet<_>>().len(),
        keys.len(),
        "a validated scan holds each key once"
    );
    let ignored: HashSet<String> = spec.ignore.iter().map(item_key).collect();
    let watched: Vec<usize> = (0..found.len())
        .filter(|&i| !ignored.contains(&keys[i]))
        .collect();
    let mut previous = HashMap::new();
    for &i in &watched {
        if let Some(m) = read_item(tx, &claim.watch, &keys[i])? {
            previous.insert(keys[i].clone(), m);
        }
    }
    let observations: Vec<Observation<'_>> = keys
        .iter()
        .zip(found)
        .map(|(key, f)| Observation {
            key,
            verdict: f.verdict,
            content: f.content,
        })
        .collect();
    let rule = Rule::from(spec);
    let reconciled = rule::reconcile(rule, baseline_done, &ignored, &previous, &observations);
    let adds = watched.len() > previous.len();
    let items = reconciled
        .hits
        .iter()
        .map(|&i| {
            let f = &found[i];
            FindingItem {
                key: f.key.clone(),
                summary: f.summary.clone(),
                reason: f.reason.clone(),
                link: f.link.clone(),
            }
        })
        .collect();
    let count = |want: Option<bool>| {
        (watched.iter())
            .filter(|&&i| found[i].verdict == want)
            .count() as u32
    };
    let counts = Counts {
        records: watched.len() as u32,
        yes: count(Some(true)),
        no: count(Some(false)),
        unknown: count(None),
        baseline: !baseline_done && rule.silent_init(),
    };
    let applied = Applied {
        writes: reconciled
            .writes
            .into_iter()
            .map(|(i, m)| (keys[i].clone(), m))
            .collect(),
        seen: watched.iter().map(|&i| keys[i].clone()).collect(),
        adds,
        items,
        matched: reconciled.ended,
    };
    Ok((applied, counts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const S: &str = "01JEB6Q8Z3M4N5P6Q7R8S9T001";
    const MIN: i64 = 60_000;
    const T0: i64 = 1_000_000;

    fn open() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = reopen(&dir);
        db.execute(
            "INSERT INTO sessions (session_id, profile_id, cwd, created_at) \
             VALUES (?1, 'default', '/w', 0)",
            [S],
        )
        .unwrap();
        (dir, db)
    }

    fn reopen(dir: &tempfile::TempDir) -> Connection {
        crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap()
    }

    fn spec(trigger: &str, lifetime: &str, extra: serde_json::Value) -> String {
        let mut proposal = json!({
            "title": "Crash reports",
            "brief": "Only crashes on startup.",
            "matches": "new crash reports",
            "trigger": { trigger: {} },
            "lifetime": { lifetime: {} },
            "every_ms": MIN,
            "sources": [],
        });
        proposal
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({ "rev": 1, "profile": "default", "proposal": proposal, "executables": [] })
            .to_string()
    }

    fn start(db: &Connection, id: &str, spec: &str, now: i64) {
        insert_draft(db, id, S, spec, now).unwrap();
        assert!(activate(db, id, now).unwrap());
    }

    fn found(id: &str, verdict: Option<bool>) -> Found {
        Found {
            content: 0,
            key: WatchKey {
                source: "issues".into(),
                id: id.into(),
            },
            verdict,
            summary: format!("issue {id}"),
            reason: "a panic".into(),
            link: Some(format!("https://example.com/{id}")),
        }
    }

    fn scan(items: &[(&str, Option<bool>)]) -> Outcome {
        Outcome::Scan(items.iter().map(|&(id, v)| found(id, v)).collect())
    }

    fn take(db: &mut Connection, now: i64) -> Claim {
        claim(db, now, &[]).unwrap().claim.expect("a due watch")
    }

    fn state(db: &Connection, id: &str) -> (String, Option<String>, Option<i64>) {
        db.query_row(
            "SELECT state, reason, next_ms FROM watches WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    }

    fn count(db: &Connection, sql: &str) -> i64 {
        db.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn results(db: &Connection, id: &str) -> Vec<WatchRunOutcome> {
        db.prepare("SELECT result FROM watch_runs WHERE watch = ?1 ORDER BY id")
            .unwrap()
            .query_map([id], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|t| serde_json::from_str(&t.unwrap()).unwrap())
            .collect()
    }

    fn cards(db: &Connection, id: &str) -> Vec<Card> {
        db.prepare("SELECT body FROM watch_findings WHERE watch = ?1 ORDER BY id")
            .unwrap()
            .query_map([id], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|t| serde_json::from_str(&t.unwrap()).unwrap())
            .collect()
    }

    fn committed(f: Finished) -> Option<i64> {
        match f {
            Finished::Committed { session, batch_id } => {
                assert_eq!(session, S);
                batch_id
            }
            Finished::Stale => panic!("stale"),
        }
    }

    const YES: Option<bool> = Some(true);
    const NO: Option<bool> = Some(false);

    #[test]
    fn a_claim_takes_a_due_watch_once() {
        let (_dir, mut db) = open();
        insert_draft(&db, "w", S, &spec("New", "Ongoing", json!({})), T0).unwrap();
        assert!(
            claim(&mut db, T0, &[]).unwrap().claim.is_none(),
            "a draft never runs"
        );
        assert!(activate(&db, "w", T0).unwrap());
        assert!(!activate(&db, "w", T0).unwrap());
        assert_eq!(next_due(&db, &[]).unwrap(), Some(T0));
        let c = take(&mut db, T0);
        assert_eq!((c.watch.as_str(), c.session.as_str()), ("w", S));
        assert_eq!(c.generation, 1);
        assert!(claim(&mut db, T0 + 10 * MIN, &[]).unwrap().claim.is_none());
        assert_eq!(next_due(&db, &[]).unwrap(), None);
        // Only a complete check counts toward `max_runs`, once it finishes.
        assert_eq!(count(&db, "SELECT attempts FROM watches"), 0);
        // The open run keeps a second claim out even at the database.
        assert!(
            db.execute(
                "INSERT INTO watch_runs (watch, generation, started_ms) VALUES ('w', 1, 0)",
                []
            )
            .is_err()
        );
    }

    #[test]
    fn a_finish_commits_the_baseline_then_one_batch_per_run() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        let c = take(&mut db, T0);
        assert_eq!(
            committed(finish(&mut db, &c, scan(&[("a", YES), ("b", NO)]), T0 + 5).unwrap()),
            None
        );
        assert_eq!(state(&db, "w"), ("active".into(), None, Some(T0 + MIN)));
        assert!(matches!(
            results(&db, "w")[0],
            WatchRunOutcome::Ok {
                records: 2,
                baseline: true,
                ..
            }
        ));

        let c = take(&mut db, T0 + MIN);
        let batch = committed(
            finish(
                &mut db,
                &c,
                scan(&[("c", YES), ("a", YES), ("d", YES), ("e", NO)]),
                T0 + MIN + 5,
            )
            .unwrap(),
        )
        .expect("a batch");
        let card = &cards(&db, "w")[0];
        assert_eq!(card.title, "Crash reports");
        let ids: Vec<_> = card.items.iter().map(|i| i.key.id.as_str()).collect();
        assert_eq!(ids, ["c", "d"]);
        assert_eq!(card.items[0].link.as_deref(), Some("https://example.com/c"));
        assert!(!card.ended);
        assert_eq!(
            results(&db, "w")[1],
            WatchRunOutcome::Ok {
                records: 4,
                yes: 3,
                no: 1,
                unknown: 0,
                alerts: 2,
                finding: Some(FindingId(batch)),
                baseline: false,
            }
        );
        assert_eq!(count(&db, "SELECT last_ok_ms FROM watches"), T0 + MIN + 5);

        // Unchanged, silent.
        let c = take(&mut db, T0 + 2 * MIN);
        assert_eq!(
            committed(finish(&mut db, &c, scan(&[("c", YES), ("d", YES)]), T0 + 2 * MIN).unwrap()),
            None
        );
        assert_eq!(cards(&db, "w").len(), 1);
    }

    #[test]
    fn changed_keeps_each_item_s_content_and_marks_its_cards() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("Changed", "Ongoing", json!({})), T0);
        let mut at = T0;
        let mut check = |db: &mut Connection, items: &[(&str, i64)]| {
            let c = take(db, at);
            let found = items
                .iter()
                .map(|&(id, content)| Found {
                    content,
                    ..found(id, YES)
                })
                .collect();
            at += MIN;
            committed(finish(db, &c, Outcome::Scan(found), at - MIN + 5).unwrap())
        };
        assert_eq!(
            check(&mut db, &[("a", 1)]),
            None,
            "the first scan is silent"
        );
        assert_eq!(
            count(
                &db,
                "SELECT content FROM watch_items WHERE item_key = '[\"issues\",\"a\"]'"
            ),
            1
        );
        assert_eq!(check(&mut db, &[("a", 1), ("b", 7)]), None);
        assert!(check(&mut db, &[("a", 2), ("b", 7)]).is_some());
        assert_eq!(check(&mut db, &[("a", 2), ("b", 7)]), None);
        let cards = cards(&db, "w");
        assert_eq!(cards.len(), 1);
        assert!(cards[0].changed);
        let ids: Vec<_> = cards[0].items.iter().map(|i| i.key.id.as_str()).collect();
        assert_eq!(ids, ["a"]);
    }

    #[test]
    fn a_duplicate_finish_writes_nothing() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("FirstQualifying", "Ongoing", json!({})), T0);
        let c = take(&mut db, T0);
        assert!(committed(finish(&mut db, &c, scan(&[("a", YES)]), T0).unwrap()).is_some());
        assert_eq!(
            finish(&mut db, &c, scan(&[("b", YES)]), T0 + 1).unwrap(),
            Finished::Stale
        );
        assert_eq!(cards(&db, "w").len(), 1);
        assert_eq!(count(&db, "SELECT count(*) FROM watch_items"), 1);
        assert_eq!(state(&db, "w").2, Some(T0 + MIN));
    }

    #[test]
    fn a_late_worker_after_pause_and_resume_is_ignored() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("FirstQualifying", "Ongoing", json!({})), T0);
        let late = take(&mut db, T0);
        assert!(pause(&db, "w", &WatchPause::User {}, T0 + 1).unwrap());
        assert_eq!(results(&db, "w"), [WatchRunOutcome::Cancelled {}]);
        assert!(claim(&mut db, T0 + 10 * MIN, &[]).unwrap().claim.is_none());
        assert!(resume(&db, "w", T0 + 2).unwrap());
        assert_eq!(
            finish(&mut db, &late, scan(&[("a", YES)]), T0 + 3).unwrap(),
            Finished::Stale
        );
        assert_eq!(count(&db, "SELECT count(*) FROM watch_items"), 0);
        assert!(cards(&db, "w").is_empty());
        // Resumed, it checks at once and its new claim commits.
        let c = take(&mut db, T0 + 2);
        assert_eq!(c.generation, late.generation + 2);
        assert!(committed(finish(&mut db, &c, scan(&[("a", YES)]), T0 + 4).unwrap()).is_some());
        assert_eq!(count(&db, "SELECT attempts FROM watches"), 1);
    }

    #[test]
    fn a_stop_during_lookup_cancels_the_check_and_forgets_the_items() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        let c = take(&mut db, T0);
        finish(&mut db, &c, scan(&[("a", YES)]), T0).unwrap();
        let c = take(&mut db, T0 + MIN);
        assert!(end(&db, "w", &WatchEnd::Stopped {}, T0 + MIN + 1).unwrap());
        assert!(!end(&db, "w", &WatchEnd::Stopped {}, T0 + MIN + 2).unwrap());
        assert_eq!(
            finish(&mut db, &c, scan(&[("b", YES)]), T0 + MIN + 3).unwrap(),
            Finished::Stale
        );
        let (st, reason, next) = state(&db, "w");
        assert_eq!((st.as_str(), next), ("ended", None));
        assert_eq!(
            serde_json::from_str::<WatchEnd>(&reason.unwrap()).unwrap(),
            WatchEnd::Stopped {}
        );
        assert_eq!(results(&db, "w")[1], WatchRunOutcome::Cancelled {});
        assert_eq!(count(&db, "SELECT count(*) FROM watch_items"), 0);
        assert!(claim(&mut db, T0 + 10 * MIN, &[]).unwrap().claim.is_none());
        assert!(!resume(&db, "w", T0 + 10 * MIN).unwrap());
    }

    #[test]
    fn a_crash_before_commit_interrupts_the_run_and_one_after_keeps_it() {
        let (dir, mut db) = open();
        start(&db, "w", &spec("FirstQualifying", "Ongoing", json!({})), T0);
        let lost = take(&mut db, T0);
        // chasmd dies with the claim open.
        drop(db);
        let mut db = reopen(&dir);
        assert_eq!(recover(&mut db, T0 + 5).unwrap(), 1);
        assert_eq!(results(&db, "w"), [WatchRunOutcome::Interrupted {}]);
        assert_eq!(
            finish(&mut db, &lost, scan(&[("a", YES)]), T0 + 6).unwrap(),
            Finished::Stale
        );
        // The missed slot runs once; the lost check used up no run.
        let c = take(&mut db, T0 + 5);
        assert_eq!(count(&db, "SELECT attempts FROM watches"), 0);
        let batch = committed(finish(&mut db, &c, scan(&[("a", YES)]), T0 + 6).unwrap());
        // chasmd dies right after the commit.
        drop(db);
        let mut db = reopen(&dir);
        assert_eq!(recover(&mut db, T0 + 7).unwrap(), 0);
        assert_eq!(
            finish(&mut db, &c, scan(&[("a", YES)]), T0 + 8).unwrap(),
            Finished::Stale
        );
        assert_eq!(cards(&db, "w").len(), 1);
        assert_eq!(
            results(&db, "w")[1],
            WatchRunOutcome::Ok {
                records: 1,
                yes: 1,
                no: 0,
                unknown: 0,
                alerts: 1,
                finding: batch.map(FindingId),
                baseline: false
            }
        );
    }

    #[test]
    fn two_active_watches_on_one_parent_run_apart() {
        let (_dir, mut db) = open();
        start(
            &db,
            "w1",
            &spec("FirstQualifying", "Ongoing", json!({})),
            T0,
        );
        start(
            &db,
            "w2",
            &spec("FirstQualifying", "Ongoing", json!({})),
            T0,
        );
        let a = take(&mut db, T0);
        let b = take(&mut db, T0);
        assert_eq!((a.watch.as_str(), b.watch.as_str()), ("w1", "w2"));
        assert!(claim(&mut db, T0, &[]).unwrap().claim.is_none());
        assert!(pause(&db, "w1", &WatchPause::User {}, T0 + 1).unwrap());
        assert_eq!(
            finish(&mut db, &a, scan(&[("x", YES)]), T0 + 2).unwrap(),
            Finished::Stale
        );
        let batch = committed(finish(&mut db, &b, scan(&[("x", YES)]), T0 + 2).unwrap());
        assert!(batch.is_some());
        assert!(cards(&db, "w1").is_empty());
        assert_eq!(cards(&db, "w2").len(), 1);
        assert_eq!(
            count(&db, "SELECT count(*) FROM watch_items WHERE watch = 'w2'"),
            1
        );
        assert_eq!(state(&db, "w2").0, "active");
    }

    #[test]
    fn a_once_watch_ends_with_its_first_batch() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("FirstQualifying", "Once", json!({})), T0);
        let c = take(&mut db, T0);
        assert_eq!(
            committed(finish(&mut db, &c, scan(&[("a", NO)]), T0).unwrap()),
            None
        );
        let c = take(&mut db, T0 + MIN);
        let batch =
            committed(finish(&mut db, &c, scan(&[("a", YES), ("b", YES)]), T0 + MIN).unwrap())
                .unwrap();
        let (st, reason, next) = state(&db, "w");
        assert_eq!((st.as_str(), next), ("ended", None));
        assert_eq!(
            serde_json::from_str::<WatchEnd>(&reason.unwrap()).unwrap(),
            WatchEnd::Matched {
                finding: FindingId(batch)
            }
        );
        let card = &cards(&db, "w")[0];
        assert!(card.ended && card.items.len() == 2);
        assert_eq!(count(&db, "SELECT count(*) FROM watch_items"), 0);
        // The run that ended it keeps its result.
        assert!(matches!(
            results(&db, "w")[1],
            WatchRunOutcome::Ok { alerts: 2, .. }
        ));
    }

    #[test]
    fn ignored_and_seeded_keys() {
        let (_dir, mut db) = open();
        let spec = spec(
            "New",
            "Ongoing",
            json!({
                "ignore": [{ "source": "issues", "id": "fixed" }],
                "seeds": [{ "key": { "source": "issues", "id": "discussed" } }],
            }),
        );
        start(&db, "w", &spec, T0);
        let c = take(&mut db, T0);
        finish(&mut db, &c, scan(&[]), T0).unwrap();
        let c = take(&mut db, T0 + MIN);
        committed(
            finish(
                &mut db,
                &c,
                scan(&[("fixed", YES), ("discussed", YES), ("fresh", YES)]),
                T0 + MIN,
            )
            .unwrap(),
        );
        let ids: Vec<_> = cards(&db, "w")[0]
            .items
            .iter()
            .map(|i| i.key.id.clone())
            .collect();
        assert_eq!(ids, ["fresh"]);
        assert_eq!(
            count(
                &db,
                "SELECT count(*) FROM watch_items WHERE item_key LIKE '%fixed%'"
            ),
            0
        );
    }

    #[test]
    fn a_cron_watch_checks_at_once_then_at_its_clock_times() {
        let (_dir, mut db) = open();
        let cron = "0 9 * * 1-5";
        let mut spec: serde_json::Value =
            serde_json::from_str(&spec("New", "Ongoing", json!({ "cron": cron }))).unwrap();
        spec["proposal"].as_object_mut().unwrap().remove("every_ms");
        let spec = spec.to_string();
        let repeat = chasm_protocol::Repeat::Cron { cron: cron.into() };
        let slot = |after| next_slot(&repeat, 0, after).unwrap();
        start(&db, "w", &spec, T0);
        let c = take(&mut db, T0);
        finish(&mut db, &c, scan(&[]), T0 + 5).unwrap();
        let first = slot(T0 + 5);
        assert_eq!(state(&db, "w").2, Some(first));
        // Asleep through a week of slots: one check, then the next slot
        // after it.
        let late = (0..7).fold(first, |at, _| slot(at)) + 1_000;
        let c = take(&mut db, late);
        let fail = || Outcome::Failed {
            stage: WatchStage::Lookup {},
            reason: "exit 1".into(),
        };
        finish(&mut db, &c, fail(), late).unwrap();
        // A failure retries a minute on, never past the next slot.
        assert_eq!(state(&db, "w").2, Some(late + MIN));
        let c = take(&mut db, late + MIN);
        let at = slot(late) - 30_000;
        finish(&mut db, &c, fail(), at).unwrap();
        assert_eq!(state(&db, "w").2, Some(slot(late)));
    }

    #[test]
    fn a_failed_weekly_check_retries_within_minutes_and_keeps_its_slot() {
        let (_dir, mut db) = open();
        let cron = "0 9 * * 1";
        let mut spec: serde_json::Value =
            serde_json::from_str(&spec("New", "Ongoing", json!({ "cron": cron }))).unwrap();
        spec["proposal"].as_object_mut().unwrap().remove("every_ms");
        let spec = spec.to_string();
        let repeat = chasm_protocol::Repeat::Cron { cron: cron.into() };
        let slot = |after| next_slot(&repeat, 0, after).unwrap();
        let fail = || Outcome::Failed {
            stage: WatchStage::Lookup {},
            reason: "exit 1".into(),
        };
        start(&db, "w", &spec, T0);
        let c = take(&mut db, T0);
        finish(&mut db, &c, scan(&[]), T0).unwrap();
        let week = slot(T0);
        let next_week = slot(week);
        assert!(next_week - week > 6 * 24 * 60 * MIN);

        // Fails at its slot, retries a minute later, and recovers: the
        // following check is still the next weekly slot.
        let c = take(&mut db, week);
        finish(&mut db, &c, fail(), week + 5).unwrap();
        assert_eq!(state(&db, "w").2, Some(week + 5 + MIN));
        assert!(claim(&mut db, week + MIN, &[]).unwrap().claim.is_none());
        let c = take(&mut db, week + 5 + MIN);
        finish(&mut db, &c, scan(&[]), week + 10 + MIN).unwrap();
        assert_eq!(count(&db, "SELECT failures FROM watches"), 0);
        assert_eq!(state(&db, "w").2, Some(next_week));

        // Failing on: a minute, then five, then a pause.
        let c = take(&mut db, next_week);
        finish(&mut db, &c, fail(), next_week).unwrap();
        assert_eq!(state(&db, "w").2, Some(next_week + MIN));
        let c = take(&mut db, next_week + MIN);
        finish(
            &mut db,
            &c,
            Outcome::TimedOut(WatchStage::Model {}),
            next_week + MIN,
        )
        .unwrap();
        assert_eq!(state(&db, "w").2, Some(next_week + 6 * MIN));
        let c = take(&mut db, next_week + 6 * MIN);
        finish(&mut db, &c, fail(), next_week + 6 * MIN).unwrap();
        let (st, reason, next) = state(&db, "w");
        assert_eq!((st.as_str(), next), ("paused", None));
        assert_eq!(
            serde_json::from_str::<WatchPause>(&reason.unwrap()).unwrap(),
            WatchPause::Failures {
                count: 3,
                last: "exit 1".into()
            }
        );
    }

    #[test]
    fn a_failed_daily_check_retries_within_minutes_and_keeps_its_schedule() {
        const DAY: i64 = 24 * 60 * MIN;
        let (_dir, mut db) = open();
        start(
            &db,
            "w",
            &spec("New", "Ongoing", json!({ "every_ms": DAY })),
            T0,
        );
        let fail = || Outcome::Failed {
            stage: WatchStage::Lookup {},
            reason: "exit 1".into(),
        };
        let c = take(&mut db, T0);
        finish(&mut db, &c, scan(&[]), T0 + 5).unwrap();
        assert_eq!(state(&db, "w").2, Some(T0 + DAY));

        // Fails at its slot, retries a minute later, and recovers: the
        // following check is still on the daily anchor.
        let c = take(&mut db, T0 + DAY);
        finish(&mut db, &c, fail(), T0 + DAY + 5).unwrap();
        assert_eq!(state(&db, "w").2, Some(T0 + DAY + 5 + MIN));
        let c = take(&mut db, T0 + DAY + 5 + MIN);
        finish(&mut db, &c, scan(&[]), T0 + DAY + 10 + MIN).unwrap();
        assert_eq!(count(&db, "SELECT failures FROM watches"), 0);
        assert_eq!(state(&db, "w").2, Some(T0 + 2 * DAY));

        // Failing on: a minute, then five, then a pause.
        let at = T0 + 2 * DAY;
        let c = take(&mut db, at);
        finish(&mut db, &c, fail(), at).unwrap();
        assert_eq!(state(&db, "w").2, Some(at + MIN));
        let c = take(&mut db, at + MIN);
        finish(
            &mut db,
            &c,
            Outcome::TimedOut(WatchStage::Model {}),
            at + MIN,
        )
        .unwrap();
        assert_eq!(state(&db, "w").2, Some(at + 6 * MIN));
        let c = take(&mut db, at + 6 * MIN);
        finish(&mut db, &c, fail(), at + 6 * MIN).unwrap();
        let (st, reason, next) = state(&db, "w");
        assert_eq!((st.as_str(), next), ("paused", None));
        assert_eq!(
            serde_json::from_str::<WatchPause>(&reason.unwrap()).unwrap(),
            WatchPause::Failures {
                count: 3,
                last: "exit 1".into()
            }
        );
        // Only the two complete checks count as runs.
        assert_eq!(count(&db, "SELECT attempts FROM watches"), 2);

        // Resumed, it starts the count over, and a success clears it.
        assert!(resume(&db, "w", at + 10 * MIN).unwrap());
        let c = take(&mut db, at + 10 * MIN);
        finish(&mut db, &c, fail(), at + 10 * MIN).unwrap();
        assert_eq!(state(&db, "w").2, Some(at + 11 * MIN));
        let c = take(&mut db, at + 11 * MIN);
        finish(&mut db, &c, scan(&[]), at + 11 * MIN).unwrap();
        assert_eq!(count(&db, "SELECT failures FROM watches"), 0);
        // Resuming anchors it afresh.
        assert_eq!(state(&db, "w").2, Some(at + 10 * MIN + DAY));
    }

    #[test]
    fn a_retry_never_comes_later_than_the_next_slot() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        let fail = || Outcome::Failed {
            stage: WatchStage::Lookup {},
            reason: "exit 1".into(),
        };
        let c = take(&mut db, T0);
        finish(&mut db, &c, fail(), T0 + 5).unwrap();
        assert_eq!(state(&db, "w").2, Some(T0 + MIN));
        let c = take(&mut db, T0 + MIN);
        finish(&mut db, &c, fail(), T0 + MIN + 5).unwrap();
        assert_eq!(state(&db, "w").2, Some(T0 + 2 * MIN));
    }

    #[test]
    fn repeated_inconclusive_scans_pause() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        for n in 0..3 {
            let c = take(&mut db, T0 + n * MIN);
            committed(finish(&mut db, &c, scan(&[("a", None)]), T0 + n * MIN).unwrap());
        }
        assert_eq!(
            results(&db, "w")[0],
            WatchRunOutcome::Inconclusive {
                records: 1,
                unknown: 1
            }
        );
        let (st, reason, _) = state(&db, "w");
        assert_eq!(st, "paused");
        assert_eq!(
            serde_json::from_str::<WatchPause>(&reason.unwrap()).unwrap(),
            WatchPause::Inconclusive { count: 3 }
        );
        assert_eq!(count(&db, "SELECT last_ok_ms IS NULL FROM watches"), 1);
    }

    #[test]
    fn a_blocked_source_or_a_halt_pauses_at_once() {
        let (_dir, mut db) = open();
        start(&db, "w1", &spec("New", "Ongoing", json!({})), T0);
        start(&db, "w2", &spec("New", "Ongoing", json!({})), T0);
        let c = take(&mut db, T0);
        finish(&mut db, &c, Outcome::Blocked("sign in".into()), T0).unwrap();
        let c = take(&mut db, T0);
        let why = WatchPause::ExecutableChanged {
            path: "/usr/bin/feed".into(),
        };
        finish(
            &mut db,
            &c,
            Outcome::Halt {
                stage: WatchStage::Lookup {},
                reason: "changed".into(),
                pause: why.clone(),
            },
            T0,
        )
        .unwrap();
        let reason = |id| serde_json::from_str::<WatchPause>(&state(&db, id).1.unwrap()).unwrap();
        assert_eq!(
            reason("w1"),
            WatchPause::Blocked {
                detail: "sign in".into()
            }
        );
        assert_eq!(reason("w2"), why);
        assert_eq!(
            results(&db, "w1"),
            [WatchRunOutcome::Blocked {
                reason: "sign in".into()
            }]
        );
    }

    #[test]
    fn run_and_expiry_limits_hold_across_a_restart() {
        let (dir, mut db) = open();
        start(
            &db,
            "runs",
            &spec("New", "Ongoing", json!({ "max_runs": 2 })),
            T0,
        );
        start(
            &db,
            "exp",
            &spec("New", "Ongoing", json!({ "expires_in_ms": 90_000 })),
            T0,
        );
        let a = take(&mut db, T0);
        let b = take(&mut db, T0);
        finish(&mut db, &a, scan(&[]), T0).unwrap();
        finish(&mut db, &b, scan(&[]), T0).unwrap();
        assert_eq!(state(&db, "exp").2, Some(T0 + MIN));
        // `exp` is capped at its expiry rather than its next slot.
        let c = take(&mut db, T0 + MIN);
        assert_eq!(c.watch, "exp");
        finish(&mut db, &c, scan(&[]), T0 + MIN).unwrap();
        assert_eq!(state(&db, "exp").2, Some(T0 + 90_000));
        // The second run of `runs` is claimed, then chasmd crashes: the
        // lost check used up no run, so it runs again after the restart.
        let c = take(&mut db, T0 + MIN);
        assert_eq!(c.watch, "runs");
        drop(db);
        let mut db = reopen(&dir);
        recover(&mut db, T0 + MIN).unwrap();
        let c = take(&mut db, T0 + 2 * MIN);
        assert_eq!(c.watch, "runs");
        finish(&mut db, &c, scan(&[]), T0 + 2 * MIN).unwrap();
        let got = claim(&mut db, T0 + 2 * MIN, &[]).unwrap();
        assert!(got.claim.is_none());
        assert_eq!(got.changed, [S]);
        for (id, why) in [
            ("runs", WatchEnd::MaxRuns {}),
            ("exp", WatchEnd::Expired {}),
        ] {
            let (st, reason, _) = state(&db, id);
            assert_eq!(st, "ended");
            assert_eq!(
                serde_json::from_str::<WatchEnd>(&reason.unwrap()).unwrap(),
                why
            );
        }
        assert_eq!(
            count(&db, "SELECT attempts FROM watches WHERE id = 'runs'"),
            2
        );
    }

    #[test]
    fn the_last_run_allowed_ends_the_watch_when_it_finishes() {
        let (_dir, mut db) = open();
        start(
            &db,
            "w",
            &spec("New", "Ongoing", json!({ "max_runs": 1 })),
            T0,
        );
        let c = take(&mut db, T0);
        committed(finish(&mut db, &c, scan(&[]), T0).unwrap());
        let (st, reason, _) = state(&db, "w");
        assert_eq!(st, "ended");
        assert_eq!(
            serde_json::from_str::<WatchEnd>(&reason.unwrap()).unwrap(),
            WatchEnd::MaxRuns {}
        );
    }

    #[test]
    fn only_complete_checks_use_up_runs() {
        let (_dir, mut db) = open();
        start(
            &db,
            "w",
            &spec("New", "Ongoing", json!({ "max_runs": 2 })),
            T0,
        );
        let runs = |db: &Connection| count(db, "SELECT attempts FROM watches");
        // Clean stops, failures and timeouts don't count.
        for n in 0..3 {
            let c = take(&mut db, T0 + n);
            assert_eq!(interrupt(&mut db, &[c.run], T0 + n).unwrap(), 1);
        }
        let c = take(&mut db, T0);
        let fail = Outcome::Failed {
            stage: WatchStage::Lookup {},
            reason: "exit 1".into(),
        };
        finish(&mut db, &c, fail, T0).unwrap();
        let c = take(&mut db, T0 + MIN);
        finish(
            &mut db,
            &c,
            Outcome::TimedOut(WatchStage::Model {}),
            T0 + MIN,
        )
        .unwrap();
        assert_eq!(runs(&db), 0);
        // An inconclusive scan is complete, and counts.
        let c = take(&mut db, T0 + 2 * MIN);
        finish(&mut db, &c, scan(&[("a", None)]), T0 + 2 * MIN).unwrap();
        assert_eq!(runs(&db), 1);
        assert_eq!(state(&db, "w").0, "active");
        let c = take(&mut db, T0 + 3 * MIN);
        finish(&mut db, &c, scan(&[]), T0 + 3 * MIN).unwrap();
        assert_eq!(runs(&db), 2);
        let (st, reason, _) = state(&db, "w");
        assert_eq!(st, "ended");
        assert_eq!(
            serde_json::from_str::<WatchEnd>(&reason.unwrap()).unwrap(),
            WatchEnd::MaxRuns {}
        );
    }

    #[test]
    fn past_the_key_cap_a_scan_forgets_the_least_recently_seen() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        let c = take(&mut db, T0);
        committed(finish(&mut db, &c, scan(&[("a", NO)]), T0).unwrap());
        // Older keys, none seen by a scan, fill the memory to its cap.
        db.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) \
             INSERT INTO watch_items (watch, item_key) \
             SELECT 'w', json_array('issues', 'k' || i) FROM n",
            [MAX_KEYS - 1],
        )
        .unwrap();
        let has = |db: &Connection, id: &str| {
            count(
                db,
                &format!(
                    "SELECT count(*) FROM watch_items WHERE item_key = '{}'",
                    item_key(&found(id, None).key)
                ),
            ) == 1
        };
        let c = take(&mut db, T0 + MIN);
        let batch = finish(
            &mut db,
            &c,
            scan(&[("a", NO), ("b", YES), ("c", YES)]),
            T0 + MIN,
        )
        .unwrap();
        assert!(committed(batch).is_some());
        assert_eq!(state(&db, "w").0, "active");
        assert_eq!(
            count(&db, "SELECT count(*) FROM watch_items"),
            i64::from(MAX_KEYS)
        );
        // `a` is older than the filler but was seen since.
        assert!(has(&db, "a") && has(&db, "b") && has(&db, "c"));
        assert!(!has(&db, "k1") && !has(&db, "k2") && has(&db, "k3"));

        // A forgotten key that returns is a new arrival again.
        let c = take(&mut db, T0 + 2 * MIN);
        let batch = finish(&mut db, &c, scan(&[("k1", YES)]), T0 + 2 * MIN).unwrap();
        assert!(committed(batch).is_some());
        let card = cards(&db, "w").pop().unwrap();
        let ids: Vec<&str> = card.items.iter().map(|i| &*i.key.id).collect();
        assert_eq!(ids, ["k1"]);
        assert_eq!(
            count(&db, "SELECT count(*) FROM watch_items"),
            i64::from(MAX_KEYS)
        );
        assert!(has(&db, "b") && !has(&db, "k3"));
    }

    #[test]
    fn a_watch_keeps_its_latest_run_summaries() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        for n in 0..25 {
            let c = take(&mut db, T0 + n * MIN);
            finish(&mut db, &c, scan(&[]), T0 + n * MIN).unwrap();
        }
        assert_eq!(count(&db, "SELECT count(*) FROM watch_runs"), KEEP_RUNS);
        assert_eq!(
            count(&db, "SELECT min(started_ms) FROM watch_runs"),
            T0 + 5 * MIN
        );
        assert_eq!(count(&db, "SELECT attempts FROM watches"), 25);
    }

    #[test]
    fn an_unreadable_spec_pauses_instead_of_running() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        db.execute("UPDATE watches SET spec = '{}'", []).unwrap();
        let got = claim(&mut db, T0, &[]).unwrap();
        assert!(got.claim.is_none());
        assert_eq!(got.changed, [S]);
        assert_eq!(state(&db, "w").0, "paused");
    }

    #[test]
    fn archive_ends_the_session_s_watches() {
        let (_dir, mut db) = open();
        start(&db, "w1", &spec("New", "Ongoing", json!({})), T0);
        insert_draft(&db, "w2", S, &spec("New", "Ongoing", json!({})), T0).unwrap();
        let c = take(&mut db, T0);
        crate::disposition::archive(&db, S, chasm_model::ActionId(ulid::Ulid(1)), T0 + 1).unwrap();
        assert_eq!(
            finish(&mut db, &c, scan(&[]), T0 + 2).unwrap(),
            Finished::Stale
        );
        for id in ["w1", "w2"] {
            let (st, reason, _) = state(&db, id);
            assert_eq!(st, "ended");
            assert_eq!(
                serde_json::from_str::<WatchEnd>(&reason.unwrap()).unwrap(),
                WatchEnd::Archived {}
            );
        }
        // Restoring doesn't start them again.
        assert!(crate::disposition::restore(&db, S).unwrap());
        assert!(claim(&mut db, T0 + 10 * MIN, &[]).unwrap().claim.is_none());
    }

    #[test]
    fn deleting_the_session_deletes_its_watch_data() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("FirstQualifying", "Ongoing", json!({})), T0);
        let c = take(&mut db, T0);
        finish(&mut db, &c, scan(&[("a", YES)]), T0).unwrap();
        take(&mut db, T0 + MIN);
        delete_session(&db, S).unwrap();
        for table in ["watches", "watch_items", "watch_runs", "watch_findings"] {
            assert_eq!(
                count(&db, &format!("SELECT count(*) FROM {table}")),
                0,
                "{table}"
            );
        }
    }

    #[test]
    fn a_batch_keeps_every_hit() {
        let (dir, mut db) = open();
        start(&db, "w", &spec("FirstQualifying", "Once", json!({})), T0);
        let c = take(&mut db, T0);
        let ids: Vec<String> = (0..25).map(|n| format!("i{n}")).collect();
        let items: Vec<_> = ids.iter().map(|id| (id.as_str(), YES)).collect();
        committed(finish(&mut db, &c, scan(&items), T0).unwrap()).unwrap();
        drop(db);
        let db = reopen(&dir);
        let card = &cards(&db, "w")[0];
        assert_eq!(card.items.len(), 25);
        assert_eq!(card.items[24].key.id, "i24");
    }

    #[test]
    fn cancelled_and_interrupted_runs_are_trimmed_too() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        for n in 0..25 {
            take(&mut db, T0 + n);
            assert!(pause(&db, "w", &WatchPause::User {}, T0 + n).unwrap());
            assert!(resume(&db, "w", T0 + n).unwrap());
        }
        take(&mut db, T0 + 30);
        recover(&mut db, T0 + 31).unwrap();
        assert_eq!(count(&db, "SELECT count(*) FROM watch_runs"), KEEP_RUNS);
        assert_eq!(
            results(&db, "w").last(),
            Some(&WatchRunOutcome::Interrupted {})
        );
    }

    #[test]
    fn a_check_that_keeps_taking_chasmd_down_pauses() {
        let (dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        for n in 0..3 {
            take(&mut db, T0 + n);
            drop(db);
            db = reopen(&dir);
            assert_eq!(recover(&mut db, T0 + n).unwrap(), 1);
        }
        let (st, reason, _) = state(&db, "w");
        assert_eq!(st, "paused");
        assert!(matches!(
            serde_json::from_str::<WatchPause>(&reason.unwrap()).unwrap(),
            WatchPause::Failures { count: 3, .. }
        ));
    }

    #[test]
    fn counts_are_of_watched_keys() {
        let (_dir, mut db) = open();
        let spec = spec(
            "New",
            "Ongoing",
            json!({ "ignore": [{ "source": "issues", "id": "fixed" }] }),
        );
        start(&db, "w", &spec, T0);
        let c = take(&mut db, T0);
        finish(&mut db, &c, scan(&[("fixed", YES), ("a", None)]), T0).unwrap();
        assert_eq!(
            results(&db, "w")[0],
            WatchRunOutcome::Inconclusive {
                records: 1,
                unknown: 1
            }
        );
        assert_eq!(count(&db, "SELECT inconclusive FROM watches"), 1);
        assert_eq!(count(&db, "SELECT failures FROM watches"), 0);
        let c = take(&mut db, T0 + MIN);
        finish(&mut db, &c, scan(&[("a", YES), ("b", NO)]), T0 + MIN).unwrap();
        assert!(matches!(
            results(&db, "w")[1],
            WatchRunOutcome::Ok {
                records: 2,
                yes: 1,
                no: 1,
                ..
            }
        ));
        assert_eq!(count(&db, "SELECT inconclusive FROM watches"), 0);
    }

    #[test]
    fn the_last_run_allowed_marks_its_batch_ended() {
        let (_dir, mut db) = open();
        start(
            &db,
            "w",
            &spec("FirstQualifying", "Ongoing", json!({ "max_runs": 1 })),
            T0,
        );
        let c = take(&mut db, T0);
        committed(finish(&mut db, &c, scan(&[("a", YES)]), T0).unwrap()).unwrap();
        assert!(cards(&db, "w")[0].ended);
        assert_eq!(state(&db, "w").0, "ended");

        start(
            &db,
            "b",
            &spec("FirstQualifying", "Ongoing", json!({ "max_runs": 1 })),
            T0,
        );
        let c = take(&mut db, T0);
        // A blocked check isn't complete, so it uses up no run.
        finish(&mut db, &c, Outcome::Blocked("sign in".into()), T0).unwrap();
        let (st, reason, _) = state(&db, "b");
        assert_eq!(st, "paused");
        assert_eq!(
            serde_json::from_str::<WatchPause>(&reason.unwrap()).unwrap(),
            WatchPause::Blocked {
                detail: "sign in".into()
            }
        );
        assert!(resume(&db, "b", T0 + MIN).unwrap());
        let c = take(&mut db, T0 + MIN);
        finish(&mut db, &c, scan(&[]), T0 + MIN).unwrap();
        assert_eq!(state(&db, "b").0, "ended");
        assert_eq!(count(&db, "SELECT attempts FROM watches WHERE id = 'b'"), 1);
    }

    #[test]
    fn complete_seeds_stand_for_the_first_scan() {
        let (_dir, mut db) = open();
        let seeds = json!({
            "seeds": [{ "key": { "source": "issues", "id": "a" } }],
            "seeds_complete": true,
        });
        start(&db, "w", &spec("New", "Ongoing", seeds), T0);
        let c = take(&mut db, T0);
        finish(&mut db, &c, scan(&[("a", YES), ("b", YES)]), T0).unwrap();
        let ids: Vec<_> = cards(&db, "w")[0]
            .items
            .iter()
            .map(|i| i.key.id.clone())
            .collect();
        assert_eq!(ids, ["b"]);
    }

    #[test]
    fn an_abandoned_claim_fails_and_backs_off() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        let c = take(&mut db, T0);
        committed(abandon(&mut db, &c, "disk full".into(), T0 + 5).unwrap());
        assert_eq!(
            results(&db, "w"),
            [WatchRunOutcome::Failed {
                stage: WatchStage::Commit {},
                reason: "disk full".into(),
            }]
        );
        assert_eq!(count(&db, "SELECT failures FROM watches"), 1);
        assert_eq!(state(&db, "w"), ("active".into(), None, Some(T0 + MIN)));
        assert_eq!(
            abandon(&mut db, &c, "again".into(), T0 + 6).unwrap(),
            Finished::Stale
        );
        // It runs again without a restart.
        let c = take(&mut db, T0 + 2 * MIN);
        committed(finish(&mut db, &c, scan(&[]), T0 + 2 * MIN).unwrap());
        assert_eq!(count(&db, "SELECT failures FROM watches"), 0);
    }

    #[test]
    fn a_failed_finish_leaves_the_claim_for_abandon() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("FirstQualifying", "Ongoing", json!({})), T0);
        db.execute_batch(
            "CREATE TEMP TRIGGER reject_finding BEFORE INSERT ON watch_findings \
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
        let c = take(&mut db, T0);
        let err = finish(&mut db, &c, scan(&[("a", YES)]), T0).unwrap_err();
        assert_eq!(count(&db, "SELECT count(*) FROM watch_items"), 0);
        assert_eq!(count(&db, "SELECT baseline_done FROM watches"), 0);
        assert_eq!(next_due(&db, &[]).unwrap(), None, "the claim is still open");
        committed(abandon(&mut db, &c, err.to_string(), T0).unwrap());
        assert!(matches!(
            results(&db, "w")[0],
            WatchRunOutcome::Failed {
                stage: WatchStage::Commit {},
                ..
            }
        ));
        assert_eq!(next_due(&db, &[]).unwrap(), Some(T0 + MIN));
    }

    fn seeds(ids: impl Iterator<Item = u32>) -> serde_json::Value {
        let seeds: Vec<_> = ids
            .map(|n| json!({ "key": { "source": "issues", "id": n.to_string() }, "last": false }))
            .collect();
        json!({ "seeds": seeds })
    }

    #[test]
    fn too_many_seeds_start_nothing() {
        let (_dir, db) = open();
        let spec = spec("New", "Ongoing", seeds(0..=MAX_KEYS));
        insert_draft(&db, "w", S, &spec, T0).unwrap();
        assert!(activate(&db, "w", T0).is_err());
        assert_eq!(state(&db, "w").0, "draft");
        assert_eq!(count(&db, "SELECT count(*) FROM watch_items"), 0);
    }

    #[test]
    fn the_seed_limit_counts_distinct_keys() {
        let (_dir, db) = open();
        let mut extra = seeds(0..MAX_KEYS);
        extra["seeds"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "key": { "source": "issues", "id": "0" }, "last": true }));
        start(&db, "w", &spec("New", "Ongoing", extra), T0);
        assert_eq!(
            count(&db, "SELECT count(*) FROM watch_items"),
            i64::from(MAX_KEYS)
        );
        // The last seed of a key wins.
        assert_eq!(
            count(
                &db,
                "SELECT last_yes FROM watch_items WHERE item_key = '[\"issues\",\"0\"]'"
            ),
            1
        );
    }

    #[test]
    fn failures_and_inconclusive_scans_count_apart() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        let fail = || Outcome::Failed {
            stage: WatchStage::Lookup {},
            reason: "exit 1".into(),
        };
        // Inconclusive, failed, inconclusive: neither streak reaches three.
        let c = take(&mut db, T0);
        finish(&mut db, &c, scan(&[("a", None)]), T0).unwrap();
        // An inconclusive scan doesn't back off.
        assert_eq!(state(&db, "w").2, Some(T0 + MIN));
        let c = take(&mut db, T0 + MIN);
        finish(&mut db, &c, fail(), T0 + MIN).unwrap();
        let counters = |db: &Connection| {
            db.query_row("SELECT failures, inconclusive FROM watches", [], |r| {
                Ok((r.get::<_, u32>(0)?, r.get::<_, u32>(1)?))
            })
            .unwrap()
        };
        assert_eq!(counters(&db), (1, 1));
        let c = take(&mut db, T0 + 3 * MIN);
        finish(&mut db, &c, scan(&[("a", None)]), T0 + 3 * MIN).unwrap();
        assert_eq!(counters(&db), (0, 2));
        assert_eq!(state(&db, "w").0, "active");
        let c = take(&mut db, T0 + 4 * MIN);
        finish(&mut db, &c, scan(&[("a", None)]), T0 + 4 * MIN).unwrap();
        assert_eq!(
            serde_json::from_str::<WatchPause>(&state(&db, "w").1.unwrap()).unwrap(),
            WatchPause::Inconclusive { count: 3 }
        );
        assert!(resume(&db, "w", T0 + 5 * MIN).unwrap());
        assert_eq!(counters(&db), (0, 0));
    }

    #[test]
    fn a_watch_keeps_a_session_from_being_discarded() {
        let (_dir, db) = open();
        db.execute("UPDATE sessions SET discardable = 1", [])
            .unwrap();
        assert!(crate::discard::untouched(&db, S).unwrap());
        insert_draft(&db, "w", S, &spec("New", "Ongoing", json!({})), T0).unwrap();
        assert!(!crate::discard::untouched(&db, S).unwrap());
    }
}
