//! Turns at what a repository's worktrees share.
//!
//! Removals of one repository's worktrees run at the same time, but git
//! guards the config and the packed refs they all change with lock files it
//! waits for a second at most, and for the config's not at all: the one that
//! comes second fails. `git worktree prune`, too, would forget a worktree
//! another removal has moved and not yet unregistered. The short steps that
//! do any of this take turns. Each write of the config also takes one of its
//! own, as those outside a removal do (`repo_config`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// The turn at the repository whose common git directory is `git_dir`,
/// until dropped. Not to be held while a hook runs or files are deleted,
/// nor taken again by its holder.
pub fn take(git_dir: &Path) -> MutexGuard<'static, ()> {
    static TURNS: OnceLock<Mutex<HashMap<PathBuf, &'static Mutex<()>>>> = OnceLock::new();
    let turn = *TURNS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(git_dir.to_owned())
        // One for each repository, kept as long as the process runs.
        .or_insert_with(|| Box::leak(Box::default()));
    turn.lock().unwrap_or_else(PoisonError::into_inner)
}
