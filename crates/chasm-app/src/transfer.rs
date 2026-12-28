//! Optional file copies, repository seeding/pairing, reverse return, and
//! `Since departure` provenance tracking (Plan E.3).
//!
//! Architecture:
//! - [`origin`]: durable `(HostId, ProjectId, worktree_path)` provenance store
//!   (`<data_dir>/transfer-origins.json`) linking remote snapshot tasks and
//!   returned local review worktrees back to their `TransferId` and
//!   `departure_tip`.
//! - [`machine`]: pure, sans-IO state machines for `Copy from This Mac…`,
//!   `Use current files`, and `Bring changes back…`, tagged with an `op_gen`
//!   epoch counter to drop stale async replies unconditionally.
//! - [`runner`]: thin GPUI orchestrator executing `SyncHub` RPCs via
//!   `fetch_then`/`act_then`, running blocking SSH bundle transfers off the
//!   command stream on background threads, and handing off snapshot launches to
//!   [`crate::remote_launch::RemoteLaunchCoordinator`].
//! - [`sheet`]: GPUI modal sheets rendering the state machines with shared
//!   [`crate::sheet`] widgets, `style::ty` roles, and theme color tokens.

mod failure;
pub(crate) mod machine;
pub(crate) mod runner;
pub(crate) mod sheet;

pub(crate) use chasm_app_state::transfer::{TransferOrigin, TransferOriginStore, origin};
pub(crate) use machine::{
    BringBackContext, LocalGitProject, SeedContext, UseCurrentFilesContext, local_git_projects,
};
pub(crate) use runner::attached;
pub(crate) use sheet::{TransferSheet, TransferSheetEvent};

#[cfg(test)]
mod tests;
