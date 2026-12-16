# Project status

Chasm has no users and no releases. Change protocols, stored formats, the
schema, CLI flags and config freely, without compatibility shims or
migrations that preserve data. Two exceptions:

- Shims outlive chasmd restarts, so the shim protocol and the `Hello`,
  `Refused` and `ShutdownForUpgrade` handshake follow
  `dev/compatibility.md`.
- The user's `chasm.sqlite` on the `stable` channel must open with its data
  after a schema change.

A chasmd protocol change bumps `chasm_protocol::PROTOCOL` and moves
`scripts/upgrade-test`'s default `--old` to the commit before it.

# Changelog

Don't edit `CHANGELOG.md` in feature or fix commits. The `## Unreleased`
section is written from the commits separately, before a release, so write
commit messages that say what changed for users. If the user-visible impact
isn't obvious from the diff (a new config key, changed default behaviour),
add a `Changelog:` trailer describing it.

Entries are one bullet per change, one source line, starting with `New:`,
`UX:`, `Perf:`, `Fix:`, `Changed:` or `Breaking:`. The first release has
just `- Initial release.` without a prefix. A release turns
`Unreleased` into `## vX.Y.Z (YYYY-MM-DD)`; the app and `chasm changelog`
show these notes.

# Checks

- Merging runs `scripts/merge-gate`, which runs the checks the branch needs.
  Never bypass it with `--no-verify` or `--no-hooks`.
- While working, use `just check-pkg <package>...`, `scripts/nextest` and
  `scripts/clippy`. A hook blocks plain `cargo test` and `cargo clippy`.
- For temporary checkouts that need Linux checks, create a sibling of a
  checkout that already routes and use `RROUTE=1`. See [routed checks](dev/routed-checks.md#temporary-checkouts).
- Checks may run on a Linux machine. A failure there is real: gate macOS-only
  code with `cfg(target_os = "macos")`, and press editor keys in tests through
  `chasm_editor::secondary!`.
- Check app behaviour with `scripts/demo-app up --control --state DIR`, which
  routes to the Linux worker by default and returns once ready, then drive it
  with the same `--state DIR`. Use `--local` for macOS-only features, `shoot`
  and pixel-level review. See [routed demos](dev/routed-checks.md#routed-demos).
- For screenshots shared with the user, use offscreen macOS (`up --local`)
  and `shot` without `--scale`. Verify `front` reports `scale=2` and the PNG
  is native 2× (1100×720 pt → 2200×1440 px). Never upscale 1×.

# Safety

- Run a debug `chasm agent` or `chasm history` with
  `env -u CHASM_CHANNEL -u CHASM_SESSION`, or it acts on the user's real agents.
- Test `just install` and `just uninstall` only with a throwaway `--channel`,
  `--dest` and `--bin-dir`.
- Drive demos only through `scripts/demo-app`, never with OS-level clicks or
  keys. Don't click links, Open In or Reveal in Finder in a demo. Stop a demo
  with `scripts/demo-app down --state DIR`, a routed one too; it cleans up on
  the worker.
- Never show a window on the user's screen: demos stay offscreen, and only the
  user opts in to visible ones (`CHASM_DEMO_VISIBLE=1`).

# Pointers

- UI work: read `dev/ui.md` first.
- Upgrades, channels and the bundle: `dev/compatibility.md`.
- Releases, release keys and self-update: `dev/releasing.md`.
- Reference projects (`orca`, `paseo`, `t3code`) are in `~/code/refs/`; read,
  don't edit.
