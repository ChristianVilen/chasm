//! Sealing a run that has ended.
//!
//! The first step of sealing is durable here: [`record_end`] writes the
//! run's row in the `runs` manifest with how it ended, which recovery reads
//! to handle the run only once. The archive steps of the event model's seal
//! protocol (compress into `<run>.sealed/`, archive Claude's JSONL, fill in
//! the manifest's lengths and hashes, set `sealed_at`, then delete the live
//! directory) apply to rows whose `sealed_at` is NULL. Nothing in this
//! module deletes or rewrites a run's files, so a run is never deleted
//! unsealed.

use rusqlite::{Connection, OptionalExtension, params};

use crate::recovery::InterruptReason;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Exited {
        status: Option<i32>,
        signal: Option<i32>,
    },
    Interrupted(InterruptReason),
    SpawnFailed,
}

impl End {
    fn reason(self) -> &'static str {
        match self {
            Self::Exited { .. } => "exited",
            Self::Interrupted(InterruptReason::ShimCrash) => "shim_crash",
            Self::Interrupted(InterruptReason::HostRestart) => "host_restart",
            Self::SpawnFailed => "spawn_failed",
        }
    }
}

/// Records that a run ended, and the `out.bin` offset after which its
/// stdout was dropped if its spool broke, and why chasm was stopping it, if
/// it was, to restart it or for idling (see [`stopped_by_chasm`]). A run's first record stands;
/// recording it again changes nothing.
pub fn record_end(
    conn: &Connection,
    session_id: &str,
    run_id: &str,
    end: End,
    spool_broken_at: Option<u64>,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let (status, signal) = match end {
        End::Exited { status, signal } => (status, signal),
        _ => (None, None),
    };
    conn.execute(
        "INSERT OR IGNORE INTO runs (session_id, run_id, end_reason, exit_status, exit_signal, \
         spool_broken_at, ended_at, restarted, idle_stopped) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, \
         COALESCE((SELECT restart FROM stop_intents WHERE session_id = ?1 AND run_id = ?2), 0), \
         COALESCE((SELECT idle FROM stop_intents WHERE session_id = ?1 AND run_id = ?2), 0))",
        params![
            session_id,
            run_id,
            end.reason(),
            status,
            signal,
            spool_broken_at.map(|o| o as i64),
            now_ms
        ],
    )?;
    Ok(())
}

/// Why chasm stopped a run of its own accord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChasmStop {
    /// To restart it in a new run.
    Restart,
    /// It waited too long for a prompt.
    Idle,
}

/// Whether an ended run ended in a stop chasm made of its own accord, and
/// why, as its stop intent said when its end was recorded: the intent's
/// own flags are cleared once a restart is taken or the user asks for the
/// stop too.
pub fn stopped_by_chasm(
    conn: &Connection,
    session_id: &str,
    run_id: &str,
) -> rusqlite::Result<Option<ChasmStop>> {
    conn.query_row(
        "SELECT restarted, idle_stopped FROM runs WHERE session_id = ?1 AND run_id = ?2",
        [session_id, run_id],
        |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?)),
    )
    .optional()
    .map(|r| match r {
        Some((true, _)) => Some(ChasmStop::Restart),
        Some((false, true)) => Some(ChasmStop::Idle),
        _ => None,
    })
}

/// The recorded `spool_broken_at` of an ended run.
pub fn spool_broken_at(
    conn: &Connection,
    session_id: &str,
    run_id: &str,
) -> rusqlite::Result<Option<u64>> {
    conn.query_row(
        "SELECT spool_broken_at FROM runs WHERE session_id = ?1 AND run_id = ?2",
        [session_id, run_id],
        |r| r.get::<_, Option<i64>>(0),
    )
    .optional()
    .map(|o| o.flatten().map(|o| o as u64))
}

/// Records that a run failed to start, and why, in one statement; as with
/// [`record_end`], a run's first record stands.
pub fn record_failed(
    conn: &Connection,
    session_id: &str,
    run_id: &str,
    detail: &str,
    now_ms: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO runs (session_id, run_id, end_reason, end_detail, ended_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            session_id,
            run_id,
            End::SpawnFailed.reason(),
            detail,
            now_ms
        ],
    )?;
    Ok(())
}

/// The recorded detail of an ended run.
pub fn detail(
    conn: &Connection,
    session_id: &str,
    run_id: &str,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT end_detail FROM runs WHERE session_id = ?1 AND run_id = ?2",
        [session_id, run_id],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .map(Option::flatten)
}

/// When a run's end was recorded, if it was.
pub fn ended_ms(
    conn: &Connection,
    session_id: &str,
    run_id: &str,
) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT ended_at FROM runs WHERE session_id = ?1 AND run_id = ?2",
        [session_id, run_id],
        |r| r.get(0),
    )
    .optional()
}

/// How a run ended, if recorded.
pub fn ended(conn: &Connection, session_id: &str, run_id: &str) -> rusqlite::Result<Option<End>> {
    conn.query_row(
        "SELECT end_reason, exit_status, exit_signal FROM runs \
         WHERE session_id = ?1 AND run_id = ?2",
        [session_id, run_id],
        |r| {
            let reason: String = r.get(0)?;
            Ok(match reason.as_str() {
                "exited" => End::Exited {
                    status: r.get(1)?,
                    signal: r.get(2)?,
                },
                "shim_crash" => End::Interrupted(InterruptReason::ShimCrash),
                "host_restart" => End::Interrupted(InterruptReason::HostRestart),
                "spawn_failed" => End::SpawnFailed,
                _ => {
                    return Err(rusqlite::Error::InvalidColumnType(
                        0,
                        format!("end_reason {reason:?}"),
                        rusqlite::types::Type::Text,
                    ));
                }
            })
        },
    )
    .optional()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_record_stands() {
        let tmp = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
        assert_eq!(ended(&conn, "s", "r").unwrap(), None);
        let exited = End::Exited {
            status: Some(0),
            signal: None,
        };
        record_end(&conn, "s", "r", exited, Some(7), 1).unwrap();
        record_end(&conn, "s", "r", End::SpawnFailed, None, 2).unwrap();
        assert_eq!(ended(&conn, "s", "r").unwrap(), Some(exited));
        assert_eq!(spool_broken_at(&conn, "s", "r").unwrap(), Some(7));
        assert_eq!(ended(&conn, "t", "r").unwrap(), None);
        record_failed(&conn, "s", "r", "lost", 3).unwrap();
        assert_eq!(detail(&conn, "s", "r").unwrap(), None);
        record_failed(&conn, "t", "r", "first", 3).unwrap();
        record_failed(&conn, "t", "r", "second", 4).unwrap();
        assert_eq!(ended(&conn, "t", "r").unwrap(), Some(End::SpawnFailed));
        assert_eq!(detail(&conn, "t", "r").unwrap().as_deref(), Some("first"));
        for end in [
            End::SpawnFailed,
            End::Interrupted(InterruptReason::ShimCrash),
            End::Interrupted(InterruptReason::HostRestart),
        ] {
            let run = format!("{end:?}");
            record_end(&conn, "s", &run, end, None, 1).unwrap();
            assert_eq!(ended(&conn, "s", &run).unwrap(), Some(end));
            assert_eq!(spool_broken_at(&conn, "s", &run).unwrap(), None);
        }
    }
}
