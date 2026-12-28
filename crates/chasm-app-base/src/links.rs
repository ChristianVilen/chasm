//! The links the app copies, in its channel's scheme
//! ([`chasm_model::link`]): a session's, a turn's and a folder's.

use std::path::Path;

use chasm_model::link::{self, Link, LinkError};
use chasm_model::{SessionId, SessionMention};

/// The scheme of this app's channel, which `main` sets; stable's where
/// nothing did.
pub fn scheme() -> &'static str {
    link::scheme().unwrap_or(link::STABLE_SCHEME)
}

/// The link of `session`, or one turn of it.
pub fn session(mention: SessionMention) -> String {
    link::session_link(scheme(), mention)
}

/// The link of the whole `session`.
pub fn whole_session(session: SessionId) -> String {
    self::session(SessionMention {
        session,
        turn: None,
    })
}

/// The link of the folder `path`; an error says why no link can name it.
pub fn folder(path: &Path) -> Result<String, LinkError> {
    Link::Open(path.to_owned()).format(scheme())
}
