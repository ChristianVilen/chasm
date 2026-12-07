# Codex app-server recordings

Real `codex app-server` sessions (codex-cli 0.172.0, its app-server
protocol v2, source tag `rust-v0.172.0`, macOS), with the recording user's
own config, `AGENTS.md`, hooks and MCP servers loaded, as Chasm runs Codex.
Each `*.ndjson` file is one Codex process. Every line is one JSON object:

```json
{"t_ms": 333, "dir": "in", "msg": {"id": "chasm-turn-333", "method": "turn/start", "params": {"threadId": "…", "input": […]}}}
```

- `t_ms`: milliseconds since the process was spawned.
- `dir`: `in` is what the client wrote to Codex's stdin, `out` is Codex's
  stdout. Non-JSON stdout would be stored as `{"raw": "<line>"}`; none
  occurred.
- `msg`: the request, response or notification.

`tool-approval` ran with `-c approval_policy="on-request" -c
sandbox_mode="read-only"`, as Chasm runs a session that asks for
approvals; the others with `approval_policy="never"` and
`sandbox_mode="danger-full-access"`, as Chasm runs one that doesn't, except
`session`, which asked too.

The recordings were trimmed before they were committed, keeping the
order and shape of every line:

- The opening exchange is in the order Chasm writes it: `initialize`, then
  `initialized`, `skills/extraRoots/set`, `model/list`, `config/read` and
  the thread. Where a recording didn't set the skills root or read the
  configuration, its request and answer were added. Chasm spools only the
  `developer_instructions` of a `config/read` answer, as the rest holds
  the user's credentials, so the answers are what it spools: an empty
  `config`. The model list is cut to three models.
- Account, rate-limit, remote-control and hook notifications are dropped,
  and all but the first MCP server's startup. A `skills/list` that checked
  the skills root's skill was found is dropped from `settings`.
- Home, scratch and skill paths, the host name and the installation ID
  are replaced.

The recorded threads' rollouts were deleted from Codex's sessions
directory afterwards.

| File | What it shows |
|---|---|
| `tool-approval` | a command (`touch b.txt`) the read-only sandbox blocks: `item/commandExecution/requestApproval` answered `accept`, the command's item completing, then the reply |
| `session` | a file `apply_patch` adds, gated by `item/fileChange/requestApproval` (which offers `acceptForSession`); a turn started with its own model and effort; a turn interrupted by its turn ID while text streams |
| `settings` | `thread/settings/update` of the model, then of the effort; a turn on them; a turn interrupted with an empty turn ID |
| `resume` | a new process resuming `session`'s thread with `thread/resume` and `excludeTurns`, and a turn in it |
