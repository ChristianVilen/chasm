//! What a new worktree is made from, as it is picked or typed.

use chasm_protocol::WorktreeRef;

/// What was picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picked {
    /// A branch or pull request that has a worktree.
    Worktree(WorktreeRef),
    Branch(Branch),
    Pull(Pull),
    /// A new branch of this name.
    New(String),
}

/// A branch that exists and has no worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// As a create takes it: `search`, or `origin/search`.
    pub name: String,
    pub remote: Option<String>,
    pub author: String,
    pub at_ms: Option<i64>,
    /// Its open pull request's number.
    pub pull: Option<u64>,
}

/// A pull request opened as one, its branch being a fork's or not fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pull {
    pub number: u64,
    pub url: String,
    pub title: String,
}

/// What the picker knew of a branch or pull request that was picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    /// The pull request's title, or the branch's name.
    pub title: String,
    pub number: Option<u64>,
    pub author: String,
    pub at_ms: Option<i64>,
    /// `at_ms` is its last commit's time, not its pull request's last
    /// change.
    pub commit: bool,
}

/// A pull request typed: `#123`, or a GitHub pull request's URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedPull {
    pub number: u64,
    /// `owner/name`, in a URL.
    pub repo: Option<String>,
}

pub fn typed_pull(text: &str) -> Option<TypedPull> {
    let text = text.trim();
    if let Some(number) = text.strip_prefix('#') {
        let number = number.parse().ok()?;
        return Some(TypedPull { number, repo: None });
    }
    // `host/owner/name/pull/45` on github.com or an Enterprise host, then
    // perhaps `/files`, `?w=1` or `#issuecomment-2`.
    let rest = text.split_once("://").map_or(text, |(_, rest)| rest);
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let parts: Vec<&str> = rest.split('/').collect();
    let [host, owner, name, "pull", number, ..] = parts[..] else {
        return None;
    };
    if !host.contains('.') || owner.is_empty() || name.is_empty() {
        return None;
    }
    Some(TypedPull {
        number: number.parse().ok()?,
        repo: Some(format!("{owner}/{name}")),
    })
}

/// Whether git would refuse the name for a branch.
pub fn invalid_name(name: &str) -> bool {
    name.is_empty()
        || name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name.starts_with(['-', '/'])
        || name.ends_with(['/', '.'])
        || name.ends_with(".lock")
        || name == "@"
        || name.starts_with('.')
        || name.contains("/.")
        || name.contains(".lock/")
}
