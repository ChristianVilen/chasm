"""Runs `cargo nextest run ARGS...`, but at most CHASM_TEST_SLOTS (default 3)
such runs at once on the machine, across every checkout and worktree.

The tests are built first, outside any slot; then the run waits for a free
slot and holds it while the tests run. A slot is an flock on a file in
CHASM_TEST_SLOT_DIR (default ~/.cache/chasm/test-slots), so it is freed when
this process exits, however it exits. CHASM_TEST_SLOTS=0 runs without one.

Tests of many runs at once flake on timing and run slower in total than the
same runs queued, so parallel agents share the slots rather than the CPU. A
run that starts while other slots are held also gets only its share of two
tests for each core, unless the caller chose how many tests run at once.

Builds go to target/test, or to target/test-app when a GPUI crate is selected,
as every check's do, so a run on one package and the checks reuse each other's
work. Cargo locks the directory it builds in: with two, the app's tests build
beside the others. CARGO_TARGET_DIR or `--target-dir` names another directory.

Selected packages are built together with chasm-check-features, so that every
selection builds their dependencies with the same features and reuses what the
others built; see that crate's Cargo.toml.

The build step also builds, into the same target directory, the workspace
binaries that the selected packages' tests spawn: the fixtures of
.config/nextest.toml's setup scripts. Each is copied to a path
named by its content, which the run gets in the fixture's variable, so the
tests never start a binary left over from an older build.

Each run's tests have a temporary directory of their own, TMPDIR, removed
when the run ends: tests that are killed leave theirs in it. A run that is
killed itself leaves it to the next run on the machine.

On GitHub Actions each run's JUnit report, which the `ci` profile writes, is
kept for scripts/flaky-tests, which a later step of the job runs.
"""

import fcntl
import hashlib
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
from contextlib import contextmanager
from pathlib import Path

POLL_SECONDS = 0.5
ROOT = Path(__file__).resolve().parent.parent
FIXTURE_SCRIPT = "scripts/build-test-fixture"
# Tests bind sockets below it, whose paths have to stay short.
TMP_ROOT = Path("/tmp")
TMP_PREFIX = "chasm-test-"
FEATURES_PACKAGE = "chasm-check-features"
# The programs of the agents Chasm runs. Tests bring their own.
AGENTS = {"claude", "codex", "agy", "pi", "opencode"}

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


def option_values(args: list[str], names: set[str]) -> list[str]:
    """The values `args` gives the options `names` (`-p X`, `-pX`, `--package=X`)."""
    values = []
    it = iter(args)
    for arg in it:
        if arg == "--":
            break
        name, eq, value = arg.partition("=")
        if arg in names:
            values.append(next(it, ""))
        elif eq and name in names:
            values.append(value)
        elif any(len(n) == 2 and arg.startswith(n) and len(arg) > 2 for n in names):
            values.append(arg[2:])
    return values


def selected(args: list[str]) -> set[str]:
    """The packages `args` selects by name."""
    before_dashdash = args[: args.index("--")] if "--" in args else args
    return set(option_values(before_dashdash, {"-p", "--package"}))


def gpui_packages() -> set[str]:
    return set((ROOT / "scripts/lib/gpui-packages").read_text().split())


def with_shared_features(args: list[str]) -> list[str]:
    """`args`, selecting chasm-check-features too if they select packages, none
    of them a GPUI crate, which build with other features."""
    packages = selected(args)
    if not packages or packages & (gpui_packages() | {FEATURES_PACKAGE}):
        return args
    return ["-p", FEATURES_PACKAGE, *args]


def fixtures(args: list[str]) -> dict[str, tuple[str, str]]:
    """The fixtures the selected packages' tests use, as variable: (package,
    binary). Every fixture when no package is selected."""
    config = tomllib.loads((ROOT / ".config/nextest.toml").read_text())
    scripts = {}
    for name, script in config.get("script", {}).items():
        command = shlex.split(script.get("command", ""))
        if command[:1] == [FIXTURE_SCRIPT] and len(command) == 4:
            scripts[name] = command[1:]
    packages = set(option_values(args, {"-p", "--package"}))
    if not packages or "--workspace" in args or "--all" in args:
        wanted = set(scripts)
    else:
        wanted = set()
        rules = config.get("profile", {}).get("default", {}).get("scripts", [])
        for rule in rules:
            if packages & set(re.findall(r"package\(([^)]+)\)", rule.get("filter", ""))):
                setup = rule.get("setup", [])
                wanted.update([setup] if isinstance(setup, str) else setup)
    return {
        var: (package, binary)
        for name, (package, binary, var) in scripts.items()
        if name in wanted
    }


def build_fixtures(args: list[str]) -> int:
    """Builds the fixtures `args` needs into its target directory and sets
    their variables to content-named copies, unless the caller set them."""
    wanted = {
        var: fixture
        for var, fixture in fixtures(args).items()
        if not os.environ.get(var)
    }
    if not wanted:
        return 0
    if "--release" in args or "-r" in args:
        # Tests then build with a release profile; the setup scripts build
        # the fixtures in their own target directory.
        return 0
    default_target = os.environ["CARGO_TARGET_DIR"]
    target_dir = Path((option_values(args, {"--target-dir"}) or [default_target])[-1])
    # The profile the tests build with, so the fixtures share their build.
    profile = (option_values(args, {"--cargo-profile"}) or ["test"])[-1]
    cmd = ["cargo", "build", "--message-format=json-render-diagnostics"]
    cmd += ["--profile", profile, "--target-dir", str(target_dir)]
    for value in option_values(args, {"--build-jobs"})[-1:]:
        cmd += ["-j", value]
    for value in option_values(args, {"--config"}):
        cmd += ["--config", value]
    for flag in ("--locked", "--frozen", "--offline"):
        if flag in args:
            cmd.append(flag)
    cmd += ["-p", FEATURES_PACKAGE]
    for package, binary in sorted(set(wanted.values())):
        cmd += ["-p", package, "--bin", binary]
    status, output = run(cmd, capture=True)
    if status != 0:
        return status
    executables = {}
    for line in output.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message.get("executable"):
            executables[message["target"]["name"]] = Path(message["executable"])
    for var, (_, binary) in wanted.items():
        os.environ[var] = str(stable_copy(executables[binary], target_dir / "fixtures"))
    return 0


def stable_copy(exe: Path, dir: Path) -> Path:
    """A copy of `exe` in `dir` named by its content, and prunes older copies.

    A later build re-links `exe` while tests of this run may still be
    starting it, so they run the copy. Hashing the copy names the bytes
    copied even if `exe` is re-linked meanwhile. An existing copy is kept,
    as macOS checks each new executable on its first run. The copy is an
    APFS clone where it can be, so it takes no space while `exe` lives.
    """
    dir = dir.resolve()
    dir.mkdir(parents=True, exist_ok=True)
    tmp = dir / f".{exe.name}.{os.getpid()}"
    try:
        for _ in range(50):
            # A concurrent build may have removed `exe` to re-link it.
            if (
                subprocess.run(["cp", "-c", exe, tmp], stderr=subprocess.DEVNULL).returncode == 0
                or subprocess.run(["cp", exe, tmp], stderr=subprocess.DEVNULL).returncode == 0
            ):
                break
            time.sleep(0.1)
        else:
            raise FileNotFoundError(f"cannot copy {exe}")
        digest = hashlib.sha256(tmp.read_bytes()).hexdigest()[:16]
        path = dir / f"{exe.name}-{digest}"
        tmp.chmod(0o755)
        try:
            os.link(tmp, path)
        except FileExistsError:
            # Marked used in its access time: macOS assesses an executable
            # again once its modification time changes.
            os.utime(path, ns=(time.time_ns(), path.stat().st_mtime_ns))
    finally:
        tmp.unlink(missing_ok=True)
    prune(dir, exe.name)
    return path


def prune(dir: Path, name: str, keep: int = 3, min_age: float = 3600) -> None:
    """Removes the copies of `name` in `dir` beyond the `keep` most recently
    used, unless used within `min_age` seconds, when a run may still start
    them."""
    copies = []
    for path in dir.glob(f"{name}-*"):
        try:
            stat = path.stat()
            copies.append((max(stat.st_atime, stat.st_mtime), path))
        except FileNotFoundError:
            pass
    now = time.time()
    for used, path in sorted(copies, reverse=True)[keep:]:
        if now - used > min_age:
            path.unlink(missing_ok=True)


def pin_build_id() -> None:
    """Pins chasm-build's build ID and sequence, unless the caller set them.

    Unpinned, they hash every crate's sources and the build's time, so an
    edit to any crate rebuilds every crate that depends on chasm-build (the
    shim, chasmd, chasm and their tests) and misses the build cache shared
    with other checkouts. Tests only compare the IDs of binaries from one
    build, which agree either way. The sequence must stay above 0: tests
    send 0 as an older build's.
    """
    for var, value in (("CHASM_BUILD_ID", "check"), ("CHASM_BUILD_SEQ", "1")):
        if not os.environ.get(var):
            os.environ[var] = value


def cacheable_pkg_config() -> None:
    """Uses scripts/lib/bin/chasm-pkg-config on Linux; it says why."""
    if sys.platform == "linux":
        os.environ["PATH"] = f"{ROOT / 'scripts/lib/bin'}:{os.environ['PATH']}"
        os.environ["PKG_CONFIG"] = "chasm-pkg-config"


def spoil_freed_memory() -> None:
    """Has glibc overwrite memory as it is freed, so that a test that uses it
    afterwards fails here too, as it does on macOS."""
    # Its cache of small blocks for each thread leaves them as they were.
    os.environ.setdefault(
        "GLIBC_TUNABLES", "glibc.malloc.perturb=165:glibc.malloc.tcache_count=0"
    )


def without_agents(path: str, dir: Path) -> str:
    """`path` without the agents installed on this machine, which tests would
    find here but not on another. A directory with one is replaced by one of
    links in `dir` to everything else in it."""
    kept = []
    for at, entry in enumerate(path.split(os.pathsep)):
        try:
            names = set(os.listdir(entry)) if entry else set()
        except OSError:
            names = set()
        if names & AGENTS:
            links = dir / str(at)
            links.mkdir(parents=True)
            for name in names - AGENTS:
                (links / name).symlink_to(Path(entry, name).absolute())
            entry = str(links)
        kept.append(entry)
    return os.pathsep.join(kept)


def leave_channel() -> None:
    """Drops the caller's channel. A terminal of the installed app names the
    user's own there, and tests and what they start would inherit it."""
    for var in ("CHASM_CHANNEL", "CHASM_CHANNEL_DATA_DIR", "CHASM_CHANNEL_RUNTIME_DIR"):
        os.environ.pop(var, None)


def main() -> int:
    args = with_shared_features(sys.argv[1:])
    leave_channel()
    pin_build_id()
    cacheable_pkg_config()
    # Tests run git, which must not follow this user's settings, such as a
    # global ignore file or `push.default`.
    os.environ["GIT_CONFIG_GLOBAL"] = os.devnull
    # An environment variable, so that a `--target-dir` argument still wins.
    if not os.environ.get("CARGO_TARGET_DIR"):
        name = "test-app" if selected(args) & gpui_packages() else "test"
        os.environ["CARGO_TARGET_DIR"] = str(ROOT / "target" / name)
    slots = int(os.environ.get("CHASM_TEST_SLOTS") or "3")
    before_dashdash = args[: args.index("--")] if "--" in args else args
    if {"-h", "--help", "--no-run"} & set(before_dashdash):
        os.execvp("cargo", ["cargo", "nextest", "run", *args])
    status = build_fixtures(before_dashdash)
    if status != 0:
        return status
    if slots <= 0:
        return run_tests(args)

    status = run(["cargo", "nextest", "run", "--no-run", *build_args(args)])
    if status != 0:
        return status
    held = take_slot(slots)
    try:
        return run_tests([*share_cores(args, slots), *args])
    finally:
        os.close(held)


def on_actions() -> bool:
    return os.environ.get("GITHUB_ACTIONS") == "true"


def run_tests(args: list[str]) -> int:
    """Runs the tests and, on GitHub Actions, keeps their JUnit report."""
    if on_actions():
        keep_report(before=True)
    spoil_freed_memory()
    with own_tmp() as tmp:
        path = without_agents(os.environ.get("PATH", os.defpath), Path(tmp, "path"))
        env = {**os.environ, "TMPDIR": tmp, "PATH": path}
        status = run(["cargo", "nextest", "run", *args], env=env)
    if on_actions():
        keep_report()
    return status


@contextmanager
def own_tmp():
    """A temporary directory for one run, which holds a lock on it for as long
    as it lives. Removes those of runs that no longer do."""
    for left in TMP_ROOT.glob(f"{TMP_PREFIX}*"):
        fd = lock_dir(left, wait=False)
        if fd is not None:
            remove_tree(left)
            os.close(fd)
    while True:
        path = Path(tempfile.mkdtemp(prefix=TMP_PREFIX, dir=TMP_ROOT))
        fd = lock_dir(path, wait=True)
        # Another run may have taken it for a dead one's before the lock.
        if fd is not None and path.exists():
            break
        if fd is not None:
            os.close(fd)
    try:
        yield str(path)
    finally:
        remove_tree(path)
        os.close(fd)


def lock_dir(path: Path, wait: bool) -> int | None:
    """Locks this user's directory `path`; None if it can't be."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except OSError:
        return None
    try:
        if os.fstat(fd).st_uid == os.getuid():
            fcntl.flock(fd, fcntl.LOCK_EX | (0 if wait else fcntl.LOCK_NB))
            return fd
    except BlockingIOError:
        pass
    os.close(fd)
    return None


def remove_tree(path: Path) -> None:
    """Removes `path` as far as it can. What a process that outlived its test
    still writes there is left to a later run."""
    shutil.rmtree(path, ignore_errors=True)
    if path.exists():
        # Tests make directories that can't be read or written.
        try:
            path.chmod(0o700)
            for dir, names, _ in os.walk(path):
                for name in names:
                    if not (inner := Path(dir, name)).is_symlink():
                        inner.chmod(0o700)
        except OSError:
            pass
        shutil.rmtree(path, ignore_errors=True)


def keep_report(before: bool = False) -> None:
    """Moves the JUnit report of the run that just ended to the directory
    scripts/flaky-tests reads, as the job's next run writes to the same file.
    `before` a run, removes one an earlier run left instead. Trouble here is
    only printed: the tests' own result stands."""
    try:
        report = ROOT / "target/nextest/ci/junit.xml"
        if before:
            report.unlink(missing_ok=True)
            return
        kept = Path(os.environ["RUNNER_TEMP"]) / "nextest-reports"
        kept.mkdir(parents=True, exist_ok=True)
        shutil.move(report, kept / f"{time.time_ns()}.xml")
    except Exception as e:
        print(f"nextest: no JUnit report kept: {e!r}", file=sys.stderr)


def share_cores(args: list[str], slots: int) -> list[str]:
    """`--test-threads` for this run's share among the slots held now, if
    others are held and neither `args` nor the environment says.

    The share is of twice the cores, as the slow tests mostly wait: a run of
    chasmd's tests on every core of a 32-core machine keeps 12 of them busy.
    A run gets no more than it would alone.
    """
    chosen = {"-j", "--test-threads"}
    before_dashdash = args[: args.index("--")] if "--" in args else args
    if os.environ.get("NEXTEST_TEST_THREADS") or any(
        a.split("=", 1)[0] in chosen or (a.startswith("-j") and len(a) > 2)
        for a in before_dashdash
    ):
        return []
    held = sum(1 for path in slot_paths(slots) if is_held(path))
    if held <= 1:
        return []
    cores = os.cpu_count() or 2
    return ["--test-threads", str(max(2, min(cores, 2 * cores // held)))]


def is_held(path: Path) -> bool:
    """Whether a run holds slot file `path`; this one's included."""
    try:
        fd = os.open(path, os.O_RDONLY)
    except FileNotFoundError:
        return False
    try:
        fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        return False
    except BlockingIOError:
        return True
    finally:
        os.close(fd)


def slot_paths(slots: int) -> list[Path]:
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    root = Path(os.environ.get("CHASM_TEST_SLOT_DIR") or cache / "chasm" / "test-slots")
    return [root / f"slot-{n}" for n in range(slots)]


def take_slot(slots: int) -> int:
    """Waits for one of `slots` slot files to be free and locks it."""
    paths = slot_paths(slots)
    paths[0].parent.mkdir(parents=True, exist_ok=True)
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


def run(cmd: list[str], capture: bool = False, env: dict[str, str] | None = None):
    """Runs `cmd` to its end; a signal's death as the shell reports it, and
    with `capture`, the status and `cmd`'s standard output.

    Signals reach `cmd` through the process group, from a terminal or from
    checkle, so meanwhile this process only waits for it to end, and keeps
    any slot it holds until then.
    """
    caught = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
    previous = [signal.signal(signum, lambda *_: None) for signum in caught]
    try:
        done = subprocess.run(cmd, stdout=subprocess.PIPE if capture else None, text=True, env=env)
    finally:
        for signum, handler in zip(caught, previous):
            signal.signal(signum, handler)
    status = 128 - done.returncode if done.returncode < 0 else done.returncode
    return (status, done.stdout) if capture else status


if __name__ == "__main__":
    sys.exit(main())
