---
title: Overview
description: Run coding agents on separate branches, review their diffs, and keep terminals open beside any chat.
---

Chasm is a desktop workspace for coding agents. Run Claude Code, Codex, Antigravity, OpenCode, and Pi in one window, keep each task on its own git branch, review diffs inline, and open terminals beside any chat. Your agents and shells keep running when you close the window or update Chasm.

![Chasm with a project sidebar, an agent chat above a terminal, and a diff on the right](../../../../assets/screenshot.webp)

## First session

1. [Install Chasm](/install/) and the CLI for at least one agent (`claude`, `codex`, `agy`, `opencode`, or `pi`).
2. Open a git repository by running `chasm open` in that folder, or click the folder-plus button at the top of the sidebar (**File → Open Project…**).
3. Start an agent chat and ask it to make a change.
4. Open the changes panel (`⌘B` on macOS, `Ctrl+Shift+B` on Linux) to review the diff, read cited files, or leave inline comments.
5. Split a terminal pane beside the chat for tests or a dev server, or create a linked worktree to run another task on its own branch (see [Worktrees](/worktrees/)).

From a terminal, two offline commands work without the daemon: `chasm docs` prints these guides and the `config.yaml` reference (`chasm docs <page>`, `chasm docs <page>#<section>`, or `chasm docs --search "<words>"`), and `chasm skill` prints short playbooks for agents running inside Chasm (`chasm skill`, `coordinator`, `merge`, `rebase`, and `pr`).

## Daemon and channels

The app talks to a background daemon (`chasmd`), while each agent and terminal runs in its own supervisor process. Closing the window, restarting `chasmd`, or updating Chasm leaves running agents and shells alone, and the daemon reconnects when it starts back up.

Separate installations (such as `stable` and development builds) stay isolated in channels. Each channel has its own daemon, database, logs, and sockets, while sharing one `config.yaml` (with optional overrides under `channels.<channel>`; see [Configuration](/configuration/)). Set `CHASM_CHANNEL` to pick a channel, or run `chasm ctl channel` to print the active channel and its directories.

Opening the app starts `chasmd` automatically. You can also control it from a shell:

```sh
chasm ctl channel   # print the active channel and directories
chasm ctl start     # start chasmd and wait until it recovers
chasm ctl status    # show state, PID, and active runs (exits 1 if stopped)
chasm ctl stop      # stop chasmd (agents and terminals keep running)
chasm ctl restart   # restart chasmd (agents and terminals keep running)
```

On macOS, run `chasm ctl launch-agent install` to have `launchd` start `chasmd` at login and restart it after a crash (`status` and `uninstall` inspect or remove it). The plist records your current `XDG_CONFIG_HOME`, `CHASM_CONFIG`, and `PATH`.

### Agent CLIs

When opened from Finder, the Dock, or a Linux desktop menu, an installed `chasmd` runs your login shell (`$SHELL -l -i`) once at startup to load your `PATH` and environment variables such as proxy settings or `ANTHROPIC_API_KEY`. It also adds `~/.local/bin`, `~/.cargo/bin`, and on macOS `/opt/homebrew/bin` and `/usr/local/bin`.

That shell lookup times out after 5 seconds and sets `CHASM_RESOLVING_SHELL_ENV=1` so your startup files can skip slow or interactive steps. If Chasm cannot find an agent CLI you installed, add its directory to your login shell's `PATH` and run `chasm ctl restart`.

## Logs and troubleshooting

Run `chasm doctor` to check the daemon, config, and agent CLIs. From the command palette (or **Help** on macOS), you can open **Reveal logs**, **Open daemon log**, **Reveal crash reports** (also listed by `chasm ctl crashes`), **Reveal data folder**, or **Copy support info** (a redacted report you can paste into a bug report; Chasm sends nothing on its own).

## Where to go next

- [Install](/install/): macOS, Linux, and Windows setup and updates.
- [Workspace](/workspace/): projects, tabs, splits, terminals, diffs, editors, and ports.
- [Worktrees](/worktrees/): branch worktrees, hooks, merging, and cleanup.
- [Agents](/agents/): harnesses, composer workflows, rewind, handoffs, heartbeats, and history search.
- [Profiles](/profiles/): separate work and personal accounts.
- [Popups and scripts](/popups/): overlay popups, personal scripts, and `chasm pane`.
- [Configuration](/configuration/) and [Keys](/keys/): `config.yaml` and keyboard shortcuts.
