# <picture><source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg"><img src="assets/logo-light.svg" alt="Chasm" width="224"></picture>

> Cross-harness agent session manager

A native GPU-accelerated coding agent workspace with a built-in terminal multiplexer.

Chasm is the spiritual successor to [workmux](https://github.com/raine/workmux). Workmux runs CLI agents in git worktrees inside tmux. Chasm keeps that worktree workflow and moves it into a native GPUI app backed by a local daemon, trading agent TUIs for a consistent chat UI alongside your terminals and diffs.

It's built to replace tmux without breaking muscle memory. There are prefix-based shortcuts, splits, popups (YES!), and sessions that stay alive when you close the window. I killed my tmux server on December 11, 2026 and have been using Chasm as a daily driver since.

![Chasm screenshot](assets/screenshot-2026-12-20.webp)

## What it does

- Runs Claude Code, Codex, Antigravity, and Pi in the same native chat UI.
- Ships a GPU-accelerated terminal (`alacritty_terminal`) alongside agent chats in tabs, splits, and popups, with each worktree keeping its own layout.
- Keyboard-first! tmux-style prefix keys, direct shortcuts, numbered sidebar jumps, and a command palette. No mouse required.
- Stores session transcripts in SQLite and starts each harness CLI on demand, so chats stay visible and searchable without keeping idle agent processes running in memory.
- Keeps every agent and terminal running inside per-process shims under `chasmd`, so closing the window or restarting the daemon never interrupts active work.
- Reads `.chasm.yaml` project settings (or imports `.workmux.yaml`) and handles PR checkouts, serialized rebases, merges, and cleanup.
- Shows your projects and worktrees in a sidebar, notifies you when an agent finishes or needs input, and includes a diff panel.
- Isolates work and personal accounts into separate profiles, each with its own harness config directories, credentials, project roots, and sidebar.
- Gives agents a `chasm` CLI to start workers in new worktrees, message each other, hand off across harnesses, and open terminals or browser previews.

## Install

On an Apple silicon Mac or x86-64 Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/raine/chasm/main/install.sh | bash
```

This installs the latest release, `Chasm.app` in `~/Applications` on macOS or `~/.local/lib/chasm` on Linux, and links the `chasm` CLI into `~/.local/bin`. Chasm updates itself from then on. See [Install](docs/src/content/docs/install.md) for the packages Linux needs and the manual steps.

On x64 Windows, run this in PowerShell:

```powershell
irm https://raw.githubusercontent.com/raine/chasm/main/install.ps1 | iex
```

Open Chasm from the Start menu, or run `chasm open` in a new terminal to open the app with the current folder as a project. The Windows preview supports agents, terminals and signed updates. The executables lack an Authenticode signature, so Windows may warn or block them. See [Windows installation](docs/src/content/docs/install.md#windows).

## Docs

For now, Chasm ships its full documentation inside the CLI. To look up features, shortcuts, or config options, ask your agent to check `chasm docs`

## Performance

Measured on an Apple M2 Max (120 Hz) with 8 projects, 60 worktrees, 151 sessions, and 20 terminals (`scripts/bench`, `scripts/term-gui-bench`, `scripts/term-bench`):

- ~116 MiB idle and ~153 MiB active RSS.
- ~380 ms startup to ready, and ~175 ms reconnect across a `chasmd` restart.
- 3.6 ms mean terminal key-to-paint, and 1.58 ms p50 frames on 120 Hz fullscreen redraws (1.31 ms across 4 busy splits).
- 115.6 MB/s `cat` throughput in `chasm-shim` (vs 95.9 MB/s Alacritty and 81.2 MB/s Ghostty, 120x40).
- 143.9 MiB shim RSS after 100k scrollback lines (vs 468.5 MiB Alacritty and 1,301.3 MiB Ghostty).

Compared against official Linux x86-64 release builds of Orca and T3 Code on the same machine (Ryzen 9 9950X3D, RTX 4090, CachyOS Linux, cgroup v2 across all app scopes):

| | Chasm `0.1.2` | Orca `1.4.311` | T3 Code `0.1.16` |
| --- | ---: | ---: | ---: |
| **Installed size (extracted)** | 135 MiB | 771 MiB | 689 MiB |
| **Cold startup (1 repo, median of 5)** | 601 ms | 1,249 ms | 1,275 ms |
| **Idle RAM (40 worktrees, PSS / anon)** | 189 / 64 MiB | 391 / 318 MiB | 722 / 469 MiB |
| **Idle CPU (40 worktrees, 20s avg)** | 0.29% | 0.97% | 2.89% |
| **12 idle terminals (PSS / anon)** | 217 / 86 MiB | 546 / 473 MiB | 577 / 406 MiB |
| **4× terminal flood (10k lines/s, CPU)** | 15.6% | 49.2% | 34.2% |
| **Terminal throughput (`cat` / `colour`)** | 137 / 212 MB/s | 11.1 / 2.7 MB/s | 70.1 / 26.7 MB/s |

<details>
<summary>Full Linux benchmark breakdown and methodology</summary>

**Workspace baseline & scaling** (1 repo vs. 8 repos / 40 worktrees / 16 dirty):

| Metric | Chasm `0.1.2` | Orca `1.4.311` | T3 Code `0.1.16` |
| --- | ---: | ---: | ---: |
| Startup CPU (first 8s, 1 repo) | 0.36 s | 1.95 s | 3.48 s |
| Idle RAM (1 repo @ 15s, PSS / anon) | 182 / 59 MiB | 428 / 365 MiB | 886 / 628 MiB |
| Idle RAM (1 repo @ 35s, PSS / anon) | 187 / 64 MiB | 375 / 307 MiB | 723 / 470 MiB |
| Idle CPU (1 repo, 20s avg) | 0.20% | 1.31% | 3.22% |
| Startup (8 repos / 40 worktrees, median of 3) | 601 ms | 1,264 ms | 1,359 ms |
| Idle RAM (40 worktrees @ 15s, PSS / anon) | 186 / 61 MiB | 453 / 383 MiB | 880 / 622 MiB |
| Idle RAM (40 worktrees @ 35s, PSS / anon) | 189 / 64 MiB | 391 / 318 MiB | 722 / 469 MiB |

**Terminal stress & throughput** (`scripts/term_driver.py`, 10 MB per workload):

| Metric | Chasm `0.1.2` | Orca `1.4.311` | T3 Code `0.1.16` |
| --- | ---: | ---: | ---: |
| 12 idle terminals, idle CPU (15s avg) | 0.35% | 1.20% | 8.06% |
| 4× flood (10k lines/s, 15s), peak RAM (PSS / anon) | 332 / 195 MiB | 813 / 730 MiB | 423 / 353 MiB |
| Hidden-tab flood (10k lines/s, 15s), CPU | 3.70% | 8.53% | 9.87% |
| `cat` (10 MB plain ASCII) | 137.4 MB/s | 11.1 MB/s | 70.1 MB/s |
| `colour` (10 MB truecolor per cell) | 212.4 MB/s | 2.7 MB/s | 26.7 MB/s |
| `unicode` (10 MB CJK/emoji/combining) | 90.8 MB/s | 9.1 MB/s | 61.1 MB/s |
| `lines` (100,000 lines / 10.1 MB) | 145.3 MB/s | 11.4 MB/s | 113.6 MB/s |
| Total CPU across all 40 MB | 0.54 s | 12.73 s | 2.83 s |
| Memory growth after 100k lines (Δ PSS / Δ anon) | +50.2 / +40.6 MiB | +1,372 / +1,352 MiB | +120.4 / +183.1 MiB |

**Methodology & notes:**

- **Builds**: Chasm `0.1.2` (`--release` on Linux x86-64; installed size from the stripped `0.1.1` release tarball) compared against official Linux x86-64 releases of Orca (`orca-linux.AppImage`) and T3 Code (`T3-Code-x86_64.AppImage`). Both AppImages were extracted to disk beforehand so cold startup pays no squashfs/FUSE overhead.
- **Environment**: Isolated GPU-accelerated virtual `kwin_wayland` (`1440×900`, NVIDIA RTX 4090, driver `620.70.06`) running outside each app's cgroup, with fresh isolated `HOME`/`XDG_*` profiles (onboarding dismissed prior to timing).
- **Accounting**: Linux cgroup v2 (`systemd-run --user --scope` + `/proc/<pid>/smaps_rollup`), summing every systemd scope spawned by each app (including Orca's `orca-daemon-*` / `orca-terminal-host-*` scopes and T3 Code's `app-com.t3tools.T3Code-*` scope).
- **PSS vs. anon**: On Linux with NVIDIA Vulkan, ~140 MiB of Chasm's PSS is shared read-only NVIDIA Vulkan driver libraries; `anon` (`memory.stat` `anon`) reflects true private heap/stack.
- **GC & scrollback differences**: Both Electron apps shed startup V8 heap over their first 30–60s (hence both 15s and 35s snapshots above). T3 Code caps terminal scrollback at 5,000 lines / 8 MiB per terminal (limiting its peak RAM in the 4× flood), whereas Chasm retains 100,000 lines in its shim.

</details>

## How it compares to Orca and T3 Code

Despite the early `0.1` version number, Chasm already covers most of the day-to-day local workflow of [Orca](https://github.com/stablyai/orca) and [T3 Code](https://github.com/pingdotgg/t3code), including git worktrees, diffs with inline comments, rewind/fork/side chats, browser previews with annotations, multi-agent orchestration, searchable history, and multi-account usage tracking.

<details>
<summary>Full feature comparison</summary>

| | Chasm | Orca | T3 Code |
| --- | --- | --- | --- |
| **Runtime** | Native Rust (GPUI) | Electron + web | Electron + web |
| **Platforms** | macOS (arm64), Linux and Windows (x64) | macOS, Linux, Windows, web, iOS/Android | macOS, Linux, Windows, web, iOS/Android |
| **Chat UI agents** | Claude Code, Codex, Antigravity, Pi | 20+ structured chat + any terminal CLI | 9 built-in + any ACP agent |
| **Persistence** | Per-process shims (agents & terminals survive app close and daemon upgrades) | Daemon + Rust PTY host (terminals survive upgrades; chats auto-resume) | Background server (survives client close; threads auto-continue on restart) |
| **Layout** | Free tabs & nested splits (agents + terminals) | Free tabs & nested splits (any pane type) | Main thread + tabbed right panel (+ terminal splits, pop-outs) |
| **Keyboard / tmux** | Tmux prefix keys, direct shortcuts, command palette, overlay popups, scripted layouts | Direct shortcuts, command palette | Direct shortcuts, command palette |
| **Worktrees & Git** | `.chasm.yaml`, PR checkout, serialized rebase/merge, 30-day snapshots | `orca.yaml`, PR checkout & stacked PRs, GitHub/GitLab/Linear/Jira views | `t3.json`, multi-host PR review & merge, Linear/Jira views |
| **Diffs & review** | Uncommitted/branch/turn diffs, file viewer, inline comments | Uncommitted/branch/commit/turn diffs, Monaco editor, inline comments | Uncommitted/branch/turn/commit diffs, file editor, inline comments |
| **Session tools** | Rewind (+ files), fork, `/side` chats, handoff, image markup | Rewind (+ files), fork, `/side` chats, handoff, chat ↔ CLI, image/video markup | Rewind (+ files), fork, `/side` chats, mid-thread switch, image markup |
| **Browser preview** | Localhost split, agent control, annotations | Embedded Chromium, agent control, Design Mode/annotations, extensions | Embedded/streamed browser, agent control, picker/annotations, recordings |
| **Orchestration** | `chasm` CLI, `/coordinator`, worker auto-reports, heartbeats | `orca` CLI, workers, automations, Slack/GitHub/Linear bots | Subagents, `t3` CLI, schedules, workflows |
| **History & accounts** | SQLite search (incl. external CLIs), isolated profiles, usage meters | Cross-agent history (incl. external CLIs), account switching, usage tracking | Cross-host search, multi-account, usage tracking |
| **Remote & mobile** | Local only | SSH, remote server, cloud VMs, web, mobile | LAN/Tailscale, SSH, T3 Connect, web, mobile |

</details>

## Bro, why leave tmux??? (my tmux pain points)

- **Sessions get lost, and keeping them open eats RAM.** In tmux, an agent session is just a process sitting in a pane somewhere. You have to choose between leaving idle agents eating memory so you don't lose them, or closing panes and having to dig them back up later with each CLI's resume command or [claude-history](https://github.com/raine/claude-history). In Chasm, sessions are first-class. Transcripts live in SQLite, stay searchable and easy to reopen, and the harness CLI only runs when you actually use it.
- **Every harness has its own TUI.** Switching between Claude Code, Codex, etc. in tmux means having to deal with different terminal interfaces, shortcuts, and tooling. Chasm has them behind a consistent chat UI with shared commands, shortcuts, and skills, so switching harnesses feels like switching models rather than switching apps. Pi was partially a solution to this, but who wants to run a harness within a harness.
- **Everything beyond panes is a hack.** Tmux only gives you terminal panes, so even a [project sidebar](https://workmux.dev/guide/sidebar/) means running a separate TUI process in a split inside every single window. In a native GUI, a sidebar, diff panel, search, and notifications are just part of the app.

## Credits

- [GPUI](https://www.gpui.rs/) from [Zed](https://github.com/zed-industries/zed) for the native UI framework.
- [`alacritty_terminal`](https://github.com/alacritty/alacritty) and [`vte`](https://github.com/alacritty/vte) for terminal emulation.
- [Orca](https://github.com/stablyai/orca) and [t3code](https://github.com/pingdotgg/t3code) for design and architecture inspiration.
