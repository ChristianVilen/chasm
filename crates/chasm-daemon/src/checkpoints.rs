//! A session's files before each prompt that starts a turn, for rewinding
//! to it ([`crate::rewind`]).
//!
//! The scheduler calls [`before_turn`] before it hands such a prompt to
//! the agent. The worktree the session works in is checkpointed
//! ([`chasm_worktree::checkpoint`]) under
//! `refs/chasm/checkpoints/<session>/<action>`, and `turn_checkpoints`
//! records it, or why there is none. A checkpoint never holds the prompt
//! up for long: one that takes longer than [`DEADLINE`] is given up as
//! `slow` and its ref, if it comes, deleted, as a baseline taken while the
//! agent works wouldn't be one.
//!
//! A session keeps its latest [`KEEP`] checkpoints; older refs are deleted
//! as new ones are taken.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use chasm_catalog::Tools;
use chasm_worktree::checkpoint::{self, Checkpoint, Unavailable};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Shared, now_ms};

/// How long a checkpoint may hold a prompt up.
pub(crate) const DEADLINE: Duration = Duration::from_secs(5);
/// Checkpoints kept per session.
pub(crate) const KEEP: usize = 50;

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
        |r| {
            let status: String = r.get(0)?;
            let detail: Option<String> = r.get(1)?;
            let top: Option<String> = r.get(2)?;
            Ok(match (status.as_str(), top) {
                ("ready", Some(top)) => Recorded::Ready { top: top.into() },
                _ => Recorded::Missing {
                    status,
                    detail: detail.unwrap_or_default(),
                },
            })
        },
    )
    .optional()
}

/// Checkpoints `session`'s worktree, at `cwd`, before prompt `action`
/// starts a turn, unless that was done. Never fails the prompt: what
/// went wrong is recorded instead.
pub(crate) fn before_turn(shared: &Shared, session: &str, action: &str, cwd: &Path) {
    match recorded(&shared.db(), session, action) {
        Ok(Some(_)) => return,
        Ok(None) => {}
        Err(e) => {
            eprintln!("chasmd: session {session}: cannot read its checkpoints: {e}");
            return;
        }
    }
    let tools = match crate::worktree::tools() {
        Ok(tools) => tools,
        Err(e) => {
            record(
                shared,
                session,
                action,
                Err(Unavailable::Failed { message: e }),
            );
            return;
        }
    };
    let outcome = capture(&tools, session, action, cwd, DEADLINE);
    record(shared, session, action, outcome);
}

/// The checkpoint and its worktree's top, or why there is none, given up
/// after `deadline`.
fn capture(
    tools: &Tools,
    session: &str,
    action: &str,
    cwd: &Path,
    deadline: Duration,
) -> Result<(PathBuf, Checkpoint), Unavailable> {
    let (tx, rx) = mpsc::channel();
    let abandoned = Arc::new(AtomicBool::new(false));
    let reference = reference(session, action);
    {
        let (tools, cwd, abandoned, reference) = (
            tools.clone(),
            cwd.to_owned(),
            abandoned.clone(),
            reference.clone(),
        );
        let prefix = prefix(session);
        std::thread::Builder::new()
            .name("chasmd-checkpoint".into())
            .spawn(move || {
                let outcome = checkpoint::top(&tools, &cwd)
                    .map_err(Unavailable::from)
                    .and_then(|top| {
                        let top = top.ok_or(Unavailable::NotGit)?;
                        let taken = checkpoint::capture(&tools, &top, &reference, now_ms())?;
                        Ok((top, taken))
                    });
                if abandoned.load(Ordering::SeqCst) {
                    if let Ok((top, _)) = &outcome
                        && let Err(e) = checkpoint::delete(&tools, top, &[reference])
                    {
                        eprintln!("chasmd: cannot delete a late checkpoint: {e}");
                    }
                    return;
                }
                if let Ok((top, _)) = &outcome {
                    keep_latest(&tools, top, &prefix);
                }
                tx.send(outcome).ok();
            })
            .map_err(|e| Unavailable::Failed {
                message: format!("cannot start a checkpoint: {e}"),
            })?;
    }
    match rx.recv_timeout(deadline) {
        Ok(outcome) => outcome,
        Err(_) => {
            abandoned.store(true, Ordering::SeqCst);
            // It may have finished meanwhile.
            match rx.try_recv() {
                Ok(outcome) => outcome,
                Err(_) => Err(Unavailable::Failed {
                    message: SLOW.to_owned(),
                }),
            }
        }
    }
}

const SLOW: &str = "the checkpoint took too long";

/// Deletes the oldest of a session's checkpoints past [`KEEP`]; undo refs
/// are left to retention.
fn keep_latest(tools: &Tools, top: &Path, prefix: &str) {
    let Ok(mut refs) = checkpoint::list(tools, top, prefix) else {
        return;
    };
    refs.retain(|(name, _)| !name[prefix.len()..].starts_with("undo-"));
    if refs.len() <= KEEP {
        return;
    }
    refs.sort_by_key(|(_, at)| *at);
    let old: Vec<String> = refs[..refs.len() - KEEP]
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    if let Err(e) = checkpoint::delete(tools, top, &old) {
        eprintln!("chasmd: cannot delete old checkpoints: {e}");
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
        Err(Unavailable::Failed { message }) if message == SLOW => ("slow", Some(message), None),
        Err(Unavailable::Failed { message }) => ("failed", Some(message), None),
    };
    if let Some(detail) = &detail {
        eprintln!("chasmd: session {session}: no checkpoint before {action}: {detail}");
    }
    let done = shared.db().execute(
        "INSERT OR IGNORE INTO turn_checkpoints \
         (session_id, action_id, status, detail, top, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![session, action, status, detail, top, now_ms()],
    );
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
            Err(Unavailable::Failed { message }) => {
                assert_eq!(message, SLOW);
                // The thread deletes its ref once it notices.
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

    #[test]
    fn a_session_keeps_its_latest_checkpoints() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q"]);
        let tools = Tools::inherit();
        for n in 0..KEEP + 2 {
            checkpoint::capture(
                &tools,
                dir,
                &reference("s", &format!("{n:03}")),
                n as i64 * 1000,
            )
            .unwrap();
        }
        checkpoint::capture(&tools, dir, &format!("{}undo-r", prefix("s")), 0).unwrap();
        keep_latest(&tools, dir, &prefix("s"));
        let mut left: Vec<String> = checkpoint::list(&tools, dir, &prefix("s"))
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        left.sort();
        assert_eq!(left.len(), KEEP + 1);
        assert_eq!(left[0], reference("s", "002"));
        assert!(left.contains(&format!("{}undo-r", prefix("s"))));
    }
}
