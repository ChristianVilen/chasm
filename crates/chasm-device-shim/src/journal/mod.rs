//! Writing the journal: the only code that puts anything in it.

mod recover;
mod redact;
mod writer;

pub use recover::RecoverError;
pub(crate) use recover::{Recovered, recover};
pub(crate) use writer::{Journal, Origin, Position, Privacy};

#[cfg(test)]
mod generated;
#[cfg(test)]
mod tests;
