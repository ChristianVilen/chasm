---
title: Overview
description: What Chasm is and how the desktop app, daemon, shims and CLI fit together.
---

Chasm is a desktop workspace for coding agents. Run agents on separate branches, review their diffs and open a terminal beside any chat. Your agents and shells keep running when you close the window.

![Chasm with a project sidebar, an agent chat above a terminal, and a diff on the right](../../../../assets/screenshot.webp)

[Install Chasm](/install/) and the CLI for your agent, then run `chasm open` in a project directory. To work on another branch without switching your checkout, [create a worktree](/worktrees/#creating-worktrees).

## How Chasm works

Chasm splits its responsibilities across four binaries so that closing the window or upgrading the daemon never interrupts running work:

- **Desktop app (`chasm-app`)**: The window you work in — sidebar, agent chats, split terminals, the changes panel, popups and process views. It talks to `chasmd` over a local Unix socket and never reads `config.yaml` directly; it uses the live configuration that `chasmd` publishes.
- **Daemon (`chasmd`)**: One background process per channel. It owns the workspace state, tab and split layouts, SQLite database, history index, worktree operations, process sampling and live reloading of `config.yaml`.
- **Shims (`chasm-shim`)**: Lightweight supervisor processes — one per live agent run (`chasm-shim --agent`) and one per terminal PTY (`chasm-shim --pty`). Because shims run independently of both `chasm-app` and `chasmd`, your agents and shells stay alive when you close the app, stop or restart `chasmd`, or upgrade to a new build. When `chasmd` starts back up, it reconnects to every running shim.
- **CLI (`chasm`)**: Connects to `chasmd` to manage agents, worktrees, terminals, panes, history, configuration and the daemon itself. It also provides built-in offline docs (`chasm docs`) and agent playbooks (`chasm skill`).

## Core concepts

- **Projects**: Chasm organizes work by project. Most projects are git repositories (discovered under your `project_roots` or added directly), which support linked worktrees and diff review. You can also register ordinary directories as **folder projects** (agents and shells, without worktrees) or register your home directory as **Home**. See [Workspace](/workspace/#projects-and-sidebar).
- **Linked worktrees**: Isolated git checkouts on separate branches, so several agents and shells can edit, build and test in parallel without conflicting. Chasm supports `.chasm.yaml` hooks, file copying/symlinking, serialized rebasing and merging, cleanup and 30-day removal snapshots. See [Worktrees](/worktrees/).
- **Agent sessions**: Conversations running through coding agent harnesses — Claude Code (`claude`), Codex (`codex`), Antigravity (`agy`), OpenCode (`opencode`) and Pi (`pi`) — in one unified interface with tool approvals, presets, rewind, side chats, handoffs, scheduled heartbeats and cross-harness history search. See [Agents](/agents/).
- **Terminals and panes**: Each worktree keeps its own tabs and split panes mixing agent chats and persistent shells. You can arrange panes from the keyboard, personal scripts or `chasm pane`, and launch overlay popups over the window. See [Workspace](/workspace/#tabs-and-splits) and [Popups and scripts](/popups/).
- **Profiles**: Separate accounts (such as work and personal) with isolated harness directories, credentials, project roots and popup shells, so nothing leaks across accounts. See [Profiles](/profiles/).
- **`chasm docs` vs `chasm skill`**: Both commands run locally with no daemon or channel required, but serve different audiences:
  - `chasm docs` documents Chasm's features, UI and `config.yaml` reference (run `chasm docs` for the index, `chasm docs <page>` or `chasm docs <page>#<section>` to read, or `chasm docs --search "<words>"` to search).
  - `chasm skill` prints concise operational instructions for coding agents running inside Chasm — `chasm skill` for everyday agent/history/terminal commands, `chasm skill coordinator` for delegating across worker agents, and `chasm skill merge`, `chasm skill rebase` or `chasm skill pr` for landing branches.

## Daemon and channels

Channels keep separate Chasm installations isolated on the same machine. Each channel runs its own `chasmd`, database, sockets and shims, while every channel reads the same `config.yaml` (with optional per-channel overrides under `channels.<channel>`; see [Channel overrides](/configuration/#channel-overrides)).

### How a channel is chosen

Every Chasm process resolves its channel in this order (shims keep the channel their run started on):

1. `CHASM_CHANNEL` in the environment (`chasmd` also sets this for every process it starts). A channel name is 1–48 characters of `a-z`, `0-9`, `_` or `-`, starting with a letter or digit.
2. The installed bundle or directory marker: `ChasmChannel` in `Contents/Info.plist` of a macOS `.app` bundle, or `.chasm-channel` beside the binary on Linux.
3. The build default: `stable` for release builds, or `dev-<checkout>` for debug builds (derived from the checkout directory name).

Each channel keeps persistent data (databases, logs, crash reports) separate from disposable runtime sockets:

| Platform | Data directory | Runtime directory |
| --- | --- | --- |
| macOS | `~/Library/Application Support/chasm/<channel>` | `/tmp/chasm-<uid>/<channel>` |
| Linux | `$XDG_DATA_HOME/chasm/<channel>` (default `~/.local/share/chasm/<channel>`) | `$XDG_RUNTIME_DIR/chasm/<channel>` when suitable, else `/tmp/chasm-<uid>/<channel>` |

Run `chasm ctl channel` to print the resolved channel and both directories.

### Managing `chasmd`

Opening the desktop app starts `chasmd` automatically if it is not already running. You can also control the daemon from the terminal:

```sh
chasm ctl channel   # print the resolved channel, data_dir and runtime_dir
chasm ctl start     # start chasmd detached and wait until recovery finishes
chasm ctl status    # print recovery state, PID, epoch and active runs (exits 1 if stopped)
chasm ctl stop      # stop chasmd, leaving running shims alive
chasm ctl restart   # stop and restart chasmd, leaving running shims alive
```

### macOS LaunchAgent

On macOS, you can register a per-user LaunchAgent so `launchd` starts `chasmd` at login and restarts it after any crash or unexpected exit:

```sh
chasm ctl launch-agent install    # write ~/Library/LaunchAgents/fi.zendit.chasm.chasmd.<channel>.plist and load it
chasm ctl launch-agent status     # show label, plist path, whether launchd has it loaded and PID
chasm ctl launch-agent uninstall  # unload the job, remove its plist and stop a chasmd it started (shims stay alive)
```

`install` records the installing shell's `XDG_CONFIG_HOME` and `CHASM_CONFIG` in the plist so `chasmd` finds your config file at login, and its `PATH`, which `chasmd` adds after your login shell's (see [Agent CLIs](#agent-clis)). While the LaunchAgent is loaded, the app and `chasm ctl start` launch `chasmd` through `launchctl kickstart`. A clean stop via `chasm ctl stop` leaves `chasmd` stopped until a client starts it again.

### Agent CLIs

`chasmd` looks for agent CLIs on its own `PATH` and passes that `PATH` to every agent, terminal and script it starts. An app started from a Linux desktop entry has the desktop session's `PATH`, and one opened from Finder or the Dock on macOS has launchd's, `/usr/bin:/bin:/usr/sbin:/sbin`. Either often lacks directories your shell startup files add, such as `~/.local/bin`, where Claude Code's installer puts `claude`. So at startup an installed `chasmd`, whatever started it, runs your login shell (`$SHELL -l -i`) once and takes its `PATH`, adding any directories of its own `PATH` the shell lacks, then `~/.local/bin` and `~/.cargo/bin`, and on macOS `/opt/homebrew/bin` and `/usr/local/bin`. It also takes variables it would pass to agents and terminals, such as proxy settings or `ANTHROPIC_API_KEY`, that it doesn't have yet.

The shell gets 5 seconds and runs with `CHASM_RESOLVING_SHELL_ENV=1`, which startup files can check to skip slow or interactive steps. If it times out, fails or prints no environment, `chasmd` keeps its own `PATH` plus those directories; `chasmd.log` records which happened.

When no agent can run, a new session lists why and the `PATH` `chasmd` searched. If an agent you installed isn't on it, have your shell startup files add its directory, then run `chasm ctl restart`.

### Crash reports

Every Chasm binary (`chasm-app`, `chasmd`, `chasm-shim`, `chasm`) writes panic reports with backtraces to `<data_dir>/crashes/`, keeping the newest 50 per channel. Run `chasm ctl crashes` to list them newest first. On macOS, `chasm ctl crashes` also lists non-panic system crash reports (such as `SIGSEGV` or aborts) for Chasm binaries found in `~/Library/Logs/DiagnosticReports` across all channels.

### Logs and support info

The app reaches these files from the command palette, and on macOS from the **Help** menu:

- **Reveal logs** shows `chasmd.log` in the data directory in Finder or your file manager.
- **Open daemon log** opens `chasmd.log` in the system's app for it.
- **Reveal crash reports** shows `<data_dir>/crashes/`.
- **Reveal data folder** shows the channel's data directory.
- **Copy support info** runs the diagnostics and copies their report with the version, channel and OS version. Like `chasm doctor`, it omits paths, profile names and raw errors. Chasm sends nothing anywhere; paste it into a bug report yourself.

## Where to go next

- **Installation**: See [Install](/install/) for release status and setup notes.
- **Navigating the app**: See [Workspace](/workspace/) for the sidebar, tabs, splits, terminals, the changes panel, editor integration and processes.
- **Git worktrees and hooks**: See [Worktrees](/worktrees/) for creating worktrees, `.chasm.yaml` setup, hooks, merging, cleanup and restoring removed worktrees.
- **Running coding agents**: See [Agents](/agents/) for harnesses, modes, presets, composer workflows, rewind, side chats, handoffs, heartbeats and history search.
- **Multiple accounts**: See [Profiles](/profiles/) for isolating work and personal credentials and project roots.
- **Popups, scripts and layouts**: See [Popups and scripts](/popups/) for the popup shell, custom popups, the file picker, personal scripts and `chasm pane`.
- **Settings reference**: See [Configuration](/configuration/) for every `config.yaml` key, channel overrides, `chasm config` and environment variables.
- **Keyboard shortcuts**: See [Keys](/keys/) for macOS and Linux defaults, prefix keys, composer keys and rebinding.
