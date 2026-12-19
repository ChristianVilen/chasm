# OpenCode ACP recordings

Captured on macOS arm64 on 2026-12-19 with the official
[`v2.4.4` release](https://github.com/anomalyco/opencode/releases/tag/v2.4.4)
(`opencode-darwin-arm64.zip`, SHA-256
`c625fe4af6a9351b80f11eecb3932a58484bd3c83dd71dfe4428fbe327317b7b`).
The setup follows [OpenCode's subprocess tests](https://github.com/anomalyco/opencode/blob/5b84793faccfc258d866080ae3d9bdc3586c6ae9/packages/cli/test/acp/subprocess.ts).

The two original files are `turns.jsonl` and `restart.jsonl`. The additional
`events.jsonl` capture uses 2.6.4 as described below.
Each file records one real `opencode acp` process. Each line contains
`t_ms` since launch, `dir` (`in` to stdin, `out` from stdout) and the parsed
JSON-RPC `msg`. The client and loopback Chat Completions provider are scripted.
Prompts, image, reasoning, text, tool arguments, token counts and the HTTP 429
are synthetic. OpenCode executed the tools and produced all outbound frames.
The recorder substitutes `/tmp/oc-fixture` for the temporary root and normalizes
the provider port if present. IDs and timestamps come from the disposable run.

## What to look for

Read `turns.jsonl` in order. Server request IDs can overlap client IDs.

- `initialize` advertises images, resume and fork. Steering support lives in
  the result's `_meta`. Both sides advertise `opencode/child-session-updates`.
- `session/new` returns model, effort and mode options. The client switches
  model and effort, enters plan mode and returns to build. Commands arrive
  asynchronously. The first prompt sends a one-pixel PNG, checked at the
  provider. Compare `usage_update` with the prompt result's `usage`.
- The shell permission answers select `once` and `reject`. Rejection produces
  a failed tool and a `cancelled` prompt without a client cancel. The question
  uses `elicitation/create` and receives `q0=Blue`.
- `opencode/session/child_update` carries status and nested thought and text
  updates. The child finishes after the initiating prompt returns.
- `_session/steering` returns `injected` during streaming. One `session/cancel`
  interrupts a rate-limit retry after `opencode/retry` appears. The next
  interrupts streaming text. `session/list` includes the child.

`restart.jsonl` shares the isolated store. A fresh process resumes the parent
without replay, prompts it, forks it and prompts the fork. Loading the parent
replays the image and steering text before the load response. The fork-only
prompt is absent. All three responses retain the selected model and effort.

The original two captures don't establish real provider billing, authentication, quota
headers, retry recovery, compaction, background shell behavior, or how a model
acts on steering. They cover one child depth and a single accepted form.

## Reproduce

Put the verified 2.4.4 executable named `opencode` first on PATH. From the
repository root, use Python 3.10+ and a fresh output directory.

```sh
recorder="$PWD/crates/chasm-opencode/fixtures/record.py"
out=$(mktemp -d)
(cd "$out" && python3 "$recorder" && jq -c . *.jsonl >/dev/null)
```

The recorder uses a fresh environment, home, XDG directories, workspace,
database and empty model catalog. Updates and model fetching are disabled.
`OPENCODE_FLAGS=-full_codemode` exposes the direct tools. Only `echo allowed`
is approved. Temporary session state is removed on exit. Compare events and
ID relationships across runs. Timing, IDs and background interleaving vary.
Inspect both files for unexpected paths, credentials and content before use.

## Live events on 2.6.4

Recorded on the same platform and date with OpenCode v2.6.4 (executable SHA-256
`e0b1bf9d9ff274667f11b3041672dd6ecde25e3ddd6dab2b178c3e7cdfb88593`).
Use the reproduction command above with that version and
`python3 "$recorder" events`. The only approved command in this mode is
`sleep 1 && echo blue`. The client opts into standard compaction updates.

- The simulated endpoint throttles once (429), then succeeds. OpenCode
  sends a scheduled retry and an explicit null before resuming output.
  A 400 and a quota 429 instead end their prompts with structured errors.
  The provider sets Retry-After and request quota headers. Only the retry
  delay reaches ACP. No real account, cost or quota was measured.
- The first /compact gets an invalid summary, the second a valid template.
  Both prompts return end_turn. The compaction updates carry the outcome.
- The real shell returns a completed tool call with running metadata.
  After the prompt response, the session wakes and sends thought and text
  chunks without a shell exit notice, usage or another prompt response.
  The final mode request lets the recorder drain those pending frames.

Run `python3 "$recorder" child` with the same executable for `child.jsonl`.
The simulated provider delegates a task and asks the child to run
`echo allowed`, the only approved command. The permission request arrives
after the parent's prompt response. Its tool ID includes the child session
prefix, as do the child's tool updates. Repeated mode requests drain the
child updates and the parent's subsequent wake.

Run `python3 "$recorder" cards` for `cards.jsonl`, using the same stock
2.6.4 executable and local provider. The recorder seeds a file, reads it
with the native `path` argument, rejects `touch denied-marker.txt` and
verifies that its file is absent. It approves a command that prints a line
and exits 7. The denied prompt reports `cancelled`. The executed command
reports tool status `completed` and supplies the exit code in metadata.
The requested `apply_patch` is unavailable with this provider setup, but
the tool frames still carry its patch input and location. The capture ends
with `session/load` replaying the recorded calls.
