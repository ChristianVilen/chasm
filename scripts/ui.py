"""One forced remote UI batch. Only the client can declare the run clean."""

import argparse
from collections import namedtuple
from contextlib import contextmanager
import fcntl
import hashlib
import json
import math
import os
from pathlib import Path
import re
import runpy
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import uuid

SCRIPTS = Path(__file__).resolve().parent
SCENARIOS = SCRIPTS / "ui_scenarios"
DEMO = SCRIPTS / "demo-app"
RUNS = Path("target/ui-runs")
SCRATCH = Path(f"/tmp/chasm-ui-{os.getuid()}")
NAME = re.compile(r"[a-z][a-z0-9_-]*")
BUILD = 600
LOCK = 180
CASE = 150
DOWN = 60
TERMINATION = (signal.SIGINT, signal.SIGHUP, signal.SIGTERM)


class Failure(Exception):
    pass


Bounds = namedtuple("Bounds", "x y width height")


class Image:
    """A capture's pixels, decoded by ImageMagick, addressed in points."""

    def __init__(self, path, scale=2):
        try:
            out = subprocess.run(["magick", f"png:{path}", "-alpha", "off", "-depth", "8",
                                  "-format", "%w %h\n", "-write", "info:-", "rgb:-"],
                                 capture_output=True, timeout=20, check=False)
        except subprocess.TimeoutExpired:
            raise Failure("timed out decoding capture") from None
        require(out.returncode == 0, "cannot decode capture")
        size, _, self.data = out.stdout.partition(b"\n")
        self.width, self.height = map(int, size.split())
        require(len(self.data) == self.width * self.height * 3, "truncated capture")
        self.scale = scale

    def pixel(self, x, y):
        """The colour at pixel (x, y)."""
        require(0 <= x < self.width and 0 <= y < self.height, "pixel outside capture")
        i = (int(y) * self.width + int(x)) * 3
        return tuple(self.data[i:i + 3])

    def at(self, x, y):
        """The colour at point (x, y)."""
        return self.pixel(x * self.scale, y * self.scale)


def near(colour, expected, tolerance=24):
    return all(abs(a - b) <= tolerance for a, b in zip(colour, expected))


def require(ok, message):
    if not ok:
        raise Failure(message)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def save(path, data):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2) + "\n")
    tmp.replace(path)


@contextmanager
def timed(results, label):
    print(f"ui: {label}", flush=True)
    step = dict(step=label, ok=False)
    results.append(step)
    start = time.monotonic()
    try:
        yield
        step["ok"] = True
    finally:
        step["seconds"] = round(time.monotonic() - start, 3)


def stop_group(proc):
    if proc.poll() is None:
        os.killpg(proc.pid, signal.SIGKILL)
        proc.wait(timeout=5)


def command(argv, timeout, *, private=False, tmpdir=None, unless=None):
    """Runs `argv`. With `unless`, a failure whose error output has it
    returns None."""
    # Never include demo output, typed keys or environment in failure reports.
    with subprocess.Popen(argv, start_new_session=True,
                          env=dict(os.environ, TMPDIR=str(tmpdir)) if tmpdir else None,
                          stdout=subprocess.PIPE if private else None,
                          stderr=subprocess.PIPE if unless else
                          subprocess.DEVNULL if private else None) as proc:
        try:
            stdout, stderr = proc.communicate(timeout=timeout)
        except BaseException as error:
            stop_group(proc)
            if isinstance(error, subprocess.TimeoutExpired):
                raise Failure(f"{argv[0]} timed out after {timeout}s") from None
            raise
        if unless and proc.returncode != 0 and unless in stderr.decode(errors="replace"):
            return None
        require(proc.returncode == 0, f"{argv[0]} exited {proc.returncode}")
        if private:
            return stdout.decode().strip()


class UI:
    def __init__(self, state, steps):
        self.state = state
        self.steps = steps
        self.shots = {}

    def step(self, label):
        return timed(self.steps, label)

    def check(self, condition, message):
        require(condition, message)

    def demo(self, action, *args):
        require(action in ("front", "scene", "undo-scene", "keys", "move", "click", "scroll",
                           "wait-id", "click-id", "opened", "browser", "page", "drag", "release",
                           "back"),
                "unsupported demo command")
        # Deltas may be negative, so scroll's come after --, as page's command does.
        page = ("--", "--size", "--theme", "--expect", "--expect-gone", "--gone", "--limit")
        allowed = {"front": ("--size",), "scroll": ("--",), "page": page}.get(action, ())
        require(not any(str(arg).startswith("--") and arg not in allowed for arg in args),
                "unsupported demo option")
        if action in ("wait-id", "click-id"):
            require(len(args) == 1 and re.fullmatch(r"[a-zA-Z0-9_-]+", args[0]),
                    "expected one target ID")
        target = f" {args[0]}" if action in ("wait-id", "click-id") else ""
        with self.step(action + target):
            return command([DEMO, action, "--state", self.state, *map(str, args)],
                           20, private=True)

    def chasm(self, session, path, *args):
        """Starts `chasm args` in `path` of the fixture, as the agent of
        `session` or, with "none", outside any."""
        return subprocess.Popen([DEMO, "cli", "--state", self.state, session, path, "--", *args],
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, start_new_session=True)

    def chasm_out(self, session, path, *args):
        """What it prints, once it ends well."""
        with self.step(f"chasm {args[0]}"):
            proc = self.chasm(session, path, *args)
            try:
                out, _ = proc.communicate(timeout=40)
            except BaseException:
                stop_group(proc)
                raise
            require(proc.returncode == 0, f"chasm {args[0]} exited {proc.returncode}")
            return out.decode()

    near = staticmethod(near)

    def image(self, path, scale=1):
        """The pixels of PNG `path`, at `scale` pixels per point."""
        return Image(path, scale)

    def reach(self, target, timeout):
        """Waits up to `timeout` seconds for a painted target, for one that
        takes longer than wait_id allows, and returns its bounds."""
        with self.step(f"reach {target}"):
            deadline = time.monotonic() + timeout
            while True:
                try:
                    reply = command([DEMO, "wait-id", "--state", self.state, target],
                                    20, private=True)
                    return self.bounds(reply)
                except Failure:
                    if time.monotonic() > deadline:
                        raise

    def absent(self, target, timeout=0):
        """Waits up to `timeout` seconds until no painted target has this
        ID, nor gets it soon. The app must answer that it has none."""
        with self.step(f"absent {target}"):
            deadline = time.monotonic() + timeout
            while command([DEMO, "wait-id", "--state", self.state, target], 20,
                          private=True, unless="timed out waiting for target") is not None:
                require(time.monotonic() < deadline, f"{target} still shows")
                time.sleep(0.2)

    def wait_id(self, target):
        """Waits for a painted target and returns its bounds in points."""
        return self.bounds(self.demo("wait-id", target))

    @staticmethod
    def bounds(reply):
        try:
            fields = dict(f.split("=", 1) for f in reply.split())
            bounds = Bounds(*(float(fields[k]) for k in Bounds._fields))
        except (KeyError, ValueError):
            bounds = None
        require(bounds and len(fields) == len(reply.split()) == 4
                and all(math.isfinite(v) for v in bounds) and bounds.width > 0
                and bounds.height > 0, "malformed target bounds")
        return bounds

    def page_shot(self, name, session, *args):
        """Keeps what `chasm browser screenshot` takes of the page beside
        `session` as a shot, and returns it at one pixel to the point."""
        require(NAME.fullmatch(name) and f"{name}.png" not in self.shots,
                "invalid or repeated shot")
        path = self.state.parent / f"{name}.png"
        self.demo("page", session, "--", "screenshot", path, *args)
        self.shots[path.name] = digest(path)
        return Image(path, 1)

    def shot(self, name, until=None, timeout=5):
        """Captures the window. With `until`, captures again until it
        holds for the decoded image, which it returns."""
        require(NAME.fullmatch(name) and f"{name}.png" not in self.shots,
                "invalid or repeated shot")
        with self.step(f"shot {name}"):
            path = self.state.parent / f"{name}.png"
            deadline = time.monotonic() + timeout
            while True:
                result = command([DEMO, "shot", "--state", self.state, path], 20,
                                 private=True, tmpdir=self.state.parent)
                require(result == f"{path} 2720x1720", "unexpected screenshot dimensions")
                image = Image(path) if until else None
                if not until or until(image):
                    break
                require(time.monotonic() < deadline, f"shot {name} never showed what it expects")
                time.sleep(0.2)
            self.shots[path.name] = digest(path)
            return image


def teardown(state, *, partial):
    from demo_linux import RUNTIME, channel, processes

    name = channel(state)
    runtime = RUNTIME / name
    try:
        command([DEMO, "down", "--state", state], DOWN, private=True)
    except Failure:
        # A failed up may roll itself back or exit before claiming the directory.
        if not partial or runtime.exists() or (state.exists() and any(state.iterdir())):
            raise
        if state.exists():
            state.rmdir()
    require(not state.exists() and not runtime.exists() and not list(processes(state, name)),
            "incomplete demo teardown")
    # Also catch orphaned terminals whose shim is already gone.
    field = f"CHASM_CHANNEL={name}".encode()
    for proc in Path("/proc").glob("[0-9]*"):
        try:
            if proc.stat().st_uid == os.getuid():
                require(field not in (proc / "environ").read_bytes().split(b"\0"),
                        "channel process survived demo down")
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue


@contextmanager
def uninterrupted():
    previous = signal.pthread_sigmask(signal.SIG_BLOCK, TERMINATION)
    try:
        yield
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, previous)


def exercise(ui, module):
    module = runpy.run_path(str(SCENARIOS / f"{module}.py"))
    # The demo a scenario drives, unless it names one.
    demo = module.get("DEMO", ["--scenario", "showcase", "--clock", "frozen", "--paused"])
    launcher = None
    ready = False
    with tempfile.TemporaryFile(dir=ui.state.parent) as log:
        signal.alarm(CASE)
        try:
            with ui.step("up"):
                launcher = subprocess.Popen(
                    [DEMO, "up", "--state", ui.state, "--control", "--foreground", "--no-build",
                     "--binaries", str(Path.cwd() / "target/debug"), *demo],
                    start_new_session=True, stdout=log, stderr=subprocess.STDOUT)
                deadline = time.monotonic() + 60
                while b"chasm-app: ready on channel" not in os.pread(log.fileno(), 1048576, 0):
                    require(launcher.poll() is None, "demo exited before ready")
                    require(time.monotonic() < deadline, "demo startup timed out")
                    time.sleep(0.1)
                ready = True
            frame = ui.demo("front", "--size", "1360x860")
            require("frame=1360x860" in frame and "visible=false" in frame,
                    "expected hidden 1360x860 demo")
            module["run"](ui)
            require(ui.shots, "scenario took no screenshots")
            with ui.step("scan"):
                command([DEMO, "scan", "--state", ui.state], 30,
                        private=True, tmpdir=ui.state.parent)
                require(launcher.poll() is None, "demo exited during scenario")
        finally:
            signal.alarm(0)
            failed = sys.exc_info()[0] is not None
            with uninterrupted(), ui.step("down"):
                if launcher and not ready:
                    stop_group(launcher)
                try:
                    teardown(ui.state, partial=not ready)
                    if launcher and ready:
                        try:
                            status = launcher.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            if not failed:
                                raise Failure("demo did not exit after down") from None
                        else:
                            require(failed or status == 0, "demo exited abnormally")
                finally:
                    if launcher:
                        stop_group(launcher)


def interrupt(signum, frame):
    raise Failure("scenario deadline exceeded" if signum == signal.SIGALRM else "interrupted")


@contextmanager
def staging(runs, steps):
    # The GPU lock gives this checkout one writer. Never sweep arbitrary
    # temporary directories or previously published runs after a disconnect.
    from demo_linux import private

    stage = runs / ".staging"
    if stage.is_symlink() or stage.exists():
        with uninterrupted(), timed(steps, "recover interrupted staging"):
            private(stage)
            shutil.rmtree(stage)
    stage.mkdir(mode=0o700)
    try:
        yield stage
    finally:
        with uninterrupted():
            if stage.exists():
                shutil.rmtree(stage)


def refuse_redirected(runs):
    """Fails if `runs`, where staging is deleted and captures are published,
    is led out of this checkout. Only `target` itself may be a link, as the
    worker's build cache makes it, and only to a directory that is this
    user's alone to write."""
    target = runs.absolute().parent
    ok = not runs.is_symlink() and target.parent.resolve() == target.parent
    if ok and target.is_symlink():
        try:
            info = target.stat()
        except OSError:
            ok = False
        else:
            ok = (stat.S_ISDIR(info.st_mode) and info.st_uid == os.getuid()
                  and not info.st_mode & 0o022)
    require(ok, "redirected UI runs directory")


def worker(out, cases):
    require(sys.platform == "linux" and os.getenv("RROUTE_SIDE") == "remote",
            "worker requires remote Linux")
    sys.path.insert(0, str(SCRIPTS))
    from demo_linux import private

    for key in ("DISPLAY", "WAYLAND_DISPLAY", "CHASM_SESSION", "CHASM_CHANNEL", "CHASM_DEMO_VISIBLE"):
        os.environ.pop(key, None)
    signal.signal(signal.SIGALRM, interrupt)
    os.environ["CARGO_TARGET_DIR"] = str(Path.cwd() / "target")
    refuse_redirected(out.parent)
    out.parent.mkdir(parents=True, exist_ok=True)
    require(not out.exists(), "run already exists")
    steps = []
    report = dict(id=out.name, ok=False, steps=steps, cases={})
    try:
        for packages in (["-p", "chasm", "-p", "chasm-daemon", "-p", "chasm-shim", "-p", "chasm-fake"],
                         ["-p", "chasm-app", "--features", "demo-capture"]):
            with timed(steps, f"build {packages[1]}"):
                command(["cargo", "build", "--quiet", "--locked", *packages], BUILD)
        SCRATCH.mkdir(mode=0o700, exist_ok=True)
        private(SCRATCH)
        with (SCRATCH / "gpu.lock").open("a") as lock:
            with timed(steps, "GPU lock"):
                end = time.monotonic() + LOCK
                while True:
                    try:
                        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        break
                    except BlockingIOError:
                        require(time.monotonic() < end, "GPU lock timed out")
                        time.sleep(0.2)
            # A disconnected route can kill the entire process tree without traps.
            checkout = SCRATCH / hashlib.sha256(os.fsencode(Path.cwd())).hexdigest()
            checkout.mkdir(mode=0o700, exist_ok=True)
            private(checkout)
            for stale in checkout.glob("run-*"):
                with uninterrupted(), timed(steps, "recover interrupted demo"):
                    teardown(stale / "state", partial=True)
                    shutil.rmtree(stale)
            # rroute pulls even on a failed command. Keep incomplete batches
            # outside the pull directory until every scan and down has passed.
            with staging(out.parent, steps) as stage:
                capture_cases(checkout, cases, stage, report)
                try:
                    save(stage / "worker.json", dict(report, ok=True))
                    stage.rename(out)
                except BaseException:
                    report["failure"] = "publish"
                    raise
    except BaseException:
        with uninterrupted():
            out.mkdir(mode=0o700, exist_ok=True)
            save(out / "worker.json", report)
        raise


def capture_cases(checkout, cases, stage, report):
    from demo_linux import RUNTIME, channel

    steps = report["steps"]
    for case, module in cases.items():
        with timed(steps, case):
            scratch = Path(tempfile.mkdtemp(dir=checkout, prefix="run-"))
            ui = UI(scratch / "state", steps)
            ui.state.mkdir(mode=0o700)
            try:
                exercise(ui, module)
                dest = stage / case
                dest.mkdir()
                for shot in ui.shots:
                    shutil.copyfile(scratch / shot, dest / shot)
            finally:
                if not ui.state.exists() and not (RUNTIME / channel(ui.state)).exists():
                    shutil.rmtree(scratch)
            report["cases"][case] = ui.shots


def verify(out, cases):
    report = json.loads((out / "worker.json").read_text())
    require(report["id"] == out.name and report["ok"] is True and
            report["cases"].keys() == cases.keys(), "wrong or incomplete worker report")
    steps = report["steps"]
    require(all(s["ok"] is True and s["seconds"] >= 0 for s in steps) and
            all(sum(s["step"] == label for s in steps) >= len(cases)
                for label in ("up", "scan", "down")),
            "missing or failed worker steps")
    expected = {"worker.json", *cases}
    for case, module in cases.items():
        shots = report["cases"][case]
        require(shots and (module != "showcase" or set(shots) == {
            "overview.png", "approval.png", "diff-review.png", "focus-mode.png",
            "palette.png", "history.png"}), f"incomplete captures for {case}")
        for name, checksum in shots.items():
            require(name.endswith(".png") and NAME.fullmatch(name[:-4]), "invalid shot name")
            path = out / case / name
            require(digest(path) == checksum, f"damaged capture {case}/{name}")
            expected.add(f"{case}/{name}")
    require({str(p.relative_to(out)) for p in out.rglob("*")} == expected,
            "unexpected run artifacts")


def client(out, cases, args):
    require(not os.getenv("RROUTE_SIDE"), "launch ui from the client checkout")
    os.environ["RROUTE"] = "1"
    out.mkdir(parents=True)
    print(f"ui: {out}", flush=True)
    steps = []
    result = dict(id=out.name, ok=False, steps=steps)
    try:
        with timed(steps, "route and pull"):
            command(["scripts/route-check", "exec", "--exclude", "history", "--pull",
                     f"{out}/", "--", "python3", "-I", "scripts/ui.py", "--worker",
                     out.name, *args], 2 * BUILD + LOCK + 180 + len(cases) * (CASE + DOWN + 10))
        with timed(steps, "verify pull"):
            verify(out, cases)
        with timed(steps, "Vision"):
            command([DEMO, "scan-shots", out], 90 + 30 * len(cases))
        result["ok"] = True
    finally:
        save(out / "results.json", result)


def main():
    modules = sorted(p.stem for p in SCENARIOS.glob("*.py") if NAME.fullmatch(p.stem))
    parser = argparse.ArgumentParser()
    parser.add_argument("--scenario", choices=modules)
    parser.add_argument("--repeat", type=int, default=1, choices=range(1, 11))
    parser.add_argument("--worker", help=argparse.SUPPRESS)
    args = parser.parse_args()
    require("showcase" in modules, "missing showcase module")
    selected = [args.scenario] if args.scenario else modules
    cases = {f"{i:02}-{name}": name for i in range(1, args.repeat + 1) for name in selected}
    os.umask(0o077)
    for sig in TERMINATION:
        signal.signal(sig, interrupt)
    if args.worker is None:
        client(RUNS / uuid.uuid4().hex, cases, sys.argv[1:])
    else:
        require(re.fullmatch("[0-9a-f]{32}", args.worker), "invalid run ID")
        worker(RUNS / args.worker, cases)


if __name__ == "__main__":
    try:
        main()
    except (Failure, OSError, ValueError, KeyError) as error:
        sys.exit(f"ui: {error}")
