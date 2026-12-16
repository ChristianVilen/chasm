# Changelog

## Unreleased

## v0.1.2 (2026-12-17)

- New: Install the Windows x64 preview with PowerShell. Run agents and terminals, keep sessions alive across restarts and get signed updates. The preview lacks the embedded browser, native notifications and `chasm pane replace`.
- New: Use `/goal` to start a new Codex chat or resume a stopped session with an objective.
- New: ⌘-click a branch or worktree in the sidebar (Ctrl-click on Linux and Windows) to mention it in your draft. Click a sent mention to open the checkout.
- New: Read a past conversation even when its worktree is gone. Restore a matching Chasm or Gasm snapshot from History, or continue a Codex thread in another checkout.
- New: Jump to the **New** divider to pick up where you left off in a chat.
- New: Select text in a rendered Markdown file and press `>` or click Quote to add it to the current draft.
- New: Mark up a local image directly from the chat gallery. Chasm attaches an editable copy and leaves the original alone.
- New: Switch back to the last profile in the current window from the command palette or with ⌘J on macOS.
- UX: Search results show prompt counts and clearer paths. The History preview also counts replies and tool calls.
- UX: Messages and reports from other agents show the sending session’s title, so you can tell agents in the same checkout apart.
- UX: Screenshots open at actual size when they fit. Annotations stay sharp on high-density displays and as you zoom in.
- UX: Sent prompts fade in and rise into place. The Send button fades into Stop.
- UX: Sidebar and tab icons ease between states, and a session briefly lights up when it finishes.
- UX: Answered approval cards show Allowed or Denied before fading out.
- UX: Buttons, tabs and rows respond as you press them. Copy buttons fade into a check mark.
- UX: Search, the command palette and dialogs fade in. Search and Changes show loading placeholders only on slower requests.
- Perf: Faster startup on macOS, especially with many fonts installed.
- Perf: Terminal redraws use less CPU.
- Perf: Linked worktrees share a Git directory watcher, reducing CPU use during bursts of Git activity.
- Fix: Restarting after an update now waits for the old daemon to finish shutting down.
- Fix: Steering a running turn keeps all its changed files together in one summary after the final reply.
- Fix: Viewing a failed turn clears its attention badge while keeping the error visible.
- Fix: The transcript scroll shadow appears immediately when switching between long chats.

## v0.1.1 (2026-12-16)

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

- Initial release.
