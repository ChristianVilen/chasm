//! Input to an iOS simulator and its UI tree, without a window or focus.
//!
//! - [`act`] does one thing as a transaction: resolve the target in a fresh
//!   tree, act, wait for the screen to settle and report what changed.
//! - [`tree`], [`diff`] and [`settle`] are the model it works with. Together
//!   with [`input`] and [`typing`] they have no Apple types and build on every
//!   platform.
//! - `simulator` (macOS) is the real device.
//!
//! # Parts taken from other projects
//!
//! The messages to the simulator's HID daemon and the accessibility snapshot
//! calls are adapted from Meta's [idb](https://github.com/facebook/idb), MIT
//! licence, Copyright (c) Meta Platforms, Inc. and affiliates. The notice
//! ships in THIRD_PARTY_LICENSES.

pub mod act;
pub mod capability;
pub mod diff;
pub mod geometry;
pub mod input;
pub mod keys;
pub mod settle;
#[cfg(target_os = "macos")]
pub mod simulator;
#[cfg(test)]
mod testing;
pub mod tree;
pub mod typing;
#[cfg(any(target_os = "macos", test))]
mod wire;
