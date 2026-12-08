//! The wire format of Claude Code's stream-json mode, and scripted
//! scenarios for testing against it without a real `claude`.
//!
//! chasm runs claude as
//!
//! ```sh
//! claude -p --input-format stream-json --output-format stream-json \
//!   --verbose --include-partial-messages --include-hook-events \
//!   --replay-user-messages --permission-prompt-tool stdio \
//!   --allow-dangerously-skip-permissions
//! ```
//!
//! JSONL user messages and control requests go to stdin;
//! conversation frames, control responses and incoming callbacks come from
//! stdout. [`protocol`] builds the stdin lines and reads the few envelope
//! fields that need interpreting. [`framing`] splits stdout into records.
//! Conversation frames stay `serde_json::Value`, so fields and frame types
//! the CLI adds pass through.
//!
//! The `fake-claude` binary plays scripts in place of `claude`;
//! [`scenario`] installs the checked-in ones. See `VENDORED.md` for where
//! this code came from.
//!
//! Protocol notes, as observed (the first two from draftmux, against
//! Claude Code 2.1.293):
//!
//! - Permission callbacks (`can_use_tool`) arrive as control requests on
//!   stdout and block the run until answered. The CLI withdraws a pending
//!   one with `control_cancel_request`.
//! - Closing stdin doesn't cancel a run; the CLI finishes it first.
//! - `--resume <id>` keeps the session id. Synthetic lines for a call cut
//!   off by a crash go to the session JSONL only, never to stdout.

pub mod framing;
pub mod protocol;
pub mod scenario;
