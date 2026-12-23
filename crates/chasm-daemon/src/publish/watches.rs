//! Watch fetches: a session's or profile's watches, one watch's spec and
//! checks, and pages of findings; and what a committed check publishes.

use std::sync::Arc;

use chasm_protocol::{FetchBody, FetchError, FetchId, FetchReq, WatchScope};
use rusqlite::{Connection, OptionalExtension};

use super::out::Conn;
use crate::Shared;
use crate::watches::{store, view};

/// The most findings one page of `FetchReq::WatchFindings` holds.
const MAX_PAGE: u32 = 100;

/// Answers a watch fetch on the fetch pool.
pub(super) fn fetch(shared: &Arc<Shared>, conn: &Arc<Conn>, req: FetchId, what: FetchReq) {
    let job_shared = shared.clone();
    super::submit_fetch(
        &shared.pools.fetches,
        conn,
        req,
        super::Disconnect::Skip,
        move || {
            answer(&job_shared.db(), what).map_err(|e| FetchError::Internal {
                message: e.to_string(),
            })?
        },
    );
}

/// Whether session `session` is stored.
fn stored(db: &Connection, session: &chasm_model::SessionId) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM sessions WHERE session_id = ?1)",
        [session.to_string()],
        |r| r.get(0),
    )
}

/// The body of watch fetch `what`, read from `db`.
fn answer(db: &Connection, what: FetchReq) -> rusqlite::Result<Result<FetchBody, FetchError>> {
    Ok(Ok(match what {
        FetchReq::Watches { scope } => {
            if let WatchScope::Session { session } = &scope
                && !stored(db, session)?
            {
                return Ok(Err(FetchError::NotFound {}));
            }
            FetchBody::Watches {
                watches: view::summaries(db, &scope)?,
            }
        }
        FetchReq::Watch { session, watch } => {
            let Some(detail) = view::detail(db, session, &watch)? else {
                return Ok(Err(FetchError::NotFound {}));
            };
            FetchBody::Watch {
                watch: Box::new(detail),
            }
        }
        FetchReq::WatchFindings {
            session,
            watch,
            before,
            limit,
        } => {
            if !stored(db, &session)? {
                return Ok(Err(FetchError::NotFound {}));
            }
            let limit = limit.min(MAX_PAGE);
            let mut findings = view::findings(db, session, watch.as_ref(), before, limit + 1)?;
            let more = findings.len() > limit as usize;
            findings.truncate(limit as usize);
            FetchBody::WatchFindings { findings, more }
        }
        _ => unreachable!("routed to watches"),
    }))
}

/// Publishes what check `claim` committed, given `finished`, what
/// [`store::finish`] or [`store::abandon`] returned for it, and `db`, the
/// caller's connection, read after the commit: a new finding, or the watch
/// pausing or ending, shows in its session's live snapshot and index row.
/// A check that only moved the watch on to its next slot publishes
/// nothing, so a watch's check times and counts in the snapshot may lag.
pub(crate) fn publish_committed(
    shared: &Shared,
    db: &Connection,
    claim: &store::Claim,
    finished: &store::Finished,
) {
    let store::Finished::Committed { session, batch_id } = finished else {
        return;
    };
    let changed = batch_id.is_some()
        || still_active(db, &claim.watch)
            .inspect_err(|e| eprintln!("chasmd: cannot read watch {}: {e}", claim.watch))
            .map_or(true, |active| !active);
    if changed {
        shared.engine().control_changed(session);
    }
}

/// Publishes the watches of `sessions` that ended or paused instead of
/// being claimed ([`store::Claimed::changed`]).
pub(crate) fn publish_changed(shared: &Shared, sessions: &[String]) {
    for session in sessions {
        shared.engine().control_changed(session);
    }
}

/// Whether watch `watch` is active.
fn still_active(db: &Connection, watch: &str) -> rusqlite::Result<bool> {
    Ok(db
        .query_row("SELECT state FROM watches WHERE id = ?1", [watch], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .is_some_and(|state| state == "active"))
}

#[cfg(test)]
mod tests {
    use chasm_model::SessionId;
    use chasm_protocol::{FindingId, FindingItem, WatchKey};
    use rusqlite::params;

    use super::*;
    use crate::command::{LIVE_FINDING_ITEMS, LIVE_FINDINGS, control};
    use crate::watches::store::Card;

    /// A session stored in a fresh database.
    fn session(db: &Connection) -> SessionId {
        let id = SessionId(ulid::Ulid::generate());
        crate::command::insert_session(
            db,
            id,
            "default",
            "/",
            chasm_model::Harness::Claude,
            false,
            0,
        )
        .unwrap();
        id
    }

    /// A watch of `session`.
    fn watch(db: &Connection, session: SessionId) -> String {
        let id = ulid::Ulid::generate().to_string();
        db.execute(
            "INSERT INTO watches (id, session, spec, state, created_ms) \
             VALUES (?1, ?2, '{}', 'active', 0)",
            [&id, &session.to_string()],
        )
        .unwrap();
        id
    }

    /// A finding batch of `watch` at `at_ms` of four items and one more,
    /// whose first item is `summary`.
    fn finding(db: &Connection, watch: &str, at_ms: i64, summary: &str) -> FindingId {
        let item = |id: &str, summary: &str| FindingItem {
            key: WatchKey {
                source: "issues".into(),
                id: id.into(),
            },
            summary: summary.into(),
            reason: "a panic at startup".into(),
            link: None,
        };
        let card = Card {
            title: "Crash reports".into(),
            items: vec![
                item("a", summary),
                item("b", "b"),
                item("c", "c"),
                item("d", "d"),
                item("e", "e"),
            ],
            changed: false,
            ended: false,
            paused: None,
        };
        db.execute(
            "INSERT INTO watch_findings (watch, run_id, at_ms, body) VALUES (?1, \
             (SELECT COALESCE(MAX(run_id), 0) + 1 FROM watch_findings), ?2, ?3)",
            params![watch, at_ms, serde_json::to_string(&card).unwrap()],
        )
        .unwrap();
        FindingId(db.last_insert_rowid())
    }

    fn db() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        (dir, db)
    }

    fn page(
        db: &Connection,
        session: chasm_model::SessionId,
        before: Option<FindingId>,
        limit: u32,
    ) -> (Vec<FindingId>, bool) {
        let what = FetchReq::WatchFindings {
            session,
            watch: None,
            before,
            limit,
        };
        match answer(db, what).unwrap().unwrap() {
            FetchBody::WatchFindings { findings, more } => {
                (findings.iter().map(|f| f.id).collect(), more)
            }
            other => panic!("{other:?}"),
        }
    }

    /// Pages of a session's findings go newest first, each older than the
    /// last one's ID, saying whether more remain, and never show another
    /// session's.
    #[test]
    fn findings_page_back_from_the_newest() {
        let (_dir, db) = db();
        let (s, other) = (session(&db), session(&db));
        let w = watch(&db, s);
        let theirs = watch(&db, other);
        let ids: Vec<FindingId> = (0..5)
            .map(|n| {
                finding(&db, &theirs, n, "theirs");
                finding(&db, &w, n, "mine")
            })
            .collect();
        let (first, more) = page(&db, s, None, 2);
        assert_eq!(first, [ids[4], ids[3]]);
        assert!(more);
        let (second, more) = page(&db, s, Some(ids[3]), 2);
        assert_eq!(second, [ids[2], ids[1]]);
        assert!(more);
        let (last, more) = page(&db, s, Some(ids[1]), 2);
        assert_eq!(last, [ids[0]]);
        assert!(!more);
    }

    /// A page of none says whether there are any; an unknown session's
    /// findings aren't found.
    #[test]
    fn an_empty_page_and_an_unknown_session() {
        let (_dir, db) = db();
        let s = session(&db);
        assert_eq!(page(&db, s, None, 0), (vec![], false));
        finding(&db, &watch(&db, s), 0, "mine");
        assert_eq!(page(&db, s, None, 0), (vec![], true));
        let what = FetchReq::WatchFindings {
            session: chasm_model::SessionId(ulid::Ulid::generate()),
            watch: None,
            before: None,
            limit: 10,
        };
        assert_eq!(answer(&db, what).unwrap(), Err(FetchError::NotFound {}));
    }

    /// The live snapshot carries the latest findings oldest first, each
    /// cut to its first few items, and whether older ones remain.
    #[test]
    fn the_live_snapshot_carries_the_latest_findings() {
        let (_dir, db) = db();
        let s = session(&db);
        let w = watch(&db, s);
        let ids: Vec<FindingId> = (0..LIVE_FINDINGS as i64 + 2)
            .map(|n| finding(&db, &w, n, "mine"))
            .collect();
        let c = control(&db, &s.to_string()).unwrap();
        assert!(c.findings_older);
        let shown: Vec<FindingId> = c.findings.iter().map(|f| f.id).collect();
        assert_eq!(shown, ids[2..]);
        let card = c.findings.last().unwrap();
        assert_eq!(card.items.len(), LIVE_FINDING_ITEMS);
        // Four items and one more: the rest are counted.
        assert_eq!(card.more as usize, 5 - LIVE_FINDING_ITEMS);

        let fresh = session(&db);
        let w = watch(&db, fresh);
        finding(&db, &w, 0, "one");
        let c = control(&db, &fresh.to_string()).unwrap();
        assert!(!c.findings_older);
        assert_eq!(c.findings.len(), 1);
    }
}
