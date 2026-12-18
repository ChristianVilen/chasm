# Incoming GitHub issues

Chasm-specific verification rules for GitHub issues, used alongside
`AGENTS.md` and the `maintainer-review` skill:

- **Linux proof:** run Linux-specific checks with `RROUTE=1` and verify the
  execution host in `target/check-logs/` so an automatic macOS fallback never
  counts as Linux verification.
- **Headless Linux demos:** `scripts/demo-app up --control` on Linux runs
  GPUI's in-process headless WGPU renderer
  (`crates/chasm-app/src/dev_control/headless.rs`) with no Wayland compositor
  or X11 display server. Test dispatch logic with unit tests and routed UI
  checks, and flag real Wayland/X11 compositor interoperability as a manual
  check.
- **Schema & protocol:** test DB migrations against a populated database
  created at the previous `user_version` in a scratch channel, and run
  `scripts/upgrade-test` for protocol bumps. Only one active branch should
  bump `chasm_protocol::PROTOCOL` at a time.
