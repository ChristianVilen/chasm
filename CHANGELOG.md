# Changelog

## Unreleased

- Fix: Checking Antigravity usage no longer starts the MCP servers configured for agy every minute, which could keep the display awake. Chasm reads the quota with agy’s saved sign-in instead of running agy.

## v0.1.3 (2026-12-18)

- New: Give each worktree’s dev servers a readable URL such as `http://login.lumen.localhost:23456`. Open or copy it from the sidebar, or search by hostname in the command palette.
- New: Diagnose installation, configuration and agent problems from Settings or with `chasm doctor`. Preview a report you can share without exposing local paths or config values.
- New: Let an agent watch its pull request’s CI checks and wake up on failures or, optionally, when everything passes. The PR card shows who’s watching and lets you stop the watch.
- New: Sort worktrees and sessions by recent activity from the sidebar footer. Projects keep your order, and rows stay put while you hover.
- New: Restore a removed worktree directly from its chat and continue the conversation there. Chasm sends the first queued prompt when the worktree is back.
- New: See uncommitted and branch diff stats in the agent header. Click either to open those changes.
- New: Copy images from chat with a right-click or from the image viewer with ⌘C (Ctrl+C on Linux).
- New: Right-click a file link in chat to copy its path, open it in your editor or reveal it in the file manager.
- New: File paths in inline code become clickable even for ignored files and files outside the worktree.
- New: Drop or paste files and folders into the composer as mentions. Click a sent mention to open it in Chasm, or ⌘-click (Ctrl-click on Linux and Windows) to open it in your editor.
- New: Skip a failed worktree removal hook with Remove anyway. Remaining hooks and safety checks still run.
- Breaking: Chasm now reads `.chasm.yaml` instead of Workmux settings. Preview the conversion with `chasm config import workmux`, review personal settings and hook variables, then add `--write` to create the project file.
- Changed: Node lockfiles no longer trigger automatic `node_modules` cleanup. Configure a `pre_remove` hook if you want it.
- UX: Quiet worktrees appear most recently active first, even in manual order.
- UX: Sessions show their first prompt immediately and get a generated title during the first turn.
- UX: Sending a prompt to an idle agent shows Working immediately.
- UX: Answered questions show the answer beneath the question. Sidebar previews and the prompt list show readable replies.
- UX: The macOS Dock badge stops counting requests once you’ve seen them.
- UX: Claude workers wait for background tasks to finish before reporting back to their parent.
- UX: Agents are prompted to show screenshots and other images inline in chat.
- UX: Linux uses your system’s configured monospace font.
- UX: Video previews on Linux use cached thumbnails or `ffmpeg` when available.
- Perf: Faster History indexing and lower CPU use when reading agent transcripts.
- Fix: Diagnostics checks the same PATH as Chasm’s terminals and agents, avoiding false missing-tool warnings when launched from the Dock or Finder.
- Fix: Archive sessions with queued prompts without losing them. The prompts move to stashed drafts.
- Fix: Start a side chat from a Claude session that has compacted its conversation.
- Fix: Rewind to a steering prompt even when Pi dropped it on interruption.
- Fix: agy agents receive Chasm’s instructions like other agents.
- Fix: Opening an unchanged file in a narrow Changes panel could crash the app.
- Fix: Switching panes at fractional text zoom no longer shifts the transcript or composer placeholder.
- Fix: Scrolling past a video in chat no longer jumps you back down.
- Fix: Local video links, including `file://` URLs, open in your video player.
- Fix: Markdown images fit narrow table cells without leaving extra space underneath.
- Fix: Windows drive paths and file URLs resolve correctly in chat and rendered Markdown.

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
