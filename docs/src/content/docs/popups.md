---
title: Popups and scripts
description: Configure overlay popups, sizes, the file picker, personal scripts and Chasm pane.
---

Overlay popups run a shell or one-shot TUI command over the workspace without changing your pane layout. Personal scripts run background commands from the command palette or a shortcut, and can inspect or reshape panes with `chasm pane`.

## Popup shell

Chasm includes a built-in popup shell that opens over the current window. Toggle it with `toggle-popup` (`Ctrl+F p` on macOS, `Ctrl+Shift+Space p` on Linux; see [Prefix keys](/keys/#prefix-keys)).

Press `toggle-popup` again, press `close-pane`, click the close button or click outside the card to hide the popup while its shell keeps running. Exiting the shell closes the popup; toggling it again starts a fresh shell.

### Sizing and scoping

Two keys under `terminal` control the popup shell (see [Terminal configuration](/configuration/#terminal)):

- `terminal.popup_size`: sets the popup shell's dimensions using a preset name, percentage or cell dimensions (see [Popup sizes](/popups/#popup-sizes)). Default: `big` (80% of the window). Unlike custom popups, the popup shell resizes dynamically when the window size or terminal font changes.
- `terminal.popup_scope`: chooses which shell `toggle-popup` opens. Default: `worktree`.
  - `worktree`: each worktree gets its own popup shell, started at that worktree's root.
  - `global`: one popup shell shared across every worktree and project (one per profile, using that profile's environment; see [Profiles](/profiles/)). It starts in `~` and stays open as you switch worktrees or projects.

```yaml
terminal:
  popup_size: large
  popup_scope: global
```

Switching `terminal.popup_scope` does not stop running shells: worktree popup shells keep running hidden while in `global` scope, and the global popup shell keeps running hidden while in `worktree` scope.

## Custom popups

Custom popups run a one-shot command in an overlay terminal. When the command exits with status `0`, anything it wrote to `$CHASM_POPUP_OUTPUT` goes back to where you opened the popup from.

Define popups under `popups.<name>` in `config.yaml` (names use ASCII letters, digits, `-` and `_`; see [Popups configuration](/configuration/#popups)):

| Key | Type | Default | Meaning |
|---|---|---|---|
| `command` | string (required) | — | Passed as one `-c` argument to your configured shell. Arguments in a keybinding are appended after a space. |
| `dir` | `pane`, `worktree`, `project` or path | `pane` | Working directory for the command. `pane` uses the focused terminal's cwd, the chat session's cwd, or the selected worktree root; `worktree` uses the selected worktree root; `project` uses the repository's main checkout (falling back to the worktree root); a path expands `~` and resolves relative paths from the pane's directory. |
| `size` | preset or dimensions | `medium` | Overlay size (see [Popup sizes](/popups/#popup-sizes)). Custom popups keep the cell dimensions they start with. |
| `paste` | `paste` or `typed` | `paste` | How output enters a focused terminal: as a paste (using bracketed paste when enabled) or as typed keystrokes. Output to a chat composer is always inserted at the cursor. |
| `title` | string | popup name | Label shown in the shortcut card (`show-keys` and the prefix card). |

Bind a popup under `keys.prefix` or `keys.direct` using `popup <name>` or `popup <name> <args>` (see [Rebinding keys](/keys/#rebinding-keys)):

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

Pressing the popup's shortcut again, pressing `close-pane`, clicking the close button or clicking outside the card closes the popup, stops the command and deletes its output file.

### Returning output and handling failures

Before starting the command, Chasm creates an empty, private (`0600`) temporary file and puts its path in `CHASM_POPUP_OUTPUT`.

- **Exit status `0` with output**: Chasm closes the popup and delivers the file's text unchanged to the target that had focus when the popup opened:
  - **Composer**: inserted at the composer's cursor. If the chat closed or moved on before accepting input, Chasm copies the text to the clipboard and shows a toast.
  - **Terminal**: sent via `paste` or `typed` according to the popup's `paste` setting. If the terminal has exited, Chasm copies the text to the clipboard.
  - **Neither (`none`)**: copied to the clipboard with a toast.
- **Exit status `0` with no output**: the popup closes quietly.
- **Exit status `130` or `SIGINT`**: the popup closes quietly and nothing is delivered. This is how `fzf` and shells exit when you press `Esc` or `Ctrl+C`, so cancelling a picker needs no extra key.
- **Any other non-zero exit or signal**: the popup stays open showing the command's terminal output and a footer with the exit status or signal (for example, `files exited with status 127. Press any key to close.`). Press any key or click outside to dismiss it; nothing is delivered to the target.

### Popup environment variables

Chasm sets these variables for every custom popup, alongside your profile environment, `CHASM_CHANNEL`, `CHASM_PROFILE`, `CHASM_PANE_DIR`, `PATH` with the matching `chasm` directory first, and `direnv` if `agents.direnv` is enabled (see [Environment variables](/configuration/#environment-variables)):

| Variable | Value |
|---|---|
| `CHASM_POPUP_OUTPUT` | Path to the private temporary file for output to return on exit `0`. |
| `CHASM_POPUP_TARGET` | Focus target when the popup opened: `composer`, `terminal` or `none`. |
| `CHASM_POPUP_FG` | Foreground process name of the focused terminal (set only when `CHASM_POPUP_TARGET` is `terminal` and a foreground process is reported). |
| `CHASM_POPUP_HARNESS` | Harness name (`claude`, `codex`, `agy` or `pi`) of the focused chat (set only when `CHASM_POPUP_TARGET` is `composer`). |
| `CHASM_PANE_DIR` | Directory of the focused pane, falling back to the selected worktree root. |

## Popup sizes

Both `popups.<name>.size` (default `medium`) and `terminal.popup_size` (default `big`) accept either a preset name or explicit dimensions.

### Built-in presets

Built-in presets are percentages of the window measured in terminal cells, with a minimum floor of 60 columns × 16 rows (clamped to the window if the window itself is smaller):

| Preset | Share of window |
|---|---|
| `small` | 40% |
| `medium` | 60% (default for custom popups) |
| `big` | 80% (default for the popup shell) |
| `large` | 92% |

An unknown preset name falls back to `medium`.

### Explicit dimensions and `popup_sizes`

Explicit dimensions can use percentages (`1%`–`100%`) or terminal cells (`1`–`1000`), and do not enforce the 60×16 preset floor (they clamp to at least 1 cell and at most the window's cells):

- One value applies to both axes: `60%` or `80`.
- A mapping sets `width` and `height` separately, mixing percentages and cells freely: `{ width: 120, height: 30 }` or `{ width: 120, height: 70% }`.

Define reusable presets—or override built-in ones—under `popup_sizes` in `config.yaml` (names use ASCII letters, digits, `-` and `_`):

```yaml
popup_sizes:
  narrow: { width: 90, height: 75% }
  wide: { width: 90%, height: 60% }
  big: 75%   # overrides the built-in `big` preset
```

Entries in `popup_sizes` must specify explicit dimensions (not another preset name). Presets referenced by name keep the 60×16 cell floor.

## File picker

Chasm bundles `chasm-file-picker` alongside the `chasm` binary, so it is already on `PATH` inside popups. It uses `fd` and `fzf` to pick one or more files or directories and writes them to `$CHASM_POPUP_OUTPUT`.

### Requirements

- `fd` (or `fdfind`)
- `fzf` with `--freeze-right` support
- `zoxide` (only when using `--zoxide`)
- Optional preview tools: `bat` (or `batcat`, falls back to `cat`) for files; `tree` (falls back to `ls -ap --color=always`) for directories.

### Options

```text
chasm-file-picker [-g|--git-root] [-d|--directories] [--include-ignored] [--zoxide [--dir-only]] [PATH]
```

| Flag / argument | Effect |
|---|---|
| `-g`, `--git-root` | Output paths relative to the git repository root (`git rev-parse --show-toplevel` from `$CHASM_PANE_DIR`). Fails outside a git repository. |
| `-d`, `--directories` | Pick directories instead of files. |
| `--include-ignored` | Include files ignored by `.gitignore` and ignore files (adds `--no-ignore` to `fd`'s defaults; has no effect when `CHASM_FILE_PICKER_FD_FLAGS` is set). |
| `--zoxide` | First pick one or more directories from `zoxide query -l`, then pick files inside them and output absolute paths. Cannot be combined with `PATH`. |
| `--dir-only` | With `--zoxide`, skip the file list and output the chosen directories directly. |
| `PATH` | Search `PATH` (relative paths resolve from `$CHASM_PANE_DIR`) and output absolute paths. Only one `PATH` is allowed, and it cannot be combined with `--zoxide`. |

Without `PATH`, `--zoxide` or `--git-root`, `chasm-file-picker` searches `$CHASM_PANE_DIR` and outputs paths relative to it.

The list hides files that `.gitignore` files or your global gitignore exclude, but includes files that only `.git/info/exclude` excludes, such as local notes or agent prompts you keep out of the repository.

Set `CHASM_FILE_PICKER_FD_FLAGS` to replace `fd`'s default flags (files default to `-H --follow --type f --exclude .git`; directories default to `-H --follow --type d --exclude .git`). The list then contains only what `fd` finds, so files that `.git/info/exclude` excludes appear only if your flags include them.

### Output formatting

`chasm-file-picker` inspects `CHASM_POPUP_TARGET` and `CHASM_POPUP_FG` to format the selected paths:

- **Chat composer**, or a **terminal running an agent CLI** (`claude*`, `codex*`, `gemini*`, `node*`, `pi`, `omp`, `pi-*`, `*oh-my-pi*`): formats each path as `@path ` (or `@"path" ` when the path contains whitespace, `@`, trailing punctuation such as `, ; : ! ? ) ] } . '`, or matches `agent-<name>` without `/` or `.`).
- **Any other terminal or clipboard**: shell-quotes each path separated by spaces.

Cancelling `fzf` writes nothing, except when cancelling the file list after picking directories with `--zoxide`, which outputs the chosen directories themselves.

### Example configuration

After the prefix, `f` is reserved and unbound by default so you can bind it to the file picker:

```yaml
popups:
  files:
    command: chasm-file-picker
    title: files
    size: 60%

keys:
  prefix:
    f: popup files
    ctrl-y: popup files --include-ignored
    ctrl-r: popup files -d
    ctrl-g: popup files --git-root
    ctrl-d: popup files --zoxide --dir-only
    ctrl-z: popup files --zoxide
```

## Personal scripts

Personal scripts run commands from the command palette or a shortcut without opening a terminal. They are designed for workspace automation—such as creating or focusing named panes with `chasm pane`.

Define scripts under `scripts.<name>` in `config.yaml` (names use ASCII letters, digits, `-` and `_`; see [Scripts configuration](/configuration/#scripts)):

- `command` (required): shell command string passed to your configured shell with `-c`.
- `title` (optional, defaults to `<name>`): label shown in the command palette and shortcut card.

Every script appears in the command palette automatically. Saving `config.yaml` refreshes an open palette while keeping your search query, highlighted item (if still present) and originating pane.

You can also bind a script under `keys.prefix` or `keys.direct` as `script <name>` (scripts take no arguments in keybindings; see [Rebinding keys](/keys/#rebinding-keys)). The palette only displays shortcuts that work in the pane where you opened it—for example, on Linux a custom `Ctrl+Shift+U` binding belongs to the shell inside a terminal, so use a prefix binding there.

```yaml
scripts:
  dev:
    title: Dev server and logs
    command: ~/.local/bin/chasm-dev

keys:
  prefix:
    d: script dev
```

### Execution and environment

- `chasmd` runs `command` with your configured shell (`terminal.shell`, or your login shell) via `-c` in the worktree root, under the active profile's environment (plus `direnv` if `agents.direnv` is enabled) and with the matching `chasm` binary first on `PATH`.
- Scripts run with no terminal: standard input and standard output are discarded.
- **Timeout**: `chasmd` terminates a script's process group after 30 seconds (`SIGTERM`, then `SIGKILL` after 150 ms). Any panes the script created stay open.
- **Errors**: a non-zero exit status, signal or timeout shows an error notice in the app with the tail of standard error.
- **Trust**: scripts run with your user permissions and are only ever read from `config.yaml`—chasm never auto-discovers scripts from project checkouts. Review any project code your script invokes.

Each script receives these environment variables identifying the pane you invoked it from (even if you switch tabs while it runs):

| Variable | Value |
|---|---|
| `CHASM_CHANNEL` | Active Chasm channel. |
| `CHASM_WORKTREE` | Root path of the worktree. |
| `CHASM_PROFILE` | Active profile ID when `profiles` are configured (unset for the implicit profile). |
| `CHASM_WINDOW` | ID of the tab (window) you invoked the script from. |
| `CHASM_PANE` | ID of the pane you invoked the script from. |
| `CHASM_PANE_DIR` | Directory of the originating pane, falling back to the worktree root. |
| `CHASM_CHAT` | Session ID when invoked from an agent chat pane. |
| `CHASM_TERMINAL` | Terminal ID when invoked from a terminal pane. |

### Worked layout script

Save this executable as `~/.local/bin/chasm-dev` and adjust the commands for your project. Invoking it from a chat puts the dev server on the right and its logs underneath; running it again reuses the existing named panes across the worktree:

```bash
#!/usr/bin/env bash
set -euo pipefail

find_or_start() {
  local name=$1 anchor=$2 direction=$3 command=$4 status
  chasm pane find --name "$name" --kind command && return 0
  status=$?
  if [[ $status != 3 ]]; then
    return "$status"
  fi
  chasm pane split "$direction" --name "$name" --pane "$anchor" \
    --command "$command"
}

server=$(find_or_start dev-server "$CHASM_PANE" right 'exec npm run dev')
find_or_start dev-logs "$server" down 'exec tail -F logs/development.log' >/dev/null
```

## Using chasm pane

`chasm pane` inspects and edits tabs (windows) and split panes in a worktree. A **window ID** identifies a tab, and a **pane ID** follows its chat or terminal resource through moves and reopens. Each tab has one selected pane; unless a tab is explicitly renamed, it takes the name of its main chat pane or, for terminal-only tabs, its selected pane.

All subcommands except `replace --here` accept the global `--worktree <PATH>` flag to target a specific registered worktree (defaulting to `CHASM_WORKTREE`, or the worktree containing the current directory).

### Listing and finding panes

- `chasm pane list [--window <WINDOW_ID>] [--json]`
  Lists panes in tab and tree order, grouped by window with the active tab and selected pane marked. With `--json`, prints one JSON object per pane containing `pane`, `window`, `worktree`, `name`, `kind` (`chat`, `command` or `shell`), `state` (`placed` for chats; `starting`, `running`, `exited`, `failed` or `blocked` for terminals), `selected`, `active_tab`, `active_worktree`, `zoomed`, `path` (each split's `axis` as `horizontal`/`vertical`, `side` as `first`/`second`, and `ratio` as the first child's share in thousandths), plus `terminal`/`run` or `session`.
- `chasm pane find --name <NAME> [--kind <chat|command|shell>] [--window <WINDOW_ID>] [--json]`
  Matches the exact pane name (pass `--window "$CHASM_WINDOW"` to limit the search to the invoking tab) and prints the pane ID (or JSON with `--json`). Concurrent scripts can race and create duplicates; only exit `3` means the name was absent:

| Exit code | Meaning |
|---|---|
| `0` | One placed chat, or one starting or running terminal |
| `1` | Invalid scope (such as an unknown window) or operational failure |
| `2` | Invalid usage |
| `3` | No match |
| `4` | Multiple matches (use `chasm pane rename` to give them distinct names) |
| `5` | Matched terminal is blocked |
| `6` | Matched retained terminal has exited or failed |

- `chasm pane neighbor <PANE_ID> <left|right|up|down> [--json]`
  Prints the adjacent pane's ID (or JSON with `--json`), or exits `3` when there is no pane in that direction.

### Creating, splitting and replacing panes

`new` and `split` reserve a run before the command is ready, print the new pane ID (or JSON with `--json`), and preserve focus and zoom unless you pass `--focus`.

- `chasm pane new [CREATE_FLAGS]`
  Appends a new tab in the worktree.
- `chasm pane split <left|right|up|down> [--pane <PANE_ID>] [--size <10%..90%>] [CREATE_FLAGS]`
  Splits a pane (defaults to `CHASM_PANE`, or the calling agent's pane from `CHASM_SESSION`). `--size` defaults to `50%` (range `10%`–`90%`).

Shared flags for `new` and `split`:

| Flag | Effect |
|---|---|
| *(none)* | Opens an interactive shell. |
| `--command <CMD>` | Runs one shell command instead of an interactive shell. Pair with `--remain-on-exit` to keep the pane after exit. |
| `--new-agent` | Opens a blank chat. Pair with `--harness <claude|codex|agy|pi>` to choose a specific harness. |
| `--agent <SESSION_ID>` | Places an existing unplaced chat. |
| `--terminal <TERMINAL_ID>` | Places an existing unplaced terminal. |
| `--cwd <PATH>` | Working directory (cannot be combined with `--agent` or `--terminal`). |
| `--name <NAME>` | Names the pane independently of its tab. |
| `--focus` | Activates the new pane, including its tab and worktree. |
| `--json` | Prints the committed pane object as JSON instead of its ID. |

`--command`, `--new-agent`, `--agent` and `--terminal` are mutually exclusive.

- `chasm pane replace --here --new-agent [--harness <claude|codex|agy|pi>] [--json]`
  Run from an interactive foreground Chasm shell prompt on macOS or Linux. Opens a blank chat in the shell's current position and parks the shell in a new background tab with its jobs and scrollback intact. The chat starts its agent on first send. Cannot be combined with `--worktree`. With `--json`, the output also includes `shell_pane` and `shell_window` for the parked shell.

### Moving, resizing and closing panes

| Command | Effect |
|---|---|
| `chasm pane move <PANE_ID> --beside <TARGET_ID> --side <left|right|up|down> [--size <10%..90%>] [--focus]` | Moves an existing pane beside another (default `--size` `50%`). |
| `chasm pane move <PANE_ID> --new-tab [--focus]` | Moves an existing pane into its own tab. |
| `chasm pane focus <PANE_ID>` | Focuses the pane and activates its tab and worktree. A tab zoomed on another pane unzooms. |
| `chasm pane zoom <PANE_ID>` | Zooms and focuses the pane. |
| `chasm pane unzoom <PANE_ID>` | Unzooms the tab containing the pane. |
| `chasm pane rename <PANE_ID> <NAME>` / `--clear` | Sets or clears the pane's independent header label. A pane keeps its name when moved or reopened. |
| `chasm pane resize <PANE_ID> (--width <10%..90%> \| --height <10%..90%>)` | Sets the branch's share at the nearest matching horizontal or vertical divider. |
| `chasm pane swap <PANE_A> <PANE_B>` | Swaps two panes' positions. |
| `chasm pane rotate <PANE_ID> [--back]` | Rotates every pane in the tab forward (or backward with `--back`) in cycle order. |
| `chasm pane close <PANE_ID>` | Ends a terminal or detaches a chat pane. |

For example, this snippet splits a new shell beside the calling chat, swaps them and returns focus to the chat:

```bash
chat=$CHASM_PANE
shell=$(chasm pane split right --pane "$chat" --name scratch --focus)
chasm pane swap "$chat" "$shell"
chasm pane focus "$chat"
```
