# Keys

## Linux

Press **Ctrl+Shift+Space** for the prefix, then `?` for prefix help or
`:` for commands. Press the prefix twice to send it through. The
prefix sequences below work on both platforms. Use the prefix then 1–9
to select a tab, `a v` or `a s` to split with an agent, and `r` or
`m` then an arrow to resize or move a pane.

In terminals, **Ctrl+Shift+C** copies and **Ctrl+Shift+V** pastes.
Ctrl+C interrupts, Ctrl+V quotes the next key in shells that support it,
and Ctrl+F goes to the program. Alt sends Meta by default. AltGr and
composed text use the keyboard layout. In text fields use Ctrl+C/X/V,
Ctrl+Shift+V for plain text and Ctrl+A to select all. Ctrl+Z undoes and
Ctrl+Y or Ctrl+Shift+Z redoes.

### Linux direct keys

| Key | Command |
|---|---|
| Ctrl+Shift+D | `split-right` |
| Ctrl+Shift+E | `split-down` |
| Ctrl+Shift+H | `focus-left` |
| Ctrl+Shift+J | `focus-down` |
| Ctrl+Shift+K | `focus-up` |
| Ctrl+Shift+L | `focus-right` |
| Ctrl+PageUp | `navigate-back` |
| Ctrl+PageDown | `navigate-forward` |
| Ctrl+Shift+PageDown | `next-pane` |
| Ctrl+Shift+PageUp | `prev-pane` |
| Ctrl+Shift+↩ | `toggle-zoom` |
| Ctrl+Tab | `next-tab` |
| Ctrl+Shift+Tab | `prev-tab` |
| Ctrl+Shift+O | `choose-window` |
| Ctrl+Shift+T | `new-agent-tab` |
| Ctrl+Shift+N | `new-shell-tab` |
| Ctrl+Shift+W | `close-pane` |
| Ctrl+Shift+B | `toggle-changes` |
| Ctrl+Shift+A | `next-attention` |
| Ctrl+Shift+P | `command-palette` |
| Ctrl+Shift+S | `search` |
| Ctrl+Shift+Y | `show-history` |
| Ctrl+Shift+F | `find` |
| Ctrl+Shift+G | `find-next` |
| Ctrl+Shift+R | `find-prev` |
| Ctrl+= | `text-larger` |
| Ctrl++ | `text-larger` |
| Ctrl+- | `text-smaller` |
| Ctrl+0 | `text-reset` |
| Ctrl+Shift+I | `show-keys` |

Ctrl+Shift+Q is reserved for Quit. In History, Ctrl+Shift+Backspace asks to delete the
selection when the query is empty. In the terminal find field, Alt+C
toggles case and Alt+R toggles regular expressions.

### Linux composer

| Key | Command |
|---|---|
| ↩ | `steer` |
| Alt+↩ | `send` |
| Ctrl+↩ | `steer` |
| Ctrl+S | `stash-draft` |
| Esc | `stop` |
| Shift+Tab | `cycle-agent` |
| Alt+↑ | `increase-effort` |
| Alt+↓ | `decrease-effort` |

The configuration syntax below is shared. On Linux, `cmd` means Super.
Rebinding a Linux direct key keeps it active in terminals. Other Ctrl
and Alt direct keys leave terminal input alone. The prefix takes
precedence over direct keys, which take precedence over composer keys.
For symbols, write the character the layout types, omitting Shift.
For example, use `ctrl-+` even when typing + requires Shift.

## macOS

The shortcuts and configuration examples below use macOS defaults.
See [Linux](#linux) for the corresponding keys and terminal rules.

Chasm has one keymap. It holds two kinds of key, which work side by side:

- **⌘ keys** run a command from anywhere. Every one has ⌘, which a terminal
  never receives, so they never reach the program in a pane.
- **The prefix**, ⌃F by default, followed by a key, as in tmux. `⌃F ?` lists
  those keys and `⌃F :` lists every command.

`keys.prefix_key: none` turns the prefix off. Then ⌃F goes back to terminals
and to the composer, where it moves forward a character, and only the ⌘ keys
remain. `⌘/` opens the list of every key without the prefix, and `⇧⌘P` lists
every command with its keys.

### Terminal paste

Drop files or folders onto a terminal pane to insert their original paths at
the cursor. Chasm escapes shell characters and separates paths with spaces.
If any path contains a control character or isn't valid UTF-8, Chasm refuses
the whole drop.

With an image on the clipboard, ⌘V saves a private PNG and inserts its path.
The file stays available when you switch panes and is deleted when that
terminal run ends. Neither action presses Enter.

### Terminal links

Hold ⌘ over a URL to underline it and preview its destination. ⌘-click to
open it, even when the URL wraps across rows. Right-click for **Open Link**
and **Copy Link**. If the running program takes mouse input, hold ⌘ while
right-clicking to get the link menu.

### The image viewer

Click an image in a chat to open it over the window. Its keys are fixed:

| Key | Does |
|---|---|
| ← → | the chat's previous or next image |
| ↑ ↓ | move a magnified image up or down |
| ⇧← ⇧→ ⇧↑ ⇧↓ | move a magnified image |
| + or =, − | zoom in, zoom out |
| 1 | actual size |
| 0 | fit to the window |
| Esc | close |

← and → go through every image in the chat in order: attached images,
images shown in messages and PNG or JPEG files that messages link to. They
stop at the first and last, keep the zoom and keep the offset from the middle,
so two shots of the same size show the same region. The toolbar shows the
position, such as **2 / 5**, with buttons for the previous and next image.

### Opening files in an editor

⌘O (`open-in-editor`, also ⌃F e) opens the selected worktree in your
editor. While the changes panel has the keys, it opens the file in view
instead, at the line in view: the file viewer's marked line until you
scroll away, or the first line on screen. The viewer's header has an
**Edit** button that does the same. ⌘-click a file link or citation in a
chat to open it in the editor at its line; a plain click shows it in the
viewer. A changed file's right-click menu offers **Open in editor**.

`editor` in the config file says what opens and where:

```yaml
editor:
  command: nvim                  # opens worktrees, and files without `file`
  file: nvim +{line} {path}      # opens a file at a line
  in: split-right                # where it runs
  keep: false                    # true keeps the pane after the editor exits
```

- `editor: zed` alone is the command. Chasm adds the directory or file as
  the last argument, and a line in the form editors it knows take (Zed,
  VS Code, Cursor, Sublime Text, Vim, Neovim, Helix, Emacs…).
- `file` is a command with placeholders: `{path}` (absolute), `{line}`
  (counted from 1, 1 when unknown), `{column}` (always 1, as Chasm opens
  files at a line) and `{root}` (the worktree's root, or the file's
  directory outside a worktree). Write
  `{{` and `}}` for braces. Chasm splits it into words as a shell would,
  then fills each placeholder inside its word, so a file name is always
  part of one argument and never shell syntax. To use a shell, pass the
  path as an argument: `file: sh -c 'nvim "$1"' sh {path}`.
- `in` is one of `auto` (default: a terminal editor such as Vim, Neovim,
  Helix or Emacs in a new tab, others as their own app), `split-right` or
  `split-down` (beside the selected pane of the worktree), `tab`,
  `popup` (sized by `size`, default `big`) or `app`. With `file` set,
  `in` places files only, and a worktree opens as `auto` would. A
  terminal editor runs at the root of the chat's worktree, else the
  worktree holding the file, else the selected one, and takes the keys.
- When a terminal editor exits, its pane closes, as other command panes
  do. `keep: true`, or `terminal.remain_on_exit`, keeps a split's or a
  tab's pane with ↵ to open a shell there. A popup closes once its
  editor exits.
- Links to directories, app bundles, executables and anything else that
  isn't a plain file are revealed in Finder instead.

Some other `file` commands: `code -g {path}:{line}:{column}` with
`in: app`, `hx {path}:{line}` or `emacsclient -t +{line}:{column} {path}`.

### Changing keys

Keys go in the config file under `keys`. A key is written as modifiers joined
with `-` and then the key: `cmd-shift-e`, `ctrl-f`, `alt-cmd-left`. Its value
is a command, `script <name>`, `popup <name> [args]` or `none`, which unbinds it.

```yaml
keys:
  prefix_key: ctrl-space  # a key, or none; default ctrl-f
  prefix:
    f: popup files     # after the prefix
  direct:
    cmd-shift-e: popup workmux
    cmd-b: none        # without the prefix
  composer:
    cmd-enter: send
```

- `prefix` entries are keys after the prefix, or two keys written with a
  space (`g d`). While `prefix_key` is `none` they have no effect, and the
  config reports it; they stay in the file for when the prefix comes back.
- `direct` entries are single keys. Keys with ⌃ or ⌥ and no ⌘ don't work while a
  terminal has focus, which keeps them, and the config says so.
- A key replaces the built-in one of the same name. Binding a key replaces
  the sequences it starts, and a sequence replaces the key it starts with.
- `channels.<channel>` can set any of these for one channel.

Every command that has a name can be bound, including those without a key by
default:

- Panes and worktrees: `rotate-panes`, `close-terminal`, `set-up-git`,
  `rebase-worktree`, `merge-worktree`, `copy-branch-name`, `reveal-in-finder`,
  `recently-removed` and `close-project`.
- The shown session: `rename-session`, `copy-debug-info`, `archive-session`,
  `restore-session`, `snooze-session`, `wake-session`, `toggle-read`,
  `stop-agent`, `stop-turn`, `fork-session`, `edit-last-prompt`, `hand-over`,
  `choose-model`, `choose-mode`, `choose-effort`, `choose-agent` (a session
  that hasn't started) and `focus-composer`.
- The app: `show-history`, `show-processes`, `open-port` and `stop-process`.

The command palette lists each of them by name.

### Personal scripts

Add a command to `scripts` in your Chasm config to list it in the command
palette. The title defaults to the script name. Bind it under `prefix` or
`direct` with no arguments, or leave it unbound. The palette shows keys
that work where you opened it. For instance, a custom Ctrl+Shift+U
belongs to the shell in a Linux terminal. Use the prefix there.
Saving the config refreshes the open palette and keeps your search,
highlighted command if still present, and original pane.

```yaml
scripts:
  dev:
    title: Dev server and logs
    command: ~/.local/bin/chasm-dev
keys:
  prefix:
    d: script dev
```

For example, save this as the executable `~/.local/bin/chasm-dev` and
adjust the commands for your project. Run it from a chat to put the
server on the right and its logs underneath. Running it again reuses
the named commands in this worktree, including those in another tab.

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

The configured shell runs the command with `-c` at the worktree root
under its profile. It has no terminal. Standard input and output are
discarded. Failure shows a notice with the end of standard error.
After 30 seconds chasmd stops the script group. Panes it created stay
open. Scripts run with your permissions, so review any project code they
invoke. Chasm never discovers scripts from the checkout.

The script gets `CHASM_CHANNEL`, `CHASM_WORKTREE`, `CHASM_WINDOW`,
`CHASM_PANE`, `CHASM_PANE_DIR` and either `CHASM_CHAT` or `CHASM_TERMINAL`.
These identify the pane you invoked it from, even if you switch tabs.
The pane directory falls back to the worktree root.

#### Using chasm pane

Run `chasm pane list` to see pane IDs grouped by window (tab). Each tab
has one selected pane. The active tab is marked. Use `chasm pane rename
ID NAME` to change the label in the pane header, or `chasm pane rename ID
--clear` to remove it. Unless explicitly renamed, a tab uses the name
of its main chat pane or, for terminal-only tabs, the selected pane.
A pane keeps its name when moved or reopened.

Use `chasm pane list --json` for one object per pane in tab and tree order.
The path records the horizontal or vertical axis, the pane's side and the
first child's share in thousandths at each split. A pane ID follows its
resource through moves. A window ID names a tab. Use `--worktree PATH`
to override `CHASM_WORKTREE` or the worktree containing your current directory.

`new`, `split`, `find`, `neighbor` and `replace` print a pane ID, or one
object with `--json`. A successful split reserves a run before the command
is ready. Creation preserves focus and zoom unless you pass `--focus`.
For example, this shortcut swaps a new shell with your chat and returns
focus to the chat.

```bash
chat=$CHASM_PANE
shell=$(chasm pane split right --pane "$chat" --name scratch --focus)
chasm pane swap "$chat" "$shell"
chasm pane focus "$chat"
```

`find` matches the exact name. Add `--window "$CHASM_WINDOW"` to search
only the invoking tab. Concurrent scripts can race and create duplicates.
Only exit 3 means the name was absent.

| Exit | Meaning |
|---|---|
| 0 | One placed chat or starting or running terminal |
| 1 | Invalid scope or operational failure |
| 2 | Invalid usage |
| 3 | No match |
| 4 | Multiple matches |
| 5 | Blocked terminal |
| 6 | Retained terminal that exited or failed |

At an interactive Chasm shell prompt, `chasm pane replace --here --new-agent`
opens a blank chat in the same position. The shell moves to a new background
tab with its jobs and scrollback. The chat starts its agent on first send.
Use `chasm pane --help` for the full list of layout commands.

### The composer's keys

`keys.composer` sets what a key does in the composer's text field.
While the agent is working, Enter steers the current turn immediately.
Option+Enter queues a follow-up for after that turn. When the agent is
idle, both commands send a normal prompt. Shift+Enter inserts a newline.

To queue with Enter and steer with Option+Enter, swap the two bindings.
⌘Enter still steers.

```yaml
keys:
  composer:
    enter: send
    alt-enter: steer
```

These are the default bindings.

| Key | Command |
|---|---|
| ↩ | `steer` |
| ⌥↩ | `send` |
| ⌘↩ | `steer` |
| ⌘S | `stash-draft` |
| Esc | `stop` |
| ⇧⇥ | `cycle-agent` |
| ⌥↑ | `increase-effort` |
| ⌥↓ | `decrease-effort` |

⌥↑ and ⌥↓ change reasoning effort for the next turn by one level, stopping
at the model's highest and lowest levels. If the current level is unknown,
choose one with ⌥⌘E first.

While the agent is idle, press Esc twice within half a second to open
Rewind in place of the composer. It lists the session's prompts as a
timeline of every prompt the session can be rewound to, including those
too far back for the transcript to have loaded yet, that ends at **Now**,
which is selected and rewinds nothing. Press
↑ once to choose the latest prompt, then ↑ again for older prompts; ↓ steps
forward, Home chooses the oldest prompt, End returns to **Now**, and 1 to 9
choose a prompt by its number. A click on a row, or on a prompt in the
transcript, chooses it too.

The transcript scrolls to the chosen prompt and marks where the
conversation would end: a line above that prompt, with everything after it
dimmed. The chosen prompt returns to the composer when you rewind.

Press ↵ to rewind, or ⇥ to toggle **Also restore files** before
confirming. ⇧↵ rewinds and restores files in one step unless another
session shares the worktree and the box is unchecked. In that case ⇧↵
checks the box and shows a warning. Press ↵ to confirm. Esc closes Rewind
and puts the transcript back where it was. Agents started by the session
keep running and retain their worktrees and branches.

Double Esc works anywhere in the chat unless the first Esc stops a running
turn or closes a menu. It also works while a chat is shown and focus is in
no pane, such as after launch or a click in the sidebar; a terminal, an
editor or an open dialog keeps its Esc. You can't rebind double Esc. The `edit-last-prompt`
command and the pencil on a prompt open Rewind too, the pencil at its
prompt.

`none` gives a key back to the text field. To send with ⌘↩, and make ↩ a
newline:

```yaml
keys:
  composer:
    enter: none
    cmd-enter: send
    alt-cmd-enter: steer
```

A key that types, such as `x` or `space`, can't be bound: it could never be
typed again. Neither can ⌘C, ⌘V, ⌘X, ⌘A, ⌘Z or ⇧⌘Z.

## Built-in ⌘ keys

The ⌘ keys avoid the combinations macOS keeps: ⌘Space, ⌘⇥, ⌘`, ⌘H, ⌘M, ⌘Q,
⌥⌘D, ⌃⌘D, ⇧⌘/ and the screenshot keys.

### Back and Forward

| Key | Command |
|---|---|
| ⌘[ | `navigate-back` |
| ⌘] | `navigate-forward` |

Back and Forward retrace visits to chats and terminals across worktrees,
projects and profiles. A visit in another profile switches the window to that
profile first, and switching profiles with the profile switcher counts as a
visit, so Back returns to where you were in the previous profile. Closed panes
and visits in removed profiles are skipped. Visiting a new destination after
going back clears the forward path.

### Panes

| Key | Command |
|---|---|
| ⌘D | `split-right` |
| ⇧⌘D | `split-down` |
| ⌘\ | `split-agent-right` |
| ⇧⌘\ | `split-agent-down` |
| ⌃⌘H | `focus-left` |
| ⌃⌘← | `focus-left` |
| ⌥⌘← | `focus-left` |
| ⌃⌘J | `focus-down` |
| ⌃⌘↓ | `focus-down` |
| ⌥⌘↓ | `focus-down` |
| ⌃⌘K | `focus-up` |
| ⌃⌘↑ | `focus-up` |
| ⌥⌘↑ | `focus-up` |
| ⌃⌘L | `focus-right` |
| ⌃⌘→ | `focus-right` |
| ⌥⌘→ | `focus-right` |
| ⌥⌘] | `next-pane` |
| ⌥⌘[ | `prev-pane` |
| ⌥⇧⌘← | `swap-left` |
| ⌥⇧⌘↓ | `swap-down` |
| ⌥⇧⌘↑ | `swap-up` |
| ⌥⇧⌘→ | `swap-right` |
| ⌃⇧⌘← | `resize-left` |
| ⌃⇧⌘↓ | `resize-down` |
| ⌃⇧⌘↑ | `resize-up` |
| ⌃⇧⌘→ | `resize-right` |
| ⌃⌘Z | `toggle-zoom` |
| ⇧⌘↩ | `toggle-zoom` |
| ⌘W | `close-pane` |

### Windows

`reopen-side-chat` (⇧⌘T) shows again the side chat whose pane you closed
last, beside its parent, preferring one of the selected agent's side chats.
Side chats deleted or archived since are skipped.

After the prefix, `⌃I` runs `new-shell-in` and `a i` runs `new-agent-in`. The
prefix tells `⌃I` apart from `⇥`, which runs `last-tab`.

| Key | Command |
|---|---|
| ⌘T | `new-agent-tab` |
| ⌥⌘T | `new-shell-tab` |
| ⇧⌘T | `reopen-side-chat` |
| ⌘I | `new-agent-in` |
| ⇧⌘I | `new-shell-in` |
| ⌃⌘N | `next-tab` |
| ⇧⌘] | `next-tab` |
| ⌃⌘P | `prev-tab` |
| ⇧⌘[ | `prev-tab` |
| ⌘P | `choose-window` |
| ⇧⌘R | `rename-tab` |
| ⇧⌘W | `close-tab` |
| ⌘1 | `tab-1` |
| ⌘2 | `tab-2` |
| ⌘3 | `tab-3` |
| ⌘4 | `tab-4` |
| ⌘5 | `tab-5` |
| ⌘6 | `tab-6` |
| ⌘7 | `tab-7` |
| ⌘8 | `tab-8` |
| ⌘9 | `tab-9` |

### Project and sidebar

`next-attention` (⌃F Space or ⇧⌘A) stays in the active profile, even when
it wraps. It starts with the agents that have waited longest for you, then
visits agents with unread completed turns, newest first.

An unanswered inline question gets a `?` in the sidebar even while the agent
keeps working. Opening the chat leaves it there. Answer each question or
send a regular follow-up to move on.

⌃⌘A or ⌃F ⌃A archives the shown session. For the prefix shortcut, hold
Control while pressing F then A. A plain `a` after the prefix still starts
the agent commands.

`switch-project` (⇧⌘J, or `⌃F ⌃J`) lists the sidebar's projects, the most
recently visited first, and goes back to where you were in the one you pick:
the worktree, and the agent or terminal it showed, with that worktree's tabs
and splits as you left them. If that is gone, it shows the project's most
recent agent or shell, else its main worktree; it never starts one.
`last-project` (`⌃F ⌃L`) goes straight back to the project visited before
this one.

When a lead in a linked worktree starts workers in separate worktrees of
the same project, the sidebar lists their branches right under the lead's
row, even when other sessions or terminals share the lead's card. Select a
worker to switch to its worktree. Grouping stops after one level. Agents
started from the main checkout and workers sharing a card with another
session or shell keep their usual places.

Click the arrow beside the lead session to fold its workers. A folded
lead's count shows on its worktree's row, or on the lead's own row when
the card has several leads. If a worker needs you, click the count to go
straight to it. ⌥⌘J, ⌥⌘K and
⌥⌘1–9 follow the visible rows, skipping folded workers.

After the prefix, `⌃X` runs `remove-worktree`, `⌃M` runs
`merge-and-remove-worktree`, `⌃W` runs `clean-up-worktrees` and `⌃E` runs
`maximise-changes`.

In the changes panel, `⇥` switches between the Uncommitted and Branch scopes.
Branch includes all changes since the worktree diverged from its base branch,
including uncommitted edits. The chat header shows the base between the project
and the current branch. In the sidebar, bright counts show uncommitted edits
and dimmed counts show the branch total when it differs. A dot replaces the
uncommitted counts when space is tight. Click either to open its scope. The
panel starts on Uncommitted, or on Branch when nothing is uncommitted.

Page Up and Page Down scroll the focused diff by 90% of its visible height.
While you write a comment, those keys move within the comment.

`remove-worktree` skips confirmation and deletes the local branch when
there's no work to lose and nothing needs review. Idle agents are archived
and idle shells close. If a running process or an incomplete scan needs
review, branch deletion is preselected for a clean worktree. Press `b` to
toggle it. Local changes or commits only the branch keeps leave it unchecked.

`merge-worktree` merges the selected worktree's branch into its base and keeps
the worktree. While a merge runs, the worktree's line in the sidebar says
"merging…", including for merges started by an agent or the CLI.
`merge-and-remove-worktree` opens the Remove worktree sheet.
Removal deletes the merged branch by default. Press `b` to keep it. Press
`↵` to confirm and return to the workspace while the pre-merge hooks, the
merge and the removal run. The worktree's line says "merging…" and then
"removing…"; click it to see each step. After a successful merge, Chasm checks
the worktree again before removing it. If work exists only there or a new
process is running, the line says "review": click it to see what needs your
confirmation. A merge or removal that fails says so on the line, and a click
shows why and offers a retry.

If a worktree disappears, its remaining tabs and shells stay together under
a struck-through heading. A branch icon marks the last known branch and a
folder icon marks a directory name. Hover over the heading for the path.
`missing` means the checkout is no longer listed. `removed` means Chasm has
confirmation of the removal. Select a session to read it on its own. Its
number and attention shortcuts still work.

A project stays in the sidebar once it has had an agent or a shell, until
`close-project` closes it: its agents are archived, whatever they are doing,
and its tabs and shells close, after a question when something is at work or
waiting on you, and the sidebar stops listing it. For a project with nothing
live it only takes it out.
`move-project-up` and `move-project-down` (⌥⇧⌘K and ⌥⇧⌘J, or `⌃F m` then
`u` or `d`, again and again) move the project in view among the others;
dragging its heading does the same. Clicking the heading goes back to where
you were in the project.

| Key | Command |
|---|---|
| ⌘N | `new-worktree` |
| ⌥⌘J | `next-line` |
| ⌥⌘K | `prev-line` |
| ⌥⇧⌘K | `move-project-up` |
| ⌥⇧⌘J | `move-project-down` |
| ⇧⌘A | `next-attention` |
| ⌃⌘A | `archive-session` |
| ⌘B | `toggle-changes` |
| ⇧⌘B | `maximise-changes` |
| ⌘O | `open-in-editor` |
| ⇧⌘J | `switch-project` |
| ⌥⌘P | `switch-profile` |
| ⌥⌘F | `toggle-focus` |
| ⌥⌘A | `choose-agent` |
| ⌥⌘O | `choose-model` |
| ⌥⌘U | `choose-mode` |
| ⌥⌘E | `choose-effort` |
| ⌥⌘1 | `line-1` |
| ⌥⌘2 | `line-2` |
| ⌥⌘3 | `line-3` |
| ⌥⌘4 | `line-4` |
| ⌥⌘5 | `line-5` |
| ⌥⌘6 | `line-6` |
| ⌥⌘7 | `line-7` |
| ⌥⌘8 | `line-8` |
| ⌥⌘9 | `line-9` |

### App

| Key | Command |
|---|---|
| ⇧⌘P | `command-palette` |
| ⌘K | `search` |
| ⌘/ | `show-keys` |
| ⌘, | `open-config` |
| ⌘F | `find` |
| ⌘G | `find-next` |
| ⇧⌘G | `find-prev` |
| ⌘= | `text-larger` |
| ⌘+ | `text-larger` |
| ⌘- | `text-smaller` |
| ⌘0 | `text-reset` |

## What stays fixed on macOS

Keys that operate the focused text field, list or dialog are the same
everywhere, so they can't be rebound.

| Keys | Why |
|---|---|
| ⌘Q, ⌘H, ⌘M, ⌘\` | macOS owns them |
| ⌘C ⌘V ⌘X ⌘A ⌘Z ⇧⌘Z | clipboard and undo in a terminal and the composer; a `direct` entry for one warns |
| the composer's editing keys | the composer behaves like a macOS text field |
| the composer's ↑ and ↓ recall, ⌫ on a mention, the completion menu | they depend on the caret and the menu |
| Esc Esc in a chat | the same as in Claude Code and pi |
| ⌥L and ⌥B in a new session's composer, or the branch and base fields beside it | open where the agent runs, and the branch a new worktree starts from |
| lists, pickers, sheets and dialogs: ↑ ↓ ⌃N ⌃P ↩ ⌘↩ ⇥ ⇧⇥ Esc Space ⌘⌫ | the same in every list |
| the find bar's own keys, renaming a tab, writing a comment | the same |

## Typing characters with ⌥

⌥ with a digit types characters on many layouts, such as `@` and `{`. No
built-in key uses it, and a terminal passes those characters to its program.
