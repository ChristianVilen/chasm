---
title: Install
description: Install a Chasm release on macOS, Linux or Windows and keep it up to date.
---

Chasm releases are published on [GitHub](https://github.com/raine/chasm/releases) for Apple silicon Macs, x86-64 Linux and [x64 Windows](#windows). Each release has an archive per platform, its SHA-256 checksum and the release notes.

Install the CLI of each agent you use (`claude`, `codex`, `agy`, `pi`, `opencode` 2.x) as well; Chasm runs them but doesn't ship them.

## Windows

Chasm requires x64 Windows 10 version 1809 or later. Install Git for Windows and the agent CLIs you use. In a regular x64 PowerShell window, run:

```powershell
irm https://raw.githubusercontent.com/raine/chasm/main/install.ps1 | iex
```

The [installer](https://github.com/raine/chasm/blob/main/install.ps1) checks the archive's SHA-256 checksum and installs into `%LOCALAPPDATA%\Programs\Chasm` without administrator rights. Open Chasm from the Start menu, or run `chasm open` in a new terminal to open the app with the current folder as a project. Set `$env:CHASM_INSTALL_DIR` to choose another folder or `$env:CHASM_VERSION` to select a release.

Windows may warn about or block the executables because they have no Authenticode signature. The app and CLI verify updates against Chasm's signed manifest.

Terminal panes default to PowerShell 7 (`pwsh.exe`) when available on PATH, then fall back to the system command shell (usually `cmd.exe`). The Windows preview lacks the embedded browser, native notifications and `chasm pane replace`. To start a chat in a new tab, use `chasm pane new --new-agent --focus`.

To uninstall, finish running sessions, quit the app and run `chasm ctl stop`. Run the following in PowerShell, with the same `CHASM_INSTALL_DIR` if you set one. This keeps your settings and conversations.

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/raine/chasm/main/install.ps1))) -Uninstall
```

## Install script for macOS and Linux

```sh
curl -fsSL https://raw.githubusercontent.com/raine/chasm/main/install.sh | bash
```

The script downloads the latest release for your platform and checks its SHA-256 checksum. On macOS it installs `Chasm.app` into `~/Applications`; on Linux it runs the release's installer (below), which installs into `~/.local/lib/chasm`. Either way it links the CLI as `~/.local/bin/chasm` and says how to open Chasm. On Linux, install the [packages](#linux) first. Run on an existing installation, the script updates it.

`CHASM_VERSION=0.1.0` installs that version rather than the latest. `CHASM_INSTALL_DIR` replaces `~/Applications` on macOS or `~/.local/lib` on Linux, and `CHASM_BIN_DIR` replaces `~/.local/bin`, for example `curl ... | CHASM_BIN_DIR=~/bin bash`.

The sections below install a release by hand.

## macOS

The macOS release is `Chasm.app`, signed with Chasm's Developer ID and notarized by Apple. Install it into `~/Applications`, so it can update itself without administrator rights. These commands download the [latest release](https://github.com/raine/chasm/releases/latest):

```sh
archive=chasm-macos-aarch64.tar.gz
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive"
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive.sha256"
shasum -a 256 -c "$archive.sha256" &&
  mkdir -p ~/Applications &&
  tar --xattrs -xzf "$archive" -C ~/Applications
```

Extract with `--xattrs`: one of the bundle's helpers keeps its code signature in extended attributes, and without them macOS rejects the bundle's signature. If `~/Applications/Chasm.app` already exists, run `chasm update` instead of extracting over it.

Link the CLI onto your PATH and open the app:

```sh
mkdir -p ~/.local/bin
ln -s ~/Applications/Chasm.app/Contents/MacOS/chasm ~/.local/bin/chasm
open ~/Applications/Chasm.app
```

The app starts `chasmd` when it needs it, and `chasmd` finds your agent CLIs on your login shell's `PATH`, even when the app was opened from Finder (see [Agent CLIs](/overview/#agent-clis)). To have `launchd` start `chasmd` at login and restart it after a crash, run `chasm ctl launch-agent install` (see [macOS LaunchAgent](/overview/#macos-launchagent)).

## Linux

The Linux release is a self-contained tree for x86-64 with glibc 2.35 or later (Ubuntu 22.04 and newer). It needs an X11 or Wayland desktop with a working Vulkan or EGL/OpenGL driver, Python 3.8 or later at `/usr/bin/python3`, and Git 2.36 or later. On Ubuntu, the libraries are:

```sh
sudo apt install bash python3 git ca-certificates libgcc-s1 libfontconfig1 \
  libfreetype6 libwayland-client0 libwayland-cursor0 libx11-xcb1 \
  libxkbcommon-x11-0 libvulkan1 mesa-vulkan-drivers libegl1 libgl1-mesa-dri \
  fonts-dejavu-core
```

The browser pane is optional. It needs WebKitGTK 2.52 or later (`libwebkit2gtk-4.1-0` and `libgtk-3-bin`, as in Ubuntu 24.04), and you can install them before or after Chasm.

Download the archive, check it, and run its installer as your regular user:

```sh
archive=chasm-linux-x86_64.tar.gz
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive"
curl -fLO "https://github.com/raine/chasm/releases/latest/download/$archive.sha256"
sha256sum -c "$archive.sha256" &&
  dest=$(mktemp -d) &&
  tar -xzf "$archive" -C "$dest" &&
  (cd "$dest/chasm-linux" && sha256sum -c SHA256SUMS && ./install)
```

The installer puts Chasm in `~/.local/lib/chasm`, links the CLI as `~/.local/bin/chasm` and adds **chasm** to the applications menu. Add `~/.local/bin` to your PATH if it isn't there. The archive's `README.md` covers the requirements, other install locations and channels, and removal in detail.

## Open your first project

Click the folder-plus button at the top of the sidebar or choose **File → Open Project…**. The picker lists Home and the Git repositories directly inside your project roots. There are no project roots until you add one, so at first it lists only Home and explains how to add more:

- **Open folder…** opens any repository or folder you choose. You can also type a path such as `~/src/app`; `⇥` completes it.
- **Add project root…** makes Chasm list every repository directly inside a folder. It shows what the folder holds before you add it, and writes it to `project_roots` in `config.yaml`.

Only a root's direct children count: with `~/code` as a root, `~/code/app` is listed but `~/code/clients/app` isn't. Add `~/code/clients` as a root too, or open the repository by its path.

The picker also suggests repositories your agent sessions have run in and common folders, such as `~/code`, that hold repositories. Manage the roots later in **Settings → Projects and worktrees**.

From a terminal, `chasm open` opens the current folder as a project, and `chasm open ~/src/app` opens that one, with a shell in it if nothing is open there yet. It starts Chasm if it isn't running and brings it to the front if it is.

## Check your installation

Run `chasm doctor` to check the current channel, daemon connection,
configuration, agent CLIs, command-line tools and notifications. It leaves
the daemon and settings unchanged. If the daemon is offline, local checks
still run. Open Chasm and run the command again to check the connection.

The report uses profile numbers and omits names, paths, credentials and raw
errors so you can share it. For detailed local config errors, run
`chasm config check` separately. Tool checks use the CLI's PATH, which can
differ from the daemon's. They don't verify sign-in or permissions.

Use `chasm doctor --plain` for uncolored text. Piping the report, setting
`NO_COLOR` or setting `TERM=dumb` also disables color. For scripts,
`chasm doctor --json` prints one object with the overall `severity` and a
`findings` array. All formats exit with 0 for no errors (including warnings),
1 for failed checks or 2 for incorrect usage or an internal error.

## Updating

An installed release updates itself. The app checks for a new release in the background, downloads and verifies it, and offers it in the status bar with its release notes. It installs when you restart to update. Agents and terminals keep running through the restart. To stop the app from checking on its own, set `updates.check: false` in `config.yaml`.

From a shell:

```sh
chasm update            # show the release notes of every newer release, then install the latest
chasm update --yes      # install without asking
chasm update --check    # only say whether a newer release exists (exit 0 if one does, 1 if not)
chasm changelog         # the release notes of this Chasm and the releases before it
chasm changelog --since 0.1.0
```

`chasm update` checks the release's signature and checksums before installing and restarts `chasmd` into the new build. If the app is open, restart it to use the new version.

A Chasm built from source doesn't check for updates on its own: update the checkout with `git pull` and run `just install`.
