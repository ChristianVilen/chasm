# Changelog

## Unreleased

- Fix: Scrolling a chat over a reply's local images no longer jumps the transcript by an image's height as each one loads: an image keeps the space it will fill while it is read.
- New: Antigravity (`agy`) sessions support side chats (`/btw` and `/side`). A side chat of an idle session forks its whole conversation; one started while a turn runs gets the conversation and a summary of the turn so far in its first prompt, since agy's fork would include the unfinished turn.
- Breaking: `project_roots` has no default. Chasm no longer scans `~/code` when the config doesn't set it, so a setup that relied on that adds `project_roots: [~/code]` to its config, or adds the folder from Settings → Projects and worktrees.
- New: The project picker explains itself while it lists only Home: it offers "Open folder…" through the system folder dialog, "Add project root…" with a preview of the repositories a folder holds, and suggests repositories your agent sessions ran in and common folders such as `~/code` that hold some.
- New: Settings → Projects and worktrees lists the project roots with how many repositories each holds, or why it couldn't be scanned, and adds and removes them. The `add-project-root` command opens it there with a folder to add asked for.
- Fix: With profiles configured, the project picker lists the repositories in the active profile's `roots`, not only those in `project_roots`.
- Perf: The rewind dock takes ↑ then ↵ straight away: ↵ rewinds as soon as it is pressed instead of being dropped while the dock is still looking at what changed since that prompt, ⇧↵ waits for that check, and the latest prompt's details are ready before the first ↑.
- New: ⌘-click (Ctrl-click off macOS) a session in the sidebar to mention it in the chat you're typing in. The mention, `@session:<id>`, shows as a chip with the session's title and worktree in the composer, sent prompts and History, and the receiving agent can read that session with `chasm agent read`. A session titled by a prompt with a mention names the mentioned session by its title in its tab, header, sidebar line and History.
- UX: A Pi slash command's output, such as `/mcp`'s server list, shows as Pi's reply with its line breaks instead of a centred divider note, and a command Pi answers without the model no longer ends with "Worked for 0s".
- UX: `rename-session` has default keys: `$` after the prefix, as in tmux, and ⌃⌘R on macOS, beside ⇧⌘R for renaming a window.
- New: `titles.harness: pi` has Pi (`pi -p`) write session titles and branch names, and an unset `titles.harness` uses the first of Claude Code, Codex and Pi installed, so a Pi-only setup gets titles without configuration.
- New: `chasm terminal read <id> [--lines N]` prints a running or exited terminal's visible screen and recent scrollback as plain text (or `--json`) without resizing or disturbing the app's view.
- Fix: Changing a running agent's effort no longer flashes the previous effort in its pill for a few frames while the agent takes the new one.
- Fix: The window chooser (⌘P) opens already scrolled to the current window instead of showing the top of the list for a frame and then jumping.
- Fix: The main area's "Open project…" button shows the same shortcut as the sidebar's, the direct key (⇧⌘I on macOS) before the prefix chord.
- Fix: On macOS, chasmd finds agent CLIs your login shell's `PATH` adds, such as `~/.local/bin`, when the app was opened from Finder, and the first-run screen shows the `PATH` it searched when an agent isn't on it.

## v0.1.0 (2026-12-15)

- New: First release of Chasm, a native desktop app for running coding agents in git worktrees, backed by a local daemon that keeps agents and terminals running when the window closes.
- New: Claude Code, Codex, Antigravity and Pi chats in one native UI, with transcripts kept in SQLite and searchable.
- New: Tabs and splits for agent chats and terminals in each worktree, with tmux-style prefix keys, direct shortcuts and a command palette.
- New: The workmux worktree workflow, reading `.workmux.yaml` (file copies, symlinks, hooks), with PR checkouts, rebases, merges and cleanup.
- New: A sidebar of projects and worktrees, notifications when an agent finishes or needs input, and a diff panel.
- New: A `chasm` CLI for agents to start workers in new worktrees, message each other, and open terminals or browser previews.
- New: A signed and notarized app for Apple silicon Macs and a build for x86-64 Linux, both updating themselves from GitHub releases.
