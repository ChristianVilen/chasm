//! `chasm ctl worktree`: inspects a worktree, lists a project's removed
//! worktrees, and removes one after inspecting it, as the app does.
//!
//! `chasm worktree`: lists a project's removed worktrees and restores one,
//! for people.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::Subcommand;
use chasm_core::channel::ChannelPaths;
use chasm_protocol::{ActResult, Action, Created, FetchBody, FetchError, FetchReq, Rejection};

use crate::act::{self, Conn, WorktreeArgs};

const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Subcommand)]
pub enum Worktree {
    /// Print what removing a worktree would lose, and the token
    /// `chasm ctl act remove-worktree` takes, as JSON
    Inspect(WorktreeArgs),
    /// Print a project's snapshots of removed worktrees as JSON lines,
    /// newest first, deleting expired ones
    Removed {
        /// Any path in the project's repository
        project: std::path::PathBuf,
    },
    /// Inspect a worktree and print the inspection on stderr; with
    /// --yes, remove it with that inspection's token
    Remove {
        #[command(flatten)]
        worktree: WorktreeArgs,
        /// Delete its branch too
        #[arg(long)]
        delete_branch: bool,
        /// Remove it without stopping to show what it would lose
        #[arg(long)]
        yes: bool,
        /// Leave processes chasm didn't start running in it
        #[arg(long)]
        allow_processes: bool,
    },
}

/// `chasm worktree`.
#[derive(Subcommand)]
pub enum UserWorktree {
    /// List the project's removed worktrees that can be restored, newest
    /// first; each is kept for 30 days
    Removed {
        /// Any path in the project's repository; the current directory by
        /// default
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Restore a removed worktree as a new worktree, with the files and
    /// commits it had, and print its path
    Restore {
        /// Its name as `chasm worktree removed` lists it, or its ref
        snapshot: String,
        /// Any path in the project's repository; the current directory by
        /// default
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
}

/// Runs `chasm worktree`; `false` if it failed in a way chasmd reported.
pub fn run_user(paths: &ChannelPaths, command: UserWorktree) -> Result<bool> {
    match command {
        UserWorktree::Removed { project } => {
            let project = act::project_id(paths, &project)?;
            let conn = Conn::start(paths);
            let snapshots = match fetch(&conn, FetchReq::RemovedWorktrees { project })? {
                Some(FetchBody::RemovedWorktrees { snapshots }) => snapshots,
                Some(other) => bail!("unexpected fetch result {other:?}"),
                None => return Ok(false),
            };
            if snapshots.is_empty() {
                eprintln!("chasm: no removed worktrees in the last 30 days");
            }
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            for s in snapshots {
                let name = s.snapshot.trim_start_matches(SNAPSHOT_PREFIX);
                let branch = s.branch.as_deref().unwrap_or("(detached)");
                let ago = ago(now_ms - s.removed_ms);
                println!("{name}\t{branch}\t{ago}\t{}", s.path);
            }
        }
        UserWorktree::Restore { snapshot, project } => {
            let project = act::project_id(paths, &project)?;
            let conn = Conn::start(paths);
            let action = Action::RestoreWorktree { project, snapshot };
            match conn.ack(chasm_client::new_action_id(), action)? {
                ActResult::Done {
                    created: Some(Created::Worktree { path, .. }),
                    ..
                } => println!("{path}"),
                ActResult::Done { .. } => {}
                ActResult::Rejected { reason } => {
                    let message = match reason {
                        Rejection::WorktreeFailed(f) => f.message,
                        other => format!("{other:?}"),
                    };
                    eprintln!("chasm: not restored: {message}");
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

const SNAPSHOT_PREFIX: &str = "refs/chasm/removed/";

/// `ms` as a rough age: "5m ago", "3h ago", "2d ago".
fn ago(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..60 => format!("{minutes}m ago"),
        60..1440 => format!("{}h ago", minutes / 60),
        _ => format!("{}d ago", minutes / 1440),
    }
}

/// Runs the command; `false` if it failed in a way chasmd reported.
pub fn run(paths: &ChannelPaths, command: Worktree) -> Result<bool> {
    match command {
        Worktree::Inspect(args) => {
            let worktree = act::worktree(paths, args)?;
            let conn = Conn::start(paths);
            let Some(body) = fetch(&conn, FetchReq::InspectWorktree { worktree })? else {
                return Ok(false);
            };
            println!("{}", serde_json::to_string_pretty(&body)?);
        }
        Worktree::Removed { project } => {
            let project = act::project_id(paths, &project)?;
            let conn = Conn::start(paths);
            match fetch(&conn, FetchReq::RemovedWorktrees { project })? {
                Some(FetchBody::RemovedWorktrees { snapshots }) => {
                    for snapshot in snapshots {
                        println!("{}", serde_json::to_string(&snapshot)?);
                    }
                }
                Some(other) => bail!("unexpected fetch result {other:?}"),
                None => return Ok(false),
            }
        }
        Worktree::Remove {
            worktree,
            delete_branch,
            yes,
            allow_processes,
        } => {
            let worktree = act::worktree(paths, worktree)?;
            let conn = Conn::start(paths);
            let inspection = match fetch(
                &conn,
                FetchReq::InspectWorktree {
                    worktree: worktree.clone(),
                },
            )? {
                Some(FetchBody::InspectWorktree { inspection }) => inspection,
                Some(other) => bail!("unexpected fetch result {other:?}"),
                None => return Ok(false),
            };
            eprintln!("{}", serde_json::to_string_pretty(&inspection)?);
            let Some(token) = inspection.token else {
                eprintln!("chasm: not removed; resolve its merge conflicts first");
                return Ok(false);
            };
            if !yes {
                eprintln!("chasm: not removed; run again with --yes to remove it");
                return Ok(false);
            }
            let action = Action::RemoveWorktree {
                worktree,
                token,
                delete_branch,
                policy: chasm_protocol::RemovalPolicy::Manual { allow_processes },
            };
            return conn.send(chasm_client::new_action_id(), action);
        }
    }
    Ok(true)
}

/// The fetch's answer; `None`, reported, if there is no such worktree or
/// project.
fn fetch(conn: &Conn<'_>, what: FetchReq) -> Result<Option<FetchBody>> {
    match conn.first_fetch(what, FETCH_TIMEOUT)? {
        Ok(body) => Ok(Some(body)),
        Err(FetchError::NotFound {}) => {
            eprintln!("chasm: no such project");
            Ok(None)
        }
        Err(FetchError::Internal { message }) => {
            eprintln!("chasm: {message}");
            Ok(None)
        }
        Err(FetchError::Superseded {}) => bail!("the fetch was superseded"),
    }
}
