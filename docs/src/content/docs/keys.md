---
title: Keys
description: Lookup reference for macOS and Linux shortcuts, prefix keys, composer keys, and custom bindings.
---

Chasm checks shortcuts in three layers: prefix keys (`Ctrl+F` on macOS, `Ctrl+Shift+Space` on Linux, followed by another key), direct keys (single chords), and composer keys (inside the chat text box). While the prefix is armed, the next key goes only to Chasm. Press the prefix key twice to send it through (`send-prefix`), or press `Esc` to cancel.

To look up your active bindings in the app, open the shortcut card (`⌘/` on macOS, `Ctrl+Shift+I` on Linux), press `<prefix> ?` for prefix help without disarming, or open the command palette (`⇧⌘P` / `Ctrl+Shift+P`, or `<prefix> :`). On macOS, the menu bar (File, Edit, View, Session, Window, Help) also displays your active direct keys.

## Rebinding keys

Add overrides under `keys` in `config.yaml` (or per channel under `channels.<channel>.keys`; see [Channel overrides](/configuration/#channel-overrides)). Your entries merge over the built-in tables:

```yaml
keys:
  prefix_key: ctrl-space   # or `none` to disable prefix keys completely
  prefix:
    f: popup files
    g d: popup files -d    # two-key sequence: g, then d
    x: none                # unbind a default
  direct:
    cmd-shift-e: script dev
    cmd-b: none
  composer:
    enter: send            # queue while running instead of steering
    alt-enter: steer
```

### Syntax and rules

Join modifiers and the key name with `-` in any order (`cmd-shift-e`, `ctrl-f`, `ctrl--` for Ctrl plus minus).

- Modifiers: `ctrl`/`control`, `alt`/`option`, `shift` (uppercase ASCII letters like `ctrl-C` imply `shift`), `cmd`/`super`/`win`, `fn`.
- Named keys: `enter`, `escape`, `tab`, `space`, `backspace`, `left`, `right`, `up`, `down`, `pageup`, `pagedown`, `f1`-`f12`.
- Shifted symbols: write the typed symbol without `shift` (`ctrl-+`, `%`, `"`, `&`, `{`, `}`, `:`, `(`, `)`). Linux rejects `shift` combined with a non-letter symbol.
- Binding values: `<command>` (built-in command name), `popup <name> [args]` (see [Custom popups](/popups/#custom-popups)), `script <name>` (no arguments; see [Personal scripts](/popups/#personal-scripts)), or `none` (unbinds the key; in `keys.composer`, returns it to the text box).
- Prefix key: `keys.prefix_key` must include `ctrl`, `alt`, or `cmd`, cannot use reserved OS or clipboard/undo keys, and cannot also be bound in `keys.direct`. Set `keys.prefix_key: none` to disable the prefix and return the key to terminals and the composer.
- Sequences and repeating leaders: `keys.prefix` accepts one key or two keys separated by a space (`a c`). If every sequence under a leader repeats (`resize-*`, `swap-*`, `move-project-*`), that leader stays active until you press another key or `Esc` (by default `r` for resize, `m` for move). Binding a single key replaces built-in sequences starting with it (`a: none` unbinds all `a …`), and binding a sequence replaces a built-in single key unless set to `none`.
- Terminal pass-through: on macOS, `cmd` bindings work everywhere, while `ctrl`/`alt` direct bindings without `cmd` do not fire in terminals. On Linux, `Super` (`cmd`), keys without `ctrl`/`alt`, `Ctrl+Shift+F5`, and every key in Linux's built-in direct table work inside terminals even when rebound; other `Ctrl`/`Alt` direct bindings pass through to the terminal. `Ctrl+Shift+Q` is reserved for Quit on Linux.

## Prefix keys

Shared across macOS and Linux. Press `Ctrl+F` (macOS) or `Ctrl+Shift+Space` (Linux), then the key below. Bare keys act on shells; `a` leads agent commands.

### Panes

| Key | Command | Action |
| --- | --- | --- |
| `v`, `%` | `split-right` | Split shell right |
| `s`, `"` | `split-down` | Split shell down |
| `h`/`j`/`k`/`l`, arrows | `focus-left`/`down`/`up`/`right` | Move pane focus |
| `o` | `next-pane` | Next pane |
| `z` | `toggle-zoom` | Zoom or unzoom selected pane |
| `r` + `h`/`j`/`k`/`l` or arrows | `resize-left`/`down`/`up`/`right` | Move divider (repeating) |
| `m` + `h`/`j`/`k`/`l` or arrows | `swap-left`/`down`/`up`/`right` | Swap pane in direction (repeating) |
| `m b`, `{` | `swap-prev` | Swap with previous pane (`m b` repeats) |
| `m n`, `}` | `swap-next` | Swap with next pane (`m n` repeats) |
| `x` | `close-pane` | Close selected pane |

### Tabs and windows

| Key | Command | Action |
| --- | --- | --- |
| `c` | `new-shell-tab` | New shell tab |
| `ctrl-i` | `new-shell-in` | New shell tab in a picked worktree (distinct from `Tab`) |
| `n` / `b` | `next-tab` / `prev-tab` | Next / previous tab |
| `1`-`9` | `tab-1` to `tab-9` | Select tab by number |
| `tab` | `last-tab` | Previously selected tab |
| `w` | `choose-window` | Choose a tab or worktree |
| `,` | `rename-tab` | Rename current tab |
| `q`, `&` | `close-tab` | Close current tab |

### Agents

| Key | Command | Action |
| --- | --- | --- |
| `a c`, `a a` | `new-agent-tab` | New agent tab |
| `a i` | `new-agent-in` | New agent tab in a picked worktree |
| `a v` / `a s` | `split-agent-right` / `split-agent-down` | Split with an agent right / down |
| `a n` | `new-worktree` | Create a new worktree |

### Project, sidebar and app

| Key | Command | Action |
| --- | --- | --- |
| `p` | `toggle-popup` | Toggle popup shell (see [Popup shell](/popups/#popup-shell)) |
| `space` | `next-attention` | Next agent needing attention in the active profile |
| `$` | `rename-session` | Rename shown session |
| `ctrl-a` | `archive-session` | Archive shown session |
| `(` / `)` | `prev-line` / `next-line` | Previous / next sidebar row |
| `m u` / `m d` | `move-project-up` / `move-project-down` | Move project up / down in sidebar (repeating) |
| `ctrl-j` / `ctrl-l` | `switch-project` / `last-project` | Switch project / previous project |
| `ctrl-p` | `switch-profile` | Switch profile |
| `ctrl-o` | `toggle-focus` | Focus sidebar on current project or show all |
| `e` | `open-in-editor` | Open worktree or viewed file in your editor |
| `d` / `ctrl-e` | `toggle-changes` / `maximise-changes` | Toggle / maximise changes panel |
| `ctrl-s` | `toggle-sidebar` | Toggle sidebar |
| `ctrl-x` | `remove-worktree` | Remove worktree |
| `ctrl-w` | `clean-up-worktrees` | Clean up worktrees |
| `ctrl-m` | `merge-and-remove-worktree` | Merge and remove worktree |
| `:` | `command-palette` | Open command palette |
| `t` | `select-theme` | Preview and pick a theme (see [Themes](/configuration/#themes)) |
| `<prefix>` | `send-prefix` | Send prefix key to focused pane |
| `?` | Built-in help | Open prefix card while keeping prefix armed (when unbound) |

`f` after the prefix is reserved for your file picker (`popup files`; see [File picker](/popups/#file-picker)) and shows a hint until you bind or unbind it.

## Direct keys

In `config.yaml`, spell symbols using `cmd` (`⌘`), `alt` (`⌥`), `ctrl` (`⌃`), `shift` (`⇧`), `enter` (`↩`), and arrow names (`left`, `right`, `up`, `down`). Entries showing `-` under Linux have no default Linux direct shortcut; use the prefix key, command palette, or add a binding in `keys.direct`.

### Panes and navigation

| Command | macOS | Linux | Action |
| --- | --- | --- | --- |
| `navigate-back` / `navigate-forward` | `⌘[` / `⌘]` | `Ctrl+PageUp` / `Ctrl+PageDown` | Back / forward through visited chats |
| `split-right` / `split-down` | `⌘D` / `⇧⌘D` | `Ctrl+Shift+D` / `Ctrl+Shift+E` | Split shell right / down |
| `split-agent-right` / `split-agent-down` | `⌘\` / `⇧⌘\` | - | Split agent right / down |
| `focus-left`/`down`/`up`/`right` | `⌃⌘H`/`J`/`K`/`L`, `⌃⌘`/arrows, `⌥⌘`/arrows | `Ctrl+Shift+H`/`J`/`K`/`L` | Move pane focus |
| `next-pane` / `prev-pane` | `⌥⌘]` / `⌥⌘[` | `Ctrl+Shift+PageDown` / `Ctrl+Shift+PageUp` | Next / previous pane |
| `swap-left`/`down`/`up`/`right` | `⌥⇧⌘` + arrows | - | Swap pane in direction |
| `resize-left`/`down`/`up`/`right` | `⌃⇧⌘` + arrows | - | Resize split divider |
| `toggle-zoom` | `⌃⌘Z`, `⇧⌘↩` | `Ctrl+Shift+↩` | Zoom or unzoom selected pane |
| `close-pane` | `⌘W` | `Ctrl+Shift+W` | Close selected pane |

### Tabs and windows

| Command | macOS | Linux | Action |
| --- | --- | --- | --- |
| `new-agent-tab` / `new-shell-tab` | `⌘T` / `⌥⌘T` | `Ctrl+Shift+T` / `Ctrl+Shift+N` | New agent / shell tab |
| `new-agent-in` / `new-shell-in` | `⌘I` / `⇧⌘I` | - | New agent / shell tab in picked worktree |
| `reopen-side-chat` | `⇧⌘T` | - | Reopen closed side chat |
| `next-tab` / `prev-tab` | `⌃⌘N`, `⇧⌘]` / `⌃⌘P`, `⇧⌘[` | `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `tab-1` to `tab-9` | `⌘1`-`⌘9` | - | Select tab by number |
| `choose-window` | `⌘P` | `Ctrl+Shift+O` | Choose tab or worktree |
| `rename-tab` | `⇧⌘R` | - | Rename current tab |
| `close-tab` | `⇧⌘W` | - | Close current tab |

### Sidebar, project and session

| Command | macOS | Linux | Action |
| --- | --- | --- | --- |
| `new-worktree` | `⌘N` | - | Create a new worktree |
| `next-line` / `prev-line` | `⌥⌘J` / `⌥⌘K` | - | Next / previous sidebar row |
| `line-1` to `line-9` | `⌥⌘1`-`⌥⌘9` | - | Jump to sidebar row by number |
| `move-project-up` / `move-project-down` | `⌥⇧⌘K` / `⌥⇧⌘J` | - | Move project up / down |
| `next-attention` | `⇧⌘A` | `Ctrl+Shift+A` | Next agent needing attention |
| `rename-session` / `archive-session` | `⌃⌘R` / `⌃⌘A` | - | Rename / archive shown session |
| `toggle-changes` / `maximise-changes` | `⌘B` / `⇧⌘B` | `Ctrl+Shift+B` / - | Toggle / maximise changes panel |
| `toggle-sidebar` | `⌃⌘S` | `Ctrl+Shift+X` | Toggle sidebar |
| `annotate-page` | `⇧⌘M` | `Ctrl+Shift+M` | Annotate loaded browser pane |
| `open-in-editor` | `⌘O` | - | Open worktree or file in editor |
| `switch-project` | `⌘J` | - | Switch project |
| `switch-profile` / `last-profile` | `⇧⌘U` / `⇧⌘J` | - | Switch profile / previous profile |
| `toggle-focus` | `⌥⌘F` | - | Focus sidebar on current project |
| `choose-agent`/`model`/`mode`/`effort` | `⌥⌘A` / `⌥⌘O` / `⌥⌘U` / `⌥⌘E` | - | Open composer pickers |

### App

| Command | macOS | Linux | Action |
| --- | --- | --- | --- |
| `command-palette` | `⇧⌘P` | `Ctrl+Shift+P` | Open command palette |
| `search` / `show-history` | `⌘K` / `⌘Y` | `Ctrl+Shift+S` / `Ctrl+Shift+Y` | Search / open History |
| `show-keys` / `show-settings` | `⌘/` / `⌘,` | `Ctrl+Shift+I` / - | Open shortcut card / Settings |
| `find` / `find-next` / `find-prev` | `⌘F` / `⌘G` / `⇧⌘G` | `Ctrl+Shift+F` / `Ctrl+Shift+G` / `Ctrl+Shift+R` | Find in pane |
| `text-larger` / `text-smaller` / `text-reset` | `⌘=` (`⌘+`) / `⌘-` / `⌘0` | `Ctrl+=` (`Ctrl++`) / `Ctrl+-` / `Ctrl+0` | Zoom UI or focused terminal |

### Platform differences

- Restart app: `⌘R` on macOS (reloads the page in a browser pane), `Ctrl+Shift+F5` on Linux, unless rebound.
- Terminal find bar toggles: `⌥⌘C` / `⌥⌘R` on macOS, `Alt+C` / `Alt+R` on Linux for case sensitivity and regex.
- Delete in History (empty query): `⌘⌫` on macOS, `Ctrl+Shift+Backspace` on Linux.
- Option / Alt in terminals: `terminal.option_as_meta` defaults to `false` on macOS (so `⌥` types characters like `@` and `{`) and `true` on Linux (`Alt` sends `Esc`-prefixed Meta; AltGr still follows your layout). See [Terminal](/configuration/#terminal).
- Linux clipboard and primary selection: terminals use `Ctrl+Shift+C`/`Ctrl+Shift+V` so plain `Ctrl` keys reach shell programs. Text fields use `Ctrl+C`/`X`/`V`/`A`/`Z`/`Y`, `Ctrl+Shift+V` (plain paste), and `Ctrl+Shift+Z` (redo). Mouse selection sets primary selection; middle-click (hold `Shift` or `Alt` when a program captures mouse input) or `Shift+Insert` pastes it.

## Composer keys

Active inside a chat composer text box. While an agent is working, `steer` redirects the running turn immediately and `send` queues a follow-up; when idle, both send a normal prompt. `Shift+Enter` inserts a newline.

| macOS | Linux | Command | Action |
| --- | --- | --- | --- |
| `↩` (`enter`) | `↩` (`enter`) | `steer` | Send when idle; steer running turn |
| `⌥↩` (`alt-enter`) | `Alt+↩` (`alt-enter`) | `send` | Send when idle; queue follow-up |
| `⌘↩` (`cmd-enter`) | `Ctrl+↩` (`ctrl-enter`) | `steer` | Send or steer |
| `⌘S` (`cmd-s`) | `Ctrl+S` (`ctrl-s`) | `stash-draft` | Stash current draft |
| `Esc` (`escape`) | `Esc` (`escape`) | `stop` | Stop running turn |
| `⇧⇥` (`shift-tab`) | `Shift+Tab` (`shift-tab`) | `cycle-agent` | Cycle harness before first prompt, or permission mode after |
| `⌥↑` / `⌥↓` | `Alt+↑` / `Alt+↓` | `increase-effort` / `decrease-effort` | Step reasoning effort up / down for next turn |

`Page Up` and `Page Down` scroll the transcript while the draft fits without scrolling (or page through `@`/`/` completions); bind them to `none` under `keys.composer` to keep them in the text box.

Valid `keys.composer` commands: `send`, `steer`, `stash-draft`, `stop`, `cycle-agent`, `increase-effort`, `decrease-effort`, and `none`. You cannot bind unmodified typing keys or clipboard/undo keys here. Pressing `Esc` twice within 0.5 seconds while idle opens Rewind (not rebindable; see [Agents](/agents/)).

Make `Enter` insert a newline and send with `Cmd+Enter` (use `ctrl-enter` / `alt-ctrl-enter` on Linux):

```yaml
keys:
  composer:
    enter: none
    cmd-enter: send
    alt-cmd-enter: steer
```

## Browser pane keys

When a local browser pane beside a chat has focus, it handles these browser shortcuts (your `keys.direct` bindings still work there too):

| macOS | Linux | Action |
| --- | --- | --- |
| `⌘R` | `Ctrl+R`, `F5` | Reload page |
| `⌘L` | `Ctrl+L` | Select address bar |
| `⌘[` / `⌘]` | `Alt+←` / `Alt+→` | Back / forward |
| `⌘W` | `Ctrl+Shift+W` | Close browser pane (confirms if notes are kept) |

Run `toggle-browser` from the command palette (or bind a key) to open or hide the browser pane.

### Annotating a browser page

Press `⇧⌘M` on macOS or `Ctrl+Shift+M` on Linux (`annotate-page`) from either the chat or the loaded page to freeze the page and mark a region. When invoked from the page, Chasm captures it before moving focus so open dropdowns stay visible. Press `Esc` to cancel.

## Fixed keys and command names

### Fixed keys

These shortcuts stay fixed and cannot be rebound:

| Keys | Scope |
| --- | --- |
| `⌘Q`, `⌘H`, `⌘M`, ``⌘` `` (macOS); `Ctrl+Shift+Q` (Linux) | OS shortcuts and Quit |
| `⌘C`/`V`/`X`/`A`/`Z`, `⇧⌘V`/`Z` (macOS); `Ctrl+Shift+C`/`V` in terminals and `Ctrl+C`/`X`/`V`/`A`/`Z`/`Y`, `Ctrl+Shift+V`/`Z` in text fields (Linux) | Clipboard and undo (binding in `keys.direct` warns) |
| Composer editing, `Shift+Enter`, edge `↑`/`↓` recall, `@`/`/` menu (`↑`, `↓`, `Ctrl+N`, `Ctrl+P`, `Page Up`/`Down`, `Tab`, `Enter`, `Esc`) | Text field and completions |
| `Alt+L`, `Alt+B` in a new session's composer | Worktree location and base-branch menus |
| Double `Esc` in an idle chat | Opens Rewind |
| Pickers, sheets, dialogs (`↑`, `↓`, `Ctrl+N`, `Ctrl+P`, `Enter`, `Cmd/Ctrl+Enter`, `Tab`, `Shift+Tab`, `Esc`, `Space`), find bar, inline rename, diff comment editor, image viewer | Local overlay controls |

### Bindable command names

Every command below works in `keys.prefix`, `keys.direct`, and the command palette. Commands marked *(unbound)* have no default shortcut on either platform.

- **Panes**: `split-right`, `split-down`, `split-agent-right`, `split-agent-down`, `focus-left`, `focus-down`, `focus-up`, `focus-right`, `next-pane`, `prev-pane`, `toggle-zoom`, `swap-left`, `swap-down`, `swap-up`, `swap-right`, `swap-prev`, `swap-next`, `rotate-panes` *(unbound)*, `resize-left`, `resize-down`, `resize-up`, `resize-right`, `close-pane`, `close-terminal` *(unbound)*
- **Tabs and windows**: `open-project` *(unbound)*, `new-shell-tab`, `new-shell-in`, `new-agent-tab`, `new-agent-in`, `next-tab`, `prev-tab`, `tab-1` to `tab-9`, `last-tab`, `choose-window`, `rename-tab`, `close-tab`, `reopen-side-chat` *(macOS only)*
- **Navigation and sidebar**: `navigate-back`, `navigate-forward`, `next-line`, `prev-line`, `line-1` to `line-9` *(macOS only)*, `next-attention`, `switch-project`, `last-project`, `rename-project` *(unbound)*, `move-project-up`, `move-project-down`, `switch-profile`, `last-profile` *(macOS only)*, `toggle-focus`, `toggle-sidebar`, `close-project` *(unbound)*
- **Worktrees, editor, and browser**: `new-worktree`, `open-in-editor`, `reveal-in-finder` *(unbound)*, `toggle-changes`, `maximise-changes`, `annotate-page`, `toggle-browser` *(unbound)*, `toggle-browser-notes` *(unbound)*, `set-up-git` *(unbound)*, `rebase-worktree` *(unbound)*, `merge-worktree` *(unbound)*, `merge-and-remove-worktree`, `remove-worktree`, `clean-up-worktrees`, `recently-removed` *(unbound)*, `copy-branch-name` *(unbound)*
- **Sessions and agents**: `rename-session`, `copy-session-link` *(unbound)*, `copy-debug-info` *(unbound)*, `archive-session`, `restore-session` *(unbound)*, `snooze-session` *(unbound)*, `wake-session` *(unbound)*, `toggle-read` *(unbound)*, `stop-agent` *(unbound)*, `stop-turn` *(unbound)*, `fork-session` *(unbound)*, `edit-last-prompt` *(unbound)*, `hand-over` *(unbound)*, `choose-agent` *(macOS only)*, `choose-model` *(macOS only)*, `choose-mode` *(macOS only)*, `choose-effort` *(macOS only)*, `focus-composer` *(unbound)*, `attach-files` *(unbound)*
- **Terminals**: `terminal-select-all` *(unbound)*, `terminal-clear` *(unbound)* (`⌘A` also selects all in macOS terminals)
- **Popups, processes, and app**: `toggle-popup`, `send-prefix`, `command-palette`, `search`, `show-history`, `show-keys`, `show-settings` *(macOS only)*, `show-diagnostics` *(unbound)*, `copy-support-info` *(unbound)*, `reveal-logs` *(unbound)*, `open-daemon-log` *(unbound)*, `reveal-data-folder` *(unbound)*, `reveal-crash-reports` *(unbound)*, `add-project-root` *(unbound)*, `open-config` *(unbound)*, `show-processes` *(unbound)*, `open-port` *(unbound)*, `stop-process` *(unbound)*, `select-theme`, `next-theme` *(unbound)*, `previous-theme` *(unbound)*, `find`, `find-next`, `find-prev`, `text-larger`, `text-smaller`, `text-reset`, `check-for-updates` *(unbound)*, `whats-new` *(unbound)*
