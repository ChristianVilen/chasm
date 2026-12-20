---
title: Install
description: Install Chasm on macOS, Linux, or Windows, open your first project, and keep it up to date.
---

Chasm releases are on [GitHub](https://github.com/raine/chasm/releases) for Apple silicon Macs, x86-64 Linux, and [x64 Windows](#windows). Install the CLI for each agent you use (`claude`, `codex`, `agy`, `pi`, or `opencode` 2.x); Chasm runs them and does not bundle them.

On macOS and Linux (after installing the [Linux packages](#linux)), run the install script:

```sh
curl -fsSL https://raw.githubusercontent.com/raine/chasm/main/install.sh | bash
```

It verifies the SHA-256 checksum, installs `Chasm.app` into `~/Applications` (macOS) or `~/.local/lib/chasm` (Linux), links `~/.local/bin/chasm`, and updates an existing install. Override defaults with `CHASM_VERSION=0.1.0`, `CHASM_INSTALL_DIR`, or `CHASM_BIN_DIR`.

## macOS

To install by hand instead of running the script, download the [latest release](https://github.com/raine/chasm/releases/latest), verify its checksum, and extract into `~/Applications` so Chasm can update itself without admin rights:

```sh
archive=chasm-macos-aarch64.tar.gz
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive"
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive.sha256"
shasum -a 256 -c "$archive.sha256" &&
  mkdir -p ~/Applications &&
  tar --xattrs -xzf "$archive" -C ~/Applications
mkdir -p ~/.local/bin
ln -s ~/Applications/Chasm.app/Contents/MacOS/chasm ~/.local/bin/chasm
open ~/Applications/Chasm.app
```

Extract with `--xattrs`: one helper keeps its code signature in extended attributes, and macOS rejects the bundle without them. If `~/Applications/Chasm.app` already exists, run `chasm update` instead of extracting over it.

The app starts `chasmd` automatically and reads your login shell's `PATH` to find agent CLIs (see [Agent CLIs](/overview/#agent-clis)). Run `chasm ctl launch-agent install` if you want `launchd` to start `chasmd` at login.

## Linux

Chasm needs x86-64 Linux with glibc 2.35+ (Ubuntu 22.04+), an X11 or Wayland desktop with Vulkan or EGL/OpenGL drivers, Python 3.8+ at `/usr/bin/python3`, and Git 2.36+. On Ubuntu, install the required packages first:

```sh
sudo apt install bash python3 git ca-certificates libgcc-s1 libfontconfig1 \
  libfreetype6 libwayland-client0 libwayland-cursor0 libx11-xcb1 \
  libxkbcommon-x11-0 libvulkan1 mesa-vulkan-drivers libegl1 libgl1-mesa-dri \
  fonts-dejavu-core
```

For the optional browser pane, also install WebKitGTK 2.52+ (`libwebkit2gtk-4.1-0` and `libgtk-3-bin`, as in Ubuntu 24.04). Then run the install script above and make sure `~/.local/bin` is on your `PATH`.

To install by hand:

```sh
archive=chasm-linux-x86_64.tar.gz
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive"
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive.sha256"
sha256sum -c "$archive.sha256" &&
  dest=$(mktemp -d) &&
  tar -xzf "$archive" -C "$dest" &&
  (cd "$dest/chasm-linux" && sha256sum -c SHA256SUMS && ./install)
```

## Windows

Chasm requires x64 Windows 10 version 1809 or later, Git for Windows, and your agent CLIs. In a regular x64 PowerShell window, run:

```powershell
irm https://raw.githubusercontent.com/raine/chasm/main/install.ps1 | iex
```

This verifies the SHA-256 checksum and installs into `%LOCALAPPDATA%\Programs\Chasm` without administrator rights (set `$env:CHASM_INSTALL_DIR` or `$env:CHASM_VERSION` to override). Open Chasm from the Start menu, or run `chasm open` in a new terminal.

Platform caveats on Windows:

- Executables are not Authenticode-signed, so Windows may warn about or block them. Updates are still verified against Chasm's signed manifest.
- Terminal panes default to PowerShell 7 (`pwsh.exe`) when on `PATH`, then fall back to `cmd.exe`.
- The Windows preview omits the embedded browser, native notifications, and `chasm pane replace`. Use `chasm pane new --new-agent --focus` to open a chat in a new tab.

To uninstall without touching your settings or conversations, finish running sessions, quit Chasm, run `chasm ctl stop`, and run (with the same `CHASM_INSTALL_DIR` if set):

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/raine/chasm/main/install.ps1))) -Uninstall
```

## Open your first project

Click the folder-plus button at the top of the sidebar or choose **File → Open Project…**. Choose **Open folder…** (or type a path like `~/src/app` with `⇥` completion) to open any repo or folder, or choose **Add project root…** to list every git repo directly inside a folder and save it to `project_roots` in `config.yaml`. Only direct child repos are listed, so add nested folders like `~/code/clients` as separate roots. Manage roots later in **Settings → Projects and worktrees**.

From a terminal, `chasm open` opens the current folder (or `chasm open ~/src/app`), starting Chasm if needed.

## Check your installation

Run `chasm doctor` to check the channel, daemon connection, config, agent CLIs, tools, and notifications without changing anything. The report omits names, paths, credentials, and raw errors so it is safe to share. Pass `--plain` for uncolored output or `--json` for scripts, and run `chasm config check` for detailed config errors. Tool checks use your CLI's `PATH`, which can differ from the daemon's, and do not verify sign-in.

## Updating

Installed releases check for updates in the background, verify them against the signed manifest, and offer a restart in the status bar while agents and terminals keep running. Set `updates.check: false` in `config.yaml` to turn off automatic checks.

From a terminal:

```sh
chasm update            # show release notes and install the latest release
chasm update --yes      # install without asking
chasm update --check    # exit 0 if a newer release exists, 1 if not
chasm changelog         # show release notes (use --since 0.1.0 to filter)
```

For source builds, update with `git pull` and `just install`.
