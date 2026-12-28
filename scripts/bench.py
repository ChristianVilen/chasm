"""Benchmarks chasm on a scaled demo fixture; `scripts/bench --help` for use.

Runs chasmd and chasm-app, built with the `perf` profile, on a disposable
`bench-*` channel against a fixture generated from a seed, and records frame
times, CPU, memory, startup, cache rebuild and reconnect times as JSON.
`rewind` measures rewinding one long session in the app instead, on a
fixture of its own (`RewindBench`).

The fixture: 8 git projects with 60 worktrees; 144 sessions whose fake
claude printed a seeded transcript and exited (4 of them over 5000 timeline
items each) and 6 live ones that answer prompts; 20 terminals, 4 of them
flood generators that print at a fixed rate when told to and 16 sleepers.

Frame times come from GPUI's own measurement (`GPUI_MEASUREMENTS=1` prints
`frame duration: <d>` for each frame drawn), cut into scenarios by
`mark` lines the app prints through its dev control socket, which also
drives it: `scroll` and `type` send input without forcing frames, so the
window draws only what the input changes. The window floats above other
apps' windows while it runs, inactive (GPUI then draws at most every
33 ms), and goes back behind them at the end.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import random
import re
import shutil
import signal
import socket
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Results of different formats measure different things: 2 has the
# 1000x700 corner window and per-attempt pointer checks; 3 has
# idle-working check its spinners show; 4 has the live agents at the
# sidebar's top, where they do.
FORMAT = 5

# The window scenarios, which --only picks from.
WINDOW_SCENARIOS = (
    "idle", "sidebar", "scroll", "scroll-code", "pointer-pane", "pointer-sidebar", "typing",
    "draft-save", "typing-split", "stream-list", "flood-visible", "chat-beside-flood",
    "flood-hidden", "idle-working", "active-working", "flood-visited-hidden",
)
# How often a scenario is measured again while the user's pointer was over
# the window.
RETRIES = 2
# Window content size for every visual scenario, in points.
# The smallest that still shows the sidebar's rows, a transcript and a
# composer, in the screen's corner, out of the user's way.
SIZE = (1000, 700)
# Points in the window's content at SIZE: the middle of the sidebar, and
# of the pane right of it, whose composer is over COMPOSER_Y.
SIDEBAR_X = 160
PANE_X = 660
COMPOSER_Y = 650
ENDED_SESSIONS = 144
LIVE_SESSIONS = 6
BIG_SESSIONS = 4
BIG_TURNS = 680
# One more ended session, started after the live ones, whose replies are
# long highlighted code blocks.
CODE_TURNS = 40
CODE_LINES = 150
# The `stream` reply of stream-list: list items, and ms between deltas.
STREAM_ITEMS = 150
STREAM_PAUSE_MS = 20
PROJECTS = 8
WORKTREES = 60
TERMINALS = 20
FLOODS = 4
PROJECT_NAMES = [
    "atlas", "borealis", "cinder", "dynamo", "ember", "fjord", "garnet",
    "halcyon", "ion", "juniper",
]
WORDS = (
    "parser cache index layout sidebar worker queue retry socket buffer "
    "config schema token stream render frame timer session channel daemon "
    "shim terminal pane window agent prompt draft reply branch commit merge "
    "test fixture budget metric profile trace span event handler adapter"
).split()
FRAME = re.compile(r"^frame duration: ([0-9.]+)(ns|µs|us|ms|s)$")
UNITS = {"ns": 1e-6, "µs": 1e-3, "us": 1e-3, "ms": 1.0, "s": 1e3}


def die(msg: str) -> None:
    print(f"bench: {msg}", file=sys.stderr)
    sys.exit(1)


def log(msg: str) -> None:
    print(f"bench: {msg}", file=sys.stderr, flush=True)


# ---------------------------------------------------------------------------
# Binaries and channel


class Env:
    """The binaries, the fixture directory and the channel it runs on."""

    def __init__(self, state: Path, profile: str, bin_dir: Path | None = None):
        self.state = state
        self.bin = bin_dir or ROOT / "target" / profile
        self.fake = state / "fake"
        sum_ = zlib.crc32(str(state).encode())
        self.channel = f"bench-{sum_:08x}"
        self.env = dict(os.environ)
        for key in ("CHASM_CHANNEL", "CHASM_DEV_CONTROL", "GPUI_MEASUREMENTS"):
            self.env.pop(key, None)
        self.env.update(
            CHASM_CHANNEL=self.channel,
            CHASM_CLAUDE_BIN=str(state / "claude"),
            CLAUDE_CONFIG_DIR=str(self.fake),
        )
        self._paths: dict[str, str] | None = None

    def chasm(self, *args: str, check: bool = True, timeout: float = 120) -> str:
        p = subprocess.run(
            [str(self.bin / "chasm"), *args],
            env=self.env, capture_output=True, text=True, timeout=timeout,
        )
        if check and p.returncode != 0:
            die(f"chasm {' '.join(args)} failed: {p.stderr.strip()}")
        return p.stdout

    def paths(self) -> dict[str, str]:
        if self._paths is None:
            out = self.chasm("ctl", "channel")
            self._paths = dict(line.split("=", 1) for line in out.splitlines())
            if self._paths.get("channel") != self.channel:
                die(f"resolved channel {self._paths.get('channel')}, not {self.channel}")
        return self._paths

    @property
    def data_dir(self) -> Path:
        return Path(self.paths()["data_dir"])

    @property
    def runtime_dir(self) -> Path:
        return Path(self.paths()["runtime_dir"])

    def chasmd_pid(self) -> int | None:
        p = subprocess.run(
            [str(self.bin / "chasm"), "ctl", "status"],
            env=self.env, capture_output=True, text=True, timeout=30,
        )
        if p.returncode != 0:
            return None
        try:
            return int(json.loads(p.stdout)["pid"])
        except (ValueError, KeyError):
            m = re.search(r"pid[=: ]+(\d+)", p.stdout)
            return int(m.group(1)) if m else None

    def shim_pids(self) -> list[int]:
        """The live shims of this channel: their run directories are in its
        data directory, so this matches no other channel's."""
        runs = f" {self.data_dir}/sessions/"
        out = subprocess.run(
            ["ps", "-axo", "pid=,command="], capture_output=True, text=True
        ).stdout
        return [
            int(line.split()[0])
            for line in out.splitlines()
            if "/chasm-shim " in line and runs in line
        ]


def build(profile: str, app: bool = True, features: str = "dev-control") -> None:
    # Two builds, as scripts/demo-app does: one with chasm-app would unify
    # the GPUI graph's dependency features into chasmd's.
    cargo = ["cargo", "build", "--profile", profile]
    subprocess.run(
        [*cargo, "-p", "chasm", "-p", "chasm-daemon", "-p", "chasm-shim", "-p", "chasm-fake"],
        cwd=ROOT, check=True,
    )
    if not app:
        return
    cmd = [*cargo, "-p", "chasm-app"]
    if profile != "dev":
        cmd += ["--features", features]
    subprocess.run(cmd, cwd=ROOT, check=True)


# ---------------------------------------------------------------------------
# Fixture


class Script:
    """A fake-claude script for one session, as scripts/demo-app writes
    them: stream-json lines claude would print."""

    def __init__(self, sid: str, cwd: str, rng: random.Random):
        self.sid, self.cwd, self.rng = sid, cwd, rng
        self.lines: list[str] = []
        self.n = 0

    def emit(self, obj: dict) -> None:
        self.lines.append(json.dumps(obj, separators=(",", ":"), ensure_ascii=False))

    def words(self, lo: int, hi: int) -> str:
        return " ".join(self.rng.choice(WORDS) for _ in range(self.rng.randint(lo, hi)))

    def assistant(self, block: dict, parent: str | None = None) -> None:
        self.n += 1
        self.emit({
            "type": "assistant",
            "message": {
                "model": "claude-haiku-5-5", "id": f"msg_{self.n}", "type": "message",
                "role": "assistant", "content": [block],
            },
            "parent_tool_use_id": parent, "session_id": self.sid, "uuid": f"msg_{self.n}-u",
        })

    def tool(self, name: str, inp: dict, out: str, error: bool = False) -> None:
        self.n += 1
        tid = f"toolu_{self.n}"
        self.assistant({"type": "tool_use", "id": tid, "name": name, "input": inp})
        self.emit({
            "type": "user",
            "message": {"role": "user", "content": [
                {"tool_use_id": tid, "type": "tool_result", "content": out, "is_error": error}
            ]},
            "parent_tool_use_id": None, "session_id": self.sid, "uuid": f"r{self.n}",
        })

    def turn(self, i: int) -> None:
        rng = self.rng
        module = f"{rng.choice(WORDS)}_{i}"
        prompt = f"Step {i}: {self.words(4, 14)} in {module}"
        self.n += 1
        self.emit({
            "type": "system", "subtype": "init", "cwd": self.cwd, "session_id": self.sid,
            "tools": ["Bash", "Read", "Edit"], "model": "claude-haiku-5-5",
            "permissionMode": "default", "uuid": f"init-{self.n}",
        })
        self.emit({
            "type": "user", "message": {"role": "user", "content": prompt},
            "session_id": self.sid, "parent_tool_use_id": None,
            "uuid": f"0000{self.n:04d}-0000-4000-8000-{self.n:012d}", "isReplay": True,
        })
        if rng.random() < 0.7:
            self.assistant({"type": "thinking", "thinking": self.words(20, 80)})
        self.assistant({"type": "text", "text": f"Looking at **{module}**: {self.words(10, 40)}."})
        body = "\n".join(
            f"    let {rng.choice(WORDS)} = {rng.choice(WORDS)}({rng.randint(0, 99)});"
            for _ in range(rng.randint(3, 30))
        )
        self.tool("Read", {"file_path": f"src/{module}.rs"}, f"pub fn run() {{\n{body}\n}}")
        for _ in range(rng.randint(0, 3)):
            self.tool(
                "Grep", {"pattern": f"{module}::{rng.choice(WORDS)}"},
                "\n".join(f"src/{rng.choice(WORDS)}.rs:{rng.randint(1, 900)}: {module}::run();"
                          for _ in range(rng.randint(1, 12))),
            )
        fail = rng.random() < 0.2
        tests = "\n".join(
            f"test {rng.choice(WORDS)}::{rng.choice(WORDS)} ... {'FAILED' if fail and k == 0 else 'ok'}"
            for k in range(rng.randint(3, 40))
        )
        self.tool("Bash", {"command": "cargo test"}, f"running tests\n{tests}\n\ntest result", fail)
        self.tool(
            "Edit",
            {"file_path": f"src/{module}.rs", "old_string": "    todo!()",
             "new_string": f"    {rng.choice(WORDS)}();"},
            "The file was updated.",
        )
        code = "\n".join(f"    {rng.choice(WORDS)}({rng.randint(0, 9)});" for _ in range(rng.randint(2, 18)))
        bullets = "\n".join(f"- {self.words(4, 16)}" for _ in range(rng.randint(1, 5)))
        self.assistant({"type": "text", "text": (
            f"## {module}\n\n{self.words(20, 70)}\n\n{bullets}\n\n```rust\npub fn run() {{\n{code}\n}}\n```\n\n"
            f"{self.words(5, 25)}"
        )})
        self.emit({
            "type": "result", "subtype": "success", "is_error": False, "result": "",
            "terminal_reason": "completed", "stop_reason": "end_turn", "num_turns": 1,
            "session_id": self.sid,
        })

    def code_turn(self, i: int) -> None:
        """A turn whose reply is a CODE_LINES-line Rust block between two
        paragraphs."""
        rng = self.rng
        self.n += 1
        self.emit({
            "type": "system", "subtype": "init", "cwd": self.cwd, "session_id": self.sid,
            "tools": ["Bash", "Read", "Edit"], "model": "claude-haiku-5-5",
            "permissionMode": "default", "uuid": f"init-{self.n}",
        })
        self.emit({
            "type": "user", "message": {"role": "user", "content": f"Write step {i}"},
            "session_id": self.sid, "parent_tool_use_id": None,
            "uuid": f"0000{self.n:04d}-0000-4000-8000-{self.n:012d}", "isReplay": True,
        })
        w = lambda: rng.choice(WORDS)  # noqa: E731
        lines = [f"pub fn step_{i}(input: &{w().title()}) -> Result<Vec<{w().title()}>> {{"]
        for k in range(CODE_LINES - 2):
            rem = k % 5
            if rem == 0:
                lines.append(f"    // {self.words(4, 10)}")
            elif rem == 1:
                lines.append(f"    let {w()}_{k} = {w()}::{w()}(&input.{w()}, {rng.randint(0, 999)})?;")
            elif rem == 2:
                lines.append(f"    if {w()}_{k - 1}.len() > {rng.randint(1, 64)} {{ return Err(\"{w()}\".into()); }}")
            elif rem == 3:
                lines.append(f"    out.push({w().title()} {{ {w()}: {w()}_{k - 2}.clone(), n: {k} }});")
            else:
                lines.append(f"    let _ = {w()}.iter().map(|x| x * {rng.randint(2, 9)}).sum::<u64>();")
        lines.append("}")
        code = "\n".join(lines)
        self.assistant({"type": "text", "text": (
            f"Here is step {i}: {self.words(10, 30)}.\n\n```rust\n{code}\n```\n\n{self.words(5, 20)}."
        )})
        self.emit({
            "type": "result", "subtype": "success", "is_error": False, "result": "",
            "terminal_reason": "completed", "stop_reason": "end_turn", "num_turns": 1,
            "session_id": self.sid,
        })

    def text(self) -> str:
        return "\n".join(self.lines + ["### exit 0"]) + "\n"


FLOOD = r'''
import os, sys, time
ctl, name = sys.argv[1], sys.argv[2]
go, done = os.path.join(ctl, name + ".go"), os.path.join(ctl, name + ".done")
colours = ["\x1b[32m", "\x1b[33m", "\x1b[36m", "\x1b[35m"]
n = 0
print(f"{name}: waiting", flush=True)
while True:
    if not os.path.exists(go):
        time.sleep(0.05)
        continue
    rate, seconds = (float(x) for x in open(go).read().split())
    os.remove(go)
    out = sys.stdout
    start = time.monotonic()
    sent = 0
    while (now := time.monotonic() - start) < seconds:
        due = int(now * rate)
        while sent < due:
            n += 1
            out.write(f"{colours[n % 4]}   Compiling\x1b[0m crate-{n % 997:03d} v0.{n % 31}.{n % 7} "
                      f"(/src/{name}/crates/crate-{n % 997:03d}) line {n:08d} [{'#' * (n % 23)}]\n")
            sent += 1
        out.flush()
        time.sleep(0.005)
    print(f"{name}: sent {sent} lines", flush=True)
    with open(done + ".tmp", "w") as f:
        f.write(str(sent))
    os.replace(done + ".tmp", done)
'''


def sid_for(rng: random.Random) -> str:
    h = "%032x" % rng.getrandbits(128)
    return f"{h[:8]}-{h[8:12]}-4{h[13:16]}-8{h[17:20]}-{h[20:32]}"


def git(*args: str) -> None:
    subprocess.run(["git", *args], check=True, capture_output=True)


def make_fixture(env: Env, seed: int) -> dict:
    """Sets up the fixture in the empty directory env.state and starts chasmd
    and its agents and terminals; writes manifest.json last."""
    rng = random.Random(seed)
    state = env.state
    # Teardown stops a channel only once fake/ exists, so another fixture's
    # is left alone.
    if env.chasmd_pid() is not None:
        die(f"channel {env.channel} is in use")
    env.fake.mkdir(parents=True)
    t0 = time.monotonic()

    # Projects and worktrees; the seed spreads the worktrees.
    names = PROJECT_NAMES[:PROJECTS]
    linked = [0] * PROJECTS
    for _ in range(WORKTREES - PROJECTS):
        linked[rng.choices(range(PROJECTS), weights=[8, 6, 5, 4, 3, 2, 2, 1])[0]] += 1
    worktrees: list[dict] = []
    for p, name in enumerate(names):
        repo = state / name
        git("init", "-q", "-b", "main", str(repo))
        (repo / "README.md").write_text(f"# {name}\n")
        git("-C", str(repo), "add", "README.md")
        git("-C", str(repo), "-c", "user.name=bench", "-c", "user.email=bench@example.invalid",
            "commit", "-q", "-m", "initial commit")
        worktrees.append({"project": name, "path": str(repo), "branch": "main"})
        for k in range(linked[p]):
            branch = f"{rng.choice(['feat', 'fix', 'chore'])}/{rng.choice(WORDS)}-{k}"
            path = state / f"{name}-{k}"
            git("-C", str(repo), "worktree", "add", "-q", "-b", branch, str(path))
            worktrees.append({"project": name, "path": str(path), "branch": branch})

    # Ended sessions: the first BIG_SESSIONS are long, the rest short.
    ended_specs = []
    for i in range(ENDED_SESSIONS):
        wt = worktrees[rng.randrange(len(worktrees))]["path"] if i >= BIG_SESSIONS else None
        turns = BIG_TURNS if i < BIG_SESSIONS else rng.choice([1, 2, 3, 5, 8, 13, 21, 34])
        ended_specs.append((wt, turns))
    # The long ones go to their own worktrees, one per project, so a
    # scenario can show each alone.
    for i in range(BIG_SESSIONS):
        wt = next(w for w in worktrees if w["project"] == names[i] and w["branch"] != "main")
        ended_specs[i] = (wt["path"], BIG_TURNS)
    for n, (wt, turns) in enumerate(ended_specs):
        script = Script(sid_for(rng), wt, rng)
        for t in range(turns):
            script.turn(t + 1)
        (env.fake / f"script-{n}").write_text(script.text())
    # Every later process answers prompts.
    (env.fake / "script-default").write_text("### respond\n")
    (state / "claude").write_text(
        f"#!/usr/bin/env bash\nFAKE_CLAUDE_DIR={env.fake} exec {env.bin / 'fake-claude'} \"$@\"\n"
    )
    (state / "claude").chmod(0o755)
    (state / "flood.py").write_text(FLOOD)
    (state / "flood").mkdir()

    env.chasm("ctl", "start")
    for name in names:
        env.chasm("ctl", "project", "add", str(state / name))
    t_git = time.monotonic()

    locked = 0

    def start_agent(cwd: str, n: int) -> str:
        nonlocal locked
        # chasmd can refuse a new session with "database is locked" while
        # other runs are being sealed; a refused one starts nothing.
        for _ in range(20):
            p = subprocess.run([str(env.bin / "chasm"), "ctl", "session", "new", "--cwd", cwd],
                               env=env.env, capture_output=True, text=True, timeout=120)
            if p.returncode == 0 or "database is locked" not in p.stderr:
                break
            locked += 1
            time.sleep(0.2)
        if p.returncode != 0:
            die(f"chasm ctl session new --cwd {cwd} failed: {p.stderr.strip()}")
        out = p.stdout
        m = re.search(r"^session=(\S+)", out, re.M)
        if not m:
            die(f"no session started in {cwd}")
        record = env.fake / f"record-{n}"
        for _ in range(400):
            if record.exists():
                return m.group(1)
            time.sleep(0.025)
        die(f"the agent in {cwd} did not start")
        return ""

    ended = []
    for n, (wt, turns) in enumerate(ended_specs):
        ended.append({"session": start_agent(wt, n), "worktree": wt, "turns": turns})
    # Wait for each to exit, so none is mid-output when the bench starts.
    deadline = time.monotonic() + 300
    for n in range(len(ended_specs)):
        pid = json.loads((env.fake / f"record-{n}").read_text())["pid"]
        while pid_alive(pid, "fake-claude"):
            if time.monotonic() > deadline:
                die(f"fake claude {n} (pid {pid}) did not exit")
            time.sleep(0.05)
    t_ended = time.monotonic()

    # The worktrees whose cards the sidebar lists at its top, where
    # idle-working's spinners show: it lists projects by name, then each
    # one's main worktree, then the others by branch.
    live_wts = [w["path"] for w in sorted(
        (w for w in worktrees if w["branch"] != "main"),
        key=lambda w: (w["project"].lower(), w["branch"].lower(), w["path"]),
    )][:LIVE_SESSIONS]
    if len(live_wts) < LIVE_SESSIONS:
        die(f"the fixture has {len(live_wts)} linked worktrees for {LIVE_SESSIONS} live agents")
    live = []
    for k, wt in enumerate(live_wts):
        live.append({"session": start_agent(wt, ENDED_SESSIONS + k), "worktree": wt})

    # The code-heavy session, from its own generator so the others'
    # content stays the same, in the worktree the sidebar lists last.
    code_rng = random.Random(seed * 7919 + 1)
    code_wt = sorted(
        (w for w in worktrees if w["branch"] != "main"),
        key=lambda w: (w["project"].lower(), w["branch"].lower(), w["path"]),
    )[-1]["path"]
    code_n = ENDED_SESSIONS + LIVE_SESSIONS
    script = Script(sid_for(code_rng), code_wt, code_rng)
    for t in range(CODE_TURNS):
        script.code_turn(t + 1)
    (env.fake / f"script-{code_n}").write_text(script.text())
    code = {"session": start_agent(code_wt, code_n), "worktree": code_wt}
    code_pid = json.loads((env.fake / f"record-{code_n}").read_text())["pid"]
    code_deadline = time.monotonic() + 60
    while pid_alive(code_pid, "fake-claude"):
        if time.monotonic() > code_deadline:
            die(f"the code session's fake claude (pid {code_pid}) did not exit")
        time.sleep(0.05)

    terminals = []
    term_wts = [w["path"] for w in worktrees]
    rng.shuffle(term_wts)
    python = sys.executable
    for k in range(TERMINALS):
        flood = k < FLOODS
        if flood:
            name = f"flood-{k}"
            cmd = f"exec {python} -I {state / 'flood.py'} {state / 'flood'} {name}"
        else:
            name = f"idle-{k}"
            cmd = "while :; do sleep 3600; done"
        wt = term_wts[k]
        out = env.chasm("terminal", "create", "--command", cmd, "--name", name,
                       "--worktree", wt, "--json")
        info = json.loads(out)
        info.update(name=name, flood=flood, worktree=wt)
        terminals.append(info)
    t_end = time.monotonic()

    manifest = {
        "format": FORMAT, "seed": seed, "channel": env.channel,
        "projects": names, "worktrees": worktrees, "ended": ended, "live": live,
        "code": code, "terminals": terminals,
        "setup_s": {
            "git": round(t_git - t0, 2), "ended_sessions": round(t_ended - t_git, 2),
            "live_and_terminals": round(t_end - t_ended, 2), "total": round(t_end - t0, 2),
        },
        "session_new_locked_retries": locked,
        # With the fixture's own path taken out, the same for the same seed.
        "content_sha256": hashlib.sha256(
            b"".join((env.fake / f"script-{n}").read_bytes()
                     for n in [*range(ENDED_SESSIONS), code_n])
            .replace(str(state).encode(), b"STATE")
        ).hexdigest(),
    }
    (state / "manifest.json.tmp").write_text(json.dumps(manifest, indent=1))
    (state / "manifest.json.tmp").rename(state / "manifest.json")
    return manifest


def pid_alive(pid: int, name: str) -> bool:
    out = subprocess.run(["ps", "-o", "command=", "-p", str(pid)],
                         capture_output=True, text=True).stdout
    return name in out


def teardown(env: Env, app: "App | None" = None) -> None:
    """Stops the fixture's app, agents, chasmd and shims, and deletes the
    channel's directories and the fixture. Keeps them if chasmd won't stop."""
    if app:
        app.quit()
    if not (env.state / "fake").exists():
        shutil.rmtree(env.state, ignore_errors=True)
        return
    for record in env.fake.glob("record-*"):
        try:
            pid = json.loads(record.read_text())["pid"]
        except (ValueError, KeyError, OSError):
            continue
        if pid_alive(pid, str(env.bin / "fake-claude")):
            try:
                os.kill(pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
    time.sleep(0.5)
    try:
        data_dir, runtime_dir = env.data_dir, env.runtime_dir
        shims = env.shim_pids()
    except SystemExit:
        return
    if env.chasmd_pid() is not None:
        p = subprocess.run([str(env.bin / "chasm"), "ctl", "stop"], env=env.env,
                           capture_output=True, text=True, timeout=60)
        if p.returncode != 0:
            log(f"chasmd did not stop; keeping {env.state}")
            return
    for pid in shims:
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
    time.sleep(0.3)
    shutil.rmtree(data_dir, ignore_errors=True)
    shutil.rmtree(runtime_dir, ignore_errors=True)
    shutil.rmtree(env.state, ignore_errors=True)


# ---------------------------------------------------------------------------
# The app


class App:
    """chasm-app with frame measurement and dev control, its stderr read
    into timestamped lines."""

    def __init__(self, env: Env, log_path: Path, **extra: str):
        self.env = env
        e = dict(env.env, CHASM_DEV_CONTROL="1", GPUI_MEASUREMENTS="1", **extra)
        self.log = log_path.open("a")
        self.lines: list[tuple[float, str]] = []
        self.cond = threading.Condition()
        self.t_spawn = time.monotonic()
        self.proc = subprocess.Popen(
            [str(env.bin / "chasm-app")], env=e, stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, bufsize=1,
        )
        self.pid = self.proc.pid
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        assert self.proc.stderr
        for line in self.proc.stderr:
            now = time.monotonic()
            line = line.rstrip("\n")
            with self.cond:
                self.lines.append((now, line))
                self.cond.notify_all()
            if not FRAME.match(line):
                self.log.write(f"{now - self.t_spawn:10.3f} {line}\n")
                self.log.flush()

    def wait_line(self, pattern: str, after: int = 0, timeout: float = 60) -> tuple[int, float]:
        """The index and time of the first line from `after` on matching."""
        rx = re.compile(pattern)
        deadline = time.monotonic() + timeout
        with self.cond:
            while True:
                for i in range(after, len(self.lines)):
                    if rx.search(self.lines[i][1]):
                        return i, self.lines[i][0]
                after = len(self.lines)
                left = deadline - time.monotonic()
                if left <= 0 or self.proc.poll() is not None:
                    die(f"chasm-app printed no line matching {pattern!r}")
                self.cond.wait(left)

    def control(self, line: str, timeout: float = 120, check: bool = True) -> str:
        """Sends LINE and returns the answer's fields; an error ends the
        run, or with CHECK false is returned as `error <message>`."""
        path = self.env.runtime_dir / "dev-control.sock"
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(timeout)
            s.connect(str(path))
            s.sendall((line + "\n").encode())
            answer = b""
            while not answer.endswith(b"\n"):
                chunk = s.recv(4096)
                if not chunk:
                    break
                answer += chunk
        text = answer.decode().strip()
        if not text.startswith("ok"):
            if not check:
                return text or "error no answer"
            die(f"dev control {line!r}: {text or 'no answer'}")
        return text[2:].strip()

    def frames(self, label: str) -> list[float]:
        """Frame durations in ms between `mark <label>-start` and `-end`."""
        with self.cond:
            lines = list(self.lines)
        start = end = None
        for i, (_, line) in enumerate(lines):
            if line == f"chasm-app: mark {label}-start":
                start, end = i, None
            elif line == f"chasm-app: mark {label}-end" and start is not None:
                end = i
        if start is None or end is None:
            die(f"no marks for {label}")
        out = []
        for _, line in lines[start:end]:
            m = FRAME.match(line)
            if m:
                out.append(float(m.group(1)) * UNITS[m.group(2)])
        return out

    def quit(self) -> None:
        if self.proc.poll() is None:
            try:
                self.control("back", timeout=5)
            except (OSError, SystemExit):
                pass
            self.proc.terminate()
            try:
                self.proc.wait(10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()


# ---------------------------------------------------------------------------
# Measurements


def pct(values: list[float], q: float) -> float | None:
    if not values:
        return None
    s = sorted(values)
    k = (len(s) - 1) * q
    lo = int(k)
    hi = min(lo + 1, len(s) - 1)
    return round(s[lo] + (s[hi] - s[lo]) * (k - lo), 3)


def frame_stats(frames: list[float], seconds: float) -> dict:
    def over_budget_pct(hz: int) -> float | None:
        """Share of draws exceeding the time budget, independent of presentation."""
        if not frames:
            return None
        budget_ms = 1000 / hz
        return round(100 * sum(ms > budget_ms for ms in frames) / len(frames), 2)

    return {
        "count": len(frames), "per_s": round(len(frames) / seconds, 2),
        "p50_ms": pct(frames, 0.5), "p95_ms": pct(frames, 0.95),
        "max_ms": round(max(frames), 3) if frames else None,
        "over_60hz_pct": over_budget_pct(60), "over_120hz_pct": over_budget_pct(120),
        "seconds": round(seconds, 2),
    }


def proc_stats(pids: list[int]) -> dict[int, tuple[float, int]]:
    """CPU seconds (user + system) and RSS in KiB of each live pid."""
    if not pids:
        return {}
    out = subprocess.run(
        ["ps", "-o", "pid=,time=,rss=", "-p", ",".join(map(str, pids))],
        capture_output=True, text=True,
    ).stdout
    stats = {}
    for line in out.splitlines():
        pid, cpu, rss = line.split()
        parts = [float(x) for x in cpu.replace("-", ":").split(":")]
        secs = 0.0
        for part in parts:
            secs = secs * 60 + part
        stats[int(pid)] = (secs, int(rss))
    return stats


class Usage:
    """CPU and RSS of the app, chasmd and the shims over an interval."""

    def __init__(self, env: Env, app: App):
        self.groups = {"app": [app.pid], "chasmd": [env.chasmd_pid() or 0], "shims": env.shim_pids()}
        self.t0 = time.monotonic()
        self.s0 = proc_stats([p for ps in self.groups.values() for p in ps])

    def end(self) -> dict:
        wall = time.monotonic() - self.t0
        s1 = proc_stats([p for ps in self.groups.values() for p in ps])
        out = {}
        for group, pids in self.groups.items():
            kept = [p for p in pids if p in self.s0 and p in s1]
            cpu = sum(s1[p][0] - self.s0[p][0] for p in kept)
            rss = [s1[p][1] for p in kept]
            out[group] = {
                "cpu_pct": round(100 * cpu / wall, 2),
                "rss_mib": round(sum(rss) / 1024, 1),
                "count": len(kept),
            }
            if group == "shims" and rss:
                out[group]["rss_max_mib"] = round(max(rss) / 1024, 1)
                out[group]["cpu_max_pct"] = round(
                    100 * max(s1[p][0] - self.s0[p][0] for p in kept) / wall, 2)
        out["seconds"] = round(wall, 2)
        return out


class CursorWatch:
    """Counts the time the real pointer spends over a window's frame, given
    in screen points from the top left of the main display, polling every
    STEP, so a quick crossing can go unseen. GPUI's tracking area reports
    its moves there even to a window that lets the pointer through, and
    each one can redraw it."""

    STEP = 0.05

    def __init__(self, x: float, y: float, w: float, h: float):
        import ctypes
        import ctypes.util

        cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")

        class Point(ctypes.Structure):
            _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]

        cg.CGEventCreate.restype = ctypes.c_void_p
        cg.CGEventCreate.argtypes = [ctypes.c_void_p]
        cg.CGEventGetLocation.restype = Point
        cg.CGEventGetLocation.argtypes = [ctypes.c_void_p]
        cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
        cf.CFRelease.argtypes = [ctypes.c_void_p]
        cf.CFRelease.restype = None

        def where() -> tuple[float, float]:
            ev = cg.CGEventCreate(None)
            if not ev:
                raise OSError("CGEventCreate failed")
            try:
                p = cg.CGEventGetLocation(ev)
            finally:
                cf.CFRelease(ev)
            return p.x, p.y

        self.over = 0
        self.failed: BaseException | None = None
        self.done = threading.Event()

        def run():
            try:
                while True:
                    px, py = where()
                    if x <= px < x + w and y <= py < y + h:
                        self.over += 1
                    if self.done.wait(self.STEP):
                        return
            except BaseException as e:  # noqa: BLE001 - reported by stop()
                self.failed = e

        self.thread = threading.Thread(target=run, daemon=True)
        self.thread.start()

    def stop(self) -> float | None:
        """Seconds the pointer was over the window, or None if that is not
        known, which counts as contaminated."""
        self.done.set()
        self.thread.join()
        if self.failed:
            log(f"pointer watch failed: {self.failed}")
            return None
        return round(self.over * self.STEP, 2)


class Sampler:
    """`sample` of some processes over a scenario, for its profile."""

    def __init__(self, out: Path | None, label: str, pids: dict[str, int], seconds: float):
        self.procs = []
        if out is None:
            return
        for name, pid in pids.items():
            path = out / f"sample-{label}-{name}.txt"
            self.procs.append(subprocess.Popen(
                ["sample", str(pid), str(max(1, round(seconds))), "1", "-mayDie", "-file", str(path)],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            ))

    def wait(self) -> None:
        for p in self.procs:
            p.wait()


# ---------------------------------------------------------------------------
# Scenarios


class Bench:
    def __init__(self, env: Env, manifest: dict, out: Path, sample: bool, quick: bool,
                 only: set[str] | None = None):
        self.env, self.m, self.out = env, manifest, out
        self.sample_dir = out if sample else None
        self.quick = quick
        self.only = only
        self.app: App | None = None
        self.results: dict = {"scenarios": {}, "lifecycle": {}}

    # The window and selection

    def show(self, binding: dict) -> None:
        """Selects the tab showing `binding` ({"Agent": {"session": ..}} or
        {"Terminal": {"terminal": ..}}) and its worktree."""
        layout = json.loads(self.env.chasm("ctl", "layout", "show"))

        def holds(node: dict) -> bool:
            if "Leaf" in node:
                return node["Leaf"]["binding"] == binding
            return any(holds(v) for v in node.values() if isinstance(v, dict)) or any(
                holds(c) for v in node.values() if isinstance(v, list) for c in v
                if isinstance(c, dict))

        for row in layout["rows"]:
            wl = row.get("WorktreeLayout")
            for window in (wl or {}).get("windows", []):
                if holds(window["root"]):
                    path = wl["worktree"]["path"]
                    # The worktree's active tab, then the worktree.
                    self.env.chasm("ctl", "layout", "select", path, "--window", window["id"])
                    self.env.chasm("ctl", "layout", "select", path)
                    return
        die(f"no tab shows {binding}")

    def show_session(self, session: str) -> None:
        self.show({"Agent": {"session": session}})

    def settle(self, seconds: float = 2.0) -> None:
        time.sleep(seconds)

    def cursor_over(self) -> "CursorWatch | None":
        """Watches the real pointer over the window, if `front` said where
        that is."""
        win = self.results.get("window")
        if not win or "x" not in win:
            return None
        fw, fh = win["frame"].split("x")
        return CursorWatch(float(win["x"]), float(win["y"]), float(fw), float(fh))

    def frame_scenario(self, label: str, drive, seconds: float | None = None,
                       usage: bool = False, sample: dict[str, int] | None = None,
                       attempt: int = 1) -> dict:
        """Marks the scenario's start and end around `drive()` and collects
        its frames, and the processes' usage if asked."""
        app = self.app
        assert app
        mark = f"{label}-{attempt}"
        load0 = os.getloadavg()
        u = Usage(self.env, app) if usage else None
        expected = seconds or 6
        sampler = Sampler(self.sample_dir, label, sample or {"app": app.pid}, expected)
        with app.cond:
            after = len(app.lines)
        app.control(f"mark {mark}-start")
        cursor = self.cursor_over()
        t0 = time.monotonic()
        try:
            extra = drive() or {}
        finally:
            over = cursor.stop() if cursor else None
        wall = time.monotonic() - t0
        app.control(f"mark {mark}-end")
        # The answer can come before the reader has the line.
        app.wait_line(rf"^chasm-app: mark {re.escape(mark)}-end$", after, timeout=10)
        sampler.wait()
        result = {"frames": frame_stats(app.frames(mark), wall), **extra}
        if cursor:
            result["pointer_over_s"] = over
        if u:
            result["usage"] = u.end()
        result["loadavg"] = [round(x, 2) for x in load0] + [round(os.getloadavg()[0], 2)]
        log(f"{label}: {json.dumps(result['frames'])}")
        self.results["scenarios"][label] = result
        return result

    def selected(self, *labels: str) -> bool:
        """Whether --only leaves any of LABELS in."""
        return self.only is None or any(label in self.only for label in labels)

    def scenario(self, label: str, setup, drive, seconds: float | None = None,
                 usage: bool = False, sample=None, retries: int = RETRIES) -> dict:
        """Sets up and measures a scenario, again while the user's pointer
        was over the window, whose moves there redraw it, up to RETRIES
        times; after that the result is marked contaminated. A scenario
        left out by --only is skipped."""
        if not self.selected(label):
            return {}
        for attempt in range(1, retries + 2):
            self.front()
            setup()
            result = self.frame_scenario(label, drive, seconds, usage,
                                         sample() if sample else None, attempt)
            result["attempts"] = attempt
            over = result.get("pointer_over_s", 0)
            if over == 0:
                return result
            log(f"{label}: the pointer was over the window for {over} s (attempt {attempt})")
        result["contaminated"] = True
        return result

    def front(self) -> str:
        """Floats the window in the corner, waiting while something covers
        it, such as another Space the user went to."""
        assert self.app
        w, h = SIZE
        for _ in range(30):
            info = self.app.control(f"front {w}x{h} passthrough corner", check=False)
            if not info.startswith("error"):
                return info
            log(f"window: {info}; trying again in 10 s")
            time.sleep(10)
        die("the window stayed covered")
        return ""

    def run_frames(self) -> None:
        env, m, app = self.env, self.m, self.app
        assert app
        w, h = SIZE
        idle_s = 10 if self.quick else 30
        big = m["ended"][0]
        live = m["live"]
        flood_visible = m["terminals"][0]
        # The user's pointer passing over the window would redraw it, and
        # its clicks would land there.
        info = self.front()
        self.results["window"] = dict(f.split("=", 1) for f in info.split())
        log(f"window: {info}")

        def at(binding: dict, x: int, settle: float):
            def setup():
                self.show(binding)
                app.control(f"move {x} {h // 2}")
                self.settle(settle)
            return setup

        quiet = {"Agent": {"session": live[0]["session"]}}

        # Idle: a quiet chat in front, nothing running.
        self.scenario("idle", at(quiet, w - 20, 3), lambda: time.sleep(idle_s), idle_s,
                      usage=True, sample=self.sample_pids)

        # Sidebar: from its top, scroll its rows down and back up.
        def sidebar_top():
            at(quiet, SIDEBAR_X, 0)()
            app.control(f"scroll {SIDEBAR_X} {h // 2} 0 100000 1 0")
            self.settle(1)
        self.scenario("sidebar", sidebar_top,
                      lambda: self.scroll_both(SIDEBAR_X, h // 2, -40, 150))

        # A long transcript: scroll up from its tail and back down.
        self.scenario("scroll", at({"Agent": {"session": big["session"]}}, PANE_X, 3),
                      lambda: self.scroll_both(PANE_X, h // 2, 60, 200))

        # A transcript of long highlighted code blocks, the same way.
        if "code" in m:
            self.scenario("scroll-code", at({"Agent": {"session": m["code"]["session"]}}, PANE_X, 3),
                          lambda: self.scroll_both(PANE_X, h // 2, 60, 200))

        # The pointer wandering over the transcript, then down the sidebar's
        # rows, 20 moves a second.
        self.scenario("pointer-pane", at({"Agent": {"session": big["session"]}}, PANE_X, 3),
                      lambda: self.moves([(PANE_X + 100 + (i % 20) * 3, h // 2)
                                          for i in range(200)]))
        self.scenario("pointer-sidebar", at(quiet, SIDEBAR_X, 3),
                      lambda: self.moves([(SIDEBAR_X, 60 + (i * 3) % (h - 120))
                                          for i in range(200)]))

        # Typing in an empty composer.
        def composer():
            self.show_session(live[1]["session"])
            self.settle(2)
            app.control(f"click {PANE_X} {COMPOSER_Y}")
            app.control("type 0 cmd-a backspace")
            self.settle(1)
        text = "the quick brown fox jumps over the lazy dog and keeps typing to wrap the line "
        keys = ["space" if c == " " else c for c in (text * 2)[:150]]
        self.scenario("typing", composer, lambda: self.type_keys(keys, 40))
        if self.selected("typing"):
            app.control("type 0 cmd-a backspace")

        # A key a second, each saved as a draft once typing pauses: the
        # frames beyond the keys' own are the saves'.
        self.scenario("draft-save", composer, lambda: self.type_keys(list("drafts"), 1000), 6)
        if self.selected("draft-save"):
            app.control("type 0 cmd-a backspace")

        # Typing beside two long transcripts: the tab split three ways.
        typist = live[4]["session"]

        def split_composer():
            self.split_three(typist)
            app.control(f"click {PANE_X - 150} {COMPOSER_Y}")
            app.control("type 0 cmd-a backspace")
            self.settle(1)
        self.scenario("typing-split", split_composer, lambda: self.type_keys(keys, 40))
        if self.selected("typing-split"):
            app.control("type 0 cmd-a backspace")

        # A long list reply streaming in, in deltas of a few words: its
        # markdown is parsed again as it grows. Measured once: again, it
        # would stream below the first reply.
        streamer = live[5]["session"]

        def stream() -> dict:
            env.chasm("ctl", "act", "send", streamer, f"stream {STREAM_ITEMS} {STREAM_PAUSE_MS}")
            t0 = time.monotonic()
            self.wait_turn(streamer, True, 15)
            self.wait_turn(streamer, False, 300)
            return {"stream_s": round(time.monotonic() - t0, 2)}
        # About eleven deltas an item.
        stream_s = STREAM_ITEMS * STREAM_PAUSE_MS * 11 / 1000
        self.scenario("stream-list", at({"Agent": {"session": streamer}}, w - 20, 2), stream,
                      stream_s, usage=True, sample=self.sample_pids, retries=0)

        # A terminal flooding in a visible pane.
        self.scenario(
            "flood-visible", at({"Terminal": {"terminal": flood_visible["terminal"]}}, PANE_X, 2),
            lambda: self.flood([flood_visible], 4000, 6), 6, usage=True,
            sample=lambda: self.sample_pids(shim=self.shim_of(flood_visible)),
        )

        # The same terminal flooding beside a chat in a split of its tab.
        def beside_flood():
            self.split_tab({"Terminal": {"terminal": flood_visible["terminal"]}}, 2)
            app.control(f"move {PANE_X} {h // 2}")
            self.settle(2)
        self.scenario(
            "chat-beside-flood", beside_flood, lambda: self.flood([flood_visible], 4000, 6), 6,
            usage=True, sample=lambda: self.sample_pids(shim=self.shim_of(flood_visible)),
        )

        # Terminals flooding in panes not shown, with a chat in front.
        hidden = [t for t in m["terminals"] if t["flood"]][1:]
        self.scenario("flood-hidden", at(quiet, w - 20, 2), lambda: self.flood(hidden, 4000, 6),
                      6, usage=True, sample=self.sample_pids)

        # The same terminals once shown, so the app keeps their views, then
        # hidden for longer than it takes to let their views go idle.
        def visited():
            for t in hidden:
                at({"Terminal": {"terminal": t["terminal"]}}, PANE_X, 1)()
            at(quiet, w - 20, 5)()
        self.scenario("flood-visited-hidden", visited, lambda: self.flood(hidden, 4000, 6),
                      6, usage=True, sample=self.sample_pids)

        # Idle again with three agents working, their spinners in the
        # sidebar's first cards after the shown agent's; a `work` prompt
        # keeps a turn open until it is stopped.
        workers = live[1:4]
        if not self.selected("idle-working", "active-working"):
            return
        for s in workers:
            env.chasm("ctl", "act", "send", s["session"], "work")

        def working():
            at(quiet, w - 20, 0)()
            app.control(f"scroll {SIDEBAR_X} {h // 2} 0 100000 1 0")
            self.wait_spinners(len(workers))

        def idle_working() -> dict:
            time.sleep(idle_s)
            return {"spinners": self.spinners()}
        try:
            result = self.scenario("idle-working", working, idle_working, idle_s,
                                   usage=True, sample=self.sample_pids)
            if result and result.get("spinners", 0) < len(workers):
                log(f"idle-working: only {result.get('spinners')} of {len(workers)} "
                    "spinners showed; its frames don't measure them")
            # Idle again with a working chat in front: its "Working" line
            # shimmers and counts the seconds.
            def active() -> None:
                self.wait_turn(workers[0]["session"], True, 15)
                at({"Agent": {"session": workers[0]["session"]}}, w - 20, 3)()
            self.scenario("active-working", active, lambda: time.sleep(idle_s), idle_s,
                          usage=True, sample=self.sample_pids)
        finally:
            for s in workers:
                env.chasm("ctl", "stop-run", s["session"], check=False)
            app.control("back")

    def wait_turn(self, session: str, running: bool, timeout: float) -> None:
        """Waits until SESSION's turn is running, or no longer is."""
        deadline = time.monotonic() + timeout
        while True:
            live = json.loads(self.env.chasm("ctl", "live", session))
            if ("Running" in json.dumps(live["turn"])) == running:
                return
            if time.monotonic() > deadline:
                die(f"{session}'s turn {'did not start' if running else 'did not end'}")
            time.sleep(0.1)

    def wait_items(self, session: str, n: int, timeout: float) -> None:
        """Waits until SESSION's timeline has N items and its turn is
        over."""
        deadline = time.monotonic() + timeout
        while True:
            items = sum(line.startswith("#") for line in
                        self.env.chasm("ctl", "timeline", session).splitlines())
            if items >= n and "Idle" in self.env.chasm("ctl", "live", session):
                return
            if time.monotonic() > deadline:
                die(f"{session} has {items} of {n} timeline items")
            time.sleep(0.2)

    def split_three(self, session: str) -> None:
        """Shows SESSION's tab split into three side by side, with SESSION's
        pane selected; the two right of it are new agents that ran a long,
        tool-heavy turn."""
        self.split_tab({"Agent": {"session": session}}, 3)

    def split_tab(self, binding: dict, panes: int) -> None:
        """Shows the tab of BINDING split into PANES side by side, with
        BINDING's pane selected; the panes added right of it are new agents
        that ran a long, tool-heavy turn."""
        self.show(binding)
        for _ in range(panes):
            layout = json.loads(self.env.chasm("ctl", "layout", "show"))
            found = None
            for row in layout["rows"]:
                wl = row.get("WorktreeLayout")
                for window in (wl or {}).get("windows", []):
                    leaves = list(leaves_of(window["root"]))
                    if any(b == binding for _, b in leaves):
                        found = (wl["worktree"]["path"], window, leaves)
            if not found:
                die(f"no tab shows {binding}")
            path, window, leaves = found
            if len(leaves) >= panes:
                pane = next(p for p, b in leaves if b == binding)
                self.env.chasm("ctl", "layout", "select", path, "--window", window["id"],
                              "--pane", str(pane))
                self.settle(2)
                return
            self.env.chasm("ctl", "layout", "split", path, "--window", window["id"],
                          "--pane", str(leaves[-1][0]), "--new-agent")
            layout = json.loads(self.env.chasm("ctl", "layout", "show"))
            shown = {b["Agent"]["session"] for _, b in leaves if "Agent" in b}
            for row in layout["rows"]:
                for w in (row.get("WorktreeLayout") or {}).get("windows", []):
                    if w["id"] != window["id"]:
                        continue
                    for _, b in leaves_of(w["root"]):
                        new = b.get("Agent", {}).get("session")
                        if new and new not in shown:
                            self.env.chasm("ctl", "act", "send", new, "long")
                            self.wait_items(new, 30, 60)
        die(f"could not split {binding}'s tab")

    def spinners(self) -> int:
        """How many spinners the window turns, as of its last paint."""
        assert self.app
        info = dict(f.split("=", 1) for f in self.app.control("info").split())
        return int(info["spinners"])

    def wait_spinners(self, n: int, timeout: float = 15) -> None:
        """Waits until the window turns N spinners, then for things to
        settle."""
        deadline = time.monotonic() + timeout
        while self.spinners() < n:
            if time.monotonic() > deadline:
                log(f"only {self.spinners()} of {n} spinners show")
                break
            time.sleep(0.25)
        self.settle(2)

    def sample_pids(self, shim: int | None = None) -> dict[str, int]:
        assert self.app
        pids = {"app": self.app.pid, "chasmd": self.env.chasmd_pid() or 0}
        if shim:
            pids["shim"] = shim
        return pids

    def shim_of(self, terminal: dict) -> int | None:
        tail = f"/sessions/{terminal['terminal']}/runs/{terminal['run']}"
        out = subprocess.run(["ps", "-axo", "pid=,command="], capture_output=True, text=True).stdout
        for line in out.splitlines():
            if "/chasm-shim " in line and line.rstrip().endswith(tail):
                return int(line.split()[0])
        log(f"no shim found for {terminal['name']}")
        return None

    def scroll_both(self, x: int, y: int, step: int, count: int) -> dict:
        """COUNT scroll events of STEP pixels 16 ms apart, then as many
        back; a positive STEP moves towards the top."""
        assert self.app
        there = self.app.control(f"scroll {x} {y} 0 {step} {count} 16")
        back = self.app.control(f"scroll {x} {y} 0 {-step} {count} 16")
        return {"input": {"there": there, "back": back}}

    def moves(self, points: list[tuple[int, int]]) -> dict:
        """Moves the pointer through POINTS, 50 ms apart, forcing no
        frames: the window draws only what hover changes."""
        assert self.app
        coords = " ".join(f"{x} {y}" for x, y in points)
        return {"input": self.app.control(f"moves 50 {coords}")}

    def type_keys(self, keys: list[str], interval: int) -> dict:
        assert self.app
        return {"input": self.app.control(f"type {interval} {' '.join(keys)}")}

    def flood(self, terminals: list[dict], rate: int, seconds: int) -> dict:
        ctl = self.env.state / "flood"
        for t in terminals:
            (ctl / f"{t['name']}.done").unlink(missing_ok=True)
            tmp = ctl / f"{t['name']}.go.tmp"
            tmp.write_text(f"{rate} {seconds}")
            tmp.rename(ctl / f"{t['name']}.go")
        sent = {}
        deadline = time.monotonic() + seconds + 30
        for t in terminals:
            done = ctl / f"{t['name']}.done"
            while not done.exists():
                if time.monotonic() > deadline:
                    die(f"{t['name']} did not finish flooding")
                time.sleep(0.05)
            sent[t["name"]] = int(done.read_text())
        # What the app still has to draw of it.
        time.sleep(1)
        return {"offered_lines_per_s": rate, "lines": sent}

    # Lifecycle

    def start_app(self) -> float:
        """Starts the app and returns seconds to its ready line."""
        self.app = App(self.env, self.out / "app.log")
        _, t = self.app.wait_line(r"^chasm-app: ready on channel ")
        return t - self.app.t_spawn

    def run_startup(self, n: int) -> None:
        times = []
        for i in range(n):
            if self.app:
                self.app.quit()
            times.append(self.start_app())
            if i + 1 < n:
                time.sleep(2)
        self.results["lifecycle"]["startup_ready_ms"] = summary_ms(times)
        log(f"startup: {self.results['lifecycle']['startup_ready_ms']}")

    def run_reconnect(self, n: int) -> None:
        app = self.app
        assert app
        times = []
        for _ in range(n):
            old = self.env.chasmd_pid()
            after = len(app.lines)
            t0 = time.monotonic()
            self.env.chasm("ctl", "stop")
            _, t = app.wait_line(r"^chasm-app: ready on channel ", after=after, timeout=60)
            times.append(t - t0)
            new = self.env.chasmd_pid()
            if new is None or new == old:
                die(f"chasmd {old} was not replaced (now {new})")
            time.sleep(2)
        self.results["lifecycle"]["reconnect_ready_ms"] = summary_ms(times)
        log(f"reconnect: {self.results['lifecycle']['reconnect_ready_ms']}")

    def run_rebuild(self, n: int) -> None:
        """Cold cache: chasmd starts with no cache.sqlite and projects every
        ended session again. Done when each has a checkpoint at its run's
        end. The app is closed, so it doesn't start chasmd itself."""
        env = self.env
        expected = {s["session"] for s in self.m["ended"]} | {self.m["code"]["session"]}
        ready, done = [], []
        for i in range(n):
            env.chasm("ctl", "stop")
            for suffix in ("", "-wal", "-shm"):
                (env.data_dir / f"cache.sqlite{suffix}").unlink(missing_ok=True)
            t0 = time.monotonic()
            env.chasm("ctl", "start")
            t1 = time.monotonic()
            sampler = Sampler(self.sample_dir if i == 0 else None, "rebuild",
                              {"chasmd": env.chasmd_pid() or 0}, 8)
            while True:
                if caught_up(env.data_dir / "cache.sqlite", expected):
                    break
                if time.monotonic() - t0 > 300:
                    die("the cache was not rebuilt within 300 s")
                time.sleep(0.02)
            t2 = time.monotonic()
            sampler.wait()
            ready.append(t1 - t0)
            done.append(t2 - t0)
        self.results["lifecycle"]["rebuild_recovered_ms"] = summary_ms(ready)
        self.results["lifecycle"]["rebuild_caught_up_ms"] = summary_ms(done)
        log(f"rebuild: {self.results['lifecycle']['rebuild_caught_up_ms']}")


def leaves_of(node: dict):
    """(pane, binding) of each leaf of a layout window's tree, left to
    right."""
    if "Leaf" in node:
        yield node["Leaf"]["pane"], node["Leaf"]["binding"]
        return
    for v in node.values():
        if isinstance(v, dict):
            yield from leaves_of(v)
        elif isinstance(v, list):
            for c in v:
                if isinstance(c, dict):
                    yield from leaves_of(c)


def caught_up(path: Path, expected: set[str]) -> bool:
    if not path.exists():
        return False
    try:
        db = sqlite3.connect(f"file:{path}?mode=ro", uri=True, timeout=0.1)
        try:
            rows = db.execute(
                "SELECT session_id FROM projection_meta WHERE run_ended = 1"
            ).fetchall()
        finally:
            db.close()
    except sqlite3.Error:
        return False
    return expected <= {r[0] for r in rows}


def summary_ms(seconds: list[float]) -> dict:
    ms = [round(s * 1000, 1) for s in seconds]
    return {"median": round(statistics.median(ms), 1), "min": min(ms), "max": max(ms), "all": ms}


def others(channel: str, own: set[int] = frozenset()) -> dict:
    """chasm processes of other channels and checkouts, which share the
    machine: their count and summed CPU (ps's decaying average, % of a
    core) by binary."""
    out = subprocess.run(["ps", "-axo", "pid=,%cpu=,command="], capture_output=True,
                         text=True).stdout
    counts: dict[str, dict] = {}
    for line in out.splitlines():
        pid, cpu, command = line.split(None, 2)
        exe = command.split(" ", 1)[0].rsplit("/", 1)[-1]
        if (exe not in ("chasm-app", "chasmd", "chasm-shim") or int(pid) in own
                or f"/{channel}/" in command):
            continue
        c = counts.setdefault(exe, {"count": 0, "cpu_pct": 0.0})
        c["count"] += 1
        c["cpu_pct"] = round(c["cpu_pct"] + float(cpu), 1)
    return counts


def machine() -> dict:
    def sysctl(key: str) -> str:
        return subprocess.run(["sysctl", "-n", key], capture_output=True, text=True).stdout.strip()

    def git_out(*args: str) -> str:
        return subprocess.run(["git", "-C", str(ROOT), *args], capture_output=True,
                              text=True).stdout.strip()

    return {
        "cpu": sysctl("machdep.cpu.brand_string"), "ncpu": int(sysctl("hw.ncpu") or 0),
        "mem_gib": round(int(sysctl("hw.memsize") or 0) / 2**30),
        "macos": platform.mac_ver()[0], "commit": git_out("rev-parse", "--short", "HEAD"),
        "dirty": bool(git_out("status", "--porcelain", "--untracked-files=no")),
    }


def cmd_run(args) -> None:
    only = set(args.only.split(",")) if args.only else None
    if only and (unknown := only - set(WINDOW_SCENARIOS)):
        die(f"no such window scenarios: {', '.join(sorted(unknown))}")
    if args.build:
        build(args.profile)
    out = Path(args.out or ROOT / "target" / "bench" / time.strftime("%Y%m%d-%H%M%S"))
    out.mkdir(parents=True, exist_ok=True)
    state = Path(tempfile.mkdtemp(prefix="chasm-bench-")).resolve()
    os.umask(0o077)
    env = Env(state, args.profile)
    bench = None
    results: dict = {"format": FORMAT, "profile": args.profile, "seed": args.seed,
                     "window_size": list(SIZE), "quick": args.quick, "sample": args.sample,
                     "machine": machine(), "started": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
                     "loadavg_start": [round(x, 2) for x in os.getloadavg()],
                     "other_chasm_start": others(env.channel)}
    try:
        log(f"fixture in {state}, channel {env.channel}")
        manifest = make_fixture(env, args.seed)
        results["fixture"] = {
            k: manifest[k]
            for k in ("setup_s", "content_sha256", "seed", "session_new_locked_retries")
        } | {
            "projects": len(manifest["projects"]), "worktrees": len(manifest["worktrees"]),
            "sessions": len(manifest["ended"]) + len(manifest["live"]) + 1,
            "terminals": len(manifest["terminals"]),
        }
        results["fixture"]["big_items"] = [
            sum(line.startswith("#") for line in env.chasm("ctl", "timeline", s["session"]).splitlines())
            for s in manifest["ended"][:BIG_SESSIONS]
        ]
        log(f"fixture: {json.dumps(results['fixture'])}")
        bench = Bench(env, manifest, out, args.sample, args.quick, only)
        n = 1 if args.quick or only else 3
        if not only:
            bench.run_rebuild(n)
        bench.run_startup(n)
        if not args.no_frames:
            bench.run_frames()
        if not only:
            bench.run_reconnect(n)
        results |= bench.results
        results["loadavg_end"] = [round(x, 2) for x in os.getloadavg()]
        results["other_chasm_end"] = others(
            env.channel, {bench.app.pid if bench.app else 0, env.chasmd_pid() or 0})
        path = out / "bench.json"
        path.write_text(json.dumps(results, indent=1) + "\n")
        log(f"wrote {path}")
        print(path)
    finally:
        if args.keep:
            log(f"kept the fixture in {state} on channel {env.channel}; "
                f"remove it with: scripts/bench down {state}")
            # `down` stops chasmd, which the app would start again.
            if bench and bench.app:
                bench.app.quit()
        else:
            teardown(env, bench.app if bench else None)


# ---------------------------------------------------------------------------
# Headless daemon scenarios

# The zsh git wrapper `daemon` puts first on chasmd's PATH while counting:
# it logs each call's start and end (epoch seconds), working directory and
# arguments, then exits with git's status.
GIT_WRAPPER = r'''#!/bin/zsh -f
zmodload zsh/datetime
t0=$EPOCHREALTIME
{real} "$@"
rc=$?
print -r -- "$t0 $EPOCHREALTIME $PWD ${{(j: :)@}}" >> {log}
exit $rc
'''
# Launches the concurrent-launch scenario starts at once.
CONCURRENT_LAUNCHES = 12
# Deltas of the stream reply the stream scenario asks for, and ms between.
DAEMON_STREAM_ITEMS = 300
DAEMON_STREAM_PAUSE_MS = 2


def git_kind(args: str) -> str:
    """The family of a logged git call."""
    if "--git-common-dir" in args:
        return "discover"
    if "worktree list" in args:
        return "worktree_list"
    if "--show-toplevel" in args:
        return "toplevel"
    for kind, marker in (("merge_base", "merge-base"), ("index_path", "--git-path index"),
                         ("untracked", "ls-files"), ("add", " add "), ("diff", " diff ")):
        if marker in f" {args} ":
            return kind
    return "other"


def git_calls(path: Path, since: float = 0.0, until: float = float("inf")) -> list[dict]:
    if not path.exists():
        return []
    calls = []
    for line in path.read_text().splitlines():
        parts = line.split(" ", 3)
        if len(parts) < 4:
            continue
        t0, t1 = float(parts[0]), float(parts[1])
        if since <= t0 <= until:
            calls.append({"t0": t0, "t1": t1, "cwd": parts[2], "kind": git_kind(parts[3])})
    return calls


def git_summary(calls: list[dict]) -> dict:
    kinds: dict[str, int] = {}
    for c in calls:
        kinds[c["kind"]] = kinds.get(c["kind"], 0) + 1
    catalog = sum(n for k, n in kinds.items() if k in ("discover", "worktree_list", "toplevel"))
    return {"total": len(calls), "catalog": catalog, "diff": len(calls) - catalog,
            "kinds": dict(sorted(kinds.items()))}


def bsd_syscalls(pid: int) -> int | None:
    """Cumulative BSD system calls of `pid`, from top."""
    out = subprocess.run(["top", "-l", "1", "-pid", str(pid), "-stats", "pid,sysbsd"],
                         capture_output=True, text=True).stdout
    for line in reversed(out.splitlines()):
        parts = line.split()
        if len(parts) == 2 and parts[0] == str(pid):
            try:
                return int(parts[1].rstrip("+"))
            except ValueError:
                return None
    return None


class DaemonBench:
    """chasmd alone on the fixture, without the app: startup and its git
    calls, session launches, a stream's cost, cache rebuild, idle CPU and
    common `chasm ctl` commands."""

    def __init__(self, env: Env, manifest: dict, out: Path, sample: bool):
        self.env, self.m, self.out = env, manifest, out
        self.sample_dir = out if sample else None
        self.results: dict = {"daemon": {}}
        self.r = self.results["daemon"]
        self.git_log = env.state / "git-calls.log"
        wrap = env.state / "gitwrap"
        wrap.mkdir(exist_ok=True)
        real = shutil.which("git")
        if not real:
            die("no git on PATH")
        (wrap / "git").write_text(GIT_WRAPPER.format(real=real, log=self.git_log))
        (wrap / "git").chmod(0o755)
        self.plain_path = env.env["PATH"]
        self.wrapped_path = f"{wrap}:{self.plain_path}"

    def restart(self, counting: bool) -> float:
        """Restarts chasmd, its git calls logged if `counting`; returns
        seconds `ctl start` took."""
        env = self.env
        env.chasm("ctl", "stop")
        env.env["PATH"] = self.wrapped_path if counting else self.plain_path
        t0 = time.monotonic()
        env.chasm("ctl", "start")
        return time.monotonic() - t0

    def quiet(self, settle: float = 3.0, timeout: float = 120) -> None:
        """Waits until no git call has started or ended for `settle` s."""
        deadline = time.monotonic() + timeout
        last = -1.0
        while time.monotonic() < deadline:
            size = self.git_log.stat().st_size if self.git_log.exists() else 0
            if size == last:
                return
            last = size
            time.sleep(settle)
        log("git calls did not settle")

    def run_startup(self, n: int) -> None:
        """chasmd started on the warm fixture: `ctl start`'s time and the
        git calls of its catalog and diff stats until they stop."""
        runs = []
        for _ in range(n):
            self.git_log.unlink(missing_ok=True)
            wall0 = time.time()
            ready = self.restart(counting=True)
            self.quiet()
            calls = git_calls(self.git_log, wall0)
            catalog = [c for c in calls if c["kind"] in ("discover", "worktree_list", "toplevel")]
            runs.append({
                "ready_ms": round(ready * 1000, 1),
                "catalog_done_ms": round((max(c["t1"] for c in catalog) - wall0) * 1000, 1)
                if catalog else None,
                "git_done_ms": round((max(c["t1"] for c in calls) - wall0) * 1000, 1)
                if calls else None,
                "git": git_summary(calls),
            })
        self.r["startup"] = {
            "ready_ms": summary_ms([x["ready_ms"] / 1000 for x in runs]),
            "catalog_done_ms": summary_ms([x["catalog_done_ms"] / 1000 for x in runs
                                           if x["catalog_done_ms"] is not None] or [0]),
            "git_done_ms": summary_ms([x["git_done_ms"] / 1000 for x in runs
                                       if x["git_done_ms"] is not None] or [0]),
            "git": runs[-1]["git"],
        }
        log(f"startup: {json.dumps(self.r['startup'])}")

    def new_session(self, cwd: str) -> subprocess.CompletedProcess:
        return subprocess.run([str(self.env.bin / "chasm"), "ctl", "session", "new", "--cwd", cwd],
                              env=self.env.env, capture_output=True, text=True, timeout=120)

    def run_launch(self, n: int) -> None:
        """`chasm ctl session new` one at a time in linked worktrees on a
        quiet chasmd: its time, and the git calls made while it ran."""
        linked = [w["path"] for w in self.m["worktrees"] if w["branch"] != "main"]
        self.restart(counting=True)
        self.quiet()
        times, counts, last = [], [], {}
        for i in range(n):
            cwd = linked[(i * 7) % len(linked)]
            wall0 = time.time()
            t0 = time.monotonic()
            p = self.new_session(cwd)
            t = time.monotonic() - t0
            wall1 = time.time()
            if p.returncode != 0:
                die(f"session new --cwd {cwd} failed: {p.stderr.strip()}")
            times.append(t)
            calls = git_calls(self.git_log, wall0, wall1)
            last = git_summary(calls)
            counts.append(last["catalog"])
            self.quiet(settle=1.0)
        self.r["launch"] = {
            "ms": summary_ms(times),
            "catalog_git_calls": {"median": statistics.median(counts), "all": counts},
            "git_last": last,
        }
        log(f"launch: {json.dumps(self.r['launch'])}")

    def run_concurrent(self) -> None:
        """Sessions launched at once while stops land: how many chasmd
        refused with "database is locked"."""
        linked = [w["path"] for w in self.m["worktrees"] if w["branch"] != "main"]
        self.restart(counting=False)
        results: list[subprocess.CompletedProcess] = []
        lock = threading.Lock()

        def launch(cwd: str) -> None:
            p = self.new_session(cwd)
            with lock:
                results.append(p)

        threads = [threading.Thread(target=launch, args=(linked[i % len(linked)],))
                   for i in range(CONCURRENT_LAUNCHES)]
        t0 = time.monotonic()
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        wall = time.monotonic() - t0
        failed = [p.stderr.strip() for p in results if p.returncode != 0]
        locked = sum("database is locked" in e for e in failed)
        # Stop each new session's run, all at once.
        started = [(m.group(1), r.group(1)) for p in results if p.returncode == 0
                   for m in [re.search(r"^session=(\S+)", p.stdout, re.M)]
                   for r in [re.search(r"^run=(\S+)", p.stdout, re.M)] if m and r]
        stop_failed: list[str] = []

        def stop(session: str, run: str) -> None:
            p = subprocess.run([str(self.env.bin / "chasm"), "ctl", "stop-run", session, run],
                               env=self.env.env, capture_output=True, text=True, timeout=60)
            if p.returncode != 0:
                with lock:
                    stop_failed.append(p.stderr.strip())

        stops = [threading.Thread(target=stop, args=s) for s in started]
        for t in stops:
            t.start()
        for t in stops:
            t.join()
        self.r["concurrent_launch"] = {
            "launches": CONCURRENT_LAUNCHES, "failed": len(failed), "locked": locked,
            "stop_failed": len(stop_failed),
            "stop_locked": sum("database is locked" in e for e in stop_failed),
            "wall_ms": round(wall * 1000, 1), "errors": sorted(set(failed + stop_failed))[:5],
        }
        log(f"concurrent: {json.dumps(self.r['concurrent_launch'])}")

    def run_stream(self, watch: bool) -> None:
        """One live session streams a long reply in small deltas, nobody
        subscribed (or a `ctl watch` of its timeline): chasmd's CPU and BSD
        system calls over it, and per output line."""
        env = self.env
        session = self.m["live"][0]["session"]
        pid = env.chasmd_pid() or 0
        watcher = None
        if watch:
            watcher = subprocess.Popen([str(env.bin / "chasm"), "ctl", "watch", f"timeline:{session}"],
                                       env=env.env, stdout=subprocess.DEVNULL,
                                       stderr=subprocess.DEVNULL)
            time.sleep(1.0)
        out_log = next((env.data_dir / "sessions" / session / "runs").glob("*/out.bin"), None)
        lines0 = out_log.read_bytes().count(b"\n") if out_log else 0
        s0, c0 = proc_stats([pid]).get(pid, (0.0, 0))[0], bsd_syscalls(pid)
        t0 = time.monotonic()
        sampler = Sampler(self.sample_dir, f"stream{'-watched' if watch else ''}",
                          {"chasmd": pid}, DAEMON_STREAM_ITEMS * DAEMON_STREAM_PAUSE_MS * 11 / 1000)
        env.chasm("ctl", "act", "send", session,
                 f"stream {DAEMON_STREAM_ITEMS} {DAEMON_STREAM_PAUSE_MS}")
        deadline = time.monotonic() + 300
        seen_running = False
        while time.monotonic() < deadline:
            running = "Running" in json.dumps(json.loads(env.chasm("ctl", "live", session))["turn"])
            seen_running |= running
            if seen_running and not running:
                break
            time.sleep(0.1)
        wall = time.monotonic() - t0
        sampler.wait()
        s1, c1 = proc_stats([pid]).get(pid, (0.0, 0))[0], bsd_syscalls(pid)
        if watcher:
            watcher.terminate()
            watcher.wait()
        out_log = next((env.data_dir / "sessions" / session / "runs").glob("*/out.bin"), None)
        lines = (out_log.read_bytes().count(b"\n") if out_log else 0) - lines0
        cpu = s1 - s0
        sys_ = (c1 - c0) if c0 is not None and c1 is not None else None
        key = "stream_watched" if watch else "stream"
        self.r[key] = {
            "lines": lines, "wall_s": round(wall, 2), "cpu_s": round(cpu, 3),
            "cpu_us_per_line": round(cpu * 1e6 / lines, 1) if lines else None,
            "bsd_syscalls": sys_,
            "bsd_syscalls_per_line": round(sys_ / lines, 1) if lines and sys_ is not None else None,
        }
        log(f"{key}: {json.dumps(self.r[key])}")

    def run_rebuild(self, n: int) -> None:
        """Cold cache: chasmd starts without cache.sqlite and projects every
        ended session again, until each has a checkpoint at its run's end."""
        env = self.env
        env.env["PATH"] = self.plain_path
        expected = {s["session"] for s in self.m["ended"]} | {self.m["code"]["session"]}
        done, cpu = [], []
        for i in range(n):
            env.chasm("ctl", "stop")
            for suffix in ("", "-wal", "-shm"):
                (env.data_dir / f"cache.sqlite{suffix}").unlink(missing_ok=True)
            t0 = time.monotonic()
            env.chasm("ctl", "start")
            pid = env.chasmd_pid() or 0
            sampler = Sampler(self.sample_dir if i == 0 else None, "daemon-rebuild",
                              {"chasmd": pid}, 8)
            while not caught_up(env.data_dir / "cache.sqlite", expected):
                if time.monotonic() - t0 > 300:
                    die("the cache was not rebuilt within 300 s")
                time.sleep(0.02)
            done.append(time.monotonic() - t0)
            cpu.append(proc_stats([pid]).get(pid, (0.0, 0))[0])
            sampler.wait()
        self.r["rebuild"] = {"caught_up_ms": summary_ms(done),
                             "chasmd_cpu_s": round(statistics.median(cpu), 2)}
        log(f"rebuild: {json.dumps(self.r['rebuild'])}")

    def run_cli(self, n: int) -> None:
        """Common `chasm ctl` commands on a quiet chasmd: wall time of each,
        the commands interleaved, stdout to /dev/null."""
        env = self.env
        env.env["PATH"] = self.plain_path
        big = self.m["ended"][0]["session"]
        live = self.m["live"][0]["session"]
        wt = next(w["path"] for w in self.m["worktrees"] if w["branch"] != "main")
        commands = {
            "status": ["status"],
            "live": ["live", live],
            "peek": ["peek", live],
            "timeline_big": ["timeline", big],
            "tail_big": ["tail", "--follow", big],
            "layout_show": ["layout", "show"],
            "layout_select": ["layout", "select", wt],
        }
        times: dict[str, list[float]] = {k: [] for k in commands}
        for i in range(n + 1):
            for name, args in commands.items():
                t0 = time.monotonic()
                p = subprocess.run([str(env.bin / "chasm"), "ctl", *args], env=env.env,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                                   text=True, timeout=120)
                t = time.monotonic() - t0
                if p.returncode != 0:
                    die(f"chasm ctl {' '.join(args)} failed: {p.stderr.strip()}")
                if i:  # the first round warms up
                    times[name].append(t)
        self.r["cli"] = {name: {"median_ms": round(statistics.median(t) * 1000, 2),
                                "p95_ms": round(pct([x * 1000 for x in t], 0.95) or 0, 2)}
                         for name, t in times.items()}
        log(f"cli: {json.dumps(self.r['cli'])}")

    def run_idle(self, seconds: float) -> None:
        """chasmd with nothing to do, its live agents waiting for prompts."""
        env = self.env
        env.env["PATH"] = self.plain_path
        env.chasm("ctl", "stop")
        env.chasm("ctl", "start")
        time.sleep(10)
        pid = env.chasmd_pid() or 0
        s0, c0 = proc_stats([pid])[pid][0], bsd_syscalls(pid)
        time.sleep(seconds)
        s1, c1 = proc_stats([pid])[pid][0], bsd_syscalls(pid)
        self.r["idle"] = {
            "seconds": seconds, "cpu_pct": round(100 * (s1 - s0) / seconds, 3),
            "bsd_syscalls_per_s": round((c1 - c0) / seconds, 1)
            if c0 is not None and c1 is not None else None,
        }
        log(f"idle: {json.dumps(self.r['idle'])}")


def cmd_daemon(args) -> None:
    if args.build:
        build(args.profile, app=False)
    out = Path(args.out or ROOT / "target" / "bench" / ("daemon-" + time.strftime("%Y%m%d-%H%M%S")))
    out.mkdir(parents=True, exist_ok=True)
    state = Path(tempfile.mkdtemp(prefix="chasm-bench-")).resolve()
    os.umask(0o077)
    env = Env(state, args.profile, Path(args.bin).resolve() if args.bin else None)
    results: dict = {"format": FORMAT, "profile": args.profile, "seed": args.seed,
                     "quick": args.quick, "sample": args.sample, "machine": machine(), "started": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
                     "loadavg_start": [round(x, 2) for x in os.getloadavg()],
                     "other_chasm_start": others(env.channel)}
    try:
        log(f"fixture in {state}, channel {env.channel}")
        manifest = make_fixture(env, args.seed)
        results["fixture"] = {k: manifest[k] for k in
                              ("setup_s", "session_new_locked_retries", "content_sha256")}
        bench = DaemonBench(env, manifest, out, args.sample)
        n = 1 if args.quick else 3
        steps = {
            "rebuild": lambda: bench.run_rebuild(n),
            "startup": lambda: bench.run_startup(n),
            "idle": lambda: bench.run_idle(10 if args.quick else 30),
            "stream": lambda: (bench.run_stream(watch=False), bench.run_stream(watch=True)),
            "launch": lambda: bench.run_launch(5 if args.quick else 10),
            "concurrent": bench.run_concurrent,
            "cli": lambda: bench.run_cli(10 if args.quick else 30),
        }
        only = args.only.split(",") if args.only else list(steps)
        if unknown := set(only) - set(steps):
            die(f"no such daemon scenarios: {', '.join(sorted(unknown))}")
        for name in only:
            steps[name]()
        results |= bench.results
        results["loadavg_end"] = [round(x, 2) for x in os.getloadavg()]
        path = out / "bench.json"
        path.write_text(json.dumps(results, indent=1) + "\n")
        log(f"wrote {path}")
        print(path)
    finally:
        if args.keep:
            log(f"kept the fixture in {state} on channel {env.channel}; "
                f"remove it with: scripts/bench down {state}")
        else:
            teardown(env)


# ---------------------------------------------------------------------------
# Rewinding a long session

# The session `rewind` measures: this many runs of this many turns, and in
# all, about this much output of its agent and this much transcript.
REWIND_RUNS = 5
REWIND_TURNS = 24
REWIND_OUT_MB = 300
REWIND_TRANSCRIPT_MB = 160
# How long its agent takes to exit once it gets SIGTERM.
REWIND_EXIT_MS = 500


def rewind_script(sid: str, cwd: Path, rng: random.Random, run: int, first: bool) -> str:
    """A run of the session: each turn takes a prompt chasm sends, prints
    many tool calls, changes a file and appends the prompt and its reply to
    the transcript as claude does."""
    script = Script(sid, str(cwd), rng)
    script.n = run * 1_000_000
    steps: list[str] = []
    transcript = f"$FAKE_CLAUDE_DIR/projects/-p/{sid}.jsonl"
    parent = f"bulk-{run}" if first else f"reply-{run - 1}-{REWIND_TURNS - 1}"
    calls = 20
    size = REWIND_OUT_MB * 1_000_000 // (REWIND_RUNS * REWIND_TURNS * calls)
    if first:
        parent = "bulk-last"
    for turn in range(REWIND_TURNS):
        uuid = f"00000000-0000-4000-8000-{run * 1000 + turn:012d}"
        reply = f"reply-{run}-{turn}"
        steps.append(f"### prompt {uuid}")
        script.lines = []
        script.emit({
            "type": "system", "subtype": "init", "cwd": str(cwd), "session_id": sid,
            "tools": ["Bash", "Read", "Edit"], "model": "claude-haiku-5-5",
            "permissionMode": "default", "uuid": f"init-{run}-{turn}",
        })
        script.emit({
            "type": "user", "message": {"role": "user", "content": f"Prompt {run}-{turn}"},
            "session_id": sid, "parent_tool_use_id": None, "uuid": uuid, "isReplay": True,
        })
        for _ in range(calls):
            script.tool("Bash", {"command": f"cat {rng.choice(WORDS)}.log"},
                        "\n".join(script.words(12, 12) for _ in range(size // 80)))
        script.assistant({"type": "text", "text": script.words(20, 60)})
        script.emit({
            "type": "result", "subtype": "success", "is_error": False, "result": "",
            "terminal_reason": "completed", "stop_reason": "end_turn", "num_turns": 1,
            "session_id": sid,
        })
        entries = [
            {"type": "user", "sessionId": sid, "uuid": uuid, "parentUuid": parent,
             "message": {"role": "user", "content": f"Prompt {run}-{turn}"}},
            {"type": "assistant", "sessionId": sid, "uuid": reply, "parentUuid": uuid,
             "message": {"role": "assistant", "stop_reason": "end_turn",
                         "content": [{"type": "text", "text": "done"}]}},
        ]
        parent = reply
        steps += [f"### append {transcript} {json.dumps(e, separators=(',', ':'))}"
                  for e in entries]
        steps.append(f"### write {cwd / 'notes.txt'} {json.dumps(f'{run}-{turn}')}")
        steps += script.lines
    if run + 1 < REWIND_RUNS:
        steps.append("### exit 0")
    else:
        steps.append("### eof")
    return "\n".join(steps) + "\n"


class RewindBench(Bench):
    """Rewinds a long session in the app, from its keys to what is drawn."""

    def make(self, seed: int) -> None:
        env, rng = self.env, random.Random(seed)
        env.fake.mkdir(parents=True)
        self.repo = repo = env.state / "atlas"
        git("init", "-q", "-b", "main", str(repo))
        (repo / "notes.txt").write_text("before")
        git("-C", str(repo), "add", ".")
        git("-C", str(repo), "-c", "user.name=bench", "-c", "user.email=bench@example.invalid",
            "commit", "-q", "-m", "initial commit")
        sid = sid_for(rng)
        for run in range(REWIND_RUNS):
            (env.fake / f"script-{run}").write_text(rewind_script(sid, repo, rng, run, run == 0))
        # Every rewound run is a fork that answers by itself.
        (env.fake / "script-default").write_text("### respond\n")
        transcript = env.fake / "projects" / "-p" / f"{sid}.jsonl"
        transcript.parent.mkdir(parents=True)
        words = [" ".join(rng.choice(WORDS) for _ in range(2500)) for _ in range(20)]
        with transcript.open("w") as f:
            parent, written, n = None, 0, 0
            while written < REWIND_TRANSCRIPT_MB * 1_000_000:
                uuid = f"bulk-{n}"
                n += 1
                written += f.write(json.dumps({
                    "type": "user", "sessionId": sid, "uuid": uuid, "parentUuid": parent,
                    "message": {"role": "user", "content": [{
                        "type": "tool_result", "tool_use_id": f"t{n}",
                        "content": words[n % len(words)]}]},
                }) + "\n")
                parent = uuid
            f.write(json.dumps({
                "type": "assistant", "sessionId": sid, "uuid": "bulk-last", "parentUuid": parent,
                "message": {"role": "assistant", "stop_reason": "end_turn", "content": []},
            }) + "\n")
        fake = env.state / "claude"
        # Asked to end, it takes a while, as claude does.
        fake.write_text(f"#!/usr/bin/env bash\n"
                        f"trap 'sleep {REWIND_EXIT_MS / 1000}; exit 143' TERM\n"
                        f"FAKE_CLAUDE_DIR={env.fake} {env.bin / 'fake-claude'} \"$@\" <&0 &\n"
                        f"wait $!\n")
        fake.chmod(0o755)
        env.chasm("ctl", "start")
        env.chasm("ctl", "project", "add", str(repo))
        out = env.chasm("ctl", "session", "new", "--cwd", str(repo))
        self.session = re.search(r"^session=(\S+)", out, re.M).group(1)
        for run in range(REWIND_RUNS):
            for turn in range(REWIND_TURNS):
                env.chasm("ctl", "act", "send", self.session, f"Prompt {run}-{turn}")
                self.wait_last(run + 1, turn + 1)
        runs = env.data_dir / "sessions" / self.session
        self.results["fixture"] = {
            "transcript_mb": round(transcript.stat().st_size / 1e6, 1),
            "runs_mb": round(sum(p.stat().st_size for p in runs.rglob("out.bin*")) / 1e6, 1),
            "items": sum(line.startswith("#") for line in
                         env.chasm("ctl", "timeline", self.session).splitlines()),
        }
        log(f"fixture: {json.dumps(self.results['fixture'])}")

    def wait_last(self, run: int, n: int, timeout: float = 15) -> None:
        """Waits until turn N of the session's run RUN ended, and, after its
        last but in the last run, the run too."""
        ends = n == REWIND_TURNS and run < REWIND_RUNS
        deadline = time.monotonic() + timeout
        while True:
            live = json.loads(self.env.chasm("ctl", "live", self.session))
            last = live.get("last_turn") or {}
            if "Idle" in json.dumps(live["turn"]) and last == {"run": run, "n": n} and (
                    not ends or "Ended" in live["run"]):
                return
            if time.monotonic() > deadline:
                die(f"turn {n} of run {run} did not end: {json.dumps(live)[:400]}")
            time.sleep(0.02)

    def db(self, sql: str, *args) -> list:
        with sqlite3.connect(f"file:{self.env.data_dir / 'chasm.sqlite'}?mode=ro", uri=True,
                             timeout=5) as db:
            return db.execute(sql, args).fetchall()

    def seen(self, target: str, t0: float) -> float:
        """Ms from T0 until TARGET is on screen."""
        deadline = time.monotonic() + 30
        while True:
            answer = self.app.control(f"wait-id {target}", check=False)
            if not answer.startswith("error"):
                return round((time.monotonic() - t0) * 1000, 1)
            if time.monotonic() > deadline:
                die(f"{target} did not show: {answer}")

    def rewind_once(self, up: int, at_once: bool = False) -> dict:
        """Opens the dock on the UP-th latest prompt, rewinds to it, and
        sends the prompt it drafts: as soon as it shows if AT_ONCE, or once
        the agent cut off is gone."""
        app = self.app
        records = len(list(self.env.fake.glob("record-*")))
        rewinds = self.db("SELECT COUNT(*) FROM session_rewinds")[0][0]
        app.control("keys escape")
        t0 = time.monotonic()
        app.control("keys escape " + " ".join(["up"] * up))
        out = {"open_to_preview": self.seen("rewind-files-too", t0)}
        time.sleep(0.3)
        t0, wall0 = time.monotonic(), time.time() * 1000
        app.control("type 0 enter")
        # The composer is back with the prompt, and the transcript ends in
        # the rewind's notice: each is waited for on its own connection.
        times: dict[str, float] = {}

        def watch(name: str, target: str) -> None:
            times[name] = self.seen(target, t0)

        watchers = [threading.Thread(target=watch, args=a) for a in
                    (("enter_to_draft", "composer-send"), ("enter_to_cut", "undo-rewind"))]
        for w in watchers:
            w.start()
        while self.db("SELECT COUNT(*) FROM session_rewinds")[0][0] == rewinds:
            time.sleep(0.002)
        out["enter_to_commit"] = round((time.monotonic() - t0) * 1000, 1)
        for w in watchers:
            w.join()
        out |= times
        if at_once:
            app.control("type 0 enter")
            started = self.next_run(records, 10)
            out["enter_to_next_agent"] = started and round((started - t0) * 1000, 1)
            return out
        while self.db("SELECT COUNT(*) FROM sessions s LEFT JOIN runs r ON "
                      "r.session_id = s.session_id AND r.run_id = s.current_run "
                      "WHERE s.session_id = ? AND r.ended_at IS NULL", self.session)[0][0]:
            time.sleep(0.002)
        out["enter_to_agent_exit"] = round((time.monotonic() - t0) * 1000, 1)
        time.sleep(0.5)
        t0 = time.monotonic()
        app.control("type 0 enter")
        started = self.next_run(records, 30) or die("the next run did not start")
        out["send_to_agent_start"] = round((started - t0) * 1000, 1)
        return out

    def next_run(self, records: int, timeout: float) -> float | None:
        """When an agent after the first RECORDS started, if it did."""
        deadline = time.monotonic() + timeout
        while len(list(self.env.fake.glob("record-*"))) == records:
            if time.monotonic() > deadline:
                return None
            time.sleep(0.002)
        return time.monotonic()

    def run_rewinds(self, n: int) -> None:
        self.app = App(self.env, self.out / "app.log", CHASM_DEV_TARGETS="1")
        self.app.wait_line(r"^chasm-app: ready on channel ")
        self.app.control("size 1360x860")
        self.show_session(self.session)
        time.sleep(2)
        runs = []
        for i in range(n):
            # The first is to the latest prompt, the others further back.
            runs.append(self.rewind_once(1 + i))
            log(f"rewind {i + 1}: {json.dumps(runs[-1])}")
            self.wait_turn(self.session, False, 30)
            time.sleep(1)
        # The user has the prompt back and sends it without a pause.
        self.results["at_once"] = self.rewind_once(2, at_once=True)
        log(f"sent at once: {json.dumps(self.results['at_once'])}")
        self.results["rewind"] = runs


def cmd_rewind(args) -> None:
    if args.build:
        build(args.profile, features="dev-control,demo-capture")
    out = Path(args.out or ROOT / "target" / "bench" / ("rewind-" + time.strftime("%Y%m%d-%H%M%S")))
    out.mkdir(parents=True, exist_ok=True)
    state = Path(tempfile.mkdtemp(prefix="chasm-bench-")).resolve()
    os.umask(0o077)
    env = Env(state, args.profile, Path(args.bin).resolve() if args.bin else None)
    # The machine's own config, its profiles among it, stays out of it.
    (state / "config").write_text("")
    env.env["CHASM_CONFIG"] = str(state / "config")
    bench = RewindBench(env, {}, out, False, True)
    try:
        t0 = time.monotonic()
        bench.make(args.seed)
        log(f"set up in {time.monotonic() - t0:.1f} s")
        bench.run_rewinds(args.count)
        path = out / "bench.json"
        path.write_text(json.dumps(bench.results, indent=1) + "\n")
        print(path)
    finally:
        log_file = env.data_dir / "chasmd.log"
        if log_file.exists():
            shutil.copy(log_file, out / "chasmd.log")
        if args.keep:
            log(f"kept the fixture in {state}")
        else:
            teardown(env, bench.app)


def cmd_fixture(args) -> None:
    state = Path(args.state)
    state.mkdir(parents=True, exist_ok=True)
    state = state.resolve()
    if any(state.iterdir()):
        die(f"{state} is not empty")
    os.umask(0o077)
    env = Env(state, args.profile)
    try:
        manifest = make_fixture(env, args.seed)
    except BaseException:
        teardown(env)
        raise
    print(json.dumps({"channel": env.channel, "setup_s": manifest["setup_s"]}))


def cmd_down(args) -> None:
    state = Path(args.state).resolve()
    if not (state / "manifest.json").exists() and not (state / "fake").exists():
        die(f"{state} holds no bench fixture")
    teardown(Env(state, args.profile))


# ---------------------------------------------------------------------------
# Comparing and reporting

# Two runs agree on a metric when |a - b| <= max(floor, rel * mean(a, b)),
# with (rel, floor) by the metric's last part, or by its last two for a
# more specific one. Frame percentiles count only from MIN_FRAMES frames.
MIN_FRAMES = 30
TOLERANCES = {
    # The sum over some 26 small processes, which moves more than one does.
    "shims.rss_mib": (0.20, 8.0),
    "p50_ms": (0.15, 0.5), "p95_ms": (0.25, 1.0), "per_s": (0.25, 2.0),
    "cpu_pct": (0.25, 1.0), "rss_mib": (0.10, 8.0),
    "median": (0.20, 50.0),
    # `scripts/bench daemon`.
    "calls": (0.05, 2.0), "catalog_git.calls": (0.0, 0.0), "failures": (0.0, 0.0),
    "ms.median": (0.20, 10.0), "cpu_us_per_line": (0.20, 5.0),
    "syscalls_per_line": (0.10, 0.5), "wall_ms": (0.25, 100.0), "median_ms": (0.20, 1.0),
}


def flat(results: dict) -> dict[str, float]:
    out = {}
    for name, s in results.get("scenarios", {}).items():
        for k in ("p50_ms", "p95_ms", "per_s"):
            if k != "per_s" and s["frames"]["count"] < MIN_FRAMES:
                continue
            if s["frames"].get(k) is not None:
                out[f"{name}.frames.{k}"] = s["frames"][k]
        for group, u in s.get("usage", {}).items():
            if isinstance(u, dict):
                for k in ("cpu_pct", "rss_mib"):
                    out[f"{name}.{group}.{k}"] = u[k]
    for name, s in results.get("lifecycle", {}).items():
        out[f"{name}.median"] = s["median"]
    d = results.get("daemon", {})
    for step, key in (("rebuild", "caught_up_ms"), ("startup", "ready_ms"),
                      ("startup", "catalog_done_ms"), ("startup", "git_done_ms"),
                      ("launch", "ms")):
        if step in d:
            out[f"{step}.{key}.median"] = d[step][key]["median"]
    if "startup" in d:
        out["startup.git.calls"] = d["startup"]["git"]["total"]
    if "launch" in d:
        out["launch.catalog_git.calls"] = d["launch"]["catalog_git_calls"]["median"]
    if "idle" in d:
        out["idle.chasmd.cpu_pct"] = d["idle"]["cpu_pct"]
    for step in ("stream", "stream_watched"):
        # None when the stream printed nothing or `top` gave no count: then
        # the metric is missing, which fails the comparison.
        for k, name in (("cpu_us_per_line", "cpu_us_per_line"),
                        ("bsd_syscalls_per_line", "syscalls_per_line")):
            if d.get(step, {}).get(k) is not None:
                out[f"{step}.{name}"] = d[step][k]
    if c := d.get("concurrent_launch"):
        out["concurrent_launch.wall_ms"] = c["wall_ms"]
        for k in ("launches", "failed", "locked", "stop_failed", "stop_locked"):
            out[f"concurrent_launch.{k}.failures"] = c[k]
    for name, c in d.get("cli", {}).items():
        out[f"cli.{name}.median_ms"] = c["median_ms"]
    return out


def cmd_compare(args) -> None:
    a, b = (json.loads(Path(p).read_text()) for p in (args.a, args.b))
    if ("daemon" in a) != ("daemon" in b):
        die("only one of the runs is of `scripts/bench daemon`")
    for what in ("format", "window_size", "quick", "sample", "seed"):
        if a.get(what) != b.get(what):
            die(f"the runs differ in {what}: {a.get(what)} and {b.get(what)}")
    if a["fixture"].get("content_sha256") != b["fixture"].get("content_sha256"):
        die("the runs used different fixtures")
    fa, fb = flat(a), flat(b)
    skipped = set()
    for run, path in ((a, args.a), (b, args.b)):
        for name, sc in run.get("scenarios", {}).items():
            if sc.get("contaminated"):
                print(f"skip {name}: contaminated by the user's pointer in {path}")
                skipped.add(name)
    missing = 0
    rows = []
    for key in sorted((fa.keys() | fb.keys())):
        if key.split(".", 1)[0] in skipped:
            continue
        if key not in fa or key not in fb:
            print(f"MISS {key:42} only in {args.a if key in fa else args.b}")
            missing += 1
            continue
        rel, floor = TOLERANCES.get(".".join(key.rsplit(".", 2)[1:])) or TOLERANCES[
            key.rsplit(".", 1)[1]]
        x, y = fa[key], fb[key]
        limit = max(floor, rel * (x + y) / 2)
        ok = abs(x - y) <= limit
        rows.append((key, x, y, limit, ok))
    for key, x, y, limit, ok in rows:
        print(f"{'ok  ' if ok else 'MISS'} {key:42} {x:10.2f} {y:10.2f}  ±{limit:.2f}")
    passed = sum(ok for *_, ok in rows)
    print(f"{passed}/{len(rows) + missing} within tolerance"
          + (f"; skipped, so not shown to agree: {', '.join(sorted(skipped))}" if skipped else ""))
    sys.exit(1 if passed < len(rows) + missing or skipped else 0)


def cmd_report(args) -> None:
    runs = [json.loads(Path(p).read_text()) for p in args.files]
    head = "| scenario | " + " | ".join(f"run {i + 1}" for i in range(len(runs))) + " |"

    def names(key: str) -> list[str]:
        """The names under KEY in any run, a run with --only having fewer."""
        return list(dict.fromkeys(name for r in runs for name in r.get(key, {})))

    def percent(value: float | None) -> str:
        return f"{value:g}%" if value is not None else "—"

    print("| frames: count, per s, p50 / p95 / max ms, draws over 60 Hz / 120 Hz budgets "
          + head[len("| scenario "):])
    print("|---" * (len(runs) + 1) + "|")
    for name in names("scenarios"):
        cells = []
        for r in runs:
            sc = r["scenarios"].get(name)
            if not sc:
                cells.append("—")
                continue
            f = sc["frames"]
            note = []
            if sc.get("attempts", 1) > 1:
                note.append(f"attempt {sc['attempts']}")
            if sc.get("contaminated"):
                note.append(f"contaminated: pointer over {sc['pointer_over_s']} s")
            cells.append(f"{f['count']}, {f['per_s']}/s, {f['p50_ms']} / {f['p95_ms']} / {f['max_ms']}"
                         f", {percent(f.get('over_60hz_pct'))} / {percent(f.get('over_120hz_pct'))}"
                         + (f" ({', '.join(note)})" if note else ""))
        print(f"| {name} | " + " | ".join(cells) + " |")
    print()
    print("| usage: CPU % of a core, RSS MiB " + head[len("| scenario "):])
    print("|---" * (len(runs) + 1) + "|")
    for name in names("scenarios"):
        if not any("usage" in r["scenarios"].get(name, {}) for r in runs):
            continue
        for group in ("app", "chasmd", "shims"):
            cells = []
            for r in runs:
                if "usage" not in r["scenarios"].get(name, {}):
                    cells.append("—")
                    continue
                u = r["scenarios"][name]["usage"][group]
                extra = f" ({u['count']}, max {u.get('cpu_max_pct')}%)" if group == "shims" else ""
                cells.append(f"{u['cpu_pct']}%, {u['rss_mib']} MiB{extra}")
            print(f"| {name} {group} | " + " | ".join(cells) + " |")
    print()
    print("| lifecycle ms: median (min-max) " + head[len("| scenario "):])
    print("|---" * (len(runs) + 1) + "|")
    for name in names("lifecycle"):
        cells = [f"{r['lifecycle'][name]['median']} ({r['lifecycle'][name]['min']}-"
                 f"{r['lifecycle'][name]['max']})" if name in r.get("lifecycle", {}) else "—"
                 for r in runs]
        print(f"| {name} | " + " | ".join(cells) + " |")


# ---------------------------------------------------------------------------
# Profiles

WAITS = ("mach_msg2_trap", "__psynch_cvwait", "kevent", "__select", "__semwait_signal",
         "__workq_kernreturn", "__ulock_wait", "read", "__recvfrom", "poll", "__wait4",
         "__sigsuspend", "__psynch_mutexwait", "start_wqthread", "thread_start", "_pthread_start",
         "semaphore_wait_trap", "semaphore_timedwait_trap", "__accept", "__sigwait",
         "kevent64", "kevent_id", "__open", "__workq_kernreturn", "mach_msg_trap")
LINE = re.compile(r"^([\s+!:|]*)(\d+)\s+(.*)$")


def clean(symbol: str) -> str:
    symbol = re.sub(r"\s+\[0x[0-9a-f]+(,0x[0-9a-f]+)*\]", "", symbol)
    symbol = re.sub(r"\s+\+\s+\d+$", "", symbol)
    symbol = re.sub(r"\s+\S+\.rs:\d+$", "", symbol)
    symbol = re.sub(r"\s+\(in ([^)]+)\)", r" [\1]", symbol)
    symbol = re.sub(r"::h[0-9a-f]{16}", "", symbol)
    return symbol.strip()


def parse_sample(text: str) -> list[dict]:
    """The call graph of a `sample` report: a tree per thread."""
    threads, stack = [], []
    in_graph = False
    for raw in text.splitlines():
        if raw.startswith("Call graph:"):
            in_graph = True
            continue
        if not in_graph:
            continue
        if raw.startswith("Total number in stack") or raw.startswith("Sort by top"):
            break
        m = LINE.match(raw)
        if not m:
            continue
        depth = len(m.group(1))
        node = {"name": clean(m.group(3)), "count": int(m.group(2)), "kids": []}
        while stack and stack[-1][0] >= depth:
            stack.pop()
        if stack:
            stack[-1][1]["kids"].append(node)
        else:
            threads.append(node)
        stack.append((depth, node))
    return threads


def busy(node: dict) -> int:
    """Samples under `node` not parked in a wait; kept on the node."""
    if "busy" not in node:
        if not node["kids"]:
            symbol = node["name"].split(" [", 1)[0].split(" + ", 1)[0]
            node["busy"] = 0 if symbol in WAITS else node["count"]
        else:
            own = node["count"] - sum(k["count"] for k in node["kids"])
            node["busy"] = own + sum(busy(k) for k in node["kids"])
    return node["busy"]


def walk(node: dict, total: int, threshold: float, depth: int, prefix: str,
         lines: list[str]) -> None:
    """Appends `node`'s children holding at least `threshold` of `total`
    busy samples, heaviest first, down to `depth` levels."""
    for k in sorted(node["kids"], key=busy, reverse=True):
        kb = busy(k)
        if kb < threshold * total:
            break
        # A frame whose one heavy child holds nearly all of it adds
        # nothing; skip to the child.
        chain, skipped = k, 0
        while skipped <= 40:
            heavy = [c for c in chain["kids"] if busy(c) >= 0.97 * busy(chain)]
            if not heavy:
                break
            chain, skipped = heavy[0], skipped + 1
        name = f"{k['name']} … {chain['name']} (+{skipped} frames)" if skipped else k["name"]
        lines.append(f"{prefix}- {100 * kb / total:5.1f}% {name}")
        if depth > 1:
            walk(chain, total, threshold, depth - 1, prefix + "  ", lines)


def without_generics(name: str) -> str:
    """`name` less its `::<...>` generic arguments."""
    out, depth, i = [], 0, 0
    while i < len(name):
        if name.startswith("::<", i) and depth == 0 or depth and name[i] == "<":
            depth += 1
            i += 3 if depth == 1 else 1
            continue
        if depth and name[i] == ">" and name[i - 1] != "-":
            depth -= 1
        elif not depth:
            out.append(name[i])
        i += 1
    return "".join(out)


def demangled(lines: list[str]) -> list[str]:
    """`lines` with their Rust symbols demangled, by the system c++filt,
    which reads the v0 scheme too, and without generic arguments."""
    if not shutil.which("c++filt"):
        return lines
    p = subprocess.run(["c++filt"], input="\n".join(lines), capture_output=True, text=True)
    out = p.stdout.split("\n")
    if p.returncode != 0 or len(out) < len(lines):
        return lines
    return [without_generics(x) for x in out[:len(lines)]]


def summarize(path: Path, threshold: float, depth: int) -> str:
    """Each thread with work: its busy samples top-down, as a share of the
    thread's busy samples."""
    lines = [f"### {path.name}"]
    for t in parse_sample(path.read_text(errors="replace")):
        b = busy(t)
        if b < 10:
            continue
        lines.append(f"- {t['name']}: {t['count']} samples, {b} busy")
        walk(t, b, threshold, depth, "  ", lines)
    return "\n".join(demangled(lines))


def cmd_summarize(args) -> None:
    for p in args.files:
        print(summarize(Path(p), args.threshold, args.depth))
        print()


def main() -> None:
    ap = argparse.ArgumentParser(prog="scripts/bench", description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--profile", default="perf", help="Cargo profile of the binaries (perf)")
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run", help="build, set up a fixture, run every scenario, write JSON")
    r.add_argument("--seed", type=int, default=1)
    r.add_argument("--out", help="directory for bench.json and logs (target/bench/<time>)")
    r.add_argument("--no-build", dest="build", action="store_false")
    r.add_argument("--sample", action="store_true",
                   help="profile each scenario with `sample`; its numbers are then not a baseline")
    r.add_argument("--quick", action="store_true", help="one repetition, 10 s idle")
    r.add_argument("--no-frames", action="store_true", help="skip the window scenarios")
    r.add_argument("--only", metavar="NAMES",
                   help="run only these window scenarios (comma-separated), skipping "
                        "rebuild and reconnect; startup runs once")
    r.add_argument("--keep", action="store_true", help="leave the fixture and chasmd running")
    r.set_defaults(func=cmd_run)
    dm = sub.add_parser("daemon", help="chasmd alone, without the app: startup and its git "
                        "calls, session launches, a stream, cache rebuild and idle CPU")
    dm.add_argument("--seed", type=int, default=1)
    dm.add_argument("--out", help="directory for bench.json (target/bench/daemon-<time>)")
    dm.add_argument("--no-build", dest="build", action="store_false")
    dm.add_argument("--sample", action="store_true", help="profile the stream and the rebuild")
    dm.add_argument("--quick", action="store_true", help="one repetition, fewer launches")
    dm.add_argument("--only", metavar="NAMES", help="run only these of rebuild, startup, idle, "
                    "stream, launch, concurrent and cli (comma-separated)")
    dm.add_argument("--keep", action="store_true", help="leave the fixture and chasmd running")
    dm.add_argument("--bin", metavar="DIR", help="run the chasm binaries in DIR instead of "
                    "target/<profile>, such as another checkout's, to compare builds")
    dm.set_defaults(func=cmd_daemon)
    rw = sub.add_parser("rewind", help="rewind a long session in the app: opening the dock, the "
                        "rewind and the next prompt (Linux, headless)")
    rw.add_argument("--seed", type=int, default=1)
    rw.add_argument("--count", type=int, default=4, help="rewinds to measure (4)")
    rw.add_argument("--out", help="directory for bench.json and logs (target/bench/rewind-<time>)")
    rw.add_argument("--no-build", dest="build", action="store_false")
    rw.add_argument("--keep", action="store_true", help="leave the fixture and chasmd running")
    rw.add_argument("--bin", metavar="DIR", help="run the binaries in DIR instead of "
                    "target/<profile>")
    rw.set_defaults(func=cmd_rewind)
    f = sub.add_parser("fixture", help="set up the fixture in an empty STATE and leave it running")
    f.add_argument("state")
    f.add_argument("--seed", type=int, default=1)
    f.set_defaults(func=cmd_fixture)
    d = sub.add_parser("down", help="stop and delete a fixture left by fixture or run --keep")
    d.add_argument("state")
    d.set_defaults(func=cmd_down)
    c = sub.add_parser("compare", help="check two runs agree within the tolerances")
    c.add_argument("a")
    c.add_argument("b")
    c.set_defaults(func=cmd_compare)
    rp = sub.add_parser("report", help="markdown tables of runs side by side")
    rp.add_argument("files", nargs="+")
    rp.set_defaults(func=cmd_report)
    s = sub.add_parser("summarize", help="top-down summary of `sample` reports")
    s.add_argument("files", nargs="+")
    s.add_argument("--threshold", type=float, default=0.03)
    s.add_argument("--depth", type=int, default=6)
    s.set_defaults(func=cmd_summarize)
    args = ap.parse_args()
    # Killed, a run still tears its fixture down, as it does on Ctrl-C.
    # A second signal doesn't cut the teardown short.
    def stop(n, _):
        for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
            signal.signal(sig, signal.SIG_IGN)
        sys.exit(128 + n)

    for sig in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, stop)
    args.func(args)


if __name__ == "__main__":
    main()
