//! `chasm ctl resume`: continues an ended session's provider session in a
//! new run, such as `claude --resume <provider session>`, under the same
//! chasm session.
//!
//! First the session's harness checks the provider session can continue
//! ([`HarnessDriver::resume_check`](crate::harness::HarnessDriver::resume_check)).
//! Claude continues from its own transcript, so its transcript is checked
//! against the copy the last run left ([`crate::claude_jsonl`]): the same
//! bytes continue (`match`); a transcript Claude's cleanup removed is put
//! back (`restored`); one changed since, such as by resuming it outside
//! chasm, would continue a conversation the session's timeline doesn't
//! hold, so it blocks the resume (`diverged`), as does having no copy to
//! check against (`unavailable`). Every attempt is a `resume_attempts` row.

use std::path::PathBuf;
use std::sync::Arc;

use chasm_model::RunSeq;
use rusqlite::{OptionalExtension, params};

use crate::ctl::RunState;
use crate::harness::ForkAt;
use crate::rewind::Continue;
use crate::source::parse_run;
use crate::{Shared, launch, now_ms, seal};

pub use chasm_protocol::ctl::Check;

#[derive(Debug)]
pub enum Resumed {
    Started {
        run_id: String,
        state: RunState,
        check: Check,
    },
    Blocked {
        check: Check,
        detail: String,
    },
    /// A removal holds its directory: nothing was started or taken, so it
    /// may resume once the removal ends.
    Fenced,
}

/// A session's resume in progress. One per session, so two can't both
/// take the same next run; resumes of other sessions go on meanwhile.
pub(crate) struct Permit {
    shared: Arc<Shared>,
    session: String,
}

impl Permit {
    /// The session's permit, unless a resume of it holds it.
    pub(crate) fn try_begin(shared: &Arc<Shared>, session: &str) -> Option<Self> {
        let mut resuming = shared.resuming.lock().unwrap_or_else(|e| e.into_inner());
        resuming.insert(session.to_owned()).then(|| Self {
            shared: shared.clone(),
            session: session.to_owned(),
        })
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut resuming = self
            .shared
            .resuming
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        resuming.remove(&self.session);
    }
}

/// What a resume is for.
#[derive(Clone, Copy)]
enum Trigger<'a> {
    /// `chasm ctl resume`, which waits for the new run to start.
    Manual,
    /// A prompt sent once run `from` had ended.
    Prompt { from: &'a str },
    /// Run `from`, which chasm stopped to restart it ([`crate::stop::restart_of`]).
    Restart { from: &'a str },
}

pub(crate) fn resume(shared: &Arc<Shared>, session: &str) -> Result<Resumed, String> {
    let permit = Permit::try_begin(shared, session)
        .ok_or_else(|| format!("session {session} is being resumed already"))?;
    let resumed = resume_from(shared, session, Trigger::Manual, &permit);
    drop(permit);
    // A prompt that asked for a resume meanwhile waited for this one.
    shared.poke(session);
    resumed
}

/// [`resume`] for a prompt sent to an ended session: only from run
/// `from`, and without waiting for the new run to attach, whose attach
/// lets the scheduler send the prompt.
pub(crate) fn resume_for_prompt(
    shared: &Arc<Shared>,
    session: &str,
    from: &str,
    permit: &Permit,
) -> Result<Resumed, String> {
    resume_from(shared, session, Trigger::Prompt { from }, permit)
}

/// [`resume_for_prompt`] for run `from`, which chasm stopped to restart it:
/// the new run takes the restart, with prompts or without.
pub(crate) fn resume_for_restart(
    shared: &Arc<Shared>,
    session: &str,
    from: &str,
    permit: &Permit,
) -> Result<Resumed, String> {
    resume_from(shared, session, Trigger::Restart { from }, permit)
}

fn resume_from(
    shared: &Arc<Shared>,
    session: &str,
    trigger: Trigger<'_>,
    permit: &Permit,
) -> Result<Resumed, String> {
    let expected = match trigger {
        Trigger::Manual => None,
        Trigger::Prompt { from } | Trigger::Restart { from } => Some(from),
    };
    debug_assert_eq!(permit.session, session);
    let (cwd, from_run): (String, Option<String>) = shared
        .db()
        .query_row(
            "SELECT cwd, current_run FROM sessions WHERE session_id = ?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no session {session}"))?;
    let from_run = from_run.ok_or_else(|| format!("session {session} has no run yet"))?;
    if let Some(expected) = expected
        && expected != from_run
    {
        return Err(format!("session {session} moved on to run {from_run}"));
    }
    let from = parse_run(&from_run).ok_or_else(|| format!("run {from_run} is not a run"))?;
    let (driver, profile) =
        crate::harness::session_launcher(&shared.db(), &shared.settings.config(), session)?;
    // Checked again where the run is recorded; here before the transcript
    // is touched.
    if crate::disposition::is_archived(&shared.db(), session).map_err(|e| e.to_string())? {
        return Err(format!("session {session} is archived"));
    }
    let blockers = shared.state().session_blockers(session);
    if !blockers.is_empty() {
        return Err(format!("not taking work: {}", blockers.join("; ")));
    }
    if seal::ended(&shared.db(), session, &from_run)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Err(format!("run {from_run} of session {session} has not ended"));
    }
    // An automation's run whose worktree went gets it back first.
    match crate::automation::tree::ensure(shared, session) {
        Ok(crate::automation::tree::Back::There) => {}
        Ok(crate::automation::tree::Back::Going) => return Ok(Resumed::Fenced),
        Err(detail) => {
            let check = Check::Unavailable;
            shared
                .db()
                .execute(
                    "INSERT INTO resume_attempts (session_id, from_run, check_result, detail, \
                     created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![session, from_run, check.as_str(), detail, now_ms()],
                )
                .map_err(|e| format!("cannot record the resume: {e}"))?;
            if !matches!(trigger, Trigger::Prompt { .. }) {
                shared.engine().control_changed(session);
            }
            return Ok(Resumed::Blocked { check, detail });
        }
    }
    // Projects every ended run, which records their transcripts.
    let live = shared.engine().live(session)?;
    // A rewind's continuation holds until a run names a session of its
    // own, as a fork's does.
    let mut rewound = crate::rewind::pending(&shared.db(), session)?;
    // One the agent can't be forked for any more, as after a compaction
    // since, starts it afresh with the conversation kept.
    let mut refresh = None;
    if let Some(Continue::Fork { provider, at }) = &rewound
        && let Err(reason) =
            driver.fork_check(shared, &profile, session, provider, ForkAt::Reply(at))
    {
        eprintln!("chasmd: session {session}: its rewind starts the agent afresh: {reason}");
        refresh = crate::rewind::afresh(shared, session)?;
        rewound = Some(Continue::Afresh);
    }
    // A fork whose runs ended before the agent named a session of its own
    // forks the source again.
    let mut fork = match (&rewound, &live.provider_session) {
        (None, None) => crate::fork::pending(&shared.db(), session)?,
        _ => None,
    };
    // A side chat whose agent never started a turn, as when the parent's
    // session couldn't be forked where it started, starts afresh instead
    // of failing again: its first prompt carries the framing and digest.
    let afresh = match &rewound {
        None if live.last_turn.is_none() => {
            side_chat_afresh(shared, driver, &profile, session, &live)?
        }
        _ => None,
    };
    if afresh.is_some() {
        fork = None;
    }
    // A run that ended before Claude named its session still continues
    // the one the session was started to resume.
    let provider = match (&rewound, live.provider_session) {
        _ if afresh.is_some() => None,
        (Some(Continue::Fork { provider, .. }), _) => Some(provider.clone()),
        (Some(Continue::Afresh), _) => None,
        (None, Some(sid)) => Some(sid),
        (None, None) => shared
            .db()
            .query_row(
                "SELECT resume_from FROM sessions WHERE session_id = ?1",
                [session.to_string()],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .flatten(),
    };

    // A fork is in its source's profile, or, of an agent's session chasm
    // never ran, the one it started in: its files hold what it forks.
    let (check, detail, live_len) = match &provider {
        None if let Some(reason) = &afresh => (
            Check::Match,
            format!("the side chat starts afresh with the context it carries: {reason}"),
            None,
        ),
        Some(_) if matches!(rewound, Some(Continue::Fork { .. })) => (
            Check::Match,
            "the agent goes on from before the prompt rewound to".to_owned(),
            None,
        ),
        None if rewound == Some(Continue::Afresh) => (
            Check::Match,
            "the session was rewound to where the agent starts afresh; the new run opens a session"
                .to_owned(),
            None,
        ),
        Some(sid) if let Some(fork) = &fork => {
            match driver.fork_check(
                shared,
                &profile,
                &fork.source,
                sid,
                ForkAt::stored(&fork.resume_at),
            ) {
                Ok(()) => (
                    Check::Match,
                    "the fork starts again from where it forked".to_owned(),
                    None,
                ),
                Err(reason) => (Check::Unavailable, reason, None),
            }
        }
        None if driver.opens_sessions() => (
            Check::Match,
            "the agent never opened a session; the new run opens one".to_owned(),
            None,
        ),
        None => (
            Check::Unavailable,
            "no provider session is known".to_owned(),
            None,
        ),
        Some(sid) => driver.resume_check(shared, session, sid)?,
    };
    let attempt = |db: &rusqlite::Connection, new_run: Option<&str>, detail: &str| {
        db.execute(
            "INSERT INTO resume_attempts (session_id, from_run, new_run, provider_session_id, \
             check_result, detail, live_len, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                session,
                from_run,
                new_run,
                provider,
                check.as_str(),
                detail,
                live_len.map(|l: u64| l as i64),
                now_ms()
            ],
        )
        .map(drop)
        .map_err(|e| format!("cannot record the resume: {e}"))
    };
    if !matches!(check, Check::Match | Check::Restored) {
        // Shown by the prompt that waits: what is gone may come back.
        let detail = match check {
            Check::Unavailable => {
                format!("{detail}. If that can't be put right, start a new session")
            }
            _ => detail,
        };
        attempt(&shared.db(), None, &detail)?;
        // The session's `Live` says why; for a prompt, once its mark is
        // cleared, so that a retry the user sees it for isn't cleared too.
        if !matches!(trigger, Trigger::Prompt { .. }) {
            shared.engine().control_changed(session);
        }
        return Ok(Resumed::Blocked { check, detail });
    }

    let last = shared
        .engine()
        .source()
        .runs(session)
        .map_err(|e| format!("cannot list runs: {e}"))?
        .last()
        .copied()
        .unwrap_or(from);
    let run = RunSeq(last.0.max(from.0) + 1);
    let run_id = run.to_string();
    let record = |tx: &rusqlite::Transaction| {
        let moved = tx
            .execute(
                "UPDATE sessions SET current_run = ?1 WHERE session_id = ?2 AND current_run = ?3",
                params![run_id, session, from_run],
            )
            .map_err(|e| e.to_string())?;
        if moved == 0 {
            return Err(format!("session {session} moved on from run {from_run}"));
        }
        // Processes of the run may still be working in its worktree.
        if crate::stop::unfinished(tx, session, &from_run).map_err(|e| e.to_string())? {
            return Err(format!(
                "run {from_run} of session {session} is still being stopped"
            ));
        }
        match trigger {
            // For a prompt, one edited or removed since leaves none to
            // resume for.
            Trigger::Prompt { .. } => {
                let wanted: bool = tx
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM prompts WHERE session_id = ?1 \
                         AND status = 'queued' AND resume_from = ?2)",
                        params![session, from_run],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                if !wanted {
                    return Err(format!("session {session} has no prompt to resume for"));
                }
            }
            // A stop the user asked for since takes the restart back.
            Trigger::Restart { .. } => {
                if !crate::stop::take_restart(tx, session, &from_run).map_err(|e| e.to_string())? {
                    return Err(format!(
                        "run {from_run} of session {session} has no restart"
                    ));
                }
            }
            Trigger::Manual => {
                // A restart's stop may still be clearing the run away.
                if crate::stop::restart_of(tx, session, &from_run).map_err(|e| e.to_string())?
                    == Some(false)
                {
                    return Err(format!(
                        "run {from_run} of session {session} is still being stopped"
                    ));
                }
                crate::stop::take_restart(tx, session, &from_run).map_err(|e| e.to_string())?;
            }
        }
        // No later run forks the parent again.
        if afresh.is_some() {
            tx.execute(
                "UPDATE sessions SET resume_from = NULL WHERE session_id = ?1",
                [session],
            )
            .map_err(|e| e.to_string())?;
        }
        if let Some(refresh) = &refresh {
            refresh.record(tx).map_err(|e| e.to_string())??;
        }
        // Prompts waiting for a resume from `from_run` get this one.
        tx.execute(
            "UPDATE prompts SET resume_from = NULL WHERE session_id = ?1 AND resume_from = ?2",
            params![session, from_run],
        )
        .map_err(|e| e.to_string())?;
        attempt(tx, Some(&run_id), &detail)
    };
    let cwd = PathBuf::from(cwd);
    let owner = launch::worktree_of(shared, &cwd, &profile.id);
    let owner = owner.as_ref();
    let ask_approvals = launch::asks_approvals(&shared.db(), session)?;
    let agent = launch::Agent {
        driver,
        profile: &profile,
        resume: provider.as_deref(),
        fork_at: match &rewound {
            Some(Continue::Fork { at, .. }) => Some(ForkAt::Reply(at)),
            _ => fork.as_ref().map(|f| ForkAt::stored(&f.resume_at)),
        },
        ask_approvals,
    };
    let fence = cwd.clone();
    let state = match expected {
        None => launch::start_run(shared, session, run, cwd, owner, agent, record)?,
        Some(_) => match launch::launch_run(shared, session, run, cwd, owner, agent, record) {
            Ok(_) => RunState::Starting,
            Err(launch::NotStarted::Fenced(_)) => return Ok(Resumed::Fenced),
            // The run is recorded as failed, so the prompt that asked for
            // it isn't retried and the session shows why.
            Err(launch::NotStarted::Unlaunchable(e)) => {
                match launch::fail_run(shared, session, &run_id, &fence, record, &e) {
                    Ok(()) => {}
                    // A removal that took its directory still holds it.
                    Err(launch::NotStarted::Fenced(_)) => return Ok(Resumed::Fenced),
                    Err(other) => return Err(other.into()),
                }
                if refresh.is_some() {
                    shared.engine().rewound(session);
                }
                shared.engine().control_changed(session);
                return Err(e);
            }
            Err(launch::NotStarted::Failed(e)) => return Err(e),
        },
    };
    // The rewind's notice says what the agent gets.
    if refresh.is_some() {
        shared.engine().rewound(session);
    }
    shared.engine().control_changed(session);
    Ok(Resumed::Started {
        run_id,
        state,
        check,
    })
}

#[cfg(all(test, unix))]
mod tests {

    use super::*;

    #[test]
    fn one_resume_per_session_and_none_across_sessions() {
        let (_home, _end, daemon) = crate::test_daemon::start("resume");
        let shared = daemon.shared();
        let a = Permit::try_begin(shared, "a").expect("a is free");
        assert!(Permit::try_begin(shared, "a").is_none(), "a is held");
        let b = Permit::try_begin(shared, "b").expect("another session isn't held up");
        drop(a);
        assert!(Permit::try_begin(shared, "a").is_some(), "released");
        drop(b);
    }
}

/// Why side chat `session`, whose agent never started a turn, starts
/// afresh rather than forking its parent's agent session as it was
/// started to: its run named a session of its own, which holds nothing,
/// or the fork can't be made now. `None` for any other session, and for
/// a side chat that can still fork as it would have.
fn side_chat_afresh(
    shared: &Shared,
    driver: &dyn crate::harness::HarnessDriver,
    profile: &crate::profile::Profile,
    session: &str,
    live: &chasm_model::LiveState,
) -> Result<Option<String>, String> {
    let db = shared.db();
    if crate::side_chat::origin(&db, session)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Ok(None);
    }
    let Some(fork) = crate::fork::pending(&db, session)? else {
        return Ok(None);
    };
    let source: Option<String> = db
        .query_row(
            "SELECT resume_from FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    drop(db);
    if live.provider_session.is_some() {
        return Ok(Some(
            "its first run failed to fork the main session".to_owned(),
        ));
    }
    let Some(source) = source else {
        return Ok(None);
    };
    Ok(driver
        .fork_check(
            shared,
            profile,
            &fork.source,
            &source,
            ForkAt::stored(&fork.resume_at),
        )
        .err())
}
