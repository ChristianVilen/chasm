# Vendored code

Parts of this crate were copied from draftmux and are maintained here. No
shared repository links them, so draftmux fixes have to be ported by hand.

## Source

- Repository: draftmux (`https://github.com/raine/draftmux`), MIT license, same
  author
- Commit: `805b567612489eb5d8341007a6ebbdc6f6812daf`; the last commit to touch
  `crates/claude-rpc` was `d389e5fe1cfaaa5ec23e38f596e1f3556e262aab`
- Crate: `crates/claude-rpc` (`draftmux-claude-rpc`)

## Files

| Chasm | draftmux | Copied |
| --- | --- | --- |
| `src/protocol.rs` | `src/protocol.rs` | `line`, `user_message`, `result_aborted`, `result_error`, and their tests |
| `../chasm-fake/tests/support/mod.rs` | `src/protocol.rs` | `Init`, `ModelInfo`, `control_request`, `control_success`, `permission_allow`, and the `Init` test |
| `../chasm-fake/tests/support/framing.rs` | `src/connection.rs` | `Closed`, `read_records`, `parse_record`, and the `framing` and `record_limit` tests |
| `../chasm-fake/src/bin/fake-claude.rs` | `src/bin/fake-claude.rs` | The whole file |
| `src/lib.rs` | `src/lib.rs` | The protocol notes on permission callbacks and closing stdin |

## Local changes

`protocol.rs`:

- `Content`, `user_message`, `result_aborted` and `result_error` are `pub`, so
  the daemon and `chasm-claude` can use them. The other items live in
  `chasm-fake`'s `tests/support/`, where the only code that uses them is.
- `Content` is defined here instead of being imported from `draftmux-agent`.
  It holds text and base64 images.
- `user_message` drops draftmux's `context` blocks and takes an optional
  `uuid`.
- Hook support is removed: `Hook`, `HookEvent`, `OnFailure`, `hooks`,
  `hook_id`, `hook_continue`, `hook_context`, `hook_block` and `hook_deny`,
  and `Init`'s `hooks_applied` and `hook_on_failure_supported` fields.

`../chasm-fake/tests/support/framing.rs`:

- `read_records` is `pub`. It passes a malformed record to the callback as
  `Err(Malformed)` instead of logging it to stderr, so a torn last line can be
  seen.
- The tests read through a one-byte `Read`. The original passed a one-byte
  `BufReader`, which `read_records` wraps in its own `BufReader`. Reads larger
  than the inner buffer go straight past it, so records were never actually
  split.

`fake-claude.rs`:

- The `<draftmux-instructions>` matching for user messages is removed.
- Printed lines keep the script's text instead of being re-serialized, so
  `### split` offsets and key order don't depend on serde_json's
  `preserve_order` feature. Only a rewritten control response is
  re-serialized.
- A user message's `uuid` is mapped like a control request's `request_id`:
  the script's uuid is replaced with the received one in printed and
  appended lines.
- New: `#` comment lines, the `$FAKE_CLAUDE_DIR/` path prefix for `append`
  and `write`, and the `### split`, `### raw`, `### kill` and `### args`
  directives.
- A misplaced doc comment for `claim` is fixed.

## Not copied

These are draftmux's process manager and draft rules. Chasm's shim and daemon
replace them: `agent.rs`, the rest of `connection.rs` (pipes, threads, tickets,
shutdown), `contract.rs`, `history.rs`, `images.rs`, `instructions.rs`,
`launch.rs`, `mcp.rs`, `oneshot.rs`, `policy.rs`, `session.rs`,
`transcript.rs`, the integration tests and their fixtures, and the
`draftmux-agent` and `draftmux-process` dependencies.

## Chasm additions

`src/scenario.rs`, `scenarios/` and `tests/scenarios.rs` are new. The scenario
frames are cut down from Claude Code 2.1.325 captures. The `background-task`
script is a recorded session with its stream deltas and status frames left
out; the full capture is in `crates/chasm-claude/fixtures/claude/2.1.325/stdio/`.
