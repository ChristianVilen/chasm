//! Shared, UI-free building blocks for chasm's binaries.

// Children start through spawn (see clippy.toml), except in tests.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod attachments;
pub mod channel;
pub mod clock;
pub mod crash;
pub mod daemon;
pub mod new_project;
pub mod spawn;
