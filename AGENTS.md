# Project status

Chasm is a new tool with no users and no releases. Backwards compatibility
is not a concern: change protocols, stored formats, the database schema,
CLI flags and config freely, without additive-only constraints,
negotiation, fallbacks for older peers or migrations that preserve old
data. Prefer the simpler design over keeping old behaviour working.
Sessions surviving a chasmd restart (shims outliving chasmd) is a product
feature, not compatibility; keep it working. So is the user's own
`chasm.sqlite` on the `stable` channel: a schema change must open it with
its data, never require deleting it. Running shims keep the build that
started them, so the shim protocol and the `Hello`, `Refused` and
`ShutdownForUpgrade` handshake follow `docs/compatibility.md`. Any other
chasmd protocol change only bumps `chasm_protocol::PROTOCOL` and moves
`scripts/upgrade-test`'s default old revision to the commit before it.

# Reference repos

Shallow clones of projects Chasm takes ideas from live in `~/code/refs/`:
`orca` (stablyai/orca), `paseo` (getpaseo/paseo) and `t3code`
(pingdotgg/t3code). Read them there instead of cloning to /tmp; `git -C ~/code/refs/<name> pull --depth 1`
updates one. Don't edit them.

# Validation

CPU is shared between parallel agents and gpui builds are slow. Unless
explicitly asked:

- Never run workspace-wide (`--workspace`) cargo commands, release builds, or
  anything that builds gpui (`just check-app`, `just dev-app`,
  `cargo build -p chasm-app`) unless the change touches a GPUI crate
  (`chasm-app`, `chasm-editor`, `chasm-markup-view`, `chasm-terminal-view`,
  `chasm-ui`).
- `just check` is the phase gate: run it before committing and after a
  rebase or merge that changed code. It runs the cheap read-only checks
  beside clippy and the tests, and the first check to fail stops the rest.
  It doesn't check formatting. It lints every default member but runs only
  the tests of the packages this checkout changes against `main`
  (`scripts/changed-packages`); a change to Cargo.toml, Cargo.lock,
  `.config/` or `vendor/` runs them all. Packages that merely depend on a
  changed one aren't tested, so a break there can surface later; that's an
  accepted trade. `just check-all` runs every test. `just check` doesn't
  build gpui: it fails within seconds, stopping clippy and the tests, if a
  default member gains a gpui dependency or a non-GPUI crate is missing
  from `default-members` (`scripts/check-no-gpui`). Keep GPUI code in
  crates outside `default-members` and list them in that script.
- While iterating, use `just check-pkg <package>...` (clippy and all tests of
  those packages), or narrower, one test target:
  `scripts/nextest --target-dir target/test -p chasm-core --lib`
  (or `--test <name>`). A bare name filter still builds every test target.
  chasmd's integration tests are one binary, `--test daemon`, with a module
  per area: `-p chasm-daemon --test daemon -E 'test(/^snooze::/)'`. One
  binary links and starts once after an edit, where macOS checks every new
  executable on its first run.
- `scripts/nextest` is `cargo nextest run` that builds first and then runs
  the tests in one of 3 machine-wide test slots (`CHASM_TEST_SLOTS`), so
  parallel agents' test runs queue instead of slowing and flaking each
  other. The gates and `just check-pkg` use it; a run waiting for a slot
  says which worktrees hold them. Run from the checkout's root, it runs on
  the Linux machine as the checks do, except for GPUI crates and tests
  found only on macOS; `CHASM_REMOTE=0` keeps it here.
- Clippy and tests use their own target directories (`target/clippy`,
  `target/test`). Run them by hand through `scripts/clippy` and
  `scripts/nextest --target-dir target/test`, which reuse `just check`'s
  builds: both pin chasm-build's build ID, which otherwise changes with
  every source edit and rebuilds chasm-shim, chasmd, Chasm and their tests.
- Builds aren't given `-j`: mbx's scheduler already shares the machine's
  cores between every checkout's builds.
- `just check`, `check-all` and `check-pkg` may run on a Linux machine
  (`scripts/check-route`, when the ssh config has a `chasm-remote` host or
  `CHASM_REMOTE_HOST` names one), or here when it can't take them; the first
  line says where. The machine suspends when idle; the check that finds it
  asleep wakes it, also through the ssh config's `wake-relay` host when it
  has one (for waking it off its LAN), and waits for it. A failure there is
  real: fix Linux-only
  failures too, gating macOS-only code and tests with
  `cfg(target_os = "macos")`. There they also lint for the macOS target
  (`scripts/clippy-darwin`).
- After changing scripts or hooks, run `just shellcheck`.
- Skip tests for trivial edits with no logic change.
- Don't rerun after commit, rebase or merge unless relevant code changed; read
  the saved log in `target/check-logs` after a failure instead of rerunning.
- Report what ran and what was deferred.

# Workflow

- Don't run `cargo fmt` yourself: the pre-commit hook formats staged Rust.
- Install the hooks once per clone with `just install-hooks`.
- Debug builds run on the `dev-<checkout>` channel, named after the directory
  the workspace was built from; set `CHASM_CHANNEL` to override it
  (`just dev-app` ignores it).
  `chasm ctl channel` prints the resolved channel and its directories.
- Run a debug `chasm agent` or `chasm history` with `env -u CHASM_CHANNEL -u
  CHASM_SESSION`. An agent Chasm runs inherits its chasmd's channel, so a
  debug build would otherwise act on the user's real agents, as that agent.
- `just package` builds the release `Chasm.app` (a release gpui build, so
  slow; `--channel NAME` for a throwaway channel) and `just upgrade-test`
  upgrades live sessions from the previous chasmd protocol's binaries. Run
  both when a change touches upgrades, channels or the bundle;
  `docs/compatibility.md` is the policy they check.
- `just install` builds the release bundle and installs or upgrades it
  (see "Installing" in `docs/compatibility.md`); `just uninstall` undoes
  it. Test them only on a throwaway `--channel` with a temporary `--dest`
  and `--bin-dir`.
- `just demo-app` runs chasm-app against a demo fixture. A window launched
  from a background shell opens behind other windows, and GPUI doesn't draw
  a covered window, so captures show its first frame ("Connecting to
  chasmd…") however far it got. Check the app's stderr instead: it prints
  `chasm-app: welcomed by chasmd on channel <channel>` and then
  `chasm-app: ready on channel <channel>`. Stop a `--state` demo with
  `scripts/demo-app down --state DIR` when done, even with the app open;
  `scripts/demo-app reap [--dry-run]` (also run by each start, and by
  workmux before it removes a worktree) removes what demos of removed
  worktrees left behind.
- To look at the demo window or type into it, start it with
  `scripts/demo-app --control --state DIR` (debug builds only). The app
  then stays off the user's screen: its window is never shown, it has no
  Dock icon and it never takes the keyboard. `keys --state DIR ctrl-f w`
  types keys into it through GPUI, `move --state DIR X Y` and
  `click --state DIR X Y [right|double|triple]` hover and click at points of
  the window, from its top left (the content runs under the transparent
  title bar), `drag`, `paste` and `drop` work the same way, and
  `shot --state DIR [--size WxH] [--scale N] PATH` draws the window
  offscreen and saves its content as a PNG (no traffic lights).
  `front --state DIR --size WxH` resizes it, still hidden. Never use
  `front --visible`, which floats the window above the user's work, unless
  the user asks to watch; `back` hides it again. Never send OS-level clicks
  or keys to a demo: everything goes through these commands. Links, Open
  In and Reveal in Finder still open the user's own apps, so don't click
  them in a demo.
- `scripts/demo-app up --scenario showcase --state DIR` (DIR outside
  `$HOME`, e.g. under /tmp) starts a realistic, seeded demo isolated from
  the real home, with a frozen clock; `scripts/demo-app shoot
  [--scenes a,b] OUTDIR` takes its named scenes to PNGs at a fixed size
  and scale and fails if any of the user's own strings shows up in the
  fixture or the shots (`scan`). `pause` and `play` hold and resume its
  live agents.
- `prototype/` holds the HTML prototype, the behaviour and look reference for
  the app (no build; `python3 -m http.server 8123 --directory prototype` to
  serve it with live reload). Its README covers the source layout and
  deploy, and `prototype/docs/` the design doc and research. Checks skip it.
- `scripts/proto-shot [--size WxH] [--scale N] [--js CODE] PATH` renders the
  HTML prototype in headless Chrome to a PNG of the same size, for
  side-by-side comparison with `scripts/demo-app shot`. `--js` runs once the
  page has loaded, to put it in a state first (e.g. click a row); a script
  that throws fails the capture.

# Styling

- `chasm_ui::tokens` holds the prototype CSS's design tokens: colours, font
  families, text roles, radii, spacing, heights, icon sizes and timings.
  chasm-app reaches them through `style`. Take colours, fonts, radii and icon
  sizes from it rather than writing literals, adding a token when the
  prototype has a new value; use its spacing and heights where a surface
  follows the prototype's steps.
- Style text by role with `.ty(style::ty::ROLE)` (`ROLE.mono()` for mono),
  never `.text_size`, `.font_family` or `.font_features`: it sets the size, a
  whole-pixel line height, the family and the role's figures or ligatures
  (`scripts/check-text-roles` enforces this). Pick the role by what the text is (`CAPTION`
  annotates, `LABEL` controls, `UI` lists, `BODY` prose, `TITLE` titles),
  not by the prototype's pixel size. Editors take `design_size()` and
  `design_line()`.

