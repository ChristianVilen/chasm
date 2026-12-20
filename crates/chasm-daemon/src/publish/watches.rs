//! Watch fetches: a session's or profile's watches, one watch's spec and
//! checks, and pages of findings.

use std::sync::Arc;

use chasm_protocol::{FetchError, FetchId, FetchReq};

use super::out::Conn;
use crate::Shared;

/// Answers a watch fetch on the fetch pool.
pub(super) fn fetch(shared: &Arc<Shared>, conn: &Arc<Conn>, req: FetchId, _what: FetchReq) {
    super::submit_fetch(
        &shared.pools.fetches,
        conn,
        req,
        super::Disconnect::Skip,
        move || {
            Err(FetchError::Internal {
                message: "chasmd doesn't keep watches".into(),
            })
        },
    );
}
