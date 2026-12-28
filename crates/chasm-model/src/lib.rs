//! The event and transcript model of a chasm session, as types.
//!
//! A provider mapper turns raw evidence into [`CanonicalEvent`]s; the
//! [`reducer`] folds them into [`Item`]s and a [`LiveState`]. This crate holds
//! the types and the reducer: no I/O, no clocks, no ID generation.
//!
//! # Identity
//!
//! - A [`SessionId`] is a ULID allocated before the session's first run: ⌃T
//!   creates a session that shows in the sidebar and keeps its draft, and its
//!   first run launches on the first send. Session and run identities are
//!   therefore separate; a session may have no runs, and
//!   [`LiveState::run`] is [`RunState::NotStarted`] until one starts.
//! - A run is a [`RunSeq`] within its session, from 1. Turns, requests and
//!   spool positions are run-scoped.
//! - ULID IDs use the `ulid` crate without default features; crates that
//!   generate IDs enable its `std` feature for `Ulid::generate`. The wire
//!   form is the canonical 26-character uppercase string, and decoding
//!   rejects any other spelling, so one ID has one text form in every table.
//! - [`ActionId::user_uuid`] maps a client action ID to the `uuid` chasm puts
//!   on the user message the action sends: the ULID's 128 bits spelled as a
//!   UUID, losslessly. The pending bubble, the outbox row and the echoed
//!   `user:<uuid>` item therefore share one ID.
//!
//! # Item granularity
//!
//! - One item per content block of an assistant message:
//!   `msg:<message_id>:<block>`. `block` is the block's zero-based position
//!   among all content blocks of that provider message, in order, across
//!   every final `assistant` frame carrying the message ID (Claude sends one
//!   frame per block, each with the block alone). That equals the stream's
//!   `content_block` index, so a live decode and a rebuild that skips stream
//!   deltas agree.
//! - A tool call and its result are one item, `tool:<tool_use_id>`: completed
//!   when the call is complete, then given its result by
//!   [`CanonicalEvent::ItemResult`] under the same ID. A subagent (`Task`),
//!   todo list (`TodoWrite`) or plan (`ExitPlanMode`) is the item of the tool
//!   call that carries it.
//! - A subagent's own items are in [`ScopeId::Agent`] with the subagent item
//!   as their parent.
//! - A blocking request is an item too, `req:<run>:<provider id>`, so its
//!   card and resolution stay in the transcript; a user message is
//!   `user:<uuid>`; items without a provider ID are keyed by their evidence
//!   position ([`ItemId::at`]).
//! - File edits are tool calls. A turn may also report their combined diff.
//!
//! # Live state
//!
//! [`LiveState`] holds the latest run and its state, the turn state and the
//! latest turn, the provider session the next resume continues, open requests, background
//! tasks, the agent's task list, its model and context size, usage and rate
//! limit. The task list, model and context carry across runs. Written request IDs and partial-line tails are
//! the daemon's own bookkeeping and are not part of it.
//!
//! # Compatibility
//!
//! These types cross the chasmd socket and the cache, so they follow the
//! `chasm-protocol` rules: enums are externally tagged; a variant that might
//! gain data is a struct variant (`Idle {}`), never a unit or tuple variant;
//! fields are added only as optional or defaulted; unknown fields are ignored
//! and unknown variants fail to decode.

pub mod async_questions;
mod attachment;
mod backend;
pub mod browser_note;
pub mod config;
pub mod diff;
pub mod envelope;
mod error_label;
mod event;
mod file_mention;
mod git_reference;
mod github_mention;
mod grant;
mod harness;
mod id;
mod item;
pub mod link;
mod live;
mod model_name;
mod partial_json;
mod preview;
mod prompt;
pub mod reducer;
pub mod review_prompt;
mod run;
mod session_mention;
mod spool;
pub mod status_bar;
mod time;
mod title;
mod tool_image;
mod worktree_mention;

pub use attachment::*;
pub use backend::*;
pub use diff::hunks;
pub use error_label::error_label;
pub use event::*;
pub use file_mention::quoted_path;
pub use git_reference::*;
pub use github_mention::*;
pub use grant::*;
pub use harness::*;
pub use id::*;
pub use item::*;
pub use live::*;
pub use model_name::*;
pub use preview::*;
pub use prompt::*;
pub use run::*;
pub use session_mention::*;
pub use spool::*;
pub use time::*;
pub use title::*;
pub use tool_image::*;
pub use worktree_mention::*;
