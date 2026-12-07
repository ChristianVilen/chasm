"""Runs `cargo nextest run ARGS...`, but at most CHASM_TEST_SLOTS (default 3)
such runs at once on the machine, across every checkout and worktree.

The tests are built first, outside any slot; then the run waits for a free
slot and holds it while the tests run. A slot is an flock on a file in
CHASM_TEST_SLOT_DIR (default ~/.cache/chasm/test-slots), so it is freed when
this process exits, however it exits. CHASM_TEST_SLOTS=0 runs without one.

Tests of many runs at once flake on timing and run slower in total than the
same runs queued, so parallel agents share the slots rather than the CPU.
"""

import fcntl
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

POLL_SECONDS = 0.5

# The options of `nextest run` that choose what is built, which the build
# step passes on; the second set takes a value. The build step only saves
# the run from building inside its slot, so an option missing here costs
# that saving, never the run's correctness.
BUILD_FLAGS = {
    "--lib", "--bins", "--examples", "--tests", "--benches", "--all-targets",
    "--workspace", "--all", "--release", "-r", "--all-features",
    "--no-default-features", "--locked", "--frozen", "--offline",
    "--ignore-rust-version", "--cargo-quiet", "--cargo-verbose",
}
BUILD_OPTIONS = {
    "-p", "--package", "--bin", "--example", "--test", "--bench", "--exclude",
    "-F", "--features", "--target", "--target-dir", "--build-jobs",
    "--cargo-profile", "--manifest-path", "--config", "-Z",
}


def build_args(args: list[str]) -> list[str]:
    """The options of `args` that choose what is built."""
    kept = []
    it = iter(args)
    for arg in it:
        if arg == "--":
            break
        name = arg.split("=", 1)[0]
        if arg in BUILD_FLAGS:
            kept.append(arg)
        elif arg in BUILD_OPTIONS:
            kept += [arg, next(it, "")]
        elif name in BUILD_OPTIONS or arg[:2] in {"-p", "-F", "-Z"}:
            kept.append(arg)
    return kept


def main() -> int:
    args = sys.argv[1:]
    slots = int(os.environ.get("CHASM_TEST_SLOTS") or "3")
    before_dashdash = args[: args.index("--")] if "--" in args else args
    if slots <= 0 or {"-h", "--help", "--no-run"} & set(before_dashdash):
        os.execvp("cargo", ["cargo", "nextest", "run", *args])

    status = run(["cargo", "nextest", "run", "--no-run", *build_args(args)])
    if status != 0:
        return status
    held = take_slot(slots)
    try:
        return run(["cargo", "nextest", "run", *args])
    finally:
        os.close(held)


def take_slot(slots: int) -> int:
    """Waits for one of `slots` slot files to be free and locks it."""
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    root = Path(os.environ.get("CHASM_TEST_SLOT_DIR") or cache / "chasm" / "test-slots")
    root.mkdir(parents=True, exist_ok=True)
    paths = [root / f"slot-{n}" for n in range(slots)]
    started = time.monotonic()
    said = False
    while True:
        for path in paths:
            fd = os.open(path, os.O_RDWR | os.O_CREAT, 0o644)
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                os.close(fd)
                continue
            os.ftruncate(fd, 0)
            os.write(fd, f"{os.getpid()} {os.getcwd()}\n".encode())
            if said:
                waited = time.monotonic() - started
                print(f"nextest: got a test slot after {waited:.0f}s", file=sys.stderr)
            return fd
        if not said:
            holders = ", ".join(holder(p) for p in paths)
            print(
                f"nextest: waiting for one of {slots} test slots, held by: {holders}",
                file=sys.stderr,
                flush=True,
            )
            said = True
        time.sleep(POLL_SECONDS)


def holder(path: Path) -> str:
    try:
        pid, _, cwd = path.read_text().strip().partition(" ")
    except OSError:
        return "?"
    return f"{Path(cwd).name} ({pid})" if pid else "?"


def run(cmd: list[str]) -> int:
    """Runs `cmd` to its end; a signal's death as the shell reports it.

    Signals reach `cmd` through the process group, from a terminal or from
    checkle, so meanwhile this process only waits for it to end, and keeps
    any slot it holds until then.
    """
    caught = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
    previous = [signal.signal(signum, lambda *_: None) for signum in caught]
    try:
        status = subprocess.run(cmd).returncode
    finally:
        for signum, handler in zip(caught, previous):
            signal.signal(signum, handler)
    return 128 - status if status < 0 else status


if __name__ == "__main__":
    sys.exit(main())
