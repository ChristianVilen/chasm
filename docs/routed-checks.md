# Routed checks

`just check`, `just check-all`, `just check-app` and `just check-pkg` use
the installed `rroute` client. On macOS, `scripts/nextest` can also route
direct calls from the checkout root. The routes live in `rroute.toml`.
With no client installed, these checks run locally in automatic mode or
with `RROUTE=0`. Forced remote runs and configured merge-gate probes
require the client.

The client uses `RROUTE_HOST` or discovers the `chasm-remote` SSH alias.
It uses `RROUTE_WAKE_RELAY` or discovers `wake-relay`. Set either variable
to an empty value to disable its default. Set `RROUTE=0` for local checks
or `RROUTE=1` to require Linux. In automatic mode, repeatable checks can
run locally after a transport failure or when the worker lacks Chasm's
pinned tools. A direct nextest run also retries
locally if Linux reports exit 4 (no tests ran). Forced-remote runs return
that status. For fixture updates, setting
`CHASM_BLESS` keeps checks local, including when its value is empty.

The merge gate probes the worker without waking it. If SSH refuses a changed
host key, as when the PC boots Windows, the gate prints the warning and runs
the required checks locally. A disabled or unreachable worker skips the
checks. Other probe errors block the merge. Once the probe succeeds, the
gate requires the selected checks to pass on Linux.
Checkle logs are written to `target/check-logs/` in the client checkout,
including on remote check failures.

## Offscreen UI batches

Run `just ui` on macOS with Vision and Xcode's Swift available. This opt-in
command forces one Linux route even if `RROUTE=0`. It never retries locally.
The worker needs the demo tools (including zsh and ImageMagick), fonts and a
working headless WGPU adapter. It builds once, then takes a per-user GPU lock
for up to 180 seconds of waiting. Each scenario gets a fresh frozen, paused
showcase with 150 seconds for startup, actions and fixture scanning. Cleanup
has a separate deadline. The next batch in the same checkout recovers an
interrupted fixture under the lock.

```sh
just ui --scenario showcase
just ui --repeat 2
python3 scripts/ui_test.py
```

By default all scenarios run in filename order. Repeat accepts 1 through 10
passes and stops on failure. Look under the printed `target/ui-runs/<id>/`
for per-pass PNGs, `worker.json` (step seconds and hashes) and `results.json`
(client timings and final status). Timings include nested steps. Only trust
captures after the command succeeds, including the local Vision scan.
Keep them private. Linux pixels and timings differ from macOS.

Add a module such as `scripts/ui_scenarios/navigation.py` with a lowercase
name starting with a letter. Select it with `just ui --scenario navigation`.
No registration is needed. See `showcase.py` for the six standard scenes.

```python
def run(ui):
    with ui.step("open history"):
        ui.demo("click-id", "history")
        ui.wait_id("history-close")
        ui.check("visible=false" in ui.demo("front"), "expected a hidden frame")
        ui.shot("history")
```

`ui.demo(command, *args)` supplies the state, returns stripped stdout and
fails on nonzero exit or timeout. Use hidden demo-app controls only.
`ui.wait_id(target)` uses the three-second painted target check.
`ui.check(condition, message)` fails the case on false. Keep step names and
messages free of private data. Take at least one native 1360×860-point
capture per case with `ui.shot(name)` using unique lowercase names without
extensions. The suite handles scanning and teardown.

## Temporary checkouts

The worker mirrors a checkout at its absolute path. For a merge preview or
other throwaway checkout, start in a checkout that already routes to Linux
and create a sibling under the same parent.

```sh
root=$(git rev-parse --show-toplevel)
scratch=$(mktemp -d "$(dirname "$root")/chasm-check.XXXXXXXX")
git worktree add --detach "$scratch" HEAD
```

Apply the changes you want to test in that worktree. When the result must
come from Linux, use `(cd "$scratch" && RROUTE=1 just check)` so a routing
failure is visible. After saving any results and discarding any temporary
edits, remove the worktree with `git worktree remove "$scratch"`.

The same placement rule applies to a temporary clone. A plain `mktemp -d`
usually puts it outside the worker's mirror root, where automatic routing
falls back to the local machine. Ordinary test fixtures and logs can still
use the system temporary directory.

## Linux worker setup

Install client and worker builds from the same rroute revision, including
named routes and their replay policy. Follow rroute's machine setup
instructions for the mirror root, SSH, mbx and its Cargo shim, slots, cache,
and optional idle timer. Worker setup needs Rustup and a C toolchain.
Install Bash, Python 3.11 or newer, jq, clang and llvm-ar on the worker.
Install fd and fzf to exercise the file-picker tests.

Run these commands from the client checkout after configuring the worker.

```sh
scripts/route-check machine status
RROUTE=1 scripts/route-check exec --exclude history -- scripts/install-worker-tools
RROUTE=1 just check
```

`just install-worker-tools` runs the same provisioner from a Chasm checkout
on the worker. It installs the Rust version in `rust-toolchain.toml` with
Clippy, rustfmt and the Darwin target. It installs the pinned checkle,
cargo-nextest, cargo-machete and workmux in
`~/.local/share/chasm/check-tools/`. Each set of pins has its own directory.
Routed checks select that directory while keeping the worker's mbx Cargo
shim first. Rerun provisioning when the Chasm tool pins change.

Before handing an existing legacy mirror path to rroute, stop legacy
checks for the checkout and verify that the mirror and its registry entry
belong to Chasm. Clean its mbx state and retire both the legacy mirror and
its registry entry before the first rroute run at that path. Use the
rroute idle timer once legacy checks have drained and the legacy timer
has been disabled.
