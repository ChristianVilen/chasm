# Claude Code 2.1.325 captures

Real stdout from `claude` 2.1.325, decoded by `tests/golden.rs`. Personal
data is scrubbed: the account email is `user@example.com`, the home
directory is `/Users/user`, and the slash command, skill, agent and plugin
lists in init frames are empty.

- `user-uuid/`: prompts sent with a `uuid`, with `--replay-user-messages`,
  including a message sent twice (`dup_*`) and one with a non-UUID ID. The
  `.sent` files are what was written to stdin; `.session.jsonl` is Claude
  Code's session file afterwards.
- `subagent/`: one `Agent` call, with the subagent's own transcript in
  `session-sidecar/`.
- `resume/`: runs resumed with `--resume` and `--fork-session`, including
  session files whose last line was torn before resuming. `scripts/` holds
  the commands that recorded them.
- `stdio/`: sessions recorded by `drive.py`, each as `NAME.stdout.jsonl`
  and `NAME.script`. The script interleaves what was sent (`>>>` lines)
  with what came back, in fake-claude's script format. The driver runs
  `claude -p --input-format stream-json --output-format stream-json
  --verbose --include-partial-messages --replay-user-messages --model haiku
  --permission-prompt-tool stdio --setting-sources "" --strict-mcp-config`
  with no `CLAUDE_CODE_*` variables from the calling environment, and
  answers every permission request: allowed, or denied in `deny`. An
  `AskUserQuestion` request is answered with its first option.

| `stdio/` session | What it shows |
| --- | --- |
| `background` | Two background Bash tasks. The first finishes after the turn and Claude starts a turn of its own to report it; the second is stopped with `stop_task`. |
| `interrupt` | A blocked `sleep` call, a plain turn, and a turn interrupted while streaming text. |
| `interrupt-tool` | A turn interrupted while a Bash call runs. |
| `question` | An `AskUserQuestion` permission request, answered. |
| `deny` | A Bash permission request, denied. |
| `plan` | `--permission-mode plan`: `ExitPlanMode` with the plan, approved. |
| `compact` | `/compact` after a turn, then another turn. |
| `todo` | A real `TodoWrite` call. |
| `tasks` | `TaskCreate` and `TaskUpdate`, which replace `TodoWrite` by default. |

2.1.325 gives `-p` sessions no todo tool unless `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`
is set. With it, Claude gets `TaskCreate`, `TaskUpdate`, `TaskGet` and
`TaskList`; with `CLAUDE_CODE_ENABLE_TASKS=0` as well, it gets `TodoWrite`
(`TODO_TASKS=0 python3 drive.py todo`). Either way the model loads the tool
through `ToolSearch` first.
