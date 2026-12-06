//! One-shot requests, outside any subscription.

use chasm_model::{ItemId, SessionId};
use serde::{Deserialize, Serialize};

use crate::topic::TimelineRow;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FetchReq {
    /// A chunk of an item's full content (a tool output beyond its preview),
    /// starting `offset` UTF-8 bytes in, at most `max` bytes, cut at a
    /// character boundary.
    ItemContent {
        session: SessionId,
        item: ItemId,
        offset: u64,
        max: u32,
    },
    /// The last `tail` main-scope rows of a session, and with `preview` a
    /// [`PeekPreview`] of it. A preview needs no rows: send `tail: 0`.
    Peek {
        session: SessionId,
        tail: u32,
        #[serde(default, skip_serializing_if = "is_false")]
        preview: bool,
    },
    /// Up to `limit` past sessions of any harness matching `query`, most
    /// recently active first: those with a title, directory or message
    /// containing every word of it, the last word as a prefix unless the
    /// query ends in whitespace. An empty query lists the latest sessions.
    /// chasmd answers only a connection's latest search; one it skips for
    /// a later one fails as [`FetchError::Superseded`].
    SearchHistory { query: String, limit: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FetchBody {
    ItemContent {
        text: String,
        offset: u64,
        /// The whole content's length in bytes.
        total: u64,
    },
    Peek {
        rows: Vec<TimelineRow>,
        /// Present when asked for, even with nothing to show.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<PeekPreview>,
    },
    SearchHistory {
        hits: Vec<HistoryHit>,
        /// The index is still reading the history for the first time, so
        /// older sessions may be missing.
        #[serde(default, skip_serializing_if = "is_false")]
        indexing: bool,
    },
}

/// A coding agent whose sessions [`FetchReq::SearchHistory`] finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Harness {
    Claude,
    Pi,
    Agy,
    Codex,
}

/// One past session a search found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryHit {
    pub harness: Harness,
    /// The harness's own ID of the session.
    pub native_id: String,
    /// The name the harness gave it, else its first prompt; empty if it
    /// has neither.
    pub title: String,
    /// Byte ranges of `title` the query matches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub title_matches: Vec<(u32, u32)>,
    /// Where it ran, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// When it was last active, in Unix milliseconds.
    pub last_ms: i64,
    /// The newest message that matched, when one did rather than only the
    /// title or directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<HistorySnippet>,
    /// The chasm session that runs it, if one does: continuing it means
    /// showing that session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// How it continues outside chasm's sessions.
    pub resume: HistoryResume,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySnippet {
    /// The user's prompt, not the assistant's reply.
    #[serde(default, skip_serializing_if = "is_false")]
    pub user: bool,
    /// One line around the first match.
    pub text: String,
    /// Byte ranges of `text` the query matches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryResume {
    /// A new chasm session whose agent resumes Claude's session
    /// `native_id`: [`Action::NewSession`] with `resume`.
    ///
    /// [`Action::NewSession`]: crate::Action::NewSession
    Claude { native_id: String },
    /// A terminal running `command`, one `sh -c` argument, in the
    /// session's directory.
    Command { command: String },
}

/// A bounded, read-only glance at a session, for a hover: the latest user
/// prompt and assistant text of its main scope, found within a bounded
/// backwards search, and what currently blocks or failed it. A field is
/// absent when there is nothing to show or it lies beyond the search.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeekPreview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Excerpt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant: Option<Excerpt>,
    /// One line: the oldest open request, or why the session failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The plain-text start of a message, cut to a few lines and bytes at a
/// character boundary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Excerpt {
    pub text: String,
    /// The message goes on past `text`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    /// When the message was first observed, in Unix milliseconds.
    pub at_ms: i64,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FetchError {
    NotFound {},
    /// A later request of the same kind on the connection replaced it.
    Superseded {},
    Internal {
        message: String,
    },
}
