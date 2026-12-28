//! Fetching a remote's branches: the one place that does, so that one git
//! at a time fetches into a repository. Two would meet on its ref locks.
//!
//! [`refresh`] fetches the remote's copy of a base branch without anyone at
//! hand: it never asks for a password, a key or a host, ends in a set time,
//! and shares what a fetch just before it found.
//!
//! [`commits`] fetches commits by their ids, for looking at only. No ref or
//! FETCH_HEAD names them, so a prune can take them away again, and there is
//! no ref lock to meet on: it waits for no other fetch and holds none up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use chasm_catalog::Tools;
use chasm_catalog::upstream::Tracked;

use crate::hooks::{self, FailKind, StepCtx, StepError};
use crate::{git, publish};

/// How often one that waits for its turn looks whether it was stopped.
const STOP_POLL: Duration = Duration::from_millis(50);
/// Tries of a fetch that met another git's lock on the ref.
const LOCK_TRIES: u32 = 3;
const LOCK_WAIT: Duration = Duration::from_millis(100);

/// How [`refresh`] asks.
#[derive(Clone, Copy, Debug)]
pub struct Ask {
    /// The longest it takes, waiting for its turn included.
    pub limit: Duration,
    /// A fetch that ended so recently counts as this one.
    pub fresh: Duration,
    /// A remote that let a fetch run out of time so recently isn't asked.
    pub rest: Duration,
}

/// For a new branch's base. Several made in a row share a fetch, and a
/// remote that doesn't answer holds up the first alone.
pub const FOR_CREATE: Ask = Ask {
    limit: Duration::from_secs(15),
    fresh: Duration::from_secs(10),
    rest: Duration::from_secs(60),
};

/// For someone who asked for it and waits: whatever was found before, the
/// remote is asked again.
pub const FOR_USER: Ask = Ask {
    limit: Duration::from_secs(60),
    fresh: Duration::ZERO,
    rest: Duration::ZERO,
};

/// A repository's turns to fetch, and what its refs' last fetches came to.
#[derive(Default)]
struct Repo {
    state: Mutex<State>,
    freed: Condvar,
}

#[derive(Default)]
struct State {
    busy: bool,
    last: HashMap<String, Last>,
}

#[derive(Clone)]
struct Last {
    ended: Instant,
    result: Result<(), StepError>,
}

/// By common git directory.
static REPOS: LazyLock<Mutex<HashMap<PathBuf, Arc<Repo>>>> = LazyLock::new(Mutex::default);

/// The right to fetch into a repository, until dropped.
pub(crate) struct Turn(Arc<Repo>);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().busy = false;
        self.0.freed.notify_all();
    }
}

/// Waits for the turn to fetch into the repository of `git_dir`, until
/// `by` at most.
pub(crate) fn turn(git_dir: &Path, by: Instant, stop: &AtomicBool) -> Result<Turn, StepError> {
    let repo = (REPOS.lock().unwrap())
        .entry(git_dir.to_owned())
        .or_default()
        .clone();
    let mut state = repo.state.lock().unwrap();
    while state.busy {
        let failed = |kind, message: &str| StepError {
            kind,
            message: message.to_owned(),
            exit_code: None,
        };
        if stop.load(Ordering::Acquire) {
            return Err(failed(FailKind::Stopped, "stopped"));
        }
        let left = by.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(failed(
                FailKind::TimedOut,
                "another fetch in the repository took too long",
            ));
        }
        state = (repo.freed.wait_timeout(state, left.min(STOP_POLL)))
            .unwrap()
            .0;
    }
    state.busy = true;
    drop(state);
    Ok(Turn(repo))
}

/// Fetches `of` into its remote-tracking ref in the repository at `root`,
/// whose common git directory is `git_dir`, as `ask` says.
pub fn refresh(
    git_dir: &Path,
    root: &Path,
    of: &Tracked,
    ask: Ask,
    ctx: &mut StepCtx<'_>,
) -> Result<(), StepError> {
    let asked = Instant::now();
    let by = asked + ask.limit;
    let turn = turn(git_dir, by, ctx.stop)?;
    let last = turn
        .0
        .state
        .lock()
        .unwrap()
        .last
        .get(&of.reference)
        .cloned();
    if let Some(last) = last {
        let counts = match &last.result {
            Ok(()) => ask.fresh,
            Err(e) if e.kind == FailKind::TimedOut => ask.rest,
            Err(_) => Duration::ZERO,
        };
        // One that ended while this waited for it is as good as its own.
        if last.ended >= asked || last.ended.elapsed() < counts {
            return last.result;
        }
    }
    let mut tries = 0;
    let result = loop {
        tries += 1;
        let result = fetch(root, of, by, ctx);
        match &result {
            Err(e) if e.message.contains("cannot lock ref") && tries < LOCK_TRIES => {
                std::thread::sleep(LOCK_WAIT * tries);
            }
            _ => break result,
        }
    };
    // One stopped says nothing of the remote.
    if !matches!(&result, Err(e) if e.kind == FailKind::Stopped) {
        let last = Last {
            ended: Instant::now(),
            result: result.clone(),
        };
        let mut state = turn.0.state.lock().unwrap();
        state.last.insert(of.reference.clone(), last);
    }
    result
}

fn fetch(root: &Path, of: &Tracked, by: Instant, ctx: &mut StepCtx<'_>) -> Result<(), StepError> {
    let label = format!("git fetch {} {}", of.remote, of.branch);
    (ctx.on_line)(&label);
    let mut cmd = publish::unattended(ctx.tools, root).map_err(|e| StepError::failed(e.message))?;
    cmd.args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
        .args(["fetch", "--progress", "--no-tags"])
        // A `git pull` of the user's at the same time reads FETCH_HEAD.
        .args(["--no-write-fetch-head", "--no-recurse-submodules", "--"])
        .arg(&of.remote)
        .arg(format!("+refs/heads/{}:{}", of.branch, of.reference));
    let left = by.saturating_duration_since(Instant::now());
    hooks::watch_git(cmd, &label, left, ctx)
}

/// The repository at `dir` lacks history its remote has. A fetch of one
/// commit into it can bring all of that along, or changes where it ends.
pub fn is_shallow(tools: &Tools, dir: &Path) -> Result<bool, git::Error> {
    let out = git::text(tools, dir, ["rev-parse", "--is-shallow-repository"])?;
    Ok(out.trim() == "true")
}

/// Has the repository at `dir` get `commits` from `remote`, asking nobody
/// anything and leaving everything else as it is.
pub fn commits(
    tools: &Tools,
    dir: &Path,
    remote: &str,
    commits: &[String],
    deadline: Instant,
) -> Result<(), git::Error> {
    let cmd = publish::unattended(tools, dir)?;
    let mut args = vec![
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "fetch",
        "-q",
        "--no-tags",
        "--no-prune",
        "--no-write-fetch-head",
        "--no-recurse-submodules",
        // Without all their content, no diff of them can be read.
        "--no-filter",
        "--",
        remote,
    ];
    args.extend(commits.iter().map(String::as_str));
    git::run_with_by(cmd, args, Some(deadline)).map(drop)
}

#[cfg(all(test, unix))]
mod tests;
