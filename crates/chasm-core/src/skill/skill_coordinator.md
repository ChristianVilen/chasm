# Coordinating agents

You split work across other agents, each in a worktree of its own, then
review and merge what they deliver. You dispatch, review and merge; you
don't edit the source yourself. Every command takes `--help`.

## Dispatch

1. Split the work into pieces that can proceed on their own. Where one
   needs another's result, start it after that one is merged.
2. Write every prompt to a file first, then start the agents. A prompt
   stands on its own: the agent has none of your conversation. Give the goal,
   the files and docs to read, what to leave alone, what "done" means (the
   checks to pass) and when to stop. Ask it to end its turn with its report
   when it is done or blocked: Chasm sends you that reply. Refer to files by
   relative paths: each agent runs in its own worktree, so paths from your
   checkout don't exist there.
3. Start each one:

   ```sh
   chasm agent new --branch phase-1 --file prompts/phase-1.md
   chasm agent new --branch phase-2 --base phase-1 --model <model> --effort <effort> --file prompts/phase-2.md
   chasm agent new --harness codex --branch review-x --file prompts/review-x.md
   ```

   - `--base` branches from something other than the project's base branch,
     such as another worktree's branch.
   - Without `--harness` or `--agent`, an agent runs your harness, and your
     model and effort unless you pass them. `--harness` for another harness
     drops your model and effort for that harness's defaults.
   - Every harness takes `--model` and `--effort`, in its own terms, and
     refuses a value it doesn't know. Claude takes its listed models or an
     alias such as `opus`; Codex and agy take a model name their model list
     then checks; Pi takes `<provider>/<model>`.
   - `agent new` returns the agent's address once the prompt is delivered,
     and fails with the reason if the agent can't start. `agent send` behaves
     the same. Use `--worktree` to start an agent in an existing worktree.
4. Keep a list of every agent you started: address, branch, and whether it
   is working, waiting for review, merged or removed. Keep it up to date.
   Track each until it is merged or removed, also across interruptions by the
   user: after answering a request, check the whole set again and go back to
   waiting. Your list lives in your conversation, which a compaction can
   lose: `chasm agent list --children` lists the agents you started, wherever
   they work, and `--json` adds each one's model and effort. Check it after
   an interruption and before your final report.

## Hearing back

When the turn your prompt started ends, Chasm sends you the agent's last
reply as a report, `[Agent phase-1 finished its turn, sent through chasm.]`.
It also reports an agent that waits on the user or whose turn failed, and
how an agent's `chasm worktree merge` went: `phase-1 merged into main at
a05b2a0 (2 commits); worktree removed`, or why it wasn't merged. A
report goes into your running turn, or starts one if you are idle. So once
the agents are started, work on what doesn't need them or end your turn:
each report wakes you. Don't poll with `read` or loop on `wait`.

```sh
chasm agent read phase-1 --turns 2      # more than the report shows
chasm agent list --children             # the agents you started
chasm agent wait phase-1 phase-2        # only when nothing else can go on
```

`wait` exits 0 when an agent's turn ended, 3 when it needs the user, 4 when
it failed, 5 on timeout (`--timeout 10m` by default; `0` waits for good), and
6 when a message or another agent's report reached you, which follows its
output. It prints what `read` prints for the agent that stopped it.

When you end your turn with agents still working, set
`chasm agent heartbeat add "<what to check>" --in 30m` in case one never
reports, such as an agent stuck in a long command. It fires once; only an
`--every` heartbeat needs `chasm agent heartbeat rm`.

- Answer an agent's requests with `chasm agent approve`, `deny` or `answer`,
  and only where the user has authorised it. Otherwise tell the user.
- `chasm agent send <agent> "<text>"` gives an agent follow-up work, steered
  into its turn if it is still working. Reuse an agent for follow-ups to
  its own work rather than starting a new one.
- `chasm agent interrupt` stops a running turn.

## Review, then merge

Review each report before merging; don't merge on its word.

```sh
chasm agent read phase-1 --turns 3 --tools
git diff <base>...phase-1 --stat
git -C "$(chasm worktree path phase-1)" status --short
chasm terminal create --wait --worktree <worktree-path> --name 'Check phase-1' --command 'just check'
```

- The diff stat shows files the agent shouldn't have touched. A stale base
  shows only once the branch is rebased onto the base, which the worker's
  merge steps do (`chasm skill merge`).
- `--worktree` takes the worktree's directory, not its handle:
  `chasm worktree path phase-1` prints it, and `chasm worktree list` shows
  every worktree with its base, changes and commits ahead or behind. Check
  another worktree's files with `git -C "$(chasm worktree path phase-1)" ...`.
- `terminal create --wait` runs the command in a tab of that worktree, prints
  its output and exits with its exit code: 0 passed; another number, the
  command's own; 124 if `--timeout` ran out and left it running; 125 if Chasm
  couldn't tell how it ended. Use the project's own check command in place of
  `just check`.
- Merge one branch at a time, and choose the ending when you hand out the
  merge. Tell the worker in plain text to run `chasm skill merge` and follow
  it, and say which ending:

  ```sh
  chasm agent send phase-1 --wait "Review passed. Run Chasm skill merge and follow what it prints: throwaway work, so plain Chasm worktree merge."
  chasm agent send fixes --wait "Review passed. Run Chasm skill merge and follow what it prints: a standing worktree, so Chasm worktree merge --keep."
  ```

  - Plain `chasm worktree merge` suits throwaway work: it merges, then chasmd
    removes the worktree (keeping a snapshot for 30 days and deleting the
    branch) and stops the worker, which can't report afterwards. Chasm
    reports the merge to you instead, with the commit it landed at and
    whether the worktree went. The agent shows as archived, and
    `chasm agent read` or `wait` on its address then fails with `no agent`.
  - `--keep` suits standing worktrees, such as one for small fixes: the
    worker merges and reports, and the worktree stays for its next task.

  Once one is merged, the next one rebases on the new base.
- Remove a kept worktree yourself when it is done, from outside it, as you
  would one whose worker didn't merge:

  ```sh
  chasm agent remove phase-1
  ```

  `agent remove` stops the agent, closes its terminals and removes the
  worktree, keeping a snapshot of the work for 30 days. It stops and lists
  what it found (also ignored files such as build output) until you have
  looked and pass `--yes`; processes Chasm didn't start need
  `--allow-processes`.

## Rules

- Never merge prototypes or report-only agents. Leave them for the user to
  look at.
- Keep standing worktrees for small fixes instead of making one per fix.
- Start agents only for work the user asked for or approved.
- Don't edit source yourself. If something needs changing, send it to the
  agent that owns the work, or start one.
- The `chasm` skill has the rest of the commands.
