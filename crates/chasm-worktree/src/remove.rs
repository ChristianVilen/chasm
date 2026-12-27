//! Removing a worktree the user saw inspected.
//!
//! The steps: inspect again and compare with the token shown, refusing a
//! locked worktree or one with no commit; snapshot what that inspection
//! found; run `pre_remove`; check that what is left is in the snapshot
//! and no process started in it; `git worktree remove`; delete the
//! branch if asked and it still points where it did;
//! clear workmux's `workmux.worktree.<handle>` config. A change since the
//! inspection stops it before anything is deleted, with what changed and
//! a new inspection to show. The checkout's and the branch's outcomes are
//! reported apart.
//!
//! Between the last check and git deleting the files, a process outside
//! chasm can still write in the worktree; git offers no way to delete a
//! directory only if it is unchanged.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use chasm_catalog::{Project, Tools};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::create;
use crate::git;
use crate::hooks::{self, StepCtx, StepError};
use crate::inspect::{self, Inspection, Token};
use crate::snapshot::{self, Snapshot};
use crate::trash;
use crate::turn;

/// The change a removal reports when merge conflicts appeared.
pub const CONFLICTED: &str = "it has merge conflicts";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoveStep {
    /// Inspect again and compare with the token.
    Check,
    Snapshot,
    /// The user waived this failed hook for this removal only.
    SkippedHook {
        index: usize,
    },
    Hook {
        index: usize,
        command: String,
    },
    /// Check, just before deleting, that what is left is in the snapshot
    /// and no process started in it.
    Recheck,
    /// `git worktree remove`.
    Checkout,
    /// Delete the branch, when asked.
    Branch,
}

impl RemoveStep {
    pub fn label(&self) -> String {
        match self {
            RemoveStep::Check => "Check for changes".into(),
            RemoveStep::SkippedHook { index } => format!("Skipped pre-remove hook {}", index + 1),
            RemoveStep::Snapshot => "Snapshot".into(),
            RemoveStep::Hook { command, .. } => crate::create::Step::Hook {
                index: 0,
                command: command.clone(),
            }
            .label(),
            RemoveStep::Recheck => "Check again".into(),
            RemoveStep::Checkout => "Remove worktree".into(),
            RemoveStep::Branch => "Delete branch".into(),
        }
    }
}

/// In [`RemovePlan::protected`], protects every branch: which must be
/// kept couldn't be told. Not a branch name git allows.
pub const ANY_BRANCH: &str = "*";

/// A removal, resolved before it starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovePlan {
    pub main_root: PathBuf,
    pub git_dir: PathBuf,
    pub path: PathBuf,
    pub handle: String,
    pub delete_branch: bool,
    /// The main branch, which is never deleted.
    pub main_branch: Option<String>,
    pub hook_shell: Vec<String>,
    pub steps: Vec<RemoveStep>,
    /// Every process must be read: a scan that couldn't read one is a
    /// change, as for a removal no one looks at.
    #[serde(default)]
    pub complete_scan: bool,
    /// Why it is removed, for its snapshot.
    #[serde(default)]
    pub why: snapshot::Provenance,
    /// Branches never deleted, each with why: the default branches, bases
    /// of open pull requests; [`ANY_BRANCH`] for every branch.
    #[serde(default)]
    pub protected: Vec<(String, String)>,
}

/// What a scan that couldn't read every process is, as a change.
pub const SCAN_INCOMPLETE: &str = "some processes couldn't be checked";

/// What processes that aren't chasm's are, as a change.
pub const OTHERS_RUN: &str = "processes chasm didn't start are running in it";

/// What process `pid`, new since the worktree was shown, is as a change.
pub fn process_started(pid: i32) -> String {
    format!("process {pid} started in it")
}

/// Whether `change` is only of processes working in the worktree, which
/// end by themselves, as [`process_started`] and [`OTHERS_RUN`] say it.
pub fn of_processes(change: &str) -> bool {
    change == OTHERS_RUN
        || (change.strip_prefix("process "))
            .and_then(|rest| rest.strip_suffix(" started in it"))
            .is_some_and(|pid| pid.parse::<i32>().is_ok())
}

/// The branch's outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BranchOutcome {
    /// Not asked to delete it, or HEAD was detached.
    Kept,
    Deleted {
        name: String,
    },
    /// Not deleted, for `reason`.
    NotDeleted {
        name: String,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removed {
    pub snapshot: Snapshot,
    pub branch: BranchOutcome,
    /// Clearing workmux's config for the worktree failed, for this reason.
    pub config_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoveError {
    /// The worktree changed since the token was made: nothing was
    /// deleted. The snapshot, if one was taken, stays.
    Changed {
        changes: Vec<String>,
        inspection: Box<Inspection>,
        snapshot: Option<Box<Snapshot>>,
    },
    /// Step `step` failed; the worktree stays. The snapshot stays only
    /// if the worktree no longer matches it, as after a hook that changed
    /// files before it failed.
    Failed {
        step: usize,
        error: StepError,
        snapshot: Option<Box<Snapshot>>,
    },
}

/// Plans removing `path`, a worktree of `project`, with the `pre_remove`
/// hooks of the main worktree's config, as creating one reads it. The
/// worktree's own config isn't read: on a pull request's branch it is the
/// contributor's.
pub fn plan(
    tools: &Tools,
    project: &Project,
    path: &Path,
    delete_branch: bool,
) -> Result<RemovePlan, String> {
    let path =
        chasm_core::os::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if path == project.root {
        return Err("the main worktree can't be removed".into());
    }
    let scope = crate::config::scope(&path)?.unwrap_or_default();
    let config: Config = crate::config::scoped(&project.root, &scope, &tools.worktree)?.config();
    let mut steps = vec![RemoveStep::Check, RemoveStep::Snapshot];
    steps.extend(
        config
            .pre_remove
            .iter()
            .enumerate()
            .map(|(index, command)| RemoveStep::Hook {
                index,
                command: command.clone(),
            }),
    );
    steps.push(RemoveStep::Recheck);
    steps.push(RemoveStep::Checkout);
    if delete_branch {
        steps.push(RemoveStep::Branch);
    }
    Ok(RemovePlan {
        main_root: project.root.clone(),
        git_dir: project.git_dir.clone(),
        handle: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        path,
        delete_branch,
        main_branch: create::main_branch(tools, &project.root, &config).ok(),
        hook_shell: config.hook_shell,
        steps,
        complete_scan: false,
        why: snapshot::Provenance::default(),
        protected: Vec::new(),
    })
}

impl RemovePlan {
    fn project(&self) -> Project {
        Project {
            git_dir: self.git_dir.clone(),
            root: self.main_root.clone(),
        }
    }

    /// Runs the removal if the worktree still matches `token`, calling
    /// `on_step` as each step starts. `found` is the worktree as just
    /// inspected, if nothing of chasm's ran in it to be stopped since; it is
    /// inspected without. What changes after is found by the last check.
    pub fn run(
        &self,
        token: &Token,
        found: Option<Inspection>,
        now_ms: i64,
        ctx: &mut StepCtx<'_>,
        on_step: &mut dyn FnMut(usize),
    ) -> Result<Removed, RemoveError> {
        let tools = ctx.tools;
        match self.steps_run(token, found, now_ms, ctx, on_step) {
            Err(RemoveError::Failed {
                step,
                error,
                snapshot: Some(kept),
            }) if self.matches(tools, &kept) => {
                // Nothing is lost that the worktree, still there, doesn't
                // hold; kept, the snapshot would show as removed.
                let turn = turn::take(&self.git_dir);
                let deleted = snapshot::delete(tools, &self.main_root, &kept);
                drop(turn);
                let snapshot = match deleted {
                    Ok(()) => None,
                    Err(e) => {
                        (ctx.on_line)(&format!("deleting the snapshot failed: {e}"));
                        Some(kept)
                    }
                };
                Err(RemoveError::Failed {
                    step,
                    error,
                    snapshot,
                })
            }
            other => other,
        }
    }

    /// Deletes the snapshots a removal of this plan that started at
    /// `since_ms` and didn't finish took, if the worktree still matches
    /// them: nothing is lost that it doesn't hold, and kept, they would
    /// show as removed. Returns the refs deleted.
    pub fn forget_unremoved(&self, tools: &Tools, since_ms: i64) -> Result<Vec<String>, String> {
        let mut deleted = Vec::new();
        for kept in snapshot::list(tools, &self.main_root)? {
            if self.took(&kept, since_ms) && self.matches(tools, &kept) {
                snapshot::delete(tools, &self.main_root, &kept)?;
                deleted.push(kept.reference);
            }
        }
        Ok(deleted)
    }

    /// Whether `kept` may be the snapshot of a run of this plan that
    /// started at `since_ms`.
    pub fn took(&self, kept: &Snapshot, since_ms: i64) -> bool {
        kept.reference.starts_with(snapshot::PREFIX)
            && kept.path == self.path
            && kept.removed_ms >= since_ms
    }

    /// Whether the worktree is as `kept` holds it, on the same branch.
    fn matches(&self, tools: &Tools, kept: &Snapshot) -> bool {
        let now = inspect::inspect(tools, &self.project(), &self.path);
        now.ok().and_then(|now| now.token).is_some_and(|now| {
            now.head == kept.head
                && now.branch == kept.branch
                && now.work_tree == kept.work_tree
                && now.index_tree == kept.index_tree
        })
    }

    fn steps_run(
        &self,
        token: &Token,
        mut found: Option<Inspection>,
        now_ms: i64,
        ctx: &mut StepCtx<'_>,
        on_step: &mut dyn FnMut(usize),
    ) -> Result<Removed, RemoveError> {
        let tools = ctx.tools;
        let project = self.project();
        let mut inspection: Option<Inspection> = None;
        let mut snapshot: Option<Snapshot> = None;
        let mut branch = BranchOutcome::Kept;
        let mut config_error = None;
        // Whether the last check found only the lock removal takes off.
        let mut unlock = false;
        for (index, step) in self.steps.iter().enumerate() {
            on_step(index);
            let failed = |error: StepError, snapshot: &Option<Snapshot>| RemoveError::Failed {
                step: index,
                error,
                snapshot: snapshot.clone().map(Box::new),
            };
            match step {
                RemoveStep::Check => {
                    let now = match found.take() {
                        Some(found) => found,
                        None => inspect::inspect(tools, &project, &self.path)
                            .map_err(|e| failed(StepError::failed(e), &None))?,
                    };
                    let mut changes = match &now.token {
                        Some(now) => token.changes(now),
                        None => unkept(&now.submodules, &now.nested),
                    };
                    if self.complete_scan && !now.processes_complete {
                        changes.push(SCAN_INCOMPLETE.to_owned());
                    }
                    if !changes.is_empty() {
                        return Err(RemoveError::Changed {
                            changes,
                            inspection: Box::new(now),
                            snapshot: None,
                        });
                    }
                    // Checked before any hook runs, as git would refuse
                    // only at the end. The lock a checkout that never
                    // finished left goes with it.
                    if let Some(reason) = now.locked.as_ref().filter(|_| !now.unlocks()) {
                        let why = if reason.is_empty() {
                            String::new()
                        } else {
                            format!(": {reason}")
                        };
                        return Err(failed(
                            StepError::failed(format!("it is locked{why}; unlock it first")),
                            &None,
                        ));
                    }
                    // A snapshot without a commit couldn't be restored.
                    if now.head.is_none() {
                        return Err(failed(
                            StepError::failed("it has no commit yet, so it couldn't be restored"),
                            &None,
                        ));
                    }
                    unlock = now.unlocks();
                    inspection = Some(now);
                }
                RemoveStep::Snapshot => {
                    let found = inspection.as_ref().expect("checked first");
                    let taken = snapshot::take(tools, &self.main_root, found, &self.why, now_ms)
                        .map_err(|e| failed(StepError::failed(e), &None))?;
                    (ctx.on_line)(&format!("kept as {}", taken.reference));
                    snapshot = Some(taken);
                }
                RemoveStep::SkippedHook { .. } => continue,
                RemoveStep::Hook { command, .. } => {
                    let vars = [
                        ("CHASM_HANDLE", OsString::from(&self.handle)),
                        ("CHASM_WORKTREE", self.path.clone().into_os_string()),
                        (
                            "CHASM_PROJECT_ROOT",
                            self.main_root.clone().into_os_string(),
                        ),
                    ];
                    hooks::run(&self.hook_shell, command, &self.path, &vars, ctx)
                        .map_err(|e| failed(e, &snapshot))?;
                }
                RemoveStep::Recheck => {
                    let kept = snapshot.as_ref().expect("taken before the hooks");
                    let now = inspect::inspect(tools, &project, &self.path)
                        .map_err(|e| failed(StepError::failed(e), &snapshot))?;
                    let Some(now_token) = now.token.clone() else {
                        return Err(RemoveError::Changed {
                            changes: unkept(&now.submodules, &now.nested),
                            inspection: Box::new(now),
                            snapshot: snapshot.map(Box::new),
                        });
                    };
                    let mut changes = Vec::new();
                    if self.complete_scan && !now.processes_complete {
                        changes.push(SCAN_INCOMPLETE.to_owned());
                    }
                    if now.locked.is_some() && !now.unlocks() {
                        changes.push("it was locked".to_owned());
                    }
                    unlock = now.unlocks();
                    if now_token.head != kept.head
                        || now.branch != inspection.as_ref().and_then(|i| i.branch.clone())
                    {
                        changes.push("HEAD moved since the snapshot".to_owned());
                    }
                    for process in &now_token.processes {
                        if !token.processes.contains(process) {
                            changes.push(process_started(process.0));
                        }
                    }
                    // The snapshot keeps no ignored file: one a hook made
                    // would be lost unshown.
                    let shown: std::collections::HashSet<&String> = token.ignored.iter().collect();
                    for path in &now_token.ignored {
                        if !shown.contains(path) {
                            changes.push(format!("ignored {path} appeared"));
                        }
                    }
                    let ok = inspect::covered(
                        tools,
                        &self.path,
                        &[&now_token.work_tree, &now_token.index_tree],
                        &[&kept.work_tree, &kept.index_tree],
                    )
                    .map_err(|e| failed(StepError::failed(e), &snapshot))?;
                    for (ok, what) in ok.into_iter().zip(["files", "the index"]) {
                        if !ok {
                            changes
                                .push(format!("{what} changed to what the snapshot doesn't have"));
                        }
                    }
                    if !changes.is_empty() {
                        return Err(RemoveError::Changed {
                            changes,
                            inspection: Box::new(now),
                            snapshot: snapshot.map(Box::new),
                        });
                    }
                }
                RemoveStep::Checkout => {
                    // Everything in it is in the snapshot. Set aside for
                    // deleting in the background, it is gone at once;
                    // where it can't be, as on another volume, git
                    // deletes it.
                    let turn = turn::take(&self.git_dir);
                    let discarded =
                        trash::discard(&self.git_dir, &self.path, &self.handle, now_ms, unlock);
                    // git deleting it in place takes as long as it has files.
                    drop(turn);
                    if let Err(e) = &discarded {
                        (ctx.on_line)(&format!("deleting it in place: {e}"));
                    }
                    // Everything git would refuse to delete is in the
                    // snapshot, hence --force; a locked worktree still
                    // needs unlocking.
                    let removed = if discarded.is_ok() {
                        Ok(Vec::new())
                    } else {
                        // Twice for a lock removal takes off.
                        let mut args: Vec<&std::ffi::OsStr> =
                            vec!["worktree".as_ref(), "remove".as_ref(), "--force".as_ref()];
                        if unlock {
                            args.push("--force".as_ref());
                        }
                        args.push(self.path.as_os_str());
                        git::run_leased(tools, &self.main_root, args)
                    };
                    let _turn = turn::take(&self.git_dir);
                    if let Err(e) = removed {
                        let gone = !self.path.exists();
                        if !gone {
                            return Err(failed(StepError::failed(e), &snapshot));
                        }
                        (ctx.on_line)(&format!("{e}; the directory is gone"));
                        let _ = git::run(tools, &self.main_root, ["worktree", "prune"]);
                    }
                    (ctx.on_line)(&format!("removed {}", self.path.display()));
                    // workmux's record of the worktree; none is fine.
                    let section = format!("workmux.worktree.{}", self.handle);
                    match git::maybe(
                        tools,
                        &self.main_root,
                        [
                            "config",
                            "--local",
                            "--get-regexp",
                            &format!("^{}\\.", regex_escape(&section)),
                        ],
                    ) {
                        Ok(Some(_)) => {
                            if let Err(e) = git::run(
                                tools,
                                &self.main_root,
                                ["config", "--local", "--remove-section", &section],
                            ) {
                                config_error = Some(e.into());
                            }
                        }
                        Ok(None) => {}
                        Err(e) => config_error = Some(e.into()),
                    }
                }
                RemoveStep::Branch => {
                    let found = inspection.as_ref().expect("checked first");
                    let _turn = turn::take(&self.git_dir);
                    branch = self.delete_branch(tools, found);
                    if let BranchOutcome::NotDeleted { reason, .. } = &branch {
                        (ctx.on_line)(&format!("branch kept: {reason}"));
                    }
                }
            }
        }
        Ok(Removed {
            snapshot: snapshot.expect("taken"),
            branch,
            config_error,
        })
    }

    /// Deletes the inspected branch if it still points where it did and
    /// isn't the main branch; git refuses one checked out elsewhere.
    fn delete_branch(&self, tools: &Tools, found: &Inspection) -> BranchOutcome {
        let Some(name) = found.branch.clone() else {
            return BranchOutcome::Kept;
        };
        let not = |reason: String| BranchOutcome::NotDeleted {
            name: name.clone(),
            reason,
        };
        if self.main_branch.as_deref() == Some(name.as_str()) {
            return not("it is the main branch".into());
        }
        if let Some((_, why)) = (self.protected.iter()).find(|(b, _)| *b == name || b == ANY_BRANCH)
        {
            return not(why.clone());
        }
        let Some(head) = &found.head else {
            return not("it had no commit".into());
        };
        let reference = format!("refs/heads/{name}");
        match chasm_catalog::list_worktrees(tools, &self.project()) {
            Ok(worktrees)
                if worktrees
                    .iter()
                    .any(|w| w.branch_name() == Some(name.as_str())) =>
            {
                return not("another worktree has it checked out".into());
            }
            Ok(_) => {}
            Err(e) => return not(e.to_string()),
        }
        // Deleted only if it still points at the inspected commit, which
        // the snapshot keeps.
        if let Err(e) = git::run(
            tools,
            &self.main_root,
            ["update-ref", "-d", &reference, head],
        ) {
            let now = git::maybe(
                tools,
                &self.main_root,
                ["rev-parse", "--verify", "--quiet", &reference],
            );
            return match now {
                Ok(Some(now)) if now != *head => not("it moved since the inspection".into()),
                Ok(None) => not("it no longer exists".into()),
                _ => not(e.into()),
            };
        }
        // Its config, the record of its base among it, goes too.
        let _ = git::run(
            tools,
            &self.main_root,
            [
                "config",
                "--local",
                "--remove-section",
                &format!("branch.{name}"),
            ],
        );
        let _ = git::run(
            tools,
            &self.main_root,
            [
                "config",
                "--local",
                "--unset-all",
                &crate::create::push_upstream_key(&name),
                &format!("^{}$", regex_escape(crate::create::PUSH_UPSTREAM)),
            ],
        );
        BranchOutcome::Deleted { name }
    }
}

/// Unlocks `path`, a worktree of `project`, if git has it locked.
pub fn unlock(tools: &Tools, project: &Project, path: &Path) -> Result<(), String> {
    let path =
        chasm_core::os::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let listed = chasm_catalog::list_worktrees(tools, project).map_err(|e| e.to_string())?;
    let found = listed
        .iter()
        .find(|w| w.path == path)
        .ok_or_else(|| format!("{} isn't a worktree of {}", path.display(), project.name()))?;
    if found.locked.is_none() {
        return Ok(());
    }
    git::run_leased(
        tools,
        &project.root,
        ["worktree".as_ref(), "unlock".as_ref(), path.as_os_str()],
    )
    .map(drop)
    .map_err(String::from)
}

/// Why the `paths` of dirty submodules stop a removal, with what to do.
pub fn submodules_unkept(paths: &[String]) -> String {
    let (noun, verb) = match paths.len() {
        1 => ("submodule", "has"),
        _ => ("submodules", "have"),
    };
    format!(
        "{noun} {} {verb} changes a snapshot can't keep; commit or discard them first",
        paths.join(", ")
    )
}

/// Why the `paths` of git repositories nothing tracks stop a removal.
pub fn nested_unkept(paths: &[String]) -> String {
    let (noun, verb) = match paths.len() {
        1 => ("repository", "isn't"),
        _ => ("repositories", "aren't"),
    };
    format!(
        "nested git {noun} {} {verb} tracked, and a snapshot can't keep its files; move {} out or add {} as a submodule first",
        paths.join(", "),
        if paths.len() == 1 { "it" } else { "them" },
        if paths.len() == 1 { "it" } else { "them" },
    )
}

/// What keeps an inspection with dirty `submodules` or `nested`
/// repositories from having a token, as changes: those, else merge
/// conflicts.
pub fn unkept(submodules: &[String], nested: &[String]) -> Vec<String> {
    let mut why = Vec::new();
    if !submodules.is_empty() {
        why.push(submodules_unkept(submodules));
    }
    if !nested.is_empty() {
        why.push(nested_unkept(nested));
    }
    if why.is_empty() {
        why.push(CONFLICTED.to_owned());
    }
    why
}

fn regex_escape(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let special = "\\.^$|()[]{}*+?".contains(c);
            special.then_some('\\').into_iter().chain([c])
        })
        .collect()
}
