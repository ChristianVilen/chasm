set positional-arguments
set shell := ["bash", "-euo", "pipefail", "-c"]

# List available commands
default:
    @just --list

# Serve the documentation locally
docs:
    bun install --cwd docs --frozen-lockfile
    bun run --cwd docs dev

# Formatting is left to the pre-commit hook.
# Lint the default members and test the packages this checkout changes
check:
    @scripts/route-check run check

# Lint the default members and run all of their tests
check-all:
    @scripts/route-check run check-all

# Lint and test only the given packages, reusing `just check`'s builds
check-pkg +packages:
    @scripts/route-check run check-pkg -- "$@"

# Run CI's Linux checks here, without routing, and fail if they leave
# uncommitted changes
check-ci:
    #!/usr/bin/env bash
    set -euo pipefail
    RROUTE=0 checkle run ci
    if ! git diff --quiet || ! git diff --cached --quiet; then
        echo "check-ci: the checks changed tracked files:" >&2
        git diff --stat >&2
        exit 1
    fi

# Install chasm's pinned check tools on the Linux worker
install-worker-tools:
    @scripts/install-worker-tools

# Run cheap read-only checks in parallel
check-fast-readonly:
    @checkle run fast-readonly

# Run clippy and tests on the GPUI packages, on the Linux machine when it
# can take them, like `check`
check-app:
    @scripts/route-check run app

# Exercise hidden showcase demos on Linux and scan the captures on macOS
ui *args:
    @python3 -I scripts/ui.py "$@"

# Run clippy and fail on any warnings
clippy:
    @checkle run clippy

# Run the tests of the packages this checkout changes against main
test:
    @checkle run test

# Build and run chasm-app on this checkout's dev-<worktree> channel, ignoring
# CHASM_CHANNEL. chasmd, the shims and chasm are built next to it, where the app
# finds them.
dev-app:
    scripts/agent-visible-guard "run the dev app"
    cargo build -p chasm -p chasm-daemon -p chasm-shim -p chasm-device-shim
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

# Generate THIRD_PARTY_LICENSES with cargo-about into target/, as packaging
# does (see `scripts/third-party-licenses --help`)
third-party-licenses *args:
    scripts/third-party-licenses "$@"

# Create, once, the self-signed code signing identity in the login keychain
# that bundles are signed with, so macOS keeps a bundle's privacy permissions
# across builds (see `scripts/signing-identity --help`)
signing-identity *args:
    scripts/signing-identity "$@"

# Install or upgrade chasm in ~/Applications on macOS or ~/.local/lib on
# Linux, with a CLI link in ~/.local/bin (see scripts/install --help)
install *args:
    scripts/install "$@"

# `just install` without the debug symbols: a bundle about 270 MB smaller
# whose panic reports name functions but not file:line. Switching between
# the two reuses the same release build
install-lean *args:
    scripts/install --no-symbols "$@"

# Remove the application and its desktop integration, keeping channel data
uninstall *args:
    scripts/install --uninstall "$@"

# Commit and tag release X.Y.Z once CI has passed: set the version and date
# the changelog; builds nothing and pushes nothing (see dev/releasing.md)
release version:
    scripts/release "$1"

# After `just release`, before pushing the tag: build, sign and notarize the
# macOS app on this Mac, upload it and name it in the tag, so the release needs
# no macOS runner
release-macos-build tag *args:
    scripts/macos-release-build prepare "$@"

# Upgrade live sessions from the previous chasmd protocol's binaries to this
# checkout's on a throwaway channel and check they survive and reattach
upgrade-test *args:
    scripts/upgrade-test "$@"

# Update a packaged 0.2.0 installation to 0.2.1 from a local signed feed, on a
# throwaway channel, and check chasmd, live runs and the app's relaunch
update-test *args:
    scripts/update-test "$@"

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
    #!/usr/bin/env bash
    set -euo pipefail
    files=(install.sh)
    shebang='^#!/.*[[:space:]/](ba|da|k)?sh([[:space:]]|$)'
    list="$(mktemp)"
    trap 'rm -f "$list"' EXIT
    find scripts hooks -name __pycache__ -prune -o -type f -print0 | LC_ALL=C sort -z >|"$list"
    while IFS= read -r -d '' f; do
      if [[ "$f" == *.sh ]]; then
        files+=("$f")
      else
        IFS= read -r first <"$f" || true
        if [[ "$first" =~ $shebang ]]; then
          files+=("$f")
        fi
      fi
    done <"$list"
    shellcheck -x "${files[@]}"

# Tests that passed only on a retry in the merge gate, most often first, with
# the last time (see scripts/merge-gate)
flaky:
    #!/usr/bin/env bash
    set -euo pipefail
    list=$(git rev-parse --git-common-dir)/flaky-tests.tsv
    [[ -s "$list" ]] || { echo "no flaky tests recorded"; exit 0; }
    awk -F '\t' '{ n[$3]++; last[$3] = $1 } END { for (t in n) printf "%4d  %s  %s\n", n[t], last[t], t }' "$list" | sort -rn

# Configure Git to use the repository hooks
install-hooks:
    scripts/install-git-hook-shims

# checkle 0.1.2 and later stop a group's other checks when one fails,
# which `just check` relies on to fail fast.
# The versions are those of scripts/install-worker-tools.
# Install local tools used by quality gates
install-quality-tools:
    cargo install --locked checkle@0.1.2 cargo-machete@0.10.1 cargo-nextest@0.9.59
