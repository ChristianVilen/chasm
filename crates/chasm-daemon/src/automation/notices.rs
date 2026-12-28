//! What the user is told of the runs, once: rows written in the transaction
//! that brings about what they tell, and sent with their automation until
//! the app says that it told them. So nothing is lost while no app is
//! connected, and nothing is told again after a restart.
//!
//! How a run ended makes one notice at most. What no longer holds, such as
//! an answered question, is deleted if it wasn't told.

use std::collections::BTreeMap;

use chasm_protocol::{
    AutomationId, AutomationNotice, AutomationNoticeKind as Kind, AutomationOutcome,
    AutomationRunId, ReportKind,
};
use rusqlite::{Connection, params};

use super::store;

fn ended_cause(run: &AutomationRunId) -> String {
    format!("ended:{}", run.0)
}

/// Adds a notice of `run` for `cause`, unless that ever had one: whether it
/// did.
fn add(db: &Connection, run: &AutomationRunId, kind: Kind, cause: &str) -> rusqlite::Result<bool> {
    db.prepare_cached(
        "INSERT OR IGNORE INTO automation_notices \
           (automation_id, run_id, kind, cause) \
         SELECT automation_id, run_id, ?2, ?3 FROM automation_runs WHERE run_id = ?1",
    )?
    .execute(params![run.0, kind.as_str(), cause])
    .map(|n| n > 0)
}

/// `run` ended as `outcome`; `new_failure` if the one before it didn't fail
/// for the same reason.
pub(super) fn ended(
    tx: &Connection,
    run: &AutomationRunId,
    outcome: &AutomationOutcome,
    new_failure: bool,
) -> rusqlite::Result<()> {
    // It neither waits nor goes on.
    tx.execute(
        "DELETE FROM automation_notices \
         WHERE run_id = ?1 AND kind IN ('asks', 'overrun') AND told_ms IS NULL",
        [&run.0],
    )?;
    let kind = match outcome {
        AutomationOutcome::Reported {
            kind: ReportKind::Attention,
            ..
        } => Kind::Finding,
        _ if new_failure => Kind::Failed,
        _ => return Ok(()),
    };
    add(tx, run, kind, &ended_cause(run)).map(drop)
}

/// The failed start of `run` paused its automation: that is told, whatever
/// the run before it failed for.
pub(super) fn paused(tx: &Connection, run: &AutomationRunId) -> rusqlite::Result<()> {
    if !add(tx, run, Kind::Paused, &ended_cause(run))? {
        tx.execute(
            "UPDATE automation_notices SET kind = 'paused' WHERE cause = ?1",
            [ended_cause(run)],
        )?;
    }
    Ok(())
}

/// The schedule of `id` goes on.
pub(super) fn resumed(tx: &Connection, id: &AutomationId) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM automation_notices \
         WHERE automation_id = ?1 AND kind = 'paused' AND told_ms IS NULL",
        [&id.0],
    )
    .map(drop)
}

/// `run` held up the next when that was due. That is told of one still
/// going; one that waits for the user says that instead.
pub(super) fn overrun(tx: &Connection, run: &AutomationRunId) -> rusqlite::Result<()> {
    let goes_on: bool = tx.query_row(
        "SELECT r.ended_ms IS NULL AND NOT EXISTS (SELECT 1 FROM automation_notices n \
           WHERE n.run_id = r.run_id AND n.kind = 'asks' AND n.cause = r.asks) \
         FROM automation_runs r WHERE r.run_id = ?1",
        [&run.0],
        |r| r.get(0),
    )?;
    if goes_on {
        add(tx, run, Kind::Overrun, &format!("overrun:{}", run.0))?;
    }
    Ok(())
}

/// What the going run `run` asks the user now, by the ID of its cause of
/// attention: whether a notice came or went.
pub(crate) fn asks(
    db: &Connection,
    run: &AutomationRunId,
    cause: Option<&str>,
) -> rusqlite::Result<bool> {
    let tx = db.unchecked_transaction()?;
    let going = tx.execute(
        "UPDATE automation_runs SET asks = ?2 WHERE run_id = ?1 AND ended_ms IS NULL",
        params![run.0, cause],
    )?;
    if going == 0 {
        return Ok(false);
    }
    let answered = tx.execute(
        "DELETE FROM automation_notices \
         WHERE run_id = ?1 AND kind = 'asks' AND told_ms IS NULL AND cause IS NOT ?2",
        params![run.0, cause],
    )?;
    let new = match cause {
        Some(cause) => add(&tx, run, Kind::Asks, cause)?,
        None => false,
    };
    tx.commit()?;
    Ok(new || answered > 0)
}

/// `run`, which is over, left changes in its worktree. That is told whatever
/// its agent said, unless how it ended was told, or the user saw it.
pub(super) fn left_changes(tx: &Connection, run: &AutomationRunId) -> rusqlite::Result<()> {
    let seen: bool = tx.query_row(
        "SELECT seen_ms IS NOT NULL FROM automation_runs WHERE run_id = ?1",
        [&run.0],
        |r| r.get(0),
    )?;
    if !seen {
        add(tx, run, Kind::Changes, &ended_cause(run))?;
    }
    Ok(())
}

/// The user opened `run`, and saw how it ended.
pub(super) fn seen(db: &Connection, run: &AutomationRunId, now: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE automation_notices SET told_ms = ?2 WHERE run_id = ?1 AND told_ms IS NULL",
        params![run.0, now],
    )
    .map(drop)
}

/// The notices `seqs` of `id` were told, and those they stand for: whether
/// any wasn't before.
pub(super) fn told(
    tx: &Connection,
    id: &AutomationId,
    seqs: &[i64],
    now: i64,
) -> rusqlite::Result<bool> {
    let mut any = false;
    for seq in seqs {
        any |= tx.execute(
            "UPDATE automation_notices SET told_ms = ?3 \
             WHERE automation_id = ?1 AND seq <= ?2 AND told_ms IS NULL AND kind = \
               (SELECT kind FROM automation_notices WHERE seq = ?2 AND automation_id = ?1)",
            params![id.0, seq, now],
        )? > 0;
    }
    Ok(any)
}

/// What the user wasn't told of `id`: the latest of each kind, oldest first.
/// How a run ended is told once its worktree was looked at for changes, which
/// the notice then tells too.
pub(super) fn untold(
    db: &Connection,
    id: &AutomationId,
) -> rusqlite::Result<Vec<AutomationNotice>> {
    let latest: BTreeMap<i64, (String, u32)> = db
        .prepare_cached(
            "SELECT max(seq), kind, count(*) FROM automation_notices n \
             WHERE automation_id = ?1 AND told_ms IS NULL \
               AND NOT EXISTS (SELECT 1 FROM automation_runs r \
                 WHERE r.run_id = n.run_id AND r.worktree IS NOT NULL \
                   AND r.ended_ms IS NOT NULL AND r.released_ms IS NULL \
                   AND r.looked_ms IS NULL) \
             GROUP BY kind",
        )?
        .query_map([&id.0], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (seq, (kind, count)) in latest {
        let run: String = db
            .prepare_cached("SELECT run_id FROM automation_notices WHERE seq = ?1")?
            .query_row([seq], |r| r.get(0))?;
        if let (Some(kind), Some(run)) =
            (Kind::parse(&kind), store::run(db, &AutomationRunId(run))?)
        {
            out.push(AutomationNotice {
                seq,
                kind,
                run,
                earlier: count - 1,
            });
        }
    }
    Ok(out)
}
