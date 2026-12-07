//! `Changes` and `ChangedFile`: a worktree's changes for review, file by
//! file ([`chasm_catalog::changes`]).
//!
//! A turn's changes run from the checkpoint taken before its prompt
//! ([`crate::checkpoints`]) to the one taken before the next turn's, or to
//! the files now for the session's latest turn. The turns are the prompts
//! of the session's timeline that a checkpoint was taken for, or tried:
//! a steer starts no turn, and a rewind's discarded prompts aren't in the
//! timeline. A turn whose next turn has no checkpoint has no end, so its
//! changes can't be shown rather than run on into the next turn's.
//!
//! git runs on the caller's thread, which isn't one of chasmd's own, after
//! the database is read.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chasm_catalog::changes::{self, End, Patch};
use chasm_catalog::{Catalog, Tools};
use chasm_model::{ActionId, Hunk, ItemBody, ScopeId, SessionId};
use chasm_protocol::{
    ChangeScope, ChangedFile, Changes, FetchBody, FetchError, FetchReq, FilePatch,
    MAX_CHANGED_FILES, Rejection, TurnSummary, WorktreeRef,
};

use crate::Shared;
use crate::checkpoints::Recorded;

/// How long a fetch's git may take.
const DEADLINE: Duration = Duration::from_secs(20);

/// The most bytes of paths one list holds: escaped for the wire, they
/// stay well under a frame.
const LIST_PATH_BYTES: usize = 2 << 20;

/// Answers `Changes` and `ChangedFile`. Reads git, so on a thread of the
/// caller's.
pub(crate) fn fetch(shared: &Shared, what: &FetchReq) -> Result<FetchBody, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    let deadline = Instant::now() + DEADLINE;
    let tools = crate::worktree::tools().map_err(internal)?;
    match what {
        FetchReq::Changes {
            worktree,
            scope,
            turns_of,
        } => {
            let dir = checkout(shared, &tools, worktree)?;
            let listed = match turns_of {
                Some(session) => Some((*session, turns(shared, *session)?)),
                None => None,
            };
            let known = (listed.as_ref())
                .filter(
                    |(of, _)| matches!(scope, ChangeScope::Turn { session, .. } if session == of),
                )
                .map(|(_, turns)| turns.as_slice());
            let mut changes = match ends(shared, &tools, &dir, scope, known, deadline)? {
                Err(unavailable) => Changes {
                    unavailable: Some(unavailable),
                    ..Changes::default()
                },
                Ok((from, to)) => {
                    let list =
                        changes::files(&tools, &dir, &from, &to, deadline).map_err(internal)?;
                    let mut bytes = 0;
                    let files: Vec<ChangedFile> = (list.files.iter())
                        .take(MAX_CHANGED_FILES)
                        .take_while(|f| {
                            bytes += f.path.len() + f.old_path.as_ref().map_or(0, String::len);
                            bytes <= LIST_PATH_BYTES
                        })
                        .map(|f| ChangedFile {
                            path: f.path.clone(),
                            old_path: f.old_path.clone(),
                            status: f.status,
                            lines: f.lines,
                        })
                        .collect();
                    Changes {
                        omitted: (list.omitted + list.files.len() - files.len()) as u32,
                        files,
                        live: to == End::Live,
                        ..Changes::default()
                    }
                }
            };
            if let Some((_, turns)) = listed {
                changes.turns = (turns.into_iter().rev())
                    .filter(|t| t.top.as_deref().is_some_and(|top| same(top, &dir)))
                    .map(|t| t.summary)
                    .collect();
            }
            Ok(FetchBody::Changes { changes })
        }
        FetchReq::ChangedFile {
            worktree,
            scope,
            path,
            old_path,
        } => {
            if [Some(path), old_path.as_ref()]
                .into_iter()
                .flatten()
                .any(|p| !plain(p))
            {
                return Err(FetchError::NotFound {});
            }
            let dir = checkout(shared, &tools, worktree)?;
            let (from, to) =
                ends(shared, &tools, &dir, scope, None, deadline)?.map_err(internal)?;
            let patch = changes::patch(
                &tools,
                &dir,
                &from,
                &to,
                path,
                old_path.as_deref(),
                deadline,
            )
            .map_err(internal)?;
            Ok(FetchBody::ChangedFile {
                patch: match patch {
                    Patch::Hunks { hunks, truncated } => FilePatch::Hunks {
                        hunks: (hunks.into_iter())
                            .map(|h| Hunk {
                                old_start: h.old_start,
                                new_start: h.new_start,
                                lines: h.lines,
                            })
                            .collect(),
                        truncated,
                    },
                    Patch::Binary => FilePatch::Binary {},
                    Patch::TooLarge => FilePatch::TooLarge {},
                    Patch::Unchanged => FilePatch::Unchanged {},
                },
            })
        }
        _ => unreachable!("only change fetches come here"),
    }
}

/// The worktree's directory, if it is a checkout of its project.
fn checkout(shared: &Shared, tools: &Tools, worktree: &WorktreeRef) -> Result<PathBuf, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    let project = crate::worktree::project_of(shared, &worktree.project)
        .map_err(internal)?
        .ok_or(FetchError::NotFound {})?;
    let catalog = Catalog::load(tools, &project.root).map_err(|e| internal(e.to_string()))?;
    let dir = Path::new(&worktree.path)
        .canonicalize()
        .map_err(|_| FetchError::NotFound {})?;
    (catalog.worktrees.iter())
        .find(|w| w.path == dir && !w.bare)
        .map(|w| w.path.clone())
        .ok_or(FetchError::NotFound {})
}

/// Whether `path` names one file under the checkout: relative, with no
/// empty, `.` or `..` part.
fn plain(path: &str) -> bool {
    !path.starts_with('/')
        && !path.contains('\0')
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// Where `scope` starts and ends in the checkout at `dir`, or why it
/// can't be compared. `known` is the scope's session's turns, if read.
fn ends(
    shared: &Shared,
    tools: &Tools,
    dir: &Path,
    scope: &ChangeScope,
    known: Option<&[Turn]>,
    deadline: Instant,
) -> Result<Result<(String, End), String>, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    match scope {
        ChangeScope::Branch {} | ChangeScope::Uncommitted {} => {
            let uncommitted = matches!(scope, ChangeScope::Uncommitted {});
            let from = changes::base(tools, dir, uncommitted, deadline).map_err(internal)?;
            Ok(Ok((from, End::Live)))
        }
        ChangeScope::Turn { session, prompt } => {
            let read;
            let turns = match known {
                Some(turns) => turns,
                None => {
                    read = turns(shared, *session)?;
                    &read[..]
                }
            };
            let at = (turns.iter())
                .position(|t| t.summary.prompt == *prompt)
                .ok_or(FetchError::NotFound {})?;
            let tree = |turn: &Turn, which: &str| -> Result<Result<String, String>, FetchError> {
                let reason = |why: String| Ok(Err(format!("{which}: {why}")));
                let top = match &turn.recorded {
                    Recorded::Ready { top } => top,
                    Recorded::Missing { status, detail } => {
                        return reason(match status.as_str() {
                            "slow" => "taking it took too long".to_owned(),
                            "not_git" => "the session's directory isn't in git".to_owned(),
                            _ => detail.clone(),
                        });
                    }
                };
                if !same(top, dir) {
                    return reason("it was taken in another worktree".to_owned());
                }
                let reference = crate::checkpoints::reference(
                    &session.to_string(),
                    &turn.summary.prompt.to_string(),
                );
                match chasm_worktree::checkpoint::load(tools, top, &reference).map_err(internal)? {
                    Some(checkpoint) => Ok(Ok(checkpoint.work_tree)),
                    None => reason("it was deleted".to_owned()),
                }
            };
            let from = match tree(&turns[at], "there is no checkpoint before this turn")? {
                Ok(from) => from,
                Err(why) => return Ok(Err(why)),
            };
            let to = match turns.get(at + 1) {
                None => End::Live,
                Some(next) => match tree(next, "there is no checkpoint after this turn")? {
                    Ok(to) => End::Tree(to),
                    Err(why) => return Ok(Err(why)),
                },
            };
            Ok(Ok((from, to)))
        }
    }
}

/// A prompt of a session that started a turn.
struct Turn {
    summary: TurnSummary,
    recorded: Recorded,
    /// The worktree its checkpoint was taken in.
    top: Option<PathBuf>,
}

/// `session`'s turns, oldest first.
fn turns(shared: &Shared, session: SessionId) -> Result<Vec<Turn>, FetchError> {
    let id = session.to_string();
    let items = crate::fork::timeline(shared, &id).map_err(|e| match e {
        Rejection::NotFound {} => FetchError::NotFound {},
        other => FetchError::Internal {
            message: format!("{other:?}"),
        },
    })?;
    let prompts: Vec<(ActionId, String, i64)> = (items.iter())
        .filter(|item| item.scope == ScopeId::Main {})
        .filter_map(|item| match &item.body {
            ItemBody::UserMessage {
                action: Some(action),
                text,
                ..
            } => Some((*action, text.clone(), item.at_ms)),
            _ => None,
        })
        .collect();
    let db = shared.db();
    let mut out = Vec::new();
    for (prompt, text, at_ms) in prompts {
        let recorded =
            crate::checkpoints::recorded(&db, &id, &prompt.to_string()).map_err(|e| {
                FetchError::Internal {
                    message: e.to_string(),
                }
            })?;
        let Some(recorded) = recorded else {
            continue;
        };
        out.push(Turn {
            top: match &recorded {
                Recorded::Ready { top } => Some(top.clone()),
                Recorded::Missing { .. } => None,
            },
            summary: TurnSummary {
                prompt,
                title: chasm_model::prompt_title(&text).unwrap_or_default(),
                at_ms,
            },
            recorded,
        });
    }
    Ok(out)
}

/// Whether `a` and `b` name the same directory.
fn same(a: &Path, b: &Path) -> bool {
    a == b
        || a.canonicalize()
            .is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn only_a_relative_path_to_one_file_is_plain() {
        for path in ["a", "src/a.rs", "a b/.c", "..a"] {
            assert!(plain(path), "{path}");
        }
        for path in ["", ".", "..", "/a", "a/", "a//b", "a/./b", "a/../b", "a\0b"] {
            assert!(!plain(path), "{path:?}");
        }
    }
}
