# Chasm

> Cross-harness agent session manager

A native desktop app for orchestrating coding agents (no, it's not Electron).

Chasm is the spiritual successor to [workmux](https://github.com/raine/workmux). Workmux runs CLI agents in git worktrees inside tmux. Chasm keeps that worktree workflow and moves it into a native GPUI app backed by a local daemon, trading agent TUIs for a consistent chat UI alongside your terminals and diffs.

It aims to be a drop-in replacement for tmux users, with prefix-based shortcuts, splits, overlay popups, and sessions that stay alive when you close the window. I quit my tmux server on December 11, 2026 and have been using Chasm as my daily driver since.

![Chasm screenshot](assets/screenshot.webp)

## What it does

- Runs Claude Code, Codex, Antigravity, and Pi in the same native chat UI.
- Stores session transcripts in SQLite and starts each harness CLI on demand, so chats stay visible and searchable without keeping idle agent processes running in memory.
- Keeps every agent and terminal running inside per-process shims under `chasmd`, so closing the window or restarting the daemon never interrupts active work.
- Lets you arrange agent chats and terminals freely in tabs and splits, with each worktree keeping its own layout.
- Designed for keyboard users even though it's a GUI, with tmux-style prefix keys, direct shortcuts, numbered sidebar jumps, and a command palette so you use the app without mouse.
- Reads your existing `.workmux.yaml` setup and handles PR checkouts, serialized rebases, merges, and cleanup.
- Shows your projects and worktrees in a sidebar, notifies you when an agent finishes or needs input, and includes a diff panel.
- Gives agents a `chasm` CLI to start workers in new worktrees, message each other, hand off across harnesses, and open terminals or browser previews.

## Install

On an Apple silicon Mac or x86-64 Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/raine/chasm/main/install.sh | bash
```

This installs the latest release, `Chasm.app` in `~/Applications` on macOS or `~/.local/lib/chasm` on Linux, and links the `chasm` CLI into `~/.local/bin`. Chasm updates itself from then on. See [Install](docs/src/content/docs/install.md) for the packages Linux needs and the manual steps.

## Docs

For now, Chasm ships its full documentation inside the CLI. To look up features, shortcuts, or config options, ask your agent to check `chasm docs`

## Performance

Measured on an Apple M2 Max (120 Hz) with 8 projects, 60 worktrees, 151 sessions, and 20 terminals (`scripts/bench`, `scripts/term-gui-bench`, `scripts/term-bench`):

- ~116 MiB idle and ~153 MiB active RSS.
- ~380 ms startup to ready, and ~175 ms reconnect across a `chasmd` restart.
- 3.6 ms mean terminal key-to-paint, and 1.58 ms p50 frames on 120 Hz fullscreen redraws (1.31 ms across 4 busy splits).
- 115.6 MB/s `cat` throughput in `chasm-shim` (vs 95.9 MB/s Alacritty and 81.2 MB/s Ghostty, 120x40).
- 143.9 MiB shim RSS after 100k scrollback lines (vs 468.5 MiB Alacritty and 1,301.3 MiB Ghostty).

## How it compares to Orca and T3 Code

Despite the early `0.1` version number, Chasm already covers most of the day-to-day feature set of [Orca](https://github.com/stablyai/orca) and [T3 Code](https://github.com/pingdotgg/t3code) for local work. The difference is mostly trade-offs: native GPUI performance and tmux-style keyboard workflows vs. cross-platform Electron, mobile apps, and remote hosts.

| | Chasm | Orca | T3 Code |
| --- | --- | --- | --- |
| **Runtime** | Native Rust (GPUI) | Electron + web | Electron + web |
| **Platforms** | macOS (arm64), Linux (x64) | macOS, Linux, Windows, web, iOS/Android | macOS, Linux, Windows, web, iOS/Android |
| **Chat UI agents** | Claude Code, Codex, Antigravity, Pi | 20+ structured chat + any terminal CLI | 9 built-in + any ACP agent |
| **Persistence** | Per-process shims (agents & terminals survive app close and daemon upgrades) | Daemon + Rust PTY host (terminals survive upgrades; chats auto-resume) | Background server (survives client close; threads auto-continue on restart) |
| **Layout** | Free tabs & nested splits (agents + terminals) | Free tabs & nested splits (any pane type) | Main thread + tabbed right panel (+ terminal splits, pop-outs) |
| **Keyboard / tmux** | Tmux prefix keys, direct shortcuts, command palette, overlay popups, scripted layouts | Direct shortcuts, command palette | Direct shortcuts, command palette |
| **Worktrees & Git** | `.workmux.yaml`, PR checkout, serialized rebase/merge, 30-day snapshots | `orca.yaml`, PR checkout & stacked PRs, GitHub/GitLab/Linear/Jira views | `t3.json`, multi-host PR review & merge, Linear/Jira views |
| **Diffs & review** | Uncommitted/branch/turn diffs, file viewer, inline comments | Uncommitted/branch/commit/turn diffs, Monaco editor, inline comments | Uncommitted/branch/turn/commit diffs, file editor, inline comments |
| **Session tools** | Rewind (+ files), fork, `/side` chats, handoff, image markup | Rewind (+ files), fork, `/side` chats, handoff, chat ↔ CLI, image/video markup | Rewind (+ files), fork, `/side` chats, mid-thread switch, image markup |
| **Browser preview** | Localhost split, agent control, annotations | Embedded Chromium, agent control, Design Mode/annotations, extensions | Embedded/streamed browser, agent control, picker/annotations, recordings |
| **Orchestration** | `chasm` CLI, `/coordinator`, worker auto-reports, heartbeats | `orca` CLI, workers, automations, Slack/GitHub/Linear bots | Subagents, `t3` CLI, schedules, workflows |
| **History & accounts** | SQLite search (incl. external CLIs), isolated profiles, usage meters | Cross-agent history (incl. external CLIs), account switching, usage tracking | Cross-host search, multi-account, usage tracking |
| **Remote & mobile** | Local only | SSH, remote server, cloud VMs, web, mobile | LAN/Tailscale, SSH, T3 Connect, web, mobile |

## Bro, why leave tmux??? (my tmux pain points)

- **Sessions get lost, and keeping them open eats RAM.** In tmux, an agent session is just a process sitting in a pane somewhere. You have to choose between leaving idle agents eating memory so you don't lose them, or closing panes and having to dig them back up later with each CLI's resume command or [claude-history](https://github.com/raine/claude-history). In Chasm, sessions are first-class. Transcripts live in SQLite, stay searchable and easy to reopen, and the harness CLI only runs when you actually use it.
- **Every harness has its own TUI.** Switching between Claude Code, Codex, etc. in tmux means having to deal with different terminal interfaces, shortcuts, and tooling. Chasm has them behind a consistent chat UI with shared commands, shortcuts, and skills, so switching harnesses feels like switching models rather than switching apps. Pi was partially a solution to this, but who wants to run a harness within a harness.
- **Everything beyond panes is a hack.** Tmux only gives you terminal panes, so even a [project sidebar](https://workmux.dev/guide/sidebar/) means running a separate TUI process in a split inside every single window. In a native GUI, a sidebar, diff panel, search, and notifications are just part of the app.

## Credits

- [GPUI](https://www.gpui.rs/) from [Zed](https://github.com/zed-industries/zed) for the native UI framework.
- [`alacritty_terminal`](https://github.com/alacritty/alacritty) and [`vte`](https://github.com/alacritty/vte) for terminal emulation.
- [Orca](https://github.com/stablyai/orca) and [t3code](https://github.com/pingdotgg/t3code) for design and architecture inspiration.

## License

[MIT](LICENSE)
