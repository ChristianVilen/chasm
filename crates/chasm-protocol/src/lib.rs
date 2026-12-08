//! The chasmd socket protocol: what the app and `chasm ctl` exchange with
//! chasmd.
//!
//! A client sends [`ClientMsg`]s and chasmd answers with [`ServerMsg`]s. Each
//! message is one JSON value inside a `chasm_shim_protocol` frame (length,
//! CRC-32, 16 MiB cap); see [`wire`]. The event and item types come from
//! [`chasm_model`], re-exported here.
//!
//! # Model
//!
//! - Clients subscribe to [`Topic`]s. chasmd answers with a [`TopicSnapshot`],
//!   then [`Op`]s. `Snapshot`, `Delta` and `PageAdded` carry a `seq` that
//!   starts at 0 with a subscription's first message and grows by exactly 1
//!   with each, through `Building` snapshots and resets alike. A gap is a
//!   bug: the client resubscribes. Reconnecting means resubscribing; there
//!   is no resume.
//! - Every published row is bounded in size: previews stand in for large
//!   content, which [`FetchReq::ItemContent`] reads in chunks, so a snapshot
//!   stays far below the frame cap.
//! - Timeline rows carry an [`ItemRev`] and a [`TimelinePos`]. The position
//!   orders rows and never changes while the epoch holds, except that a
//!   rewind projects the session's timeline again and resets its
//!   subscriptions ([`ResetReason::Rewound`]); the revision grows with every
//!   change. [`Op::Append`]'s `base_len` counts UTF-8 bytes.
//! - Commands are [`Action`]s under a client-chosen [`ActionId`]. Retrying an
//!   ID returns the stored [`ActResult`]; the same ID with another payload is
//!   rejected.
//!
//! # Versioning
//!
//! [`PROTOCOL`] is exchanged in `Hello` and `Welcome` and is independent of
//! the build. What the app, CLI and chasmd do when their versions differ is
//! in `docs/compatibility.md`. Within a protocol version messages evolve
//! additively only:
//!
//! - Fields may only be added as optional or defaulted
//!   (`#[serde(default)]`). Existing fields are never renamed, removed or
//!   retyped, and no required field is ever added.
//! - Decoders ignore fields they don't know. Never use
//!   `#[serde(deny_unknown_fields)]`.
//! - Enums are externally tagged (`{"Variant":{...}}`). A variant that may
//!   gain data is a struct variant, written `Variant {}` when empty, never a
//!   unit or tuple variant: those can't gain fields. A newtype variant wraps
//!   a struct or enum that can.
//! - A new variant fails to decode on an older peer, with no fallback: never
//!   use `#[serde(other)]`. An unknown op therefore fails its whole `Delta`
//!   and an unknown action its whole `Act`, and the receiver resets the
//!   subscription or rejects the action instead of skipping it;
//!   [`wire::routing`] recovers which. A peer sends a new variant only when
//!   the protocol its peer reported includes it.
//!
//! # Differences from the design sketch
//!
//! - `ReadSpool` is [`FetchReq::ItemContent`]: chasmd serves an item's
//!   decoded text in chunks, so the UI never parses provider frames.
//! - `Verify` is left out until it is built; it arrives as a new variant.
//! - The `Workspace` topic carries each worktree's windows and splits as a
//!   typed [`layout::WorktreeLayout`] row, the channel's selected worktree,
//!   and an opaque UI state blob chasmd stores for the app.
//! - `chasm ctl` speaks this protocol too, as [`ClientKind::Ctl`]: its
//!   administrative requests travel as JSON in [`ClientMsg::Ctl`].
//! - [`ServerMsg::Refused`] answers a `Hello` or `ShutdownForUpgrade` chasmd
//!   won't accept.

mod action;
mod fetch;
mod index;
mod jobs;
pub mod layout;
mod live;
mod msg;
pub mod queue;
mod schedule;
mod session_info;
mod topic;
pub mod wire;

pub use action::*;
pub use fetch::*;
pub use chasm_model::{
    self as model, ActionId, DividerId, Harness, InstanceId, PaneId, RunSeq, SessionId, TerminalId,
    WindowId,
};
pub use index::*;
pub use jobs::*;
pub use live::*;
pub use msg::*;
pub use schedule::*;
pub use session_info::*;
pub use topic::*;

/// Version of this protocol, exchanged in `Hello` and `Welcome`.
///
/// chasmd speaks only this version and refuses a `Hello` whose range lacks
/// it, so a client built for an older version is stopped at the handshake
/// instead of failing on rows it can't decode. Version 2 added terminals,
/// version 3 window layouts, version 4 `AttentionCleared`, version 5 snooze,
/// version 6 settle, version 7 history search, version 8 session harnesses
/// and harness-neutral always-allow offers, version 9 harness availability,
/// harness choice and approval modes, version 10 pull requests and
/// `Focused`, version 11 plan usage, version 12 prompt attachments,
/// version 13 worktree operations, version 14 a new worktree's session
/// made before its setup and branches named in the background, version 15
/// settling and fencing a worktree being removed, version 16 worktrees
/// of pull requests, version 17 forking a session from a reply, version 18
/// blocked terminal runs, version 19 a session's prompts on unloaded pages
/// and a new worktree's harness, version 20 the configured text size,
/// version 21 rewinding a session to before one of its prompts, version
/// 22 browsing past sessions and forking one, version 23 reviewing a
/// worktree's changes, version 24 the tool calls of past sessions,
/// version 25 forking those of every harness that forks, version 26
/// handing a session over to another harness, version 27 waiting for a
/// worktree's files to change, version 28 ending such a wait, version 29
/// the configured keys and popups and one-shot command popups, version 30
/// heartbeats, version 31 why an ended session's agent has no process,
/// version 32 ending a heartbeat by its id alone, version 33 what jobs use
/// and dismissing a runaway, version 34 stopping a process working in a
/// worktree, version 35 stopping an idle agent's process, version 36 the
/// ports jobs listen on and the removed worktrees strays work in, version
/// 37 stopping a job, version 38 the policy a worktree's removal is
/// checked by and cleanup's candidates, version 39 which processes
/// outside chasm the sidebar lists, version 40 a worktree's size, version
/// 41 a session's debug info, version 42 removal on merge and what an app
/// shows.
pub const PROTOCOL: u16 = 42;
