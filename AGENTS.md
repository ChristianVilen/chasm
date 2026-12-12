# Project status

Chasm has no users and no releases. Change protocols, stored formats, the
schema, CLI flags and config freely, without compatibility shims or
migrations that preserve data. Two exceptions:

- Shims outlive chasmd restarts, so the shim protocol and the `Hello`,
  `Refused` and `ShutdownForUpgrade` handshake follow
  `docs/compatibility.md`.
- The user's `chasm.sqlite` on the `stable` channel must open with its data
  after a schema change.

A chasmd protocol change bumps `chasm_protocol::PROTOCOL` and moves
`scripts/upgrade-test`'s default `--old` to the commit before it.

# Checks

- Merging runs `scripts/merge-gate`, which runs the checks the branch needs.
  Never bypass it with `--no-verify` or `--no-hooks`.
- While working, use `just check-pkg <package>...`, `scripts/nextest` and
  `scripts/clippy`. A hook blocks plain `cargo test` and `cargo clippy`.
- For temporary checkouts that need Linux checks, create a sibling of a
  checkout that already routes and use `RROUTE=1`. See [routed checks](docs/routed-checks.md#temporary-checkouts).
- Checks may run on a Linux machine. A failure there is real: gate macOS-only
  code with `cfg(target_os = "macos")`, and press editor keys in tests through
  `chasm_editor::secondary!`.

# Safety

- Run a debug `chasm agent` or `chasm history` with
  `env -u CHASM_CHANNEL -u CHASM_SESSION`, or it acts on the user's real agents.
- Test `just install` and `just uninstall` only with a throwaway `--channel`,
  `--dest` and `--bin-dir`.
- Drive demos only through `scripts/demo-app`, never with OS-level clicks or
  keys. Don't click links, Open In or Reveal in Finder in a demo. Stop a demo
  with `scripts/demo-app down --state DIR`.
- Never show a window on the user's screen: demos stay offscreen, and only the
  user opts in to visible ones (`CHASM_DEMO_VISIBLE=1`).

# Pointers

- UI work: read `docs/ui.md` first.
- Upgrades, channels and the bundle: `docs/compatibility.md`.
- Reference projects (`orca`, `paseo`, `t3code`) are in `~/code/refs/`; read,
  don't edit.
