//! Making a new project ([`Action::CreateProject`], `chasm ctl project
//! new`): a new directory, or an existing folder, set up as a git
//! repository with an empty first commit, so its worktrees branch from a
//! commit at once, then registered as an opened project. What it made is
//! undone if a step fails.
//!
//! [`Action::CreateProject`]: chasm_protocol::Action::CreateProject

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Mutex;

use chasm_catalog::Tools;
use chasm_core::new_project::{self, Check, tilde};

use crate::Shared;
use chasm_protocol::{ProjectRow, WorktreeRow};

/// What git says when it has no identity to commit with.
const IDENTITY: &str = "git has no name and email to commit with. Run git config --global \
     user.name \"…\" and git config --global user.email \"…\", then try again.";

/// The paths being made now: one call at a time makes each.
pub(crate) type Making = Mutex<BTreeSet<PathBuf>>;

/// A path of a [`Making`], until dropped.
struct Claim<'a>(&'a Making, PathBuf);

impl<'a> Claim<'a> {
    fn new(making: &'a Making, path: &Path) -> Option<Self> {
        let mut paths = making.lock().unwrap_or_else(|e| e.into_inner());
        paths
            .insert(path.to_owned())
            .then(|| Self(making, path.to_owned()))
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        (self.0.lock().unwrap_or_else(|e| e.into_inner())).remove(&self.1);
    }
}

/// Makes the project at `path`, absolute: a new directory, or with `init`
/// the folder there. The error says why, and whether anything was left.
pub(crate) fn create(
    shared: &Shared,
    path: &Path,
    init: bool,
) -> Result<(ProjectRow, Vec<WorktreeRow>), String> {
    if !path.is_absolute() {
        return Err(format!("{} is not an absolute path", path.display()));
    }
    let path = new_project::resolve(path);
    let home = crate::folder::home();
    let shown = |p: &Path| tilde(p, home.as_deref());
    let refused = |why: String| format!("Can't set up {}: {why}", shown(&path));
    let Some(_making) = Claim::new(&shared.making, &path) else {
        return Err(refused("it is being made already".into()));
    };
    match (new_project::check(&path, home.as_deref()), init) {
        (Check::Create, false) | (Check::Init, true) => {}
        (Check::Create, true) => return Err(refused("nothing is there".into())),
        (Check::Init, false) => return Err(refused("a folder is there already".into())),
        (Check::Repository, _) => return Err(refused("it's a git repository already".into())),
        (Check::Unusable(why) | Check::Declined(why), _) => return Err(refused(why)),
    }
    let tools = tools(shared, &path);
    // What this call made, and so undoes: the new directory, which
    // create_dir makes only if nothing is there, or a `.git` that wasn't
    // there just before git made it.
    let made = match init {
        false => {
            std::fs::create_dir(&path)
                .map_err(|e| format!("Can't create {}: {e}", shown(&path)))?;
            path.clone()
        }
        true => {
            let git = path.join(".git");
            if git.symlink_metadata().is_ok() {
                return Err(refused("it's a git repository already".into()));
            }
            git
        }
    };
    let undo = |why: String| match std::fs::remove_dir_all(&made) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            format!("{why}. Removing {} failed: {e}", shown(&made))
        }
        _ => format!("{why}. Nothing was created."),
    };
    match set_up(&tools, &path) {
        Ok(()) => {}
        // Someone else's repository, made meanwhile: not this call's to undo.
        Err(SetUp::Existed) => return Err(refused("it's a git repository already".into())),
        Err(SetUp::Failed(why)) => return Err(undo(why)),
    }
    match crate::worktree::open(shared, &path) {
        Some(Ok(loaded)) => Ok(loaded),
        Some(Err(why)) => Err(undo(format!("chasm couldn't open it: {why}"))),
        // It may register yet: what was made stays.
        None => Err("the project catalog didn't answer in time".into()),
    }
}

/// Where `chasm ctl project new` makes `target`: an absolute path as it
/// is, or a name in `root`, else in the only root new projects are made
/// in. Several roots and no `root` is an error naming them.
pub(crate) fn path_for(
    target: &str,
    root: Option<PathBuf>,
    config: &chasm_config::Config,
) -> Result<PathBuf, String> {
    if target.contains('/') {
        return match root {
            Some(_) => Err("--root names where a name goes, not a path".into()),
            None => Ok(PathBuf::from(target)),
        };
    }
    if let Some(why) = new_project::name_problem(target) {
        return Err(format!("{target} {why}"));
    }
    if let Some(root) = root {
        return Ok(root.join(target));
    }
    let home = crate::folder::home();
    let roots = crate::repos::create_roots(config);
    match roots.as_slice() {
        [(root, _)] => Ok(root.join(target)),
        [] => Err("no project roots are configured: pass --root or a path".into()),
        several => Err(format!(
            "new projects can be made in several roots: pass --root with one of {}",
            (several.iter())
                .map(|(r, _)| tilde(r, home.as_deref()))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// git with the environment of the profile a project at `path` is in,
/// else chasmd's own.
fn tools(shared: &Shared, path: &Path) -> Tools {
    let parent = path.parent().unwrap_or(path);
    crate::profile::for_new(shared, parent)
        .ok()
        .and_then(|p| crate::worktree::tools_for(shared, &p).ok())
        .or_else(|| crate::worktree::tools(shared).ok())
        .unwrap_or_else(Tools::inherit)
}

/// Why [`set_up`] stopped.
enum SetUp {
    /// A repository was there already when git came to make one.
    Existed,
    Failed(String),
}

impl From<String> for SetUp {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

/// `git init` and an empty first commit in `dir`, on the branch git is
/// configured to start on, else `main`. The branch is read in the new
/// repository, where conditional includes on its directory apply.
fn set_up(tools: &Tools, dir: &Path) -> Result<(), SetUp> {
    let init = run(tools, dir, &["init"]);
    if let Ok(o) = &init
        && String::from_utf8_lossy(&o.stdout).starts_with("Reinitialized")
    {
        return Err(SetUp::Existed);
    }
    check(init, "git init")?;
    let configured = run(tools, dir, &["config", "--get", "init.defaultBranch"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|b| !b.is_empty());
    let branch = format!("refs/heads/{}", configured.as_deref().unwrap_or("main"));
    check(
        run(tools, dir, &["symbolic-ref", "HEAD", &branch]),
        "naming the first branch",
    )?;
    Ok(check(
        run(
            tools,
            dir,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "--allow-empty",
                "--no-verify",
                "-m",
                "initial commit",
            ],
        ),
        "the first commit",
    )?)
}

fn run(tools: &Tools, dir: &Path, args: &[&str]) -> std::io::Result<Output> {
    // In English, which what's said back is read in.
    let mut command = tools.command(&tools.git);
    command.current_dir(dir).env("LC_ALL", "C").args(args);
    chasm_core::spawn::output(&mut command)
}

/// `Ok` if `output` succeeded, else what failed and git's own words.
fn check(output: std::io::Result<Output>, what: &str) -> Result<(), String> {
    let output = output.map_err(|e| format!("{what} couldn't run git: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let identity = [
        "Please tell me who you are",
        "unable to auto-detect",
        "auto-detection is disabled",
        "empty ident name",
    ];
    if identity.iter().any(|i| said.contains(i)) {
        return Err(IDENTITY.trim_end_matches('.').into());
    }
    let said = said.trim();
    Err(match said.is_empty() {
        true => format!("{what} failed"),
        false => format!("{what} failed: {said}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_goes_in_the_only_root_or_the_one_given() {
        let config = |roots: &[&str]| chasm_config::Config {
            project_roots: Some(roots.iter().map(PathBuf::from).collect()),
            ..Default::default()
        };
        let one = config(&["/r/code"]);
        assert_eq!(path_for("acme", None, &one), Ok("/r/code/acme".into()));
        assert_eq!(path_for("/x/acme", None, &one), Ok("/x/acme".into()));
        let two = config(&["/r/code", "/r/work"]);
        let several = path_for("acme", None, &two).unwrap_err();
        assert!(several.contains("/r/code, /r/work"), "{several}");
        assert_eq!(
            path_for("acme", Some("/r/work".into()), &two),
            Ok("/r/work/acme".into())
        );
        assert!(path_for("a b", None, &one).is_err());
    }
}
