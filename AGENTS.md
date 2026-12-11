# Project status

Chasm has no users and no releases. Change protocols, stored formats, the
database schema, CLI flags and config freely, without compatibility shims,
negotiation, fallbacks or data-preserving migrations; prefer the simpler
design. Two exceptions are product features:

- Shims outlive chasmd restarts. Running shims keep the build that started
  them, so the shim protocol and the `Hello`, `Refused` and
  `ShutdownForUpgrade` handshake follow `docs/compatibility.md`.
- The user's own `chasm.sqlite` on the `stable` channel: a schema change must
  open it with its data, never require deleting it.

Any other chasmd protocol change only bumps `chasm_protocol::PROTOCOL` and moves
`scripts/upgrade-test`'s default `--old` revision to the commit before it.

# Validation

CPU is shared between parallel agents and GPUI builds are slow. During work,
unless explicitly asked:

- Don't run `--workspace` cargo commands, release builds, or anything that
  builds GPUI (`just check-app`, `just dev-app`, `cargo build -p chasm-app`)
  ad hoc; use `just check-pkg` for the packages you change. Keep GPUI code in
  crates outside `default-members`, listed in `scripts/check-no-gpui`.

Merging is gated (`scripts/merge-gate`, the `pre_merge` hook of
`.workmux.yaml`, run by `workmux merge` and `chasm worktree merge`):

- The branch must be rebased onto the target and have no uncommitted tracked
  changes. The gate runs `just check` for any change except `prototype/` and
  Markdown outside `crates/` and `vendor/`, and also `just check-app` when
  the change can affect chasm-app: a change in a crate it depends on or that
  depends on one it does, or outside `crates/`. It runs only while the Linux
  check machine is on, and says when it skipped; then the checks you ran
  yourself are all there is.
- Never bypass it with `--no-verify` or `--no-hooks`.
- A red `main` is fixed or reported, never called pre-existing.
- `just check` is the gate: run it before committing and after a rebase or
  merge that changed code. It tests only the packages this checkout changes
  against `main`; `just check-all` runs every test.
- While iterating, use `just check-pkg <package>...`, or one test target:
  `scripts/nextest --target-dir target/test -p chasm-core --lib` (or
  `--test <name>`; chasmd's are one binary:
  `-p chasm-daemon --test daemon -E 'test(/^snooze::/)'`). A bare name filter
  builds every test target.
- Run clippy and tests by hand through `scripts/clippy` and
  `scripts/nextest --target-dir target/test`, not plain cargo: they reuse
  `just check`'s builds and share the machine's test slots. Don't pass `-j`.
  A Claude Code hook (`scripts/claude-cargo-guard.py`) blocks plain
  `cargo test`, `cargo nextest` and `cargo clippy`; `cargo test --doc` is
  allowed.
- Checks may run on a Linux machine; the first line says where
  (`CHASM_REMOTE=0` keeps them here). `just check-app`, `check-pkg` and
  `scripts/nextest` of GPUI crates go there too. A failure there is real: fix
  Linux-only failures too, gating macOS-only code and tests with
  `cfg(target_os = "macos")`. GPUI tests run on gpui's headless test
  platform; press editor keys through `chasm_editor::secondary!` or
  `by_platform!`, since the editor's Linux keymap is Ctrl-based.
- After changing scripts or hooks, run `just shellcheck`.
- Skip tests for trivial edits with no logic change. Don't rerun after commit,
  rebase or merge unless relevant code changed; after a failure, read the log
  in `target/check-logs` instead of rerunning.
- Report what ran and what was deferred.

# Workflow

- Don't run `cargo fmt`: the pre-commit hook formats staged Rust
  (`just install-hooks` once per clone).
- Run a debug `chasm agent` or `chasm history` with
  `env -u CHASM_CHANNEL -u CHASM_SESSION`, or it acts on the user's real agents.
- Before manually exercising the CLI, build its local binaries together with
  `cargo build -p chasm -p chasm-daemon -p chasm-shim` and run
  `target/debug/chasm`. Remote checks build in the Linux mirror.
- Run `just package` and `just upgrade-test` when a change touches upgrades,
  channels or the bundle (`docs/compatibility.md`). Test `just install` and
  `just uninstall` only with a throwaway `--channel`, a temporary `--dest` and
  `--bin-dir`.
- Before UI work, read `docs/ui.md`: styling rules, the HTML prototype, and
  running and capturing the app.
- Demos: stop a `--state` demo with `scripts/demo-app down --state DIR` when
  done. Never send OS-level clicks or keys to a demo window; drive it only
  through `scripts/demo-app`. Never use `front --visible` unless the user asks
  to watch. Links, Open In and Reveal in Finder open the user's own apps, so
  don't click them in a demo.
- Never wait with a fixed `sleep`. Poll for the condition, such as a log
  line, a state file or a port, in a short loop with a timeout, and show the
  log tail if it fails.
- Don't run a demo for simple changes (wording, a colour, spacing, a small
  fix the tests cover). Save demos for behaviour and layout you can't check
  otherwise.
- Shallow clones of reference projects (`orca`, `paseo`, `t3code`) live in
  `~/code/refs/`; read them there rather than cloning, and don't edit them
  (`git -C ~/code/refs/<name> pull --depth 1` updates one).
