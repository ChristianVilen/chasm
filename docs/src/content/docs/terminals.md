---
title: Terminals
description: GPU-accelerated terminals in tabs, nested splits, and overlay popups with per-worktree layouts and sessions that survive app restarts.
---

Chasm includes a native, GPU-accelerated terminal multiplexer built directly alongside your agent chats. It's designed for people coming from tmux, giving you prefix keys, tabs, nested splits, floating popups, and persistent sessions without needing a separate terminal emulator or tmux server.

## Built-in GPU terminal

Every terminal pane is rendered natively on the GPU and backed by `alacritty_terminal`, keeping typing responsive even when multiple splits are streaming heavy output.

Out of the box, terminals support:

- **Deep scrollback:** retains up to 100,000 lines of scrollback history by default (configurable in [Configuration](/configuration/)).
- **Scrollback search:** search across both the live screen and scrollback history with case-sensitivity and regex toggles.
- **Clickable links and paths:** `⌘`-click (`Ctrl`-click on Linux/Windows) a URL to open it in your browser, or a file path from a compiler error or stack trace (like `src/main.rs:12:5`) to jump straight to that file and line. Local pages, such as `http://localhost:5173`, open in [Chasm's browser](/agents/#browser-previews-and-annotations) beside an agent of the same tab or worktree; add `Shift` to open them in your system browser.
- **Copy on select:** selecting text copies it to your clipboard automatically (can be toggled in [Configuration](/configuration/)).

## Tabs and nested splits

You can freely mix terminal panes and [agent chats](/agents/) in the same layout:

- **Tabs (windows):** create new shell or agent tabs, switch between them by number (`1`–`9`), jump back to the last tab, or rename tabs to keep long-running servers and tasks organized.
- **Nested splits:** split any pane right or down with a new shell or a new agent. Splits nest arbitrarily, so you can keep an agent chat on one side and a dev server stacked above a test runner on the other.
- **Resize and rearrange:** drag dividers with the mouse or resize and swap panes from the keyboard.
- **Pane zoom:** toggle zoom (`Ctrl+F z` by default) to temporarily expand the focused pane to fill the entire workspace, then toggle it back to restore your split layout.

All layout actions work through tmux-style prefix keys (`Ctrl+F` by default), direct shortcuts, or the command palette. See [Keyboard Shortcuts](/keyboard-shortcuts/) for the full list.

![Mixed split layout with an agent chat on the left and stacked terminal panes on the right](../../assets/screenshots/terminals-splits.png)

<p class="media-caption">Combine agent chats and stacked GPU terminals in any split layout.</p>

## Overlay popups

Popups float over your current workspace without disturbing your tabs or split ratios.

### Popup shell

Press `Ctrl+F p` (or run **Popup shell** from the command palette) to toggle a floating scratch terminal over your current view. Press `Ctrl+F p` again, or click outside the popup, to hide it while keeping your shell running in the background.

By default, each worktree gets its own popup shell. If you prefer a single shared scratch terminal across every project and worktree in your profile, set `terminal.popup_scope: global` in [Configuration](/configuration/).

![Floating popup shell overlay above a dimmed workspace](../../assets/screenshots/popup-shell.png)

<p class="media-caption">The popup shell floats over your workspace and keeps running when hidden.</p>

### Custom command popups

You can also define custom popups in your [configuration](/configuration/) for interactive CLI tools (such as a fuzzy file finder, git UI, or snippet picker) and bind them to keys. When a custom popup exits and writes output, Chasm can insert the result straight into whichever chat composer or terminal pane had focus when you opened it.

## Per-worktree layouts

Each [worktree](/worktrees/) keeps its own independent set of tabs, nested splits, and pane ratios. Switching to another worktree in the sidebar swaps in that worktree's layout immediately, and switching back returns your panes, scroll positions, and active tab exactly as you left them.

## Sessions that stay alive

Every terminal runs inside an independent background process managed separately from the window itself. That means:

- **Closing the window** never kills your shells, dev servers, or running builds.
- **Restarting or updating Chasm** reconnects cleanly to every live terminal with its screen and scrollback intact.

When a shell or command exits on its own, its pane closes by default. If you'd rather keep exited panes visible so you can read their output and press `Enter` to restart them, enable `terminal.remain_on_exit: true` in [Configuration](/configuration/).
