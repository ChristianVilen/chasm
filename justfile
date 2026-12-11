set positional-arguments
set shell := ["bash", "-euo", "pipefail", "-c"]

# List available commands
default:
    @just --list

# Formatting is left to the pre-commit hook.
# `check`, `check-all` and `check-pkg` run on the Linux machine
# CHASM_REMOTE_HOST or the ssh config's chasm-remote host names when it can
# take them; see scripts/check-route.
# Lint the default members and test the packages this checkout changes
check:
    @scripts/check-route check

# Lint the default members and run all of their tests
check-all:
    @scripts/check-route check-all

# Lint and test only the given packages, reusing `just check`'s builds
check-pkg +packages:
    @scripts/check-route check-pkg "$@"

# Install what checks need on the Linux machine checks are routed to
remote-setup:
    @scripts/check-route setup

# Run cheap read-only checks in parallel
check-fast-readonly:
    @checkle run fast-readonly

# Run clippy and tests on chasm-app, chasm-editor, chasm-markup-view,
# chasm-terminal-view and chasm-ui (builds gpui), on the Linux machine when it
# can take them, like `check`
check-app:
    @scripts/check-route app

# Run clippy and fail on any warnings
clippy:
    @checkle run clippy

# Run the tests of the packages this checkout changes against main
test:
    @checkle run test

# Build and run chasm-app on this checkout's dev-<worktree> channel, ignoring
# CHASM_CHANNEL. chasmd, chasm-shim and chasm are built next to it, where the app
# finds them.
dev-app:
    scripts/agent-visible-guard "run the dev app"
    cargo build -p chasm -p chasm-daemon -p chasm-shim
    env -u CHASM_CHANNEL cargo run -p chasm-app

# Build chasm-app into a dev .app bundle for this checkout's channel and open
# it, so notifications and the Dock badge work
dev-app-bundle *args:
    scripts/dev-bundle "$@" app

# Build the notification and Dock badge example into a dev .app bundle and
# open it
notify-example *args:
    scripts/dev-bundle "$@" notify-example

# Build the release Chasm.app, signed with the identity
# `just signing-identity` creates (ad hoc without it), into target/package
# (see `scripts/package --help`); it replaces a bundle there in one rename
package *args:
    scripts/package "$@"

# Create, once, the self-signed code signing identity in the login keychain
# that bundles are signed with, so macOS keeps a bundle's privacy permissions
# across builds (see `scripts/signing-identity --help`)
signing-identity *args:
    scripts/signing-identity "$@"

# Build the release Chasm.app and install or upgrade it in ~/Applications,
# with its LaunchAgent and a `chasm` link in ~/.local/bin; sessions keep
# running (see `scripts/install --help`)
install *args:
    scripts/install "$@"

# `just install` without the debug symbols: a bundle about 270 MB smaller
# whose panic reports name functions but not file:line. Switching between
# the two reuses the same release build
install-lean *args:
    scripts/install --no-symbols "$@"

# Unload the LaunchAgent, remove the `chasm` link and the bundle that
# `just install` put in place; the channel's data stays
uninstall *args:
    scripts/install --uninstall "$@"

# Upgrade live sessions from the previous chasmd protocol's binaries to this
# checkout's on a throwaway channel and check they survive and reattach
upgrade-test *args:
    scripts/upgrade-test "$@"

# Run chasm-app on a throwaway channel with a fixture project and fake agents;
# agents use `scripts/demo-app up --control` instead, which stays offscreen
demo-app:
    scripts/demo-app

# Benchmark chasm on a scaled fixture: `just bench run`, then `compare` or
# `report` its JSON (see `scripts/bench --help`)
bench *args:
    scripts/bench "$@"

# Time a one-letter History browse over a heavy user's index; its wall-clock
# budget is kept out of `just check`, where parallel load skews it
bench-history:
    scripts/nextest --target-dir target/test -p chasm-history --lib \
      --locked --run-ignored ignored-only --no-capture -E 'test(a_one_letter_browse_answers_within_50_ms)'

# Soak chasm on a throwaway channel: fake agents, floods, kill -9 of chasmd
# and shims, restarts, with invariant checks (see `scripts/soak --help`)
soak *args:
    scripts/soak "$@"

# Lint the shell scripts and hooks
shellcheck:
    shellcheck $(find scripts hooks -maxdepth 1 -type f ! -name '*.py' ! -name '*.c' ! -name '*.swift' | sort)

# Configure Git to use the repository hooks
install-hooks:
    scripts/install-git-hook-shims

# checkle 0.1.2 and later stop a group's other checks when one fails,
# which `just check` relies on to fail fast.
# Install local tools used by quality gates
install-quality-tools:
    cargo install checkle cargo-machete cargo-nextest
