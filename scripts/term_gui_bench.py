"""Measures chasm-app's terminal panes in the window; see --help.

    scripts/term-gui-bench run OUT [--no-build] [--bin DIR] [--quick]

Runs chasm-app (perf profile, `dev-control`) on a disposable channel with one
git repository and terminals running a load script it commands through
files, with `CHASM_TERMINAL_TRACE=1` (the terminal element's timing lines)
and `GPUI_MEASUREMENTS=1` (GPUI's frame durations). The window floats in the
screen's corner without the keyboard, and `CHASM_DEV_UNTHROTTLED=1` lets it
draw at the display's rate as an active window would. Writes OUT/gui.json
and prints a summary.

Scenarios:
- latency: `type` sends keys 97 ms apart to a terminal echoing them in raw
  mode; key-to-paint is from the pane's key handler to the start of the
  first paint showing a revision past the one the key saw.
- flood: `cat` of a 10 MB dense workload and of 100 MB of text in a visible
  pane, from the command to the paint showing its end marker.
- fullscreen: an htop-like full-screen redraw at 120 Hz for 5 s.
- scrollback: 10,000 lines, then scrolling through them at 120 events/s.
- pinned: scrolled back while the terminal floods.
- resize: resizing the window during a flood.
- tui-unicode: a btop-like screen of box drawing, block elements and
  braille at 120 Hz, in one pane and then in a second one.
- region-scroll: a line scrolled into a scrolling region per frame.
- visited-hidden: two terminals shown before redraw at 120 Hz while a
  third is shown.
- splits: four panes, one flooding, then all four flooding.
- memory: app RSS before and after the scrollback scenario.

Then it checks what doesn't depend on the machine's speed, and exits 1 if
any check fails:
- pinned: scrolled back above the live screen, output paints nothing.
- splits: with one pane busy, only that pane paints repeatedly.
- latency: every key's echo is painted.
- visited-hidden: hidden terminals take no updates on the main thread.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench  # noqa: E402
from bench import App, Env, frame_stats, pct, proc_stats  # noqa: E402

ROOT = bench.ROOT
SIZE = (1000, 700)
# The middle of the pane right of the sidebar, in window points.
PANE = (620, 380)
TRACE = re.compile(r"^chasm-term: (\w+) t=(\d+) view=(\S+) (.*)$")

LOAD = r'''
import os, sys, time, tty, termios
ctl, name, scripts = sys.argv[1], sys.argv[2], sys.argv[3]
sys.path.insert(0, scripts)
import term_workloads as w
import random
if name == "auto":
    # A shell opened by a split: the first free slot.
    n = 0
    while True:
        try:
            os.close(os.open(os.path.join(ctl, f"s{n}.slot"), os.O_CREAT | os.O_EXCL))
            break
        except FileExistsError:
            n += 1
    name = f"s{n}"
with open(os.path.join(ctl, name + ".pid"), "w") as f:
    f.write(str(os.getppid()))
cmd_path = os.path.join(ctl, name + ".cmd")
out = sys.stdout.buffer
print(f"{name}: ready", flush=True)
shim = os.getppid()
while True:
    if os.getppid() != shim:
        sys.exit(0)
    if not os.path.exists(cmd_path):
        time.sleep(0.005)
        continue
    with open(cmd_path) as f:
        cmd = f.read().split()
    os.remove(cmd_path)
    tag = cmd[-1]
    if cmd[0] == "cat":
        with open(cmd[1], "rb") as f:
            data = f.read()
        out.write(data)
        out.write(f"\x1b[0m\r\nEND-{tag}".encode())
        out.flush()
    elif cmd[0] in ("fps", "tui", "region"):
        rate, secs = float(cmd[1]), float(cmd[2])
        cols, rows = os.get_terminal_size()
        rng = random.Random(1)
        frame = {
            "fps": lambda i: w.fullscreen_frame(rng, i, cols, rows),
            "tui": lambda i: w.tui_frame(rng, i, cols, rows),
            "region": lambda i: w.region_step(i, cols, rows),
        }[cmd[0]]
        out.write(b"\x1b[?1049h\x1b[?25l")
        t0 = time.perf_counter()
        i = 0
        while time.perf_counter() - t0 < secs:
            out.write(frame(i).encode())
            out.flush()
            i += 1
            time.sleep(max(0, t0 + i / rate - time.perf_counter()))
        out.write(f"\x1b[r\x1b[?25h\x1b[?1049l\r\nEND-{tag} frames={i}".encode())
        out.flush()
    elif cmd[0] == "lines":
        n = int(cmd[1])
        out.write("".join(f"{i:07d} scrollback line {i} of {n}\r\n" for i in range(n)).encode())
        out.write(f"END-{tag}".encode())
        out.flush()
    elif cmd[0] == "echo":
        n = int(cmd[1])
        fd = sys.stdin.fileno()
        saved = termios.tcgetattr(fd)
        tty.setraw(fd)
        out.write(b"\x1b[2J\x1b[H")
        out.flush()
        for _ in range(n):
            out.write(os.read(fd, 1))
            out.flush()
        termios.tcsetattr(fd, termios.TCSANOW, saved)
        out.write(f"\r\nEND-{tag}".encode())
        out.flush()
    with open(os.path.join(ctl, f"{name}.{tag}.done"), "w"):
        pass
'''


# chasmd's shell: commands run through sh, a new shell is a load script.
SHELL = '''#!/bin/sh
if [ "$1" = "-c" ]; then exec /bin/sh -c "$2"; fi
exec {cmd} auto {scripts}
'''


def log(msg: str) -> None:
    print(f"term-gui-bench: {msg}", file=sys.stderr, flush=True)


class Trace:
    """The app's `chasm-term:` lines, parsed."""

    def __init__(self, app: App):
        self.app = app

    def since(self, index: int) -> list[dict]:
        with self.app.cond:
            lines = self.app.lines[index:]
        out = []
        for t_wall, line in lines:
            m = TRACE.match(line)
            if not m:
                continue
            rec = {"event": m.group(1), "t": int(m.group(2)) / 1000, "view": m.group(3),
                   "wall": t_wall}
            for field in m.group(4).split():
                k, _, v = field.partition("=")
                rec[k] = int(v) if v.isdigit() else v
            out.append(rec)
        return out


class Bench:
    def __init__(self, out: Path, bin_dir: Path | None, quick: bool):
        self.out = out
        self.quick = quick
        self.state = Path(tempfile.mkdtemp(prefix="term-gui-bench-"))
        self.env = Env(self.state, "perf")
        if bin_dir:
            self.env.bin = bin_dir
        self.ctl = self.state / "ctl"
        self.ctl.mkdir()
        self.work = out / "work"
        self.app: App | None = None
        self.trace: Trace | None = None
        self.results: dict = {}
        self.seq = 0

    # Setup

    def setup(self) -> None:
        repo = self.state / "repo"
        subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True)
        subprocess.run(["git", "-C", str(repo), "-c", "user.name=b",
                        "-c", "user.email=b@example.invalid", "commit", "-q",
                        "--allow-empty", "-m", "init"], check=True)
        py = shutil.which("python3") or sys.executable
        shell = self.state / "shell"
        self.load_cmd = f"{py} -I {self.state / 'load.py'} {self.ctl}"
        shell.write_text(SHELL.format(cmd=self.load_cmd, scripts=ROOT / "scripts"))
        shell.chmod(0o755)
        config = self.state / "config.yaml"
        config.write_text(f"terminal:\n  shell: '{shell}'\n")
        self.env.env.update(CHASM_CONFIG=str(config))
        (self.state / "load.py").write_text(LOAD)
        self.env.chasm("ctl", "start")
        out = self.env.chasm("ctl", "project", "add", str(repo))
        self.worktree = dict(l.split("=", 1) for l in out.splitlines())["worktree"]
        self.terms = [self.terminal(f"t{k}") for k in range(4)]

    def terminal(self, name: str) -> dict:
        cmd = f"exec {self.load_cmd} {name} {ROOT / 'scripts'}"
        info = json.loads(self.env.chasm("terminal", "create", "--command", cmd, "--name", name,
                                        "--worktree", self.worktree, "--json"))
        info["name"] = name
        return info

    def start_app(self) -> None:
        self.env.env.update(CHASM_TERMINAL_TRACE="1", CHASM_DEV_UNTHROTTLED="1")
        self.app = App(self.env, self.out / "app.log")
        self.trace = Trace(self.app)
        self.app.wait_line(r"^chasm-app: ready on channel", timeout=60)
        info = self.app.control(f"front {SIZE[0]}x{SIZE[1]} passthrough corner")
        self.results["window"] = dict(f.split("=", 1) for f in info.split())

    def show(self, term: dict) -> None:
        self.env.chasm("ctl", "layout", "select", self.worktree, "--window", term["window"])
        self.env.chasm("ctl", "layout", "select", self.worktree)

    def view_of(self, term: dict, timeout: float = 10) -> str:
        """The view ID of `term`'s pane: the one painting after it's shown
        alone and told to print something."""
        tag = self.command(term, "lines 1")
        self.wait_done(term, tag)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            recs = [r for r in self.trace.since(0) if r["event"] == "paint"]
            if recs:
                return recs[-1]["view"]
            time.sleep(0.1)
        raise SystemExit("term-gui-bench: no paints")

    def command(self, term: dict, cmd: str) -> str:
        self.seq += 1
        tag = f"c{self.seq}"
        tmp = self.ctl / f"{term['name']}.tmp"
        tmp.write_text(f"{cmd} {tag}")
        tmp.rename(self.ctl / f"{term['name']}.cmd")
        return tag

    def wait_done(self, term: dict, tag: str, timeout: float = 300) -> float:
        path = self.ctl / f"{term['name']}.{tag}.done"
        deadline = time.monotonic() + timeout
        while not path.exists():
            if time.monotonic() > deadline:
                raise SystemExit(f"term-gui-bench: {term['name']} did not finish {tag}")
            time.sleep(0.002)
        return time.monotonic()

    def settle(self, s: float = 1.0) -> None:
        time.sleep(s)

    # Measuring

    def measure(self, label: str, drive) -> dict:
        app = self.app
        with app.cond:
            index = len(app.lines)
        app.control(f"mark {label}-start")
        pids = {"app": app.pid, **self.shims()}
        before = proc_stats(list(pids.values()))
        t0 = time.monotonic()
        extra = drive() or {}
        wall = time.monotonic() - t0
        after = proc_stats(list(pids.values()))
        app.control(f"mark {label}-end")
        app.wait_line(rf"^chasm-app: mark {label}-end$", index, timeout=10)
        frames = app.frames(label)
        recs = self.trace.since(index)
        paints = [r for r in recs if r["event"] == "paint"]
        cpu = {n: round((after[p][0] - before[p][0]) / wall * 100, 1)
               for n, p in pids.items() if p in before and p in after}
        result = {
            "wall_s": round(wall, 3),
            "frames": frame_stats(frames, wall),
            "paints": len(paints),
            "paints_by_view": sorted((sum(1 for r in paints if r["view"] == v)
                                      for v in {r["view"] for r in paints}), reverse=True),
            "prepare_us": summary([r["prepare_us"] for r in paints]),
            "paint_us": summary([r["paint_us"] for r in paints]),
            "rows_prepared": sum(r["rows_prepared"] for r in paints),
            "shaped": sum(r["shaped"] for r in paints),
            "glyphs_p50": pct([r["glyphs"] for r in paints], 0.5),
            "cpu_pct": cpu,
            "app_rss_mib": round(after.get(app.pid, (0, 0))[1] / 1024, 1),
            **extra,
        }
        log(f"{label}: {json.dumps(result)}")
        self.results[label] = result
        return result

    def shims(self) -> dict[str, int]:
        """Each load script's shim, by the script's name."""
        return {p.stem: int(p.read_text()) for p in sorted(self.ctl.glob("*.pid"))}

    # Scenarios

    def latency(self) -> None:
        t = self.terms[0]
        self.show(t)
        self.settle()
        n = 60 if self.quick else 200
        tag = self.command(t, f"echo {n}")
        self.settle(0.5)
        keys = [chr(ord("a") + i % 26) for i in range(n)]

        def drive():
            self.app.control(f"type 97 {' '.join(keys)}", timeout=120)
            self.wait_done(t, tag)
            self.settle(0.3)

        with self.app.cond:
            index = len(self.app.lines)
        r = self.measure("latency", drive)
        recs = self.trace.since(index)
        lat = []
        for i, k in enumerate(recs):
            if k["event"] != "key":
                continue
            first = next((p for p in recs[i:] if p["event"] == "paint"
                          and p["view"] == k["view"] and p["rev"] > k["rev"]), None)
            if first:
                lat.append(first["t"] - k["t"])
        r["key_to_paint_ms"] = summary(lat)
        r["keys"] = len(lat)
        log(f"latency: key to paint {r['key_to_paint_ms']} over {len(lat)} keys")

    def flood(self) -> None:
        t = self.terms[0]
        self.show(t)
        self.settle()
        for kind, label in (("dense", "flood-dense"), ("cat", "flood-cat")):
            path = self.work / f"{kind}.bin"
            if self.quick and kind == "cat":
                continue

            def drive(path=path):
                tag = self.command(t, f"cat {path}")
                t0 = time.monotonic()
                done = self.wait_done(t, tag)
                self.settle(0.5)
                return {"written_s": round(done - t0, 3), "bytes": path.stat().st_size}

            self.measure(label, drive)

    def fullscreen(self) -> None:
        t = self.terms[0]
        self.show(t)
        self.settle()

        def drive():
            tag = self.command(t, "fps 120 5")
            self.wait_done(t, tag)
            self.settle(0.3)

        self.measure("fullscreen-120hz", drive)

    def scrollback(self) -> None:
        t = self.terms[1]
        self.show(t)
        self.settle()
        tag = self.command(t, "lines 10000")
        self.wait_done(t, tag)
        self.settle(1)
        rss0 = proc_stats([self.app.pid])[self.app.pid][1]
        self.app.control(f"move {PANE[0]} {PANE[1]}")
        count = 120 if self.quick else 600

        def drive():
            # Up through the scrollback, 120 events/s, then back down.
            up = self.app.control(f"scroll {PANE[0]} {PANE[1]} 0 400 {count} 8", timeout=120)
            down = self.app.control(f"scroll {PANE[0]} {PANE[1]} 0 -400 {count} 8", timeout=120)
            return {"sent": [up, down]}

        r = self.measure("scrollback", drive)
        rss1 = proc_stats([self.app.pid])[self.app.pid][1]
        self.results["memory"] = {"app_rss_mib_before_scrollback": round(rss0 / 1024, 1),
                                  "app_rss_mib_after_scrollback": round(rss1 / 1024, 1)}

    def pinned(self) -> None:
        t = self.terms[1]
        self.show(t)
        self.settle()
        self.app.control(f"move {PANE[0]} {PANE[1]}")
        self.app.control(f"scroll {PANE[0]} {PANE[1]} 0 400 20 8")
        self.settle(0.5)

        def drive():
            tag = self.command(t, f"cat {self.work / 'dense.bin'}")
            self.wait_done(t, tag)
            self.settle(0.5)

        self.measure("pinned-flood", drive)
        # Back to the live screen for the next scenario.
        self.app.control(f"scroll {PANE[0]} {PANE[1]} 0 -400 200 1")

    def resize(self) -> None:
        t = self.terms[0]
        self.show(t)
        self.settle()

        def drive():
            tag = self.command(t, "fps 60 4")
            sizes = [(900, 600), (1000, 700), (800, 560), (1000, 700)] * 2
            for w, h in sizes:
                self.app.control(f"front {w}x{h} passthrough corner")
                time.sleep(0.4)
            self.wait_done(t, tag)
            self.settle(0.3)

        self.measure("resize-busy", drive)

    def tui(self) -> None:
        """A btop-like screen of box drawing, block elements and braille at
        120 Hz in one pane, then in another, whose glyphs the first already
        shaped."""
        for term, label in ((self.terms[0], "tui-unicode"), (self.terms[3], "tui-unicode-second")):
            self.show(term)
            self.settle()

            def drive(term=term):
                tag = self.command(term, "tui 120 4")
                self.wait_done(term, tag)
                self.settle(0.3)

            r = self.measure(label, drive)
            log(f"{label}: shaped {r['shaped']}, prepare max {r['prepare_us'] and r['prepare_us']['max']} us")

    def region(self) -> None:
        """A line a frame scrolled into a scrolling region with a still
        header and footer, at 120 Hz."""
        t = self.terms[0]
        self.show(t)
        self.settle()

        def drive():
            tag = self.command(t, "region 120 3")
            self.wait_done(t, tag)
            self.settle(0.3)

        r = self.measure("region-scroll", drive)
        r["rows_prepared_per_paint"] = round(r["rows_prepared"] / max(1, r["paints"]), 2)
        log(f"region-scroll: {r['rows_prepared_per_paint']} rows prepared per paint")

    def hidden(self) -> None:
        """Two visited terminals, t0 and t1 (t1 with its history fetched by
        the scrollback scenario), redrawing at 120 Hz while another is
        shown. They pump and paint nothing once hidden."""
        shown = self.terms[3]
        self.show(shown)
        self.settle(4)
        rss0 = proc_stats([self.app.pid])[self.app.pid][1]
        busy = self.terms[:2]

        def drive():
            tags = [(t, self.command(t, "fps 120 4")) for t in busy]
            for t, tag in tags:
                self.wait_done(t, tag)
            self.settle(0.3)

        with self.app.cond:
            index = len(self.app.lines)
        r = self.measure("visited-hidden", drive)
        r["pumps"] = sum(1 for p in self.trace.since(index) if p["event"] == "pump")
        r["app_rss_mib_shown"] = round(rss0 / 1024, 1)
        log(f"visited-hidden: {r['pumps']} pumps, app CPU {r['cpu_pct'].get('app')}%")

    def splits(self) -> None:
        first = self.terms[2]
        panes = [first]
        for k, down in enumerate((False, True, True)):
            self.env.chasm("ctl", "layout", "split", "--window", first["window"],
                          "--pane", first["pane"], "--new-shell",
                          *(["--down"] if down else []), self.worktree)
            name = f"s{k}"
            deadline = time.monotonic() + 30
            while not (self.ctl / f"{name}.pid").exists():
                if time.monotonic() > deadline:
                    raise SystemExit(f"term-gui-bench: split shell {name} did not start")
                time.sleep(0.05)
            panes.append({"name": name})
        self.show(first)
        self.settle(1.5)
        self.app.control(f"move 5 {SIZE[1] - 5}")

        def one():
            tag = self.command(first, "fps 120 4")
            self.wait_done(first, tag)
            self.settle(0.3)

        def all_():
            tags = [(t, self.command(t, "fps 120 4")) for t in panes]
            for t, tag in tags:
                self.wait_done(t, tag)
            self.settle(0.3)

        self.measure("splits-one-busy", one)
        self.measure("splits-all-busy", all_)

    def run(self) -> None:
        try:
            self.setup()
            self.start_app()
            self.show(self.terms[0])
            self.view_of(self.terms[0])
            self.latency()
            self.flood()
            self.fullscreen()
            self.scrollback()
            self.pinned()
            self.resize()
            self.tui()
            self.region()
            self.hidden()
            self.splits()
        finally:
            (self.out / "gui.json").write_text(json.dumps(self.results, indent=1))
            self.teardown()
        failed = [name for name, ok in self.checks().items() if not ok]
        if failed:
            raise SystemExit(f"term-gui-bench: checks failed: {', '.join(failed)}")

    def checks(self) -> dict[str, bool]:
        """The machine-independent checks, logged and saved with the results."""
        r = self.results
        lat = r.get("latency", {})
        checks = {
            # A paint or two as the scroll settles, none for the flood.
            "pinned-flood paints nothing": r["pinned-flood"]["paints"] <= 2,
            "one busy split repaints alone":
                sum(1 for n in r["splits-one-busy"]["paints_by_view"] if n > 5) == 1,
            "every key's echo is painted": lat.get("keys") == (60 if self.quick else 200),
            # A wake or two as they hide, none for their output.
            "hidden terminals pump nothing": r["visited-hidden"]["pumps"] <= 4,
        }
        for name, ok in checks.items():
            log(f"check: {name}: {'ok' if ok else 'FAILED'}")
        r["checks"] = checks
        (self.out / "gui.json").write_text(json.dumps(r, indent=1))
        return checks

    def teardown(self) -> None:
        """Stops the app, chasmd and the shims, and deletes the channel's
        directories and the state."""
        if self.app:
            self.app.quit()
        try:
            data_dir, runtime_dir = self.env.data_dir, self.env.runtime_dir
        except SystemExit:
            data_dir = runtime_dir = None
        shims = list(self.shims().values())
        self.env.chasm("ctl", "stop", check=False, timeout=60)
        for pid in shims:
            if bench.pid_alive(pid, "chasm-shim"):
                os.kill(pid, 15)
        time.sleep(0.3)
        for d in (data_dir, runtime_dir, self.state):
            if d:
                shutil.rmtree(d, ignore_errors=True)


def summary(values: list[float]) -> dict | None:
    if not values:
        return None
    return {"n": len(values), "p50": round(pct(values, 0.5), 3), "p95": round(pct(values, 0.95), 3),
            "p99": round(pct(values, 0.99), 3), "max": round(max(values), 3),
            "mean": round(statistics.fmean(values), 3)}


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("out", type=Path)
    r.add_argument("--no-build", action="store_true")
    r.add_argument("--bin", type=Path, help="binaries to run instead of target/perf")
    r.add_argument("--quick", action="store_true")
    a = p.parse_args()
    out = a.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if not a.no_build:
        bench.build("perf")
    work = out / "work"
    if not (work / "cat.bin").exists():
        subprocess.run([shutil.which("python3") or sys.executable, "-I",
                        str(ROOT / "scripts/term_workloads.py"), str(work), "--only", "dense", "cat"],
                       check=True)
    Bench(out, a.bin, a.quick).run()


if __name__ == "__main__":
    main()
