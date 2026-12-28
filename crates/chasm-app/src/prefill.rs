//! What a new chat is filled in with.

use chasm_model::Harness;

/// What a new chat is filled in with, such as to start on an issue or pull
/// request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefill {
    pub harness: Option<Harness>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub prompt: String,
    /// Starts in a new worktree, not where the session is.
    pub worktree: bool,
    /// The issue it is about, kept with a worktree made for it.
    pub issue: Option<Issue>,
    /// The pull request a new worktree checks out.
    pub pull: Option<Pull>,
    /// Sends the prompt at once.
    pub send: bool,
    /// Starts with the model and effort the user last picked, as a new chat
    /// does: an action configured for GitHub items starts with its own.
    pub last_picked: bool,
}

/// An issue to make a worktree for, whose branch is named after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub number: u64,
    pub title: String,
}

/// A pull request to check out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pull {
    pub url: String,
    pub number: u64,
    pub title: String,
}
