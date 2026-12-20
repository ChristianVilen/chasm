//! Persistence of watches, their item memory, runs and finding batches.
//!
//! A check is a **claim**: [`claim`] takes one due active watch in an
//! immediate transaction, opens its run and counts the attempt, snapshotting
//! the watch's generation. Everything after that happens without the
//! database until [`finish`], which in one transaction closes the run only
//! if it is still the watch's open claim at the same generation and the
//! watch is still active, then writes the item memory, at most one finding
//! batch, the outcome and the next slot. Pausing, resuming and ending bump
//! the generation and close any open claim ([`pause`], [`resume`], [`end`]),
//! so a check that outlives one commits nothing. [`recover`] closes the
//! claims a previous chasmd left open.
//!
//! The stored spec is the JSON of a watch revision (`WatchSpec`); this
//! module reads only what it needs of it ([`Spec`]). Run results, pause and
//! end reasons and finding cards are stored as the JSON of their wire types
//! (`WatchRunOutcome`, `WatchPause`, `WatchEnd`, `WatchFinding` without its
//! row fields), which [`RunResult`], [`Pause`], [`End`] and [`Card`] mirror.
//!
//! Item memory lives for the life of the watch: ending one deletes it.
//! Finding batches stay with the session. A watch keeps its latest
//! [`KEEP_RUNS`] run summaries.
#![cfg_attr(
    not(test),
    allow(dead_code, reason = "claims and finishes are driven by the scheduler")
)]

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::rule::{self, Lifetime, Memory, Observation, Rule, Trigger};
use crate::schedule::next_slot;

/// The most item keys a watch remembers. One more pauses it.
pub(crate) const MAX_KEYS: u32 = 50_000;

/// How many run summaries a watch keeps.
pub(crate) const KEEP_RUNS: i64 = 20;

/// Checks in a row that failed or were inconclusive before a watch pauses.
pub(crate) const PAUSE_AFTER: u32 = 3;

/// An item's identity: its source's namespace and its key there.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Key {
    pub source: String,
    pub id: String,
}

impl Key {
    /// The key as `watch_items` stores it.
    fn stored(&self) -> String {
        serde_json::to_string(&(&self.source, &self.id)).expect("strings encode")
    }
}

/// What this module reads of a stored `WatchSpec`.
#[derive(Debug, Deserialize)]
pub(crate) struct Spec {
    pub profile: String,
    pub proposal: Proposal,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Proposal {
    pub title: String,
    pub trigger: SpecTrigger,
    pub lifetime: SpecLifetime,
    pub every_ms: u64,
    #[serde(default)]
    pub ignore: Vec<Key>,
    #[serde(default)]
    pub seeds: Vec<Seed>,
    /// The seeds are a complete earlier scan, which stands for the first.
    #[serde(default)]
    pub seeds_complete: bool,
    #[serde(default)]
    pub max_runs: Option<u32>,
    #[serde(default)]
    pub expires_in_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) enum SpecTrigger {
    New {},
    FirstQualifying {},
    Crossing {},
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) enum SpecLifetime {
    Ongoing {},
    Once {},
}

#[derive(Debug, Deserialize)]
pub(crate) struct Seed {
    pub key: Key,
    #[serde(default)]
    pub last: Option<bool>,
}

impl Spec {
    pub(crate) fn parse(text: &str) -> Result<Spec, String> {
        serde_json::from_str(text).map_err(|e| format!("unreadable watch spec: {e}"))
    }

    fn rule(&self) -> Rule {
        Rule {
            trigger: match self.proposal.trigger {
                SpecTrigger::New {} => Trigger::New,
                SpecTrigger::FirstQualifying {} => Trigger::FirstQualifying,
                SpecTrigger::Crossing {} => Trigger::Crossing,
            },
            lifetime: match self.proposal.lifetime {
                SpecLifetime::Ongoing {} => Lifetime::Ongoing,
                SpecLifetime::Once {} => Lifetime::Once,
            },
        }
    }

    /// The next slot after `after`, never past the watch's expiry, so an
    /// expiring watch falls due to end.
    fn next(&self, anchor: i64, after: i64, expires: Option<i64>) -> i64 {
        let slot = next_slot(anchor, self.proposal.every_ms, after);
        expires.map_or(slot, |e| slot.min(e))
    }
}

/// The step of a check that failed (`WatchStage`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Stage {
    Lookup {},
    Parse {},
    Model {},
    Validate {},
    Commit {},
}

/// How a run ended, as stored in `watch_runs.result` (`WatchRunOutcome`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum RunResult {
    Ok {
        records: u32,
        yes: u32,
        no: u32,
        unknown: u32,
        alerts: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finding: Option<i64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        baseline: bool,
    },
    Inconclusive {
        records: u32,
        unknown: u32,
    },
    Blocked {
        reason: String,
    },
    Failed {
        stage: Stage,
        reason: String,
    },
    TimedOut {
        stage: Stage,
    },
    Cancelled {},
    Interrupted {},
}

/// Why a watch is paused, as stored in `watches.reason` (`WatchPause`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Pause {
    User {},
    Failures { count: u32, last: String },
    Inconclusive { count: u32 },
    Blocked { detail: String },
    Unsupported { detail: String },
    ExecutableChanged { path: String },
    PermissionRequested { detail: String },
    ModelUnavailable { detail: String },
    KeyLimit { limit: u32 },
    Other { detail: String },
}

/// Why a watch ended, as stored in `watches.reason` (`WatchEnd`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum End {
    Stopped {},
    Discarded {},
    Matched { finding: i64 },
    Expired {},
    MaxRuns {},
    Archived {},
    Replaced { by: String },
    Other { detail: String },
}

/// One reported item of a card (`FindingItem`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CardItem {
    pub key: Key,
    pub summary: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// A finding batch as stored in `watch_findings.body`: a `WatchFinding`
/// without the fields its row holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Card {
    pub title: String,
    pub items: Vec<CardItem>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// One record of a complete, validated scan, newest first.
#[derive(Clone, Debug)]
pub(crate) struct Found {
    pub key: Key,
    /// The checking agent's verdict, `None` for an explicit unknown.
    pub verdict: Option<bool>,
    pub summary: String,
    pub reason: String,
    /// Read from the record, HTTP(S) only.
    pub link: Option<String>,
}

/// What a check came to.
#[derive(Clone, Debug)]
pub(crate) enum Outcome {
    /// A complete, validated scan.
    Scan(Vec<Found>),
    /// A source needs a sign-in or refused: pauses at once.
    Blocked(String),
    /// A transient failure: backs off, pauses after [`PAUSE_AFTER`].
    Failed { stage: Stage, reason: String },
    /// A transient timeout, as [`Outcome::Failed`].
    TimedOut(Stage),
    /// A failure a retry won't fix, such as a changed program: pauses at
    /// once for `pause`.
    Halt {
        stage: Stage,
        reason: String,
        pause: Pause,
    },
}

/// A claimed check: what it runs and what [`finish`] checks it against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Claim {
    pub watch: String,
    pub run: i64,
    pub generation: i64,
    pub session: String,
    pub profile: String,
    /// The stored `WatchSpec` JSON.
    pub spec: String,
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
/// are complete. Whether it was a draft.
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
    let spec = Spec::parse(&text).map_err(spec_error)?;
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
    for seed in &spec.proposal.seeds {
        write_item(tx, id, &seed.key.stored(), rule::seed(seed.last))?;
    }
    Ok(true)
}

/// Closes the open claim of watch `id`, if any, as `result`.
fn close_claim(tx: &Connection, id: &str, result: &RunResult, now: i64) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE watch_runs SET ended_ms = ?2, result = ?3 WHERE watch = ?1 AND ended_ms IS NULL",
        params![id, now, json(result)],
    )?;
    trim_runs(tx, id)
}

/// Pauses active watch `id` for `why`, cancelling its check. Whether it
/// was active.
pub(crate) fn pause(tx: &Connection, id: &str, why: &Pause, now: i64) -> rusqlite::Result<bool> {
    let paused = tx.execute(
        "UPDATE watches SET state = 'paused', generation = generation + 1, state_ms = ?2, \
         reason = ?3, next_ms = NULL WHERE id = ?1 AND state = 'active'",
        params![id, now, json(why)],
    )? > 0;
    if paused {
        close_claim(tx, id, &RunResult::Cancelled {}, now)?;
    }
    Ok(paused)
}

/// Resumes paused watch `id` with its memory: it checks again at once,
/// then on a clock anchored now. Whether it was paused.
pub(crate) fn resume(tx: &Connection, id: &str, now: i64) -> rusqlite::Result<bool> {
    Ok(tx.execute(
        "UPDATE watches SET state = 'active', generation = generation + 1, state_ms = ?2, \
         reason = NULL, failures = 0, anchor_ms = ?2, next_ms = ?2 \
         WHERE id = ?1 AND state = 'paused'",
        params![id, now],
    )? > 0)
}

/// Ends watch `id` for `why`, cancelling its check and forgetting its
/// items. Whether it hadn't ended.
pub(crate) fn end(tx: &Connection, id: &str, why: &End, now: i64) -> rusqlite::Result<bool> {
    let ended = tx.execute(
        "UPDATE watches SET state = 'ended', generation = generation + 1, state_ms = ?2, \
         reason = ?3, next_ms = NULL WHERE id = ?1 AND state != 'ended'",
        params![id, now, json(why)],
    )? > 0;
    if ended {
        close_claim(tx, id, &RunResult::Cancelled {}, now)?;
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
        end(tx, &id, &End::Archived {}, now)?;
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

/// Closes the claims a previous chasmd left open as interrupted; how many.
/// Call before claiming anything. Their attempts stay counted, and an
/// interrupted check counts as a failed one, so a check that keeps taking
/// chasmd down pauses its watch.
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
        close_claim(&tx, id, &RunResult::Interrupted {}, now)?;
        if *count >= PAUSE_AFTER {
            let why = Pause::Failures {
                count: *count,
                last: "chasmd stopped during the check".into(),
            };
            pause(&tx, id, &why, now)?;
        }
    }
    tx.commit()?;
    Ok(open.len())
}

/// When the earliest active watch without an open claim falls due.
pub(crate) fn next_due(db: &Connection) -> rusqlite::Result<Option<i64>> {
    db.query_row(
        "SELECT min(next_ms) FROM watches w WHERE state = 'active' AND next_ms IS NOT NULL \
         AND NOT EXISTS (SELECT 1 FROM watch_runs r WHERE r.watch = w.id AND r.ended_ms IS NULL)",
        [],
        |r| r.get(0),
    )
}

/// Claims the earliest due active watch without an open claim, as of
/// `now`. A due watch past its expiry or out of runs ends instead, and one
/// whose spec can't be read pauses.
pub(crate) fn claim(db: &mut Connection, now: i64) -> rusqlite::Result<Claimed> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut out = Claimed::default();
    loop {
        let Some((id, session, text, generation, attempts, expires)) = tx
            .query_row(
                "SELECT id, session, spec, generation, attempts, expires_ms FROM watches w \
                 WHERE state = 'active' AND next_ms IS NOT NULL AND next_ms <= ?1 \
                 AND NOT EXISTS (SELECT 1 FROM watch_runs r \
                   WHERE r.watch = w.id AND r.ended_ms IS NULL) \
                 ORDER BY next_ms, id LIMIT 1",
                [now],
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
        let spec = match Spec::parse(&text) {
            Ok(spec) => spec,
            Err(detail) => {
                pause(&tx, &id, &Pause::Other { detail }, now)?;
                out.changed.push(session);
                continue;
            }
        };
        if expires.is_some_and(|e| e <= now) {
            end(&tx, &id, &End::Expired {}, now)?;
            out.changed.push(session);
            continue;
        }
        if spec.proposal.max_runs.is_some_and(|max| attempts >= max) {
            end(&tx, &id, &End::MaxRuns {}, now)?;
            out.changed.push(session);
            continue;
        }
        tx.execute(
            "INSERT INTO watch_runs (watch, generation, started_ms) VALUES (?1, ?2, ?3)",
            params![id, generation, now],
        )?;
        let run = tx.last_insert_rowid();
        tx.execute(
            "UPDATE watches SET attempts = attempts + 1 WHERE id = ?1",
            [&id],
        )?;
        out.claim = Some(Claim {
            watch: id,
            run,
            generation,
            session,
            profile: spec.profile,
            spec: text,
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
        "INSERT INTO watch_items (watch, item_key, last_yes, reported, pending_new) \
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (watch, item_key) DO UPDATE SET \
         last_yes = excluded.last_yes, reported = excluded.reported, \
         pending_new = excluded.pending_new",
    )?
    .execute(params![watch, key, m.last, m.reported, m.pending_new])
    .map(drop)
}

fn read_item(tx: &Connection, watch: &str, key: &str) -> rusqlite::Result<Option<Memory>> {
    tx.prepare_cached(
        "SELECT last_yes, reported, pending_new FROM watch_items \
         WHERE watch = ?1 AND item_key = ?2",
    )?
    .query_row([watch, key], |r| {
        Ok(Memory {
            last: r.get(0)?,
            reported: r.get(1)?,
            pending_new: r.get(2)?,
        })
    })
    .optional()
}

/// What a scan commits once its claim holds.
struct Applied {
    writes: Vec<(String, Memory)>,
    /// Every item the scan reported, in scan order.
    items: Vec<CardItem>,
    /// The watch's lifetime is satisfied.
    matched: bool,
}

/// What the watch's row becomes after a check, unless it ends.
enum Next {
    /// Stays active, next due at the slot.
    Slot(i64),
    Pause(Pause),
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
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some((text, anchor, expires, attempts, failures, baseline_done)) = tx
        .query_row(
            "SELECT w.spec, w.anchor_ms, w.expires_ms, w.attempts, w.failures, \
               w.baseline_done FROM watches w JOIN watch_runs r ON r.watch = w.id \
             WHERE w.id = ?1 AND r.id = ?2 AND r.generation = ?3 AND r.ended_ms IS NULL \
               AND w.state = 'active' AND w.generation = r.generation",
            params![claim.watch, claim.run, claim.generation],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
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
    let spec = match Spec::parse(&text) {
        Ok(spec) => spec,
        Err(detail) => {
            close_claim(
                &tx,
                &claim.watch,
                &RunResult::Failed {
                    stage: Stage::Commit {},
                    reason: detail.clone(),
                },
                now,
            )?;
            pause(&tx, &claim.watch, &Pause::Other { detail }, now)?;
            tx.commit()?;
            return Ok(Finished::Committed {
                session: claim.session.clone(),
                batch_id: None,
            });
        }
    };
    let anchor = anchor.unwrap_or(now);
    let slot = spec.next(anchor, now, expires);
    let pause_or = |count: u32, why: Pause| {
        if count >= PAUSE_AFTER {
            Next::Pause(why)
        } else {
            Next::Slot(slot)
        }
    };

    let mut applied = None;
    let (mut result, next) = match outcome {
        Outcome::Scan(found) => match scan(&tx, claim, &spec, baseline_done, &found)? {
            Err(reason) => (
                RunResult::Failed {
                    stage: Stage::Validate {},
                    reason: reason.clone(),
                },
                backoff(&spec, anchor, now, expires, failures + 1, reason),
            ),
            Ok((_, counts)) if counts.stored + counts.new_keys > MAX_KEYS as usize => (
                RunResult::Failed {
                    stage: Stage::Commit {},
                    reason: format!("more than {MAX_KEYS} items to remember"),
                },
                Next::Pause(Pause::KeyLimit { limit: MAX_KEYS }),
            ),
            Ok((a, c)) if c.records > 0 && c.yes == 0 && c.no == 0 => {
                applied = Some(a);
                let count = failures + 1;
                (
                    RunResult::Inconclusive {
                        records: c.records,
                        unknown: c.unknown,
                    },
                    pause_or(count, Pause::Inconclusive { count }),
                )
            }
            Ok((a, c)) => {
                let result = RunResult::Ok {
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
            RunResult::Blocked {
                reason: reason.clone(),
            },
            Next::Pause(Pause::Blocked { detail: reason }),
        ),
        Outcome::Failed { stage, reason } => (
            RunResult::Failed {
                stage,
                reason: reason.clone(),
            },
            backoff(&spec, anchor, now, expires, failures + 1, reason),
        ),
        Outcome::TimedOut(stage) => (
            RunResult::TimedOut { stage },
            backoff(
                &spec,
                anchor,
                now,
                expires,
                failures + 1,
                "timed out".into(),
            ),
        ),
        Outcome::Halt {
            stage,
            reason,
            pause,
        } => (RunResult::Failed { stage, reason }, Next::Pause(pause)),
    };
    let ok = matches!(result, RunResult::Ok { .. });
    let matched = applied.as_ref().is_some_and(|a| a.matched);
    // The last run allowed ends the watch however it went.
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
            "UPDATE watches SET baseline_done = 1 WHERE id = ?1",
            [&claim.watch],
        )?;
        if !a.items.is_empty() {
            let card = Card {
                title: spec.proposal.title.clone(),
                items: a.items,
                more: 0,
                ended: matched || out_of_runs,
            };
            tx.execute(
                "INSERT INTO watch_findings (watch, run_id, at_ms, body) VALUES (?1, ?2, ?3, ?4)",
                params![claim.watch, claim.run, now, json(&card)],
            )?;
            let id = tx.last_insert_rowid();
            batch_id = Some(id);
            if let RunResult::Ok { finding, .. } = &mut result {
                *finding = Some(id);
            }
            tx.execute(
                "UPDATE watch_runs SET result = ?2 WHERE id = ?1",
                params![claim.run, json(&result)],
            )?;
        }
    }
    tx.execute(
        "UPDATE watches SET failures = ?2, last_ok_ms = CASE WHEN ?3 THEN ?4 ELSE last_ok_ms END \
         WHERE id = ?1",
        params![claim.watch, if ok { 0 } else { failures + 1 }, ok, now],
    )?;
    if let Some(finding) = batch_id.filter(|_| matched) {
        end(&tx, &claim.watch, &End::Matched { finding }, now)?;
    } else if out_of_runs {
        end(&tx, &claim.watch, &End::MaxRuns {}, now)?;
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
    tx.commit()?;
    Ok(Finished::Committed {
        session: claim.session.clone(),
        batch_id,
    })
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

/// The next slot after the `count`th transient failure in a row: two
/// intervals after the first, four after the second, a pause after
/// [`PAUSE_AFTER`].
fn backoff(
    spec: &Spec,
    anchor: i64,
    now: i64,
    expires: Option<i64>,
    count: u32,
    last: String,
) -> Next {
    if count >= PAUSE_AFTER {
        return Next::Pause(Pause::Failures { count, last });
    }
    let every = i64::try_from(spec.proposal.every_ms).unwrap_or(i64::MAX);
    let skip = (1i64 << count.min(2)) - 1;
    Next::Slot(spec.next(
        anchor,
        now.saturating_add(every.saturating_mul(skip)),
        expires,
    ))
}

/// A scan's verdicts over its distinct, not ignored keys.
struct Counts {
    records: u32,
    yes: u32,
    no: u32,
    unknown: u32,
    /// The scan records its keys without alerting.
    baseline: bool,
    /// Keys the scan adds to the watch's memory.
    new_keys: usize,
    /// Keys the watch remembers now.
    stored: usize,
}

/// Reconciles a complete scan against the watch's memory of its keys, or
/// says why it must not commit.
fn scan(
    tx: &Connection,
    claim: &Claim,
    spec: &Spec,
    baseline_done: bool,
    found: &[Found],
) -> rusqlite::Result<Result<(Applied, Counts), String>> {
    let keys: Vec<String> = found.iter().map(|f| f.key.stored()).collect();
    let ignored: HashSet<String> = spec.proposal.ignore.iter().map(Key::stored).collect();
    // Each distinct key with its merged verdict, a definite one winning.
    let mut verdicts: HashMap<&str, Option<bool>> = HashMap::new();
    for (key, f) in keys.iter().zip(found) {
        if !ignored.contains(key) {
            let v = verdicts.entry(key).or_insert(None);
            *v = v.or(f.verdict);
        }
    }
    let mut previous = HashMap::new();
    for &key in verdicts.keys() {
        if let Some(m) = read_item(tx, &claim.watch, key)? {
            previous.insert(key.to_owned(), m);
        }
    }
    let observations: Vec<Observation<'_>> = keys
        .iter()
        .zip(found)
        .map(|(key, f)| Observation {
            key,
            verdict: f.verdict,
        })
        .collect();
    let rule = spec.rule();
    let reconciled = match rule::reconcile(rule, baseline_done, &ignored, &previous, &observations)
    {
        Ok(r) => r,
        Err(rule::ScanError::Contradictory(..)) => {
            return Ok(Err("contradictory verdicts for one item".into()));
        }
    };
    let new_keys = verdicts
        .keys()
        .filter(|k| !previous.contains_key(**k))
        .count();
    let stored = if new_keys == 0 {
        0
    } else {
        tx.query_row(
            "SELECT count(*) FROM watch_items WHERE watch = ?1",
            [&claim.watch],
            |r| r.get(0),
        )?
    };
    // A hit's evidence is that of an entry of its key that said yes.
    let items = reconciled
        .hits
        .iter()
        .map(|&i| {
            let f = (i..found.len())
                .find(|&j| keys[j] == keys[i] && found[j].verdict == Some(true))
                .map_or(&found[i], |j| &found[j]);
            CardItem {
                key: f.key.clone(),
                summary: f.summary.clone(),
                reason: f.reason.clone(),
                link: f.link.clone(),
            }
        })
        .collect();
    let count = |want: Option<bool>| verdicts.values().filter(|&&v| v == want).count() as u32;
    let counts = Counts {
        records: verdicts.len() as u32,
        yes: count(Some(true)),
        no: count(Some(false)),
        unknown: count(None),
        baseline: !baseline_done && rule.trigger != Trigger::FirstQualifying,
        new_keys,
        stored,
    };
    let applied = Applied {
        writes: reconciled
            .writes
            .into_iter()
            .map(|(i, m)| (keys[i].clone(), m))
            .collect(),
        items,
        matched: reconciled.ended,
    };
    Ok(Ok((applied, counts)))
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
            "title": "Pikler triangles",
            "brief": "Only in Uusimaa.",
            "matches": "new listings",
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
            key: Key {
                source: "tori".into(),
                id: id.into(),
            },
            verdict,
            summary: format!("listing {id}"),
            reason: "available".into(),
            link: Some(format!("https://example.com/{id}")),
        }
    }

    fn scan(items: &[(&str, Option<bool>)]) -> Outcome {
        Outcome::Scan(items.iter().map(|&(id, v)| found(id, v)).collect())
    }

    fn take(db: &mut Connection, now: i64) -> Claim {
        claim(db, now).unwrap().claim.expect("a due watch")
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

    fn results(db: &Connection, id: &str) -> Vec<RunResult> {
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
    fn a_claim_takes_a_due_watch_once_and_counts_the_attempt() {
        let (_dir, mut db) = open();
        insert_draft(&db, "w", S, &spec("New", "Ongoing", json!({})), T0).unwrap();
        assert!(
            claim(&mut db, T0).unwrap().claim.is_none(),
            "a draft never runs"
        );
        assert!(activate(&db, "w", T0).unwrap());
        assert!(!activate(&db, "w", T0).unwrap());
        assert_eq!(next_due(&db).unwrap(), Some(T0));
        let c = take(&mut db, T0);
        assert_eq!((c.watch.as_str(), c.session.as_str()), ("w", S));
        assert_eq!(c.profile, "default");
        assert_eq!(c.generation, 1);
        assert!(claim(&mut db, T0 + 10 * MIN).unwrap().claim.is_none());
        assert_eq!(next_due(&db).unwrap(), None);
        assert_eq!(count(&db, "SELECT attempts FROM watches"), 1);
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
            RunResult::Ok {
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
        assert_eq!(card.title, "Pikler triangles");
        let ids: Vec<_> = card.items.iter().map(|i| i.key.id.as_str()).collect();
        assert_eq!(ids, ["c", "d"]);
        assert_eq!(card.items[0].link.as_deref(), Some("https://example.com/c"));
        assert!(!card.ended);
        assert_eq!(
            results(&db, "w")[1],
            RunResult::Ok {
                records: 4,
                yes: 3,
                no: 1,
                unknown: 0,
                alerts: 2,
                finding: Some(batch),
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
        assert!(pause(&db, "w", &Pause::User {}, T0 + 1).unwrap());
        assert_eq!(results(&db, "w"), [RunResult::Cancelled {}]);
        assert!(claim(&mut db, T0 + 10 * MIN).unwrap().claim.is_none());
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
        assert_eq!(count(&db, "SELECT attempts FROM watches"), 2);
    }

    #[test]
    fn a_stop_during_lookup_cancels_the_check_and_forgets_the_items() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        let c = take(&mut db, T0);
        finish(&mut db, &c, scan(&[("a", YES)]), T0).unwrap();
        let c = take(&mut db, T0 + MIN);
        assert!(end(&db, "w", &End::Stopped {}, T0 + MIN + 1).unwrap());
        assert!(!end(&db, "w", &End::Stopped {}, T0 + MIN + 2).unwrap());
        assert_eq!(
            finish(&mut db, &c, scan(&[("b", YES)]), T0 + MIN + 3).unwrap(),
            Finished::Stale
        );
        let (st, reason, next) = state(&db, "w");
        assert_eq!((st.as_str(), next), ("ended", None));
        assert_eq!(
            serde_json::from_str::<End>(&reason.unwrap()).unwrap(),
            End::Stopped {}
        );
        assert_eq!(results(&db, "w")[1], RunResult::Cancelled {});
        assert_eq!(count(&db, "SELECT count(*) FROM watch_items"), 0);
        assert!(claim(&mut db, T0 + 10 * MIN).unwrap().claim.is_none());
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
        assert_eq!(results(&db, "w"), [RunResult::Interrupted {}]);
        assert_eq!(
            finish(&mut db, &lost, scan(&[("a", YES)]), T0 + 6).unwrap(),
            Finished::Stale
        );
        // The missed slot runs once, its attempt counted with the lost one.
        let c = take(&mut db, T0 + 5);
        assert_eq!(count(&db, "SELECT attempts FROM watches"), 2);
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
            RunResult::Ok {
                records: 1,
                yes: 1,
                no: 0,
                unknown: 0,
                alerts: 1,
                finding: batch,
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
        assert!(claim(&mut db, T0).unwrap().claim.is_none());
        assert!(pause(&db, "w1", &Pause::User {}, T0 + 1).unwrap());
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
            serde_json::from_str::<End>(&reason.unwrap()).unwrap(),
            End::Matched { finding: batch }
        );
        let card = &cards(&db, "w")[0];
        assert!(card.ended && card.items.len() == 2);
        assert_eq!(count(&db, "SELECT count(*) FROM watch_items"), 0);
        // The run that ended it keeps its result.
        assert!(matches!(
            results(&db, "w")[1],
            RunResult::Ok { alerts: 2, .. }
        ));
    }

    #[test]
    fn ignored_and_seeded_keys() {
        let (_dir, mut db) = open();
        let spec = spec(
            "New",
            "Ongoing",
            json!({
                "ignore": [{ "source": "tori", "id": "sold" }],
                "seeds": [{ "key": { "source": "tori", "id": "discussed" } }],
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
                scan(&[("sold", YES), ("discussed", YES), ("fresh", YES)]),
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
                "SELECT count(*) FROM watch_items WHERE item_key LIKE '%sold%'"
            ),
            0
        );
    }

    #[test]
    fn failures_back_off_twice_then_four_times_then_pause() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        let fail = || Outcome::Failed {
            stage: Stage::Lookup {},
            reason: "exit 1".into(),
        };
        let c = take(&mut db, T0);
        finish(&mut db, &c, fail(), T0 + 5).unwrap();
        assert_eq!(state(&db, "w").2, Some(T0 + 2 * MIN));
        let c = take(&mut db, T0 + 2 * MIN);
        finish(
            &mut db,
            &c,
            Outcome::TimedOut(Stage::Model {}),
            T0 + 2 * MIN + 5,
        )
        .unwrap();
        assert_eq!(state(&db, "w").2, Some(T0 + 6 * MIN));
        let c = take(&mut db, T0 + 6 * MIN);
        finish(&mut db, &c, fail(), T0 + 6 * MIN + 5).unwrap();
        let (st, reason, next) = state(&db, "w");
        assert_eq!((st.as_str(), next), ("paused", None));
        assert_eq!(
            serde_json::from_str::<Pause>(&reason.unwrap()).unwrap(),
            Pause::Failures {
                count: 3,
                last: "exit 1".into()
            }
        );
        // Nothing failed changed the baseline.
        assert_eq!(count(&db, "SELECT baseline_done FROM watches"), 0);

        // Resumed, it starts the count over, and a success clears it.
        assert!(resume(&db, "w", T0 + 10 * MIN).unwrap());
        let c = take(&mut db, T0 + 10 * MIN);
        finish(&mut db, &c, fail(), T0 + 10 * MIN).unwrap();
        let c = take(&mut db, T0 + 12 * MIN);
        finish(&mut db, &c, scan(&[]), T0 + 12 * MIN).unwrap();
        assert_eq!(count(&db, "SELECT failures FROM watches"), 0);
        assert_eq!(state(&db, "w").2, Some(T0 + 13 * MIN));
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
            RunResult::Inconclusive {
                records: 1,
                unknown: 1
            }
        );
        let (st, reason, _) = state(&db, "w");
        assert_eq!(st, "paused");
        assert_eq!(
            serde_json::from_str::<Pause>(&reason.unwrap()).unwrap(),
            Pause::Inconclusive { count: 3 }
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
        let why = Pause::ExecutableChanged {
            path: "/usr/bin/flea".into(),
        };
        finish(
            &mut db,
            &c,
            Outcome::Halt {
                stage: Stage::Lookup {},
                reason: "changed".into(),
                pause: why.clone(),
            },
            T0,
        )
        .unwrap();
        let reason = |id| serde_json::from_str::<Pause>(&state(&db, id).1.unwrap()).unwrap();
        assert_eq!(
            reason("w1"),
            Pause::Blocked {
                detail: "sign in".into()
            }
        );
        assert_eq!(reason("w2"), why);
        assert_eq!(
            results(&db, "w1"),
            [RunResult::Blocked {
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
        // The second run of `runs` is claimed, then chasmd restarts.
        let c = take(&mut db, T0 + MIN);
        assert_eq!(c.watch, "runs");
        drop(db);
        let mut db = reopen(&dir);
        recover(&mut db, T0 + MIN).unwrap();
        let got = claim(&mut db, T0 + 2 * MIN).unwrap();
        assert!(got.claim.is_none());
        assert_eq!(got.changed, [S]);
        for (id, why) in [("runs", End::MaxRuns {}), ("exp", End::Expired {})] {
            let (st, reason, _) = state(&db, id);
            assert_eq!(st, "ended");
            assert_eq!(serde_json::from_str::<End>(&reason.unwrap()).unwrap(), why);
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
            serde_json::from_str::<End>(&reason.unwrap()).unwrap(),
            End::MaxRuns {}
        );
    }

    #[test]
    fn too_many_keys_pause_the_watch_and_write_nothing() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("FirstQualifying", "Ongoing", json!({})), T0);
        db.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) \
             INSERT INTO watch_items (watch, item_key) SELECT 'w', 'k' || i FROM n",
            [MAX_KEYS - 1],
        )
        .unwrap();
        let c = take(&mut db, T0);
        assert_eq!(
            committed(finish(&mut db, &c, scan(&[("a", YES), ("b", YES)]), T0).unwrap()),
            None
        );
        let (st, reason, _) = state(&db, "w");
        assert_eq!(st, "paused");
        assert_eq!(
            serde_json::from_str::<Pause>(&reason.unwrap()).unwrap(),
            Pause::KeyLimit { limit: MAX_KEYS }
        );
        assert_eq!(
            count(&db, "SELECT count(*) FROM watch_items"),
            i64::from(MAX_KEYS - 1)
        );
        assert!(cards(&db, "w").is_empty());
        assert_eq!(count(&db, "SELECT baseline_done FROM watches"), 0);
    }

    #[test]
    fn a_contradictory_scan_changes_no_memory() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("FirstQualifying", "Ongoing", json!({})), T0);
        let c = take(&mut db, T0);
        committed(finish(&mut db, &c, scan(&[("a", YES), ("a", NO)]), T0).unwrap());
        assert_eq!(count(&db, "SELECT count(*) FROM watch_items"), 0);
        assert_eq!(count(&db, "SELECT baseline_done FROM watches"), 0);
        assert!(matches!(
            results(&db, "w")[0],
            RunResult::Failed {
                stage: Stage::Validate {},
                ..
            }
        ));
        assert_eq!(state(&db, "w").2, Some(T0 + 2 * MIN));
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
        let got = claim(&mut db, T0).unwrap();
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
                serde_json::from_str::<End>(&reason.unwrap()).unwrap(),
                End::Archived {}
            );
        }
        // Restoring doesn't start them again.
        assert!(crate::disposition::restore(&db, S).unwrap());
        assert!(claim(&mut db, T0 + 10 * MIN).unwrap().claim.is_none());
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
        assert_eq!((card.items.len(), card.more), (25, 0));
        assert_eq!(card.items[24].key.id, "i24");
    }

    #[test]
    fn cancelled_and_interrupted_runs_are_trimmed_too() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("New", "Ongoing", json!({})), T0);
        for n in 0..25 {
            take(&mut db, T0 + n);
            assert!(pause(&db, "w", &Pause::User {}, T0 + n).unwrap());
            assert!(resume(&db, "w", T0 + n).unwrap());
        }
        take(&mut db, T0 + 30);
        recover(&mut db, T0 + 31).unwrap();
        assert_eq!(count(&db, "SELECT count(*) FROM watch_runs"), KEEP_RUNS);
        assert_eq!(results(&db, "w").last(), Some(&RunResult::Interrupted {}));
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
            serde_json::from_str::<Pause>(&reason.unwrap()).unwrap(),
            Pause::Failures { count: 3, .. }
        ));
    }

    #[test]
    fn counts_are_of_distinct_watched_keys() {
        let (_dir, mut db) = open();
        let spec = spec(
            "New",
            "Ongoing",
            json!({ "ignore": [{ "source": "tori", "id": "sold" }] }),
        );
        start(&db, "w", &spec, T0);
        let c = take(&mut db, T0);
        finish(
            &mut db,
            &c,
            scan(&[("sold", YES), ("a", None), ("a", None)]),
            T0,
        )
        .unwrap();
        assert_eq!(
            results(&db, "w")[0],
            RunResult::Inconclusive {
                records: 1,
                unknown: 1
            }
        );
        assert_eq!(count(&db, "SELECT failures FROM watches"), 1);
        let c = take(&mut db, T0 + MIN);
        finish(
            &mut db,
            &c,
            scan(&[("a", YES), ("a", YES), ("b", NO)]),
            T0 + MIN,
        )
        .unwrap();
        assert!(matches!(
            results(&db, "w")[1],
            RunResult::Ok {
                records: 2,
                yes: 1,
                no: 1,
                ..
            }
        ));
    }

    #[test]
    fn a_merged_hit_carries_the_evidence_that_said_yes() {
        let (_dir, mut db) = open();
        start(&db, "w", &spec("FirstQualifying", "Ongoing", json!({})), T0);
        let c = take(&mut db, T0);
        let mut unsure = found("a", None);
        unsure.reason = "availability unclear".into();
        let mut sure = found("a", YES);
        sure.reason = "seller confirms".into();
        finish(&mut db, &c, Outcome::Scan(vec![unsure, sure]), T0).unwrap();
        assert_eq!(cards(&db, "w")[0].items[0].reason, "seller confirms");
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
            &spec("New", "Ongoing", json!({ "max_runs": 1 })),
            T0,
        );
        let c = take(&mut db, T0);
        finish(&mut db, &c, Outcome::Blocked("sign in".into()), T0).unwrap();
        let (st, reason, _) = state(&db, "b");
        assert_eq!(st, "ended");
        assert_eq!(
            serde_json::from_str::<End>(&reason.unwrap()).unwrap(),
            End::MaxRuns {}
        );
    }

    #[test]
    fn complete_seeds_stand_for_the_first_scan() {
        let (_dir, mut db) = open();
        let seeds = json!({
            "seeds": [{ "key": { "source": "tori", "id": "a" } }],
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
    fn a_watch_keeps_a_session_from_being_discarded() {
        let (_dir, db) = open();
        db.execute("UPDATE sessions SET discardable = 1", [])
            .unwrap();
        assert!(crate::discard::untouched(&db, S).unwrap());
        insert_draft(&db, "w", S, &spec("New", "Ongoing", json!({})), T0).unwrap();
        assert!(!crate::discard::untouched(&db, S).unwrap());
    }
}
