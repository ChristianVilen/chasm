//! Scratch worktree and git operations for batched merge trains.
//!
//! A merge train builds its stacked commits on a detached HEAD in a stable
//! sibling scratch worktree (never mutating any member's branch ref or
//! checkout while verifying), runs `pre_merge` hooks once on the combined
//! tip, and only after everything is verified fast-forwards the target and
//! syncs each member's worktree to its exact landed commit.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chasm_catalog::{MERGE_TRAIN_LOCK, Project, Tools};

use crate::config::Config;
use crate::hooks::{self, StepCtx, StepError};
use crate::land::{self, Merged, Progress};
use crate::{git, merge};

const COMPARE: Duration = Duration::from_secs(60);

fn fail(message: impl Into<String>) -> StepError {
    StepError::failed(message)
}

fn fnv1a_32(text: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in text.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Deterministic, filesystem-safe slug for `target`.
fn target_slug(target: &str) -> String {
    if !target.is_empty()
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return target.to_owned();
    }
    format!(
        "{}-{:08x}",
        crate::config::slugify(target),
        fnv1a_32(target)
    )
}

/// Stable path for a project+target merge-train scratch worktree.
///
/// Placed as a direct sibling of `project.root` so remote check routers that
/// mirror checkouts under the repository's parent directory stay within their
/// mirror root and reuse a warm remote build cache across trains.
pub fn scratch_path(project: &Project, target: &str) -> PathBuf {
    let slug = target_slug(target);
    let repo = project
        .root
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("repo");
    match project.root.parent() {
        Some(parent) => parent.join(format!(".{repo}-merge-train-{slug}")),
        None => project.git_dir.join(format!("chasm-merge-train-{slug}")),
    }
}

/// Removes a scratch worktree (even if locked or partially deleted) and prunes
/// git's worktree registry.
pub fn remove_scratch_path(tools: &Tools, project: &Project, path: &Path) {
    let _ = git::run(
        tools,
        &project.root,
        ["worktree".as_ref(), "unlock".as_ref(), path.as_os_str()],
    );
    let _ = git::run(
        tools,
        &project.root,
        [
            "worktree".as_ref(),
            "remove".as_ref(),
            "--force".as_ref(),
            "--force".as_ref(),
            path.as_os_str(),
        ],
    );
    if path.exists() {
        let _ = std::fs::remove_dir_all(path);
    }
    let _ = git::run(tools, &project.root, ["worktree", "prune"]);
}

/// Removes any stale merge-train scratch worktrees left behind by an earlier
/// interrupted chasmd process. Checks `<git_dir>/worktrees/*/locked` first so
/// clean startups run no git subprocesses.
pub fn prune_stale(tools: &Tools, project: &Project) -> Result<(), String> {
    let dir = project.git_dir.join("worktrees");
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let has_stale = entries.flatten().any(|entry| {
        std::fs::read_to_string(entry.path().join("locked"))
            .is_ok_and(|text| text.trim() == MERGE_TRAIN_LOCK)
    });
    if !has_stale {
        return Ok(());
    }
    let out = git::run(
        tools,
        &project.root,
        ["worktree", "list", "--porcelain", "-z"],
    )
    .map_err(String::from)?;
    let listed = chasm_catalog::parse_worktree_list(&out).map_err(|e| e.to_string())?;
    for w in listed {
        if w.locked.as_deref() == Some(MERGE_TRAIN_LOCK) {
            remove_scratch_path(tools, project, &w.path);
        }
    }
    Ok(())
}

/// An active detached scratch worktree used to stack and verify a merge train.
/// Removed automatically on drop.
pub struct ScratchWorktree {
    path: PathBuf,
    project: Project,
    tools: Tools,
    removed: bool,
}

/// Outcome of replaying one member branch onto the current stack tip in a
/// [`ScratchWorktree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayOutcome {
    /// Replayed cleanly onto the stack, producing `oid`.
    Ok { oid: String, rebased: bool },
    /// Replaying conflicted in `conflicts`; the scratch rebase was aborted.
    Conflict(Vec<String>),
}

/// Outcome of running `pre_merge` hooks in a [`ScratchWorktree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookOutcome {
    /// All hooks passed, working tree is clean, and `HEAD` did not move.
    Passed,
    /// Hooks passed, but moved `HEAD` (e.g. a hook committed); callers must
    /// fall back to merging one branch at a time.
    MovedHead,
}

impl ScratchWorktree {
    /// Creates a fresh locked detached scratch worktree at `commit` and
    /// applies the configured `files.copy` / `files.symlink` entries.
    pub fn create(
        project: &Project,
        target: &str,
        commit: &str,
        config: &Config,
        ctx: &mut StepCtx<'_>,
    ) -> Result<Self, StepError> {
        let path = scratch_path(project, target);
        remove_scratch_path(ctx.tools, project, &path);
        git::run_leased(
            ctx.tools,
            &project.root,
            [
                "worktree".as_ref(),
                "add".as_ref(),
                "--detach".as_ref(),
                "--quiet".as_ref(),
                path.as_os_str(),
                commit.as_ref(),
            ],
        )
        .map_err(fail)?;
        let scratch = Self {
            path,
            project: project.clone(),
            tools: ctx.tools.clone(),
            removed: false,
        };
        git::run(
            ctx.tools,
            &project.root,
            [
                "worktree".as_ref(),
                "lock".as_ref(),
                "--reason".as_ref(),
                MERGE_TRAIN_LOCK.as_ref(),
                scratch.path.as_os_str(),
            ],
        )
        .map_err(fail)?;
        crate::create::apply_files(
            &scratch.path,
            &project.root,
            &project.git_dir,
            &config.rel_dir,
            &config.files,
            ctx,
        )?;
        Ok(scratch)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Resets the scratch worktree's detached `HEAD` and tracked files to
    /// `commit`, aborting any stopped rebase first.
    pub fn reset(&self, tools: &Tools, commit: &str) -> Result<(), StepError> {
        if land::stopped_rebase(tools, &self.path).is_some() {
            let _ = git::run_leased(tools, &self.path, ["rebase", "--abort"]);
        }
        git::run_leased(
            tools,
            &self.path,
            [
                "checkout",
                "--detach",
                "--force",
                "--quiet",
                "--end-of-options",
                commit,
            ],
        )
        .map_err(fail)?;
        Ok(())
    }

    /// Replays `member_oid`'s commits onto `cur` (starting from `target_tip`
    /// for `is_first`) on detached `HEAD`, never touching any branch ref.
    #[allow(clippy::too_many_arguments)]
    pub fn replay(
        &self,
        tools: &Tools,
        project: &Project,
        target: &str,
        target_tip: &str,
        cur: &str,
        member_oid: &str,
        is_first: bool,
    ) -> Result<ReplayOutcome, StepError> {
        let by = Instant::now() + COMPARE;
        if is_first
            && merge::is_ancestor(tools, &project.root, target_tip, member_oid, by) == Some(true)
        {
            self.reset(tools, member_oid)?;
            return Ok(ReplayOutcome::Ok {
                oid: member_oid.to_owned(),
                rebased: false,
            });
        }
        let not_own = land::not_own(tools, &self.path, target).map_err(fail)?;
        let from = land::replay_from(tools, &self.path, member_oid, target_tip, &not_own)?;
        self.reset(tools, member_oid)?;
        let upstream = match (&from, is_first) {
            (Some(from), _) => Some(from.as_str()),
            (None, true) => None,
            (None, false) => Some(target_tip),
        };
        let stopped_before = land::stopped_rebase(tools, &self.path).is_some();
        if let Err(e) = land::rebase_onto(tools, &self.path, cur, upstream, None) {
            if let Some(conflicts) =
                land::stopped_rebase(tools, &self.path).filter(|_| !stopped_before)
            {
                let _ = git::run_leased(tools, &self.path, ["rebase", "--abort"]);
                if !conflicts.is_empty() {
                    return Ok(ReplayOutcome::Conflict(conflicts));
                }
            }
            return Err(e);
        }
        let oid = git::commit(tools, &self.path, "HEAD")
            .map_err(fail)?
            .ok_or_else(|| fail("HEAD names no commit after rebase"))?;
        Ok(ReplayOutcome::Ok {
            rebased: oid != member_oid,
            oid,
        })
    }

    /// Runs `config.pre_merge` in the scratch worktree for `branches`.
    pub fn run_hooks(
        &self,
        config: &Config,
        project: &Project,
        target: &str,
        branches: &[&str],
        ctx: &mut StepCtx<'_>,
        progress: &mut dyn FnMut(Progress<'_>),
    ) -> Result<HookOutcome, StepError> {
        let checked = git::commit(ctx.tools, &self.path, "HEAD")
            .map_err(fail)?
            .ok_or_else(|| fail("HEAD names no commit"))?;
        let cwd = match config.rel_dir.as_os_str().is_empty() {
            true => self.path.clone(),
            false => self.path.join(&config.rel_dir),
        };
        crate::config::checked(&self.path, &config.rel_dir).map_err(fail)?;
        let handle = self
            .path
            .file_name()
            .map(OsString::from)
            .unwrap_or_default();
        let tip_branch = branches.last().copied().unwrap_or_default();
        let joined = branches.join(" ");
        let vars = [
            ("CHASM_HANDLE", handle),
            ("CHASM_WORKTREE", self.path.as_os_str().to_owned()),
            ("CHASM_PROJECT_ROOT", project.root.clone().into_os_string()),
            ("CHASM_CONFIG_DIR", cwd.clone().into_os_string()),
            ("CHASM_BRANCH", OsString::from(tip_branch)),
            ("CHASM_TARGET_BRANCH", OsString::from(target)),
            ("CHASM_MERGE_BRANCHES", OsString::from(joined)),
        ];
        for (at, command) in config.pre_merge.iter().enumerate() {
            ctx.check_stop()?;
            progress(Progress::Hook {
                command: hooks::label(command),
                index: at + 1,
                count: config.pre_merge.len(),
            });
            hooks::run(&config.hook_shell, command, &cwd, &vars, ctx)?;
            progress(Progress::HookPassed);
        }
        land::ensure_clean(ctx.tools, &self.path, None, "the merge check")
            .map_err(|e| fail(format!("it changed while its pre_merge hooks ran: {e}")))?;
        let after = git::commit(ctx.tools, &self.path, "HEAD")
            .map_err(fail)?
            .ok_or_else(|| fail("HEAD names no commit"))?;
        if after != checked {
            return Ok(HookOutcome::MovedHead);
        }
        Ok(HookOutcome::Passed)
    }

    pub fn remove(mut self) {
        self.removed = true;
        remove_scratch_path(&self.tools, &self.project, &self.path);
    }
}

impl Drop for ScratchWorktree {
    fn drop(&mut self) {
        if !self.removed {
            remove_scratch_path(&self.tools, &self.project, &self.path);
        }
    }
}

/// Fast-forwards `target` from `before` to `after` (updating its checkout if
/// `target_dir` is checked out).
pub fn advance_target(
    tools: &Tools,
    project: &Project,
    target: &str,
    target_dir: Option<&Path>,
    before: &str,
    after: &str,
    label: &str,
) -> Result<(), String> {
    land::advance(tools, project, target, target_dir, before, after, label)
}

/// Syncs a member's checked-out branch and working tree to its exact landed
/// commit `landed_oid` after `target` has already advanced, preserving
/// untracked and ignored files.
pub fn sync_worktree(
    tools: &Tools,
    dir: &Path,
    branch: &str,
    orig_oid: &str,
    landed_oid: &str,
) -> Result<(), String> {
    if orig_oid == landed_oid {
        return Ok(());
    }
    land::ensure_on(tools, dir, branch)?;
    git::run_leased(
        tools,
        dir,
        [
            "reset",
            "--merge",
            "--quiet",
            "--end-of-options",
            landed_oid,
        ],
    )
    .map(|_| ())
    .map_err(String::from)
}

/// Reads the current commit OID of local branch `branch`.
pub fn branch_tip(tools: &Tools, project: &Project, branch: &str) -> Result<String, String> {
    git::commit(tools, &project.root, &format!("refs/heads/{branch}"))
        .map_err(String::from)?
        .ok_or_else(|| format!("no commit on {branch}"))
}

/// Whether `a` is an ancestor of `b`.
pub fn is_ancestor(tools: &Tools, project: &Project, a: &str, b: &str) -> Result<bool, String> {
    let by = Instant::now() + COMPARE;
    merge::is_ancestor(tools, &project.root, a, b, by)
        .ok_or_else(|| "git couldn't tell how the two branches relate".to_owned())
}

/// Builds the [`Merged`] summary for one member of a landed merge train.
#[allow(clippy::too_many_arguments)]
pub fn member_merged(
    tools: &Tools,
    project: &Project,
    dir: &Path,
    branch: &str,
    into: &str,
    prev_tip: &str,
    landed_oid: &str,
    rebased: bool,
) -> Merged {
    let theirs = land::theirs(tools, dir, into).ok().flatten();
    let theirs_slice = theirs.as_slice();
    let commits = land::commits_beyond(tools, &project.root, prev_tip, landed_oid, theirs_slice);
    let mut log = vec!["log", "--reverse", "--format=%s", landed_oid];
    log.extend(["--not", prev_tip]);
    log.extend(theirs_slice.iter().map(String::as_str));
    let subjects = git::maybe(tools, &project.root, log)
        .ok()
        .flatten()
        .map(|log| log.lines().map(str::to_owned).collect())
        .unwrap_or_default();
    Merged {
        moved: prev_tip != landed_oid,
        branch: branch.to_owned(),
        into: into.to_owned(),
        commits,
        rebased,
        head: landed_oid.to_owned(),
        subjects,
    }
}
