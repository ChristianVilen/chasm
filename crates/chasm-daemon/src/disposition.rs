//! Session dispositions: what the user set a session aside as, durable in
//! the `dispositions` table.
//!
//! A snooze hides the session's attention until its deadline, a `Wake`, the
//! user's own prompt, or an urgent cause that wasn't open when it began: the
//! causes open then are its baseline. One until woken has no deadline, and
//! neither a prompt nor a cause ends it. Actions change a disposition in
//! their own transaction ([`crate::command`]); the global actor ends a
//! snooze by itself, on its deadline or an urgent cause, only at the
//! generation it read, so it never undoes a change it hasn't seen. An undo
//! ends only the snooze its `Snooze` action began, while that snooze is
//! still the session's and its deadline hasn't passed.
//!
//! An archived session is out of the Focus list and its attention until it is
//! restored; nothing but a restore, or an undo of the `Archive` action that
//! archived it, ends it. A snooze doesn't replace it.
//!
//! Archiving ends the session's heartbeats, CI watch and watches. Each keeps
//! what it takes to go on, and either way of restoring the session brings
//! back those the archive ended ([`restore`]).

use std::collections::HashMap;
use std::path::Path;

use chasm_model::ActionId;
use chasm_protocol::{Disposition, SnoozeUntil, Stopped};
use rusqlite::{Connection, OptionalExtension, params};

/// A session's snooze as stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Snooze {
    pub since_ms: i64,
    pub until: SnoozeUntil,
    /// The IDs of the urgent causes open when it began.
    pub baseline: Vec<String>,
}

impl Snooze {
    /// When it ends by itself, if it has a deadline.
    pub fn deadline_ms(&self) -> Option<i64> {
        match self.until {
            SnoozeUntil::Deadline { at_ms } => Some(at_ms),
            SnoozeUntil::UntilNeeded {} | SnoozeUntil::UntilWoken {} => None,
        }
    }

    /// Whether urgent cause `cause_id` ends it.
    pub fn woken_by(&self, cause_id: &str) -> bool {
        match self.until {
            SnoozeUntil::Deadline { .. } | SnoozeUntil::UntilNeeded {} => {
                !self.baseline.iter().any(|b| b == cause_id)
            }
            SnoozeUntil::UntilWoken {} => false,
        }
    }

    /// The Index row's view of it.
    pub fn disposition(&self) -> Disposition {
        Disposition::Snoozed {
            until: self.until,
            since_ms: self.since_ms,
        }
    }
}

/// A session's disposition as stored: its generation, its snooze if it is
/// snoozed, and since when it is archived if it is. A session without a row
/// is awake at generation 0.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stored {
    pub generation: i64,
    pub snooze: Option<Snooze>,
    pub archived_ms: Option<i64>,
}

impl Stored {
    /// The Index row's view of it.
    pub fn disposition(&self) -> Option<Disposition> {
        match (&self.snooze, self.archived_ms) {
            (Some(snooze), _) => Some(snooze.disposition()),
            (None, Some(since_ms)) => Some(Disposition::Archived { since_ms }),
            (None, None) => None,
        }
    }

    /// Whether its attention is hidden: snoozed or archived.
    pub fn set_aside(&self) -> bool {
        self.snooze.is_some() || self.archived_ms.is_some()
    }
}

pub fn read(db: &Connection, session: &str) -> rusqlite::Result<Stored> {
    db.query_row(
        "SELECT generation, kind, since_ms, until_ms, baseline, until_woken \
         FROM dispositions WHERE session_id = ?1",
        [session],
        |r| stored_at(r, 0),
    )
    .optional()
    .map(Option::unwrap_or_default)
}

/// Every session's stored disposition but the default, by session ID.
pub fn all(db: &Connection) -> rusqlite::Result<HashMap<String, Stored>> {
    db.prepare(
        "SELECT session_id, generation, kind, since_ms, until_ms, baseline, until_woken \
         FROM dispositions",
    )?
    .query_map([], |r| Ok((r.get(0)?, stored_at(r, 1)?)))?
    .collect()
}

/// A [`Stored`] from `generation`, `kind`, `since_ms`, `until_ms`,
/// `baseline` and `until_woken` of `row`, from column `at` on.
fn stored_at(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Stored> {
    let generation: i64 = row.get(at)?;
    let kind: String = row.get(at + 1)?;
    let since_ms: Option<i64> = row.get(at + 2)?;
    let until_ms: Option<i64> = row.get(at + 3)?;
    let baseline: Option<String> = row.get(at + 4)?;
    let until_woken: bool = row.get(at + 5)?;
    let archived_ms = (kind == "archived").then(|| since_ms.unwrap_or(0));
    let snooze = (kind == "snoozed").then(|| Snooze {
        since_ms: since_ms.unwrap_or(0),
        until: match until_ms {
            _ if until_woken => SnoozeUntil::UntilWoken {},
            Some(at_ms) => SnoozeUntil::Deadline { at_ms },
            None => SnoozeUntil::UntilNeeded {},
        },
        // Unreadable, it holds no cause: the next urgent one wakes it.
        baseline: baseline
            .and_then(|b| serde_json::from_str(&b).ok())
            .unwrap_or_default(),
    });
    Ok(Stored {
        generation,
        snooze,
        archived_ms,
    })
}

/// Whether `session` is archived.
pub fn is_archived(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT 1 FROM dispositions WHERE session_id = ?1 AND kind = 'archived'",
        [session],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
}

/// Snoozes `session` from `now` until `until`, replacing any snooze it has,
/// with the urgent causes open now as the baseline. The caller checks that
/// it isn't archived.
pub fn snooze(
    tx: &Connection,
    session: &str,
    until: SnoozeUntil,
    baseline: &[String],
    action_id: ActionId,
    now: i64,
) -> rusqlite::Result<()> {
    let (until_ms, until_woken) = match until {
        SnoozeUntil::Deadline { at_ms } => (Some(at_ms), false),
        SnoozeUntil::UntilNeeded {} => (None, false),
        SnoozeUntil::UntilWoken {} => (None, true),
    };
    let baseline = serde_json::to_string(baseline).expect("cause IDs encode");
    tx.execute(
        "INSERT INTO dispositions \
           (session_id, generation, kind, since_ms, until_ms, baseline, action_id, \
            until_woken) \
         VALUES (?1, 1, 'snoozed', ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT (session_id) DO UPDATE SET generation = generation + 1, \
           kind = 'snoozed', since_ms = excluded.since_ms, until_ms = excluded.until_ms, \
           baseline = excluded.baseline, action_id = excluded.action_id, \
           until_woken = excluded.until_woken",
        params![
            session,
            now,
            until_ms,
            baseline,
            action_id.to_string(),
            until_woken
        ],
    )
    .map(drop)
}

/// Archives `session` at `now` by the `Archive` action `action_id`, replacing
/// any snooze. The caller checks that it isn't archived already. What it had
/// armed, which this stopped.
pub fn archive(
    tx: &Connection,
    session: &str,
    action_id: ActionId,
    now: i64,
) -> rusqlite::Result<Stopped> {
    let (wake_ups, heartbeats) = crate::schedule::hold_session(tx, session, now)?;
    let stopped = Stopped {
        wake_ups,
        heartbeats,
        ci_watches: crate::ci::hold_session(tx, session)?.into(),
        watches: crate::watches::store::hold_session(tx, session, now)?,
    };
    tx.execute(
        "INSERT INTO dispositions \
           (session_id, generation, kind, since_ms, until_ms, baseline, action_id) \
         VALUES (?1, 1, 'archived', ?2, NULL, NULL, ?3) \
         ON CONFLICT (session_id) DO UPDATE SET generation = generation + 1, \
           kind = 'archived', since_ms = excluded.since_ms, until_ms = NULL, \
           baseline = NULL, action_id = excluded.action_id, until_woken = 0",
        params![session, now, action_id.to_string()],
    )?;
    Ok(stopped)
}

/// Whether `session` is archived by the `Archive` action `archive`.
pub fn archived_by(tx: &Connection, session: &str, archive: ActionId) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT 1 FROM dispositions WHERE session_id = ?1 AND kind = 'archived' \
         AND action_id = ?2",
        [session, &archive.to_string()],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
}

/// Restores `session` as of `now` if it is archived, with what the archive
/// ended: how many of its wake-ups fell due meanwhile, which now start its
/// agent, or `None` if it wasn't archived. If its folder is gone, what was
/// armed ends for that instead.
pub fn restore(tx: &Connection, session: &str, now: i64) -> rusqlite::Result<Option<u32>> {
    let restored = tx.execute(
        "UPDATE dispositions SET generation = generation + 1, kind = 'awake', \
         since_ms = NULL, until_ms = NULL, baseline = NULL, action_id = NULL \
         WHERE session_id = ?1 AND kind = 'archived'",
        [session],
    )? > 0;
    if !restored {
        return Ok(None);
    }
    let cwd: Option<String> = tx
        .query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    let gone = cwd.is_some_and(|cwd| !Path::new(&cwd).is_dir());
    crate::ci::restore_session(tx, session, gone)?;
    crate::watches::store::restore_session(tx, session, gone, now)?;
    crate::schedule::restore_session(tx, session, gone, now).map(Some)
}

const AWAKE: &str = "UPDATE dispositions SET generation = generation + 1, kind = 'awake', \
     since_ms = NULL, until_ms = NULL, baseline = NULL, action_id = NULL, \
     until_woken = 0 WHERE session_id = ?1 AND kind = 'snoozed'";

/// Wakes `session`; whether it was snoozed.
pub fn wake(tx: &Connection, session: &str) -> rusqlite::Result<bool> {
    Ok(tx.execute(AWAKE, [session])? > 0)
}

/// Wakes `session` for a prompt the user sent it, unless its snooze is
/// until woken.
pub fn wake_for_prompt(tx: &Connection, session: &str) -> rusqlite::Result<()> {
    tx.execute(&format!("{AWAKE} AND until_woken = 0"), [session])
        .map(drop)
}

/// Wakes `session` if its disposition is still snoozed at `generation`;
/// its generation after, or `None` if another change came first.
pub fn wake_at(db: &Connection, session: &str, generation: i64) -> rusqlite::Result<Option<i64>> {
    let changed = db.execute(
        &format!("{AWAKE} AND generation = ?2"),
        params![session, generation],
    )?;
    Ok((changed > 0).then_some(generation + 1))
}

/// Wakes `session` if its snooze is still the one action `snooze` began
/// and its deadline is after `now`; whether it did.
pub fn undo(tx: &Connection, session: &str, snooze: ActionId, now: i64) -> rusqlite::Result<bool> {
    let changed = tx.execute(
        &format!("{AWAKE} AND action_id = ?2 AND (until_ms IS NULL OR until_ms > ?3)"),
        params![session, snooze.to_string(), now],
    )?;
    Ok(changed > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("chasm.sqlite")).unwrap();
        (dir, db)
    }

    fn id(n: u128) -> ActionId {
        ActionId(ulid::Ulid(n))
    }

    #[test]
    fn generations_grow_and_an_undo_ends_only_its_own_snooze() {
        let (_dir, db) = db();
        assert_eq!(read(&db, "s").unwrap(), Stored::default());
        let until = SnoozeUntil::Deadline { at_ms: 100 };
        snooze(&db, "s", until, &["req:a".into()], id(1), 10).unwrap();
        let first = read(&db, "s").unwrap();
        assert_eq!(first.generation, 1);
        assert_eq!(
            first.snooze,
            Some(Snooze {
                since_ms: 10,
                until: SnoozeUntil::Deadline { at_ms: 100 },
                baseline: vec!["req:a".into()],
            })
        );
        // A later snooze replaces it: the first's undo is stale.
        snooze(&db, "s", SnoozeUntil::UntilNeeded {}, &[], id(2), 20).unwrap();
        assert!(!undo(&db, "s", id(1), 30).unwrap());
        assert_eq!(read(&db, "s").unwrap().generation, 2);
        // A change chasmd didn't see first wins over its own.
        assert_eq!(wake_at(&db, "s", 1).unwrap(), None);
        assert!(undo(&db, "s", id(2), 30).unwrap());
        let woke = read(&db, "s").unwrap();
        assert_eq!((woke.generation, woke.snooze), (3, None));
        // Awake, nothing more wakes it.
        assert!(!wake(&db, "s").unwrap());
        assert!(!undo(&db, "s", id(2), 30).unwrap());
        assert_eq!(wake_at(&db, "s", 3).unwrap(), None);
    }

    #[test]
    fn an_archive_ends_a_snooze_and_only_a_restore_ends_it() {
        let (_dir, db) = db();
        snooze(&db, "s", SnoozeUntil::UntilNeeded {}, &[], id(1), 10).unwrap();
        archive(&db, "s", id(2), 20).unwrap();
        let archived = read(&db, "s").unwrap();
        assert_eq!(
            (archived.generation, &archived.snooze, archived.archived_ms),
            (2, &None, Some(20))
        );
        assert_eq!(
            archived.disposition(),
            Some(Disposition::Archived { since_ms: 20 })
        );
        assert!(is_archived(&db, "s").unwrap());
        assert!(archived_by(&db, "s", id(2)).unwrap());
        assert!(!archived_by(&db, "s", id(1)).unwrap());
        // Nothing that ends a snooze ends it.
        assert!(!wake(&db, "s").unwrap());
        assert!(!undo(&db, "s", id(1), 30).unwrap());
        assert_eq!(wake_at(&db, "s", 2).unwrap(), None);
        assert_eq!(restore(&db, "s", 30).unwrap(), Some(0));
        let restored = read(&db, "s").unwrap();
        assert_eq!(
            restored,
            Stored {
                generation: 3,
                ..Stored::default()
            }
        );
        assert_eq!(restore(&db, "s", 30).unwrap(), None);
        assert!(!archived_by(&db, "s", id(2)).unwrap());
    }

    #[test]
    fn a_snooze_until_woken_outlasts_prompts_and_ends_as_any_other() {
        let (_dir, db) = db();
        let held = |n: u128| {
            snooze(&db, "s", SnoozeUntil::UntilWoken {}, &[], id(n), 10).unwrap();
            wake_for_prompt(&db, "s").unwrap();
            let snooze = read(&db, "s").unwrap().snooze.expect("still snoozed");
            assert_eq!(snooze.until, SnoozeUntil::UntilWoken {});
            assert_eq!(all(&db).unwrap()["s"].snooze, Some(snooze));
        };
        held(1);
        assert!(wake(&db, "s").unwrap());
        held(2);
        assert!(undo(&db, "s", id(2), 30).unwrap());
        held(3);
        archive(&db, "s", id(4), 40).unwrap();
        assert!(restore(&db, "s", 40).unwrap().is_some());
        assert_eq!(read(&db, "s").unwrap().snooze, None);
        // Another snooze in its place ends as that one does.
        held(5);
        snooze(&db, "s", SnoozeUntil::UntilNeeded {}, &[], id(6), 50).unwrap();
        wake_for_prompt(&db, "s").unwrap();
        assert_eq!(read(&db, "s").unwrap().snooze, None);
    }

    #[test]
    fn an_undo_after_the_deadline_is_stale() {
        let (_dir, db) = db();
        let until = SnoozeUntil::Deadline { at_ms: 100 };
        snooze(&db, "s", until, &[], id(1), 10).unwrap();
        assert!(!undo(&db, "s", id(1), 100).unwrap());
        assert_eq!(wake_at(&db, "s", 1).unwrap(), Some(2));
        assert!(!undo(&db, "s", id(1), 50).unwrap());
    }
}
