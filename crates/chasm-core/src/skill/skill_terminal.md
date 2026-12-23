# Chasm terminals

Run `chasm terminal <command> --help` for every flag.

## Start

Check `chasm terminal list` first: it may already be running.

```sh
chasm terminal create --name 'Dev server' --command 'exec npm run dev' --json
chasm terminal create --split right --name 'Dev server' --command 'exec npm run dev' --json
```

The first opens a background tab. `--split right` (or `left`, `up`, `down`)
puts it beside your chat instead. Choose the right place when creating it.
If your chat has no pane in the target worktree, creation fails. Don't close
or rebuild the chat tab with `ctl layout`.

- `--command` is one string for the user's shell: single-quote it as a whole.
- Keep the program in the foreground, without `&` or `nohup`. Prefix `exec`
  for a single long-running program.
- The pane closes when the command ends. Add `--remain-on-exit` when the
  user should see how it ended.
- Keep `terminal` from the JSON: it is the ID `read`, `close` and
  `pane move` take. `chasm terminal list --json` calls it `id`.

Creating it doesn't mean the command started. Check its output with `read`
or request the server's URL, then tell the user the terminal's name and any
URL.

## Move

To move a terminal that is already in a tab into a split beside your chat:

```sh
chasm pane move <terminal-id> --side down       # or left, right, up
```

Its command keeps running, so there is no reason to close and restart it.
`--new-tab` instead of `--side` moves it back to a tab.

## Run and wait

```sh
chasm terminal create --wait --timeout 10m --name 'Tests' --command 'cargo test'
```

For a run the user should be able to watch. It prints the output and exits
with the command's exit code. 124 means the timeout ran out and the command
is still running, 125 that its result or some output was lost. The pane
stays open.

## List, read and close

```sh
chasm terminal list                             # --all for every worktree's
chasm terminal read <terminal-id>               # screen and last 200 scrollback lines
chasm terminal read <terminal-id> --lines 1000  # more scrollback
chasm terminal close <terminal-id>              # ends the command, removes its pane
```

A terminal can stay listed after its command ended, as `exited`, `killed` or
`failed`. Only `running` means it is up.

`read` works on any listed terminal, the user's shells included. A
full-screen program such as `vim` shows only its visible screen.

Only close terminals you started, or ones the user asks you to.

Chasm never reruns a command, not even after a restart. If one ended and is
still needed, close its terminal if it stayed and create a new one.
