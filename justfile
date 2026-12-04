set positional-arguments
set shell := ["bash", "-euo", "pipefail", "-c"]

# List available commands
default:
    @just --list

# Run format, dependency, clippy and test checks on the default members
check:
    @checkle run no-gpui
    @checkle run all

# Run cheap read-only checks in parallel
check-fast-readonly:
    @checkle run fast-readonly

# Run clippy and tests on chasm-app, chasm-editor, chasm-markup-view and chasm-ui
# (builds gpui)
check-app:
    @checkle run app

# Run clippy and fail on any warnings
clippy:
    @checkle run clippy

# Run the tests of the default members
test:
    @checkle run test

# Build and run chasm-app on this checkout's dev-<worktree> channel, ignoring
# CHASM_CHANNEL
dev-app:
    env -u CHASM_CHANNEL cargo run -j 2 -p chasm-app

# Lint the shell scripts and hooks
shellcheck:
    shellcheck scripts/* hooks/*

# Configure Git to use the repository hooks
install-hooks:
    scripts/install-git-hook-shims

# Install local tools used by quality gates
install-quality-tools:
    cargo install checkle cargo-machete cargo-nextest
