//! Watch actions: proposing, confirming, pausing, resuming and stopping a
//! session's watches.

use super::*;

pub(super) fn decide(
    _env: Env<'_>,
    _fx: &mut Effects,
    _prepared: Prepared,
    _action: &Action,
) -> rusqlite::Result<ActResult> {
    Ok(rejected(Rejection::Unsupported {}))
}
