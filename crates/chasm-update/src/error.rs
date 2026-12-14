//! What can go wrong, grouped by what a frontend shows for it.

use std::io;
use std::path::Path;

use crate::install::NotUpdatable;

/// An update step's failure. The variants are what a frontend tells apart:
/// a network failure is worth a retry, a verification failure means the
/// download is not to be trusted, and the rest name their cause.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The feed couldn't be reached or answered unexpectedly.
    #[error("{0}")]
    Network(String),
    /// Something downloaded isn't what the signed manifest describes: a bad
    /// signature, checksum, size, code signature or `--version`.
    #[error("not verified: {0}")]
    Verification(String),
    /// This build has no key to verify releases with.
    #[error(
        "this chasm has no release signing key, so it can't verify updates; \
         download releases from https://github.com/raine/chasm/releases"
    )]
    NoKey,
    /// This installation can't replace itself.
    #[error("{0}")]
    NotUpdatable(NotUpdatable),
    /// Another process is downloading or installing an update for the
    /// channel.
    #[error("another chasm is updating this channel; try again when it has finished")]
    Busy,
    #[error("cancelled")]
    Cancelled,
    /// Something failed after the new build replaced the installed one:
    /// it is on disk, and quitting and reopening chasm runs it.
    #[error("the update was installed, but {0}")]
    AfterSwap(String),
    /// Installing failed; the installed build is unchanged unless the
    /// message says otherwise.
    #[error("{0}")]
    Install(String),
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
}

impl Error {
    pub(crate) fn io(context: impl Into<String>) -> impl FnOnce(io::Error) -> Self {
        let context = context.into();
        move |source| Self::Io { context, source }
    }

    pub(crate) fn at(what: &str, path: &Path) -> impl FnOnce(io::Error) -> Self {
        Self::io(format!("{what} {}", path.display()))
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
