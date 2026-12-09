//! Antigravity's CLI (`agy`) as a chasm harness, over its ACP server,
//! `agy acp`.
//!
//! - [`Agy`]: agy's [`Dialect`](chasm_acp::Dialect): its tool names and
//!   input keys, its questions as form elicitations ([`form`]), and its
//!   failure messages.
//! - [`gate`]: whether an `initialize` result is an agy chasm can run.
//! - [`launch`]: its command line and environment.
//! - [`models`]: its models, with their thinking levels as efforts.
//! - [`scenario`]: the scripts `fake-agy` replays.
//!
//! `fixtures/` holds recordings of the real agy 1.5.25; see its README.

mod dialect;
pub mod form;
pub mod gate;
pub mod launch;
pub mod models;
pub mod scenario;

pub use dialect::{Agy, normalise_input, tool_kind};

use chasm_acp::AcpMapper;
use chasm_model::RunSeq;

/// The mapper of one agy run.
pub fn mapper(run: RunSeq) -> AcpMapper<Agy> {
    AcpMapper::new(run, Agy)
}
