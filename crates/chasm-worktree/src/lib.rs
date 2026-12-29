//! Native project configuration and worktree lifecycle.
//!
//! - [`config`]: a project's `.chasm.yaml` over channel defaults.
//! - [`create`]: a new worktree, its files and `post_create` hooks, as a
//!   plan of steps run one at a time.
//! - [`naming`]: a branch name for a worktree created without one, from
//!   the prompt that starts work in it.
//! - [`panes`]: the config's `panes` as a tab of split panes.
//! - [`pr`]: a pull request's head branch, from a fork too, as a new
//!   worktree, or the worktree that has it already.
//! - [`history`]: a worktree's commits and its base's, where they are
//!   pushed, what would conflict, and a stopped rebase.
//! - [`inspect`]: what removing a worktree would lose, and the token a
//!   removal is checked against.
//! - [`changeset`]: a worktree's uncommitted changes, kept as they are
//!   before each path is rewritten, and put back path by path.
//! - [`checkpoint`]: a worktree's files before a prompt, under
//!   `refs/chasm/checkpoints/`, and putting them back.
//! - [`snapshot`]: what a removal kept, under `refs/chasm/removed/`, and
//!   restoring it as a new worktree.
//! - [`own`]: the worktrees chasm makes for itself, and whether their work is
//!   in a main branch.
//! - [`publish`]: pushing a branch, and making one at a detached HEAD.
//! - [`rebase`]: a stopped rebase, and changes set aside for one.
//! - [`remove`]: the checked removal.
//! - [`land`]: a worktree's branch merged into its base branch.
//! - [`landed`]: which snapshots hold nothing the base branch lacks.
//! - [`list`]: the worktrees with their base and state.
//! - [`log`]: a worktree's branch against its base, and its own commits.
//! - [`merge`]: whether a worktree's commits are in a merged pull request
//!   or a remote's base branch.
//!
//! Nothing here reads the process's environment or working directory:
//! the git binary, the whole child environment (which `HOME` and
//! `XDG_CONFIG_HOME` are read from) and every path are passed in, through
//! [`chasm_catalog::Tools`] and the requests. Hooks run in the configured
//! `hook_shell`.

// Children start through chasm_core::spawn (see clippy.toml), except in tests.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod changeset;
pub mod checkpoint;
pub mod config;
mod copy;
pub mod create;
pub mod fetch;
mod git;
pub mod history;
pub mod hooks;
pub mod inspect;
pub mod land;
pub mod landed;
pub mod list;
pub mod log;
pub mod merge;
pub mod naming;
pub mod own;
pub mod panes;
pub mod pr;
pub(crate) mod private_index;
pub mod procs;
pub mod publish;
pub mod rebase;
pub mod remove;
mod repo_config;
pub mod size;
pub mod snapshot;
pub mod train;
pub mod transfer;
pub mod trash;
pub mod turn;
pub mod workmux;

pub use create::{CreatePlan, CreateRequest, Source, Step};
pub use git::Error as GitError;
pub use hooks::{FailKind, StepCtx, StepError};
pub use inspect::{Inspection, Token};
pub use remove::{BranchOutcome, RemoveError, RemovePlan, RemoveStep, Removed};
pub use snapshot::Snapshot;

#[cfg(test)]
mod testing;

/// Called halfway through rewriting a worktree's files, with what is being
/// rewritten: a test's place to end the process.
#[doc(hidden)]
pub static HALFWAY: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

fn halfway(what: &str) {
    if let Some(call) = HALFWAY.get().filter(|_| cfg!(debug_assertions)) {
        call(what);
    }
}
