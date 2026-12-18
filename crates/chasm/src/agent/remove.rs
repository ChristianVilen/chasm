//! `chasm agent remove`.

use anyhow::{Result, bail};
use chasm_protocol::{
    ActResult, Action, Created, FetchBody, FetchError, FetchReq, Rejection, WorktreeRef,
};
use clap::Args;

use super::{Ctx, address, rejection, review};

/// How `chasm agent remove` and `chasm worktree remove` remove a worktree.
#[derive(Args, Clone, Copy)]
pub struct RemoveOpts {
    /// Remove it although work exists only there or something runs there
    #[arg(long, short = 'f')]
    pub yes: bool,
    /// Keep its branch
    #[arg(long)]
    pub keep_branch: bool,
    /// Remove it although processes chasm didn't start run there, leaving
    /// them running
    #[arg(long)]
    pub allow_processes: bool,
}

/// Removes `worktree` as the app's remove sheet does: by chasmd's
/// inspection and its token, with chasmd archiving the agents and closing
/// the terminals there first. Stops, printing what it found, where the
/// sheet would wait for the user: when work exists only there or
/// something runs there, unless `yes`; when processes chasm didn't start
/// run there, unless `allow_processes`; and when the worktree changed
/// since the inspection. `false` if it stopped.
pub(super) fn run(ctx: &mut Ctx<'_>, worktree: WorktreeRef, opts: RemoveOpts) -> Result<bool> {
    let RemoveOpts {
        yes,
        keep_branch,
        allow_processes,
    } = opts;
    let delete_branch = !keep_branch;
    let name = address::handle(&worktree.path)
        .unwrap_or(&worktree.path)
        .to_owned();
    let inspection = match ctx.chasmd.fetch(FetchReq::InspectWorktree {
        worktree: worktree.clone(),
    })? {
        Ok(FetchBody::InspectWorktree { inspection }) => inspection,
        Ok(other) => bail!(crate::unexpected("fetch result", other)),
        Err(e) => bail!("{} can't be inspected: {}", worktree.path, fetch_error(&e)),
    };
    if inspection.main {
        bail!("{name} is the project's main worktree, which isn't removed");
    }
    if let Some(why) = inspection.locked.as_ref().filter(|_| !inspection.unlocks()) {
        bail!("git has {name} locked, so it isn't removed: {why}");
    }
    if !inspection.submodules.is_empty() || !inspection.nested.is_empty() {
        bail!(
            "{name} isn't removed: {}",
            chasm_worktree::remove::unkept(&inspection.submodules, &inspection.nested).join("; ")
        );
    }
    let Some(token) = inspection.token.clone() else {
        bail!(
            "{name} has merge conflicts ({}), which a snapshot can't keep; resolve them first",
            inspection.conflicted.join(", ")
        );
    };
    let branch = match (&inspection.branch, delete_branch) {
        (Some(branch), false) => format!("branch {branch} is kept"),
        (Some(branch), true) => format!("branch {branch} is deleted too"),
        (None, _) => "HEAD is detached".to_owned(),
    };
    println!("worktree {name} ({}); {branch}", worktree.path);
    let found = review::review(&ctx.agents, &inspection, delete_branch);
    print!("{}", found.text);
    if found.outside && !allow_processes {
        println!(
            "not removed: --allow-processes removes it with the processes chasm didn't start left running"
        );
        return Ok(false);
    }
    if found.confirm && !yes {
        let what = match found.running {
            0 => "remove it anyway".to_owned(),
            n => format!("stop {n} and remove it"),
        };
        println!(
            "not removed: --yes to {what}; a snapshot keeps its commits, uncommitted \
             changes and untracked files for 30 days"
        );
        return Ok(false);
    }
    let action = Action::RemoveWorktree {
        worktree,
        token,
        delete_branch,
        policy: chasm_protocol::RemovalPolicy::Manual { allow_processes },
    };
    match ctx
        .chasmd
        .act_with_id(chasm_client::new_action_id(), action)?
    {
        ActResult::Done { created, .. } => {
            match created {
                Some(Created::Removed {
                    snapshot, branch, ..
                }) => {
                    println!("removed {name}; restore it with: chasm worktree restore {snapshot}");
                    if let chasm_protocol::RemovedBranch::NotDeleted { name, reason } = branch {
                        println!("its branch {name} wasn't deleted: {reason}");
                    }
                }
                _ => println!("removed {name}"),
            }
            Ok(true)
        }
        // Nothing was deleted or stopped past what the new inspection shows.
        ActResult::Rejected {
            reason:
                Rejection::WorktreeChanged {
                    changes,
                    inspection,
                    ..
                },
        } => {
            println!(
                "not removed: it changed since it was checked: {}",
                changes.join(", ")
            );
            match inspection {
                Some(inspection) => {
                    print!(
                        "{}",
                        review::review(&ctx.agents, &inspection, delete_branch).text
                    );
                    if inspection.token.is_some() {
                        println!("run it again to remove it as it is now");
                    }
                }
                None => println!("run it again to remove it as it is now"),
            }
            Ok(false)
        }
        ActResult::Rejected { reason } => bail!("not removed: {}", rejection(&reason)),
    }
}

pub(super) fn fetch_error(e: &FetchError) -> String {
    match e {
        FetchError::Internal { message } => message.clone(),
        other => format!("{other:?}"),
    }
}
