---
title: Popups and scripts
description: Practical guide to the popup shell, custom popups, the file picker, personal scripts, and chasm pane.
---

Overlay popups let you run a shell or a one-shot TUI tool like `lazygit` or `fzf` over your workspace without disturbing your split layout. Personal scripts run background commands from the command palette or a shortcut, typically to build or focus pane layouts with `chasm pane`.

## Popup shell

Press `Ctrl+F p` on macOS or `Ctrl+Shift+Space p` on Linux (`toggle-popup`) to open a persistent shell floating over the window. Press the shortcut again, press `close-pane`, or click outside the card to hide it while the shell keeps running. Exiting the shell closes it; toggling again starts a fresh shell.

By default, each worktree gets its own popup shell sized to `big` (`80%` of the window). To share one popup shell per profile across every worktree and project (started in `$HOME`), set `terminal.popup_scope` in `config.yaml`:

```yaml
terminal:
  popup_size: large
  popup_scope: global
```

Switching `popup_scope` keeps shells from the other scope running in the background. See [Terminal](/configuration/#terminal) for all terminal options and [Profiles](/profiles/) for profile isolation.

## Custom popups

Custom popups run a single command in an overlay terminal. Define them under `popups.<name>` in `config.yaml` and bind them with `popup <name> [args]` under `keys.prefix` or `keys.direct`:

```yaml
popups:
  files:
    command: chasm-file-picker
    title: files
    size: 60%
  git:
    command: lazygit
    dir: worktree
    size: large
    title: lazygit

keys:
  prefix:
    f: popup files
    g: popup git
  direct:
    cmd-shift-g: popup git
```

Pressing the shortcut again or clicking outside stops the command and closes the popup.

### Returning text from a popup

Before running your command, Chasm creates a private temporary file (`0600`) and passes its path in `$CHASM_POPUP_OUTPUT`.

- Exit `0` with output: Chasm closes the popup and sends the file's contents back to whatever had focus when you opened it (inserted at the chat composer cursor, pasted or typed into a terminal according to `paste`, or copied to the clipboard if neither is available).
- Exit `0` with no output, exit `130`, or `SIGINT`: closes quietly with nothing delivered, so pressing `Esc` or `Ctrl+C` in tools like `fzf` cancels cleanly.
- Any other failure: the popup stays open showing the error output and exit status until you press a key or click outside.

See [Popups](/configuration/#popups) for all `popups.<name>` fields and [Environment variables](/configuration/#environment-variables) for the full list of `CHASM_POPUP_*` variables.

## Popup sizes

`popups.<name>.size` (default `medium`), `terminal.popup_size` (default `big`), and `editor.size` accept built-in presets (`small` 40%, `medium` 60%, `big` 80%, `large` 92%), a single percentage or cell count (`70%`), or `{ width, height }` mixing percentages and cells.

Define custom reusable sizes or override built-in presets under `popup_sizes`:

```yaml
popup_sizes:
  narrow: { width: 90, height: 75% }
  big: 75%
```

Named presets keep a `60x16` cell minimum; explicit dimensions do not. See [Popups](/configuration/#popups) for full sizing rules.

## File picker

Chasm bundles `chasm-file-picker` alongside `chasm`, so it is already on `PATH` inside popups. It uses `fd` (or `fdfind`) and `fzf` (with `--freeze-right`) to pick one or more files or directories and return them via `$CHASM_POPUP_OUTPUT`. Optional tools: `zoxide` (for `--zoxide`), `bat`/`batcat` for file previews, and `tree` for directory previews.

Prefix `f` is reserved and unbound by default for your file picker:

```yaml
popups:
  files:
    command: chasm-file-picker
    title: files
    size: 60%

keys:
  prefix:
    f: popup files
    ctrl-g: popup files --git-root
    ctrl-r: popup files -d
    ctrl-y: popup files --include-ignored
    ctrl-z: popup files --zoxide
```

Common flags (`chasm-file-picker [flags] [PATH]`):

| Flag | Effect |
| --- | --- |
| `-g`, `--git-root` | Output paths relative to the git repository root. |
| `-d`, `--directories` | Pick directories instead of files. |
| `--include-ignored` | Include `.gitignore`-excluded files (files excluded only by `.git/info/exclude` are already included by default). |
| `--zoxide` | Pick directories from `zoxide`, then pick files inside them (add `--dir-only` to stop at the directories). Cancelling the file list returns the chosen directories. |
| `PATH` | Search `PATH` and output absolute paths (cannot be combined with `--zoxide`). |

When opened from a chat composer or a terminal running an agent CLI, `chasm-file-picker` formats selections as `@path ` (quoting paths with spaces or special characters). Everywhere else it outputs shell-quoted paths. Set `CHASM_FILE_PICKER_FD_FLAGS` to override `fd`'s default flags.

## Personal scripts

Personal scripts run background commands from the command palette or a shortcut (`script <name>`, no arguments). They run in the selected worktree root with no terminal attached, a 30-second timeout, and your channel's `chasm` binary first on `PATH`. Non-zero exits and timeouts show an error notice with stderr.

Scripts run with your user permissions and are only read from `config.yaml` (never auto-discovered from repositories). Review any project code your script executes. See [Scripts](/configuration/#scripts) and [Environment variables](/configuration/#environment-variables) for config fields and the `CHASM_*` variables passed to scripts (`CHASM_WORKTREE`, `CHASM_WINDOW`, `CHASM_PANE`, `CHASM_PANE_DIR`, `CHASM_CHAT`, `CHASM_TERMINAL`).

### Example: dev server and log layout

Save this executable script as `~/.local/bin/chasm-dev`. Running it splits a dev server to the right of your current pane and tails its logs below; running it again reuses the named panes instead of duplicating them:

```bash
#!/usr/bin/env bash
set -euo pipefail

find_or_start() {
  local name=$1 anchor=$2 direction=$3 command=$4 status
  chasm pane find --name "$name" --kind command && return 0
  status=$?
  [[ $status == 3 ]] || return "$status"
  chasm pane split "$direction" --name "$name" --pane "$anchor" \
    --command "$command"
}

server=$(find_or_start dev-server "$CHASM_PANE" right 'exec npm run dev')
find_or_start dev-logs "$server" down 'exec tail -F logs/development.log' >/dev/null
```

Register it in `config.yaml` so it shows up in the command palette and on `<prefix> d`:

```yaml
scripts:
  dev:
    title: Dev server and logs
    command: ~/.local/bin/chasm-dev

keys:
  prefix:
    d: script dev
```

## Using chasm pane

`chasm pane` inspects and changes tabs (windows) and split panes in a worktree. Every subcommand except `replace --here` accepts `--worktree <PATH>` (defaulting to `CHASM_WORKTREE` or your current directory's worktree).

| Command | What it does |
| --- | --- |
| `chasm pane list [--window <ID>] [--json]` | List panes grouped by tab, marking the active tab and selected pane. |
| `chasm pane find --name <NAME> [--kind chat\|command\|shell] [--window <ID>] [--json]` | Print the matching pane ID. Exit codes: `0` found, `3` not found, `4` multiple matches, `5` blocked, `6` exited/failed. |
| `chasm pane neighbor <PANE_ID> <left\|right\|up\|down> [--json]` | Print the adjacent pane ID, or exit `3` at an edge. |
| `chasm pane new [flags]` | Open a new tab (defaults to an interactive shell). |
| `chasm pane split <left\|right\|up\|down> [--pane <ID>] [--size <10%..90%>] [flags]` | Split a pane (defaults to `CHASM_PANE` or calling agent's pane, `50%` size). |
| `chasm pane replace --here --new-agent [--harness <H>] [--json]` | From an interactive Chasm shell, open a blank chat in its spot and move the shell to a background tab. |
| `chasm pane move <PANE_ID> (--beside <TARGET> --side <DIR> [--size <PCT>] \| --new-tab) [--focus]` | Move an existing pane beside another or into its own tab. |
| `chasm pane focus \| zoom \| unzoom <PANE_ID>` | Focus, zoom, or unzoom a pane. |
| `chasm pane rename <PANE_ID> (<NAME> \| --clear)` | Set or clear a pane's label. |
| `chasm pane resize <PANE_ID> (--width <PCT> \| --height <PCT>)` | Resize the branch at the nearest matching divider (`10%` to `90%`). |
| `chasm pane swap <PANE_A> <PANE_B>` | Swap two panes. |
| `chasm pane rotate <PANE_ID> [--back]` | Rotate panes within the tab. |
| `chasm pane close <PANE_ID>` | End a terminal or detach a chat pane. |

Shared creation flags for `new` and `split`: `--command <CMD>` (optional `--remain-on-exit`), `--new-agent` (optional `--harness claude|codex|agy|pi|opencode`), `--agent <SESSION_ID>`, `--terminal <TERMINAL_ID>`, `--cwd <PATH>`, `--name <NAME>`, `--focus`, and `--json`.

Example: split a scratch shell beside the current chat, swap them, and return focus to the chat:

```bash
chat=$CHASM_PANE
shell=$(chasm pane split right --pane "$chat" --name scratch --focus)
chasm pane swap "$chat" "$shell"
chasm pane focus "$chat"
```
