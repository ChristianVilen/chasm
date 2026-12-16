# Changelog

## Unreleased

- New: Choose from 21 built-in dark and light themes and switch between them live.
- New: Mark up images before sending them with arrows, boxes, highlights and numbered text callouts.
- New: Collect browser annotations in a notes tray, edit them and send up to 20 together in one prompt.
- New: ⌘-click (Ctrl-click on Linux) a sidebar session to mention it in a prompt. The receiving agent can read the referenced conversation.
- New: `/worktree` starts tasks in separate worktrees with their own agents. `/coordinator` puts the current agent in charge of coordinating workers.
- New: Drag worktrees and tabs in the sidebar to reorder them. Chasm remembers worktree order across restarts.
- New: Antigravity sessions support side chats with `/btw` and `/side`.
- New: Answer agent questions directly in the transcript, including typed answers. Answered questions show your response.
- Changed: Sending a follow-up while an agent waits for a question answers it when possible. Sending one during an approval denies the request.
- New: Hover over a pull request badge to see checks, reviews and conflicts. Click a check to open its details.
- New: ⌘-click (Ctrl-click on Linux) terminal file references to open them at the indicated line, localhost URLs to open them in Chasm's browser, and worktree paths to switch worktrees.
- New: `terminal.theme: ghostty` follows your Ghostty theme, colors, font, cursor blink and split dimming as you edit its configuration.
- New: `chasm terminal read` reads a terminal's visible screen and scrollback, including after it exits.
- New: Pi can generate session titles and branch names with `titles.harness: pi`. Pi-only installations use it automatically.
- New: The project picker suggests repositories and project roots and offers a folder picker when getting started.
- New: Manage project roots in Settings, including repository counts and explanations for folders that couldn't be scanned.
- Breaking: `project_roots` no longer defaults to `~/code`. Add `project_roots: [~/code]` to your configuration or add the folder in Settings → Projects and worktrees.
- Changed: `chasm agent send` automatically reports results back only from workers the sender started. Use `--report` for other agents.
- UX: A Jump to bottom button appears when you scroll up in a conversation.
- UX: Worktree setup explains why prompts are waiting and calls for attention when setup stops short.
- Fix: Remove a worktree after failed or interrupted setup without sending its queued prompts. Chasm saves them as drafts.
- UX: Removing a clean worktree skips the confirmation sheet when nothing needs review.
- UX: Refused worktree merges and rebases identify the busy agent and its checkout.
- UX: Subagents show their reasoning effort alongside their model when available.
- UX: Image links in replies open in the full-window image viewer. Small images fit the window and actual size respects image density.
- UX: Backspace at the start of the composer selects an attachment. Press it again to remove the attachment, or undo to restore it.
- UX: Resize the changes panel's file tree by dragging its divider. Double-click to restore automatic sizing.
- UX: The changes panel remembers its view, wrapping, whitespace and file-filter choices across restarts.
- UX: Rename sessions with prefix then `$`, or ⌃⌘R on macOS.
- UX: Pi slash command output appears as a formatted reply without an unnecessary work timer.
- Perf: Rewind accepts ↑ followed immediately by ↵ without waiting for the change preview.
- Fix: Rewinding Codex sessions reliably finds the original prompt's turn.
- Fix: Finished Antigravity subagents stay finished after a rewind.
- Fix: Local images no longer shift the transcript as they load.
- Fix: Streamed reply text no longer fades in again after appearing.
- Fix: Dragging a text selection across the minimap no longer opens previews.
- Fix: Shift-Tab switches agents immediately in the new-session composer without dropping rapid presses.
- Fix: Changing reasoning effort no longer briefly shows the previous setting.
- Fix: The project picker includes repositories from the active profile's roots.
- Fix: Picking or pasting pull requests works on GitHub Enterprise hosts.
- Fix: The window chooser opens scrolled to the current window.
- Fix: Hiding the sidebar no longer leaves spinners drawn over the window.
- Fix: Question and approval cards have consistent rounded corners and focus rings.
- Fix: Open project shows the direct keyboard shortcut consistently.
- Fix: On macOS, Chasm finds agent CLIs on your login shell's PATH when launched from Finder and shows the searched PATH when an agent is missing.

## v0.1.0 (2026-12-15)

- New: First release of Chasm, a native desktop app for running coding agents in git worktrees, backed by a local daemon that keeps agents and terminals running when the window closes.
- New: Claude Code, Codex, Antigravity and Pi chats in one native UI, with transcripts kept in SQLite and searchable.
- New: Tabs and splits for agent chats and terminals in each worktree, with tmux-style prefix keys, direct shortcuts and a command palette.
- New: The workmux worktree workflow, reading `.workmux.yaml` (file copies, symlinks, hooks), with PR checkouts, rebases, merges and cleanup.
- New: A sidebar of projects and worktrees, notifications when an agent finishes or needs input, and a diff panel.
- New: A `chasm` CLI for agents to start workers in new worktrees, message each other, and open terminals or browser previews.
- New: A signed and notarized app for Apple silicon Macs and a build for x86-64 Linux, both updating themselves from GitHub releases.
