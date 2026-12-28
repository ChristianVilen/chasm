//! What the menu of a commit is for, from the changes panel and from a
//! commit's hash in a chat.

use chasm_model::GitReference;
use chasm_protocol::{HistoryCommit, WorktreeRef};

use crate::file_actions::Discards;

/// What a row's menu is for, or that of a commit's hash in a chat.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CommitMenu {
    pub reference: GitReference,
    pub commit: Option<MenuCommit>,
    /// It is the uncommitted changes', which can be discarded.
    pub discards: Option<Discards>,
    /// It is of a row, which the panel's keys and clicks act on.
    pub row: bool,
}

/// The commit a row's menu is for, when it is for one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MenuCommit {
    pub worktree: WorktreeRef,
    pub hash: String,
    /// Its whole message.
    pub message: String,
    /// The remote has it; none if that isn't known.
    pub pushed: Option<bool>,
}

impl MenuCommit {
    pub fn new(worktree: WorktreeRef, commit: &HistoryCommit) -> Self {
        Self {
            worktree,
            hash: commit.oid.clone(),
            message: match commit.body.trim() {
                "" => commit.subject.clone(),
                body => format!("{}\n\n{body}", commit.subject),
            },
            pushed: None,
        }
    }
}

impl CommitMenu {
    /// The menu of `commit` where a chat names it.
    pub fn named(worktree: WorktreeRef, commit: &HistoryCommit) -> Self {
        Self {
            reference: GitReference::commit(commit.oid.clone(), &commit.subject),
            commit: Some(MenuCommit::new(worktree, commit)),
            discards: None,
            row: false,
        }
    }
}
