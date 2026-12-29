//! What the git tool writes to a worktree, and the state it names to do so.
//!
//! Every write says what the user saw, and is refused if that is no longer
//! so. A client reads [`GitState`] *before* the changes or commits it
//! shows with it: whatever moves in between then only refuses a write,
//! never lets it change something unseen.

use chasm_model::ActionId;
use serde::{Deserialize, Serialize};

use crate::index::is_default;

/// A worktree as the writes of [`GitAct`] name it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitState {
    /// HEAD's commit; none before the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// None when HEAD is detached, as while a rebase is stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Moves with HEAD, the branch and every uncommitted file.
    pub version: String,
    /// The uncommitted files by path, at most [`crate::MAX_CHANGED_FILES`].
    /// A renamed file is two, its old path deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<SeenFile>,
    /// Files past the limit, not listed.
    #[serde(default, skip_serializing_if = "is_default")]
    pub omitted: u32,
    /// Changes rebases set aside that aren't back in the files, the latest
    /// first. Those of a rebase that is stopped come back as it ends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set_aside: Vec<SetAside>,
    /// The latest discard on this branch, for [`GitAct::UndoDiscard`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discard: Option<ActionId>,
    /// The rebase that left HEAD where it is, for [`GitAct::UndoRebase`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebase: Option<ActionId>,
    /// The remote the branch is pushed to first, while no remote has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_remote: Option<String>,
}

/// An uncommitted file as it was seen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenFile {
    pub path: String,
    /// Moves whenever the file, or its place in the index, is written.
    pub version: String,
}

/// Changes a rebase set aside.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAside {
    /// The rebase, for [`GitAct::PutBack`].
    pub rebase: ActionId,
    /// The branch they were made on, and go back on.
    pub branch: String,
    pub files: Vec<String>,
}

/// The uncommitted changes a rebase may set aside, and where it goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenRebase {
    /// [`GitState::version`].
    pub version: String,
    /// The commit of the branch rebased onto.
    pub onto: String,
}

/// A write to a worktree. All but [`Self::Push`] are rejected as `Busy`
/// while an agent there runs a turn or waits on a request, unless
/// [`Self::Update`] says otherwise, and as
/// `WorktreeBusy` under another operation; what git fails at is
/// `WorktreeFailed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitAct {
    /// Takes uncommitted changes out of the files and the index. A copy is
    /// kept first, and without one nothing is touched. Refused during
    /// a merge or rebase, and for what can't be kept: a file in conflict,
    /// a submodule with changes of its own, a repository nothing tracks.
    /// Done with [`GitDone::Discarded`].
    Discard {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        head: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        what: Discard,
    },
    /// Puts back what `discard` took, its place in the index too. Refused
    /// with nothing written if one of its files changed since, or another
    /// branch is checked out. Work in other files stays. Done with
    /// [`GitDone::PutBack`].
    UndoDiscard { discard: ActionId },
    /// Puts the branch and the uncommitted changes back to before
    /// `rebase`, one with [`SeenRebase`] or finished by
    /// [`Self::ContinueRebase`]. Refused if HEAD, the branch or the
    /// uncommitted changes aren't what the rebase left. Done with
    /// [`GitDone::RebaseUndone`].
    UndoRebase { rebase: ActionId },
    /// Puts back the changes `rebase` set aside, on the commits there now.
    /// Refused with [`GitRefused::Conflicts`] if they conflict, unless
    /// `conflicts`: then the files get conflict markers, and one that has
    /// no lines to mark comes back as it was set aside. Refused if one of
    /// the files has other changes now. Done with [`GitDone::PutBack`].
    PutBack {
        rebase: ActionId,
        #[serde(default, skip_serializing_if = "is_default")]
        conflicts: bool,
    },
    /// Goes on with the stopped rebase, whoever started it, with the files
    /// as they are; `version` is [`GitState::version`]. Refused with
    /// [`GitRefused::Conflicts`] while files are in conflict: with markers
    /// left in them, or not text on both sides and not yet added. Done
    /// with [`crate::Created::Rebased`], or rejected as `RebaseStopped` at
    /// the next conflict.
    ContinueRebase {
        version: String,
        /// As `RebaseWorktree`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<chasm_model::SessionId>,
    },
    /// Puts the branch back to before the stopped rebase, then the changes
    /// it set aside. The files as they were are kept first. Done with
    /// [`GitDone::RebaseAborted`].
    AbortRebase { version: String },
    /// Pushes commit `head` of the branch checked out, `branch`. Never asks
    /// for a password, and sets the branch's upstream if it has none.
    /// Refused with [`GitRefused::Push`]. Done with [`GitDone::Pushed`].
    Push {
        branch: String,
        head: String,
        to: SeenRemote,
        /// Commits of the remote branch that `head` lacks may go.
        #[serde(default, skip_serializing_if = "is_default")]
        replace: bool,
    },
    /// Makes branch `name` at the detached HEAD, `head`, and checks it out.
    /// Done with [`GitDone::BranchCreated`].
    CreateBranch { name: String, head: String },
    /// Fetches the remote branch that `branch`, checked out, tracks, and
    /// moves the branch and its files forward to it, with the commits only
    /// `branch` has put on top. It is done or changes nothing: a conflict
    /// leaves no rebase behind. Never asks for a password and never pushes. Refused with [`GitRefused::Update`]. Done with
    /// [`GitDone::Updated`].
    Update {
        branch: String,
        /// Also while an agent works there.
        #[serde(default, skip_serializing_if = "is_default")]
        busy: bool,
    },
}

/// What a [`GitAct::Discard`] takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Discard {
    /// One hunk of `file`, as [`crate::FetchReq::ChangedFile`] showed it for
    /// the uncommitted changes, whitespace not ignored. The rest of the
    /// file stays.
    Hunk {
        file: SeenFile,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        old_path: Option<String>,
        hunk: chasm_model::Hunk,
    },
    /// All changes of these. For a renamed file, name both paths.
    Files { files: Vec<SeenFile> },
    /// Everything uncommitted; `version` is [`GitState::version`].
    All { version: String },
}

/// The remote branch to push to as it was seen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenRemote {
    pub remote: String,
    pub branch: String,
    /// Its commit; none for a branch the remote doesn't have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// What a [`GitAct`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitDone {
    Discarded {
        files: u32,
    },
    PutBack {
        files: u32,
        /// Those with conflicts marked, or left as they were set aside.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        conflicts: Vec<String>,
    },
    RebaseUndone {
        branch: String,
        /// Changes the rebase had set aside that aren't back in the files:
        /// the branch is, and [`GitAct::PutBack`] finishes it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set_aside: Option<Box<Returned>>,
    },
    RebaseAborted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        /// What became of the changes set aside, if there were any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set_aside: Option<Box<Returned>>,
        /// The ref of the files as they were before it.
        kept: String,
    },
    Pushed {
        remote: String,
        branch: String,
        /// The branch got its upstream.
        #[serde(default, skip_serializing_if = "is_default")]
        upstream: bool,
    },
    BranchCreated {
        name: String,
    },
    Updated {
        branch: String,
        /// The remote branch, such as `origin/main`.
        from: String,
        /// The commits it gained; 0 if it had them all.
        commits: u64,
        /// The commits of its own that were put on top of those.
        #[serde(default, skip_serializing_if = "is_default")]
        own: u64,
        /// Set if uncommitted changes it set aside meanwhile didn't all go
        /// back.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set_aside: Option<Box<Returned>>,
    },
}

/// What became of the changes a rebase set aside.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Returned {
    /// They are in the files again.
    Back { files: u32 },
    /// They are still aside ([`GitState::set_aside`]), as `conflicts` do
    /// with the commits there now, or for `message`.
    Kept {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        conflicts: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

/// Why a [`GitAct`] or a rebase with [`SeenRebase`] wasn't done.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitRefused {
    /// The worktree isn't as it was seen, or as the write to undo left it:
    /// `what` names the files that differ, or says so of HEAD.
    Changed {
        what: Vec<String>,
    },
    /// These files are in conflict.
    Conflicts {
        files: Vec<String>,
    },
    Push(PushRefused),
    Update(UpdateRefused),
}

/// Why a [`GitAct::Update`] moved nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateRefused {
    /// The branch tracks no remote branch.
    Untracked { branch: String },
    /// The branch's own commits conflict with those of `from` in `files`.
    /// The branch and its files are as they were.
    Conflicts {
        branch: String,
        from: String,
        files: Vec<String>,
    },
    /// These files have uncommitted changes, and `from` has other ones.
    Uncommitted { from: String, files: Vec<String> },
    /// The remote wants a sign-in git can't do unattended.
    SignIn { from: String, message: String },
    /// The remote couldn't be asked.
    Unreachable { from: String, message: String },
}

/// The first few of `files`, and how many more there are.
fn few(files: &[String]) -> String {
    const NAMED: usize = 3;
    let named = files[..files.len().min(NAMED)].join(", ");
    match files.len().saturating_sub(NAMED) {
        0 => named,
        more => format!("{named} and {more} more"),
    }
}

impl std::fmt::Display for UpdateRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Untracked { branch } => write!(f, "{branch} tracks no remote branch"),
            Self::Conflicts {
                branch,
                from,
                files,
            } => write!(
                f,
                "the commits of {branch} conflict with {from} in {}, so nothing changed",
                few(files)
            ),
            Self::Uncommitted { from, files } => write!(
                f,
                "{from} changes files that have uncommitted changes here: {}",
                few(files)
            ),
            Self::SignIn { from, message } => {
                write!(f, "git couldn't sign in to fetch {from}: {message}")
            }
            Self::Unreachable { from, message } => {
                write!(f, "git couldn't fetch {from}: {message}")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PushRefused {
    /// It would replace commits of the remote branch, which wasn't asked.
    Replaces {},
    /// The remote branch isn't at the commit seen, but at `commit`, if it
    /// is there. It was fetched.
    Moved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
    },
    /// The remote wants a sign-in git can't do unattended.
    SignIn { message: String },
    /// The remote refused it.
    Rejected { message: String },
}

impl std::fmt::Display for GitRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Changed { what } => write!(f, "changed meanwhile: {}", what.join(", ")),
            Self::Conflicts { files } => write!(f, "in conflict: {}", files.join(", ")),
            Self::Update(refused) => refused.fmt(f),
            Self::Push(PushRefused::Replaces {}) => {
                f.write_str("the push would replace commits on the remote")
            }
            Self::Push(PushRefused::Moved { .. }) => {
                f.write_str("the remote branch changed meanwhile")
            }
            Self::Push(PushRefused::SignIn { message }) => {
                write!(f, "git couldn't sign in to the remote: {message}")
            }
            Self::Push(PushRefused::Rejected { message }) => {
                write!(f, "the remote refused the push: {message}")
            }
        }
    }
}
