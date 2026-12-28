# Automations

An automation is a saved prompt with a schedule. Each run starts a new agent
in its own chat, on the machine it belongs to, for as long as it exists.

```sh
chasm automation add "Undervolt check" --on devbox --project home --cron "0 9 * * *" --file check.md
chasm automation add "Flaky tests" --cron "0 2 * * *" --new-worktree --file -   # the prompt from stdin
chasm automation list                   # every machine's
chasm automation show "Flaky tests"     # its settings, prompt and results
chasm automation change "Flaky tests" --cron "0 3 * * *"
chasm automation change "Flaky tests" --on devbox   # moves it there; --project if it has another name there
chasm automation run "Flaky tests"      # now; also pause, resume, delete
```

`delete` takes the runs and their chats too, not a worktree with unmerged
changes; only Undo in the app, shown for 8 seconds, brings them back. To stop
one for now, `pause` it. What the user says should hold for later runs
("ignore that from now on", also in reply to a run) goes into the automation's
prompt: `change` it and tell them.

## Choose by what should happen when the time comes

- **A new agent each time**: an automation. A standing job that needs an agent
  every time and nothing of this chat, such as a nightly fix or a daily check.
- **This chat goes on, each time**: a repeating heartbeat, while work here is
  in progress.
- **This chat goes on, once**: a wake-up (`heartbeat add --at` or `--in`), also
  for "tomorrow at 9".
- **Only when a cheap lookup finds something**: a watch (`chasm skill watch`),
  above all for checks every few minutes. For CI, `chasm agent ci watch`.

## Make an automation

- Being asked to schedule a job isn't being asked to do it. Add the automation
  and end your turn: don't do the job, try it out or `run` it.
- `--on` and `--project` default to this chat's machine and project. Pass them
  when the request names others or isn't about this project; `home` is for a
  job about no project. A job about a machine belongs to that machine.
- `--on` takes the machine's name in the app; a wrong one is answered with the
  names there are. It has to be connected, and its project of the same
  repository or name is used unless you pass `--project`.
- If the machine asked for isn't among them or isn't connected, don't make the
  automation elsewhere on your own. Tell the user, who can connect it in Chasm,
  and offer one on this machine that reaches it over SSH, if this one can.
- Add `--new-worktree` if the job changes files. Each run then gets a worktree
  from main, and what it changes waits there for the user. Without it, runs
  work in the main checkout, so only for jobs that read.
- `--cron` is in that machine's local time; `--every 6h` counts from now. If the
  user gave no time, choose one and say so.
- Write the prompt for an agent that knows nothing of this chat: what to do,
  where, and what is worth the user's attention and what isn't. Leave out the
  schedule and how to report: Chasm adds that, and what earlier runs found.
- Leave out `--harness`, `--model`, `--effort` and `--mode` unless the user
  named one.
- It is active at once. Say in a line when it first runs and where. The user
  sees a card of it in this chat, or with `--on` another machine only its row
  under Automations in the sidebar.

The other commands find an automation on whichever machine has it. If the
answer from another machine is lost, the command says that it may or may not
have been done: look with `chasm automation list` before you try again.

In a run of an automation, only `heartbeat add --in`, `--at` and
`chasm agent ci watch` are available: the automation's schedule does the
repeating.
