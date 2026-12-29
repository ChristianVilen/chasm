//! A worktree's branch merged into its base branch, by fast-forward, after
//! a rebase if needed, and after the config's `pre_merge` hooks.
//!
//! A branch can start from the remote's copy of its base while the local
//! base is behind. The remote's commits in it aren't its own: a merge that
//! fast-forwards brings the base up to them, without counting them, and a
//! rebase onto a base that went another way leaves them out.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chasm_catalog::{Project, Target, Tools, Worktree, upstream};
use chasm_core::text::is_hex_oid;

use crate::hooks::{self, StepCtx, StepError};
use crate::{create, git, history, inspect, merge};

/// How long git may take to compare commits.
const COMPARE: Duration = Duration::from_secs(60);

pub struct LandRequest<'a> {
    /// The worktree whose branch is merged.
    pub worktree: &'a Worktree,
    /// The branch it goes into; its recorded base, else the main branch. A
    /// branch started from a commit that isn't part of main has to name one.
    pub into: Option<&'a str>,
    /// Rebase it onto that branch when it lacks some of its commits, again
    /// if that branch moves while checking it; false refuses such a branch.
    /// None follows worktree.rebase, which defaults to true.
    pub rebase: Option<bool>,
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
    /// The commit of the remote's copy of the target, if that had commits
    /// the target lacked.
    pub theirs: Option<String>,
}

/// Asks whether agents, other than the one that asked for the merge, work in
/// the worktree now.
pub type AtWork<'a> = dyn FnMut() -> Result<bool, String> + 'a;

/// Why [`PreparedLand::execute`] stopped.
enum Stopped {
    /// The branch needs a rebase, which would be under an agent at work.
    AgentAtWork,
    Failed(StepError),
}

impl From<StepError> for Stopped {
    fn from(e: StepError) -> Self {
        Self::Failed(e)
    }
}

/// What a running [`merge`] reports besides its output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress<'a> {
    /// The branch was rebased onto the target.
    Rebased,
    /// Hook `index` of `count`, from 1, starts.
    Hook {
        command: &'a str,
        index: usize,
        count: usize,
    },
    /// The hook that ran passed.
    HookPassed,
}

fn fail(message: impl Into<String>) -> StepError {
    StepError::failed(message)
}

/// Whether an implicit target branch must currently be checked out.
enum CheckoutPolicy {
    AllowUnchecked,
    RequireImplicitTarget,
}

/// Validated inputs and target resolution shared by [`land`] and [`merge`],
/// avoiding redundant config loading and `git worktree list` calls.
struct PreparedLand {
    dir: PathBuf,
    branch: String,
    target: String,
    target_dir: Option<PathBuf>,
    config: crate::config::Config,
    rebase: bool,
    no_verify: bool,
}

impl PreparedLand {
    fn prepare(
        tools: &Tools,
        project: &Project,
        request: &LandRequest<'_>,
        checkout_policy: CheckoutPolicy,
    ) -> Result<Self, StepError> {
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
        let config = crate::config::landing(tools, dir).map_err(fail)?;
        let rebase = request.rebase.unwrap_or(config.rebase);
        let target = target_branch(tools, project, &config, &branch, request.into, "--into")
            .map_err(fail)?;
        if target == branch {
            return Err(fail(format!("{branch} is its own base; give --into")));
        }
        let worktrees =
            chasm_catalog::list_worktrees(tools, project).map_err(|e| fail(e.to_string()))?;
        let target_dir = worktrees
            .iter()
            .find(|t| t.branch_name() == Some(target.as_str()))
            .map(|t| t.path.clone());
        let require_target_checkout =
            matches!(checkout_policy, CheckoutPolicy::RequireImplicitTarget)
                && request.into.is_none();
        if require_target_checkout && target_dir.is_none() {
            let on = worktrees
                .iter()
                .find(|t| t.path == project.root)
                .and_then(|t| t.branch_name())
                .map_or_else(|| "a detached HEAD".to_owned(), |b| b.to_owned());
            return Err(fail(format!(
                "{target} isn't checked out: the main checkout is on {on}; switch it to {target} first"
            )));
        }
        Ok(Self {
            dir: dir.clone(),
            branch,
            target,
            target_dir,
            config,
            rebase,
            no_verify: request.no_verify,
        })
    }

    /// Rebases under an agent `at_work` only if `rebase_busy`.
    fn execute(
        self,
        project: &Project,
        rebase_busy: bool,
        ctx: &mut StepCtx<'_>,
        progress: &mut dyn FnMut(Progress<'_>),
        at_work: &mut AtWork<'_>,
    ) -> Result<Landed, Stopped> {
        let tools = ctx.tools;
        let Self {
            dir,
            branch,
            target,
            target_dir,
            mut config,
            rebase,
            no_verify,
        } = self;
        let dir = dir.as_path();

        ensure_clean(tools, dir, Some(&branch), "it").map_err(fail)?;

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
        let mut rebased = false;
        let mut attempt = 0;
        let mut target_moved = false;
        let (before, after) = loop {
            ctx.check_stop()?;
            // The rebase and the hooks work on what is checked out.
            ensure_on(tools, dir, &branch).map_err(fail)?;
            let before = tip(&target)?;
            let source = tip(&branch)?;
            if ancestor(&source, &before)? {
                return Ok(Landed {
                    branch,
                    target,
                    after: before.clone(),
                    before,
                    rebased,
                    theirs: None,
                });
            }
            if let Some(t) = &target_dir {
                ensure_clean(tools, t, Some(&target), &format!("{target}'s worktree"))
                    .map_err(fail)?;
            }
            if !ancestor(&before, &source)? {
                if !rebase {
                    return Err(fail(format!(
                        "{target} has commits {branch} lacks; rebase {branch} onto it, or \
                         use --rebase instead of --no-rebase"
                    ))
                    .into());
                }
                if !rebase_busy && at_work().map_err(fail)? {
                    return Err(Stopped::AgentAtWork);
                }
                if attempt == 0 {
                    (ctx.on_line)(&format!("rebasing {branch} onto {target}"));
                }
                let not_own = not_own(tools, dir, &target).map_err(fail)?;
                let from = replay_from(tools, dir, &source, &before, &not_own)?;
                let then = Some("then merge again");
                rebase_onto(tools, dir, &before, from.as_deref(), then)?;
                if target_moved {
                    let short = before.get(..7).unwrap_or(&before);
                    (ctx.on_line)(&format!(
                        "{target} moved; rebased onto {short}, checking again"
                    ));
                }
                config = crate::config::landing(tools, dir).map_err(fail)?;
                rebased = true;
                progress(Progress::Rebased);
            }
            let checked = tip(&branch)?;
            let worked = at_work().map_err(fail)?;
            if !no_verify {
                pre_merge(&config, project, dir, &branch, &target, ctx, progress)?;
            }
            let after = tip(&branch)?;
            // An agent's commit landed on the branch behind the hooks' back.
            // Without one at work, it was a hook that committed.
            if after != checked && (worked || at_work().map_err(fail)?) {
                attempt += 1;
                if attempt > RETRIES {
                    return Err(fail(format!(
                        "an agent kept committing to {branch} while it was checked; run it again"
                    ))
                    .into());
                }
                (ctx.on_line)(&format!("{branch} has new commits, checking again"));
                target_moved = false;
                continue;
            }
            // A hook may have moved the branch off the commit checked.
            if !ancestor(&before, &after)? {
                return Err(fail(format!("{branch} moved while merging; run it again")).into());
            }
            if tip(&target)? == before {
                break (before, after);
            }
            attempt += 1;
            target_moved = true;
            if !rebase || attempt > RETRIES {
                return Err(fail(format!("{target} moved while merging; run it again")).into());
            }
        };
        if let Some(t) = &target_dir {
            ensure_on(tools, t, &target).map_err(fail)?;
            ensure_clean(tools, t, Some(&target), &format!("{target}'s worktree")).map_err(fail)?;
        }
        let theirs = theirs(tools, dir, &target).map_err(fail)?;
        if let Some(theirs) = &theirs
            && let Some(more) = commits_beyond(tools, dir, &before, theirs, &[])
            && ancestor(theirs, &after)?
        {
            let s = if more == 1 { "" } else { "s" };
            (ctx.on_line)(&format!(
                "{target} also gets the {more} commit{s} of its remote branch it was behind by"
            ));
        }
        // The last look at `stop`: from here the merge completes.
        ctx.check_stop()?;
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
            theirs,
        })
    }
}

/// Merges the request's branch into its target. Nothing moves unless every
/// check, the rebase and the hooks pass; the target branch advances
/// last, from the commit the checks saw. A target that moves meanwhile has
/// the branch rebased onto it and checked again, up to [`RETRIES`] times.
pub fn land(
    project: &Project,
    request: &LandRequest<'_>,
    ctx: &mut StepCtx<'_>,
) -> Result<Landed, StepError> {
    PreparedLand::prepare(ctx.tools, project, request, CheckoutPolicy::AllowUnchecked)?
        .execute(project, true, ctx, &mut |_| {}, &mut || Ok(false))
        .map_err(|stopped| match stopped {
            Stopped::Failed(e) => e,
            Stopped::AgentAtWork => unreachable!("it may rebase under agents"),
        })
}

/// How often [`land`] checks the branch again because it or its target
/// moved meanwhile.
const RETRIES: u32 = 3;

/// Runs the `pre_merge` hooks in the worktree at `dir`, which must stay
/// clean.
fn pre_merge(
    config: &crate::config::Config,
    project: &Project,
    dir: &Path,
    branch: &str,
    target: &str,
    ctx: &mut StepCtx<'_>,
    progress: &mut dyn FnMut(Progress<'_>),
) -> Result<(), StepError> {
    let cwd = match config.rel_dir.as_os_str().is_empty() {
        true => dir.to_owned(),
        false => dir.join(&config.rel_dir),
    };
    crate::config::checked(dir, &config.rel_dir).map_err(fail)?;
    let handle = dir.file_name().map(OsString::from).unwrap_or_default();
    let vars = [
        ("CHASM_HANDLE", handle),
        ("CHASM_WORKTREE", dir.as_os_str().to_owned()),
        ("CHASM_PROJECT_ROOT", project.root.clone().into_os_string()),
        ("CHASM_CONFIG_DIR", cwd.clone().into_os_string()),
        ("CHASM_BRANCH", OsString::from(branch)),
        ("CHASM_TARGET_BRANCH", OsString::from(target)),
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
    ensure_on(ctx.tools, dir, branch).map_err(fail)?;
    // What is edited but not committed would be left out.
    ensure_clean(ctx.tools, dir, Some(branch), "it")
        .map_err(|e| fail(format!("it changed while its pre_merge hooks ran: {e}")))
}

/// What [`merge`] merges, and how.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MergeOptions<'a> {
    /// The branch to merge into; the worktree's base by default, which must
    /// be checked out.
    pub into: Option<&'a str>,
    /// As [`LandRequest::rebase`].
    pub rebase: Option<bool>,
    /// Skip the `pre_merge` hooks.
    pub no_verify: bool,
    /// Rebase the branch even while an agent works in the worktree.
    pub rebase_busy: bool,
}

/// What [`merge`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged {
    pub branch: String,
    pub into: String,
    /// Whether `into` moved: false when it had every commit of the branch
    /// already.
    pub moved: bool,
    /// The commits of the branch's own that `into` gained, if git counted
    /// them: not those of the remote's copy of `into`.
    pub commits: Option<u64>,
    /// Whether the branch was rebased onto `into` first.
    pub rebased: bool,
    /// `into`'s commit after the merge.
    pub head: String,
    /// The subject lines of those commits, oldest first, if git listed
    /// them.
    pub subjects: Vec<String>,
}

/// Why [`merge`] merged nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeRefused {
    /// The rebase onto `into` conflicts in `conflicts`; it was aborted, so
    /// `into` didn't move, nor the branch unless an earlier rebase onto a
    /// since-moved `into` went cleanly.
    Conflict {
        into: String,
        conflicts: Vec<String>,
    },
    /// The branch must be rebased onto `into` while an agent works in the
    /// worktree, which [`MergeOptions::rebase_busy`] would allow. `into`
    /// didn't move, nor the branch unless an earlier rebase onto a
    /// since-moved `into` went cleanly.
    AgentAtWork {
        into: String,
    },
    Failed(StepError),
}

impl From<StepError> for MergeRefused {
    fn from(e: StepError) -> Self {
        Self::Failed(e)
    }
}

/// Merges the worktree's branch into `options.into`, else its base, as
/// [`land`] does. Refuses a base checked out nowhere (the main checkout on
/// another branch) unless `options.into` names it. A rebase that conflicts
/// is aborted, leaving both branches as they were. A branch `into` has
/// already is merged, without moving it. `progress` hears of its steps.
///
/// `at_work` is asked right before each rebase, which it refuses unless
/// `options.rebase_busy`. Commits an agent at work adds while the hooks run
/// are checked by the hooks again before they land.
///
/// Setting `ctx.stop` before `into` moves cancels the merge, which fails as
/// [`FailKind::Stopped`](crate::FailKind::Stopped): a running hook is
/// stopped, but a running `git rebase` ends first, as one killed could
/// leave files of `into` in the worktree. The branch may then be rebased.
pub fn merge(
    project: &Project,
    worktree: &Worktree,
    options: &MergeOptions<'_>,
    ctx: &mut StepCtx<'_>,
    progress: &mut dyn FnMut(Progress<'_>),
    at_work: &mut AtWork<'_>,
) -> Result<Merged, MergeRefused> {
    let request = LandRequest {
        worktree,
        into: options.into,
        rebase: options.rebase,
        no_verify: options.no_verify,
    };
    let prepared = PreparedLand::prepare(
        ctx.tools,
        project,
        &request,
        CheckoutPolicy::RequireImplicitTarget,
    )?;
    let tools = ctx.tools;
    let dir = &worktree.path;
    let into = prepared.target.clone();
    let stopped_before = stopped_rebase(tools, dir).is_some();
    let landed = match prepared.execute(project, options.rebase_busy, ctx, progress, at_work) {
        Ok(landed) => landed,
        Err(Stopped::AgentAtWork) => return Err(MergeRefused::AgentAtWork { into }),
        Err(Stopped::Failed(e)) => {
            let Some(conflicts) = stopped_rebase(tools, dir).filter(|_| !stopped_before) else {
                return Err(e.into());
            };
            git::run_leased(tools, dir, ["rebase", "--abort"]).map_err(|abort| {
                fail(format!(
                    "the rebase onto {into} stopped, and aborting it failed: {abort}; \
                     run `git rebase --abort` in {}",
                    dir.display()
                ))
            })?;
            ctx.check_stop()?;
            // Stopped by something else than a conflict, such as git
            // lacking an identity to commit with: git's error, without the
            // advice on finishing the rebase just aborted.
            if conflicts.is_empty() {
                let git = e.message.split("\nthe rebase stopped in ").next();
                return Err(fail(format!(
                    "the rebase onto {into} failed, so {into} didn't move: {}",
                    git.unwrap_or_default()
                ))
                .into());
            }
            return Err(MergeRefused::Conflict { into, conflicts });
        }
    };
    let theirs = landed.theirs.as_slice();
    let commits = commits_beyond(tools, &project.root, &landed.before, &landed.after, theirs);
    let mut log = vec!["log", "--reverse", "--format=%s", &landed.after];
    log.extend(["--not", &landed.before]);
    log.extend(theirs.iter().map(String::as_str));
    let subjects = git::maybe(tools, &project.root, log)
        .ok()
        .flatten()
        .map(|log| log.lines().map(str::to_owned).collect())
        .unwrap_or_default();
    Ok(Merged {
        moved: landed.before != landed.after,
        branch: landed.branch,
        into: landed.target,
        commits,
        rebased: landed.rebased,
        head: landed.after,
        subjects,
    })
}

/// Resolves the merge target for `branch`: `into`, else a recorded
/// `chasm-parent-branch` (strict local ref, failing instead of falling back
/// to `main` if vanished), else the recorded base (`chasm-base`, or
/// `workmux-base`) when it resolves to a local branch, else the main branch.
/// Fails for a branch started from a commit that isn't part of main, whose
/// commits before its own nobody asked to land; `flag` names a target.
pub(crate) fn target_branch(
    tools: &Tools,
    project: &Project,
    config: &crate::config::Config,
    branch: &str,
    into: Option<&str>,
    flag: &str,
) -> Result<String, String> {
    let target = Targets::single(tools, project).branch(config, branch, into, None)?;
    destination(target, branch, flag)
}

/// The branch that merging or rebasing `branch` goes to.
fn destination(target: Target, branch: &str, flag: &str) -> Result<String, String> {
    match target {
        Target::Branch(name) => Ok(name),
        Target::Commit {
            name, main, oid, ..
        } => {
            let why = match oid {
                Some(_) => format!("which isn't part of {main}"),
                None => "which is no longer in the repository".to_owned(),
            };
            Err(format!(
                "{branch} started from commit {name}, {why}; name a branch with {flag}, or \
                 change the worktree's base to one"
            ))
        }
    }
}

/// Target lookups for one refresh of one project's worktrees. Only the
/// repository's answers are shared. Each checkout reads its own config.
pub struct Targets<'a> {
    tools: &'a Tools,
    project: &'a Project,
    recorded: Option<HashMap<String, String>>,
    parents: Option<HashMap<String, String>>,
    bases: HashMap<String, StandsFor>,
    mains: HashMap<Option<String>, String>,
    /// By main branch, [`upstream::not_own`].
    theirs: HashMap<String, Vec<String>>,
    /// By recorded base and main branch.
    commits: HashMap<(String, String), Option<Target>>,
}

/// What a recorded base stands for.
#[derive(Clone)]
enum StandsFor {
    Branch(String),
    /// A remote's branch without a local one of its name.
    Remote,
    /// A commit, a tag or nothing there is.
    Other,
}

impl<'a> Targets<'a> {
    fn single(tools: &'a Tools, project: &'a Project) -> Self {
        Self {
            tools,
            project,
            recorded: None,
            parents: None,
            bases: HashMap::new(),
            mains: HashMap::new(),
            theirs: HashMap::new(),
            commits: HashMap::new(),
        }
    }

    /// Read all recorded bases together. If the read fails or exceeds
    /// its limit, ask for individual keys as in a single lookup.
    pub fn read(tools: &'a Tools, project: &'a Project, deadline: Instant) -> Self {
        let (recorded, parents) = recorded_bases(tools, &project.root, deadline)
            .map_or((None, None), |(r, p)| (Some(r), Some(p)));
        Self {
            recorded,
            parents,
            ..Self::single(tools, project)
        }
    }

    fn branch(
        &mut self,
        config: &crate::config::Config,
        branch: &str,
        into: Option<&str>,
        deadline: Option<Instant>,
    ) -> Result<Target, String> {
        let root = &self.project.root;
        let tools = self.tools;
        if let Some(into) = into {
            return match git::branch_exists_by(tools, root, into, deadline)? {
                true => Ok(Target::Branch(into.to_owned())),
                false => Err(format!("no local branch {into}")),
            };
        }
        let parent = match &self.parents {
            Some(parents) => parents.get(branch).cloned(),
            None => git::maybe_by(
                tools,
                root,
                [
                    "config",
                    "--local",
                    "--get",
                    &format!("branch.{branch}.chasm-parent-branch"),
                ],
                deadline,
            )?,
        };
        if let Some(parent) = parent {
            return match git::branch_exists_by(tools, root, &parent, deadline)? {
                true => Ok(Target::Branch(parent)),
                false => Err(format!(
                    "recorded parent branch {parent} for {branch} no longer exists; \
                     restore it or give --into explicitly"
                )),
            };
        }
        let base = match &self.recorded {
            Some(bases) => bases.get(branch).cloned(),
            None => {
                let get = |name: &str| {
                    let key = format!("branch.{branch}.{name}");
                    git::maybe_by(tools, root, ["config", "--local", "--get", &key], deadline)
                };
                match get(create::BASE_KEY)? {
                    Some(base) => Some(base),
                    None => get(create::WORKMUX_BASE_KEY)?,
                }
            }
        };
        let mut other = None;
        if let Some(base) = base {
            let stands_for = match self.bases.get(&base) {
                Some(known) => known.clone(),
                None => {
                    let found = stands_for(tools, root, &base, deadline)?;
                    self.bases.insert(base.clone(), found.clone());
                    found
                }
            };
            match stands_for {
                StandsFor::Branch(name) => return Ok(Target::Branch(name)),
                StandsFor::Remote => {}
                StandsFor::Other => other = Some(base),
            }
        }
        let main = self.main(config, deadline)?;
        let commit = match other {
            Some(base) => self.commit(base, &main, deadline)?,
            None => None,
        };
        Ok(commit.unwrap_or(Target::Branch(main)))
    }

    fn main(
        &mut self,
        config: &crate::config::Config,
        deadline: Option<Instant>,
    ) -> Result<String, String> {
        if let Some(main) = self.mains.get(&config.main_branch) {
            return Ok(main.clone());
        }
        let root = &self.project.root;
        let main = create::main_branch_by(self.tools, root, config, deadline)?;
        if !git::branch_exists_by(self.tools, root, &main, deadline)? {
            return Err(format!(
                "the main branch {main} isn't a local branch; give --into"
            ));
        }
        self.mains.insert(config.main_branch.clone(), main.clone());
        Ok(main)
    }

    /// The commit that recorded base `base` names, unless branch `main`
    /// has that, or something else whose commits aren't a branch's own.
    fn commit(
        &mut self,
        base: String,
        main: &str,
        deadline: Option<Instant>,
    ) -> Result<Option<Target>, String> {
        let key = (base, main.to_owned());
        if let Some(known) = self.commits.get(&key) {
            return Ok(known.clone());
        }
        let (tools, root) = (self.tools, &self.project.root);
        let theirs = match self.theirs.get(main) {
            Some(known) => known.clone(),
            None => {
                let by = deadline.unwrap_or_else(|| Instant::now() + COMPARE);
                let found = upstream::not_own(tools, root, main, by)?;
                self.theirs.insert(main.to_owned(), found.clone());
                found
            }
        };
        let base = &key.0;
        // A name there no longer is may have been a branch's, but a hash
        // was always a commit's.
        let hash = base.len() >= SHORT && base.bytes().all(|b| b.is_ascii_hexdigit());
        let (branch, rev) = (format!("refs/heads/{main}"), format!("{base}^{{commit}}"));
        let mut args = vec!["rev-list", "--max-count=1"];
        args.extend((!hash).then_some("--ignore-missing"));
        args.extend(["--not", &branch]);
        args.extend(theirs.iter().map(String::as_str));
        // The second `--not` ends the first.
        args.extend(["--not", "--end-of-options", &rev, "--"]);
        let short = |oid: &str| oid.get(..SHORT).unwrap_or(oid).to_owned();
        let of = |oid: Option<String>, name: String| Target::Commit {
            oid,
            name,
            main: main.to_owned(),
            theirs: theirs.clone(),
        };
        let found = match git::text_by(tools, root, args, deadline) {
            Ok(oid) if is_hex_oid(&oid) => Some(of(Some(oid.clone()), short(&oid))),
            Ok(_) => None,
            Err(_) if hash && git::commit_by(tools, root, base, deadline)?.is_none() => {
                Some(of(None, short(base)))
            }
            Err(e) => return Err(e.into()),
        };
        self.commits.insert(key, found.clone());
        Ok(found)
    }
}

/// How much of a commit's hash names it to the user.
const SHORT: usize = 7;

fn recorded_bases(
    tools: &Tools,
    root: &Path,
    deadline: Instant,
) -> Option<(HashMap<String, String>, HashMap<String, String>)> {
    let mut cmd = git::command(tools, root);
    cmd.args([
        "config",
        "--local",
        "--null",
        "--get-regexp",
        &format!(
            r"^branch\..*\.({}|{}|chasm-parent-branch)$",
            create::BASE_KEY,
            create::WORKMUX_BASE_KEY
        ),
    ]);
    let mut run = chasm_catalog::proc::Run::spawn(&mut cmd, 1 << 20).ok()?;
    run.stop_at_cap();
    let status = run
        .wait(deadline.saturating_duration_since(Instant::now()))
        .ok()??;
    if run.stdout_truncated || !run.stdout_eof || !matches!(status.code(), Some(0 | 1)) {
        return None;
    }
    // With --null Git separates keys from values with a newline.
    // As with --get, the last value of a repeated key wins.
    let text = std::str::from_utf8(&run.stdout).ok()?;
    let mut bases = HashMap::new();
    let mut workmux = HashMap::new();
    let mut parents = HashMap::new();
    for record in text.split_terminator('\0') {
        let (key, value) = record.split_once('\n')?;
        let (branch, name) = key.strip_prefix("branch.")?.rsplit_once('.')?;
        let of = match name {
            create::BASE_KEY => &mut bases,
            create::WORKMUX_BASE_KEY => &mut workmux,
            _ => &mut parents,
        };
        of.insert(branch.to_owned(), value.trim().to_owned());
    }
    for (branch, base) in workmux {
        bases.entry(branch).or_insert(base);
    }
    Some((bases, parents))
}

/// The local branch a recorded base `base` stands for: itself if it is one,
/// or `x` for a remote-tracking `origin/x` when `x` is local.
pub fn base_branch(tools: &Tools, root: &Path, base: &str) -> Result<Option<String>, String> {
    Ok(match stands_for(tools, root, base, None)? {
        StandsFor::Branch(name) => Some(name),
        StandsFor::Remote | StandsFor::Other => None,
    })
}

fn stands_for(
    tools: &Tools,
    root: &Path,
    base: &str,
    deadline: Option<Instant>,
) -> Result<StandsFor, String> {
    if git::branch_exists_by(tools, root, base, deadline)? {
        return Ok(StandsFor::Branch(base.to_owned()));
    }
    let Some((_, name)) = base.split_once('/') else {
        return Ok(StandsFor::Other);
    };
    if git::commit_by(tools, root, &format!("refs/remotes/{base}"), deadline)?.is_none() {
        return Ok(StandsFor::Other);
    }
    Ok(match git::branch_exists_by(tools, root, name, deadline)? {
        true => StandsFor::Branch(name.to_owned()),
        false => StandsFor::Remote,
    })
}

/// Fails unless `dir` has no uncommitted changes to tracked files, no
/// conflicts and no operation under way.
pub fn ensure_clean(
    tools: &Tools,
    dir: &Path,
    branch: Option<&str>,
    what: &str,
) -> Result<(), String> {
    check_clean(tools, dir, branch, what, "commit them first")
}

/// Like [`ensure_clean`], with caller-supplied remediation text.
pub(crate) fn check_clean(
    tools: &Tools,
    dir: &Path,
    branch: Option<&str>,
    what: &str,
    advice: &str,
) -> Result<(), String> {
    let light = inspect::light(tools, dir, branch, None, false)?;
    let mut dirty = light.changed;
    dirty.extend(light.conflicted);
    if !dirty.is_empty() {
        return Err(format!(
            "{what} has uncommitted changes ({}); {advice}",
            dirty.join(", ")
        ));
    }
    if let Some(marker) = operation_under_way(tools, dir)? {
        return Err(format!("{what} has a {marker} operation in progress"));
    }
    Ok(())
}

/// Fails unless `branch` is checked out in `dir`.
pub fn ensure_on(tools: &Tools, dir: &Path, branch: &str) -> Result<(), String> {
    let on = git::maybe(tools, dir, ["symbolic-ref", "--quiet", "HEAD"])?;
    match on.is_some_and(|on| on == format!("refs/heads/{branch}")) {
        true => Ok(()),
        false => Err(format!(
            "{branch} is no longer checked out in {}",
            dir.display()
        )),
    }
}

/// The marker of a rebase, merge or cherry-pick under way in `dir`.
pub fn operation_under_way(tools: &Tools, dir: &Path) -> Result<Option<&'static str>, String> {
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
            return Ok(Some(marker));
        }
    }
    Ok(None)
}

/// The commit of the remote's copy of local branch `target`, if that has
/// commits `target` lacks.
pub(crate) fn theirs(tools: &Tools, dir: &Path, target: &str) -> Result<Option<String>, String> {
    upstream::unmerged(tools, dir, target, Instant::now() + COMPARE)
}

/// [`upstream::not_own`], of the branch `target` names.
pub(crate) fn not_own(tools: &Tools, dir: &Path, target: &str) -> Result<Vec<String>, String> {
    upstream::not_own(tools, dir, target, Instant::now() + COMPARE)
}

/// [`history::replay_from`], for a rebase about to run.
pub(crate) fn replay_from(
    tools: &Tools,
    dir: &Path,
    head: &str,
    onto: &str,
    theirs: &[String],
) -> Result<Option<String>, StepError> {
    let by = Some(Instant::now() + COMPARE);
    history::replay_from(tools, dir, head, onto, theirs, by).map_err(|e| fail(e.message))
}

/// Rebases the branch checked out in `dir` onto `onto`, only its commits
/// after `from` where given. A conflict leaves the rebase stopped in `dir`
/// for the user; `then` says what to do after resolving it.
pub(crate) fn rebase_onto(
    tools: &Tools,
    dir: &Path,
    onto: &str,
    from: Option<&str>,
    then: Option<&str>,
) -> Result<(), StepError> {
    // Changes made since the check stop it rather than being stashed.
    let mut args = vec!["rebase", "--no-autostash"];
    match from {
        Some(from) => args.extend(["--onto", onto, "--end-of-options", from]),
        None => args.extend(["--end-of-options", onto]),
    }
    git::run_leased(tools, dir, args)
        .map_err(|e| {
            let stopped = matches!(
                operation_under_way(tools, dir),
                Ok(Some("rebase-merge" | "rebase-apply"))
            );
            match stopped {
                true => fail(format!(
                    "{e}\nthe rebase stopped in {}; resolve the conflicts and run \
                 `git rebase --continue`, or `git rebase --abort`{}",
                    dir.display(),
                    then.map(|t| format!(", {t}")).unwrap_or_default()
                )),
                false => fail(e),
            }
        })
        .map(drop)
}

/// What a rebase did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rebased {
    pub branch: Option<String>,
    /// The revision it was rebased onto.
    pub onto: String,
    /// HEAD before and after; equal if it was on `onto` already.
    pub before: String,
    pub after: String,
    /// HEAD's own commits beyond `onto` after it; none if git couldn't
    /// count them.
    pub commits: Option<u64>,
}

/// What `worktree` is compared with, and the branch a rebase or merge of it
/// targets when none is given: its recorded base, else the main branch.
/// None for the main worktree, a detached HEAD, or one whose base can't be
/// read.
pub fn base(tools: &Tools, project: &Project, worktree: &Worktree) -> Option<Target> {
    target_by(tools, project, worktree, None, None)
        .ok()
        .flatten()
}

/// The branch a merge of `worktree` into `into` goes to, else its base's.
/// Fails without `into` if it started from a commit that isn't part of
/// main.
pub fn merge_target(
    tools: &Tools,
    project: &Project,
    worktree: &Worktree,
    into: Option<&str>,
) -> Result<Option<String>, String> {
    let target = target_by(tools, project, worktree, into, None)?;
    (target.zip(worktree.branch_name()))
        .map(|(target, branch)| destination(target, branch, "--into"))
        .transpose()
}

/// Like [`base`], or `into` if given, bounding Git lookups by the caller's
/// deadline.
pub fn target_by(
    tools: &Tools,
    project: &Project,
    worktree: &Worktree,
    into: Option<&str>,
    deadline: Option<Instant>,
) -> Result<Option<Target>, String> {
    Targets::single(tools, project).target_by(worktree, into, deadline)
}

impl Targets<'_> {
    /// Like [`target_by`] with the repository's shared base lookups.
    pub fn target_by(
        &mut self,
        worktree: &Worktree,
        into: Option<&str>,
        deadline: Option<Instant>,
    ) -> Result<Option<Target>, String> {
        let Some(branch) = worktree.branch_name() else {
            return Ok(None);
        };
        if worktree.path == self.project.root {
            return Ok(None);
        }
        let readable = !worktree.bare && worktree.prunable.is_none();
        let dir = if readable {
            &worktree.path
        } else {
            &self.project.root
        };
        let config = crate::config::landing(self.tools, dir)?;
        self.branch(&config, branch, into, deadline).map(Some)
    }
}

/// The result of checking whether rebasing a branch onto its target would
/// conflict, without modifying any checkout or repository objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseCheck {
    /// The target branch's commit OID that was checked against.
    pub target_tip: String,
    /// Conflicting file paths; empty when the rebase would apply cleanly or
    /// couldn't be simulated.
    pub conflicts: Vec<String>,
}

/// Checks without modifying any worktree or repository objects whether
/// rebasing `worktree`'s branch onto `into` would conflict. Returns `None`
/// when `into` is still at `skip_tip`, or when the worktree cannot be
/// checked right now (detached HEAD, operation in progress, or `--no-rebase`).
pub fn rebase_conflicts(
    tools: &Tools,
    project: &Project,
    worktree: &Worktree,
    into: &str,
    rebase: Option<bool>,
    skip_tip: Option<&str>,
) -> Result<Option<RebaseCheck>, String> {
    if rebase == Some(false) {
        return Ok(None);
    }
    let dir = &worktree.path;
    if dir == &project.root || worktree.bare || worktree.prunable.is_some() {
        return Ok(None);
    }
    let Some(branch) = worktree.branch_name() else {
        return Ok(None);
    };
    if into == branch {
        return Ok(None);
    }
    let Some(before) = git::commit(tools, &project.root, &format!("refs/heads/{into}"))? else {
        return Ok(None);
    };
    if skip_tip == Some(before.as_str()) {
        return Ok(None);
    }
    if operation_under_way(tools, dir)?.is_some() || ensure_on(tools, dir, branch).is_err() {
        return Ok(None);
    }
    let config = crate::config::landing(tools, dir)?;
    if !rebase.unwrap_or(config.rebase) {
        return Ok(None);
    }
    let Some(source) = git::commit(tools, &project.root, &format!("refs/heads/{branch}"))? else {
        return Ok(None);
    };
    let by = Instant::now() + COMPARE;
    if merge::is_ancestor(tools, &project.root, &source, &before, by) != Some(false)
        || merge::is_ancestor(tools, &project.root, &before, &source, by) != Some(false)
    {
        return Ok(Some(RebaseCheck {
            target_tip: before,
            conflicts: Vec::new(),
        }));
    }
    let theirs = not_own(tools, dir, into)?;
    let from = history::replay_from(tools, dir, &source, &before, &theirs, Some(by))
        .map_err(|e| e.message)?;
    let conflicts =
        history::rebase_conflicts(tools, project, &before, &source, from.as_deref(), Some(by))
            .map_err(|e| e.message)?
            .unwrap_or_default();
    Ok(Some(RebaseCheck {
        target_tip: before,
        conflicts,
    }))
}

/// The files in conflict in `dir` if a rebase stopped there, else none.
pub fn stopped_rebase(tools: &Tools, dir: &Path) -> Option<Vec<String>> {
    match operation_under_way(tools, dir) {
        Ok(Some("rebase-merge" | "rebase-apply")) => {}
        _ => return None,
    }
    let files =
        git::text(tools, dir, ["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
    Some(files.lines().map(str::to_owned).collect())
}

/// A rebase to do, with nothing touched yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebasePlan {
    /// None when HEAD is detached.
    pub branch: Option<String>,
    /// The revision to rebase onto, and its commit.
    pub onto: String,
    pub target: String,
    /// HEAD.
    pub before: String,
    /// HEAD has `target` already.
    pub up_to_date: bool,
    /// What else has commits that aren't the branch's own
    /// ([`upstream::not_own`]).
    pub theirs: Vec<String>,
    /// Only the commits after this one are HEAD's own to rebase
    /// ([`history::replay_from`]).
    pub from: Option<String>,
}

/// The rebase of the worktree's branch onto `onto`, else its base as `land`
/// finds it. Doesn't look at uncommitted changes.
pub fn rebase_plan(
    tools: &Tools,
    project: &Project,
    worktree: &Worktree,
    onto: Option<&str>,
) -> Result<RebasePlan, StepError> {
    let dir = &worktree.path;
    if dir == &project.root {
        return Err(fail("that is the project's main worktree"));
    }
    if worktree.bare || worktree.prunable.is_some() {
        return Err(fail("that worktree is bare or its directory is gone"));
    }
    // A stopped rebase leaves HEAD detached; say what is under way, not that.
    if let Some(marker) = operation_under_way(tools, dir).map_err(fail)? {
        return Err(fail(format!("it has a {marker} operation in progress")));
    }
    let branch = worktree.branch_name().map(str::to_owned);
    let onto = match (onto, &branch) {
        (Some(onto), _) => onto.to_owned(),
        (None, Some(branch)) => {
            let config = crate::config::landing(tools, dir).map_err(fail)?;
            target_branch(tools, project, &config, branch, None, "--onto").map_err(fail)?
        }
        (None, None) => return Err(fail("HEAD is detached; give --onto")),
    };
    if branch.as_deref() == Some(onto.as_str()) {
        return Err(fail(format!("{onto} is its own base; give --onto")));
    }
    let commit = |rev: &str| -> Result<String, StepError> {
        git::commit(tools, dir, rev)
            .map_err(fail)?
            .ok_or_else(|| fail(format!("{rev} names no commit")))
    };
    let target = commit(&onto)?;
    let before = commit("HEAD")?;
    let by = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let up_to_date = merge::is_ancestor(tools, dir, &target, &before, by)
        .ok_or_else(|| fail("git couldn't tell how the two relate"))?;
    let theirs = not_own(tools, dir, &onto).map_err(fail)?;
    let from = replay_from(tools, dir, &before, &target, &theirs)?;
    Ok(RebasePlan {
        branch,
        onto,
        target,
        before,
        up_to_date,
        theirs,
        from,
    })
}

/// The commits `head` has beyond `base` and `theirs`, if git can count
/// them.
pub fn commits_beyond(
    tools: &Tools,
    dir: &Path,
    base: &str,
    head: &str,
    theirs: &[String],
) -> Option<u64> {
    let others = [base.to_owned()].into_iter().chain(theirs.iter().cloned());
    commits_not_in(tools, dir, head, others)
}

/// The commits `head` has that none of `others` has, if git can count them.
pub(crate) fn commits_not_in(
    tools: &Tools,
    dir: &Path,
    head: &str,
    others: impl IntoIterator<Item = String>,
) -> Option<u64> {
    let args = ["rev-list", "--count", head, "--not"].map(str::to_owned);
    git::maybe(tools, dir, args.into_iter().chain(others))
        .ok()
        .flatten()
        .and_then(|n| n.trim().parse().ok())
}

/// Rebases the worktree's branch onto `onto`, else its base as `land`
/// finds it. Refuses uncommitted changes.
pub fn rebase(
    project: &Project,
    worktree: &Worktree,
    onto: Option<&str>,
    ctx: &mut StepCtx<'_>,
) -> Result<Rebased, StepError> {
    let tools = ctx.tools;
    let dir = &worktree.path;
    let RebasePlan {
        branch,
        onto,
        target,
        before,
        up_to_date,
        theirs,
        from,
    } = rebase_plan(tools, project, worktree, onto)?;
    ensure_clean(tools, dir, branch.as_deref(), "it").map_err(fail)?;
    let count = |head: &str| commits_beyond(tools, dir, &target, head, &theirs);
    if up_to_date {
        return Ok(Rebased {
            branch,
            onto,
            commits: count(&before),
            after: before.clone(),
            before,
        });
    }
    (ctx.on_line)(&format!("rebasing onto {onto}"));
    rebase_onto(tools, dir, &onto, from.as_deref(), None)?;
    let after = (git::commit(tools, dir, "HEAD").map_err(fail)?)
        .ok_or_else(|| fail("HEAD names no commit"))?;
    Ok(Rebased {
        commits: count(&after),
        after,
        branch,
        onto,
        before,
    })
}

/// Moves the branch checked out in `dir` and its files forward to `commit`,
/// or fails with nothing changed.
pub fn fast_forward(tools: &Tools, dir: &Path, commit: &str) -> Result<(), String> {
    // An ignored file the commit tracks stops it rather than being
    // replaced: it may be the user's local config.
    let args = [
        "merge",
        "--ff-only",
        "--no-overwrite-ignore",
        "--end-of-options",
        commit,
    ];
    git::run_leased(tools, dir, args)?;
    Ok(())
}

/// The paths that differ between `from` and `to`, both of a renamed file.
pub fn changed_paths(
    tools: &Tools,
    dir: &Path,
    from: &str,
    to: &str,
) -> Result<std::collections::HashSet<String>, String> {
    let args = ["diff", "--name-only", "--no-renames", "-z", from, to, "--"];
    let out = git::text(tools, dir, args)?;
    let paths = out.split('\0').filter(|p| !p.is_empty());
    Ok(paths.map(str::to_owned).collect())
}

/// Moves `target` from `before` to `after`, in its worktree if it has one.
pub(crate) fn advance(
    tools: &Tools,
    project: &Project,
    target: &str,
    target_dir: Option<&Path>,
    before: &str,
    after: &str,
    branch: &str,
) -> Result<(), String> {
    match target_dir {
        Some(dir) => return fast_forward(tools, dir, after),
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
    .map_err(String::from)
}
