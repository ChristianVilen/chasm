//! `chasm ctl worktree`: inspects a worktree, lists a project's removed
//! worktrees, and removes one after inspecting it, as the app does.
//!
//! `chasm worktree`: creates a worktree ([`crate::add`]), lists a project's removed worktrees and restores one,
//! and cleans up the worktrees that could go, for people.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use chasm_core::channel::ChannelPaths;
use chasm_model::SessionId;
use chasm_protocol::{
    ActResult, Action, BusyReason, CleanupCandidate, CleanupReason, Created, FetchBody, FetchError,
    FetchReq, GitAct, Hold, Rejection, RemovedBranch, Returned, WorktreeInspection, WorktreeRef,
    WorktreeSize,
};
use clap::Subcommand;

use crate::act::{self, WorktreeArgs};
use crate::chasmd::Chasmd;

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
    /// Create a worktree with an agent in it, and print its path. The
    /// branch is checked out if it exists, `origin/<branch>` as a local
    /// branch tracking the remote's, else created. Runs the project's
    /// `.chasm.yaml` setup
    Add(crate::add::Args),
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
    /// Merge a worktree's branch into its base branch by fast-forward,
    /// after its `.chasm.yaml` `pre_merge` hooks pass, then remove the
    /// worktree, keeping a snapshot of it for 30 days, and delete its
    /// branch. Waits in order behind other merges into the same branch.
    /// Refuses uncommitted changes, and other agents at work in the
    /// worktree unless it is kept. Run from inside the worktree,
    /// the removal stops the agent running it
    Merge {
        /// The worktree's directory name, branch or path; the worktree the
        /// current directory is in by default
        worktree: Option<String>,
        /// The branch to merge into; the one the worktree was created from
        /// by default, else the main branch
        #[arg(long)]
        into: Option<String>,
        /// Rebase the branch onto the target when it lacks the target's
        /// commits, and again if the target moves while the `pre_merge`
        /// hooks run. The default unless worktree.rebase is false. A conflict leaves the target as it was
        #[arg(long)]
        rebase: bool,
        /// Merge by fast-forward only: refuse a branch that lacks the
        /// target's commits instead of rebasing it
        #[arg(long, conflicts_with = "rebase")]
        no_rebase: bool,
        /// Skip the `pre_merge` hooks
        #[arg(long)]
        no_verify: bool,
        /// Keep the worktree, and its agents and terminals, after merging
        #[arg(long)]
        keep: bool,
        /// With --keep, rebase the branch even while an agent works in the
        /// worktree. Without a rebase to do, such a merge needs no -f. Not
        /// for agents: one that merges is refused while another works there
        #[arg(short, long, requires = "keep")]
        force: bool,
        /// Keep the branch when the worktree is removed
        #[arg(long, conflicts_with = "keep")]
        keep_branch: bool,
        /// Leave processes chasm didn't start running in the worktree when it
        /// is removed
        #[arg(long, conflicts_with = "keep")]
        allow_processes: bool,
        /// Any path in the project's repository; the current directory by
        /// default
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Rebase a worktree's branch onto its base, the branch it was created
    /// from by default, else the main branch; refuses uncommitted changes.
    /// A conflict stops the rebase, left in the worktree for you to resolve
    Rebase {
        /// The worktree's directory name, branch or path; the worktree the
        /// current directory is in by default
        worktree: Option<String>,
        /// Rebase onto this revision instead of its base
        #[arg(long)]
        onto: Option<String>,
        /// Go on with the rebase that stopped, once its conflicts are
        /// resolved. Adds files left without conflict markers, keeps each
        /// commit's message, and at the end puts back the uncommitted
        /// changes that the Changes panel set aside
        #[arg(long = "continue", conflicts_with = "onto")]
        go_on: bool,
        /// Any path in the project's repository; the current directory by
        /// default
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Record the base of a worktree's branch, which `merge` and `rebase`
    /// use by default, as workmux does
    SetBase {
        /// A local branch, or a remote's branch that has a local one
        rev: String,
        /// The worktree's directory name, branch or path; the worktree the
        /// current directory is in by default
        worktree: Option<String>,
        /// Any path in the project's repository; the current directory by
        /// default
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Remove a worktree and delete its branch, keeping a snapshot of the
    /// worktree for 30 days. Prints what would be lost and stops, unless
    /// -f, when work exists only there or something runs there
    Remove {
        /// The worktree's directory name, branch or path; the worktree the
        /// current directory is in by default
        worktree: Option<String>,
        #[command(flatten)]
        opts: crate::agent::RemoveOpts,
        /// Any path in the project's repository; the current directory by
        /// default
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// List the project's worktrees with their branch, base, path, and how
    /// much each has changed and is ahead of or behind its base
    List {
        /// Any path in the project's repository; the current directory by
        /// default
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Print one JSON object per worktree
        #[arg(long)]
        json: bool,
    },
    /// Print a worktree's path, for `cd "$(chasm worktree path x)"` or
    /// `git -C`; `main` or the main branch's name is the main worktree
    Path {
        /// The worktree's directory name, branch or path
        worktree: String,
        /// Any path in the project's repository; the current directory by
        /// default
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// List the worktrees that could be removed, with why, what holds
    /// them and their size; with -f, remove the ones nothing holds
    Clean {
        /// Any path in the project's repository; the current directory by
        /// default
        #[arg(long, default_value = ".", conflicts_with = "all")]
        project: PathBuf,
        /// Every project's worktrees
        #[arg(long)]
        all: bool,
        /// The reasons to include, of merged, base (nothing beyond its
        /// base), closed, gone (its remote branch deleted) and idle
        #[arg(long, value_delimiter = ',', default_value = "merged")]
        include: Vec<String>,
        /// Print one JSON object per worktree
        #[arg(long)]
        json: bool,
        /// Remove the worktrees nothing holds, instead of only listing them
        #[arg(short, long)]
        force: bool,
        /// Keep their branches, even ones merged
        #[arg(long)]
        keep_branches: bool,
    },
}

/// Runs `chasm worktree`; `false` if it failed in a way chasmd reported.
pub fn run_user(paths: &ChannelPaths, command: UserWorktree) -> Result<bool> {
    match command {
        UserWorktree::Add(args) => crate::add::run(paths, args)?,
        UserWorktree::Removed { project } => {
            let project = act::project_id(paths, &project)?;
            let mut chasmd = Chasmd::connect(paths)?;
            let snapshots = match fetch(
                &mut chasmd,
                FetchReq::RemovedWorktrees {
                    project,
                    landed: false,
                },
            )? {
                Some(FetchBody::RemovedWorktrees { snapshots, .. }) => snapshots,
                Some(other) => bail!(crate::unexpected("fetch result", other)),
                None => return Ok(false),
            };
            if snapshots.is_empty() {
                eprintln!("chasm: no removed worktrees in the last 30 days");
            }
            let now_ms = chasm_core::clock::now_ms();
            for s in snapshots {
                let name = s.snapshot.trim_start_matches(SNAPSHOT_PREFIX);
                let branch = s.branch.as_deref().unwrap_or("(detached)");
                let ago = ago(now_ms - s.removed_ms);
                println!("{name}\t{branch}\t{ago}\t{}", s.path);
            }
        }
        UserWorktree::Clean {
            project,
            all,
            include,
            json,
            force,
            keep_branches,
        } => {
            let include = include
                .iter()
                .map(|r| reason(r).ok_or_else(|| anyhow::anyhow!("no reason {r:?}")))
                .collect::<Result<Vec<_>>>()?;
            let project = (!all)
                .then(|| act::project_id(paths, &project))
                .transpose()?;
            return clean(paths, project, &include, json, force, keep_branches);
        }
        UserWorktree::Merge {
            worktree,
            into,
            rebase,
            no_rebase,
            no_verify,
            keep,
            force,
            keep_branch,
            allow_processes,
            project,
        } => {
            let request = MergeArgs {
                worktree,
                into,
                rebase: match (rebase, no_rebase) {
                    (true, _) => Some(true),
                    (_, true) => Some(false),
                    _ => None,
                },
                no_verify,
                rebase_busy: force,
                project,
            };
            return merge(
                paths,
                request,
                (!keep).then_some((!keep_branch, allow_processes)),
            );
        }
        UserWorktree::Rebase {
            worktree,
            onto,
            go_on,
            project,
        } => return rebase(paths, worktree, onto, go_on, &project),
        UserWorktree::SetBase {
            rev,
            worktree,
            project,
        } => return set_base(&rev, worktree, &project),
        UserWorktree::Remove {
            worktree,
            opts,
            project,
        } => {
            let (catalog, worktree) = worktree_ref(paths, worktree.as_deref(), &project)?;
            // This process would otherwise be found working in the worktree.
            std::env::set_current_dir(&catalog.project.root)?;
            return crate::agent::remove_worktree(paths, worktree, opts);
        }
        UserWorktree::List { project, json } => return list(paths, &project, json),
        UserWorktree::Path { worktree, project } => {
            let (_, worktree) = locate(Some(&worktree), &project, true)?;
            println!("{}", worktree.path.display());
        }
        UserWorktree::Restore { snapshot, project } => {
            let project = act::project_id(paths, &project)?;
            let action = Action::RestoreWorktree { project, snapshot };
            match Chasmd::connect(paths)?.act(action)? {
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

struct MergeArgs {
    worktree: Option<String>,
    into: Option<String>,
    rebase: Option<bool>,
    no_verify: bool,
    rebase_busy: bool,
    project: PathBuf,
}

/// The worktree `name` names, by directory name, branch or path; the one
/// containing `cwd` without a name.
fn find_worktree(
    catalog: &chasm_catalog::Catalog,
    name: Option<&str>,
    cwd: &std::path::Path,
    with_main: bool,
) -> Result<chasm_catalog::Worktree> {
    let linked = &catalog.worktrees[usize::from(!with_main)..];
    let found: Vec<&chasm_catalog::Worktree> = match name {
        None => linked
            .iter()
            .filter(|w| cwd.starts_with(&w.path))
            .max_by_key(|w| w.path.as_os_str().len())
            .into_iter()
            .collect(),
        Some(name) => {
            let path = chasm_core::os::canonicalize(name).ok();
            linked
                .iter()
                .filter(|w| {
                    (with_main && name == "main" && w.path == catalog.project.root)
                        || w.path.file_name().is_some_and(|n| n == name)
                        || w.branch_name() == Some(name)
                        || path.as_ref() == Some(&w.path)
                })
                .collect()
        }
    };
    match found.as_slice() {
        [one] => Ok((*one).clone()),
        [] => bail!(match name {
            Some(name) => format!("no worktree {name}"),
            None => "the current directory is in no worktree; name one".to_owned(),
        }),
        _ => bail!("{} is ambiguous; give its path", name.unwrap_or("it")),
    }
}

/// The project's catalog and the worktree `name` names, as `find_worktree`
/// does; a path to a worktree outside the project's directory finds its
/// project.
fn locate(
    name: Option<&str>,
    project: &std::path::Path,
    with_main: bool,
) -> Result<(chasm_catalog::Catalog, chasm_catalog::Worktree)> {
    let tools = chasm_catalog::Tools::inherit();
    let cwd = chasm_core::os::canonicalize(".")?;
    let by_path = name.map(std::path::Path::new);
    let start = by_path.filter(|p| p.is_dir()).unwrap_or(project);
    let catalog = chasm_catalog::Catalog::load(&tools, start)?;
    let worktree = find_worktree(&catalog, name, &cwd, with_main)?;
    Ok((catalog, worktree))
}

/// The worktree `name` names in `project`, as chasmd knows it.
fn worktree_ref(
    paths: &ChannelPaths,
    name: Option<&str>,
    project: &std::path::Path,
) -> Result<(chasm_catalog::Catalog, WorktreeRef)> {
    let (catalog, worktree) = locate(name, project, false)?;
    let project = act::project_id(paths, &catalog.project.root)?;
    let path = worktree
        .path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("the path is not UTF-8"))?
        .to_owned();
    Ok((catalog, WorktreeRef { project, path }))
}

/// The agent session this command runs in, if any: its own turn doesn't
/// keep chasmd from rewriting its worktree.
fn caller() -> Option<SessionId> {
    crate::agent::me()
}

/// Why chasmd refused a rebase or merge. A busy agent it names is named by
/// its address, as `chasm agent` takes it, else its session ID.
fn refusal(paths: &ChannelPaths, reason: &Rejection) -> String {
    match reason {
        Rejection::Busy {
            reason,
            agent: Some(agent),
        } => {
            let name = Chasmd::connect(paths)
                .and_then(|mut chasmd| chasmd.index())
                .ok()
                .and_then(|rows| {
                    let agents = crate::agent::address::Agents::of(&rows);
                    (agents.agents.into_iter())
                        .find(|a| a.id() == agent.session)
                        .map(|a| a.address)
                })
                .unwrap_or_else(|| agent.session.to_string());
            let text = crate::fmt::busy_agent(&name, agent, reason);
            if let Some(onto) = &agent.rebase_onto {
                return format!(
                    "{text}, and merging has to rebase its branch onto {onto} under it; add \
                     --force to go ahead"
                );
            }
            match reason {
                BusyReason::Turn {} => format!("{text}; try again once its turn ends"),
                _ => text,
            }
        }
        Rejection::Busy {
            reason: BusyReason::Turn {},
            agent: None,
        } => "an agent there is working; try again once its turn ends".to_owned(),
        other => crate::fmt::rejection(other),
    }
}

/// `chasm worktree rebase`.
fn rebase(
    paths: &ChannelPaths,
    name: Option<String>,
    onto: Option<String>,
    go_on: bool,
    project: &std::path::Path,
) -> Result<bool> {
    let (_, worktree) = worktree_ref(paths, name.as_deref(), project)?;
    let mut chasmd = Chasmd::connect(paths)?;
    let action = match go_on {
        true => {
            let what = FetchReq::GitState {
                worktree: worktree.clone(),
            };
            let version = match chasmd.fetch(what)? {
                Ok(FetchBody::GitState { state, .. }) => state.version,
                Ok(other) => bail!("chasmd answered {other:?}"),
                Err(e) => bail!("cannot read the worktree: {e:?}"),
            };
            Action::Git {
                worktree,
                act: GitAct::ContinueRebase {
                    version,
                    from: caller(),
                },
            }
        }
        false => Action::RebaseWorktree {
            worktree,
            onto,
            from: caller(),
            set_aside: None,
        },
    };
    match chasmd.act(action)? {
        ActResult::Done {
            created:
                Some(Created::Rebased {
                    branch,
                    onto,
                    moved,
                    commits,
                    set_aside,
                }),
            ..
        } => {
            let branch = if branch.is_empty() { "HEAD" } else { &branch };
            match (moved, commits) {
                (false, _) => println!("already on {onto}"),
                (true, Some(n)) => {
                    println!("rebased {branch} onto {onto}: {} on top", commits_text(n))
                }
                (true, None) => println!("rebased {branch} onto {onto}"),
            }
            match set_aside.as_deref() {
                Some(Returned::Back { files }) => println!(
                    "put back the uncommitted changes in {files} file{}",
                    if *files == 1 { "" } else { "s" }
                ),
                Some(Returned::Kept { conflicts, message }) => {
                    let why = match message {
                        Some(message) => format!(": {message}"),
                        None => format!(", as they conflict in {}", conflicts.join(", ")),
                    };
                    println!(
                        "the uncommitted changes are still set aside{why}. The user can put \
                         them back from the Changes panel"
                    );
                }
                None => {}
            }
            Ok(true)
        }
        ActResult::Done { .. } => Ok(true),
        ActResult::Rejected { reason } => {
            eprintln!("chasm: not rebased: {}", refusal(paths, &reason));
            Ok(false)
        }
    }
}

/// `chasm worktree set-base`.
fn set_base(rev: &str, name: Option<String>, project: &std::path::Path) -> Result<bool> {
    let tools = chasm_catalog::Tools::inherit();
    let (catalog, worktree) = locate(name.as_deref(), project, false)?;
    let Some(branch) = worktree.branch_name() else {
        bail!("HEAD is detached; there is no branch to give a base");
    };
    let root = &catalog.project.root;
    let target =
        chasm_worktree::land::base_branch(&tools, root, rev).map_err(anyhow::Error::msg)?;
    match target {
        None => bail!(
            "{rev} isn't a local branch, or a remote's branch with a local one of its name; \
             merge and rebase would ignore it"
        ),
        Some(target) if target == branch => bail!("{branch} can't be its own base"),
        Some(_) => {}
    }
    chasm_worktree::create::set_base(&tools, root, branch, rev).map_err(anyhow::Error::msg)?;
    println!("the base of {branch} is {rev}");
    Ok(true)
}

/// `chasm worktree list`.
fn list(paths: &ChannelPaths, project: &std::path::Path, json: bool) -> Result<bool> {
    let mut tools = chasm_catalog::Tools::inherit();
    tools.worktree = crate::config::defaults(paths).unwrap_or_default();
    let catalog = chasm_catalog::Catalog::load(&tools, project)?;
    let entries = chasm_worktree::list::list(&tools, &catalog.project, &catalog.worktrees);
    for e in entries {
        if json {
            println!("{}", serde_json::to_string(&e)?);
            continue;
        }
        let branch = e.branch.as_deref().unwrap_or("(detached)");
        let base = e.base.as_deref().unwrap_or("-");
        let mut state = Vec::new();
        match (e.changed, e.untracked) {
            (Some(0), Some(0)) => {}
            (Some(c), Some(u)) => state.push(format!("dirty ({c} changed, {u} untracked)")),
            _ => state.push("unreadable".to_owned()),
        }
        if let Some(n) = e.ahead.filter(|n| *n > 0) {
            state.push(format!("{n} ahead"));
        }
        if let Some(n) = e.behind.filter(|n| *n > 0) {
            state.push(format!("{n} behind"));
        }
        let state = match state.is_empty() {
            true => "clean".to_owned(),
            false => state.join(", "),
        };
        println!("{branch}\t{base}\t{state}\t{}", e.path);
    }
    Ok(true)
}

/// `chasm worktree merge`; `remove` is whether to delete the branch and
/// whether to allow processes, if the worktree goes. `false` if it
/// stopped.
fn merge(paths: &ChannelPaths, args: MergeArgs, remove: Option<(bool, bool)>) -> Result<bool> {
    let (catalog, worktree) = worktree_ref(paths, args.worktree.as_deref(), &args.project)?;
    // Named, the target may be checked out nowhere: its ref moves alone.
    let into = args.into.or_else(|| {
        let located = catalog
            .worktrees
            .iter()
            .find(|w| w.path.to_str() == Some(worktree.path.as_str()))?;
        let mut tools = chasm_catalog::Tools::inherit();
        tools.worktree = crate::config::defaults(paths).unwrap_or_default();
        // chasmd refuses what this can't tell, and says why.
        chasm_worktree::land::merge_target(&tools, &catalog.project, located, None)
            .ok()
            .flatten()
    });
    let mut chasmd = Chasmd::connect(paths)?;
    let from = caller();
    let action = Action::MergeWorktree {
        worktree: worktree.clone(),
        wait: true,
        into,
        rebase: args.rebase,
        no_verify: args.no_verify,
        from,
        remove: remove.is_some(),
        rebase_busy: args.rebase_busy,
    };
    match chasmd.act(action)? {
        ActResult::Done {
            created:
                Some(Created::Merged {
                    branch,
                    into,
                    moved,
                    commits,
                    rebased,
                }),
            ..
        } => {
            let rebased = if rebased {
                ", rebased onto it first"
            } else {
                ""
            };
            match (moved, commits) {
                (false, _) => println!("{branch} is in {into} already"),
                (true, Some(n)) => {
                    println!("merged {branch} into {into}: {}{rebased}", commits_text(n))
                }
                (true, None) => println!("merged {branch} into {into}{rebased}"),
            }
        }
        ActResult::Done { .. } => {}
        ActResult::Rejected { reason } => {
            let why = refusal(paths, &reason);
            // For an agent asking, keeping it changes nothing.
            let keep = match reason {
                Rejection::Busy { .. } if remove.is_some() && from.is_none() => {
                    ", or merge without removing it with --keep"
                }
                _ => "",
            };
            eprintln!("chasm: not merged: {why}{keep}");
            return Ok(false);
        }
    }
    let Some((delete_branch, allow_processes)) = remove else {
        return Ok(true);
    };
    // This process would otherwise be found working in the worktree.
    std::env::set_current_dir(&catalog.project.root)?;
    remove_merged(&mut chasmd, worktree, from, delete_branch, allow_processes)
}

/// Removes the merged `worktree` as `chasm worktree remove -f` does, or has
/// chasmd do it once the agent `from`, if it works there, is done; the
/// merge it follows has happened, so a failure here is reported as one of
/// the removal.
fn remove_merged(
    chasmd: &mut Chasmd<'_>,
    worktree: WorktreeRef,
    from: Option<SessionId>,
    delete_branch: bool,
    allow_processes: bool,
) -> Result<bool> {
    let inspection = match fetch(
        chasmd,
        FetchReq::InspectWorktree {
            worktree: worktree.clone(),
        },
    )? {
        Some(FetchBody::InspectWorktree { inspection }) => inspection,
        Some(other) => bail!(crate::unexpected("fetch result", other)),
        None => return Ok(false),
    };
    if !inspection.submodules.is_empty() || !inspection.nested.is_empty() {
        let why =
            chasm_worktree::remove::unkept(&inspection.submodules, &inspection.nested).join("; ");
        eprintln!("chasm: merged, but not removed; {why}");
        return Ok(false);
    }
    let Some(token) = inspection.token else {
        eprintln!("chasm: merged, but not removed; resolve its merge conflicts first");
        return Ok(false);
    };
    let policy = chasm_protocol::RemovalPolicy::Manual { allow_processes };
    let action = match from {
        Some(from) => Action::RemoveMergedWorktree {
            worktree,
            token,
            delete_branch,
            policy,
            from,
        },
        None => Action::RemoveWorktree {
            worktree,
            token,
            delete_branch,
            policy,
        },
    };
    match chasmd.act(action)? {
        ActResult::Done {
            created: Some(Created::Removed {
                snapshot, branch, ..
            }),
            ..
        } => {
            println!("removed the worktree; restore it with: chasm worktree restore {snapshot}");
            if let RemovedBranch::NotDeleted { name, reason } = branch {
                println!("its branch {name} wasn't deleted: {reason}");
            }
            Ok(true)
        }
        ActResult::Done { .. } => {
            println!("the worktree is removed when your turn ends");
            Ok(true)
        }
        ActResult::Rejected { reason } => {
            let why = match reason {
                Rejection::WorktreeChanged { changes, .. } => {
                    format!("it changed since it was checked: {}", changes.join(", "))
                }
                Rejection::WorktreeFailed(f) => f.message,
                other => format!("{other:?}"),
            };
            eprintln!("chasm: merged, but not removed: {why}");
            if why.contains("processes") && !allow_processes {
                eprintln!(
                    "chasm: leave them running with --allow-processes, or remove the \
                     worktree again from outside it"
                );
            }
            Ok(false)
        }
    }
}

const SNAPSHOT_PREFIX: &str = "refs/chasm/removed/";

/// The reason `--include` names `name`.
fn reason(name: &str) -> Option<CleanupReason> {
    Some(match name {
        "merged" => CleanupReason::PrMerged,
        "base" => CleanupReason::NothingBeyondBase,
        "closed" => CleanupReason::PrClosed,
        "gone" => CleanupReason::RemoteGone,
        "idle" => CleanupReason::Idle,
        _ => return None,
    })
}

fn reason_name(reason: CleanupReason) -> &'static str {
    match reason {
        CleanupReason::PrMerged => "merged",
        CleanupReason::NothingBeyondBase => "base",
        CleanupReason::PrClosed => "closed",
        CleanupReason::RemoteGone => "gone",
        CleanupReason::Idle => "idle",
    }
}

/// One worktree `clean` lists, as `--json` prints it.
#[derive(serde::Serialize)]
struct Cleaned {
    #[serde(flatten)]
    candidate: CleanupCandidate,
    /// The full check's holds, else why it couldn't be checked.
    inspection: std::result::Result<Box<WorktreeInspection>, String>,
    size: Option<WorktreeSize>,
    /// What removing it did, with -f.
    #[serde(skip_serializing_if = "Option::is_none")]
    removed: Option<std::result::Result<String, String>>,
}

impl Cleaned {
    /// What holds it, or why it can't be removed.
    fn held(&self) -> Option<String> {
        let inspection = match &self.inspection {
            Ok(inspection) => inspection,
            Err(why) => return Some(format!("couldn't be checked: {why}")),
        };
        let hard: Vec<String> = (inspection.holds.iter())
            .filter(|h| h.is_hard())
            .map(Hold::label)
            .collect();
        if !hard.is_empty() {
            return Some(hard.join(", "));
        }
        // Removing it would end this command before it got to the rest.
        if holds_this_command(Path::new(&self.candidate.worktree.path)) {
            return Some("this command runs in it".into());
        }
        inspection
            .token
            .is_none()
            .then(|| "its merge conflicts can't be kept".into())
    }
}

/// Whether this process works in the worktree at `path`, or in a terminal
/// or agent of it.
fn holds_this_command(path: &Path) -> bool {
    std::env::current_dir().is_ok_and(|dir| dir.starts_with(path))
        || std::env::var_os(chasm_core::WORKTREE_ENV).is_some_and(|w| Path::new(&w) == path)
}

/// Lists the candidates of the `include`d reasons, each checked in full
/// and sized; with `force`, removes the ones nothing holds, one at a time.
fn clean(
    paths: &ChannelPaths,
    project: Option<chasm_protocol::ProjectId>,
    include: &[CleanupReason],
    json: bool,
    force: bool,
    keep_branches: bool,
) -> Result<bool> {
    let mut chasmd = Chasmd::connect(paths)?;
    let (rows, failed) = match fetch(&mut chasmd, FetchReq::CleanupCandidates { project })? {
        Some(FetchBody::CleanupCandidates { rows, failed }) => (rows, failed),
        Some(other) => bail!(crate::unexpected("fetch result", other)),
        None => return Ok(false),
    };
    for (project, why) in &failed {
        eprintln!("chasm: {}: worktrees couldn't be listed: {why}", project.0);
    }
    let mut ok = failed.is_empty();
    let rows: Vec<CleanupCandidate> = rows
        .into_iter()
        .filter(|r| r.reasons.iter().any(|reason| include.contains(reason)))
        .collect();
    if rows.is_empty() && failed.is_empty() && !json {
        eprintln!("chasm: nothing to clean up");
    }
    for candidate in rows {
        // Each request has its own deadline: one slow worktree doesn't
        // stop the rest.
        let worktree = candidate.worktree.clone();
        let inspection = match chasmd.fetch(FetchReq::InspectWorktree { worktree }) {
            Ok(Ok(FetchBody::InspectWorktree { inspection })) => Ok(inspection),
            Ok(Ok(other)) => Err(format!("unexpected fetch result {other:?}")),
            Ok(Err(e)) => Err(format!("{e:?}")),
            Err(e) => Err(e.to_string()),
        };
        let worktree = candidate.worktree.clone();
        let size = match chasmd.fetch(FetchReq::WorktreeSize {
            worktree,
            fresh: false,
        }) {
            Ok(Ok(FetchBody::WorktreeSize { size })) => Some(size),
            _ => None,
        };
        let mut row = Cleaned {
            candidate,
            inspection,
            size,
            removed: None,
        };
        let held = row.held();
        if force && held.is_none() {
            let removed = remove(&mut chasmd, &row, keep_branches);
            ok &= removed.is_ok();
            row.removed = Some(removed);
        }
        if json {
            println!("{}", serde_json::to_string(&row)?);
        } else {
            print_row(&row, held.as_deref());
        }
    }
    Ok(ok)
}

/// Removes `row`'s worktree with the cleanup policy, its branch too if
/// merged unless `keep_branches`; what it did, or why it didn't.
fn remove(
    chasmd: &mut Chasmd<'_>,
    row: &Cleaned,
    keep_branches: bool,
) -> std::result::Result<String, String> {
    let Ok(inspection) = &row.inspection else {
        return Err("not checked".into());
    };
    let Some(token) = inspection.token.clone() else {
        return Err("no token".into());
    };
    // By the check whose token it removes with, not the listing's.
    let merged = (inspection.merge.as_ref()).is_some_and(|m| m.merged_at_head());
    let action = Action::RemoveWorktree {
        worktree: row.candidate.worktree.clone(),
        token,
        delete_branch: merged && !keep_branches,
        policy: chasm_protocol::RemovalPolicy::Cleanup {},
    };
    let id = chasm_client::new_action_id();
    let result = match chasmd.act_with_id(id, action) {
        Ok(result) => result,
        Err(e) => {
            chasmd.discard(id);
            return Err(format!("not known to be removed: {e}"));
        }
    };
    match result {
        ActResult::Done { created, .. } => Ok(match created {
            Some(Created::Removed {
                branch: RemovedBranch::Deleted { name, .. },
                ..
            }) => format!("removed, branch {name} deleted"),
            Some(Created::Removed {
                branch: RemovedBranch::NotDeleted { name, reason },
                ..
            }) => format!("removed, branch {name} kept: {reason}"),
            _ => "removed".into(),
        }),
        ActResult::Rejected {
            reason: Rejection::WorktreeChanged { changes, .. },
        } => Err(format!(
            "kept, changed since checked: {}",
            changes.join(", ")
        )),
        ActResult::Rejected {
            reason: Rejection::WorktreeFailed(f),
        } => Err(format!("not removed: {}", f.message)),
        ActResult::Rejected { reason } => Err(format!("not removed: {reason:?}")),
    }
}

/// "merged\tfix/login\t412 MB\t/path", then what holds it or what
/// removing it did.
fn print_row(row: &Cleaned, held: Option<&str>) {
    let c = &row.candidate;
    let reasons: Vec<&str> = c.reasons.iter().map(|r| reason_name(*r)).collect();
    let size = match &row.size {
        Some(s) => format!("{}{}", mb(s.bytes), if s.partial { "+" } else { "" }),
        None => "?".into(),
    };
    let branch = c.branch.as_deref().unwrap_or("(detached)");
    println!(
        "{}\t{branch}\t{size}\t{}",
        reasons.join(","),
        c.worktree.path
    );
    match (&row.removed, held) {
        (Some(Ok(done)), _) => println!("  {done}"),
        (Some(Err(why)), _) => println!("  {why}"),
        (None, Some(held)) => println!("  held: {held}"),
        (None, None) => {}
    }
}

/// Bytes in decimal megabytes, or gigabytes from 1000 MB.
fn mb(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb < 1. {
        "<1 MB".into()
    } else if mb < 999.5 {
        format!("{} MB", mb.round())
    } else {
        format!("{:.1} GB", mb / 1e3)
    }
}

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
            let mut chasmd = Chasmd::connect(paths)?;
            let Some(body) = fetch(&mut chasmd, FetchReq::InspectWorktree { worktree })? else {
                return Ok(false);
            };
            println!("{}", serde_json::to_string_pretty(&body)?);
        }
        Worktree::Removed { project } => {
            let project = act::project_id(paths, &project)?;
            let mut chasmd = Chasmd::connect(paths)?;
            match fetch(
                &mut chasmd,
                FetchReq::RemovedWorktrees {
                    project,
                    landed: false,
                },
            )? {
                Some(FetchBody::RemovedWorktrees { snapshots, .. }) => {
                    for snapshot in snapshots {
                        println!("{}", serde_json::to_string(&snapshot)?);
                    }
                }
                Some(other) => bail!(crate::unexpected("fetch result", other)),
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
            let mut chasmd = Chasmd::connect(paths)?;
            let inspection = match fetch(
                &mut chasmd,
                FetchReq::InspectWorktree {
                    worktree: worktree.clone(),
                },
            )? {
                Some(FetchBody::InspectWorktree { inspection }) => inspection,
                Some(other) => bail!(crate::unexpected("fetch result", other)),
                None => return Ok(false),
            };
            eprintln!("{}", serde_json::to_string_pretty(&inspection)?);
            if !inspection.submodules.is_empty() || !inspection.nested.is_empty() {
                let why =
                    chasm_worktree::remove::unkept(&inspection.submodules, &inspection.nested)
                        .join("; ");
                eprintln!("chasm: not removed; {why}");
                return Ok(false);
            }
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
            return chasmd.send(chasm_client::new_action_id(), action);
        }
    }
    Ok(true)
}

/// The fetch's answer; `None`, reported, if there is no such worktree or
/// project.
fn fetch(chasmd: &mut Chasmd<'_>, what: FetchReq) -> Result<Option<FetchBody>> {
    match chasmd.fetch(what)? {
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
        Err(FetchError::Unsupported {}) => bail!("chasmd doesn't support that request"),
        Err(FetchError::InvalidInput { message }) => bail!("{message}"),
    }
}

/// `n` commits, as a count.
fn commits_text(n: u64) -> String {
    match n {
        1 => "1 commit".to_owned(),
        n => format!("{n} commits"),
    }
}
