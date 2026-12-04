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
    /// The last `tail` main-scope rows of a session, for a hover preview.
    Peek { session: SessionId, tail: u32 },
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
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FetchError {
    NotFound {},
    Internal { message: String },
}
