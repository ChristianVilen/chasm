//! The deadline thread's look at the automations.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chasm_protocol::{AutomationId, AutomationLate, AutomationRunId, Repeat};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{PURGE_AFTER_MS, STOP_AFTER_MS, notices, over, purge, start, store, tree};
use crate::Shared;
use crate::schedule::{TICK, next_slot};

/// How far after its due time a run counts as late: beyond the longest the
/// deadline thread goes between looks.
const LATE_MS: i64 = 60_000;

/// One look at `now`: ends the runs that are over, claims those that fell
/// due, starts the claimed ones and purges what was deleted. Returns how
/// long until the next look.
pub(crate) fn pass(shared: &Arc<Shared>, now: i64) -> Result<Duration, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    // First, so that one over since before a due time doesn't hold it up.
    over::look(shared);
    folders_back(shared).map_err(sql)?;
    let up_since = shared.state().recovered_at.unwrap_or(now);
    if fall_due(shared, now, up_since).map_err(sql)? {
        super::changed(shared);
    }
    // After the due times, which ask for a look.
    tree::look(shared, now)?;
    start::claimed(shared, now)?;
    purge::stop(shared, now)?;
    purge::due(shared, now)?;
    purge::old_chats(shared, now)?;
    let next: Option<i64> = shared
        .with_db(|db| {
            db.query_row(
                "SELECT min(at) FROM (\
                   SELECT next_ms AS at FROM automations \
                     WHERE deleted_ms IS NULL AND paused IS NULL AND next_ms > ?2 \
                   UNION ALL SELECT deleted_ms + ?1 FROM automations \
                     WHERE deleted_ms IS NOT NULL AND deleted_ms + ?1 > ?2 \
                   UNION ALL SELECT deleted_ms + ?3 FROM automations \
                     WHERE deleted_ms IS NOT NULL AND deleted_ms + ?3 > ?2)",
                [PURGE_AFTER_MS, now, STOP_AFTER_MS],
                |r| r.get(0),
            )
        })
        .map_err(sql)?;
    Ok(next.map_or(TICK, |at| {
        Duration::from_millis(u64::try_from(at - now).unwrap_or(0)).min(TICK)
    }))
}

/// Has the automations that paused because their folder was gone wait only
/// for the user, once it is there again.
fn folders_back(shared: &Shared) -> rusqlite::Result<()> {
    let paused: Vec<(String, String)> = shared.with_db(|db| {
        db.prepare_cached(
            "SELECT automation_id, json_extract(paused, '$.FolderGone.path') FROM automations \
             WHERE deleted_ms IS NULL AND json_extract(paused, '$.FolderGone.path') IS NOT NULL",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()
    })?;
    let mut any = false;
    for (id, path) in paused {
        if Path::new(&path).is_dir() {
            any |= store::folder_back(&shared.db(), &AutomationId(id), &path)?;
        }
    }
    if any {
        super::changed(shared);
    }
    Ok(())
}

/// Starts at `now` the runs already claimed, which the user asked for, while
/// nothing falls due after a sleep. The rest waits: the network may not be
/// back for a look at what runs left, which counts for the due times before
/// it, and a deletion's Undo may still show.
pub(crate) fn asked(shared: &Arc<Shared>, now: i64) -> Result<(), String> {
    start::claimed(shared, now)
}

/// Handles each automation due at `now`: whether any was. One that can't
/// be read doesn't keep the others from running, and is looked at again
/// after [`TICK`].
fn fall_due(shared: &Shared, now: i64, up_since: i64) -> rusqlite::Result<bool> {
    struct Due {
        id: String,
        due_ms: i64,
        repeat: String,
        anchor_ms: i64,
        open: Vec<Open>,
    }
    /// A run that holds it up: its ID, chat, whether it ended and when what
    /// it left was last looked at.
    struct Open {
        run: String,
        session: Option<String>,
        ended: bool,
        looked_ms: Option<i64>,
    }
    let due: Vec<Due> = shared.with_db(|db| {
        let mut open = db.prepare_cached(
            "SELECT run_id, session_id, ended_ms IS NOT NULL, looked_ms FROM automation_runs \
             WHERE automation_id = ?1 AND released_ms IS NULL",
        )?;
        db.prepare_cached(
            "SELECT automation_id, next_ms, repeat, anchor_ms FROM automations \
             WHERE deleted_ms IS NULL AND paused IS NULL AND next_ms <= ?1",
        )?
        .query_map([now], |r| {
            let id: String = r.get(0)?;
            let runs = open.query_map([&id], |r| {
                Ok(Open {
                    run: r.get(0)?,
                    session: r.get(1)?,
                    ended: r.get(2)?,
                    looked_ms: r.get(3)?,
                })
            })?;
            Ok(Due {
                open: runs.collect::<rusqlite::Result<_>>()?,
                id,
                due_ms: r.get(1)?,
                repeat: r.get(2)?,
                anchor_ms: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()
    })?;
    let mut any = false;
    for due in due {
        // Whether its run is over isn't known yet.
        let recovers = |s: &String| !shared.state().session_blockers(s).is_empty();
        if due
            .open
            .iter()
            .any(|r| r.session.as_ref().is_some_and(recovers))
        {
            continue;
        }
        // Nor whether what it left was merged before the last of the due
        // times that passed.
        let last = serde_json::from_str::<Repeat>(&due.repeat).map_or(due.due_ms, |repeat| {
            passed(&repeat, due.anchor_ms, due.due_ms, now).1
        });
        let mut known = true;
        for run in due.open.iter().filter(|r| r.ended) {
            // Each is asked for, so that all are looked at at once.
            known &= tree::looked(shared, &run.run, run.looked_ms, last);
        }
        if !known {
            continue;
        }
        any = true;
        let id = AutomationId(due.id);
        if let Err(e) = fall_due_one(&mut shared.db(), &id, now, up_since) {
            eprintln!("chasmd: automation {} is due and cannot run: {e}", id.0);
        }
    }
    Ok(any)
}

fn fall_due_one(
    db: &mut Connection,
    id: &AutomationId,
    now: i64,
    up_since: i64,
) -> Result<(), Box<dyn std::error::Error>> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: Option<(String, i64, i64)> = tx
        .query_row(
            "SELECT repeat, anchor_ms, next_ms FROM automations WHERE automation_id = ?1 \
             AND deleted_ms IS NULL AND paused IS NULL AND next_ms <= ?2",
            params![id.0, now],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    // Changed, paused or deleted since it was listed.
    let Some((repeat, anchor, first)) = found else {
        return Ok(());
    };
    let repeat: Repeat = serde_json::from_str(&repeat)?;
    let (passed, last, next) = passed(&repeat, anchor, first, now);
    let had_run: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM automation_runs WHERE automation_id = ?1 AND due_ms = ?2)",
        params![id.0, last],
        |r| r.get(0),
    )?;
    match store::open_run(&tx, id)? {
        // The clock was set back since.
        _ if had_run => {}
        Some(run) => {
            tx.execute(
                "UPDATE automation_runs SET skipped = skipped + ?2, overrun_ms = \
                   CASE WHEN ended_ms IS NULL THEN coalesce(overrun_ms, ?3) ELSE overrun_ms END \
                 WHERE run_id = ?1",
                params![run.0, passed, first],
            )?;
            notices::overrun(&tx, &run)?;
        }
        None => {
            let late = match now - last > LATE_MS {
                false => None,
                true if last < up_since => Some(AutomationLate::Down),
                true => Some(AutomationLate::Asleep),
            };
            let run = AutomationRunId(ulid::Ulid::generate().to_string());
            store::claim(&tx, &run, id, Some(last), late, now)?;
        }
    }
    tx.execute(
        "UPDATE automations SET next_ms = ?2 WHERE automation_id = ?1",
        params![id.0, next],
    )?;
    tx.commit()?;
    Ok(())
}

/// The due times of `repeat` from `first`, one of them, up to `now`: how
/// many, the last of them, and the next after `now`.
fn passed(repeat: &Repeat, anchor: i64, first: i64, now: i64) -> (u32, i64, Option<i64>) {
    let next = next_slot(repeat, anchor, now);
    if let Repeat::Every { every_ms } = repeat {
        let every = i64::try_from(*every_ms).unwrap_or(i64::MAX).max(1);
        let more = (now - first).max(0) / every;
        let count = u32::try_from(more + 1).unwrap_or(u32::MAX);
        return (count, first + more * every, next);
    }
    let (mut count, mut last) = (1, first);
    while let Some(at) = next_slot(repeat, anchor, last).filter(|at| *at <= now) {
        (count, last) = (count + 1, at);
    }
    (count, last, next)
}

/// Recomputes, as of `now`, when each automation with a cron expression
/// next falls due, for the local time zone in force. One due already is
/// left to run. Whether any moved.
pub(crate) fn rezone(db: &Connection, now: i64) -> rusqlite::Result<bool> {
    let rows: Vec<(String, String, i64, i64)> = db
        .prepare(
            "SELECT automation_id, repeat, anchor_ms, next_ms FROM automations WHERE next_ms > ?1",
        )?
        .query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut moved = false;
    for (id, repeat, anchor, at) in rows {
        let Ok(repeat @ Repeat::Cron { .. }) = serde_json::from_str(&repeat) else {
            continue;
        };
        let next = next_slot(&repeat, anchor, now);
        if next != Some(at) {
            db.execute(
                "UPDATE automations SET next_ms = ?2 WHERE automation_id = ?1 AND next_ms = ?3",
                params![id, next, at],
            )?;
            moved = true;
        }
    }
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    #[test]
    fn times_missed_are_counted_and_the_last_one_is_the_run_s() {
        let every = Repeat::Every {
            every_ms: HOUR as u64,
        };
        assert_eq!(passed(&every, 0, HOUR, HOUR), (1, HOUR, Some(2 * HOUR)));
        assert_eq!(
            passed(&every, 0, HOUR, 4 * HOUR + 5),
            (4, 4 * HOUR, Some(5 * HOUR))
        );
        let cron = Repeat::Cron {
            cron: "0 * * * *".into(),
        };
        assert_eq!(
            passed(&cron, 0, 10 * HOUR, 12 * HOUR + 7),
            (3, 12 * HOUR, Some(13 * HOUR))
        );
    }
}
