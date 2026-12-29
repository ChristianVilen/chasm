//! The rows of automations and their runs.

use chasm_model::{AgentMode, Harness};
use chasm_protocol::{
    AutomationCard, AutomationDetail, AutomationFailing, AutomationHold, AutomationId,
    AutomationLate, AutomationLeft, AutomationOutcome, AutomationPause, AutomationPlace,
    AutomationRow, AutomationRunId, AutomationRunRef, AutomationRunRow, ProjectId, Repeat,
    ReportKind,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::notices;

/// The code of a run that is over with no report.
pub(super) const NO_RESULT: &str = "no_result";

/// The most runs one page of [`detail`] holds.
const MAX_PAGE: u32 = 200;

pub(super) fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("it encodes")
}

/// What a run starts with: its automation as it was when it was claimed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Definition {
    pub(super) name: String,
    pub(super) prompt: String,
    pub(super) project: ProjectId,
    pub(super) place: AutomationPlace,
    pub(super) harness: Harness,
    pub(super) mode: AgentMode,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
}

impl Definition {
    fn of((row, prompt): (AutomationRow, String)) -> Self {
        Self {
            name: row.name,
            prompt,
            project: row.project,
            place: row.place,
            harness: row.harness,
            mode: row.mode,
            model: row.model,
            effort: row.effort,
        }
    }
}

/// What run `id` starts with.
pub(super) fn used(db: &Connection, id: &AutomationRunId) -> rusqlite::Result<Definition> {
    let text: String = db.query_row(
        "SELECT definition FROM automation_runs WHERE run_id = ?1",
        [&id.0],
        |r| r.get(0),
    )?;
    parsed(&text)
}

fn unreadable(e: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(e.into())
}

pub(super) fn parsed<T: DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(unreadable)
}

pub(super) fn place_text(place: AutomationPlace) -> &'static str {
    match place {
        AutomationPlace::Checkout => "checkout",
        AutomationPlace::Worktree => "worktree",
    }
}

pub(super) fn late_text(late: AutomationLate) -> &'static str {
    match late {
        AutomationLate::Asleep => "asleep",
        AutomationLate::Down => "down",
    }
}

pub(super) fn exists(db: &Connection, id: &AutomationId) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM automations WHERE automation_id = ?1)",
        [&id.0],
        |r| r.get(0),
    )
}

/// Automation `id` with its prompt, unless it is deleted. Its runs aren't
/// read: `latest` and `finding` are `None`, and it has no `notices`.
pub(super) fn definition(
    db: &Connection,
    id: &AutomationId,
) -> rusqlite::Result<Option<(AutomationRow, String)>> {
    db.prepare_cached(
        "SELECT a.name, a.prompt, a.project_id, p.profile_id, a.place, a.repeat, a.harness, \
         a.mode, a.model, a.effort, a.created_ms, a.next_ms, a.paused, a.failing, \
         a.failing_since_ms, a.rev, a.runs_rev, \
         (SELECT count(*) FROM automation_runs r WHERE r.automation_id = a.automation_id \
           AND r.outcome IN ('unable', 'failed') AND r.ended_ms >= a.failing_since_ms), \
         EXISTS (SELECT 1 FROM automation_runs r WHERE r.automation_id = a.automation_id \
           AND r.outcome IN ('unable', 'failed') AND coalesce(r.code, r.outcome) = a.failing \
           AND r.ended_ms >= a.failing_since_ms AND r.seen_ms IS NOT NULL) \
         FROM automations a LEFT JOIN projects p ON p.project_id = a.project_id \
         WHERE a.automation_id = ?1 AND a.deleted_ms IS NULL",
    )?
    .query_row([&id.0], |r| {
        let mode: String = r.get(7)?;
        let paused: Option<String> = r.get(12)?;
        let paused: Option<AutomationPause> = paused.as_deref().map(parsed).transpose()?;
        let failing = match (r.get(13)?, r.get(14)?) {
            (Some(code), Some(since_ms)) => Some(AutomationFailing {
                code,
                since_ms,
                run: None,
                times: r.get(17)?,
                seen: r.get(18)?,
            }),
            _ => None,
        };
        let next_ms = r.get::<_, Option<i64>>(11)?.filter(|_| paused.is_none());
        Ok((
            AutomationRow {
                id: id.clone(),
                name: r.get(0)?,
                project: ProjectId(r.get(2)?),
                profile: r.get(3)?,
                place: match r.get::<_, String>(4)?.as_str() {
                    "worktree" => AutomationPlace::Worktree,
                    _ => AutomationPlace::Checkout,
                },
                repeat: parsed::<Repeat>(&r.get::<_, String>(5)?)?,
                harness: crate::harness::column(r, 6)?,
                mode: AgentMode::parse(&mode)
                    .ok_or_else(|| unreadable(format!("unknown mode {mode:?}")))?,
                model: r.get(8)?,
                effort: r.get(9)?,
                created_ms: r.get(10)?,
                rev: (r.get::<_, String>(15)?.parse()).map_err(|e| unreadable(format!("{e:?}")))?,
                runs_rev: r.get(16)?,
                next_ms,
                utc_offset_s: chasm_protocol::utc_offset_s(
                    next_ms.unwrap_or_else(chasm_core::clock::now_ms),
                    &chrono::Local,
                ),
                paused,
                failing,
                latest: None,
                waiting: Vec::new(),
                finding: None,
                notices: Vec::new(),
            },
            r.get(1)?,
        ))
    })
    .optional()
}

const RUN: &str = "run_id, due_ms, claimed_ms, late, session_id, skipped, overrun_ms, outcome, \
                   report_text, code, detail, ended_ms, seen_ms, worktree, branch, changes, \
                   released_ms, n, merged, gone_ms, made_ms, \
                   session_id IS NOT NULL \
                     AND session_id NOT IN (SELECT session_id FROM sessions), \
                   worktree IS NOT NULL AND gone_ms IS NOT NULL AND looked_ms IS NULL";

fn run_row(r: &Row<'_>) -> rusqlite::Result<AutomationRunRow> {
    let session: Option<String> = r.get(4)?;
    let (released, made): (Option<i64>, Option<i64>) = (r.get(16)?, r.get(20)?);
    let gone = r.get::<_, Option<i64>>(19)?.is_some();
    let text = |i| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
    Ok(AutomationRunRow {
        id: AutomationRunId(r.get(0)?),
        n: r.get(17)?,
        due_ms: r.get(1)?,
        begun_ms: r.get(2)?,
        late: r
            .get::<_, Option<String>>(3)?
            .map(|late| match late.as_str() {
                "asleep" => AutomationLate::Asleep,
                _ => AutomationLate::Down,
            }),
        session: session
            .map(|s| s.parse().map_err(|e: String| unreadable(e)))
            .transpose()?,
        chat_deleted: r.get(21)?,
        skipped: r.get(5)?,
        overrun_ms: r.get(6)?,
        outcome: match r.get::<_, Option<String>>(7)?.as_deref() {
            None => None,
            Some("stopped") => Some(AutomationOutcome::Stopped {}),
            Some("failed") => Some(AutomationOutcome::Failed {
                code: text(9)?,
                message: text(10)?,
            }),
            Some(kind) => Some(AutomationOutcome::Reported {
                kind: ReportKind::parse(kind)
                    .ok_or_else(|| unreadable(format!("unknown outcome {kind:?}")))?,
                text: text(8)?,
            }),
        },
        ended_ms: r.get(11)?,
        worktree: r.get(13)?,
        branch: r.get(14)?,
        left: (r.get::<_, Option<String>>(15)?.as_deref())
            .map(parsed)
            .transpose()?,
        waits: r.get::<_, Option<i64>>(11)?.is_some() && released.is_none(),
        merged: r.get(18)?,
        gone,
        removed: r.get(22)?,
        back: !gone && released.is_some_and(|at| made.is_some_and(|made| made > at)),
        seen: r.get::<_, Option<i64>>(12)?.is_some(),
    })
}

/// Run `id`, whether or not its automation is deleted.
pub(super) fn run(
    db: &Connection,
    id: &AutomationRunId,
) -> rusqlite::Result<Option<AutomationRunRow>> {
    db.prepare_cached(&format!(
        "SELECT {RUN} FROM automation_runs WHERE run_id = ?1"
    ))?
    .query_row([&id.0], run_row)
    .optional()
}

/// Marks run `id` as opened by the user, if it ended and wasn't: whether it
/// did.
pub(super) fn see(db: &Connection, id: &AutomationRunId, now: i64) -> rusqlite::Result<bool> {
    let seen = db.execute(
        "UPDATE automation_runs SET seen_ms = ?2 \
         WHERE run_id = ?1 AND ended_ms IS NOT NULL AND seen_ms IS NULL",
        params![id.0, now],
    )?;
    if seen > 0 {
        notices::seen(db, id, now)?;
    }
    Ok(seen > 0)
}

/// The run `session` is the chat of.
pub(crate) fn run_of(db: &Connection, session: &str) -> rusqlite::Result<Option<AutomationRunRef>> {
    db.prepare_cached("SELECT automation_id, run_id FROM automation_runs WHERE session_id = ?1")?
        .query_row([session], |r| {
            Ok(AutomationRunRef {
                automation: AutomationId(r.get(0)?),
                run: AutomationRunId(r.get(1)?),
            })
        })
        .optional()
}

/// Whether the user wrote in the chat of `run` after it ended.
pub(crate) fn replied_since(db: &Connection, run: &AutomationRunId) -> rusqlite::Result<bool> {
    db.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM automation_runs \
           WHERE run_id = ?1 AND replied_ms IS NOT NULL)",
    )?
    .query_row([&run.0], |r| r.get(0))
}

/// Whether `session` is the chat of a run the user stopped and hasn't
/// written in since: nothing but that starts its agent again.
pub(crate) fn stopped(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.prepare_cached(
        "SELECT 1 FROM automation_runs \
         WHERE session_id = ?1 AND outcome = 'stopped' AND replied_ms IS NULL",
    )?
    .exists([session])
}

/// The user wrote in the chat `session`: a reply, if that is of a run which
/// is over.
pub(crate) fn replied(tx: &Connection, session: &str, now: i64) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "UPDATE automation_runs SET replied_ms = ?2 \
         WHERE session_id = ?1 AND ended_ms IS NOT NULL AND replied_ms IS NULL",
    )?
    .execute(params![session, now])
    .map(drop)
}

/// Automation `id` with its latest state, unless it is deleted.
pub(crate) fn row(db: &Connection, id: &AutomationId) -> rusqlite::Result<Option<AutomationRow>> {
    let Some((row, _)) = definition(db, id)? else {
        return Ok(None);
    };
    with_runs(db, row).map(Some)
}

/// The runs of `id` that `which` picks, newest first, `limit` of them at most
/// or all with -1.
fn runs(
    db: &Connection,
    id: &AutomationId,
    which: &str,
    limit: i64,
) -> rusqlite::Result<Vec<AutomationRunRow>> {
    db.prepare_cached(&format!(
        "SELECT {RUN} FROM automation_runs WHERE automation_id = ?1 {which} \
         ORDER BY n DESC LIMIT ?2"
    ))?
    .query_map(params![id.0, limit], run_row)?
    .collect()
}

/// `row` with what its runs came to.
fn with_runs(db: &Connection, mut row: AutomationRow) -> rusqlite::Result<AutomationRow> {
    let id = &row.id.clone();
    let newest = |which| runs(db, id, which, 1).map(|mut found| found.pop());
    row.latest = newest("")?;
    row.waiting = runs(
        db,
        id,
        "AND ended_ms IS NOT NULL AND released_ms IS NULL",
        -1,
    )?;
    row.waiting
        .retain(|run| Some(&run.id) != row.latest.as_ref().map(|r| &r.id));
    if let Some(failing) = &mut row.failing {
        failing.run = newest("AND outcome IN ('unable', 'failed')")?;
    }
    row.finding = newest(
        "AND seen_ms IS NULL AND (outcome = 'attention' OR (changes IS NOT NULL \
           AND (released_ms IS NULL OR outcome NOT IN ('unable', 'failed'))))",
    )?
    .filter(|run| (row.latest.iter().chain(&row.waiting)).all(|r| r.id != run.id));
    row.notices = notices::untold(db, id)?;
    Ok(row)
}

/// The automations made in the chat of `session`, oldest first.
pub(crate) fn cards(db: &Connection, session: &str) -> rusqlite::Result<Vec<AutomationCard>> {
    db.prepare_cached(
        "SELECT c.automation_id, c.name, c.made_ms, \
         a.automation_id IS NULL OR a.deleted_ms IS NOT NULL \
         FROM automation_cards c LEFT JOIN automations a USING (automation_id) \
         WHERE c.session_id = ?1 ORDER BY c.made_ms, c.automation_id",
    )?
    .query_map([session], |r| {
        Ok(AutomationCard {
            id: AutomationId(r.get(0)?),
            name: r.get(1)?,
            made_ms: r.get(2)?,
            deleted: r.get(3)?,
        })
    })?
    .collect()
}

/// The chat with the card of `id`, if it was made in one.
pub(super) fn made_in(db: &Connection, id: &AutomationId) -> rusqlite::Result<Option<String>> {
    db.prepare_cached("SELECT session_id FROM automation_cards WHERE automation_id = ?1")?
        .query_row([&id.0], |r| r.get(0))
        .optional()
}

/// Every automation that isn't deleted, oldest first. One that can't be read is left out and logged.
pub(crate) fn rows(db: &Connection) -> rusqlite::Result<Vec<AutomationRow>> {
    let ids: Vec<String> = db
        .prepare_cached(
            "SELECT automation_id FROM automations WHERE deleted_ms IS NULL ORDER BY automation_id",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok((ids.into_iter())
        .map(AutomationId)
        .filter_map(|id| match row(db, &id) {
            Ok(row) => row,
            Err(e) => {
                eprintln!("chasmd: cannot read automation {}: {e}", id.0);
                None
            }
        })
        .collect())
}

pub(super) fn detail(
    db: &Connection,
    id: &AutomationId,
    before: Option<&AutomationRunId>,
    limit: u32,
) -> rusqlite::Result<Option<AutomationDetail>> {
    let Some((row, prompt)) = definition(db, id)? else {
        return Ok(None);
    };
    let row = with_runs(db, row)?;
    let limit = limit.min(MAX_PAGE);
    let mut runs: Vec<AutomationRunRow> = db
        .prepare_cached(&format!(
            "SELECT {RUN} FROM automation_runs WHERE automation_id = ?1 \
             AND (?2 IS NULL OR n < (SELECT n FROM automation_runs WHERE run_id = ?2)) \
             ORDER BY n DESC LIMIT ?3"
        ))?
        .query_map(params![id.0, before.map(|b| &b.0), limit + 1], run_row)?
        .collect::<rusqlite::Result<_>>()?;
    let more = runs.len() > limit as usize;
    runs.truncate(limit as usize);
    Ok(Some(AutomationDetail {
        row,
        prompt,
        runs,
        more,
    }))
}

/// The ended runs of `id`, newest first.
pub(super) fn ended_runs(
    db: &Connection,
    id: &AutomationId,
) -> rusqlite::Result<Vec<AutomationRunRow>> {
    runs(db, id, "AND ended_ms IS NOT NULL", -1)
}

/// The newest run of `id` that holds up the next, if one does: the one
/// going on, if that isn't over.
pub(super) fn open_run(
    db: &Connection,
    id: &AutomationId,
) -> rusqlite::Result<Option<AutomationRunId>> {
    db.prepare_cached(
        "SELECT run_id FROM automation_runs WHERE automation_id = ?1 AND released_ms IS NULL \
         ORDER BY n DESC LIMIT 1",
    )?
    .query_row([&id.0], |r| r.get(0).map(AutomationRunId))
    .optional()
}

/// [`open_run`], and why it does.
pub(super) fn held_by(
    db: &Connection,
    id: &AutomationId,
) -> rusqlite::Result<Option<(AutomationRunId, AutomationHold)>> {
    let Some(run) = open_run(db, id)?.map(|open| run(db, &open)).transpose()? else {
        return Ok(None);
    };
    Ok(run.map(|run| {
        let hold = match (run.waits, run.worktree) {
            (true, Some(worktree)) => AutomationHold::Changes {
                worktree,
                branch: run.branch,
                left: run.left.unwrap_or(AutomationLeft::Unknown {
                    reason: "chasm hasn't finished looking".into(),
                }),
            },
            _ => AutomationHold::Going {},
        };
        (run.id, hold)
    }))
}

/// Claims `run` of `id`, which starts with what `id` is now.
pub(super) fn claim(
    tx: &Connection,
    run: &AutomationRunId,
    id: &AutomationId,
    due_ms: Option<i64>,
    late: Option<AutomationLate>,
    now: i64,
) -> rusqlite::Result<()> {
    let definition = definition(tx, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    tx.execute(
        "INSERT INTO automation_runs (run_id, automation_id, n, due_ms, late, claimed_ms, \
         definition) VALUES (?1, ?2, \
           (SELECT coalesce(max(n), 0) + 1 FROM automation_runs WHERE automation_id = ?2), \
           ?3, ?4, ?5, ?6)",
        params![
            run.0,
            id.0,
            due_ms,
            late.map(late_text),
            now,
            json(&Definition::of(definition)),
        ],
    )
    .map(drop)
}

/// Pauses `id` for `why`, unless it is paused already: whether it did.
pub(super) fn pause(
    tx: &Connection,
    id: &AutomationId,
    why: &AutomationPause,
) -> rusqlite::Result<bool> {
    tx.execute(
        "UPDATE automations SET paused = ?2 WHERE automation_id = ?1 AND paused IS NULL",
        params![id.0, json(why)],
    )
    .map(|n| n > 0)
}

/// Leaves `id`, paused because `path` was gone, paused as the user would:
/// whether it was.
pub(super) fn folder_back(
    db: &Connection,
    id: &AutomationId,
    path: &str,
) -> rusqlite::Result<bool> {
    // First, as only one still paused for it is looked at again.
    folder_there(db, id)?;
    let gone = AutomationPause::FolderGone { path: path.into() };
    let back = db.execute(
        "UPDATE automations SET paused = ?3 WHERE automation_id = ?1 AND paused = ?2",
        params![id.0, json(&gone), json(&AutomationPause::User {})],
    )? > 0;
    if back {
        // Nobody needs to hear that it was gone any more.
        super::notices::resumed(db, id)?;
    }
    Ok(back)
}

/// That the folder of `id` was gone is no failure of it any more.
fn folder_there(db: &Connection, id: &AutomationId) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE automations SET failing = NULL, failing_since_ms = NULL \
         WHERE automation_id = ?1 AND failing = ?2",
        params![id.0, chasm_protocol::FOLDER_GONE],
    )
    .map(drop)
}

/// Goes on with the schedule of `id` from its first time after `now`.
pub(super) fn resume(tx: &Connection, id: &AutomationId, now: i64) -> rusqlite::Result<()> {
    let (repeat, anchor): (String, i64) = tx.query_row(
        "SELECT repeat, anchor_ms FROM automations WHERE automation_id = ?1",
        [&id.0],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let next = crate::schedule::next_slot(&parsed(&repeat)?, anchor, now);
    tx.execute(
        "UPDATE automations SET paused = NULL, next_ms = ?2 WHERE automation_id = ?1",
        params![id.0, next],
    )?;
    folder_there(tx, id)?;
    notices::resumed(tx, id)
}

/// Ends run `run` as `outcome` at `now`, unless it ended already: whether it
/// did. The next one may start then, unless this one has a worktree: that is
/// looked at first ([`super::tree`]).
pub(super) fn end_run(
    tx: &Connection,
    run: &AutomationRunId,
    outcome: &AutomationOutcome,
    now: i64,
) -> rusqlite::Result<bool> {
    let (kind, code, message) = match outcome {
        AutomationOutcome::Reported { kind, .. } => (kind.as_str(), None, None),
        AutomationOutcome::Failed { code, message } => ("failed", Some(code), Some(message)),
        AutomationOutcome::Stopped {} => ("stopped", None, None),
    };
    let ended = tx.execute(
        "UPDATE automation_runs SET outcome = ?2, code = ?3, detail = ?4, ended_ms = ?5, \
         released_ms = CASE WHEN worktree IS NULL OR session_id IS NULL OR gone_ms IS NOT NULL \
           THEN ?5 END, \
         asks = NULL \
         WHERE run_id = ?1 AND ended_ms IS NULL",
        params![run.0, kind, code, message, now],
    )?;
    if ended == 0 {
        return Ok(false);
    }
    let new_failure = match (outcome, outcome.failure()) {
        // It says nothing of whether the job can be done.
        (AutomationOutcome::Stopped {}, _) => false,
        (_, Some(code)) => {
            tx.execute(
                "UPDATE automations SET failing = ?2, failing_since_ms = ?3 \
                 WHERE automation_id = \
                   (SELECT automation_id FROM automation_runs WHERE run_id = ?1) \
                 AND failing IS NOT ?2",
                params![run.0, code, now],
            )? > 0
        }
        (_, None) => {
            tx.execute(
                "UPDATE automations SET failing = NULL, failing_since_ms = NULL \
                 WHERE automation_id = \
                   (SELECT automation_id FROM automation_runs WHERE run_id = ?1)",
                [&run.0],
            )?;
            false
        }
    };
    notices::ended(tx, run, outcome, new_failure)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A database with one automation and no runs.
    fn automation() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        db.execute(
            "INSERT INTO automations (automation_id, name, prompt, project_id, place, repeat, \
             anchor_ms, harness, mode, created_ms, rev) \
             VALUES ('a', 'n', 'p', 'p', 'checkout', '{\"every_ms\":60000}', 0, \
             'claude', 'default', 0, '00000000000000000000000001')",
            [],
        )
        .unwrap();
        (dir, db)
    }

    /// The row of the automation once its runs came to `outcomes`, oldest
    /// first, the last of them seen if `seen`: how often it failed in a row,
    /// which run besides the latest still asks to be opened, and how many
    /// runs the user is to be told of.
    fn after(
        db: &Connection,
        outcomes: &[AutomationOutcome],
        seen: bool,
    ) -> (Option<u32>, Option<u32>, u32) {
        db.execute_batch("DELETE FROM automation_notices; DELETE FROM automation_runs;")
            .unwrap();
        db.execute(
            "UPDATE automations SET failing = NULL, failing_since_ms = NULL",
            [],
        )
        .unwrap();
        let id = AutomationId("a".into());
        for (n, outcome) in (1..).zip(outcomes) {
            let run = AutomationRunId(n.to_string());
            claim(db, &run, &id, None, None, n).unwrap();
            assert!(end_run(db, &run, outcome, n).unwrap());
        }
        if seen {
            see(db, &AutomationRunId(outcomes.len().to_string()), 9).unwrap();
        }
        let row = row(db, &id).unwrap().unwrap();
        assert_eq!(row.latest.unwrap().n as usize, outcomes.len());
        let told = row.notices.iter().map(|n| n.earlier + 1).sum();
        (row.failing.map(|f| f.times), row.finding.map(|r| r.n), told)
    }

    /// A finding is always told, a failure only if the run before it didn't
    /// fail for the same reason, and a quiet run never.
    #[test]
    fn a_later_success_ends_a_failure_and_no_finding() {
        let said = |kind| AutomationOutcome::Reported {
            kind,
            text: "so".into(),
        };
        let quiet = || said(ReportKind::Quiet);
        let finding = || said(ReportKind::Attention);
        let unable = || said(ReportKind::Unable);
        let failed = |code: &str| AutomationOutcome::Failed {
            code: code.into(),
            message: "why".into(),
        };
        let stopped = || AutomationOutcome::Stopped {};
        let (_dir, db) = automation();
        for (outcomes, expected) in [
            (vec![quiet()], (None, None, 0)),
            (vec![finding(), quiet()], (None, Some(1), 1)),
            (vec![finding(), finding(), quiet()], (None, Some(2), 2)),
            (vec![failed("x"), quiet()], (None, None, 1)),
            (vec![unable(), finding()], (None, None, 2)),
            (vec![finding(), failed("x"), quiet()], (None, Some(1), 2)),
            (vec![failed("x"), stopped()], (Some(1), None, 1)),
            (vec![failed("x"), failed("x")], (Some(2), None, 1)),
            (
                vec![failed("x"), stopped(), failed("x")],
                (Some(2), None, 1),
            ),
            (vec![failed("x"), failed("y")], (Some(1), None, 2)),
            (vec![failed("x"), unable()], (Some(1), None, 2)),
            (vec![failed("x"), quiet(), failed("x")], (Some(1), None, 2)),
        ] {
            assert_eq!(after(&db, &outcomes, false), expected, "{outcomes:?}");
        }
        // Opening the latest leaves an earlier finding to be opened.
        let seen = after(&db, &[finding(), quiet()], true);
        assert_eq!(seen, (None, Some(1), 1));
    }

    /// Opening a failed run marks the current failure streak seen across
    /// further runs with the same failure, until a different failure or a
    /// run that worked.
    #[test]
    fn seen_failure_stays_seen_until_a_different_one_or_a_success() {
        let unable = || AutomationOutcome::Reported {
            kind: ReportKind::Unable,
            text: "offline".into(),
        };
        let quiet = || AutomationOutcome::Reported {
            kind: ReportKind::Quiet,
            text: "ok".into(),
        };
        let failed = |code: &str| AutomationOutcome::Failed {
            code: code.into(),
            message: "why".into(),
        };
        let (_dir, db) = automation();
        let id = AutomationId("a".into());
        let mut n = 0i64;
        let mut run = |outcome: AutomationOutcome| {
            n += 1;
            let run_id = AutomationRunId(n.to_string());
            claim(&db, &run_id, &id, None, None, n).unwrap();
            assert!(end_run(&db, &run_id, &outcome, n).unwrap());
            run_id
        };
        let state = || {
            let f = row(&db, &id).unwrap().unwrap().failing;
            f.map(|f| (f.times, f.seen))
        };

        let r1 = run(unable());
        assert_eq!(state(), Some((1, false)));
        assert!(see(&db, &r1, 100).unwrap());
        assert_eq!(state(), Some((1, true)));

        // Another run failing the same way stays seen and keeps counting.
        run(unable());
        assert_eq!(state(), Some((2, true)));

        // A stopped run doesn't unsee it either.
        run(AutomationOutcome::Stopped {});
        assert_eq!(state(), Some((2, true)));

        // A different failure marks it again.
        let r4 = run(failed("signed_out"));
        assert_eq!(state(), Some((1, false)));
        assert!(see(&db, &r4, 200).unwrap());
        assert_eq!(state(), Some((1, true)));

        // After a run works, a later failure marks it again.
        run(quiet());
        assert_eq!(state(), None);
        run(unable());
        assert_eq!(state(), Some((1, false)));
    }
}
