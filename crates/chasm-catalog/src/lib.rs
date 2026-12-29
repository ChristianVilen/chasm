//! Headless project and worktree catalog.
//!
//! A project is a git repository identified by its canonical common git dir,
//! so every path inside it, including paths in linked worktrees, resolves to
//! the same project. Worktrees are read from `git worktree list --porcelain
//! -z` on each call. Worktrees' diff stats, their branches' pull requests and a
//! repository's [`inbox`] are read on request. Nothing is persisted here, and nothing is cached but the
//! GitHub Enterprise hosts [`github`] learns.

// Children start through chasm_core::spawn (see clippy.toml), except in tests.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod changes;
mod diff;
mod git;
pub mod github;
pub mod images;
pub mod inbox;
pub mod placing;
pub mod proc;
pub mod pulls;
pub mod upstream;

use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

pub use diff::{DiffBasis, DiffRead, DiffRequest, DiffStat, Target, WorktreeStat};
pub use git::{
    Catalog, CatalogError, MERGE_TRAIN_LOCK, Project, Worktree, list_worktrees, list_worktrees_by,
    parse_worktree_list,
};
pub use proc::Log;

/// Variables that point git at a repository other than the one named by the
/// working directory. chasm passes repositories explicitly, so these are never
/// forwarded to the tools chasm runs.
const REPOSITORY_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// How git and other tools are spawned.
///
/// `env` is the complete child environment: children start from an empty
/// environment, so it must carry `PATH` and anything else the tools and
/// hooks need. Children also start with no signal blocked, whatever
/// the calling thread blocks, so hooks can be stopped as usual.
#[derive(Clone, Debug)]
pub struct Tools {
    /// Personal defaults of the active channel for worktree operations.
    pub worktree: chasm_config::worktree::Defaults,
    pub git: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    /// A file the process holds a lock on, which git that writes a
    /// worktree's files holds open while it runs, so the lock outlives
    /// the process if it is killed, until the last of them exits.
    pub lease: Option<Arc<File>>,
}

impl Tools {
    /// `git` from `PATH`, with this process's environment.
    pub fn inherit() -> Self {
        Self {
            git: "git".into(),
            env: std::env::vars_os().collect(),
            lease: None,
            worktree: Default::default(),
        }
    }

    /// A command for `program` with `env` as its whole environment, stdin
    /// closed and no signal blocked.
    pub fn command(&self, program: &Path) -> Command {
        let mut cmd = Command::new(program);
        cmd.env_clear()
            .envs(
                self.env
                    .iter()
                    .filter(|(key, _)| !REPOSITORY_ENV.iter().any(|name| key == name))
                    .map(|(key, value)| (key, value)),
            )
            .stdin(Stdio::null());
        chasm_core::spawn::reset_signal_mask(&mut cmd);
        cmd
    }
}

fn git_path(bytes: &[u8]) -> std::borrow::Cow<'_, std::ffi::OsStr> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(bytes).into()
    }
    #[cfg(windows)]
    {
        std::ffi::OsString::from(String::from_utf8_lossy(bytes).into_owned()).into()
    }
}
