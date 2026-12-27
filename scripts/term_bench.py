"""Compares chasm's terminal data path with native terminals; see --help.

    scripts/term-bench run OUT [--repeat N] [--targets chasm,alacritty,ghostty]
    scripts/term-bench report OUT

`run` builds `chasm-shim` and the `term_bench` example with the perf
profile (unless --no-build), writes the workloads (scripts/term_workloads.py)
to OUT/work, and records, as JSON lines in OUT/results.jsonl:

- chasm, headless (`term_bench`): keypress-to-echo latency from
  `Viewer::input` until the viewer's copy of the screen shows the echo, and
  each workload's time until that copy shows a marker printed after it.
  This is the shim, socket, decode and apply path without painting.
- every target: scripts/term_driver.py run inside the terminal, timing each
  workload from its first byte to the answer of a cursor position query
  sent after it (the terminal parsed everything), with the terminal
  process's CPU time and RSS. For chasm the terminal process is the shim;
  the viewer runs in `term_bench`.

Alacritty and Ghostty run from /Applications in new windows opened in the
background, 120x40 cells. Every terminal is set to keep 100,000 lines of
scrollback, so `lines` measures the memory of a full 100k history, except
that chasm's shim stops at 4 million cells: 33,333 lines at this width.
Ghostty limits scrollback by bytes, so it gets a limit above what 100k
lines take.

`report` prints markdown tables of the medians. When the run has
Alacritty, it then checks chasm against it, measured on the same machine in
the same run, and exits 1 if a check fails:
- throughput: at least 0.85x Alacritty's on every workload (runs spread
  by about 10%);
- memory: the shim's RSS after 100k lines at most Alacritty's.

A measurement missing from either fails its check.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SIZE = "120x40"
KINDS = ["tiny", "cat", "dense", "scroll", "unicode", "colour", "fullscreen", "lines"]
TIMEOUT = 600
# The least share of Alacritty's throughput the checks accept.
MIN_THROUGHPUT = 0.85
# Lines of history every terminal keeps, so `lines` compares memory for
# the same 100k lines.
SCROLLBACK = 100_000


def log(msg: str) -> None:
    print(f"term-bench: {msg}", file=sys.stderr, flush=True)


def build() -> None:
    subprocess.run(
        ["cargo", "build", "--profile", "perf", "-p", "chasm-shim",
         "-p", "chasm-client", "--example", "term_bench"],
        cwd=ROOT, check=True,
    )
    # The example runs the shim binary next to it.
    subprocess.run(
        ["cargo", "build", "--profile", "perf", "-p", "chasm-shim", "--bins"],
        cwd=ROOT, check=True,
    )


def python() -> str:
    return shutil.which("python3") or sys.executable


def driver(result: Path, files: list[Path]) -> list[str]:
    return [python(), "-I", str(ROOT / "scripts/term_driver.py"), str(result), *map(str, files)]


def wait_lines(path: Path, n: int, proc: subprocess.Popen | None = None) -> None:
    deadline = time.monotonic() + TIMEOUT
    while time.monotonic() < deadline:
        if path.exists() and len(path.read_text().splitlines()) >= n:
            return
        if proc is not None and proc.poll() is not None and not path.exists():
            break
        time.sleep(0.2)
    raise SystemExit(f"term-bench: no results in {path}")


def record(out: Path, target: str, rep: int, lines: list[dict]) -> None:
    with (out / "results.jsonl").open("a") as f:
        for line in lines:
            f.write(json.dumps({"target": target, "rep": rep, **line}) + "\n")


def run_chasm(out: Path, files: list[Path], rep: int, latency_n: int) -> None:
    bench = ROOT / "target/perf/examples/term_bench"
    env = {**os.environ, "CHASM_CHANNEL": f"term-bench-{zlib.crc32(str(ROOT).encode()):08x}",
           "TERM_PROC": "chasm-shim"}
    size = ["--size", SIZE, "--scrollback", str(SCROLLBACK)]
    lat = subprocess.run([bench, *size, "latency", str(latency_n)], env=env, check=True,
                         capture_output=True, text=True).stdout
    vis = subprocess.run([bench, *size, "throughput", *map(str, files)], env=env, check=True,
                         capture_output=True, text=True).stdout
    record(out, "chasm-viewer", rep, [json.loads(l) for l in (lat + vis).splitlines()])
    with tempfile.TemporaryDirectory() as d:
        result = Path(d) / "r.jsonl"
        subprocess.run([bench, *size, "exec", *driver(result, files)], env=env, check=True,
                       timeout=TIMEOUT)
        record(out, "chasm", rep, [json.loads(l) for l in result.read_text().splitlines()])


def run_alacritty(out: Path, files: list[Path], rep: int) -> None:
    with tempfile.TemporaryDirectory() as d:
        result = Path(d) / "r.jsonl"
        cols, rows = SIZE.split("x")
        proc = subprocess.Popen(
            ["/Applications/Alacritty.app/Contents/MacOS/alacritty",
             "-o", f"window.dimensions.columns={cols}", "-o", f"window.dimensions.lines={rows}",
             "-o", f"scrolling.history={SCROLLBACK}",
             "-e", "/usr/bin/env", "TERM_PROC=alacritty", *driver(result, files)],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            wait_lines(result, len(files), proc)
            proc.wait(timeout=30)
        finally:
            if proc.poll() is None:
                proc.kill()
        record(out, "alacritty", rep, [json.loads(l) for l in result.read_text().splitlines()])


def run_ghostty(out: Path, files: list[Path], rep: int) -> None:
    with tempfile.TemporaryDirectory() as d:
        result = Path(d) / "r.jsonl"
        cols, rows = SIZE.split("x")
        # Ghostty on macOS starts through LaunchServices; `-g` keeps it in
        # the background.
        subprocess.run(
            ["open", "-g", "-n", "-a", "Ghostty", "--args",
             f"--window-width={cols}", f"--window-height={rows}",
             "--scrollback-limit=1000000000", "--quit-after-last-window-closed=true",
             "--confirm-close-surface=false",
             "-e", "/usr/bin/env", "TERM_PROC=ghostty", *driver(result, files)],
            check=True,
        )
        try:
            wait_lines(result, len(files))
        finally:
            # This run's Ghostty: the only one whose arguments name `result`.
            ps = subprocess.run(["ps", "-ax", "-o", "pid=,args="], capture_output=True,
                                text=True).stdout
            for line in ps.splitlines():
                pid, _, args = line.strip().partition(" ")
                if "Ghostty.app/Contents/MacOS/ghostty" in args and str(result) in args:
                    time.sleep(1)
                    subprocess.run(["kill", pid], check=False)
        record(out, "ghostty", rep, [json.loads(l) for l in result.read_text().splitlines()])


def cmd_run(a: argparse.Namespace) -> None:
    out: Path = a.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if not a.no_build:
        build()
    work = out / "work"
    missing = [k for k in KINDS if not (work / f"{k}.bin").exists()]
    if missing:
        subprocess.run([python(), "-I", str(ROOT / "scripts/term_workloads.py"), str(work),
                        "--size", SIZE, "--only", *missing], check=True)
    files = [work / f"{k}.bin" for k in KINDS]
    targets = a.targets.split(",")
    for rep in range(a.repeat):
        # Interleaved, so load from other work on the machine spreads evenly.
        for target in targets:
            log(f"rep {rep + 1}/{a.repeat}: {target}")
            if target == "chasm":
                run_chasm(out, files, rep, a.latency)
            elif target == "alacritty":
                run_alacritty(out, files, rep)
            elif target == "ghostty":
                run_ghostty(out, files, rep)
            else:
                raise SystemExit(f"term-bench: unknown target {target}")
    cmd_report(a)


def median(values: list[float]) -> float | None:
    return statistics.median(values) if values else None


def fmt(v: float | None, digits: int = 2) -> str:
    return "–" if v is None else f"{v:.{digits}f}"


def cmd_report(a: argparse.Namespace) -> None:
    rows = [json.loads(l) for l in (a.out / "results.jsonl").read_text().splitlines()]
    targets = sorted({r["target"] for r in rows if r["target"] != "chasm-viewer"},
                     key=lambda t: (t != "chasm", t))

    def pick(target: str, kind: str, key: str) -> float | None:
        return median([r[key] for r in rows if r["target"] == target
                       and r.get("file") == f"{kind}.bin" and key in r])

    def mb_per_s(target: str, kind: str) -> float | None:
        s, b = pick(target, kind, "fence_s"), pick(target, kind, "bytes")
        return b / 1e6 / s if s and b else None

    print(f"Throughput: MB/s from the first byte to the cursor report after it, median of"
          f" {max(r['rep'] for r in rows) + 1} ({SIZE})\n")
    print("| workload | " + " | ".join(targets) + " | chasm viewer shows it |")
    print("|---" * (len(targets) + 2) + "|")
    for kind in KINDS:
        if kind in ("tiny", "lines"):
            continue
        cells = [fmt(mb_per_s(t, kind), 1) for t in targets]
        vis = pick("chasm-viewer", kind, "mb_per_s")
        print(f"| {kind} | " + " | ".join(cells) + f" | {fmt(vis, 1)} |")
    print("\nTerminal process CPU seconds per workload (chasm: the shim; viewer CPU in"
          " brackets)\n")
    print("| workload | " + " | ".join(targets) + " |")
    print("|---" * (len(targets) + 1) + "|")
    for kind in KINDS:
        if kind in ("tiny",):
            continue
        cells = []
        for t in targets:
            c = fmt(pick(t, kind, "term_cpu_s"))
            if t == "chasm":
                c += f" [{fmt(pick('chasm-viewer', kind, 'viewer_cpu_s'))}]"
            cells.append(c)
        print(f"| {kind} | " + " | ".join(cells) + " |")
    print("\nTerminal process RSS, MiB: before output, and after 100,000 lines of 100 columns\n")
    print("| | " + " | ".join(targets) + " |")
    print("|---" * (len(targets) + 1) + "|")
    for kind, label in (("tiny", "first line"), ("lines", "after 100k lines")):
        cells = [fmt((pick(t, kind, "term_rss_kib") or 0) / 1024, 1) for t in targets]
        print(f"| {label} | " + " | ".join(cells) + " |")
    lat = [r for r in rows if r.get("kind") == "latency"]
    if lat:
        print("\nchasm headless keypress-to-echo (Viewer::input to the viewer's copy), ms\n")
        print("| n | p50 | p90 | p99 | max |\n|---|---|---|---|---|")
        for r in lat:
            print(f"| {r['n']} | {r['p50_ms']} | {r['p90_ms']} | {r['p99_ms']} | {r['max_ms']} |")
    if not {"chasm", "alacritty"} <= set(targets):
        return
    checks = {}
    for kind in KINDS:
        if kind in ("tiny", "lines"):
            continue
        g, ref = mb_per_s("chasm", kind), mb_per_s("alacritty", kind)
        ratio = f"{g / ref:.2f}x" if g and ref else "not measured"
        checks[f"{kind} throughput >= {MIN_THROUGHPUT}x alacritty ({ratio})"] = bool(
            g and ref and g >= MIN_THROUGHPUT * ref)
    g, ref = pick("chasm", "lines", "term_rss_kib"), pick("alacritty", "lines", "term_rss_kib")
    ratio = f"{g / ref:.2f}x" if g and ref else "not measured"
    checks[f"RSS after 100k lines <= alacritty ({ratio})"] = bool(g and ref and g <= ref)
    print()
    for name, ok in checks.items():
        log(f"check: {name}: {'ok' if ok else 'FAILED'}")
    if not all(checks.values()):
        raise SystemExit("term-bench: checks failed")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("out", type=Path)
    r.add_argument("--repeat", type=int, default=3)
    r.add_argument("--targets", default="chasm,alacritty,ghostty")
    r.add_argument("--latency", type=int, default=1000, help="keys for the latency run")
    r.add_argument("--no-build", action="store_true")
    r.set_defaults(fn=cmd_run)
    rep = sub.add_parser("report")
    rep.add_argument("out", type=Path)
    rep.set_defaults(fn=cmd_report)
    a = p.parse_args()
    a.fn(a)


if __name__ == "__main__":
    main()
