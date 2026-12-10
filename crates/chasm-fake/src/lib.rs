//! Test support: the scripted fake agents (`fake-claude`, `fake-codex`,
//! `fake-pi`, `fake-agy`), their scenarios, the golden tests of the
//! adapters, and locating the binaries tests run. Nothing here ships, so
//! only dev-dependencies and the fakes' own binaries use this crate.

pub mod agy;
pub mod claude;
pub mod codex;
pub mod golden;
pub mod locate;
pub mod pi;
pub mod run;
pub mod scenario;
