//! A session's files before each prompt that starts a turn, for rewinding
//! to it ([`crate::rewind`]).
//!
//! The scheduler calls [`before_turn`] before it hands such a prompt to
//! the agent. The worktree the session works in is checkpointed
//! ([`chasm_worktree::checkpoint`]) under
//! `refs/chasm/checkpoints/<session>/<action>`, and `turn_checkpoints`
//! records it, or why there is none. A checkpoint never holds the prompt
//! up for long: one that takes longer than [`DEADLINE`] is given up as
//! `slow`, its git stopped and its ref never published (or deleted, if it
//! was published as it was given up), as a baseline taken while the agent
//! works wouldn't be one. A worktree with a checkpoint still running gets
//! none for a prompt that comes meanwhile.
//!
//! A session keeps its latest [`KEEP`] checkpoints: older refs are
//! deleted, [`SPARE`] at a time, as new ones are taken, their rows marked
//! `evicted`, and rows
//! past the latest [`KEEP`] forgotten from the oldest end. A prompt with
//! a row keeps the `prompts` row a rewind to it needs past retention
//! ([`crate::prune`]). Once a rewind can't be undone, the checkpoints of
//! the prompts it discarded and its undo ref are deleted by retention
//! ([`stale`]), but for the first prompt it discarded: its checkpoint is
//! where the turn before it ends ([`crate::changes`]). A worktree's are
//! deleted when it is removed ([`forget_worktree`]), with the refs queued
//! for deletion there.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use chasm_catalog::Tools;
use chasm_worktree::checkpoint::{self, Checkpoint, Unavailable};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Shared, now_ms};

/// How long a checkpoint may hold a prompt up.
pub(crate) const DEADLINE: Duration = Duration::from_secs(5);
/// Checkpoints kept per session.
pub(crate) const KEEP: usize = 50;
/// How many more a session may have before the oldest are deleted, so few
/// prompts wait for that.
const SPARE: usize = 10;

/// The ref prefix of `session`'s checkpoints.
pub(crate) fn prefix(session: &str) -> String {
    format!("{}{session}/", checkpoint::PREFIX)
}

/// The ref of `session`'s checkpoint before prompt `action`.
pub(crate) fn reference(session: &str, action: &str) -> String {
    format!("{}{action}", prefix(session))
}

/// What `turn_checkpoints` says of a prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Recorded {
    Ready {
        top: PathBuf,
    },
    /// Why there is none.
    Missing {
        status: String,
        detail: String,
    },
}

/// The row of prompt `action` of `session`, if one was taken.
pub(crate) fn recorded(
    db: &Connection,
    session: &str,
    action: &str,
) -> rusqlite::Result<Option<Recorded>> {
    db.query_row(
        "SELECT status, detail, top FROM turn_checkpoints \
         WHERE session_id = ?1 AND action_id = ?2",
        params![session, action],
        |r| row(r.get(0)?, r.get(1)?, r.get(2)?),
    )
    .optional()
}

/// The worktrees `session` has checkpoints in.
pub(crate) fn tops(db: &Connection, session: &str) -> rusqlite::Result<Vec<PathBuf>> {
    db.prepare_cached(
        "SELECT DISTINCT top FROM turn_checkpoints WHERE session_id = ?1 AND top IS NOT NULL",
    )?
    .query_map([session], |r| r.get::<_, String>(0).map(PathBuf::from))?
    .collect()
}

/// The prompts of `session` that started turns, with their rows, in the
/// order they went to the agent: each turn runs until the next starts.
/// Prompts a rewind discarded are among them while their rows last.
pub(crate) fn turn_starts(
    db: &Connection,
    session: &str,
) -> rusqlite::Result<Vec<(String, Recorded)>> {
    db.prepare_cached(
        "SELECT action_id, status, detail, top FROM turn_checkpoints \
         WHERE session_id = ?1 AND started ORDER BY created_at, action_id",
    )?
    .query_map([session], |r| {
        Ok((r.get(0)?, row(r.get(1)?, r.get(2)?, r.get(3)?)?))
    })?
    .collect()
}

/// Marks prompt `action` of `session` as having started a turn, as it goes
/// to the agent, recording that it has no checkpoint if no row was
/// written for it. A side chat takes no checkpoints, and has no rows.
pub(crate) fn started(db: &Connection, session: &str, action: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO turn_checkpoints \
         (session_id, action_id, status, detail, top, created_at, started) \
         SELECT ?1, ?2, 'failed', 'no checkpoint was recorded', NULL, ?3, 1 \
         WHERE NOT EXISTS (SELECT 1 FROM sessions \
           WHERE session_id = ?1 AND side_chat_of IS NOT NULL) \
         ON CONFLICT (session_id, action_id) DO UPDATE SET started = 1",
        params![session, action, now_ms()],
    )?;
    Ok(())
}

fn row(status: String, detail: Option<String>, top: Option<String>) -> rusqlite::Result<Recorded> {
    Ok(match (status.as_str(), top) {
        ("ready", Some(top)) => Recorded::Ready { top: top.into() },
        _ => Recorded::Missing {
            status,
            detail: detail.unwrap_or_default(),
        },
    })
}

/// Checkpoints `session`'s worktree, at `cwd`, before prompt `action`
/// starts a turn. Never fails the prompt: what went wrong is recorded
/// instead. A dispatch tried again, as other turns may have run since,
/// takes it again in place of the first.
pub(crate) fn before_turn(shared: &Shared, session: &str, action: &str, cwd: &Path) {
    let tools = match crate::worktree::tools(shared) {
        Ok(tools) => tools,
        Err(e) => {
            record(
                shared,
                session,
                action,
                Err(Unavailable::Failed {
                    message: e,
                    cut_short: false,
                }),
            );
            return;
        }
    };
    let outcome = capture(&tools, session, action, cwd, DEADLINE);
    let top = outcome.as_ref().ok().map(|(top, _)| top.clone());
    record(shared, session, action, outcome);
    if let Some(top) = top
        && shared
            .with_db(|db| over_full(db, session))
            .unwrap_or_else(|e| {
                eprintln!("chasmd: session {session}: cannot count its checkpoints: {e}");
                false
            })
    {
        evict(shared, &tools, &top, session);
    }
}

/// Whether `session` may have checkpoints to delete: [`SPARE`] past
/// [`KEEP`]. A checkpoint's row is `ready` while its ref is there.
fn over_full(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT COUNT(*) >= ?2 FROM turn_checkpoints WHERE session_id = ?1 AND status = 'ready'",
        params![session, (KEEP + SPARE) as i64],
        |r| r.get(0),
    )
}

/// Deletes `session`'s oldest checkpoints in the repository of `top` past
/// [`KEEP`], marking their rows `evicted`. Those of prompts a rewind
/// discarded, which retention deletes, don't count, but for the first of
/// each rewind, which stays as the end of the turn before it.
fn evict(shared: &Shared, tools: &Tools, top: &Path, session: &str) {
    let discarded: rusqlite::Result<HashSet<String>> = shared.with_db(|db| {
        db.prepare(&format!(
            "SELECT c.action_id FROM session_rewinds r, {DISCARDED} AND r.session_id = ?1"
        ))?
        .query_map([session], |r| r.get(0))?
        .collect()
    });
    let discarded = match discarded {
        Ok(discarded) => discarded,
        Err(e) => {
            eprintln!("chasmd: session {session}: cannot read its rewinds: {e}");
            return;
        }
    };
    let evicted = keep_latest(tools, top, &prefix(session), &discarded);
    let marked = shared.with_db(|db| {
        let tx = db.unchecked_transaction()?;
        for action in &evicted {
            tx.execute(
                "UPDATE turn_checkpoints SET status = 'evicted', \
                 detail = 'it was deleted to keep the session''s latest ones' \
                 WHERE session_id = ?1 AND action_id = ?2",
                params![session, action],
            )?;
        }
        tx.commit()
    });
    if let Err(e) = marked {
        eprintln!("chasmd: session {session}: cannot mark deleted checkpoints: {e}");
    }
}

/// Worktrees with a capture running, which may outlive the one that gave
/// it up as slow until its git is stopped.
static IN_FLIGHT: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// A worktree's claim on [`IN_FLIGHT`], released on drop.
struct Claim(PathBuf);

impl Claim {
    fn take(top: &Path) -> Option<Self> {
        Self::all()
            .insert(top.to_owned())
            .then(|| Self(top.to_owned()))
    }

    /// Every claim there is. A panic with them locked leaves them whole.
    fn all() -> MutexGuard<'static, BTreeSet<PathBuf>> {
        IN_FLIGHT.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        Self::all().remove(&self.0);
    }
}

/// Where a capture stands, for it and its caller to agree on who reports.
enum Standing {
    Running,
    /// The caller gave up on it.
    Abandoned,
    /// It sent its outcome.
    Sent,
}

/// The checkpoint and its worktree's top, or why there is none, given up
/// after `deadline`. The capture's git is stopped then too, so it holds no
/// lease past it. Another capture of the worktree still running skips this
/// one, so repeated prompts don't stack scans.
fn capture(
    tools: &Tools,
    session: &str,
    action: &str,
    cwd: &Path,
    deadline: Duration,
) -> Result<(PathBuf, Checkpoint), Unavailable> {
    let (tx, rx) = mpsc::channel();
    let stop = Instant::now() + deadline;
    // Held only to read or set, never across git, so the caller never
    // waits on a capture past its deadline.
    let standing = Arc::new(Mutex::new(Standing::Running));
    let reference = reference(session, action);
    {
        let (tools, cwd, standing, reference) = (
            tools.clone(),
            cwd.to_owned(),
            standing.clone(),
            reference.clone(),
        );
        std::thread::Builder::new()
            .name("chasmd-checkpoint".into())
            .spawn(move || {
                let abandoned = || matches!(*standing.lock().unwrap(), Standing::Abandoned);
                let mut claim = None;
                let taken = checkpoint::top_by(&tools, &cwd, Some(stop))
                    .map_err(Unavailable::from)
                    .and_then(|top| {
                        let top = top.ok_or(Unavailable::NotGit)?;
                        claim = Some(Claim::take(&top).ok_or_else(|| Unavailable::Failed {
                            message: BUSY.to_owned(),
                            cut_short: false,
                        })?);
                        let taken = checkpoint::snapshot_in(
                            &tools,
                            &top,
                            &reference,
                            now_ms(),
                            Some(stop),
                        )?;
                        Ok((top, taken))
                    });
                let published = match taken {
                    // Not published once given up, so it can't replace a
                    // later capture's of the same prompt.
                    Ok(_) if abandoned() => return,
                    Ok((top, taken)) => checkpoint::publish_by(&tools, &top, &taken, Some(stop))
                        .map(|()| (top, taken))
                        .map_err(Unavailable::from),
                    Err(e) => Err(e),
                };
                let mut standing = standing.lock().unwrap();
                if matches!(*standing, Standing::Abandoned)
                    && let Ok((top, taken)) = &published
                {
                    // Given up while it published: nobody has its outcome.
                    // Only a ref still naming it goes.
                    drop(standing);
                    checkpoint::unpublish(&tools, top, taken).ok();
                    return;
                }
                // Sent under the lock, so a capture given up after it
                // published has its outcome.
                tx.send(published).ok();
                *standing = Standing::Sent;
                drop(claim);
            })
            .map_err(|e| Unavailable::Failed {
                message: format!("cannot start a checkpoint: {e}"),
                cut_short: false,
            })?;
    }
    match rx.recv_timeout(deadline) {
        Ok(outcome) => outcome,
        Err(_) => {
            let mut standing = standing.lock().unwrap();
            if !matches!(*standing, Standing::Sent) {
                *standing = Standing::Abandoned;
            }
            drop(standing);
            // It may have finished meanwhile.
            match rx.try_recv() {
                Ok(outcome) => outcome,
                Err(_) => Err(Unavailable::Failed {
                    message: SLOW.to_owned(),
                    cut_short: false,
                }),
            }
        }
    }
}

const SLOW: &str = "the checkpoint took too long";
const BUSY: &str = "another checkpoint of the worktree was still running";

/// Deletes the oldest of a session's checkpoints under `prefix` past
/// [`KEEP`], and returns the prompts they were taken before. Undo refs and
/// the checkpoints of prompts in `exempt` are left to retention.
fn keep_latest(tools: &Tools, top: &Path, prefix: &str, exempt: &HashSet<String>) -> Vec<String> {
    let Ok(mut refs) = checkpoint::list(tools, top, prefix) else {
        return Vec::new();
    };
    refs.retain(|(name, _)| {
        let action = &name[prefix.len()..];
        !action.starts_with("undo-") && !exempt.contains(action)
    });
    if refs.len() <= KEEP {
        return Vec::new();
    }
    refs.sort_by_key(|(_, at)| *at);
    let old: Vec<String> = refs[..refs.len() - KEEP]
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    if let Err(e) = checkpoint::delete(tools, top, &old) {
        eprintln!("chasmd: cannot delete old checkpoints: {e}");
        return Vec::new();
    }
    old.iter()
        .map(|name| name[prefix.len()..].to_owned())
        .collect()
}

/// Forgets a session's rows past its latest [`KEEP`], from its oldest
/// end only, so each turn left still ends where the next one starts
/// ([`turn_starts`]): rows from the oldest that is `ready` on stay, since
/// [`evict`] deletes their refs, and those of prompts a standing rewind
/// discarded are left to retention ([`stale`]) and don't count. Retention
/// keeps a prompt while it has a row ([`crate::prune`]).
fn keep_latest_rows(db: &Connection, session: &str) -> rusqlite::Result<()> {
    const KEPT: &str = "SELECT d.value FROM session_rewinds r, json_each(r.discarded) d \
                        WHERE r.session_id = ?1";
    db.execute(
        &format!(
            "DELETE FROM turn_checkpoints AS c WHERE c.session_id = ?1 \
             AND c.action_id NOT IN ({KEPT}) \
             AND c.created_at < (SELECT k.created_at FROM turn_checkpoints k \
               WHERE k.session_id = ?1 AND k.action_id NOT IN ({KEPT}) \
               ORDER BY k.created_at DESC, k.action_id DESC LIMIT 1 OFFSET ?2) \
             AND NOT EXISTS (SELECT 1 FROM turn_checkpoints t WHERE t.session_id = ?1 \
               AND t.status = 'ready' AND t.created_at <= c.created_at)"
        ),
        params![session, KEEP as i64 - 1],
    )
    .map(drop)
}

/// A rewind that can't be undone, with what it still keeps.
struct Stale {
    action: String,
    session: String,
    top: Option<String>,
    undo: Option<String>,
    /// The prompts it discarded that have checkpoint rows, and the
    /// worktree's top for those that were taken.
    prompts: Vec<(String, Option<String>)>,
}

/// The rows `c` of the prompts rewind `r` discarded, but the first to have
/// gone to the agent: the end of the turn before them, which stays.
const DISCARDED: &str = "json_each(r.discarded) d \
     JOIN turn_checkpoints c ON c.session_id = r.session_id AND c.action_id = d.value \
     WHERE c.action_id IS NOT (SELECT c2.action_id FROM json_each(r.discarded) d2 \
       JOIN turn_checkpoints c2 ON c2.session_id = r.session_id AND c2.action_id = d2.value \
       ORDER BY c2.created_at, c2.action_id LIMIT 1)";

/// Deletes the refs, and their rows, that no rewind can use any more:
/// those of the prompts a rewind discarded, but the first ([`DISCARDED`]),
/// and its undo ref, once it can't be undone for good, as a later run
/// started. A later rewind or a
/// waiting prompt holds an undo back only until it is undone or taken off
/// the queue. Returns the refs deleted.
pub(crate) fn stale(shared: &Shared) -> Result<u64, String> {
    let gone = shared
        .with_db(|db| -> rusqlite::Result<Vec<Stale>> {
            let mut stmt = db.prepare(&format!(
                "SELECT r.action_id, r.session_id, r.top, r.undo_ref FROM session_rewinds r \
                 WHERE NOT EXISTS (SELECT 1 FROM sessions s WHERE s.session_id = r.session_id \
                     AND s.current_run = r.after_run) \
                 AND (r.undo_ref IS NOT NULL OR EXISTS (SELECT 1 FROM {DISCARDED}))"
            ))?;
            let rows: Vec<(String, String, Option<String>, Option<String>)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut discarded = db.prepare(&format!(
                "SELECT c.action_id, c.top FROM session_rewinds r, {DISCARDED} \
                 AND r.action_id = ?1"
            ))?;
            rows.into_iter()
                .map(|(action, session, top, undo)| {
                    let prompts = discarded
                        .query_map([&action], |r| Ok((r.get(0)?, r.get(1)?)))?
                        .collect::<rusqlite::Result<_>>()?;
                    Ok(Stale {
                        action,
                        session,
                        top,
                        undo,
                        prompts,
                    })
                })
                .collect()
        })
        .map_err(|e| e.to_string())?;
    if gone.is_empty() {
        return Ok(0);
    }
    let tools = crate::worktree::tools(shared)?;
    let mut deleted = 0;
    for Stale {
        action,
        session,
        top,
        undo,
        prompts,
    } in gone
    {
        let mut refs: Vec<(Option<String>, String)> = (prompts.iter())
            .map(|(p, top)| (top.clone(), reference(&session, p)))
            .collect();
        refs.extend(undo.map(|u| (top, u)));
        let mut tops: Vec<&str> = refs.iter().filter_map(|(t, _)| t.as_deref()).collect();
        tops.sort();
        tops.dedup();
        // Without a worktree the refs went with it; the rows still go.
        for top in tops.into_iter().map(Path::new).filter(|t| t.exists()) {
            let present = checkpoint::list(&tools, top, &prefix(&session))?;
            let here: Vec<String> = (refs.iter())
                .filter(|(t, r)| {
                    t.as_deref() == top.to_str() && present.iter().any(|(name, _)| name == r)
                })
                .map(|(_, r)| r.clone())
                .collect();
            checkpoint::delete(&tools, top, &here)?;
            deleted += here.len() as u64;
        }
        shared
            .with_db(|db| {
                let tx = db.unchecked_transaction()?;
                for (prompt, _) in &prompts {
                    tx.execute(
                        "DELETE FROM turn_checkpoints WHERE session_id = ?1 AND action_id = ?2",
                        params![session, prompt],
                    )?;
                }
                tx.execute(
                    "UPDATE session_rewinds SET undo_ref = NULL WHERE action_id = ?1",
                    [&action],
                )?;
                tx.commit()
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(deleted)
}

/// Deletes the checkpoints taken in the worktree at `path`, which was
/// removed, from the repository at `main_root` it shared refs with, and
/// forgets them, with the refs queued for deletion there.
pub(crate) fn forget_worktree(shared: &Shared, main_root: &Path, path: &Path) {
    let path = path.to_string_lossy().into_owned();
    let found: rusqlite::Result<(Vec<String>, Vec<String>)> = shared.with_db(|db| {
        let sessions = db
            .prepare(
                "SELECT session_id FROM turn_checkpoints WHERE top = ?1 \
                 UNION SELECT session_id FROM session_rewinds WHERE top = ?1",
            )?
            .query_map([&path], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let dropped = db
            .prepare("SELECT ref FROM dropped_refs WHERE top = ?1")?
            .query_map([&path], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok((sessions, dropped))
    });
    let (sessions, dropped) = match found {
        Ok((sessions, dropped)) if sessions.is_empty() && dropped.is_empty() => return,
        Ok(found) => found,
        Err(e) => {
            eprintln!("chasmd: cannot read the checkpoints of {path}: {e}");
            return;
        }
    };
    let deleted = crate::worktree::tools(shared).and_then(|tools| {
        let mut refs = dropped;
        for session in &sessions {
            refs.extend(
                checkpoint::list(&tools, main_root, &prefix(session))?
                    .into_iter()
                    .map(|(name, _)| name),
            );
        }
        Ok(checkpoint::delete(&tools, main_root, &refs)?)
    });
    if let Err(e) = deleted {
        eprintln!("chasmd: cannot delete the checkpoints of {path}: {e}");
        return;
    }
    let forgotten = shared.with_db(|db| {
        db.execute("DELETE FROM turn_checkpoints WHERE top = ?1", [&path])?;
        db.execute("DELETE FROM dropped_refs WHERE top = ?1", [&path])?;
        db.execute(
            "UPDATE session_rewinds SET undo_ref = NULL WHERE top = ?1",
            [&path],
        )
    });
    if let Err(e) = forgotten {
        eprintln!("chasmd: cannot forget the checkpoints of {path}: {e}");
    }
}

fn record(
    shared: &Shared,
    session: &str,
    action: &str,
    outcome: Result<(PathBuf, Checkpoint), Unavailable>,
) {
    let (status, detail, top) = match outcome {
        Ok((top, _)) => ("ready", None, Some(top.to_string_lossy().into_owned())),
        Err(Unavailable::NotGit) => ("not_git", None, None),
        Err(e @ Unavailable::Conflicted { .. }) => ("conflicted", Some(e.to_string()), None),
        Err(Unavailable::Failed { message, .. }) if message == SLOW => {
            ("slow", Some(message), None)
        }
        Err(Unavailable::Failed { message, .. } | Unavailable::Unfinished { message }) => {
            ("failed", Some(message), None)
        }
    };
    if let Some(detail) = &detail {
        eprintln!("chasmd: session {session}: no checkpoint before {action}: {detail}");
    }
    let done = shared.with_db(|db| {
        db.execute(
            "INSERT INTO turn_checkpoints \
             (session_id, action_id, status, detail, top, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT (session_id, action_id) DO UPDATE SET status = excluded.status, \
             detail = excluded.detail, top = excluded.top, created_at = excluded.created_at",
            params![session, action, status, detail, top, now_ms()],
        )?;
        keep_latest_rows(db, session)
    });
    if let Err(e) = done {
        eprintln!("chasmd: session {session}: cannot record a checkpoint: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn a_checkpoint_past_its_deadline_is_given_up_and_its_ref_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q"]);
        std::fs::write(dir.join("a"), "a").unwrap();
        let tools = Tools::inherit();
        let outcome = capture(&tools, "s", "late", dir, Duration::ZERO);
        // The thread may beat a zero deadline; either way nothing is left
        // half-recorded.
        match outcome {
            Ok((top, cp)) => assert_eq!(
                checkpoint::load(&tools, &top, &cp.reference).unwrap(),
                Some(cp)
            ),
            Err(Unavailable::Failed { message, .. }) => {
                // Any of its git commands can report the shared deadline
                // before the caller does.
                assert!(
                    message == SLOW
                        || (message.starts_with("git ") && message.ends_with(" took too long")),
                    "{message}"
                );
                // It never published, or deleted its ref as it noticed.
                for _ in 0..100 {
                    if checkpoint::list(&tools, dir, checkpoint::PREFIX)
                        .unwrap()
                        .is_empty()
                    {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                panic!("the late checkpoint's ref stayed");
            }
            Err(e) => panic!("{e}"),
        }
    }

    /// A capture of a worktree skips while another of it still runs.
    #[test]
    fn a_capture_overlapping_one_of_the_same_worktree_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q"]);
        std::fs::write(dir.join("a"), "a").unwrap();
        let tools = Tools::inherit();
        let top = checkpoint::top(&tools, dir).unwrap().unwrap();
        let claim = Claim::take(&top).unwrap();
        match capture(&tools, "s", "p", dir, DEADLINE) {
            Err(Unavailable::Failed { message, .. }) => assert_eq!(message, BUSY),
            other => panic!("{other:?}"),
        }
        assert!(
            checkpoint::list(&tools, &top, checkpoint::PREFIX)
                .unwrap()
                .is_empty()
        );
        drop(claim);
        capture(&tools, "s", "p", dir, DEADLINE).unwrap();
    }

    /// A git still running at the deadline is killed, so the capture
    /// returns on time and its worktree is free again soon after.
    #[cfg(unix)]
    #[test]
    fn a_slow_git_is_stopped_at_the_deadline() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a"), "a").unwrap();
        let real = Tools::inherit();
        let top = checkpoint::top(&real, &dir).unwrap().unwrap();
        // Finds the top as git does, then hangs.
        let script = tmp.path().join("git");
        std::fs::write(
            &script,
            "#!/bin/sh\ncase \"$*\" in *rev-parse*) exec git \"$@\";; esac\nexec sleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut tools = real.clone();
        tools.git = script;
        let started = Instant::now();
        let outcome = capture(&tools, "s", "p", &dir, Duration::from_millis(500));
        assert!(started.elapsed() < Duration::from_secs(5));
        match outcome {
            // The git subprocess and the caller race to report the same
            // deadline. On a busy machine it may come while the top is found.
            Err(Unavailable::Failed { message, .. }) => assert!(
                message == SLOW
                    || (message.starts_with("git ") && message.ends_with(" took too long")),
                "{message}"
            ),
            other => panic!("{other:?}"),
        }
        // The capture ended, its git killed, and let go of the worktree.
        for _ in 0..200 {
            if Claim::take(&top).is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the capture's git was left running");
    }

    /// A prompt whose dispatch is tried again after another turn changed
    /// the files gets a checkpoint of them as they are then.
    #[test]
    fn a_checkpoint_taken_again_holds_the_files_as_they_are_then() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q"]);
        std::fs::write(dir.join("a"), "before").unwrap();
        let tools = Tools::inherit();
        let (_, first) = capture(&tools, "s", "p", dir, DEADLINE).unwrap();
        // Another prompt's turn, between the two attempts.
        std::fs::write(dir.join("a"), "after another turn").unwrap();
        let (top, again) = capture(&tools, "s", "p", dir, DEADLINE).unwrap();
        assert_ne!(first.work_tree, again.work_tree);
        let undo = format!("{}undo-x", prefix("s"));
        std::fs::write(dir.join("a"), "this turn").unwrap();
        checkpoint::restore(&tools, &top, &again, &undo, 0).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("a")).unwrap(),
            "after another turn"
        );
    }

    /// A session forgets its rows past the latest [`KEEP`] only from its
    /// oldest end, up to its oldest ready one, leaving those a standing
    /// rewind discarded.
    #[test]
    fn a_session_forgets_its_oldest_checkpoint_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let row = |session: &str, n: usize, status: &str| {
            db.execute(
                "INSERT INTO turn_checkpoints (session_id, action_id, status, top, created_at) \
                 VALUES (?1, ?2, ?3, '/top', ?4)",
                params![session, format!("{n:03}"), status, n as i64],
            )
            .unwrap();
        };
        let rows = |session: &str| -> Vec<String> {
            db.prepare(
                "SELECT action_id FROM turn_checkpoints WHERE session_id = ?1 \
                 ORDER BY action_id",
            )
            .unwrap()
            .query_map([session], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        // 000 was discarded by a rewind; 001-004 are older than the latest
        // KEEP but for 004, ready, which holds itself and what follows.
        for n in 0..KEEP + 5 {
            row("s", n, if n == 4 { "ready" } else { "failed" });
        }
        row("t", 0, "failed");
        db.execute(
            "INSERT INTO session_rewinds (action_id, session_id, prompt_action, prompt_text, \
             cut_run, cut_seq, after_run, files, discarded, created_at) \
             VALUES ('r', 's', 'p', 'text', '1', 0, '1', '{\"Kept\":{}}', '[\"000\"]', 0)",
            [],
        )
        .unwrap();
        keep_latest_rows(&db, "s").unwrap();
        let left = rows("s");
        assert_eq!(left[..2], ["000", "004"]);
        assert_eq!(left.len(), KEEP + 2);
        // Once 004's ref is evicted, the oldest end goes up to the latest KEEP.
        db.execute(
            "UPDATE turn_checkpoints SET status = 'evicted' WHERE action_id = '004'",
            [],
        )
        .unwrap();
        keep_latest_rows(&db, "s").unwrap();
        let left = rows("s");
        assert_eq!(left[..2], ["000", "005"]);
        assert_eq!(left.len(), KEEP + 1);
        assert_eq!(rows("t"), ["000"]);
    }

    #[test]
    fn checkpoints_are_deleted_a_few_at_a_time() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let rows = |from: usize, to: usize, status: &str| {
            for n in from..to {
                db.execute(
                    "INSERT INTO turn_checkpoints \
                     (session_id, action_id, status, top, created_at) \
                     VALUES ('s', ?1, ?2, '/top', ?3)",
                    params![format!("{n:03}"), status, n as i64],
                )
                .unwrap();
            }
        };
        rows(100, 200, "evicted");
        rows(1, KEEP + SPARE, "ready");
        assert!(!over_full(&db, "s").unwrap());
        rows(0, 1, "ready");
        assert!(over_full(&db, "s").unwrap());
        assert!(!over_full(&db, "t").unwrap());
    }

    #[test]
    fn a_worktree_can_be_claimed_after_a_panic_with_the_claims_locked() {
        let panicked = std::thread::spawn(|| {
            let _claims = IN_FLIGHT.lock();
            panic!("a capture fails");
        })
        .join();
        assert!(panicked.is_err());
        let top = Path::new("/top");
        let claim = Claim::take(top).expect("free");
        assert!(Claim::take(top).is_none());
        drop(claim);
        assert!(Claim::take(top).is_some());
    }
}
