//! Writes to a repository's shared config, `.git/config`: the one place
//! that makes them.
//!
//! git guards the file with a lock file it doesn't wait for, so of two
//! writes at once one fails. Those of this process take turns, by
//! repository. Another process, as the user's git or an agent's, is waited
//! for by trying again for a moment. Its lock file is never removed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use chasm_catalog::Tools;

use crate::git::{self, Error};

/// How long another process's lock is waited for.
const WAIT: Duration = Duration::from_secs(2);

/// The turn to write a repository's config, until dropped. Its holder must
/// not take it again; one that holds [`crate::turn`] may take it.
pub(crate) struct RepoConfig<'a> {
    tools: &'a Tools,
    dir: &'a Path,
    _turn: MutexGuard<'static, ()>,
}

impl<'a> RepoConfig<'a> {
    /// Waits for the turn at the repository `dir` is in.
    pub(crate) fn lock(tools: &'a Tools, dir: &'a Path) -> Result<Self, Error> {
        static TURNS: OnceLock<Mutex<HashMap<PathBuf, &'static Mutex<()>>>> = OnceLock::new();
        let common = git::text(
            tools,
            dir,
            ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let common = chasm_core::os::canonicalize(Path::new(&common))
            .map_err(|e| Error::of(format!("{common}: {e}")))?;
        let turn = *TURNS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(common)
            // One for each repository, kept as long as the process runs.
            .or_insert_with(|| Box::leak(Box::default()));
        Ok(Self {
            tools,
            dir,
            _turn: turn.lock().unwrap_or_else(PoisonError::into_inner),
        })
    }

    /// Sets `key` to `value`.
    pub(crate) fn set(&self, key: &str, value: &str) -> Result<(), Error> {
        self.write(&[key, value], |_| false)
    }

    /// Removes every value of `key`, or those that match the regular
    /// expression `matching`. None is fine.
    pub(crate) fn unset(&self, key: &str, matching: Option<&str>) -> Result<(), Error> {
        let mut args = vec!["--unset-all", key];
        args.extend(matching);
        self.write(&args, |out| out.status.code() == Some(5))
    }

    /// Removes `section`. None is fine.
    pub(crate) fn remove_section(&self, section: &str) -> Result<(), Error> {
        self.write(&["--remove-section", section], |out| {
            String::from_utf8_lossy(&out.stderr).contains("no such section")
        })
    }

    /// Renames `section`. None is fine.
    pub(crate) fn rename_section(&self, section: &str, to: &str) -> Result<(), Error> {
        self.write(&["--rename-section", section, to], |out| {
            String::from_utf8_lossy(&out.stderr).contains("no such section")
        })
    }

    /// Runs `git config --local` with `args`; `nothing` says of a failure
    /// that there was nothing to change.
    fn write(
        &self,
        args: &[&str],
        nothing: impl Fn(&std::process::Output) -> bool,
    ) -> Result<(), Error> {
        self.retry(|| {
            let mut cmd = git::command(self.tools, self.dir);
            cmd.args(["config", "--local"]).args(args);
            let output = git::output_by(&mut cmd, None)?;
            if output.status.success() || nothing(&output) {
                return Ok(());
            }
            Err(Error::ended(git::failed(&cmd, &output), output.status))
        })
    }

    /// What `git` gives, run again while another process has the config
    /// locked. Only for a git that changes nothing if it meets the lock.
    pub(crate) fn retry<T>(&self, mut git: impl FnMut() -> Result<T, Error>) -> Result<T, Error> {
        let by = Instant::now() + WAIT;
        loop {
            match git() {
                Err(e) if locked(&e) && Instant::now() < by => git::index_poll(),
                done => return done,
            }
        }
    }
}

/// Whether git failed because the config was locked. Where it changes a
/// section it gives no reason after the file's name.
pub(crate) fn locked(error: &str) -> bool {
    error.lines().any(|line| {
        line.contains("could not lock config file")
            && (line.ends_with(": File exists") || line.ends_with("config"))
    })
}

#[cfg(test)]
mod tests;
