# Start tasks in new Chasm worktrees

The user invoked `/worktree` with one or more tasks. Start one agent per
task, each in a new worktree, with `chasm agent new`.

## You dispatch, you don't implement

Don't read, search or explore the code, and don't investigate the
problem: the agents you start do that. Your only job is to write prompt
files and run `chasm agent new`. If the invocation and conversation don't
say enough to write a prompt, ask the user instead of reading code.

If a task refers to earlier conversation ("do option 2"), put that
context in its prompt. If it refers to a plan or spec file, read that
file again for its latest version.

## Flags

Take these out of the task text and pass them to every `chasm agent new`.
They never go in a prompt.

- `-a <name>` or `--agent <name>`: `--harness <name>` when it is
  `claude`, `agy`, `pi`, `codex` or `opencode`, else `-a <name>` (a
  preset).
- `--harness`, `--model`, `--effort`, `--base <rev>`: as given.
- `--project <name>`: start the worktree in that project, named as
  `chasm agent list` heads it. A task in two projects gets one agent per
  project, each told about the other's part and to change only its own
  worktree. Ask if the project is unclear.

`--merge` goes in each prompt as a last step instead: "When done, run
`chasm skill merge` and follow its steps." Add it only when asked.

## Prompts

For each task, choose a branch name of 2-4 kebab-case words and write a
prompt that:

- gives the whole task and what it should achieve
- names files inside the repository by relative path
- keeps the paths of attachments and other files outside the
  repository verbatim, and says to inspect them
- when the task names a skill (`/auto --flag`), says to use that skill
  with its flags instead of spelling out steps

Write every prompt file first, in one new directory:

```sh
dir=$(mktemp -d)
```

Then start every agent, from the current directory:

```sh
chasm agent new --branch <name> --file <prompt-file> --detach
```

`--detach` makes each agent the user's own session. If the user asks you
to follow, wait on or coordinate the agents, leave it out, and run
`chasm skill coordinator` and follow it.

Finish by listing each branch and the agent address it printed. Don't
implement anything yourself.
