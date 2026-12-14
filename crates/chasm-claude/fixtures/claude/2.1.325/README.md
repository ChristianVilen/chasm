# Claude Code 2.1.325 captures

Real stdout from `claude` 2.1.325, decoded by `tests/golden.rs`. Personal
data is scrubbed: the account email is `user@example.com`, the home
directory is `/Users/user`, the subscription is `Claude Max`, and the slash
command, skill, agent and plugin lists in init frames are empty.

- `user-uuid/`: prompts sent with a `uuid`, with `--replay-user-messages`,
  including a message sent twice (`dup_*`) and one with a non-UUID ID.
- `subagent/`: one `Agent` call.
- `resume/`: runs resumed with `--resume` and `--fork-session`, including
  resumes of session files whose last line was torn.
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
| `plan` | `--permission-mode plan`: `ExitPlanMode` with the plan, approved. Claude reports `permissionMode: "default"` before the call's result. |
| `plan-accept-edits` | As `plan`, approved with `updatedPermissions: [{type: "setMode", mode: "acceptEdits", destination: "session"}]`: Claude reports `permissionMode: "acceptEdits"` instead, and its Write needs no permission. |
| `plan-feedback` | As `plan`, the first `ExitPlanMode` denied with a message: the call's result is that message as an error, Claude stays in plan mode, revises the plan and calls `ExitPlanMode` again, which is approved. |
| `compact` | `/compact` after a turn, then another turn. |
| `todo` | A real `TodoWrite` call. |
| `tasks` | `TaskCreate` and `TaskUpdate`, which replace `TodoWrite` by default. |
| `agent-background` | A background subagent (`Agent` with `run_in_background`) that makes three tool calls. The lead's turn ends and a second prompt is answered while it works; when it finishes, Claude starts a turn of its own to relay its report. |
| `agent-permission` | A background subagent whose Edit and Bash calls each raise a permission request, both allowed. |
| `agent-stop` | A background subagent stopped with `stop_task` while a background Bash task of its own runs. |
| `agent-parallel` | Two background subagents launched in one message, an `Explore` and a `general-purpose`, finishing ten seconds apart. |
| `agent-fail` | A background subagent whose first model call fails: it asks for `sonnet`, which the driver points at a model that does not exist. |

2.1.325 gives `-p` sessions no todo tool unless `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`
is set. With it, Claude gets `TaskCreate`, `TaskUpdate`, `TaskGet` and
`TaskList`; with `CLAUDE_CODE_ENABLE_TASKS=0` as well, it gets `TodoWrite`
(`TODO_TASKS=0 python3 drive.py todo`). Either way the model loads the tool
through `ToolSearch` first.

## Background subagents

What the `agent-*` sessions show of an `Agent` call with
`run_in_background: true`. Each ran in a directory holding `a.txt` (`alpha`)
and `b.txt` (`beta`).

**Launch.** The lead's `Agent` call carries `description`, `prompt`,
`subagent_type`, `run_in_background` and the model as it was asked for
(`"model": "haiku"`). Three frames follow at once:

- `system/background_tasks_changed`, listing every background task then
  running. A subagent's entry is `{task_id, run_id, task_type,
  subagent_type, description}`; a background Bash task's has no
  `subagent_type`, and `parent_task_id` when a subagent started it. It is
  sent again whenever the list changes.
- `system/task_started` with `task_type: "local_agent"`,
  `is_backgrounded: true`, `spawn_depth: 1`, `subagent_type`, `description`,
  `prompt`, and the `Agent` call as `tool_use_id`. Its `task_id` is the
  agent's ID.
- The call's `tool_result`, which is only an acknowledgement. Its text
  starts `Async agent launched successfully.` and its `tool_use_result` is
  `{isAsync: true, status: "async_launched", agentId, description,
  resolvedModel, prompt, outputFile, canReadOutputFile, canContinueAgent}`.
  `resolvedModel` is the model ID the alias resolved to
  (`claude-haiku-5-5`; in `agent-fail`, the ID `sonnet` was pointed at).

The call gets no other result: nothing arrives for it when the subagent
ends. The lead's turn ends with an ordinary `result` whatever the subagent
is doing, and later prompts are answered as usual. In `agent-fail` the
subagent had already failed when the turn that launched it ended.

**The subagent's frames.** Its messages arrive as `assistant` and `user`
frames whose `parent_tool_use_id` is the `Agent` call, with `agent_id`,
`subagent_type` and `task_description` beside it. `message.model` is the
subagent's model. No `stream_event` is sent for a subagent: each content
block arrives once, whole, in an `assistant` frame of its own, so the
blocks of one message are several frames with the same `message.id`, as
the lead's are. They interleave with the lead's frames, including those of
a turn in progress.

After the `assistant` frame of each of the subagent's tool calls comes
`system/task_progress` with the task and the `Agent` call, `description`
(`Reading a.txt`, `Editing a.txt`, `Running ` and the Bash call's
description), `last_tool_name`, and `usage: {total_tokens, tool_uses,
duration_ms}` so far.

Some of the subagent's Bash calls are tasks of their own, with a
`task_started` whose `task_type` is `local_bash`, with `owned_by_subagent:
true`, the Bash call as `tool_use_id` and the agent as `parent_task_id`:

- The `sleep 20` and `sleep 10` calls, run in the foreground
  (`is_backgrounded: false`), ended with a `task_notification` whose
  `summary` is the call's description and whose `output_file` is empty,
  just before the call's result. They never appeared in
  `background_tasks_changed`.
- The `sleep 300` the subagent of `agent-stop` ran with
  `run_in_background` was listed in `background_tasks_changed` and had an
  `output_file` of its own.
- The `touch` of `agent-permission` and the `sleep 300` Claude refused to
  run in the foreground sent no task frames at all.

The results of the subagent's Read and Edit calls carry no
`tool_use_result`, so an edit's patch is not reported; only the call's
input says what changed.

**Permission requests.** A request raised by a subagent's tool call is a
`control_request` like the lead's, with two fields that attribute it:
`agent_id`, the subagent's task ID, and `tool_use_id`, the subagent's own
tool call. Claude echoes the `control_response`, and the call's result
follows in the subagent's frames.

**The end.** A subagent that finishes sends its report as its last
`assistant` text. Then:

- `system/task_updated` with `patch: {status: "completed", end_time}`.
- `system/task_notification` with `status: "completed"`, the `Agent` call
  as `tool_use_id`, `output_file`, `summary` and `usage: {total_tokens,
  tool_uses, duration_ms}`. `summary` is the report: the same text as the
  subagent's last message, several lines of Markdown in
  `agent-background`.
- `system/background_tasks_changed` without the task.

So the report arrives twice, in the subagent's last message and in the
notification's `summary`. No frame of the lead's conversation carries the
notification: there is no `user` frame for it. What the lead then says of
the report is the model's own retelling, which quoted it in
`agent-background` and summarized it in `agent-parallel`.

`output_file` is
`/private/tmp/claude-<uid>/<cwd>/<session>/tasks/<agent>.output`, the same
path the launch gave. The frames say no more about it. Looked at on disk
while recording, it was a symlink to the subagent's transcript,
`~/.claude/projects/<cwd>/<session>/subagents/agent-<agent>.jsonl`.

A stopped subagent (`stop_task` with its task ID) sends `task_updated` with
`status: "killed"`, `task_notification` with `status: "stopped"`, its
`description` as `summary` and no `usage`, `background_tasks_changed`, the
`control_response`, and then a last frame of its own, a `user` text
`[Request interrupted by user]`. Its background Bash task is then killed
and reported the same way.

A subagent whose model call fails sends the API error as an `assistant`
frame of its own (`message.model` is `<synthetic>`, with `error`,
`is_api_error_message` and `api_error_type` on the frame), then
`task_updated` with `status: "failed"` and the error text as
`patch.error`, and `task_notification` with `status: "failed"`, the same
text as `summary` and no `usage`.

**The relay.** After a subagent's notification, whatever its status,
Claude starts a turn without a prompt: `system/init`, the lead's reply, and
a `result` whose `origin` is `{kind: "task-notification", producer:
"session-task", runId}`, `runId` being the subagent's `run_id`. The
notifications of a subagent's Bash tasks start no turn. The turn waits for
one in progress: in `agent-fail` it started after the `result` of the turn
that launched the subagent. Every `result` also counts the session's
subagents in `subagent_stats`. In `agent-parallel` each subagent got a turn
of its own, and the second subagent's frames arrived inside the first
one's turn.

**Not shown.** These sessions do not show:

- a subagent that fails after doing some work, or for a reason other than
  a missing model;
- a subagent stopped while its permission request is open, or a subagent's
  request denied;
- a completed subagent's `summary` longer than the report in
  `agent-background`, so whether a long report is cut is unknown;
- an `Agent` call that names no model;
- a subagent launched in the foreground and moved to the background, or one
  that launches subagents itself;
- two notifications arriving close enough to share a turn.
