//! The `PullReview` topic: the open review threads of the pull request of a
//! worktree's branch, as GitHub has them, and what the user did with each.
//!
//! chasmd reads GitHub only while a connection holds the topic. A read that
//! fails leaves the last good one in place, with why it failed beside it, so
//! no threads always means there are none. Where a thread is in the files
//! here is asked for apart from it
//! ([`FetchReq::PlaceThreads`](crate::FetchReq::PlaceThreads)), as that is
//! git's to tell and needs no network.

use chasm_model::{ActionId, SessionId};
use serde::{Deserialize, Serialize};

/// A pull request, whichever worktree or branch it is seen from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PullRef {
    /// github.com or a GitHub Enterprise host.
    pub host: String,
    /// The repository it is into, lowercased.
    pub owner: String,
    pub name: String,
    pub number: u64,
}

/// The review of the pull request of a worktree's branch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullReview {
    /// The open pull request; `None` while none is known: the branch has
    /// none, or `failure` says why it couldn't be looked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<PullRef>,
    /// The commits the threads were read at; `None` before the first good
    /// read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<ReviewedAt>,
    /// GitHub is being asked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reading: bool,
    /// Why the last read failed. `threads` are then of the one before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<ReviewFailure>,
    /// The open threads, in GitHub's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<ReviewThread>,
    /// Grows when fetching commits the threads are on, which the repository
    /// here lacked, is over or may be tried again: where the threads are is
    /// then to be asked again.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fetched: u32,
}

/// What a read of the threads was of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewedAt {
    /// The pull request's last commit.
    pub head: String,
    /// The last commit of the branch it is into.
    pub base: String,
    pub read_ms: i64,
}

/// Why the threads couldn't be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewFailure {
    /// There is no `gh` to run.
    NoGh {},
    /// `gh` has no credentials for `host`, or they were refused.
    SignedOut { host: String },
    /// The account can't see the repository or the pull request.
    NoAccess {},
    /// The repository's organisation wants the account to sign in with it.
    OrgSignIn {
        /// The page to do that on, if GitHub named one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    RateLimited {
        /// When GitHub answers again, if it said so.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_ms: Option<i64>,
    },
    /// GitHub couldn't be reached.
    Offline {},
    /// GitHub didn't answer in time.
    TooSlow {},
    /// Anything else, in words.
    Other { message: String },
}

/// Which version of a file a thread's lines are of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReviewSide {
    /// Lines the pull request removed.
    Old,
    New,
}

/// An open review thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewThread {
    /// GitHub's id of it.
    pub id: String,
    pub path: String,
    pub on: ThreadOn,
    /// The comments, oldest first; at least one.
    pub comments: Vec<ReviewComment>,
    pub state: ThreadState,
    /// It goes with what is sent next, which one that was sent can again.
    pub checked: bool,
    /// How many of `comments`, the last ones, came after it was last looked
    /// at ([`LookedAtThreads`](crate::Action::LookedAtThreads)), left out or
    /// sent.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub new: u32,
    /// How many of them came after it last went to an agent, if it did: none
    /// was given them, though they may wait in a queue.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub since_sent: u32,
}

/// What of its file a thread is on.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThreadOn {
    File {},
    Lines(ThreadLines),
}

/// The lines a thread is on, as numbered in the pull request.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ThreadLines {
    pub side: ReviewSide,
    /// The first line of a range on one side; it holds only if the text of
    /// `hunk` agrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<u32>,
    /// The last line.
    pub line: u32,
    /// The commit whose lines the numbers count, or for old ones, whose
    /// start: the pull request's last if there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The part of the diff it was written on, which ends with `line`: a
    /// `@@` line, then lines led by ` `, `-` or `+`.
    pub hunk: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewComment {
    /// GitHub's id of it.
    pub id: String,
    /// `None` for an account that is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bot: bool,
    /// The account `gh` is signed in to wrote it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mine: bool,
    pub created_ms: i64,
    pub url: String,
    /// Its Markdown.
    pub body: String,
}

/// What became of a thread here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThreadState {
    /// Nothing yet, or it was taken back.
    Open {},
    /// It is in prompt `prompt`, which waits in the session's queue.
    Queued {
        session: SessionId,
        prompt: ActionId,
    },
    /// It went to the session's agent.
    Sent {
        session: SessionId,
        prompt: ActionId,
        at_ms: i64,
    },
    /// The prompt it was in left the session's queue for the draft, as the
    /// user had changed its text. No agent has got it.
    Drafted { session: SessionId },
    /// `prompt`, which it went in last, didn't reach the session's agent.
    Failed {
        session: SessionId,
        prompt: ActionId,
    },
}

/// A thread as far as a comment of it was seen, for the actions about it: a
/// later comment is news.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSeen {
    pub thread: String,
    /// Its last comment.
    pub comment: String,
    /// The prompt its state named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<ActionId>,
}

/// A thread to find in the files here
/// ([`FetchReq::PlaceThreads`](crate::FetchReq::PlaceThreads)).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ThreadSpot {
    pub thread: String,
    pub path: String,
    pub on: ThreadOn,
}

/// Where a thread is in the files here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedThread {
    pub thread: String,
    /// The path of its file here, which can have been renamed since: among
    /// the files now, or for lines the pull request removed, in what the
    /// branch's changes start from. The pull request's if it isn't here.
    pub path: String,
    pub at: Place,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Place {
    /// On lines `first` to `last` of the content `blob` (git's full id) of
    /// the file, before the branch's changes or now, as `side` says. The
    /// lines of any other content aren't known to be these.
    Lines {
        side: ReviewSide,
        blob: String,
        first: u32,
        last: u32,
    },
    /// On the whole of its file.
    File {},
    Nowhere {
        why: Unplaced,
    },
}

/// Why a thread has no line here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Unplaced {
    /// Its lines changed, or can't be told from others like them.
    Changed {},
    /// The file isn't there any more.
    FileGone {},
    /// The pull request's last commit isn't in the repository here.
    HeadMissing {},
    /// What the pull request starts from, whose lines it removed, isn't, or
    /// can't be told.
    BaseMissing {},
    /// The commit that tells is being fetched ([`PullReview::fetched`]).
    Fetching {},
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}
