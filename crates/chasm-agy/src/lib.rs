//! Antigravity's CLI (`agy`) as a chasm harness, over its ACP server,
//! `agy acp`.
//!
//! - [`Agy`]: agy's [`Dialect`](chasm_acp::Dialect): its tool names and
//!   input keys, its questions as form elicitations ([`form`]), and its
//!   failure messages.
//! - [`gate`]: whether an `initialize` result is an agy chasm can run.
//! - [`launch`]: its command line and environment.
//! - [`models`]: its models, with their thinking levels as efforts.
//! - [`transcript`]: how a line of a conversation's transcript reads.
//! - [`child`]: a detached subagent's transcript as items of its own
//!   scope, its calls mapped as [`Agy`] maps the agent's.
//!
//! `fixtures/` holds recordings of the real agy 1.5.25; see its README.

pub mod child;
mod dialect;
pub mod form;
pub mod gate;
pub mod launch;
pub mod models;
pub mod transcript;

pub use dialect::{Agy, step_kind, tool_input, tool_kind, tool_name};

use chasm_acp::AcpMapper;
use chasm_model::RunSeq;

/// The mapper of one agy run.
pub fn mapper(run: RunSeq) -> AcpMapper<Agy> {
    AcpMapper::new(run, Agy)
}
