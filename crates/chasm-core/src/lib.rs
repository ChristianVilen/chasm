//! Shared, UI-free building blocks for chasm's binaries.

// Children start through spawn (see clippy.toml), except in tests.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod attachments;
pub mod channel;
pub mod clock;
pub mod crash;
pub mod daemon;
pub mod fds;
pub mod fuzzy;
pub mod new_project;
pub mod skill;
pub mod spawn;

/// Names, in an agent run's environment, the chasm session the run belongs
/// to: what `chasm agent` run by the agent marks as the caller, and names as
/// the sender of the prompts it sends.
pub const SESSION_ENV: &str = "CHASM_SESSION";
/// Names, in an agent run's environment, the worktree that owns the
/// session's directory, as git lists it: where `chasm terminal create` run by
/// the agent puts its terminal.
pub const WORKTREE_ENV: &str = "CHASM_WORKTREE";
