# Chasm

A native desktop app for orchestrating coding agents (no, it's not Electron).

Chasm is the spiritual successor to [workmux](https://github.com/raine/workmux). Workmux runs CLI agents in git worktrees inside tmux. Chasm keeps that worktree workflow and moves it into a native GPUI app backed by a local daemon, giving agents a proper GUI with rendered markdown alongside your shells and diffs. At the same time, it aims to be a drop-in replacement for tmux users, with prefix-based shortcuts, splits, overlay popups, and sessions that stay alive when you close the window. I quit my tmux server on December 11, 2026 and have been using Chasm as my daily driver since.

![Chasm screenshot](assets/screenshot.webp)

## What it does

- Runs Claude Code, Codex, Antigravity, and Pi in the same native chat UI.
- Stores session transcripts in SQLite and starts each harness CLI on demand, so chats stay visible and searchable without keeping idle agent processes running in memory.
- Keeps every agent and terminal running inside per-process shims under `chasmd`, so closing the window or restarting the daemon never interrupts active work.
- Lets you arrange agent chats and terminals freely in tabs and splits, with each worktree keeping its own layout.
- Designed for keyboard users even though it's a GUI, with tmux-style prefix keys, direct shortcuts, numbered sidebar jumps, and a command palette so you use the app without mouse.
- Reads your existing `.workmux.yaml` setup (file copies, symlinks, and hooks) and handles PR checkouts, serialized rebases, merges, and cleanup.
- Shows your projects and worktrees in a sidebar, notifies you when an agent finishes or needs input, and includes a diff panel.
- Gives agents a `chasm` CLI to start workers in new worktrees, message each other, hand off across harnesses, and open terminals or browser previews.

## Performance

Measured on an Apple M2 Max (120 Hz) with 8 projects, 60 worktrees, 151 sessions, and 20 terminals (`scripts/bench`, `scripts/term-gui-bench`, `scripts/term-bench`):

- ~116 MiB idle and ~153 MiB active RSS.
- ~380 ms startup to ready, and ~175 ms reconnect across a `chasmd` restart.
- 3.6 ms mean terminal key-to-paint, and 1.58 ms p50 frames on 120 Hz fullscreen redraws (1.31 ms across 4 busy splits).
- 115.6 MB/s `cat` throughput in `chasm-shim` (vs 95.9 MB/s Alacritty and 81.2 MB/s Ghostty, 120x40).
- 143.9 MiB shim RSS after 100k scrollback lines (vs 468.5 MiB Alacritty and 1,301.3 MiB Ghostty).

## Install

Releases are on the [releases page](https://github.com/raine/chasm/releases) for Apple silicon Macs and x86-64 Linux. Chasm runs the agent CLIs you use (`claude`, `codex`, `agy`, `pi`) but doesn't ship them.

macOS: the app is signed and notarized. Install it into `~/Applications`, so it can update itself, and link the CLI onto your PATH:

```sh
archive=chasm-macos-aarch64.tar.gz
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive"
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive.sha256"
shasum -a 256 -c "$archive.sha256" &&
  mkdir -p ~/Applications ~/.local/bin &&
  tar --xattrs -xzf "$archive" -C ~/Applications &&
  ln -s ~/Applications/Chasm.app/Contents/MacOS/chasm ~/.local/bin/chasm &&
  open ~/Applications/Chasm.app
```

Linux (glibc 2.35 or later, such as Ubuntu 22.04): the installer puts Chasm in `~/.local/lib/chasm`, links `~/.local/bin/chasm` and adds Chasm to the applications menu:

```sh
archive=chasm-linux-x86_64.tar.gz
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive"
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive.sha256"
sha256sum -c "$archive.sha256" &&
  dest=$(mktemp -d) &&
  tar -xzf "$archive" -C "$dest" &&
  (cd "$dest/chasm-linux" && sha256sum -c SHA256SUMS && ./install)
```

After that, Chasm updates itself, or run `chasm update`. See [Install](https://github.com/raine/chasm/blob/main/docs/src/content/docs/install.md) for the Linux packages Chasm needs, the LaunchAgent and updates.

## Credits

- [GPUI](https://www.gpui.rs/) from [Zed](https://github.com/zed-industries/zed) for the native UI framework.
- [`alacritty_terminal`](https://github.com/alacritty/alacritty) and [`vte`](https://github.com/alacritty/vte) for terminal emulation.
- [Orca](https://github.com/stablyai/orca) and [t3code](https://github.com/pingdotgg/t3code) for design and architecture inspiration.

## License

[MIT](LICENSE)
