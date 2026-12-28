//! Pushing a branch to its remote, and making a branch at a detached HEAD.
//!
//! A push names the commit it sends and the one the remote branch has to
//! be at, so it can neither send a commit nor replace one that wasn't seen.
//! It never forces beyond that, and never waits for someone to type
//! a password.

use std::ffi::OsString;
use std::path::Path;
use std::time::Instant;

use chasm_catalog::Tools;

use crate::repo_config::RepoConfig;
use crate::{git, history, merge};

/// A push, as it was seen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Push<'a> {
    /// The local branch, at `head`.
    pub branch: &'a str,
    pub head: &'a str,
    pub remote: &'a str,
    /// The branch there.
    pub to: &'a str,
    /// Its commit; none if there is none yet.
    pub at: Option<&'a str>,
    /// Commits of `at` that `head` lacks may be replaced.
    pub replace: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushError {
    /// It would replace commits, which wasn't asked.
    Replaces,
    /// The remote branch isn't at the commit seen; its commit now, if the
    /// remote said.
    Moved(Option<String>),
    /// The remote wants a password, a key or a host confirmed.
    SignIn(String),
    /// The remote, or a hook, refused it.
    Refused(String),
    Failed(String),
}

impl From<git::Error> for PushError {
    fn from(e: git::Error) -> Self {
        Self::Failed(e.message)
    }
}

/// Whether git has a remote named `name`.
pub fn is_remote(tools: &Tools, dir: &Path, name: &str) -> Result<bool, git::Error> {
    Ok(git::text(tools, dir, ["remote"])?
        .lines()
        .any(|r| r == name))
}

/// The remote a branch without a remote branch is pushed to first; none
/// without remotes.
pub fn first_remote(tools: &Tools, dir: &Path, branch: &str) -> Result<Option<String>, git::Error> {
    let remotes = git::text(tools, dir, ["remote"])?;
    let known = |name: &str| remotes.lines().any(|r| r == name);
    let reference = format!("refs/heads/{branch}");
    let format = "--format=%(push:remotename)%00%(upstream:remotename)";
    let out = git::text(tools, dir, ["for-each-ref", format, &reference])?;
    let named = out.split('\0').find(|r| known(r)).map(str::to_owned);
    Ok(named
        .or_else(|| known("origin").then(|| "origin".to_owned()))
        .or_else(|| match remotes.lines().collect::<Vec<_>>()[..] {
            [only] => Some(only.to_owned()),
            _ => None,
        }))
}

/// `cmd` for git that asks a remote, failing where it would ask someone.
pub(crate) fn unattended(tools: &Tools, dir: &Path) -> Result<std::process::Command, git::Error> {
    let mut cmd = git::command(tools, dir);
    let env = |name: &str| {
        (tools.env.iter())
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    // An empty askpass is none, where an unset one falls back to others.
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GCM_INTERACTIVE", "never");
    let configured = git::maybe(tools, dir, ["config", "--get", "core.sshCommand"])?;
    let mut ssh = env("GIT_SSH_COMMAND")
        .or_else(|| configured.map(OsString::from))
        .or_else(|| {
            let quoted = env("GIT_SSH")?.to_str()?.replace('\'', "'\\''");
            Some(format!("'{quoted}'").into())
        })
        .unwrap_or_else(|| "ssh".into());
    // PuTTY's takes no such option.
    if !ssh.to_string_lossy().to_lowercase().contains("plink") {
        ssh.push(" -o BatchMode=yes");
        cmd.env("GIT_SSH_COMMAND", ssh);
    }
    Ok(cmd)
}

/// Pushes as `push` says; whether the branch got its upstream by it, having
/// none. A remote branch that has the commit already is pushed.
pub fn push(
    tools: &Tools,
    dir: &Path,
    push: &Push<'_>,
    deadline: Instant,
) -> Result<bool, PushError> {
    if let Some(at) = push.at.filter(|_| !push.replace) {
        match merge::is_ancestor(tools, dir, at, push.head, deadline) {
            Some(true) => {}
            Some(false) => return Err(PushError::Replaces),
            None => {
                return Err(PushError::Failed(
                    "git couldn't tell how the branch relates to the remote's".into(),
                ));
            }
        }
    }
    let to = format!("refs/heads/{}", push.to);
    // Checked by the remote as it moves the branch. No commit means that
    // the branch must not be there.
    let lease = format!("--force-with-lease={to}:{}", push.at.unwrap_or_default());
    let refspec = format!("{}:{to}", push.head);
    let mut cmd = unattended(tools, dir)?;
    cmd.args(["push", "--porcelain", &lease, "--", push.remote, &refspec]);
    let out = git::output_by(&mut cmd, Some(deadline))?;
    if !out.status.success() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let refused = stdout.lines().find(|l| l.starts_with('!'));
        let stale = refused.is_some_and(|l| {
            ["(stale info)", "(fetch first)", "(non-fast-forward)"]
                .iter()
                .any(|why| l.ends_with(why))
                // Moved between the remote telling its commit and the push.
                || l.contains("cannot lock ref")
                || l.contains("failed to update ref")
        });
        let error = git::failed(&cmd, &out);
        if stale {
            let now = remote_commit(tools, dir, push.remote, &to, deadline);
            // An earlier try got there, its answer lost.
            if now.as_deref() != Some(push.head) {
                see(tools, dir, push, deadline);
                return Err(PushError::Moved(now));
            }
        } else if wants_sign_in(&error) {
            return Err(PushError::SignIn(error));
        } else if let Some(line) = refused {
            let why = line.rsplit('\t').next().unwrap_or(line);
            return Err(PushError::Refused(format!("{why}\n{error}")));
        } else {
            return Err(PushError::Failed(error));
        }
    }
    let key = |name: &str| format!("branch.{}.{name}", push.branch);
    let get = |name: &str| git::maybe(tools, dir, ["config", "--get", &key(name)]);
    if get("remote")?.is_some() && get("merge")?.is_some() {
        return Ok(false);
    }
    let config = RepoConfig::lock(tools, dir)?;
    config.set(&key("remote"), push.remote)?;
    config.set(&key("merge"), &to)?;
    Ok(true)
}

/// The commit the remote has for the ref `reference`, asked of it.
fn remote_commit(
    tools: &Tools,
    dir: &Path,
    remote: &str,
    reference: &str,
    deadline: Instant,
) -> Option<String> {
    let cmd = unattended(tools, dir).ok()?;
    let out = git::run_with_by(cmd, ["ls-remote", "--", remote, reference], Some(deadline)).ok()?;
    String::from_utf8_lossy(&out).lines().find_map(|line| {
        let (oid, name) = line.split_once('\t')?;
        (name == reference).then(|| oid.to_owned())
    })
}

/// Fetches the remote branch, so what it moved to can be shown. A failure
/// leaves what was fetched before.
fn see(tools: &Tools, dir: &Path, push: &Push<'_>, deadline: Instant) {
    let refspec = format!("+refs/heads/{0}:refs/remotes/{1}/{0}", push.to, push.remote);
    if let Ok(cmd) = unattended(tools, dir) {
        let args = ["fetch", "-q", "--no-tags", "--", push.remote, &refspec];
        let _ = git::run_with_by(cmd, args, Some(deadline));
    }
}

/// Whether git failed with `error` for want of a sign-in it can't ask for.
pub fn wants_sign_in(error: &str) -> bool {
    [
        "Authentication failed",
        "could not read Username",
        "could not read Password",
        "terminal prompts disabled",
        "Permission denied (",
        "Host key verification failed",
    ]
    .iter()
    .any(|said| error.contains(said))
}

/// Where `branch`, at `head`, is pushed ([`history::remote`]).
pub fn pushed_to(
    tools: &Tools,
    dir: &Path,
    branch: &str,
    base: Option<&str>,
    head: &str,
) -> Result<Option<history::Remote>, git::Error> {
    history::remote(tools, dir, branch, base, head, None)
}

/// Makes branch `name` at `head`, where HEAD is detached at `dir`, and
/// checks it out, touching no file.
pub fn create_branch(tools: &Tools, dir: &Path, name: &str, head: &str) -> Result<(), String> {
    let valid = !name.starts_with('-')
        && git::run(tools, dir, ["check-ref-format", "--branch", name]).is_ok();
    // `@{-1}` is valid for git, as another branch's name.
    if !valid || name.contains("@{") {
        return Err(format!("{name:?} isn't a valid branch name"));
    }
    if git::branch_exists(tools, dir, name)? {
        return Err(format!("there is a branch {name} already"));
    }
    git::run_leased(tools, dir, ["switch", "-q", "--no-track", "-c", name, head])?;
    Ok(())
}

#[cfg(test)]
mod tests;
