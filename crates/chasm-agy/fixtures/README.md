# agy ACP recordings

Real `agy acp` sessions (agy 1.5.25, macOS), recorded by `scenarios.py`
through `record.py`. Each `*.ndjson` file is one `agy acp` process. Every
line is one JSON-RPC frame:

```json
{"t_ms": 4727, "dir": "in", "msg": {"jsonrpc": "2.0", "id": "1", "result": {}}}
```

- `t_ms`: milliseconds since the process was spawned.
- `dir`: `in` is what the client wrote to agy's stdin, `out` is agy's
  stdout. Non-JSON stdout would be stored as `{"raw": "<line>"}`; none
  occurred.
- `msg`: the frame exactly as written or read.

The client sends `initialize` with `fs` read/write `false` and
`terminal: false`. The `question-form` and `skip-question-form` sessions
also advertise `elicitation: {form: {}}`. Every session runs in a scratch
directory (`/private/tmp/agy-spike-carj/work`), on agy's default store
(`~/.gemini/antigravity-cli`), with `--disable-telemetry` and
`AGY_CLI_DISABLE_AUTO_UPDATE=true`. The recorded conversations were
deleted from the store after recording, so their session IDs no longer
resolve.

| File | What it shows |
|---|---|
| `tool-run-allow` | `run_command` approval answered `allow`; result and reply |
| `approval-deny` | the same approval answered `deny`; tool `failed`, turn ends without text |
| `approval-edit` | `write_file` approvals (diff `content`, `locations`) and commands over two turns; no `allow_always` option was offered |
| `question` | `ask_question` without the form capability: the question arrives as message text, the turn ends, and the next prompt (`2`) answers it |
| `question-form` | `elicitation/create` form with a single-choice and a multi-select question, answered with `action: accept` |
| `cancel-mid-tool` | `session/cancel` during `sleep 30`; tool `failed`, `stopReason: cancelled`; the next prompt works |
| `steer` | a second `session/prompt` while a tool runs: the first prompt answers `end_turn` at once, the second carries the rest of the turn |
| `resume-1`, `resume-2` | a session created and prompted in one process, then `session/resume`d and prompted in a new one |
| `resume-not-found` | `session/resume` of an unknown ID (`-32603`), then `session/prompt` on it (`-32002 Session not found`) |
| `slash-command` | `/compact` as prompt text: a silent turn |
| `slash-skill` | `/plan <text>` as prompt text: expanded by agy |
| `clear` | a second `session/new` in the same process, as chasm's `/clear` writes it (agy 1.6.1): the new session doesn't know the first one's conversation |
| `skip-tool-run` | `--dangerously-skip-permissions`: no permission request, no `pending` status |
| `skip-question-form` | `--dangerously-skip-permissions` with the form capability: questions still ask |
| `concurrent-a`, `concurrent-b` | two processes on the default store; `b` starts and runs a turn while `a` is inside a 20 s tool |
| `concurrent-pps-a`, `concurrent-pps-b` | the same with `--process-per-session` |
| `crash-resume-1`, `crash-resume-2` | `SIGKILL` of agy inside a running tool, then `session/resume` from a new process |

Each recording is also a `fake-agy` script as it stands (see
`chasm-fake`'s `src/agy.rs` for the format and for the scenarios built from them and
from `../scenarios/`). `tests/golden.rs` decodes every recording into
snapshots under `tests/golden/`; rewrite them with `CHASM_BLESS=1`.

## Re-recording

Re-recording spends agy quota and writes conversations to the default
store. Delete them afterwards with `agy conversations clean -y <id>...`
(each run prints `SESSION <id>` on stderr). That command leaves
`brain/<id>/`, which has to be removed separately.

```sh
work=$(mktemp -d)
python3 -I crates/chasm-agy/fixtures/scenarios.py tool-run-allow OUT_DIR "$work"
```

`AGY_SPIKE_LOGS=DIR` makes the concurrency and crash scenarios pass
`--log-file` to agy. Those logs contain the signed-in account's email
address, so keep them out of the repository. `AGY_BIN` overrides the
`agy` binary.
