//! Wakes the agent of the session that owns a watch when a check finds
//! something, with the findings.
//!
//! In the transaction that commits a finding batch ([`found`]), chasm
//! queues a prompt of its own ([`ChasmSource::Watch`]) to the session: it starts a turn of an idle
//! agent and waits behind the running turn of a busy one, never steering
//! into it. The prompt records the session's newest finding as its cutoff,
//! as the user's prompts do, so its dispatch carries the findings still
//! owed up to it in [`super::carry`]'s data block and marks them carried,
//! and a failed write owes them again. While it waits in the queue, a later
//! batch moves its cutoff instead of queuing another, so batches that
//! arrive meanwhile go in one prompt. One left with nothing owed, as when
//! the user's own message carried the findings first, is dropped
//! ([`drop_stale`]). An archived session, or one that can't run now, gets
//! none: its findings wait for the user's next message.

use chasm_model::{ActionId, ChasmSource, LiveState, PromptSource, SessionId};
use chasm_protocol::SendMode;
use rusqlite::{Connection, params};

use super::carry;
use crate::Shared;

/// The prompt's own text: none, so the agent gets the block of findings
/// alone.
pub(crate) const TEXT: &str = "";

/// The `prompts.source` of the prompts [`found`] queues.
pub(crate) fn source() -> &'static str {
    static SOURCE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        crate::prompts::source_text(&PromptSource::Chasm {
            reason: ChasmSource::Watch {},
        })
    });
    &SOURCE
}

/// Prompts the agent of `session` about the finding batch `tx` is
/// committing for its watch, in the same transaction, so a batch that
/// commits is never left without its prompt and one the prompt goes out
/// without. A failure here leaves the batch to the user's next message.
pub(crate) fn found(shared: &Shared, tx: &Connection, session: &str) {
    let Ok(id) = session.parse::<SessionId>() else {
        return;
    };
    let config = shared.settings.config();
    // Undone alone on failure, so the batch still commits.
    let queued = tx.execute_batch("SAVEPOINT wake").and_then(|()| {
        match queue_in(tx, &config, &shared.paths, id, crate::now_ms()) {
            Ok(_) => tx.execute_batch("RELEASE wake"),
            Err(e) => tx
                .execute_batch("ROLLBACK TO wake; RELEASE wake")
                .and(Err(e)),
        }
    });
    if let Err(e) = queued {
        eprintln!("chasmd: session {session}: cannot prompt about its watch findings: {e}");
    }
}

/// Queues the prompt about `session`'s findings in `tx`, or moves the
/// cutoff of the one queued already to its newest finding. Whether it
/// did: not for a session with no findings, or one that takes no prompt
/// now, archived, stopping or unable to start its agent. Its agent's state
/// isn't read, which would wait on its actor in the transaction, so a
/// running agent whose harness can't start now gets none either.
fn queue_in(
    tx: &Connection,
    config: &chasm_config::Config,
    paths: &chasm_core::channel::ChannelPaths,
    session: SessionId,
    now: i64,
) -> rusqlite::Result<bool> {
    let id = session.to_string();
    let Some(cutoff) = carry::cutoff(tx, &id)? else {
        return Ok(false);
    };
    let moved = tx.execute(
        "UPDATE prompts SET finding_cutoff = ?3 \
         WHERE session_id = ?1 AND source = ?2 AND status = 'queued'",
        params![id, source(), cutoff],
    )?;
    if moved > 0 {
        return Ok(true);
    }
    let action = ActionId(ulid::Ulid::generate());
    let queued = crate::command::queue_system_prompt(
        tx,
        config,
        paths,
        &LiveState::default(),
        now,
        crate::command::SystemPrompt {
            session,
            action_id: action,
            text: TEXT,
            source: &PromptSource::Chasm {
                reason: ChasmSource::Watch {},
            },
            mode: SendMode::Queue,
        },
    )?;
    if let Err(reason) = queued {
        // The user's next message carries the findings.
        eprintln!("chasmd: session {id}: not prompted about its findings: {reason:?}");
        return Ok(false);
    }
    tx.execute(
        "UPDATE prompts SET finding_cutoff = ?2 WHERE action_id = ?1",
        params![action.to_string(), cutoff],
    )?;
    Ok(true)
}

/// Drops the queued prompts [`found`] queued to `session` that carry
/// nothing: what they were for was carried meanwhile. Whether any was.
pub(crate) fn drop_stale(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    let queued: Vec<(i64, Option<i64>)> = db
        .prepare_cached(
            "SELECT seq, finding_cutoff FROM prompts \
             WHERE session_id = ?1 AND source = ?2 AND status = 'queued'",
        )?
        .query_map(params![session, source()], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut dropped = false;
    for (seq, cutoff) in queued {
        if carry::owed_ids(db, session, cutoff)?.is_empty() {
            dropped |= db.execute(
                "DELETE FROM prompts WHERE seq = ?1 AND status = 'queued'",
                [seq],
            )? > 0;
        }
    }
    Ok(dropped)
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{FindingItem, WatchKey};

    use super::*;
    use crate::watches::store::Card;

    struct Fixture {
        dir: tempfile::TempDir,
        db: Connection,
        session: SessionId,
        config: chasm_config::Config,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
            let session = SessionId(ulid::Ulid::generate());
            crate::command::insert_session(
                &db,
                session,
                "default",
                "/",
                chasm_model::Harness::Claude,
                false,
                0,
            )
            .unwrap();
            db.execute(
                "INSERT INTO watches (id, session, spec, state, created_ms) \
                 VALUES ('w1', ?1, '{}', 'active', 0)",
                [session.to_string()],
            )
            .unwrap();
            // A claude on the profile's PATH and its config directory, so
            // the session can be prompted whether or not this machine has
            // Claude Code.
            std::fs::create_dir(dir.path().join(".claude")).unwrap();
            let bin = dir.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            let claude = bin.join("claude");
            std::fs::write(&claude, "#!/bin/sh\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let yaml = format!(
                "profiles:\n  default:\n    env:\n      PATH: {}\n",
                bin.display()
            );
            let parsed = chasm_config::parse(&yaml, "test-wake", dir.path());
            assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
            let config = parsed.config.unwrap();
            Self {
                dir,
                db,
                session,
                config,
            }
        }

        fn id(&self) -> String {
            self.session.to_string()
        }

        /// Commits a finding batch; its ID.
        fn find(&self) -> i64 {
            let card = Card {
                title: "Crash reports".into(),
                items: vec![FindingItem {
                    key: WatchKey {
                        source: "issues".into(),
                        id: ulid::Ulid::generate().to_string(),
                    },
                    summary: "Crash on startup".into(),
                    reason: "a panic at launch".into(),
                    link: None,
                }],
                changed: false,
                ended: false,
            };
            self.db
                .execute(
                    "INSERT INTO watch_findings (watch, run_id, at_ms, body) VALUES ('w1', \
                     (SELECT coalesce(max(run_id), 0) + 1 FROM watch_findings), 0, ?1)",
                    [serde_json::to_string(&card).unwrap()],
                )
                .unwrap();
            self.db.last_insert_rowid()
        }

        /// What [`found`] does as a batch commits.
        fn found(&self) -> bool {
            let paths = chasm_core::channel::ChannelPaths::new(
                chasm_core::channel::Channel::parse("test-wake").unwrap(),
                self.dir.path(),
                0,
            );
            queue_in(&self.db, &self.config, &paths, self.session, 0).unwrap()
        }

        /// The prompts about findings: their status, mode and cutoff.
        fn wakes(&self) -> Vec<(String, String, Option<i64>)> {
            self.db
                .prepare(
                    "SELECT status, mode, finding_cutoff FROM prompts \
                     WHERE session_id = ?1 AND source = ?2 ORDER BY seq",
                )
                .unwrap()
                .query_map(params![self.id(), source()], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        }

        /// Dispatches the queued prompt about findings as the scheduler
        /// does, its write `status`: it carries what is owed.
        fn dispatch(&self, status: &str) -> Vec<i64> {
            let (seq, action, cutoff): (i64, String, Option<i64>) = self
                .db
                .query_row(
                    "SELECT seq, action_id, finding_cutoff FROM prompts \
                     WHERE session_id = ?1 AND source = ?2 AND status = 'queued'",
                    params![self.id(), source()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            let owed = carry::owed_ids(&self.db, &self.id(), cutoff).unwrap();
            let intent = format!("dispatch:{}:1:{action}", self.id());
            self.db
                .execute(
                    "INSERT INTO outbox (intent_id, session_id, run_id, req_id, kind, payload, \
                     status, created_at) VALUES (?1, ?2, '1', randomblob(16), 'user', x'00', ?3, 0)",
                    params![intent, self.id(), status],
                )
                .unwrap();
            self.db
                .execute(
                    "UPDATE prompts SET status = 'dispatched', run = '1', intent_id = ?2 \
                     WHERE seq = ?1",
                    params![seq, intent],
                )
                .unwrap();
            carry::carried(&self.db, &owed, action.parse().unwrap(), seq).unwrap();
            owed
        }

        fn owed(&self) -> Vec<i64> {
            let cutoff = carry::cutoff(&self.db, &self.id()).unwrap();
            carry::owed_ids(&self.db, &self.id(), cutoff).unwrap()
        }
    }

    #[test]
    fn its_source_is_stable() {
        assert_eq!(source(), r#"{"Chasm":{"reason":{"Watch":{}}}}"#);
    }

    #[test]
    fn a_finding_queues_one_prompt_behind_any_turn() {
        let f = Fixture::new();
        // Nothing found, nothing queued.
        assert!(!f.found());
        assert!(f.wakes().is_empty());
        let a = f.find();
        assert!(f.found());
        assert_eq!(f.wakes(), [("queued".into(), "queue".into(), Some(a))]);
        let text: String =
            f.db.query_row("SELECT text FROM prompts", [], |r| r.get(0))
                .unwrap();
        assert_eq!(text, TEXT);
    }

    #[test]
    fn batches_before_it_goes_join_the_queued_prompt() {
        let f = Fixture::new();
        let a = f.find();
        assert!(f.found());
        let b = f.find();
        assert!(f.found());
        assert_eq!(f.wakes(), [("queued".into(), "queue".into(), Some(b))]);
        assert_eq!(f.dispatch("written"), [b, a]);
        assert!(f.owed().is_empty());
        // One found after it went gets a prompt of its own.
        let c = f.find();
        assert!(f.found());
        assert_eq!(f.wakes()[1], ("queued".into(), "queue".into(), Some(c)));
        assert_eq!(f.dispatch("written"), [c]);
    }

    #[test]
    fn a_failed_write_owes_its_findings_to_the_user_s_next_message() {
        let f = Fixture::new();
        let a = f.find();
        assert!(f.found());
        assert_eq!(f.dispatch("pending"), [a]);
        assert!(f.owed().is_empty());
        f.db.execute("UPDATE outbox SET status = 'failed'", [])
            .unwrap();
        assert_eq!(f.owed(), [a]);
    }

    #[test]
    fn a_prompt_whose_findings_were_carried_meanwhile_is_dropped() {
        let f = Fixture::new();
        let a = f.find();
        assert!(f.found());
        assert!(!drop_stale(&f.db, &f.id()).unwrap());
        // The user's message, sent with the finding there, carried it.
        f.db.execute(
            "UPDATE watch_findings SET carried_by = ?1 WHERE id = ?2",
            params![ulid::Ulid::generate().to_string(), a],
        )
        .unwrap();
        assert!(drop_stale(&f.db, &f.id()).unwrap());
        assert!(f.wakes().is_empty());
    }

    #[test]
    fn an_archived_session_is_not_prompted() {
        let f = Fixture::new();
        f.find();
        crate::disposition::archive(&f.db, &f.id(), ActionId(ulid::Ulid::generate()), 0).unwrap();
        assert!(!f.found());
        assert!(f.wakes().is_empty());
    }
}
