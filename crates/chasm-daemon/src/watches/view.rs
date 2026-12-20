//! Watches as clients see them: summaries, one watch's detail and pages
//! of findings, read from [`super::store`]'s tables. Every read is scoped
//! by the owning session, so a watch or finding ID of another session
//! reads as nothing.

#![cfg_attr(
    not(test),
    allow(dead_code, reason = "the watch fetches read through these")
)]

use chasm_model::SessionId;
use chasm_protocol::{
    FindingId, WatchDetail, WatchEnd, WatchFinding, WatchId, WatchPause, WatchRev, WatchRun,
    WatchRunId, WatchRunOutcome, WatchScope, WatchState, WatchSummary,
};
use rusqlite::{Connection, OptionalExtension, Row};

use super::store::{Card, parse_spec};

/// How many ended watches a session's list keeps after its live ones.
pub(crate) const ENDED_LISTED: i64 = 5;

/// The columns [`summary`] reads, of `watches w`.
const COLUMNS: &str = "w.id, w.session, w.spec, w.state, w.reason, w.created_ms, w.state_ms, \
     w.anchor_ms, w.next_ms, w.expires_ms, w.baseline_done, w.attempts, w.failures, \
     w.last_ok_ms, \
     (SELECT max(started_ms) FROM watch_runs r WHERE r.watch = w.id), \
     (SELECT count(*) FROM watch_findings f WHERE f.watch = w.id)";

/// A watch's summary and spec; `None` for one whose spec can't be read,
/// which its next claim pauses.
fn summary(r: &Row<'_>) -> rusqlite::Result<Option<(WatchSummary, chasm_protocol::WatchSpec)>> {
    let session: String = r.get(1)?;
    let session = session.parse::<SessionId>().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, e.into())
    })?;
    let Ok(spec) = parse_spec(&r.get::<_, String>(2)?) else {
        return Ok(None);
    };
    let state: String = r.get(3)?;
    let reason: Option<String> = r.get(4)?;
    let since: i64 = r.get::<_, Option<i64>>(6)?.unwrap_or_default();
    let state = match state.as_str() {
        "active" => WatchState::Active {},
        "paused" => WatchState::Paused {
            reason: reason
                .as_deref()
                .and_then(|r| serde_json::from_str(r).ok())
                .unwrap_or(WatchPause::Other {
                    detail: "unknown".into(),
                }),
            since_ms: since,
        },
        "ended" => WatchState::Ended {
            reason: reason
                .as_deref()
                .and_then(|r| serde_json::from_str(r).ok())
                .unwrap_or(WatchEnd::Other {
                    detail: "unknown".into(),
                }),
            at_ms: since,
        },
        _ => WatchState::Draft {},
    };
    // Only a started watch has an anchor, and a started watch's proposal
    // is the revision the user confirmed.
    let started = r.get::<_, Option<i64>>(7)?.is_some();
    let active = matches!(state, WatchState::Active {});
    let p = &spec.proposal;
    let summary = WatchSummary {
        id: WatchId(r.get(0)?),
        session,
        profile: spec.profile.clone(),
        title: p.title.clone(),
        state,
        rev: spec.rev,
        confirmed: started.then_some(spec.rev),
        trigger: p.trigger,
        lifetime: p.lifetime,
        every_ms: p.every_ms,
        model: p.model.clone(),
        created_ms: r.get(5)?,
        next_ms: r.get::<_, Option<i64>>(8)?.filter(|_| active),
        last_attempt_ms: r.get(14)?,
        last_ok_ms: r.get(13)?,
        attempts: r.get(11)?,
        failures: r.get(12)?,
        max_runs: p.max_runs,
        expires_ms: r.get(9)?,
        findings: r.get(15)?,
        baselined: r.get(10)?,
    };
    Ok(Some((summary, spec)))
}

/// The watches of `scope`. A session's: drafts, active and paused ones by
/// age, then its [`ENDED_LISTED`] latest ended ones, latest first. A
/// profile's: the drafts, active and paused watches of its sessions, by age.
pub(crate) fn summaries(
    db: &Connection,
    scope: &WatchScope,
) -> rusqlite::Result<Vec<WatchSummary>> {
    let read = |sql: &str, key: &str| -> rusqlite::Result<Vec<WatchSummary>> {
        db.prepare(sql)?
            .query_map([key], summary)?
            .filter_map(|row| row.map(|row| row.map(|(s, _)| s)).transpose())
            .collect()
    };
    match scope {
        WatchScope::Session { session } => {
            let session = session.to_string();
            let mut out = read(
                &format!(
                    "SELECT {COLUMNS} FROM watches w WHERE w.session = ?1 AND w.state != 'ended' \
                     ORDER BY w.created_ms, w.rowid"
                ),
                &session,
            )?;
            out.extend(read(
                &format!(
                    "SELECT {COLUMNS} FROM watches w WHERE w.session = ?1 AND w.state = 'ended' \
                     ORDER BY w.state_ms DESC, w.rowid DESC LIMIT {ENDED_LISTED}"
                ),
                &session,
            )?);
            Ok(out)
        }
        WatchScope::Profile { profile } => read(
            &format!(
                "SELECT {COLUMNS} FROM watches w JOIN sessions s ON s.session_id = w.session \
                 WHERE s.profile_id = ?1 AND w.state != 'ended' ORDER BY w.created_ms, w.rowid"
            ),
            profile,
        ),
    }
}

/// `session`'s watch `watch` with its spec and recent checks, newest
/// first; `None` if it isn't the session's, or `rev` isn't its latest
/// revision, the only one kept.
pub(crate) fn detail(
    db: &Connection,
    session: SessionId,
    watch: &WatchId,
    rev: Option<WatchRev>,
) -> rusqlite::Result<Option<WatchDetail>> {
    let Some((summary, spec)) = db
        .query_row(
            &format!("SELECT {COLUMNS} FROM watches w WHERE w.id = ?1 AND w.session = ?2"),
            [watch.0.as_str(), &session.to_string()],
            summary,
        )
        .optional()?
        .flatten()
    else {
        return Ok(None);
    };
    if rev.is_some_and(|rev| rev != spec.rev) {
        return Ok(None);
    }
    // Runs exist only once a watch starts, and a started watch keeps its
    // revision (resuming may pin its programs again, at the same one):
    // every run is of its revision.
    let runs = db
        .prepare(
            "SELECT id, started_ms, ended_ms, result FROM watch_runs WHERE watch = ?1 \
             ORDER BY id DESC",
        )?
        .query_map([&watch.0], |r| {
            let result: Option<String> = r.get(3)?;
            Ok(WatchRun {
                id: WatchRunId(r.get(0)?),
                rev: spec.rev,
                started_ms: r.get(1)?,
                ended_ms: r.get(2)?,
                outcome: result
                    .as_deref()
                    .and_then(|r| serde_json::from_str::<WatchRunOutcome>(r).ok()),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(WatchDetail {
        summary,
        spec,
        runs,
    }))
}

/// The most findings [`findings`] reads at once.
pub(crate) const FINDINGS_MAX: u32 = 200;

/// Up to `limit`, at most [`FINDINGS_MAX`], of `session`'s findings, of
/// `watch` alone if given, older than `before` if given, newest first, each
/// with all its items. One whose card can't be read is left out.
pub(crate) fn findings(
    db: &Connection,
    session: SessionId,
    watch: Option<&WatchId>,
    before: Option<FindingId>,
    limit: u32,
) -> rusqlite::Result<Vec<WatchFinding>> {
    db.prepare(
        "SELECT f.id, f.watch, f.run_id, f.at_ms, f.body FROM watch_findings f \
         JOIN watches w ON w.id = f.watch \
         WHERE w.session = ?1 AND (?2 IS NULL OR f.watch = ?2) AND (?3 IS NULL OR f.id < ?3) \
         ORDER BY f.id DESC LIMIT ?4",
    )?
    .query_map(
        rusqlite::params![
            session.to_string(),
            watch.map(|w| w.0.as_str()),
            before.map(|b| b.0),
            limit.min(FINDINGS_MAX)
        ],
        |r| {
            let body: String = r.get(4)?;
            let Ok(card) = serde_json::from_str::<Card>(&body) else {
                return Ok(None);
            };
            Ok(Some(WatchFinding {
                id: FindingId(r.get(0)?),
                watch: WatchId(r.get(1)?),
                run: WatchRunId(r.get(2)?),
                at_ms: r.get(3)?,
                title: card.title,
                items: card.items,
                more: card.more,
                ended: card.ended,
            }))
        },
    )?
    .filter_map(Result::transpose)
    .collect()
}
