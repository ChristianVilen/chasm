---
name: terminal
description: Start a dev server, file watcher, or any other long-running command in a Chasm terminal tab the user can see, which keeps running after your turn and after you stop. Use instead of a background task when a process should outlive the turn or the user should be able to watch it.
---

# Chasm terminals

You run inside Chasm, which can give a command a terminal tab of its own in
your worktree.

Use a Chasm terminal for:

- dev servers, file watchers, tunnels, databases, log tails
- anything that should keep running after your turn ends or you stop
- anything the user should be able to watch or interact with

Use your own background task instead for short work you wait on and read
the result of this turn: builds, tests, linters, one-off scripts.

## Start

Check first that it isn't already running (see List). Then:

```sh
chasm terminal create --name 'Dev server' --command 'npm run dev -- --port 3000' --json
```

- `--command` is one string, run by the user's shell with `-c`: quote it as
  a whole (single quotes keep `$VARS` and globs for that shell).
- Keep the program in the foreground; no `&` or `nohup`. Prefix `exec` for
  a single long-running program.
- `--name` labels the tab. The tab opens in your worktree without taking
  focus. The command starts in the current directory if it is in that
  worktree, else at its root; `--cwd DIR` picks a directory inside it, and
  `--worktree PATH` another registered worktree.
- `--json` prints one object:
  `{"terminal":"…","run":1,"window":"…","pane":"…","worktree":{"path":"…",…},…}`.
  Keep `terminal`, the ID that `close` takes.

Creating it doesn't mean the command started: check it in `list` or through
its endpoint (e.g. `curl` a server's URL), then tell the user the tab's name
and, for a server, its URL. You can't read a tab's output.

## List

```sh
chasm terminal list          # ID, state, worktree, name: command
chasm terminal list --json   # one object per line; the ID is `id`
```

`--all` lists every worktree's terminals. A state other than `starting` or
`running` (`exited N`, `killed by signal N`, `failed: …`) means the command
has ended; its pane stays, showing that.

## Close

```sh
chasm terminal close <terminal-id>
```

Ends the command and removes its pane, and the tab with its last pane. Only
close terminals you started, or ones the user asks you to.

## Never rerun

Chasm never reruns a command on its own: not when it exits, not after Chasm
or the machine restarts. If one exited and is still needed, close the old
tab and create a new one.
