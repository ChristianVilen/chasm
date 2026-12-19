---
title: Keys
description: Default macOS and Linux shortcuts, prefix keys, composer keys and how to rebind them.
---

## How the keymap works

Chasm uses one keymap where two kinds of window shortcut work side by side:

- **Direct keys** (`keys.direct`): single keystrokes that run a command directly.
- **Prefix keys** (`keys.prefix`): tmux-style shortcuts armed by a prefix key (`Ctrl+F` on macOS, `Ctrl+Shift+Space` on Linux by default). While armed, the next key goes only to chasm—never to a focused terminal or input method. Pressing `Esc`, an unbound key, clicking or switching focus disarms the prefix. Pressing the prefix key twice sends it through (`send-prefix`).

### Precedence

Bindings resolve in this order: **prefix key** > **direct keys** > **composer keys**. A key assigned as `keys.prefix_key` cannot also be bound under `keys.direct`, and any key taken by the prefix key or `keys.direct` wins over `keys.composer`.

### Two-key prefix sequences and repeating leaders

After the prefix, a binding can be one key (such as `c`) or two keys separated by a space (such as `a c` for a new agent tab).

When every sequence starting with a first key runs a repeating command (`resize-*`, `swap-*` or `move-project-*`), that leader stays active after each press until you press another key or `Esc`. By default:

- `a` starts non-repeating agent commands (`a c`, `a v`, `a s`, `a i`, `a n`).
- `r` starts repeating resize commands (`h`/`j`/`k`/`l` or arrows).
- `m` starts repeating move commands (`h`/`j`/`k`/`l`, arrows, `b`, `n`, `u`, `d`).

### Disabling the prefix

Set `keys.prefix_key: none` to turn off the prefix completely. Only direct keys remain active, and the former prefix key returns to terminals and the composer (on macOS, `Ctrl+F` moves forward a character in the composer again). Existing entries under `keys.prefix` stay in your config file for when you re-enable a prefix, and `chasm config check` warns that they have no effect while `prefix_key` is `none`.

### Annotating a browser page

When a local page has loaded beside the chat, press `⇧⌘M` on macOS or `Ctrl+Shift+M` on Linux (`annotate-page`) to freeze it and mark a region. The shortcut works from the chat or the page. If the page has focus, the shortcut captures it before focus moves, so an open suggestion list stays in the picture. Press `Esc` to cancel. Without a loaded page, the key goes to the focused pane.

### Browser pane keys

While the browser pane has the keyboard, in its page or its address bar, it takes these keys as a browser does:

| macOS | Linux | Action |
| --- | --- | --- |
| `⌘R` | `Ctrl+R`, `F5` | Reload the page |
| `⌘L` | `Ctrl+L` | Select the address |
| `⌘[` | `Alt+←` | Go back to the previous page |
| `⌘]` | `Alt+→` | Go forward |
| `⌘W` | `Ctrl+Shift+W` | Close the browser pane (`close-pane`), asking first if notes are kept |

Elsewhere `⌘R` restarts the app and `⌘[` / `⌘]` move back and forward through chats. A key you bind to a command in `keys.direct` runs that command in the browser too. `toggle-browser` opens or hides the local page beside the selected chat, as the globe in the chat's header does; it has no default key, so run it from the command palette or bind one.

### Discovering keys in the app

- `show-keys` (`⌘/` on macOS, `Ctrl+Shift+I` on Linux): opens the shortcut card showing your effective direct and prefix bindings.
- `command-palette` (`⇧⌘P` on macOS, `Ctrl+Shift+P` on Linux, or `<prefix> :`): lists every command and personal script alongside the shortcuts that work in the current pane.
- `<prefix> ?`: opens the prefix shortcut card while keeping the prefix armed so you can press the key you looked up right away (unless you bind `?` to something else).
- The macOS menu bar (File, Edit, View, Session, Window and Help) lists the common commands, each with the direct key that runs it in your keymap, including your `keys.direct` changes. A command with only a prefix key shows no key there. The Session menu acts on the shown session and is dimmed when no session is shown. Commands are also dimmed while the command palette, a sheet, a rename or the armed prefix has the keyboard. Help's search field finds any menu command by name.

## Rebinding keys

Keybindings live under `keys` in `config.yaml` (see [Keys configuration](/configuration/#keys)). Your entries merge over the built-in tables, and any entry can be overridden per channel under `channels.<channel>.keys` (see [Channel overrides](/configuration/#channel-overrides)).

```yaml
keys:
  prefix_key: ctrl-space   # a key, or none (default: ctrl-f on macOS, ctrl-shift-space on Linux)
  prefix:
    f: popup files
    g d: popup files -d    # two-key sequence: g, then d
    x: none                # unbind a default key
  direct:
    cmd-shift-e: script dev
    cmd-b: none
  composer:
    enter: send
    alt-enter: steer
```

### Key and modifier syntax

Write a key as modifiers joined with `-` followed by the key name (`cmd-shift-e`, `ctrl-f`, `alt-cmd-left`, `ctrl--` for Ctrl plus minus). Modifier order does not matter (`cmd-shift-e` and `shift-cmd-e` are identical).

- **Modifiers**:
  - `ctrl` or `control`
  - `alt` or `option`
  - `shift` (a single uppercase ASCII letter such as `ctrl-C` implies `shift`)
  - `cmd`, `super` or `win` (Command on macOS, Super on Linux)
  - `fn`
- **Named keys**: `enter`, `escape`, `tab`, `space`, `backspace`, `left`, `right`, `up`, `down`, `pageup`, `pagedown`, and function keys (`f1`–`f12`).
- **Shifted symbols**: write the character your keyboard layout types and omit `shift`—for example `ctrl-+`, `%`, `"`, `&`, `{`, `}`, `:`, `(` and `)`. On Linux, combining `shift` with a non-letter symbol is rejected because XKB delivers the typed symbol without `shift`.
- **Prefix key requirements**: `keys.prefix_key` must include at least one of `ctrl`, `alt` or `cmd`, and cannot be a reserved app or clipboard/undo key.

### Binding values

| Value | Allowed in | Meaning |
|---|---|---|
| `<command>` | `prefix`, `direct`, `composer` | Runs a built-in command (`COMMAND_NAMES` for `prefix`/`direct`, `COMPOSER_COMMAND_NAMES` for `composer`). |
| `popup <name> [args]` | `prefix`, `direct` | Opens a popup defined under `popups`, appending optional `args` after a space (see [Custom popups](/popups/#custom-popups)). |
| `script <name>` | `prefix`, `direct` | Runs a personal script defined under `scripts`, with no arguments (see [Personal scripts](/popups/#personal-scripts)). |
| `none` | `prefix`, `direct`, `composer` | Unbinds the key (under `composer`, gives the key back to the text field). |

### Sequences and replacements

- Under `keys.prefix`, keys can be one stroke or two strokes separated by a space (`a c`). Under `keys.direct` and `keys.composer`, only single keys are allowed.
- Binding a single key under `keys.prefix` replaces every built-in sequence that starts with it (`a: none` unbinds all `a …` shortcuts; `r: toggle-zoom` replaces all `r …` resize shortcuts).
- Binding a two-key sequence under `keys.prefix` replaces a built-in single key that starts with the same first key (`c x: close-pane` replaces `c`), unless the sequence is bound to `none`.
- Binding both a single key and a sequence starting with it in the same file is an error; the sequence is dropped because the single key runs immediately.

### Terminal pass-through rules

- **macOS**: direct keys with `cmd` work everywhere, including terminals. Direct keys using `ctrl` or `alt` without `cmd` do not fire while a terminal has focus (terminals keep Control and Option chords), and `chasm config check` warns you. Binding a terminal/composer clipboard or undo key (`cmd-c`, `cmd-v`, `shift-cmd-v`, `cmd-x`, `cmd-a`, `cmd-z`, `shift-cmd-z`) under `keys.direct` also warns that it hides the pane's own shortcut.
- **Linux**: `Super` (`cmd`) chords, keys without `ctrl`/`alt`, `Ctrl+Shift+F5` (restart) and every key in Linux's built-in direct table keep working inside terminals even when rebound to another command. Other `Ctrl` and `Alt` direct bindings leave terminal input alone, and `chasm config check` warns about it. `Ctrl+Shift+Q` is reserved for Quit and cannot be rebound.

## Prefix keys

The prefix shortcuts below are shared across macOS and Linux. Press the prefix key (`Ctrl+F` on macOS, `Ctrl+Shift+Space` on Linux) followed by the key or sequence. No default prefix key requires `Shift` on letters; bare keys act on shells and `a` leads agent commands.

### Panes

| Key | Command | Notes |
|---|---|---|
| `v`, `%` | `split-right` | Split with a shell on the right |
| `s`, `"` | `split-down` | Split with a shell below |
| `h`, `←` | `focus-left` | Focus pane to the left |
| `j`, `↓` | `focus-down` | Focus pane below |
| `k`, `↑` | `focus-up` | Focus pane above |
| `l`, `→` | `focus-right` | Focus pane to the right |
| `o` | `next-pane` | Next pane |
| `z` | `toggle-zoom` | Zoom or unzoom the selected pane |
| `r h`, `r ←` | `resize-left` | Move divider left (repeating) |
| `r j`, `r ↓` | `resize-down` | Move divider down (repeating) |
| `r k`, `r ↑` | `resize-up` | Move divider up (repeating) |
| `r l`, `r →` | `resize-right` | Move divider right (repeating) |
| `m h`, `m ←` | `swap-left` | Swap with pane to the left (repeating) |
| `m j`, `m ↓` | `swap-down` | Swap with pane below (repeating) |
| `m k`, `m ↑` | `swap-up` | Swap with pane above (repeating) |
| `m l`, `m →` | `swap-right` | Swap with pane to the right (repeating) |
| `m b`, `{` | `swap-prev` | Swap with previous pane (`m b` repeats) |
| `m n`, `}` | `swap-next` | Swap with next pane (`m n` repeats) |
| `x` | `close-pane` | Close the selected pane |

### Tabs and windows

| Key | Command | Notes |
|---|---|---|
| `c` | `new-shell-tab` | New shell tab |
| `ctrl-i` | `new-shell-in` | New shell tab in a picked worktree (distinct from `Tab`) |
| `n` | `next-tab` | Next tab |
| `b` | `prev-tab` | Previous tab |
| `1`–`9` | `tab-1`–`tab-9` | Select tab by number |
| `tab` | `last-tab` | Previously selected tab |
| `w` | `choose-window` | Choose a tab or worktree |
| `,` | `rename-tab` | Rename the current tab |
| `q`, `&` | `close-tab` | Close the current tab |

### Agents

| Key | Command | Notes |
|---|---|---|
| `a c`, `a a` | `new-agent-tab` | New agent tab |
| `a i` | `new-agent-in` | New agent tab in a picked worktree |
| `a v` | `split-agent-right` | Split with an agent on the right |
| `a s` | `split-agent-down` | Split with an agent below |
| `a n` | `new-worktree` | Create a new worktree |

### Project, sidebar and app

| Key | Command | Notes |
|---|---|---|
| `p` | `toggle-popup` | Toggle the popup shell (see [Popup shell](/popups/#popup-shell)) |
| `space` | `next-attention` | Next agent needing attention in the active profile |
| `$` | `rename-session` | Rename the shown session |
| `ctrl-a` | `archive-session` | Archive the shown session |
| `(` | `prev-line` | Previous sidebar row |
| `)` | `next-line` | Next sidebar row |
| `m u` | `move-project-up` | Move current project up in the sidebar (repeating) |
| `m d` | `move-project-down` | Move current project down in the sidebar (repeating) |
| `ctrl-j` | `switch-project` | Switch project |
| `ctrl-l` | `last-project` | Previously visited project |
| `ctrl-p` | `switch-profile` | Switch profile |
| `ctrl-o` | `toggle-focus` | Focus sidebar on the current project or show all |
| `e` | `open-in-editor` | Open worktree or viewed file in your editor |
| `d` | `toggle-changes` | Toggle the changes panel |
| `ctrl-e` | `maximise-changes` | Maximise or restore the changes panel |
| `ctrl-s` | `toggle-sidebar` | Hide or show the sidebar |
| `ctrl-x` | `remove-worktree` | Remove worktree |
| `ctrl-w` | `clean-up-worktrees` | Clean up worktrees |
| `ctrl-m` | `merge-and-remove-worktree` | Merge and remove worktree |
| `:` | `command-palette` | Open the command palette |
| `t` | `select-theme` | Try the built-in themes and keep one (see [Trying themes](/configuration/#trying-themes)) |
| `<prefix key>` | `send-prefix` | Press the prefix key a second time to send it to the focused pane |
| `?` | *(built-in help)* | Open the prefix shortcut card while keeping the prefix armed (when unbound) |

`f` after the prefix is reserved for your file picker popup (`popup files`; see [File picker](/popups/#file-picker)) and shows a hint until you bind or unbind it. If you set `keys.prefix_key` to a key that already appears in the table above (such as `ctrl-m` or `ctrl-p`), pressing it twice runs `send-prefix` unless you rebind it in `keys.prefix`.

## macOS direct keys

On macOS, the default prefix key is `⌃F` (`ctrl-f`). Every built-in direct shortcut uses `⌘`, which terminals never receive, and avoids macOS system shortcuts (`⌘Space`, `⌘⇥`, ``⌘` ``, `⌘H`, `⌘M`, `⌘Q`, `⌥⌘D`, `⌃⌘D`, `⇧⌘/` and screenshot chords) as well as `⌃⌥` window-manager shortcuts.

### Navigation

| Key | Config name | Command |
|---|---|---|
| `⌘[` | `cmd-[` | `navigate-back` |
| `⌘]` | `cmd-]` | `navigate-forward` |

### Panes

| Key | Config name | Command |
|---|---|---|
| `⌘D` | `cmd-d` | `split-right` |
| `⇧⌘D` | `shift-cmd-d` | `split-down` |
| `⌘\` | `cmd-\` | `split-agent-right` |
| `⇧⌘\` | `shift-cmd-\` | `split-agent-down` |
| `⌃⌘H`, `⌃⌘←`, `⌥⌘←` | `ctrl-cmd-h`, `ctrl-cmd-left`, `alt-cmd-left` | `focus-left` |
| `⌃⌘J`, `⌃⌘↓`, `⌥⌘↓` | `ctrl-cmd-j`, `ctrl-cmd-down`, `alt-cmd-down` | `focus-down` |
| `⌃⌘K`, `⌃⌘↑`, `⌥⌘↑` | `ctrl-cmd-k`, `ctrl-cmd-up`, `alt-cmd-up` | `focus-up` |
| `⌃⌘L`, `⌃⌘→`, `⌥⌘→` | `ctrl-cmd-l`, `ctrl-cmd-right`, `alt-cmd-right` | `focus-right` |
| `⌥⌘]` | `alt-cmd-]` | `next-pane` |
| `⌥⌘[` | `alt-cmd-[` | `prev-pane` |
| `⌥⇧⌘←` | `alt-shift-cmd-left` | `swap-left` |
| `⌥⇧⌘↓` | `alt-shift-cmd-down` | `swap-down` |
| `⌥⇧⌘↑` | `alt-shift-cmd-up` | `swap-up` |
| `⌥⇧⌘→` | `alt-shift-cmd-right` | `swap-right` |
| `⌃⇧⌘←` | `ctrl-shift-cmd-left` | `resize-left` |
| `⌃⇧⌘↓` | `ctrl-shift-cmd-down` | `resize-down` |
| `⌃⇧⌘↑` | `ctrl-shift-cmd-up` | `resize-up` |
| `⌃⇧⌘→` | `ctrl-shift-cmd-right` | `resize-right` |
| `⌃⌘Z`, `⇧⌘↩` | `ctrl-cmd-z`, `shift-cmd-enter` | `toggle-zoom` |
| `⌘W` | `cmd-w` | `close-pane` |

### Tabs and windows

| Key | Config name | Command |
|---|---|---|
| `⌘T` | `cmd-t` | `new-agent-tab` |
| `⌥⌘T` | `alt-cmd-t` | `new-shell-tab` |
| `⇧⌘T` | `shift-cmd-t` | `reopen-side-chat` |
| `⌘I` | `cmd-i` | `new-agent-in` |
| `⇧⌘I` | `shift-cmd-i` | `new-shell-in` |
| `⌃⌘N`, `⇧⌘]` | `ctrl-cmd-n`, `shift-cmd-]` | `next-tab` |
| `⌃⌘P`, `⇧⌘[` | `ctrl-cmd-p`, `shift-cmd-[` | `prev-tab` |
| `⌘1`–`⌘9` | `cmd-1`–`cmd-9` | `tab-1`–`tab-9` |
| `⌘P` | `cmd-p` | `choose-window` |
| `⇧⌘R` | `shift-cmd-r` | `rename-tab` |
| `⇧⌘W` | `shift-cmd-w` | `close-tab` |

### Sidebar, project and session

| Key | Config name | Command |
|---|---|---|
| `⌘N` | `cmd-n` | `new-worktree` |
| `⌥⌘J` | `alt-cmd-j` | `next-line` |
| `⌥⌘K` | `alt-cmd-k` | `prev-line` |
| `⌥⌘1`–`⌥⌘9` | `alt-cmd-1`–`alt-cmd-9` | `line-1`–`line-9` |
| `⌥⇧⌘K` | `alt-shift-cmd-k` | `move-project-up` |
| `⌥⇧⌘J` | `alt-shift-cmd-j` | `move-project-down` |
| `⇧⌘A` | `shift-cmd-a` | `next-attention` |
| `⌃⌘R` | `ctrl-cmd-r` | `rename-session` |
| `⌃⌘A` | `ctrl-cmd-a` | `archive-session` |
| `⌘B` | `cmd-b` | `toggle-changes` |
| `⇧⌘B` | `shift-cmd-b` | `maximise-changes` |
| `⌃⌘S` | `ctrl-cmd-s` | `toggle-sidebar` |
| `⇧⌘M` | `shift-cmd-m` | `annotate-page` |
| `⌘O` | `cmd-o` | `open-in-editor` |
| `⌘J` | `cmd-j` | `switch-project` |
| `⇧⌘U` | `shift-cmd-u` | `switch-profile` |
| `⇧⌘J` | `shift-cmd-j` | `last-profile` |
| `⌥⌘F` | `alt-cmd-f` | `toggle-focus` |
| `⌥⌘A` | `alt-cmd-a` | `choose-agent` |
| `⌥⌘O` | `alt-cmd-o` | `choose-model` |
| `⌥⌘U` | `alt-cmd-u` | `choose-mode` |
| `⌥⌘E` | `alt-cmd-e` | `choose-effort` |

### App

| Key | Config name | Command |
|---|---|---|
| `⇧⌘P` | `shift-cmd-p` | `command-palette` |
| `⌘K` | `cmd-k` | `search` |
| `⌘Y` | `cmd-y` | `show-history` |
| `⌘/` | `cmd-/` | `show-keys` |
| `⌘,` | `cmd-,` | `show-settings` |
| `⌘F` | `cmd-f` | `find` |
| `⌘G` | `cmd-g` | `find-next` |
| `⇧⌘G` | `shift-cmd-g` | `find-prev` |
| `⌘=`, `⌘+` | `cmd-=`, `cmd-+` | `text-larger` |
| `⌘-` | `cmd--` | `text-smaller` |
| `⌘0` | `cmd-0` | `text-reset` |

`⌘R` restarts the app unless you bind it to another command; in the browser pane it reloads the page. In the terminal find bar, `⌥⌘C` toggles case sensitivity and `⌥⌘R` toggles regular expressions. In History, `⌘⌫` asks to delete the selected session when the query is empty.

### Typing characters with Option

On many macOS keyboard layouts, `⌥` with a digit or letter types characters such as `@` and `{`. No built-in shortcut uses bare `⌥` with digits or letters, and terminals pass those characters to the running program unless you enable `terminal.option_as_meta: true` (default `false` on macOS; see [Terminal configuration](/configuration/#terminal)).

## Linux direct keys

On Linux, the default prefix key is `Ctrl+Shift+Space` (`ctrl-shift-space`).

### Terminal and text-field keys on Linux

- **Terminals**: `Ctrl+Shift+C` copies and `Ctrl+Shift+V` pastes. Plain `Ctrl` letters (such as `Ctrl+C` to interrupt, `Ctrl+V` and `Ctrl+F`), `Alt` chords and function keys go to the running program.
- **Alt and AltGr**: `Alt` sends Meta (`Esc`-prefixed) by default (`terminal.option_as_meta` defaults to `true` on Linux). AltGr and composed text follow your keyboard layout.
- **Text fields**: `Ctrl+C`/`Ctrl+X`/`Ctrl+V` copy, cut and paste, `Ctrl+Shift+V` pastes plain text, `Ctrl+A` selects all, `Ctrl+Z` undoes, and `Ctrl+Y` or `Ctrl+Shift+Z` redoes.
- **Primary selection**: selecting text with the mouse in a terminal or text field sets the primary selection, and middle click or `Shift+Insert` pastes it. In a terminal whose program asks for mouse reports, middle click goes to the program; hold `Shift` or `Alt` to paste instead.
- **Reserved and modal keys**: `Ctrl+Shift+Q` is reserved for Quit and cannot be rebound. `Ctrl+Shift+F5` restarts the app unless rebound. In History, `Ctrl+Shift+Backspace` asks to delete the selected session when the query is empty. In the terminal find bar, `Alt+C` toggles case sensitivity and `Alt+R` toggles regular expressions.

### Default Linux direct shortcuts

Linux reserves these shortcuts even when a terminal has focus:

| Key | Config name | Command |
|---|---|---|
| `Ctrl+Shift+D` | `ctrl-shift-d` | `split-right` |
| `Ctrl+Shift+E` | `ctrl-shift-e` | `split-down` |
| `Ctrl+Shift+H` | `ctrl-shift-h` | `focus-left` |
| `Ctrl+Shift+J` | `ctrl-shift-j` | `focus-down` |
| `Ctrl+Shift+K` | `ctrl-shift-k` | `focus-up` |
| `Ctrl+Shift+L` | `ctrl-shift-l` | `focus-right` |
| `Ctrl+PageUp` | `ctrl-pageup` | `navigate-back` |
| `Ctrl+PageDown` | `ctrl-pagedown` | `navigate-forward` |
| `Ctrl+Shift+PageDown` | `ctrl-shift-pagedown` | `next-pane` |
| `Ctrl+Shift+PageUp` | `ctrl-shift-pageup` | `prev-pane` |
| `Ctrl+Shift+↩` | `ctrl-shift-enter` | `toggle-zoom` |
| `Ctrl+Tab` | `ctrl-tab` | `next-tab` |
| `Ctrl+Shift+Tab` | `ctrl-shift-tab` | `prev-tab` |
| `Ctrl+Shift+O` | `ctrl-shift-o` | `choose-window` |
| `Ctrl+Shift+T` | `ctrl-shift-t` | `new-agent-tab` |
| `Ctrl+Shift+N` | `ctrl-shift-n` | `new-shell-tab` |
| `Ctrl+Shift+W` | `ctrl-shift-w` | `close-pane` |
| `Ctrl+Shift+B` | `ctrl-shift-b` | `toggle-changes` |
| `Ctrl+Shift+X` | `ctrl-shift-x` | `toggle-sidebar` |
| `Ctrl+Shift+M` | `ctrl-shift-m` | `annotate-page` |
| `Ctrl+Shift+A` | `ctrl-shift-a` | `next-attention` |
| `Ctrl+Shift+P` | `ctrl-shift-p` | `command-palette` |
| `Ctrl+Shift+S` | `ctrl-shift-s` | `search` |
| `Ctrl+Shift+Y` | `ctrl-shift-y` | `show-history` |
| `Ctrl+Shift+F` | `ctrl-shift-f` | `find` |
| `Ctrl+Shift+G` | `ctrl-shift-g` | `find-next` |
| `Ctrl+Shift+R` | `ctrl-shift-r` | `find-prev` |
| `Ctrl+=` | `ctrl-=` | `text-larger` |
| `Ctrl++` | `ctrl-+` | `text-larger` |
| `Ctrl+-` | `ctrl--` | `text-smaller` |
| `Ctrl+0` | `ctrl-0` | `text-reset` |
| `Ctrl+Shift+I` | `ctrl-shift-i` | `show-keys` |

## Composer keys

`keys.composer` configures keys inside a chat composer's text field. While an agent is working, `steer` redirects the current turn immediately and `send` queues a follow-up for after the turn finishes; when the agent is idle, both send a normal prompt. `Shift+Enter` inserts a newline.

| macOS | Linux | Command | Effect |
|---|---|---|---|
| `↩` (`enter`) | `↩` (`enter`) | `steer` | Send when idle; steer the running turn |
| `⌥↩` (`alt-enter`) | `Alt+↩` (`alt-enter`) | `send` | Send when idle; queue a follow-up |
| `⌘↩` (`cmd-enter`) | `Ctrl+↩` (`ctrl-enter`) | `steer` | Send or steer |
| `⌘S` (`cmd-s`) | `Ctrl+S` (`ctrl-s`) | `stash-draft` | Stash the current draft |
| `Esc` (`escape`) | `Esc` (`escape`) | `stop` | Stop the running turn |
| `⇧⇥` (`shift-tab`) | `Shift+Tab` (`shift-tab`) | `cycle-agent` | Cycle harness on an unstarted session, or cycle permission mode on a started session |
| `⌥↑` (`alt-up`) | `Alt+↑` (`alt-up`) | `increase-effort` | Raise reasoning effort by one level for the next turn |
| `⌥↓` (`alt-down`) | `Alt+↓` (`alt-down`) | `decrease-effort` | Lower reasoning effort by one level for the next turn |

`Page Up` and `Page Down` scroll the transcript while the draft fits without scrolling, and move within a longer draft. While the `@`/`/` completion menu is open they page through its choices instead. Set `pageup: none` and `pagedown: none` under `keys.composer` to keep them in the text field.

The valid commands for `keys.composer` are `send`, `steer`, `stash-draft`, `stop`, `cycle-agent`, `increase-effort`, `decrease-effort`, and `none`.

For `increase-effort` and `decrease-effort`, stepping stops at the model's highest and lowest levels; if the current level is unknown, pick one with `choose-effort` first.

### Common composer rebindings

Swap `Enter` and `Alt+Enter` so `Enter` queues while `Alt+Enter` (and `Cmd+Enter` / `Ctrl+Enter`) steers:

```yaml
keys:
  composer:
    enter: send
    alt-enter: steer
```

Make `Enter` insert a newline (`none` gives the key back to the text editor) and send with `Cmd+Enter` (use `ctrl-enter` and `alt-ctrl-enter` on Linux):

```yaml
keys:
  composer:
    enter: none
    cmd-enter: send
    alt-cmd-enter: steer
```

### Composer binding limits and double-Esc Rewind

- Keys that type text (`x`, `space`, `backspace`, or any single character without `ctrl`, `alt`, `cmd` or `fn`) cannot be bound in `keys.composer`.
- Platform clipboard and undo shortcuts (`cmd-c`/`v`/`x`/`a`/`z`, `shift-cmd-v`/`z` on macOS; `ctrl-c`/`v`/`x`/`a`/`z`/`y`, `ctrl-shift-c`/`v`/`z` on Linux) cannot be bound in `keys.composer`.
- Pressing `Esc` twice within half a second while an agent is idle opens Rewind in place of the composer. Double-`Esc` cannot be rebound (see [Rewind, fork, handoff and side chats](/agents/#rewind-fork-handoff-and-side-chats)).

## Fixed keys and command names

### Fixed keys

Keys that belong to the operating system, text editing or modal interfaces stay the same everywhere and cannot be rebound:

| Keys | Scope / reason |
|---|---|
| `⌘Q`, `⌘H`, `⌘M`, ``⌘` `` (macOS); `Ctrl+Shift+Q` (Linux) | Owned by the OS or reserved for Quit |
| `⌘C`, `⌘V`, `⇧⌘V`, `⌘X`, `⌘A`, `⌘Z`, `⇧⌘Z` (macOS); `Ctrl+Shift+C`/`V` in terminals and `Ctrl+C`/`X`/`V`/`A`/`Z`/`Y`, `Ctrl+Shift+V`/`Z` in text fields (Linux) | Clipboard and undo; a `keys.direct` entry warns |
| Composer text editing, `Shift+Enter`, edge `↑`/`↓` prompt recall, `Backspace` on a mention chip, `@`/`/` completion menu (`↑`, `↓`, `Ctrl+N`, `Ctrl+P`, `Page Up`, `Page Down`, `Tab`, `Enter`, `Esc`) | Depend on the caret and completion menu |
| `Alt+L` and `Alt+B` in a new session's composer (and its branch/base fields) | Open the worktree location and base-branch menus |
| `Esc` `Esc` in a chat | Opens Rewind when idle |
| Lists, pickers, sheets and dialogs: `↑`, `↓`, `Ctrl+N`, `Ctrl+P`, `Enter`, `Cmd+Enter` / `Ctrl+Enter`, `Tab`, `Shift+Tab`, `Esc`, `Space`, and `⌘⌫` / `Ctrl+Shift+Backspace` in History | Consistent navigation across overlays |
| Find bar (`Enter`, `Shift+Enter`, `Esc`, case/regex toggles), inline tab/session rename, diff comment editor, image viewer | Local to those controls (see [Chat and composer](/agents/#chat-and-composer)) |

### Bindable command names

Every command below can be bound under `keys.prefix` or `keys.direct` and run from the command palette. Commands marked ***(unbound)*** have no default shortcut on either platform; commands marked ***(macOS only)*** or ***(Linux only)*** have a default direct shortcut only on that platform.

- **Panes**: `split-right`, `split-down`, `split-agent-right`, `split-agent-down`, `focus-left`, `focus-down`, `focus-up`, `focus-right`, `next-pane`, `prev-pane`, `toggle-zoom`, `swap-left`, `swap-down`, `swap-up`, `swap-right`, `swap-prev`, `swap-next`, `rotate-panes` *(unbound)*, `resize-left`, `resize-down`, `resize-up`, `resize-right`, `close-pane`, `close-terminal` *(unbound)*
- **Tabs and windows**: `open-project` *(unbound)*, `new-shell-tab`, `new-shell-in`, `new-agent-tab`, `new-agent-in`, `next-tab`, `prev-tab`, `tab-1`–`tab-9`, `last-tab`, `choose-window`, `rename-tab`, `close-tab`, `reopen-side-chat` *(macOS only)*
- **Navigation and sidebar**: `navigate-back`, `navigate-forward`, `next-line`, `prev-line`, `line-1`–`line-9` *(macOS only)*, `next-attention`, `switch-project`, `last-project`, `move-project-up`, `move-project-down`, `switch-profile`, `last-profile` *(unbound on Linux)*, `toggle-focus`, `toggle-sidebar`, `close-project` *(unbound)*
- **Worktrees and editor**: `new-worktree`, `open-in-editor`, `reveal-in-finder` *(unbound)*, `toggle-changes`, `maximise-changes`, `annotate-page`, `toggle-browser` *(unbound)*, `set-up-git` *(unbound)*, `rebase-worktree` *(unbound)*, `merge-worktree` *(unbound)*, `merge-and-remove-worktree`, `remove-worktree`, `clean-up-worktrees`, `recently-removed` *(unbound)*, `copy-branch-name` *(unbound)*
- **Sessions and agents**: `rename-session`, `copy-session-link` *(unbound)*, `copy-debug-info` *(unbound)*, `archive-session`, `restore-session` *(unbound)*, `snooze-session` *(unbound)*, `wake-session` *(unbound)*, `toggle-read` *(unbound)*, `stop-agent` *(unbound)*, `stop-turn` *(unbound)*, `fork-session` *(unbound)*, `edit-last-prompt` *(unbound)*, `hand-over` *(unbound)*, `choose-agent` *(macOS only)*, `choose-model` *(macOS only)*, `choose-mode` *(macOS only)*, `choose-effort` *(macOS only)*, `focus-composer` *(unbound)*, `attach-files` *(unbound)*
- **Terminals**: `terminal-select-all` *(unbound)*, `terminal-clear` *(unbound)*. In a terminal, `⌘A` on macOS (Edit → Select All) also selects all.
- **Popups, processes and app**: `toggle-popup`, `send-prefix`, `command-palette`, `search`, `show-history`, `show-keys`, `show-settings` *(macOS only)*, `show-diagnostics` *(unbound)*, `copy-support-info` *(unbound)*, `reveal-logs` *(unbound)*, `open-daemon-log` *(unbound)*, `reveal-data-folder` *(unbound)*, `reveal-crash-reports` *(unbound)*, `add-project-root` *(unbound)*, `open-config` *(unbound)*, `show-processes` *(unbound)*, `open-port` *(unbound)*, `stop-process` *(unbound)*, `select-theme`, `next-theme` *(unbound)*, `previous-theme` *(unbound)*, `find`, `find-next`, `find-prev`, `text-larger`, `text-smaller`, `text-reset`, `check-for-updates` *(unbound)*, `whats-new` *(unbound)*
