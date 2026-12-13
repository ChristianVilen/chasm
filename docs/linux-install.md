# Install Chasm on Linux

## Requirements

The experimental archive targets x86-64 Linux with glibc 2.35 or later.
Use **Git 2.36 or later** for `git worktree list --porcelain -z`. Ubuntu
22.04 ships Git 2.34, so upgrade Git first (for example with the Ubuntu
Git maintainers' `ppa:git-core/ppa`). No compiler is needed.

Use an X11 or Wayland desktop with fonts and a working Vulkan or EGL/OpenGL
driver. The release check uses Xvfb with Mesa software rendering. Hardware
acceleration and real Wayland and X11 desktops need separate testing.
Session D-Bus and a notification service enable desktop banners.

All four programs use libc and libgcc_s. The daemon and app also use
libm. The app links libxcb, libxkbcommon and libxkbcommon-x11, even on
Wayland. For a Mesa desktop on Ubuntu, install the following packages
after configuring a current Git source.

```sh
sudo apt install bash python3 git ca-certificates libgcc-s1 libfontconfig1 \
  libfreetype6 libwayland-client0 libwayland-cursor0 libx11-xcb1 \
  libxkbcommon-x11-0 libvulkan1 mesa-vulkan-drivers libegl1 libgl1-mesa-dri \
  fonts-dejavu-core
git --version
```

Install the CLI for each agent provider you use. The optional file picker
requires `fd` or `fdfind` and an `fzf` with `--freeze-right`. Its
`--zoxide` mode also needs `zoxide`.

## Install

Run these commands as your regular user in a directory containing the
archive and its checksum. Substitute the version you downloaded.

```sh
archive=chasm-0.1.0-test.2-linux-x86_64.tar.gz
sha256sum -c "$archive.sha256" &&
  dest=$(mktemp -d) &&
  tar -xzf "$archive" -C "$dest" &&
  cd "$dest/chasm-linux" &&
  sha256sum -c SHA256SUMS &&
  ./install
```

The installer needs Python 3.8 or later at `/usr/bin/python3` and Bash.
Open **chasm** from the applications menu or run `~/.local/lib/chasm/chasm-app`.
Add `~/.local/bin` to your shell's PATH
if needed, then run `chasm ctl channel` to see the channel and its paths.

From a source checkout, `just install` builds the release binaries first.
Use `just install --no-build` to install existing binaries from
`target/release`.

## Locations and channels

| Stable install | Contents |
| --- | --- |
| `~/.local/lib/chasm/` | App, daemon, shim, CLI, file picker and desktop resources |
| `~/.local/bin/chasm` | Link to the CLI |
| `$XDG_DATA_HOME/applications/fi.zendit.chasm.desktop` | Launcher pointing at the installed app by absolute path |
| `$XDG_DATA_HOME/icons/hicolor/scalable/apps/fi.zendit.chasm.svg` | App icon |

An unset or relative `XDG_DATA_HOME` defaults to `~/.local/share`. Use the
same options and data home for installation, upgrades and removal.
Keep the application directory separate from other installs. Paths must
be printable without colons, and the app path cannot contain `=`.

```sh
./install --channel preview --dest "$HOME/apps" --bin-dir "$HOME/bin"
```

This installs `~/apps/chasm-preview/`, `~/bin/chasm-preview` and a separate
**Chasm (preview)** launcher. The app and CLI read the channel from the
installation unless you set `CHASM_CHANNEL`. The app and notifications
share the desktop identity `fi.zendit.chasm` across channels.

## Daemon and sessions

The app starts a detached chasmd on demand. From a shell, use
`chasm ctl start`, `chasm ctl status`, `chasm ctl stop` and `chasm ctl restart`.
A lock allows one daemon per channel. Closing the window leaves chasmd
running. There is no systemd service or automatic crash restart. Start
chasmd again to reconnect to surviving agents and terminals. Their shims
run independently of chasmd. Logging out can end those processes and a
reboot always does. Saved session history stays on disk.

The first launcher determines chasmd's environment. Installed launches
append missing `~/.local/bin` and `~/.cargo/bin` directories to PATH.
For agents available only after shell initialization, run `chasm ctl restart`
from that shell. Managed children get the installation directory first
on PATH so they can find `chasm` and `chasm-file-picker`. Terminals use
the account's login shell unless you set `terminal.shell` in the config.

## Upgrade and remove

Run `./install` from the new distribution. It stages the whole tree and
exchanges directories atomically on filesystems that support it. Elsewhere
two renames leave a brief gap during which launches can fail. The installer
restores the previous directory if the second rename fails. If a launch
overlaps the exchange and reports that the installation changed, retry it.

Quit and reopen the app to switch builds. Run `chasm ctl restart` to switch
an already running daemon immediately. See `docs/compatibility.md` in
the source checkout for protocol changes and recovery.

Before uninstalling, quit the app, end any runs you no longer need and
run `chasm ctl stop`. Run `./install --uninstall` from the distribution
or `just uninstall` from source. Removal leaves processes, config and
channel data alone. Reinstall before launching new runs.

## Building and checking archives from source

On an x86-64 Linux host with rootless Podman and rustup, install the
toolchain in `rust-toolchain.toml` with the minimal profile. From a clean
checkout, give each build a unique version and increasing numeric build
sequence (for example, commit time in Unix seconds). To exercise a
same-protocol upgrade, build one revision twice.

```sh
scripts/release-linux build 0.1.0-test.1 1797198914
scripts/release-linux build 0.1.0-test.2 1797198915
scripts/release-linux check \
  target/linux-release/chasm-0.1.0-test.1-linux-x86_64.tar.gz \
  target/linux-release/chasm-0.1.0-test.2-linux-x86_64.tar.gz
```

Builds use the pinned Ubuntu 22.04 base, Rust toolchain and Cargo lockfile.
The version becomes the build ID. Archive timestamps, owners and order are
fixed. System packages receive updates, so separate builds need not be
byte-identical. The archives, SHA-256 files and Cargo cache stay under
`target/linux-release/`. Nothing is published.

Check trusted local archives with the newer archive's `.fake-claude`
test executable alongside it. Keep this fixture out of the distribution.
The check uses a fresh compiler-free Jammy container with
networking disabled. It checks ELF dependencies, installs both builds,
restarts the daemon with a live agent and terminal, reopens the app under
Xvfb, reads history and uninstalls. This is separate from the merge gate.
It tests reopening from disk. For the in-app restart path, also run
`scripts/nextest -p chasm-app restart_after_linux_tree_replacement` on Linux.

The archive contains one `chasm-linux/` directory with this guide as
`README.md`, `SHA256SUMS` and executable `scripts/install-linux` as `install`,
alongside `assets/icon/chasm.svg` as `chasm.svg` and the executable files
listed by `scripts/bundle-files target/release` using their basenames.
The installer checks that all four binaries run with `--version` and
report the same build ID, and checks the picker's Bash syntax.
Run `scripts/test-linux-install` on Linux for ownership and rollback tests.
`scripts/nextest -p chasm --test linux_install` exercises the desktop entry
with a windowless probe, a real daemon, a terminal and a fake agent.
