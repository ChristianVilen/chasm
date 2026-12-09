//! A worktree's branch merged into its base branch, by fast-forward, after
//! a rebase if asked, and after the config's `pre_merge` hooks.

use std::ffi::OsString;
use std::path::Path;

use chasm_catalog::{Project, Tools, Worktree};

use crate::hooks::{self, StepCtx, StepError};
use crate::{create, git, inspect, merge};

pub struct LandRequest<'a> {
    /// The worktree whose branch is merged.
    pub worktree: &'a Worktree,
    /// The branch it goes into; its recorded base, else the main branch.
    pub into: Option<&'a str>,
    /// Rebase it onto that branch first, so a diverged branch can land.
    pub rebase: bool,
    /// Skip the `pre_merge` hooks.
    pub no_verify: bool,
}

/// What a merge did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Landed {
    pub branch: String,
    pub target: String,
    /// The target's commit before and after; equal if the branch was in it
    /// already.
    pub before: String,
    pub after: String,
    /// Whether the branch was rebased onto the target first.
    pub rebased: bool,
}

fn fail(message: impl Into<String>) -> StepError {
    StepError::failed(message)
}

/// Merges the request's branch into its target. Nothing moves unless every
/// check, the rebase and the hooks pass; the target branch advances
/// last, from the commit the checks saw.
pub fn land(
    project: &Project,
    request: &LandRequest<'_>,
    ctx: &mut StepCtx<'_>,
) -> Result<Landed, StepError> {
    let tools = ctx.tools;
    let w = request.worktree;
    let dir = &w.path;
    if dir == &project.root {
        return Err(fail("that is the project's main worktree"));
    }
    if w.bare || w.prunable.is_some() {
        return Err(fail("that worktree is bare or its directory is gone"));
    }
    let branch = w
        .branch_name()
        .ok_or_else(|| fail("HEAD is detached; there is no branch to merge"))?
        .to_owned();
    let config = create::config(tools, project, dir).map_err(fail)?;
    let target = target_branch(tools, project, &config, &branch, request.into).map_err(fail)?;
    if target == branch {
        return Err(fail(format!("{branch} is its own base; give --into")));
    }
    let worktrees =
        chasm_catalog::list_worktrees(tools, project).map_err(|e| fail(e.to_string()))?;
    let target_dir = worktrees
        .iter()
        .find(|t| t.branch_name() == Some(target.as_str()))
        .map(|t| t.path.clone());

    ensure_clean(tools, dir, &branch, "it").map_err(fail)?;

    let tip = |name: &str| -> Result<String, StepError> {
        git::commit(tools, &project.root, &format!("refs/heads/{name}"))
            .map_err(fail)?
            .ok_or_else(|| fail(format!("no commit on {name}")))
    };
    let ancestor = |a: &str, b: &str| -> Result<bool, StepError> {
        let by = std::time::Instant::now() + std::time::Duration::from_secs(60);
        merge::is_ancestor(tools, &project.root, a, b, by)
            .ok_or_else(|| fail("git couldn't tell how the two branches relate"))
    };
    let before = tip(&target)?;
    let source = tip(&branch)?;
    if ancestor(&source, &before)? {
        return Ok(Landed {
            branch,
            target,
            after: before.clone(),
            before,
            rebased: false,
        });
    }
    if let Some(t) = &target_dir {
        ensure_clean(tools, t, &target, &format!("{target}'s worktree")).map_err(fail)?;
    }
    let fast_forwards = ancestor(&before, &source)?;
    if !fast_forwards && !request.rebase {
        return Err(fail(format!(
            "{target} has commits {branch} lacks; rebase {branch} onto it, or pass --rebase"
        )));
    }

    let mut rebased = false;
    if !fast_forwards {
        (ctx.on_line)(&format!("rebasing {branch} onto {target}"));
        git::run_leased(tools, dir, ["rebase", "--end-of-options", target.as_str()]).map_err(
            |e| {
                fail(format!(
                    "{e}\nthe rebase stopped in {}; resolve it and run `git rebase --continue`, \
                 or `git rebase --abort`, then merge again",
                    dir.display()
                ))
            },
        )?;
        rebased = true;
    }

    if !request.no_verify {
        let cwd = match config.rel_dir.as_os_str().is_empty() {
            true => dir.clone(),
            false => dir.join(&config.rel_dir),
        };
        let cwd = if cwd.is_dir() { cwd } else { dir.clone() };
        let handle = dir.file_name().map(OsString::from).unwrap_or_default();
        let vars = [
            ("WM_HANDLE", handle.clone()),
            ("WORKMUX_HANDLE", handle),
            ("WM_WORKTREE_PATH", dir.clone().into_os_string()),
            ("WM_PROJECT_ROOT", project.root.clone().into_os_string()),
            ("WM_CONFIG_DIR", cwd.clone().into_os_string()),
            ("WM_BRANCH", OsString::from(&branch)),
            ("WM_TARGET_BRANCH", OsString::from(&target)),
        ];
        for command in &config.pre_merge {
            hooks::run(&config.hook_shell, command, &cwd, &vars, ctx)?;
        }
        // A hook that edits tracked files would have them left out.
        ensure_clean(tools, dir, &branch, "it")
            .map_err(|e| fail(format!("a pre_merge hook left it changed: {e}")))?;
    }

    let after = tip(&branch)?;
    // A hook may have moved the branch off the commit checked, or the
    // target's worktree may have switched branches meanwhile.
    if !ancestor(&before, &after)? || tip(&target)? != before {
        return Err(fail(format!(
            "{target} or {branch} moved while merging; run it again"
        )));
    }
    if let Some(t) = &target_dir {
        let on = git::maybe(tools, t, ["symbolic-ref", "--quiet", "HEAD"]).map_err(fail)?;
        if on.as_deref() != Some(format!("refs/heads/{target}").as_str()) {
            return Err(fail(format!(
                "{target} is no longer checked out in {}",
                t.display()
            )));
        }
    }
    advance(
        tools,
        project,
        &target,
        target_dir.as_deref(),
        &before,
        &after,
        &branch,
    )
    .map_err(fail)?;
    Ok(Landed {
        branch,
        target,
        before,
        after,
        rebased,
    })
}

/// `into`, else the branch the worktree was created from when that is a
/// local branch (or `origin/<local branch>`), else the main branch.
fn target_branch(
    tools: &Tools,
    project: &Project,
    config: &crate::config::Config,
    branch: &str,
    into: Option<&str>,
) -> Result<String, String> {
    let root = &project.root;
    if let Some(into) = into {
        return match git::branch_exists(tools, root, into)? {
            true => Ok(into.to_owned()),
            false => Err(format!("no local branch {into}")),
        };
    }
    let local = |name: &str| git::branch_exists(tools, root, name);
    let key = format!("branch.{branch}.workmux-base");
    if let Some(base) = git::maybe(tools, root, ["config", "--local", "--get", key.as_str()])? {
        if local(&base)? {
            return Ok(base);
        }
        let remote_branch = git::commit(tools, root, &format!("refs/remotes/{base}"))?
            .and(base.split_once('/').map(|(_, b)| b));
        if let Some(name) = remote_branch
            && local(name)?
        {
            return Ok(name.to_owned());
        }
    }
    let main = create::main_branch(tools, root, config)?;
    match local(&main)? {
        true => Ok(main),
        false => Err(format!(
            "the main branch {main} isn't a local branch; give --into"
        )),
    }
}

/// Fails unless `dir` has no uncommitted changes to tracked files, no
/// conflicts and no operation under way.
fn ensure_clean(tools: &Tools, dir: &Path, branch: &str, what: &str) -> Result<(), String> {
    let light = inspect::light(tools, dir, Some(branch), None, false)?;
    let mut dirty = light.changed;
    dirty.extend(light.conflicted);
    if !dirty.is_empty() {
        return Err(format!(
            "{what} has uncommitted changes ({}); commit them first",
            dirty.join(", ")
        ));
    }
    for marker in [
        "rebase-merge",
        "rebase-apply",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
    ] {
        let path = git::text(tools, dir, ["rev-parse", "--git-path", marker])?;
        let path = Path::new(&path);
        let path = if path.is_absolute() {
            path.to_owned()
        } else {
            dir.join(path)
        };
        if path.exists() {
            return Err(format!("{what} has a {marker} operation in progress"));
        }
    }
    Ok(())
}

/// Moves `target` from `before` to `after`, in its worktree if it has one.
fn advance(
    tools: &Tools,
    project: &Project,
    target: &str,
    target_dir: Option<&Path>,
    before: &str,
    after: &str,
    branch: &str,
) -> Result<(), String> {
    match target_dir {
        Some(dir) => git::run_leased(
            tools,
            dir,
            ["merge", "--ff-only", "--end-of-options", after],
        ),
        None => {
            let reference = format!("refs/heads/{target}");
            let message = format!("chasm worktree merge: fast-forward {target} to {branch}");
            git::run(
                tools,
                &project.root,
                [
                    "update-ref",
                    "-m",
                    message.as_str(),
                    reference.as_str(),
                    after,
                    before,
                ],
            )
        }
    }
    .map(|_| ())
}
