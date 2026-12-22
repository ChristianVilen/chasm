# Coordinating agents

Delegate only when authorised. For parallel read-only research, prefer
native subagents sharing your checkout when available. Use Chasm worktree
agents for implementation, isolated experiments, a different harness or a
session the user can watch. Research and prototypes never auto-merge.

## Dispatch

Start independent pieces together. Workers can merge as soon as they're
ready. `chasm worktree merge` queues merges into the same branch. Start
dependent work only once the prerequisite has landed in its base.

Each Chasm worker needs a self-contained prompt. Give the goal, scope,
files to read or leave alone, required checks and any stopping point.
Use repo-relative paths in its checkout. For an attachment, pass the
absolute path from `[Image: source: /abs/path]` and ask it to look there.

Give implementation workers merge instructions up front. Unless told to
stop earlier, each worker implements, tests, verifies and commits its own
changes, then immediately runs `chasm skill merge` and follows it. Include
review only when the workflow calls for it. The worker resolves conflicts,
fixes failures and retries. Keep all required checks.

```sh
chasm agent new --branch fix-login <<'PROMPT'
Fix the redirect loop in src/login and add a regression test. Leave
session storage alone. Run the login suite, verify the fix and commit.
Then run `chasm skill merge` and follow it.
Resolve conflicts and fix failures. Report briefly if blocked.
PROMPT
```

- Use plain `chasm worktree merge` for a throwaway worktree. For a standing
  worktree, specify `chasm worktree merge --keep` and ask for a brief result.
  Reuse standing worktrees for small fixes.
- Quote the heredoc delimiter to preserve backticks and `$`. Use `--file`
  for an existing prompt, `--base` for another base or `--worktree` instead
  of `--branch` for an existing worktree.
- These workers report to you. For work the user only wants handed off, add
  `--detach`.
- Without `--harness` or `--agent` the worker runs your harness. Its model
  and effort are that harness's defaults from the user's settings, not
  yours. Override with `--model` and `--effort` in the harness's own terms
  (e.g. Claude's `opus` or Pi's `<provider>/<model>`). `agent new` returns
  the address on delivery or explains why it couldn't start.

## Act on reports

Do independent work, then end your turn. Chasm delivers the worker's last
reply, requests for user input, failures and successful merges into your
current turn or starts a new one. Skip routine waits, polling, transcript
reads and status checks after messages.

- Track each worker's outcome, blockers and dependencies. A finished turn
  alone doesn't confirm a merge. Look for confirmation such as `fix-login
  merged into main at a05b2a0 (2 commits); worktree removed`. Removal stops
  the worker, so this automatic report is its last word: it names the
  session that merged, lists the commits and carries the message the worker
  wrote before its first merge attempt, then its last message if it retried.
  A refused merge has no separate report.
- Leave source edits to the owner. No routine coordinator diff review,
  approval turn or repeat checks. Use `chasm agent send <agent> "<text>"`
  for follow-ups. It steers a running turn. Add `--report` when the agent
  isn't one you started, such as a session the user started, or its reply
  won't reach you. `chasm agent interrupt <agent>`
  stops one. Use `chasm agent approve`, `deny` or `answer` only as authorised
  by the user. Otherwise they answer in the worker's own chat: say which
  worker waits, but don't ask its question again.
- Check `chasm agent list --children` after an interruption, to recover
  context, for a missing report or before final wrap-up. Use
  `chasm agent read <agent>` only for missing details. Interrupted turns
  don't send a final reply. Keep your summary brief.
- Leave experiments for inspection. Only remove worktrees when authorised,
  from outside them. Inspect what `chasm agent remove <agent>` would discard
  before passing `-f`. See the Chasm skill for details.
