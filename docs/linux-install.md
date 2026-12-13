# Install Chasm on Linux

Run `./install` as your regular user in the extracted distribution. It needs
Python 3.8 or later at `/usr/bin/python3` and Bash. Open **chasm** from
the applications menu or
run `~/.local/lib/chasm/chasm-app`. Add `~/.local/bin` to your shell's PATH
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
an already running daemon immediately. See [version compatibility](compatibility.md)
for protocol changes and recovery.

Before uninstalling, quit the app, end any runs you no longer need and
run `chasm ctl stop`. Run `./install --uninstall` from the distribution
or `just uninstall` from source. Removal leaves processes, config and
channel data alone. Reinstall before launching new runs.

## Distribution layout

Put executable `scripts/install-linux` at the archive root as `install`,
alongside `assets/icon/chasm.svg` as `chasm.svg` and the executable files
listed by `scripts/bundle-files target/release` using their basenames.
The installer checks that all four binaries run with `--version` and
report the same build ID, and checks the picker's Bash syntax.
Run `scripts/test-linux-install` on Linux for ownership and rollback tests.
`scripts/nextest -p chasm --test linux_install` exercises the desktop entry
with a windowless probe, a real daemon, a terminal and a fake agent.
