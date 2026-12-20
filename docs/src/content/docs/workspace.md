---
title: Workspace
description: Open projects, organize the sidebar, work in tabs and splits, review diffs, open files in your editor, and manage processes and ports.
---

Chasm puts your projects and worktrees in the left sidebar, tabs and split panes in the main area, a collapsible changes panel on the right for diffs and files, and a process indicator in the status bar.

## Projects and sidebar

### Opening and adding projects

Click the folder-plus button at the top of the sidebar or choose **File → Open Project…** (`open-project`). Chasm returns to your last active tab in that project, or opens a fresh composer if none are open.

The picker lists open projects, git repositories directly inside your `project_roots`, suggested repositories from recent sessions, **Open folder…**, and **Add project root…**. You can also type a path (with `⇥` completion) or type a new name to create a repository in a root. Manage roots in **Settings → Projects and worktrees** or `project_roots` in `config.yaml` (see [Configuration](/configuration/)). Removing a root never deletes files on disk.

Besides git repositories, Chasm supports folder projects (ordinary directories with agents and shells, without worktrees or diffs; run `set-up-git` later if needed) and **Home** (`~`, which never initializes git).

You can also manage projects from the CLI:

```sh
chasm open ~/path/to/repo-or-folder               # open in the app (starts Chasm if needed)
chasm ctl project add ~/path/to/repo-or-folder    # register a repo, folder project, or ~ as Home
chasm ctl project new my-app                      # create a git project with an empty initial commit
chasm ctl project new my-app --root ~/work        # pick a root when you have several
chasm ctl project new ~/existing-dir --init       # initialize git in an existing folder
chasm ctl project refresh                         # re-read every project's worktrees
```

### Organizing the sidebar

Once a project has an agent or shell, it stays in the sidebar until you run `close-project`, which closes its tabs and shells and archives its agents (asking first if anything is active or waiting on you).

- Drag project headings (or run `move-project-up` / `move-project-down`), active worktrees, or tabs to reorder them. Middle-click a tab to close it, and double-click a project heading to fold or unfold its worktrees.
- Quiet worktrees (those with no open sessions or tabs) appear below active ones, most recent first, with older ones folded under **N more quiet worktrees**.
- Run `toggle-focus` (`⌥⌘F` on macOS, prefix `⌃O`) to filter the sidebar to the current project. Hide or show the sidebar with `toggle-sidebar` (`⌃⌘S` or **View → Toggle Sidebar** on macOS, `Ctrl+Shift+X` on Linux, prefix `⌃S`, or the top-left sidebar button).
- Shift-click or `⌥`-click (`Alt`-click on Linux) session rows, then right-click for **Mark N as read**, **Snooze N until…**, or **Archive N sessions** (working or waiting sessions are skipped). Undo with the toast or `⌘Z` (`Ctrl+Z` on Linux). A project heading's menu also has **Archive finished sessions**.
- When a lead agent in a linked worktree starts worker agents in other worktrees of the same project, those worker branches nest one level under the lead. Click the arrow beside the lead to fold or unfold them, or click a folded worker count to jump straight to a worker that needs you.
- Press `next-attention` (`⇧⌘A` on macOS, `Ctrl+Shift+A` on Linux, prefix `Space`) to jump to the next agent needing input (waiting longest first, including unanswered `?` questions), then unread finished turns, inside the active profile. Returning to a chat shows a **New** divider and **↑ New messages** button where updates arrived while you were away.
- If a worktree disappears while tabs or shells are open, Chasm keeps them under a struck-through heading (`missing` or `removed`) so you can still read them.

### Sorting by activity

Click the sort button at the bottom of the sidebar to switch between **Manual order** and **By activity** (or set the default in **Settings → Sidebar order** / `sidebar.sort` in `config.yaml`).

In activity order, projects keep your manual order while worktrees and rows move to the top when an agent starts, waits on you, or finishes a turn. Streaming output does not reshuffle rows, and sorting pauses while your pointer hovers over the sidebar. Dragging worktrees and tabs pauses in activity order, and your manual order returns when you switch back.

### Mentioning a worktree or session

`⌘`-click (macOS) or `Ctrl`-click (Linux) a branch or session row in the sidebar to insert a mention chip at the cursor in your chat. Hover a chip for the full path, or click a sent chip to jump to that checkout or conversation.

### Linking to a message

Right-click a prompt or reply and choose **Copy message link** to copy `chasm://session/<id>#<turn>`. Paste it into another chat for a clickable chip pointing to that prompt-and-reply turn; agents read it with `chasm agent read <id>#<turn>`. Rewinding a session renumbers turns after the rewind point.

### Links to Chasm

Chasm links open in the app from notes, browsers, or a terminal (`open` on macOS, `xdg-open` on Linux):

| Link | Opens |
| --- | --- |
| `chasm://session/<id>` | The session (**Copy session link**) |
| `chasm://session/<id>#<turn>` | The session at that turn (**Copy message link**) |
| `chasm://open?path=<path>` | The checkout or folder (**Copy project link** or **Copy worktree link**) |

Other channels use `chasm-<channel>://`. Opening a link brings Chasm to the front, starts it if needed, and switches to the owning profile. Archived sessions open read-only (`Esc` closes them), and unknown folders ask before opening. Links never start an agent, send a prompt, open a shell, or restore an archived session. On macOS, you can also drop folders onto Chasm's Dock icon to open them as projects.

## Tabs and splits

Each worktree keeps its own tabs and split panes across restarts. Every pane holds either an agent chat or a terminal.

- Click **+** after the last tab for **New agent** (`new-agent-tab`) or **New terminal** (`new-shell-tab`). Use `new-agent-in` or `new-shell-in` to pick a project first.
- Run `split-right` or `split-down` for a shell split, and `split-agent-right` or `split-agent-down` for an agent split.
- Arrange panes with focus, swap, resize, rotate, close, and rename commands (see [Keys](/keys/) and [Popups and scripts](/popups/)). Press `toggle-zoom` (`⇧⌘↩` or `⌃⌘Z` on macOS, `Ctrl+Shift+↩` on Linux, prefix `z`) to maximize the focused pane; moving focus to another pane unzooms automatically.
- Retrace visits across worktrees, projects, and profiles with `navigate-back` and `navigate-forward` (`⌘[` / `⌘]` on macOS, `Ctrl+PageUp` / `Ctrl+PageDown` on Linux).

### Switching and searching

- `choose-window` (`⌘P` on macOS, `Ctrl+Shift+O` on Linux, prefix `w`): jump to any open worktree or tab in the active profile. With multiple profiles, press it again (or click **All profiles**) to search every profile.
- `switch-project` (`⌘J` on macOS, prefix `⌃J`): return to a sidebar project where you left off.
- `last-project` (prefix `⌃L`): jump back to the previous project.
- `command-palette` (`⇧⌘P` on macOS, `Ctrl+Shift+P` on Linux, prefix `:`): search commands, personal scripts, and popups.
- `search` (`⌘K` on macOS, `Ctrl+Shift+S` on Linux): search past sessions across all harnesses (see [Agents](/agents/)).
- `find` / `find-next` / `find-prev` (`⌘F` / `⌘G` / `⇧⌘G` on macOS, `Ctrl+Shift+F` / `Ctrl+Shift+G` / `Ctrl+Shift+R` on Linux): search inside the focused pane.

### Text scaling

Press `⌘=` / `⌘-` / `⌘0` on macOS (`Ctrl` on Linux) to resize or reset text. When a terminal has focus, this scales `terminal.font_size`; otherwise it scales `ui.text_size`.

### Browser previews

A chat can show a local web page beside it in a browser split (loopback addresses only, such as `http://localhost:5173`). Run `chasm browser open 5173` from the chat's agent, or from a terminal with `--agent`. External links open in your system browser; page alerts and prompts appear under the toolbar (`Enter` confirms, `Esc` cancels). See [Keys](/keys/) for browser shortcuts and page annotations.

An agent can inspect and drive the open page:

- `chasm browser snapshot`: print an outline of visible elements with refs like `e4`.
- `chasm browser click`, `fill`, and `press`: act on a ref or CSS selector (dispatched as script events, so native file pickers do not open; page dialogs are dismissed automatically while an agent command runs).
- `chasm browser eval`: run JavaScript and print the result as JSON.
- `chasm browser console`: print recent console messages and errors.
- `chasm browser reload` and `chasm browser screenshot [PATH]` (screenshots require the chat to be on screen).

## Terminals

Shells and commands run in persistent PTYs that survive closing the window or restarting `chasmd`. Open them in tabs, splits, or the overlay popup shell (see [Popups and scripts](/popups/)).

Common `terminal` settings in `config.yaml` (see [Configuration](/configuration/) for every option):

- `terminal.shell`: shell path (defaults to your login shell, else `/bin/zsh`).
- `terminal.remain_on_exit`: keep a pane open after exit so `↵` starts a fresh shell (default `false` closes it).
- `terminal.copy_on_select`: copy mouse selections on release (default `true`).
- `terminal.option_as_meta`: send Option/Alt as Meta (default `false` on macOS, `true` on Linux).
- `terminal.theme`: `app` (default) or `ghostty` to follow your Ghostty theme and font.
- `terminal.font_family`: monospaced font or fallback list, also used for code and diffs in chats.

### Clipboard, drops, links, and menu

- Drop files or folders onto a terminal to insert shell-escaped paths. Paste a clipboard image (`⌘V` on macOS, `Ctrl+Shift+V` on Linux) to save a temporary PNG and insert its path (deleted when the terminal ends). On Linux, terminals use `Ctrl+Shift+C` and `Ctrl+Shift+V` so `Ctrl+C` and `Ctrl+V` reach the running program.
- Hold `⌘` (macOS) or `Ctrl` (Linux) and click URLs, compiler or stack-trace file references (`src/main.rs:12:5`), localhost URLs, or other worktree paths. Add `Shift` to open file references in your editor or localhost URLs in your system browser instead of inside Chasm.
- Right-click a terminal for **Copy**, **Paste**, **Select All** (`⌘A` on macOS), **Clear**, **Find…**, **Split Right**, **Split Down**, and **Close**. If a program captures the mouse, hold `⌘` (`Ctrl` on Linux) or `Shift` while right-clicking.

### Running persistent commands with `chasm terminal`

Use `chasm terminal` from a shell or agent for dev servers, watchers, or tests you want visible in Chasm:

```sh
chasm terminal create --name 'Dev server' --command 'exec npm run dev' --json
chasm terminal create --split right --name 'Dev server' --command 'exec npm run dev'
chasm terminal create --wait --timeout 10m --name 'Tests' --command 'cargo test'
chasm terminal list            # or --all for every worktree, --json for JSON lines
chasm terminal read <terminal-id> [--lines N] [--json]
chasm terminal close <terminal-id>
```

Without `--split`, Chasm opens a background tab; `--split right|left|up|down` splits the calling agent's pane without stealing focus. Pass `--remain-on-exit` to keep the pane after exit. With `--wait`, Chasm prints the combined output, keeps the pane showing its exit status, and exits with the command's code (`124` on `--timeout` while leaving the command running, `125` if output or exit status was lost). `chasm terminal read` prints the screen and recent scrollback (200 lines by default; `--lines 0` for the screen only). Chasm never reruns finished commands automatically.

## Changes panel

Toggle the changes panel with `toggle-changes` (`⌘B` on macOS, `Ctrl+Shift+B` on Linux, prefix `d`), expand it over your tabs with `maximise-changes` (`⇧⌘B` on macOS, prefix `⌃E`), and close it with `Esc`.

### Diff scopes

- **Uncommitted**: working-tree edits.
- **Branch**: all changes since the worktree diverged from its base branch, including uncommitted edits.
- Per-turn diffs: edits from one agent turn, stepped through with `‹` and `›`.

Press `⇥` inside the panel to switch between **Uncommitted** and **Branch**, or click the bright (uncommitted) or dimmed (branch) diff counts in the sidebar.

### Viewing files, Markdown, and images

Plain-clicking a file link or citation in a chat opens the file read-only in the changes panel (up to 2 MiB of text, reloading if changed on disk). The top bar has **‹** / **›** navigation, a **File | Diff** toggle for changed files, **Find**, **Edit**, and a **⋯** menu (**Copy path**, **Copy absolute path**, **Go to line…**, **Wrap long lines**, and reveal in Finder or your file manager). Press `find` (`⌘F` / `Ctrl+Shift+F`) to search the file or diff, or type `:<line>` (or press `⌃G`) to jump to a line.

Markdown files open rendered with a **Rendered | Source** toggle. Select text in a rendered Markdown file and click **Quote** (or press `>`) to append it as a blockquote to your active chat draft.

Images (PNG, JPEG, GIF, WebP, BMP, TIFF, SVG up to 32 MB) preview fitted to the panel; click to toggle 100% zoom, or switch to **Diff** for a side-by-side comparison of changed images. Videos show a thumbnail with **Open in the default app** (on Linux, from the thumbnail cache or `ffmpeg`), and on macOS PDFs, HEIC, and AVIF files also preview.

### Inline diff comments

Click a line's gutter in a diff (drag or Shift-click to select a range in the same hunk) to leave a comment:

- Press `↵` to save or `Esc` to cancel.
- Comments stay attached to the worktree across files and scopes until you send them.
- Click **Send N comments** to send all saved comments to the agent as one review prompt (queued if the agent is working, without changing your composer draft).

## Opening files in an editor

You can open a worktree or file in your editor in four ways:

- Press `open-in-editor` (`⌘O` on macOS, prefix `e`) to open the selected worktree, or the viewed file when the changes panel has focus.
- Click **Edit** in the changes panel's file viewer.
- `⌘`-click (macOS) or `Ctrl`-click (Linux) a file link or citation in chat to open it at that line.
- Right-click a file in the changes tree and choose **Open in editor**.

Links to directories, `.app` bundles, or executables are revealed in Finder or your file manager instead of opened or executed.

When `editor` is unset in `config.yaml`, Chasm checks `$VISUAL` and `$EDITOR`, then installed editors (Zed, Cursor, VS Code, and Sublime Text on macOS; those plus Codium, Kate, KWrite, Gedit, and GNOME Text Editor on Linux).

Set a command string for editors Chasm already recognizes (Zed, VS Code, Cursor, Sublime Text, Vim, Neovim, Helix, Emacs):

```yaml
editor: zed
```

Or use a mapping to control file templates and where terminal editors open (see [Configuration](/configuration/)):

```yaml
editor:
  command: nvim
  file: nvim +{line} {path}
  in: split-right   # auto, split-right, split-down, tab, popup, or app
  keep: false       # true keeps the terminal pane after exit
  size: big         # popup size when in: popup
```

In `file`, `{path}` (required), `{line}`, `{column}`, and `{root}` expand as separate arguments without invoking a shell (write `{{` and `}}` for literal braces). By default (`in: auto`), terminal editors open in a new terminal tab and GUI editors launch as their own app.

## Processes and ports

Click the processes indicator in the status bar or run `show-processes` from the command palette to see CPU and memory by worktree, spot runaway jobs, and stop processes or idle agents. You can also run **Stop process…** (`stop-process`) from the palette or `chasm ctl jobs` (`--fresh`, `--json`) from a shell.

### Opening ports and named worktree URLs

Run **Open port…** (`open-port`) from the palette or click a worktree's port badge in the sidebar to open a listening web server in your browser (non-web ports copy `localhost:<port>`).

For verified web servers, Chasm provides a named loopback URL based on the worktree and project, such as `http://passkey-login.lumen.localhost:23456` (adding directory or port prefixes when a worktree runs multiple servers). Each named host gets its own browser origin, so use host-only cookies; parent-domain cookies can cross hosts.

Practical caveats:

- Your servers still need separate listening ports; Chasm proxies to them and does not assign ports.
- If two worktrees share a port number (for example on IPv4 and IPv6), Chasm hides raw `localhost` actions and the embedded browser picker for that port. Use the named URLs in your system browser or pick different ports.
- If a named URL will not load (for example due to your server's allowed-host checks or browser loopback resolution), try **Open localhost:…** in the sidebar process menu.
- Treat both named and `localhost` URLs as local development addresses and keep your server's authentication and origin checks enabled.

### Outside processes

Processes started outside Chasm inside a worktree are hidden from sidebar rows by default, though they still appear in worktree hover cards, the Processes popover, and worktree cleanup. To list them under their worktrees in the sidebar, set:

```yaml
sidebar:
  outside_processes: all # none (default) or all
```
