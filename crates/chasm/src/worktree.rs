//! `chasm ctl worktree`: inspects a worktree, lists a project's removed
//! worktrees, and removes one after inspecting it, as the app does.

use std::time::Duration;

use anyhow::{Result, bail};
use clap::Subcommand;
use chasm_core::channel::ChannelPaths;
use chasm_protocol::{Action, FetchBody, FetchError, FetchReq};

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
    },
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
            if !yes {
                eprintln!("chasm: not removed; run again with --yes to remove it");
                return Ok(false);
            }
            let action = Action::RemoveWorktree {
                worktree,
                token: inspection.token,
                delete_branch,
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
