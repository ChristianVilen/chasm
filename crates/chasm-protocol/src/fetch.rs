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
    Internal { message: String },
}
