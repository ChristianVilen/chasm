---
title: Workspace
description: Navigate projects, tabs, splits, terminals, the changes panel, processes and your editor.
---

Chasm arranges your work into projects in the left sidebar and per-worktree tabs and split panes on the right, with a collapsible changes panel for reviewing diffs and a status bar for processes and ports.

## Projects and sidebar

### Discovering and adding projects

Click the folder-plus button at the top of the sidebar or choose **File → Open Project…** (`open-project`). Chasm returns to your last active tab in the project. If the project has no tabs, it opens a fresh agent composer. Choosing a specific branch keeps you on that branch.

The picker lists Home, the projects you have opened, and the git repositories directly inside your project roots. Until you add a project root it lists only Home, and offers:

- **Open folder…** to pick any repository or folder in the system's folder dialog.
- **Add project root…** to have Chasm list every repository directly inside a folder. It previews the repositories it finds before writing the folder to `project_roots`.
- Repositories your agent sessions have run in, and common folders such as `~/code` that hold repositories, as suggestions to open or add.

Typing a path (`~/src/app`, with `⇥` to complete it) opens that repository or folder from the picker too. Typing a name that matches nothing offers to make a new project of that name in a project root.

**Settings → Projects and worktrees** lists the project roots with how many repositories each holds, and adds and removes them. Removing a root stops listing its repositories; projects you have opened from it stay, and no files are touched. With profiles configured, each profile's `roots` are scanned too and shown there read-only. `project_roots` can also be edited in `config.yaml` (for example `[~/code, ~/work]`; see [Projects and editor](/configuration/#projects-and-editor)).

Besides git repositories, Chasm supports two non-git project types:

- **Folder projects**: Any directory outside a git repository. You can run agents and shells there, without worktrees or git diffs. Run `set-up-git` from the command palette (or from the changes panel) to initialize git in the folder later.
- **Home**: Your home directory (`~`), registered as a folder project that never initializes git.

You can also register or create projects from the CLI:

```sh
chasm open ~/path/to/repo-or-folder               # open it in the app, starting the app if needed
chasm ctl project add ~/path/to/repo-or-folder    # register a git repo, folder project or ~ as Home
chasm ctl project new my-app                      # create a new git project with an empty initial commit
chasm ctl project new my-app --root ~/work        # choose which root when several project_roots exist
chasm ctl project new ~/existing-dir --init       # initialize git in an existing folder (files stay untracked)
chasm ctl project refresh                         # re-read every project's worktrees
```

### Organizing the sidebar

Once a project has an agent or shell, it stays in the sidebar until you close it with `close-project`:

- `close-project` archives the project's agents, closes its tabs and shells and removes it from the sidebar. If anything is still working or waiting on you, Chasm asks first; if nothing is live, it removes the project immediately.
- Click a project heading to return to where you were in that project. Double-click a heading to fold or unfold its worktrees.
- Run `toggle-focus` (`⌥⌘F` on macOS, or prefix `⌃O`) to filter the sidebar to the current project only.
- Reorder projects by dragging a project heading or running `move-project-up` / `move-project-down` (`⌥⇧⌘K` / `⌥⇧⌘J` on macOS, or repeating prefix `m u` / `m d`).
- Reorder a project's worktrees by dragging a worktree's row among the others. The main worktree stays first, worktrees with sessions or tabs stay above quiet ones, and a new worktree goes after the ones you arranged. Chasm remembers the order across restarts.
- Quiet worktrees, those with no sessions, tabs or other processes, follow the others with the most recently active first: by the latest of their last commit, the last activity of a session there (archived ones included) and the last shell opened there. A project shows its three most recent quiet worktrees and folds the rest under **N more quiet worktrees**; the worktree you're in always shows. Quiet worktrees don't drag, but a place you gave a worktree earlier applies again once it has a session or tab.
- Reorder a worktree's tabs by dragging an agent or terminal row within its worktree, or by dragging a tab along the tab strip. The tab strip and the row numbers follow. The strip's empty space still moves the window.
- Middle-click a tab in the strip to close it, as its × does.

### Acting on several sessions

To act on several agents at once, choose their rows in the sidebar:

- Shift-click a session row to choose the rows from the one shown (or the last one you chose) to the one clicked.
- ⌥-click a row (Alt-click on Linux) to add it to the rows chosen, or take it out.
- Click a row normally or press Esc to stop choosing.

Right-click a chosen row for a menu that acts on all of them: **Mark N as read**, **Snooze N until…** and **Archive N sessions**. Rows that can't be archived now, because they're working or waiting on you, are skipped, and the menu says how many. One **Undo** in the toast, or ⌘Z (Ctrl+Z on Linux) outside a text field, restores the whole batch.

#### Several worktrees

Branch rows, the row at the top of each worktree in the sidebar, can be chosen the same way:

- Shift-click a branch row to choose the branch rows from the last one you chose (or the worktree shown) to the one clicked. A range can cross projects.
- ⌥-click a branch row (Alt-click on Linux) to add it or take it out.

You can choose sessions or worktrees, but not both: choosing a branch row clears any chosen sessions, and choosing a session clears any chosen branch rows. Right-click a chosen branch row for **Copy N paths** and **Remove N worktrees…**. The main checkout and a folder project's folder can't be removed, so they're skipped and the item says so, as in **Remove 2 of 3…**.

**Remove N worktrees…** opens the cleanup sheet with only the worktrees you chose, each checked in full before anything is removed (see [Bulk cleanup](/worktrees/#bulk-cleanup)). Worktrees that nothing holds are selected. Those with local changes, unpushed commits, busy agents, running commands or outside processes are listed under **Held** and stay. Use **Review…** on a held row to remove it alone, after the usual checks. Every removed worktree can be restored from its snapshot, as with a single removal.

A project heading's menu has **Archive finished sessions**, which archives every agent in the project whose last turn completed and that isn't working, waiting on you or snoozed. It's undone the same way.

### Sorting by activity

The sort button at the sidebar's foot, beside Settings, switches between **Manual order**, the order you arranged as described above, and **By activity**. Sorted by activity, projects keep the order you arranged, and within each project the most recently active comes first:

- A project's worktrees, the main checkout among them, by their most recently active row. Quiet worktrees stay below, in the same recency order as in manual order.
- A worktree's rows. Agents in one tab stay together.

An agent counts as active when its turn starts, when it starts waiting on you and when its turn ends. Output streaming in during a turn moves nothing, so rows of working agents don't trade places. A terminal tab counts from when you opened it. While the pointer is over the sidebar's rows, they keep their order and new rows join at the end of their group; moving the pointer away sorts them again. Row numbers (`line-1`–`line-9`) follow the rows as they're shown. The tab strip keeps its own order.

Sorted by activity, dragging worktrees and tabs in the sidebar is off; your manual order for them is kept for when you switch back. Projects still reorder by dragging and with `move-project-up` / `move-project-down`.

`sidebar.sort` in `config.yaml` (or **Settings → Sidebar order**) sets the order the sidebar starts in (see [UI, sidebar and notifications](/configuration/#ui-sidebar-and-notifications)). A choice made with the sort button applies in every profile and lasts until `sidebar.sort` changes.

### Mentioning a worktree or session

⌘-click a branch in the sidebar (Ctrl-click on Linux) to mention its worktree at the cursor in your current chat. This works across projects and includes the main checkout. The chip shows the branch and project. Hover to see the full path, or click the chip in a sent prompt to open that checkout.

The agent receives the project name, branch and absolute path. A detached worktree shows its directory name and sends `null` for the branch. To refer to a conversation instead, use the same shortcut on a session row.

### Linking to a message

Right-click a prompt or a reply in a chat and choose **Copy message link**. Paste the link into another session's composer to refer to that turn of the conversation: the prompt and the reply that followed it. The link reads `chasm://session/<id>#<turn>`, where turns count the session's prompts from 1, a heartbeat's wake included. A link to a reply names the turn of the prompt it answers. Prompts written with the older `@session:<id>#<turn>` form still show it as a chip.

The pasted link shows as a chip with the session's title and the turn number. Hover it to see the start of the turn's prompt. Click it in a sent prompt to open the session scrolled to that turn. The agent reads the turn with `chasm agent read <id>#<turn>`.

Turn numbers follow the conversation the chat shows. Rewinding a session to before a turn renumbers the turns after it, so an older link may then name a different turn.

### Links to Chasm

Chasm's links open in the app from anywhere on the same machine: a note, a browser or a terminal (`open` on macOS, `xdg-open` on Linux).

| Link | Opens |
| --- | --- |
| `chasm://session/<id>` | The session, from **Copy session link** |
| `chasm://session/<id>#<turn>` | The session at that turn, from **Copy message link** |
| `chasm://open?path=<path>` | The checkout or folder holding the path, from **Copy project link** or **Copy worktree link** |

**Copy project link** is in a project heading's menu and links to the project's main folder. **Copy worktree link** is in a worktree's menu, beside **Copy path**, and links to that checkout. Home has neither. A path link names a folder on this machine, so it can open a project you have since closed.

Each installation opens its own links: stable's start with `chasm://`, another channel's with `chasm-<channel>://`. In a chat, a link of this installation shows as a chip; another installation's stays text.

Opening a link brings Chasm to the front, starting it if needed, and switches to the profile that owns the session or project:

- A session opens as a click on its chip does. An archived session shows read-only over the tabs, without restoring it; **Esc** closes it. If the turn isn't in the session, the chat stays where it was and Chasm says so.
- A path link to a folder Chasm already knows opens its checkout at once. For any other folder, Chasm first asks whether to open it, showing the whole path and the project it belongs to.
- A missing session or folder, or a link Chasm can't read, changes nothing and gets a short notice. Several links opened at once open in order, and their failures are reported together.

Opening a link never starts an agent, sends a prompt, opens a shell or restores an archived session. The checkout opens with its tabs as you left them, or empty.

On macOS, drop folders on Chasm's Dock icon to open them as projects, without being asked.

### Hiding the sidebar

Hide the sidebar to give its width to your tabs and a browser preview, and show it again, with `toggle-sidebar`: `⌃⌘S` or **View › Toggle Sidebar** on macOS, `Ctrl+Shift+X` on Linux, prefix `⌃S`, the command palette, or the sidebar button at the top left, beside the window controls. While the sidebar is hidden, the tab strip moves to the window's left edge and the button stays at its start to show the sidebar again. Chasm remembers whether the sidebar is hidden across restarts.

With the sidebar hidden, switch profiles with `switch-profile` or `last-profile` and start an agent with `new-agent-tab` or the palette. Sidebar navigation (`next-line`, `prev-line`, `line-1`–`line-9`, `next-attention`) and search (`search`) still work and show their result in the main area. `toggle-focus` and `move-project-up` / `move-project-down` show the sidebar again, since they change what it lists.

### Lead and worker grouping

When a lead agent in a linked worktree starts worker agents in separate worktrees of the same project, the sidebar lists those worker branches directly under the lead's row, even if other sessions or terminals share the lead's card. Selecting a worker switches to its worktree. Grouping is one level deep; agents started from the main checkout and workers sharing a card with another session or shell keep their normal places.

Click the arrow beside a lead session to fold or unfold its workers. When folded, the worker count appears on the worktree row (or on the lead's row when the card has multiple leads). If a folded worker needs you, click that count to jump straight to it. Row navigation (`next-line`, `prev-line` and `line-1`–`line-9`) follows visible rows and skips folded workers.

### Attention queue

Run `next-attention` (`⇧⌘A` on macOS, `Ctrl+Shift+A` on Linux, or prefix `Space`) to jump to the next agent that needs you:

- It stays inside the active profile, including when it wraps around.
- Agents waiting on you (such as tool approvals or unanswered questions) come first, longest-waiting first, followed by agents with unread completed turns, newest first.
- An unanswered inline question shows a `?` badge in the sidebar even while the agent continues working. Opening the chat keeps the badge until you answer the question or send a follow-up prompt.

### Catching up in a chat

When you return to Chasm or open a notification, a **New** divider marks where the agent's updates began while you were away. If the divider is above the visible part of the chat, click **↑ New messages** to jump to it. Otherwise you can keep reading where you were or follow the latest output at the bottom.

The divider stays until you send a message or switch sessions. If more arrives during another absence, the divider moves to the start of those updates.

### Missing and removed worktrees

If a worktree disappears while tabs or shells are still open, Chasm keeps them grouped under a struck-through heading. A branch icon marks the last known branch and a folder icon marks a directory name; hover over the heading to see its path.

- **`missing`**: The checkout is no longer listed by git.
- **`removed`**: Chasm has confirmed the worktree was removed.

Select any session under the heading to read it on its own. Its row number and attention shortcuts continue to work.

## Tabs and splits

Each worktree keeps its own tabs and split panes, persisted by `chasmd`. Every pane holds either an agent chat or a terminal.

### Managing panes and tabs

Use direct shortcuts, prefix keys or the command palette to arrange panes (see [Keys](/keys/) for full macOS and Linux bindings, and [Using Chasm pane](/popups/#using-chasm-pane) for scripting layouts):

- **Create tabs** by clicking **+** after the last tab and choosing **New agent** (`new-agent-tab`) or **New terminal** (`new-shell-tab`). Both open in the current worktree. To pick a project first, use `new-agent-in` or `new-shell-in`.
- **Split panes**: `split-right` and `split-down` open a shell split; `split-agent-right` and `split-agent-down` open an agent split.
- **Move, resize and close**: `focus-left`/`down`/`up`/`right`, `next-pane`/`prev-pane`, `swap-left`/`down`/`up`/`right`, `resize-left`/`down`/`up`/`right`, `rotate-panes`, `close-pane`, `close-tab` and `rename-tab`.
- **Zoom**: `toggle-zoom` (`⇧⌘↩` or `⌃⌘Z` on macOS, `Ctrl+Shift+↩` on Linux, or prefix `z`) maximizes the focused pane over the rest of the tab and toggles back. Moving focus to another pane, by direction or with `next-pane` and `prev-pane`, unzooms the tab first, as tmux does.

### Back and Forward

`navigate-back` (`⌘[` on macOS, `Ctrl+PageUp` on Linux) and `navigate-forward` (`⌘]` on macOS, `Ctrl+PageDown` on Linux) retrace your visits to chats and terminals across worktrees, projects and profiles:

- Jumping to a visit in another profile switches the window to that profile first. Switching profiles via the profile switcher counts as a visit, so Back returns to where you were in the previous profile.
- Closed panes and visits in removed profiles are skipped automatically.
- Visiting a new destination after going back clears the forward path.

### Browser previews

A chat can show a local web page beside it in a browser split, which only opens loopback addresses such as `http://localhost:5173`. Run `chasm browser open 5173` (or a full `http://127.0.0.1:…` URL) from the chat's agent, or from a terminal with `--agent`. The split appears when you view that chat. The back and forward buttons in its toolbar move through the pages it has shown (see [Browser pane keys](/keys/#browser-pane-keys) for their keys). A link that opens a new tab or window (`target="_blank"` or `window.open`) loads a local page in the same split, and opens any other web page in your system browser, saying so under the toolbar. A page's `alert`, `confirm` and `prompt` show under the toolbar, and the page waits until you answer: `Enter` is OK and `Esc` is Cancel. A file input opens the system's file chooser. To mark part of the page and send a note about it, see [Annotating a browser page](/keys/#annotating-a-browser-page).

The chat's agent can also check the page it opened, on the page you see:

- `chasm browser snapshot` prints an outline of the page, with refs such as `e4` for the elements it can act on.
- `chasm browser click`, `fill` and `press` act on a ref or a CSS selector. An amber outline briefly marks each element the agent acts on. The page receives these as script events (`isTrusted` is false), so native-only behavior such as file pickers doesn't happen. While an agent's command runs, and for a second after, Chasm answers the page's dialogs itself, closing an alert and cancelling a confirm, prompt or file chooser, says so under the toolbar, and tells the agent in that command's output or its next. A web page the page opens in a new window then doesn't open in your system browser; the agent gets its address instead. A dialog waiting for your answer makes the agent's commands fail until you answer it, except `chasm browser reload`, which cancels the dialog.
- `chasm browser eval` runs JavaScript in the page and prints its value as JSON: an expression, or statements whose last line is the value or that `return` it. Console messages the code logs go to stderr. `chasm browser console` prints the page's recent console messages and errors.
- `chasm browser reload` reloads the page. `chasm browser screenshot [PATH]` saves a PNG, and only works while the chat is on screen.

These commands also work on a page you haven't viewed yet: it loads out of sight, at 800×600 until you view the chat. While you mark an area to annotate, the agent can only take snapshots and read the console. macOS and Linux behave the same.

### Switching windows, projects and searching

- **`choose-window`** (`⌘P` on macOS, `Ctrl+Shift+O` on Linux, or prefix `w`): Jump between open tabs across worktrees of the active profile. With two or more profiles, press the same key again while the chooser is open (or click **All profiles**) to list every profile's worktrees and tabs, each project's heading naming its profile; press it once more to go back. Choosing another profile's worktree or tab switches the window to that profile first. Typing filters the list but keeps each project's heading: projects with a match are listed best match first, and a matching tab keeps its worktree above it. Matches that start a word, or run unbroken, rank above letters scattered through a name, which are dropped when anything matches better. Matched letters are highlighted.
- **`switch-project`** (`⌘J` on macOS, or prefix `⌃J`): Lists sidebar projects most-recently-visited first and returns to where you were in the project you pick — the worktree, agent or terminal, and its tabs and splits as you left them. If that item is gone, Chasm shows the project's most recent agent or shell, or its main worktree, without starting anything new.
- **`last-project`** (prefix `⌃L`): Jumps straight back to the project you visited before the current one.
- **`command-palette`** (`⇧⌘P` on macOS, `Ctrl+Shift+P` on Linux, or prefix `:`): Fuzzy-search every built-in command, personal script and popup along with active shortcuts.
- **`search`** (`⌘K` on macOS, `Ctrl+Shift+S` on Linux): Search past sessions across all harnesses (see [History and search](/agents/#history-and-search)).
- **`find` / `find-next` / `find-prev`** (`⌘F` / `⌘G` / `⇧⌘G` on macOS, `Ctrl+Shift+F` / `Ctrl+Shift+G` / `Ctrl+Shift+R` on Linux): Search text in the focused pane.

### Text scaling

App text and terminal text scale independently:

- `ui.text_size` (11–22 px, default `14`) sets the body text size of the app and scales surrounding rows and icons.
- `terminal.font_size` (6–72 pt, default `12`) sets the terminal font size.

`text-larger` (`⌘=` or `⌘+` on macOS, `Ctrl+=` or `Ctrl++` on Linux), `text-smaller` (`⌘-` / `Ctrl+-`) and `text-reset` (`⌘0` / `Ctrl+0`) adjust terminal size when a terminal pane has focus, and UI text size otherwise. See [UI, sidebar and notifications](/configuration/#ui-sidebar-and-notifications) and [Terminal](/configuration/#terminal).

## Terminals

Terminals run inside `chasm-shim` PTYs, so interactive shells and long-running commands survive closing the window or restarting `chasmd`. Open shells in tabs or splits, or toggle an overlay popup shell with `toggle-popup` (see [Popup shell](/popups/#popup-shell)).

### Terminal configuration and fonts

Key settings under `terminal` in `config.yaml` (see [Terminal](/configuration/#terminal) for every option):

- `terminal.shell`: Absolute path to the shell executable (defaults to your login shell, else `/bin/zsh`).
- `terminal.remain_on_exit`: When `true`, a terminal whose process exits keeps its pane showing exit status, with `↵` to start a fresh shell there. Defaults to `false`, which closes the pane (and its tab when the last pane closes).
- `terminal.copy_on_select`: Copies mouse selections to the clipboard on release while keeping the selection highlighted (default `true`).
- `terminal.option_as_meta`: Sends Option/Alt chords to the terminal program as Meta (`Esc`-prefixed) instead of composing characters. Defaults to `false` on macOS and `true` on Linux.
- `terminal.theme`: `app` (default) colors terminals with the app theme; `ghostty` follows your Ghostty config's colors and theme, plus its font, cursor blink and split dimming, and picks up changes to it as you save them. See [Following Ghostty](/configuration/#following-ghostty).
- `terminal.padding_color`: Colors the space around the terminal grid — `extend` (default, extending adjacent cell backgrounds into padding while avoiding prompt/status bleed), `extend-always` or `background`.
- `terminal.font_family`: One monospaced font family or a fallback list (such as `[Iosevka, Menlo]`), also used for code blocks, inline code, diffs and tool output in chats. If you leave it unset (or none of the listed families are installed), Chasm checks your Ghostty and then Alacritty configuration for an installed monospaced font before falling back to `JetBrains Mono`, `SF Mono` and `Menlo`. `terminal.font_size` (default `12`) and `terminal.line_height` (default `1.5`, range `1.0`–`3.0`) apply to terminals only.

### Drag-and-drop and clipboard paste

- **File and folder drops**: Drop files or folders onto a terminal pane to insert their original paths at the cursor, shell-escaped and separated by spaces. If any path contains a control character or invalid UTF-8, Chasm refuses the entire drop.
- **Image paste**: With an image on the clipboard, paste (`⌘V` on macOS, `Ctrl+Shift+V` on Linux) to save a private PNG and insert its path. The file stays available when you switch panes and is deleted when that terminal run ends. Neither file drops nor image pastes press Enter.
- **Linux clipboard**: On Linux, terminals copy with `Ctrl+Shift+C` and paste with `Ctrl+Shift+V`, leaving `Ctrl+C` and `Ctrl+V` for the program running inside.

### Terminal links

Terminals recognize OSC 8 hyperlinks, plain `http`, `https` and `file` URLs, and file references as compilers, test runners and stack traces print them, including links that wrap across multiple rows. Hold `⌘` on macOS (`Ctrl` on Linux) over a link to underline it and see in the corner of the pane where a click goes; click while holding it to go there, even if the running program captures mouse input. Add `Shift` to go to the other place:

- **File references** such as `src/main.rs:12:5`, `app.ts(12,5)`, `at fn (lib/x.js:12:5)`, `File "x.py", line 12`, `main.go:12` or a quoted path with spaces open in the changes panel's file viewer at that line, or in your editor with `Shift`. A relative path resolves against the terminal's current directory, then its worktree's root. Only files that exist become links.
- **Local web pages** (`localhost` or a loopback address) open in Chasm's browser beside an agent in the terminal's tab, else beside an agent of its worktree, or in your system browser with `Shift` or when the worktree has no agent. Other web URLs always open in the system browser.
- **Another worktree's path**, as `git worktree list` prints it, switches to that worktree.
- **`file` URLs** naming a file open like file references; others open in the default app.

### Terminal menu

Right-click a terminal for its menu:

- **Open Link** and **Copy Link** come first when you right-click a URL.
- **Copy** copies the selection; it is listed only while text is selected.
- **Paste** pastes the clipboard, as `⌘V` (`Ctrl+Shift+V` on Linux) does.
- **Select All** selects the scrollback and the screen. The `terminal-select-all` command does the same, and so does `⌘A` on macOS.
- **Clear** drops the scrollback and the lines above the cursor, so the line you're on moves to the top. A full-screen program such as an editor keeps its screen. The `terminal-clear` command does the same. Terminals started before an upgrade that added Clear can't be cleared; open a new one.
- **Find…** opens the find bar.
- **Split Right**, **Split Down** and **Close** act on the terminal's pane.

If the running program captures mouse input, hold `⌘` (`Ctrl` on Linux) or Shift/Option while right-clicking to open the menu.

### Running persistent commands with `chasm terminal`

Use `chasm terminal` (from a shell or from an agent) for dev servers, file watchers, tunnels and other commands that should keep running after a turn ends or be visible in the app:

```sh
chasm terminal create --name 'Dev server' --command 'exec npm run dev' --json
chasm terminal create --split right --name 'Dev server' --command 'exec npm run dev'
chasm terminal create --wait --timeout 10m --name 'Tests' --command 'cargo test'
chasm terminal list            # or --all for every worktree, --json for JSON lines
chasm terminal read <terminal-id> [--lines N] [--json]
chasm terminal close <terminal-id>
```

- `--command` is passed as a single `-c` argument to your configured shell. Without `--split`, Chasm opens a new background tab; `--split right|left|up|down` splits the calling agent's chat pane (using `CHASM_SESSION`) without changing focus or zoom.
- The command targets `--worktree`, else `CHASM_WORKTREE`, else the deepest registered worktree containing the current directory, and starts in `--cwd`, else the current directory if it belongs to that worktree, else the worktree root.
- By default, the pane closes when the command exits. Pass `--remain-on-exit` to keep the pane open showing its exit status.
- `--wait` waits for the command to finish, prints its combined stdout/stderr, keeps the pane open showing its exit status and exits with the command's exit code (or `128 + signal`). With `--timeout` (for example `90s` or `10m`; omit or pass `0` to wait indefinitely), exit code `124` means the timeout expired while leaving the command running, and `125` means Chasm could not determine how the command ended or lost output.
- `chasm terminal read <terminal-id>` prints any open terminal's visible screen and recent scrollback (200 scrollback lines by default; `--lines 0` for the screen alone) as plain text with soft-wrapped lines joined and trailing blank lines trimmed, without resizing or disturbing the app's view. Pass `--json` for metadata and text as one JSON object.
- Chasm never reruns a finished command automatically on exit or after a restart.

## Changes panel

Open or close the changes panel beside your tabs with `toggle-changes` (`⌘B` on macOS, `Ctrl+Shift+B` on Linux, or prefix `d`). Expand it to cover the tabs (and toggle back) with `maximise-changes` (`⇧⌘B` on macOS, or prefix `⌃E`). Press `Esc` while the panel has focus to close it.

### Scopes and navigation

The changes panel shows three diff scopes:

- **Uncommitted**: Uncommitted edits in the working tree.
- **Branch**: All changes since the worktree diverged from its base branch, including uncommitted edits. The chat header displays the base branch between the project name and the current branch.
- **Per-turn diffs**: Changes made during a single turn of the agent, stepped through with `‹` and `›`.

Press `⇥` inside the panel to switch between **Uncommitted** and **Branch**. When you open the panel, it starts on **Uncommitted**, or on **Branch** if nothing is uncommitted. `Page Up` and `Page Down` scroll the focused diff by 90% of its visible height (while editing a comment, they move inside the comment).

In the sidebar, bright diff counts show uncommitted edits and dimmed counts show the branch total when it differs. When space is tight, a dot replaces the uncommitted counts. Click either count to open the changes panel straight to that scope.

### Viewing cited and local files

Plain-clicking a file link or citation in a chat opens the file in the changes panel in place of the changes. The whole file shows read-only with the cited line marked, about a third of the way down. Files outside the worktree open the same way. Chasm reads up to 2 MiB of text and does not show other binary or non-UTF-8 files; they offer **Open in the default app**. A file that changes on disk while it is shown is read again and keeps its scroll position.

The bar above the file shows:

- **‹** and **›**: Step back and forward through the files you opened and the changes. `navigate-back` and `navigate-forward` (`⌘[` and `⌘]` on macOS, `Ctrl+PageUp` and `Ctrl+PageDown` on Linux) do the same while the panel has focus. Closing the panel clears this history.
- **Git state**: **Unchanged**, **Outside the worktree**, or a **File | Diff** switch when the branch changed the file. **File** marks added and changed lines in the gutter, and marks where lines were removed. Click a marked line's gutter to switch to **Diff**, which shows the file's diff in the **Branch** scope, where you can add comments.
- **Find**, **Edit** and a **⋯** menu with **Copy path**, **Copy absolute path**, **Go to line…**, **Wrap long lines** and reveal in Finder or your File Manager.

### Markdown files

A `.md` or `.markdown` file opens rendered, as the chat renders a reply: headings, lists, tables, code blocks, alerts, task lists and images from the file's folder. The bar's **Rendered | Source** switch, which takes the place of **File** for a changed file, shows its lines instead. The file shows the way you left it until Chasm quits, and switching keeps the same part of it in view. **Edit** opens the editor at the block at the top.

In a narrow panel the switch shrinks to one button naming the view that shows; click it for the next. **Find** and **Edit** move into the **⋯** menu.

With a chat selected, select text in the rendered file and click **Quote** or press `>`. Chasm appends the passage as a Markdown blockquote to that chat's draft and puts the caret below it. If the panel is maximised, the chat comes back into view.

Links in a rendered file open from the file's folder. Another Markdown or text file opens in the panel, `#heading` scrolls to that heading, an HTML file opens in the browser, and a web address opens in your browser. Markdown links in a chat also open rendered in the panel. Find and go to line work on the rendered file too.

### Images

PNG, JPEG, GIF, WebP, BMP, TIFF and SVG files open as images, up to 32 MB, fitted to the panel on a checkerboard where they are transparent, enlarged up to twice their actual size when they are smaller. Click the image to see it at its actual size (100%), where scrolling or dragging moves around it, and click again to fit it. Actual size follows the image's recorded density, so a Retina screenshot shows at half its pixel dimensions. The bar shows its size in pixels, its file size and, while zoomed, the zoom. An image that changes on disk is read again. **Diff** on a changed image shows it before and after the branch's change, side by side.

A video shows a still of its start, with **Open in the default app**. On Linux the still comes from the system's thumbnail cache, or from `ffmpeg` when it is installed; without either, the video shows no still. On macOS, a PDF also shows its first page and a HEIC or AVIF file a still.

### Find and go to line

Press `find` (`⌘F` on macOS, `Ctrl+Shift+F` on Linux) while the panel has focus to search the file shown, or the diffs shown in the changes. The bar shows the match count, and marks down the right edge show where the matches are. `↵` and `⇧↵`, or `find-next` and `find-prev`, step through the matches. `Esc` closes the bar; press it again to close the panel.

Type `:` and a line number in the find bar to go to that line, or press `⌃G` to open the bar with the colon typed. In a diff, Chasm goes to the nearest line the diff shows.

Right-click any changed file in the tree for **Open in editor**.

### Inline diff comments

Click a line's gutter in a diff (or drag, or Shift-click to extend a range within the same hunk) to open a comment box under that line:

- Press `↵` to save the comment or `Esc` to cancel.
- Saved comments stay attached to the worktree across files and scopes until you send them.
- Click **Send N comments** to send all saved comments to the agent as one formatted review prompt — queued if the agent is currently working, without modifying your composer draft.

## Opening files in an editor

### Ways to open

- **`open-in-editor`** (`⌘O` on macOS, or prefix `e`): Opens the selected worktree in your editor. When the changes panel has focus, it opens the file currently in view instead — at its marked line until you scroll away, or the first line on screen.
- **Viewer Edit button**: The **Edit** button on the bar above a viewed file opens the file in view the same way.
- **Chat links and citations**: `⌘`-click (macOS) or `Ctrl`-click (Linux) a file link or citation in a chat to open it directly in your editor at its line (a plain click shows it in the changes viewer).
- **Changed file menu**: Right-click a file in the changes tree and choose **Open in editor**.

Links to directories, `.app` bundles, executables or anything else that is not a regular non-executable file are revealed in Finder (macOS) or your File Manager (Linux) instead of being opened or executed.

### Auto-detection order

When you do not set `editor` in `config.yaml`, Chasm chooses an editor in this order:

1. `editor` in `config.yaml`.
2. The first of `$VISUAL` and `$EDITOR` that names a GUI or terminal editor Chasm recognizes (wait flags on GUI editors are dropped automatically).
3. An installed GUI editor:
   - **macOS**: The first installed app bundle among Zed, Cursor, Visual Studio Code and Sublime Text (using its CLI command on `PATH` or standard install directories if available, else `open -a`).
   - **Linux**: The first executable found among `zed`, `zeditor`, `cursor`, `code`, `codium`, `subl`, `kate`, `kwrite`, `gedit` and `gnome-text-editor`.

### Configuring `editor`

Set `editor` to a command string for the common case:

```yaml
editor: zed
```

Chasm appends the directory or file as the last argument and formats line numbers automatically for editors it knows (including Zed, VS Code, Cursor, Sublime Text, Vim, Neovim, Helix and Emacs).

For full control over file templates and placement, write `editor` as a mapping (see [Projects and editor](/configuration/#projects-and-editor)):

```yaml
editor:
  command: nvim                  # opens worktrees, and files when `file` is unset
  file: nvim +{line} {path}      # template for opening a file at a line
  in: split-right                # auto, split-right, split-down, tab, popup or app
  keep: false                    # true keeps a terminal split/tab after exit
  size: big                      # popup size when `in: popup`
```

- **`file`**: A command template split into words like a shell without invoking a shell. Each placeholder expands inside its own word so file paths are never parsed as shell syntax:
  - `{path}` (required): Absolute path to the file.
  - `{line}`: 1-based line number (`1` when unknown).
  - `{column}`: 1-based column number (`1` when unknown).
  - `{root}`: The worktree root, or the file's directory when outside any worktree.
  - Write `{{` and `}}` for literal braces. To run through a shell, pass `{path}` as a positional argument: `file: sh -c 'nvim "$1"' sh {path}`.
- **`in`**: Where the editor runs:
  - `auto` (default): Terminal editors (`vim`, `nvim`, `hx`, `emacs`, `nano`, `kak`, `micro`, etc.) open in a new terminal tab; GUI editors launch as their own app.
  - `split-right` or `split-down`: Opens in a terminal split beside the selected pane of the worktree.
  - `tab`: Opens in a new terminal tab.
  - `popup`: Opens in an overlay popup sized by `size` (default `big`; see [Popup sizes](/popups/#popup-sizes)).
  - `app`: Launches as its own process outside Chasm's terminals.
  - When `file` is set, `in` places files only, while worktrees open as `auto` would. A terminal editor runs at the root of the chat's worktree, else the worktree holding the file, else the selected worktree, and takes focus.
- **`keep`**: When `true` (or when `terminal.remain_on_exit` is `true`), a split or tab pane stays open after a terminal editor exits, with `↵` to start a shell there. Default `false` closes the pane. A popup closes as soon as its editor exits.

Examples for other editors:

```yaml
# VS Code in its own window
editor:
  command: code
  file: code -g {path}:{line}:{column}
  in: app

# Helix in a popup overlay
editor:
  command: hx
  file: hx {path}:{line}
  in: popup
  size: large

# Terminal Emacs client in a tab
editor:
  command: emacsclient -t
  file: emacsclient -t +{line}:{column} {path}
  in: tab
```

## Processes and ports

`chasmd` samples the processes of your agents, terminals and worktrees and exposes them in the status bar, sidebar, command palette and CLI.

### Processes popover

Run `show-processes` from the command palette (or click the processes/memory indicator in the status bar) to open the Processes popover. While the popover or a worktree hover card is visible, `chasmd` refreshes samples every 2 seconds.

The popover shows host CPU/memory totals and groups running processes by worktree (plus an outside group), flagging runaway jobs. From the popover you can confirm and stop individual processes or stop idle agent processes to reclaim memory. On macOS, you can also expand the desktop app's own row for a breakdown of its memory usage.

### Opening ports and stopping processes

- **`open-port`** (command palette: **Open port…**): Search listening ports by backend port or hostname. Pick a web server to open it in your system browser. Picking a known non-web port copies `localhost:<port>`. Listening ports also appear on worktree rows and menus.
- **`stop-process`** (command palette: **Stop process…**): Lists running jobs so you can stop a process and everything it started.

### Named worktree URLs

Start your dev server as usual, then choose **Open port…** or right-click its sidebar port badge and choose **Copy URL**. For a verified web server in the `passkey-login` worktree of project `lumen`, you might get `http://passkey-login.lumen.localhost:23456`.

- Chasm uses the worktree directory and project name, lowercased and shortened. If another checkout or channel already claimed the name, Chasm adds a number, for example `passkey-login-2.lumen.localhost`.
- With several web servers, Chasm uses their working directories to distinguish them, for example `web.passkey-login.lumen.localhost` and `api.passkey-login.lumen.localhost`. The first server keeps its shorter address too. When a directory name is unavailable or taken, an additional service gets a label such as `p5174`.
- `23456` is the daemon's shared HTTP proxy port on IPv4 and IPv6 loopback. Chasm tries the same ports on restart, but a conflict can change the port. Your servers still need separate listening sockets. Chasm doesn't assign their ports.
- Chasm remembers which listener claimed each name across restarts. A different backend port or address family can get a different name even after the first server stops.

Different hostnames have separate browser origins, including the short and service-specific addresses of the same server. Use host-only cookies. A cookie scoped to a parent domain can cross hosts. The URL can return when another server starts at the same checkout and port, including after a branch change. Browser storage can survive that change.

Chasm checks the accepting process before sending each new request upstream. When a route disappears, new requests and pending checks fail. An established stream or WebSocket can continue until it closes or the daemon stops. Discovery takes time, and requests can fail under load if the ownership check times out. On Linux this check needs access to process information in `/proc`.

**If a page won't load**, try **Open localhost:…** or **Copy localhost URL** in the sidebar process menu. Your browser must resolve the named host to loopback. The proxy uses plain HTTP/1.1, one request per connection, and supports WebSocket upgrades. It preserves the named Host and Origin. Check your server's allowed hosts, redirects and live reload settings. The embedded browser uses localhost because it can't guarantee loopback resolution through redirects.

If Chasm detects the same port number in different worktrees, it hides the localhost actions and omits that port from the embedded browser picker. For example, IPv4 and IPv6 servers can share a port number, and localhost could open either project. Use the named URLs in your system browser or choose different ports. Chasm checks the jobs it currently sees and treats jobs without a worktree as one group.

Chasm uses the original address for unambiguous ports when it can't bind both loopbacks or verify a unique listener in an indexed worktree. Examples include shared sockets, forked acceptors and servers running from a directory outside the checkout. Raw URLs go directly to the port and bypass ownership checks. Treat both kinds of URL as local development addresses. Anyone who can reach the proxy and supply the hostname can try a request. Keep your server's authentication and origin checks enabled.

### Outside processes in the sidebar

By default, processes that Chasm did not start (for example a build or server started in another terminal inside a worktree) do not get their own lines in the sidebar. Set `sidebar.outside_processes` to `all` in `config.yaml` (see [UI, sidebar and notifications](/configuration/#ui-sidebar-and-notifications)) to list each outside process group under its worktree (including outside processes still running in removed worktrees):

```yaml
sidebar:
  outside_processes: all # none (default) or all
```

Interactive shells, `tmux` and workmux helpers are never listed as outside processes. Even with `none`, a worktree's hover card counts unlisted outside processes, and the Processes popover, `stop-process`, worktree removal and worktree cleanup show them all.

### Inspecting jobs from the CLI

Run `chasm ctl jobs` to print the daemon's latest process snapshot as `key=value` lines (host totals, one line per job with owner, role, PID, process count, CPU, memory footprint, worktree, ports, runaway state and command, followed by any removed worktrees still holding stray processes):

```sh
chasm ctl jobs          # print the latest sampled snapshot
chasm ctl jobs --fresh  # sample every job immediately
chasm ctl jobs --json   # print the snapshot as JSON
```
