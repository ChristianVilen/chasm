#!/usr/bin/env python3
"""Soaks chasm on a throwaway channel and checks its invariants; see usage.

Everything runs from binaries copied into a private work directory,
/private/tmp/chasm-soak.XXXXXX, so the soak's processes are exactly those
whose executable lies there. Only those are ever signalled: each PID is
checked again, by its executable path, right before its signal, and a
selection of more than MAX_SELECTION processes is refused.
"""

import argparse
import contextlib
import ctypes
import hashlib
import json
import os
import random
import re
import secrets
import selectors
import shutil
import signal
import sqlite3
import statistics
import subprocess
import sys
import threading
import time
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORK_RE = re.compile(r"^/private/tmp/chasm-soak\.[A-Za-z0-9]{6}$")
# The most processes one selection may signal.
MAX_SELECTION = 50
# Binaries staged into the work directory, by the role they play.
ROLES = ("chasmd", "chasm-shim", "fake-claude", "fake-codex", "chasm-app", "soak-flood")
# Rejections chasmd doesn't store as the receipt, so the same action may be
# sent again.
RETRYABLE = {"NotReady", "StopPending", "Internal"}

USAGE = """\
scripts/soak run [--duration 2h] [--sessions 32] [--worktrees 4]
                 [--terminals 3] [--no-app] [--real N] [--seed S] [--keep]
                 [--retain SECS] [--prune-every SECS] [--integration]
scripts/soak report DIR
scripts/soak dry-run-cleanup DIR

run: builds chasm, chasmd, chasm-shim, fake-claude and (unless --no-app)
chasm-app, copies them into a new /private/tmp/chasm-soak.XXXXXX and soaks a
throwaway channel soak-xxxxxx: SESSIONS fake-claude agents across
WORKTREES linked worktrees, TERMINALS flooded terminals, and workers that
send prompts (approvals, questions, long, streaming and working turns),
edit drafts, queue, edit, remove and steer prompts, interrupt, snooze,
wake, settle and restore. Chaos windows kill -9 chasmd and shims and restart
chasmd and chasm-app; steady windows keep them alive to measure memory and
file descriptors. Checkpoints quiesce the agents and check: drafts match
what the soak wrote, every action's receipt is the result it got, every
sent prompt is in the transcript once, session and terminal ids stay
listed, runs are attached, and runs that survived a chasmd kill reattached
with the same child. Anomalies go to anomalies.jsonl and the report.

--real N runs N real claude agents instead of fake-claude (small tasks in
throwaway repos; costs money), with chasmd and app restarts but no shim
kills. Real claude processes are never signalled.

--retain and --prune-every shorten chasmd's retention window and the
interval of its pass (retention.keep and retention.prune_every in the
soak's own config file) so pruning runs within the soak; the checks then expect receipts and prompt
rows older than the window to be gone.

--integration adds a lane that drives, one at a time and alongside the
workers and chaos: a worktree created with a post_create hook, removed
with local changes and restored from its snapshot; `chasm agent send
--wait` between two agents of its own; a project opened, given a shell
and an agent, then closed (its agent settled, its shell closed) and
opened again; config.yaml edits, a broken one among them, that a live
Workspace subscription must see; and a worktree where a session's
changes are fetched while its turn runs, a fork is made, and rewinds
with and without files are undone and made again, before the session
is handed over to Codex (fake-codex) and the worktree removed. Every
file the rewinds touch is checked against a manifest, and checkpoints
check that each prompt reached its agent once, that the handoff carrier
went with the first prompt alone, and that no checkpoint ref outlives
its row. Codex, Pi and Antigravity get empty homes of their own. Its
chaos also uses `chasm ctl restart`, and some of its kills land on
purpose while a hook runs, a send waits, a turn is held, files are
being rewound or a handed over prompt goes out. With --retain,
checkpoints also check that pruning runs and refuses pruned action IDs
as Expired.

report: prints the summary of a run kept with --keep or still running.
dry-run-cleanup: prints what cleanup would signal for work directory DIR.
"""


def die(msg):
    print(f"soak: {msg}", file=sys.stderr)
    sys.exit(1)


def now():
    return time.time()


def parse_duration(text):
    m = re.fullmatch(r"(\d+(?:\.\d+)?)([smh]?)", text)
    if not m:
        raise argparse.ArgumentTypeError(f"bad duration {text!r}")
    return float(m.group(1)) * {"": 1, "s": 1, "m": 60, "h": 3600}[m.group(2)]


CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"


def ulid():
    value = (int(now() * 1000) << 80) | secrets.randbits(80)
    return "".join(CROCKFORD[(value >> (5 * i)) & 31] for i in reversed(range(26)))


def ulid_at(ms):
    """The smallest ULID made at `ms`, which sorts after every one made
    before."""
    value = max(int(ms), 0) << 80
    return "".join(CROCKFORD[(value >> (5 * i)) & 31] for i in reversed(range(26)))


def ulid_secs(text):
    """The time, in seconds since the epoch, a ULID was made."""
    ms = 0
    for c in text[:10]:
        ms = ms * 32 + CROCKFORD.index(c)
    return ms / 1000


# ---------------------------------------------------------------- libproc

_libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
_libproc.proc_pidpath.argtypes = [ctypes.c_int, ctypes.c_void_p, ctypes.c_uint32]
_libproc.proc_pidinfo.argtypes = [
    ctypes.c_int, ctypes.c_int, ctypes.c_uint64, ctypes.c_void_p, ctypes.c_int]
_libproc.proc_pid_rusage.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_void_p]
_libproc.proc_listallpids.argtypes = [ctypes.c_void_p, ctypes.c_int]


def pidpath(pid):
    buf = ctypes.create_string_buffer(4096)
    n = _libproc.proc_pidpath(pid, buf, 4096)
    return buf.value.decode(errors="replace") if n > 0 else None


def all_pids():
    """Every PID; raises if the kernel can't list them, so a failed
    listing is never taken for "none of ours"."""
    n = _libproc.proc_listallpids(None, 0)
    if n <= 0:
        raise OSError(ctypes.get_errno(), "proc_listallpids failed")
    buf = (ctypes.c_int * (n + 1024))()
    n = _libproc.proc_listallpids(buf, ctypes.sizeof(buf))
    if n <= 0 or n >= len(buf):
        raise OSError(ctypes.get_errno(), "proc_listallpids failed or truncated")
    return [p for p in buf[:n] if p > 0]


def mem_kb(pid):
    """Resident size and physical footprint in KiB, or None."""
    buf = ctypes.create_string_buffer(256)
    if _libproc.proc_pid_rusage(pid, 0, buf) != 0:  # RUSAGE_INFO_V0
        return None
    resident = int.from_bytes(buf.raw[64:72], "little")
    footprint = int.from_bytes(buf.raw[72:80], "little")
    return resident // 1024, footprint // 1024


def fd_count(pid):
    size = 8 * 8192
    buf = ctypes.create_string_buffer(size)
    n = _libproc.proc_pidinfo(pid, 1, 0, buf, size)  # PROC_PIDLISTFDS
    return n // 8 if n > 0 else None


def args_of(pid):
    out = subprocess.run(["ps", "-o", "command=", "-p", str(pid)],
                         capture_output=True, text=True)
    return out.stdout.strip()


# ------------------------------------------------------------- the soak


class Soak:
    def __init__(self, work, channel, opts):
        self.work = work
        self.bin = work / "bin"
        self.channel = channel
        self.opts = opts
        self.rng = random.Random(opts.seed)
        self.lock = threading.RLock()
        self.journal_f = open(work / "journal.jsonl", "a", buffering=1)
        self.anomaly_f = open(work / "anomalies.jsonl", "a", buffering=1)
        self.metrics_f = open(work / "metrics.csv", "a", buffering=1)
        if self.metrics_f.tell() == 0:
            self.metrics_f.write("t,window,role,pid,key,rss_kb,footprint_kb,fds\n")
        self.env = dict(os.environ)
        self.sessions = {}  # id -> Session
        self.terminals = {}  # id -> dict
        self.window = "setup"
        self.start = now()
        self.drive = threading.Event()
        self.stop = threading.Event()
        self.busy = 0
        self.busy_cv = threading.Condition(self.lock)
        self.app = None
        self.app_launches = 0
        self.counts = {}
        self.data_dir = None
        self.runtime_dir = None
        # Set once the channel's directories were found unused, so only a
        # channel this soak started is ever stopped or removed.
        self.owns_channel = False
        self.app_lock = threading.RLock()
        self.app_log_seen = {}  # app log name -> lines already checked
        self.threads = []
        self.real = opts.real
        # Shims never killed on purpose: the long-lived cohort for memory.
        self.killed_runs = set()
        # Serializes chasmd kills and restarts and app restarts between the
        # chaos loop and the integration lane.
        self.chaos_lock = threading.Lock()
        # Bumped as each chasmd kill or restart begins.
        self.chaos_gen = 0
        self.lane = None  # the integration lane's state, with --integration
        self.prune_cutoff = 0

    # -- records

    def journal(self, kind, **fields):
        fields.update(t=round(now(), 3), kind=kind, window=self.window)
        with self.lock:
            self.journal_f.write(json.dumps(fields) + "\n")

    def count(self, key, n=1):
        with self.lock:
            self.counts[key] = self.counts.get(key, 0) + n

    def anomaly(self, kind, **fields):
        fields.update(t=round(now(), 3), kind=kind, window=self.window,
                      elapsed_min=round((now() - self.start) / 60, 1))
        if self.stop.is_set():
            # Cleanup stops chasmd under whatever is still in flight.
            self.journal("after_stop", what=kind, fields=fields)
            return
        with self.lock:
            self.anomaly_f.write(json.dumps(fields) + "\n")
        print(f"soak: ANOMALY {kind}: {json.dumps(fields)[:400]}", file=sys.stderr)

    def log(self, msg):
        elapsed = (now() - self.start) / 60
        print(f"[{elapsed:7.1f}m {self.window}] {msg}", flush=True)

    # -- running chasm

    def chasm(self, *args, timeout=60):
        try:
            out = subprocess.run([str(self.bin / "chasm"), *args], env=self.env,
                                 capture_output=True, text=True, timeout=timeout)
        except subprocess.TimeoutExpired:
            return None, "timeout"
        return out, out.stderr

    def ctl(self, *args, timeout=60):
        out, _ = self.chasm("ctl", *args, timeout=timeout)
        if out is None or out.returncode != 0:
            return None
        return out.stdout

    def fields(self, text):
        return dict(line.split("=", 1) for line in (text or "").splitlines() if "=" in line)

    def act(self, *args, deadline=240):
        """Sends an action with an ID of the soak's, retrying the same ID
        until chasmd decides it. Returns (action_id, result) or (id, None)."""
        action_id = ulid()
        self.journal("act", id=action_id, args=list(args))
        self.count("act")
        end = now() + deadline
        attempts = 0
        failed_attempts = 0
        while True:
            attempts += 1
            out, err = self.chasm("ctl", "act", "--action-id", action_id, *args, timeout=60)
            result = None
            if out is not None:
                for line in out.stdout.splitlines():
                    if line.startswith("{"):
                        try:
                            result = json.loads(line)["result"]
                        except (ValueError, KeyError):
                            pass
            if result is not None:
                reason = rejection(result)
                if reason not in RETRYABLE:
                    self.journal("result", id=action_id, result=result,
                                 attempts=attempts, failed_attempts=failed_attempts)
                    if failed_attempts:
                        self.count("act_retried_after_failure")
                    if reason:
                        self.count(f"rejected:{reason}")
                    return action_id, result
                if reason == "Internal":
                    self.anomaly("internal_rejection", id=action_id, args=list(args),
                                 result=result)
            elif out is not None and out.returncode == 2:
                # A usage error: the same arguments never get further.
                self.journal("unresolved", id=action_id, attempts=attempts,
                             last_err=(err or "")[-300:])
                self.anomaly("action_usage_error", id=action_id, args=list(args),
                             err=(err or "")[-300:])
                return action_id, None
            else:
                failed_attempts += 1
            if now() > end or self.stop.is_set():
                self.journal("unresolved", id=action_id, attempts=attempts,
                             last_err=(err or "")[-300:])
                self.anomaly("action_unresolved", id=action_id, args=list(args),
                             attempts=attempts, last_err=(err or "")[-300:])
                return action_id, None
            time.sleep(min(0.25 * attempts, 2))

    def watch_snapshot(self, topic, timeout=20):
        """The body of the first snapshot of `topic`, or None."""
        proc = subprocess.Popen([str(self.bin / "chasm"), "ctl", "watch", topic],
                                env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL)
        end = now() + timeout
        buf = b""
        sel = selectors.DefaultSelector()
        sel.register(proc.stdout, selectors.EVENT_READ)
        try:
            while now() < end:
                if not sel.select(end - now()):
                    return None
                chunk = os.read(proc.stdout.fileno(), 1 << 16)
                if not chunk:
                    return None
                buf += chunk
                while b"\n" in buf:
                    line, buf = buf.split(b"\n", 1)
                    if not line.startswith(b'{"Snapshot"'):
                        continue
                    try:
                        body = json.loads(line)["Snapshot"]["body"]
                    except (ValueError, KeyError, TypeError):
                        return None
                    # A topic still building sends its progress first.
                    if "Building" not in body:
                        return body
            return None
        finally:
            sel.close()
            # Only this thread kills and reaps it.
            if proc.poll() is None:
                proc.kill()
            proc.wait()

    def status(self):
        text = self.ctl("status", timeout=20)
        if text is None:
            return None
        head = {}
        runs = {}
        for line in text.splitlines():
            if line.startswith("run "):
                f = dict(p.split("=", 1) for p in line.split()[1:] if "=" in p)
                runs[(f["session"], f["run"])] = f
            elif "=" in line:
                k, v = line.split("=", 1)
                head[k] = v
        head["runs"] = runs
        return head

    def wait_ready(self, timeout=120):
        end = now() + timeout
        while now() < end:
            st = self.status()
            if st and st.get("phase") == "ready":
                return st
            time.sleep(0.5)
        return None

    @contextlib.contextmanager
    def db(self):
        """A read-only connection to chasmd's database, closed after."""
        con = sqlite3.connect(f"file:{self.data_dir}/chasm.sqlite?mode=ro", uri=True,
                              timeout=30)
        try:
            con.execute("PRAGMA busy_timeout = 30000")
            yield con
        finally:
            con.close()

    # -- process ownership

    def ours(self, role):
        """PIDs of this soak's processes in `role`: those whose executable
        is the soak's own copy. Refuses (raises) above MAX_SELECTION."""
        assert role in ROLES
        target = str(self.bin / role)
        me = {os.getpid(), os.getppid()}
        pids = [p for p in all_pids() if p > 1 and p not in me and pidpath(p) == target]
        if len(pids) > MAX_SELECTION:
            raise RuntimeError(f"{len(pids)} {role} processes match; refusing to select")
        return pids

    def send_signal(self, pid, sig, role):
        """Signals `pid` if it is still this soak's `role` process."""
        if role not in ROLES or sig not in (signal.SIGTERM, signal.SIGKILL) or \
                not WORK_RE.match(str(self.work)):
            raise ValueError(f"refusing signal {sig} to role {role} in {self.work}")
        if not isinstance(pid, int) or pid <= 1 or pid in (os.getpid(), os.getppid()):
            self.anomaly("refused_signal", pid=pid, role=role, why="bad pid")
            return False
        if pidpath(pid) != str(self.bin / role):
            self.journal("signal_skipped", pid=pid, role=role, path=pidpath(pid))
            return False
        try:
            os.kill(pid, sig)
        except (ProcessLookupError, PermissionError) as e:
            self.journal("signal_failed", pid=pid, role=role, error=repr(e))
            return False
        self.journal("signal", pid=pid, role=role, sig=int(sig))
        return True

    # -- setup

    def setup(self):
        opts = self.opts
        self.bin.mkdir()
        target = ROOT / "target" / "debug"
        names = ["chasm", "chasmd", "chasm-shim", "fake-claude", "fake-codex"]
        if opts.app:
            names.append("chasm-app")
        for name in names:
            shutil.copy2(target / name, self.bin / name)
        subprocess.run(["cc", "-O2", "-o", str(self.bin / "soak-flood"),
                        str(ROOT / "scripts" / "soak-flood.c")], check=True)
        fake = self.work / "fake"
        fake.mkdir()
        (fake / "script-default").write_text("### respond\n")
        config = ["terminal:", "  shell: /bin/sh"]
        if opts.retain is not None or opts.prune_every is not None:
            config.append("retention:")
        if opts.retain is not None:
            config.append(f"  keep: {opts.retain}s")
        if opts.prune_every is not None:
            config.append(f"  prune_every: {opts.prune_every}s")
        (self.work / "config.yaml").write_text("\n".join(config) + "\n")
        self.env.update(CHASM_CHANNEL=self.channel, CHASM_CONFIG=str(self.work / "config.yaml"))
        for var in ("CHASMD_BIN", "CHASM_SHIM_BIN", "CHASM_CLI_BIN", "CHASM_DEV_CONTROL",
                    "CHASM_SESSION", "CHASM_WORKTREE"):
            self.env.pop(var, None)
        # Worktree hooks come from the soak's repositories only, never the
        # user's global workmux config.
        xdg = self.work / "xdg"
        (xdg / "workmux").mkdir(parents=True)
        (xdg / "workmux" / "config.yaml").write_text("post_create: []\npre_remove: []\n")
        self.env["XDG_CONFIG_HOME"] = str(xdg)
        # The history index reads every harness's sessions: give each an
        # empty home of the soak's, so it never reads the user's.
        for var, name in (("CODEX_HOME", "codex-home"), ("PI_CODING_AGENT_DIR", "pi-home"),
                          ("CHASM_AGY_STORE", "agy-home")):
            (self.work / name).mkdir()
            self.env[var] = str(self.work / name)
        if not self.real:
            fake_codex = self.work / "fake-codex"
            fake_codex.mkdir()
            codex_scripts(fake_codex, 200)
            codex = self.bin / "codex"
            codex.write_text(
                f"#!/bin/sh\nFAKE_CODEX_DIR='{fake_codex}' exec '{self.bin}/fake-codex' \"$@\"\n")
            codex.chmod(0o755)
            self.env["CHASM_CODEX_BIN"] = str(codex)
            claude = self.bin / "claude"
            claude.write_text(
                f"#!/bin/sh\nFAKE_CLAUDE_DIR='{fake}' exec '{self.bin}/fake-claude' \"$@\"\n")
            claude.chmod(0o755)
            self.env.update(CHASM_CLAUDE_BIN=str(claude), CLAUDE_CONFIG_DIR=str(fake))
        else:
            self.env.pop("CHASM_CLAUDE_BIN", None)
            # Small tasks on a small model keep the cost down.
            self.env.setdefault("ANTHROPIC_MODEL", "claude-haiku-5-5")
        lines = self.fields(self.ctl("channel"))
        data_dir, runtime_dir = lines.get("data_dir"), lines.get("runtime_dir")
        if not data_dir or not runtime_dir:
            die("cannot resolve the channel's directories")
        if os.path.exists(data_dir) or os.path.exists(runtime_dir):
            die(f"channel {self.channel} is in use")
        self.data_dir, self.runtime_dir = data_dir, runtime_dir
        if os.path.exists(self.data_dir) or os.path.exists(self.runtime_dir):
            die(f"channel {self.channel} is in use")
        self.owns_channel = True
        (self.work / "channel.json").write_text(json.dumps(
            {"channel": self.channel, "data_dir": self.data_dir,
             "runtime_dir": self.runtime_dir, "seed": opts.seed,
             "commit": subprocess.run(["git", "-C", str(ROOT), "rev-parse", "HEAD"],
                                      capture_output=True, text=True).stdout.strip(),
             "opts": {k: v for k, v in vars(opts).items() if k != "func"}}))
        st = self.fields(self.ctl("start", timeout=120))
        if "pid" not in st:
            die("chasmd did not start")
        self.log(f"chasmd {st['pid']} on channel {self.channel}, work {self.work}")

        # Repositories: worktrees spread over two projects.
        worktrees = []
        nrepos = 1 if self.real else 2
        for r in range(nrepos):
            repo = self.work / f"repo{r}"
            subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True)
            (repo / "README.md").write_text(f"# repo{r}\n")
            if self.real:
                (repo / "numbers.txt").write_text("".join(f"{i}\n" for i in range(1, 21)))
            git = ["git", "-C", str(repo), "-c", "user.name=soak",
                   "-c", "user.email=soak@example.invalid"]
            subprocess.run(git + ["add", "."], check=True)
            subprocess.run(git + ["commit", "-q", "-m", "init"], check=True)
            if self.ctl("project", "add", str(repo)) is None:
                die(f"cannot add project {repo}")
            worktrees.append(str(repo))
        n = max(opts.worktrees, 1) if not self.real else max(self.real, 1)
        for w in range(n - nrepos if n > nrepos else 0):
            repo = self.work / f"repo{w % nrepos}"
            path = self.work / f"wt{w}"
            subprocess.run(["git", "-C", str(repo), "worktree", "add", "-q", "-b",
                            f"soak/wt{w}", str(path)], check=True)
            worktrees.append(str(path))
        self.worktrees = worktrees

        count = self.real or opts.sessions
        for i in range(count):
            cwd = worktrees[i % len(worktrees)]
            aid, res = self.act("new-session", "--cwd", cwd)
            sid = created_session(res)
            if not sid:
                die(f"new-session in {cwd} failed: {res}")
            self.sessions[sid] = Session(sid, cwd)
        self.log(f"{len(self.sessions)} sessions across {len(worktrees)} worktrees")

        for i in range(0 if self.real else opts.terminals):
            cwd = worktrees[i % len(worktrees)]
            beat = self.work / f"flood{i}.count"
            # Two terminals flood steadily; others burst harder, less often.
            burst, pause = (400, 100) if i % 2 == 0 else (4000, 1500)
            cmd = f"exec '{self.bin}/soak-flood' t{i} '{beat}' {burst} {pause}"
            out, err = self.chasm("terminal", "create", "--worktree", cwd, "--command", cmd)
            f = self.fields(out.stdout if out else "")
            if "terminal" not in f:
                die(f"terminal create failed: {err}")
            self.terminals[f["terminal"]] = {"cwd": cwd, "beat": beat, "run": f.get("run")}
        if self.terminals:
            self.log(f"{len(self.terminals)} flood terminals")
        if opts.integration:
            self.lane_setup()

    # -- the app

    def app_start(self):
        if not self.opts.app or self.stop.is_set():
            return
        with self.app_lock:
            self.app_launches += 1
            log = self.work / f"app-{self.app_launches}.log"
            with open(log, "w") as f:
                self.app = (subprocess.Popen([str(self.bin / "chasm-app")], env=self.env,
                                             stdout=f, stderr=subprocess.STDOUT,
                                             stdin=subprocess.DEVNULL), log)
        self.journal("app_start", pid=self.app[0].pid, log=str(log))
        if not self.wait_log(log, f"chasm-app: ready on channel {self.channel}", 0, 90):
            self.anomaly("app_not_ready", log=str(log), tail=tail(log))
        else:
            self.log(f"app {self.app[0].pid} ready")

    def app_stop(self, sig=signal.SIGTERM):
        with self.app_lock:
            self._app_stop(sig)

    def _app_stop(self, sig):
        if not self.app:
            return
        proc, log = self.app
        if proc.poll() is None:
            self.send_signal(proc.pid, sig, "chasm-app")
            try:
                proc.wait(15)
            except subprocess.TimeoutExpired:
                self.send_signal(proc.pid, signal.SIGKILL, "chasm-app")
                proc.wait(5)
        else:
            self.anomaly("app_exited", code=proc.returncode, log=str(log), tail=tail(log))
        self.app = None

    def app_check_alive(self):
        with self.app_lock:
            self._app_check_alive()

    def app_offset(self):
        with self.app_lock:
            return self.app[1].stat().st_size if self.app else 0

    def _app_check_alive(self):
        if self.app and self.app[0].poll() is not None:
            self.anomaly("app_exited", code=self.app[0].returncode, log=str(self.app[1]),
                         tail=tail(self.app[1]))
            self.app = None
            self.app_start()

    def wait_log(self, log, text, offset, timeout):
        end = now() + timeout
        while now() < end:
            try:
                data = log.read_bytes()[offset:].decode(errors="replace")
            except OSError:
                data = ""
            if text in data:
                return True
            time.sleep(0.5)
        return False

    # -- driving sessions

    def live(self, sid):
        text = self.ctl("live", sid, timeout=30)
        try:
            return json.loads(text) if text else None
        except ValueError:
            return None

    def worker(self, wid):
        rng = random.Random(f"{self.opts.seed}-{wid}")
        while not self.stop.is_set():
            if not self.drive.wait(1):
                continue
            with self.lock:
                # Admission is decided under the lock pause() drains with.
                if self.stop.is_set() or not self.drive.is_set():
                    continue
                free = [s for s in self.sessions.values() if not s.busy]
                if not free:
                    s = None
                else:
                    s = rng.choice(free)
                    s.busy = True
                    self.busy += 1
            if s is None:
                time.sleep(0.2)
                continue
            try:
                self.step(s, rng)
            except Exception as e:  # noqa: BLE001 - logged and the soak goes on
                self.anomaly("driver_error", session=s.id, error=repr(e))
            finally:
                with self.lock:
                    s.busy = False
                    self.busy -= 1
                    self.busy_cv.notify_all()
            time.sleep(rng.uniform(0.3, 1.5) if not self.real else rng.uniform(5, 15))

    def step(self, s, rng, quiesce=False):
        live = self.live(s.id)
        if live is None:
            return
        run, turn = live.get("run", {}), live.get("turn", {})
        if live.get("last_turn"):
            s.last_turn = (str(live["last_turn"]["run"]), str(live["last_turn"]["n"]))
        reqs = live.get("open_requests") or []
        if s.settled:
            if quiesce or now() - s.settled_at > 30 and rng.random() < 0.5:
                aid, res = self.act("restore", s.id)
                if is_done(res):
                    s.settled = False
                    self.count("restored")
            return
        if reqs:
            self.answer(s, reqs[0], rng)
            return
        if "Ended" in run and not quiesce and rng.random() < 0.3:
            # Otherwise the next prompt resumes it.
            self.count("resume")
            out, err = self.chasm("ctl", "resume", s.id, timeout=60)
            ok = out is not None and out.returncode == 0
            self.journal("resume", session=s.id, ok=ok,
                         out=(out.stdout if out else "")[-300:], err=(err or "")[-300:])
            # The run moved on, or another resume or chasmd's recovery
            # after a restart has it: refusals the caller retries.
            benign = ("settled", "moved on", "has not ended", "being resumed already",
                      "recovery is running")
            if not ok and not any(b in (err or "") for b in benign):
                self.anomaly("resume_failed", session=s.id, err=(err or "")[-300:],
                             out=(out.stdout if out else "")[-300:])
            return
        running = "Running" in turn
        if quiesce:
            # A turn that went on this long is working until interrupted,
            # whatever prompt started it.
            since = turn.get("Running", {}).get("since_ms", 0) / 1000
            if running and now() - since > (180 if self.real else 15):
                t = turn["Running"]["turn"]
                self.act("interrupt", s.id, str(t["run"]), str(t["n"]))
            return
        roll = rng.random()
        if running:
            if roll < 0.25:
                self.send(s, rng, queue_only=True)
            elif roll < 0.45 and s.queued:
                self.queue_op(s, rng)
            elif roll < 0.65 and s.last_verb in ("work", "tasks"):
                t = turn["Running"]["turn"]
                self.act("interrupt", s.id, str(t["run"]), str(t["n"]))
            elif roll < 0.72:
                self.send(s, rng, steer=True)
            else:
                self.set_draft(s, rng)
            return
        if roll < 0.45 and not self.real:
            self.send(s, rng)
        elif self.real and now() - s.sent_at > 240:
            self.send(s, rng)
        elif roll < 0.72:
            self.set_draft(s, rng)
        elif roll < 0.80:
            if rng.random() < 0.5:
                until = int((now() + rng.uniform(20, 120)) * 1000)
                aid, res = self.act("snooze", s.id, "--until-ms", str(until))
            else:
                aid, res = self.act("snooze", s.id, "--until-needed")
            if is_done(res):
                self.count("snoozed")
        elif roll < 0.86:
            self.act("wake", s.id)
        elif roll < 0.92 and not self.real:
            aid, res = self.act("settle", s.id)
            if is_done(res):
                s.settled, s.settled_at = True, now()
                self.count("settled")
        elif s.last_turn:
            self.act("mark-seen", s.id, *s.last_turn)

    def answer(self, s, req, rng):
        rid = req["id"]
        run, provider = str(rid["run"]), rid["provider"]
        body = req.get("req", {})
        if "Question" in body:
            q = body["Question"]
            questions = q.get("questions") or []
            answers = []
            for item in questions:
                opts = item.get("options") or [{}]
                label = opts[rng.randrange(len(opts))].get("label", "ok")
                answers += ["--answer", f"{item.get('question', '')}={label}"]
            if answers:
                aid, res = self.act("answer", s.id, run, provider, *answers)
            else:
                aid, res = self.act("deny", s.id, run, provider)
            self.count("answered")
            return
        roll = 0 if self.real else rng.random()
        if roll < 0.6:
            self.act("approve", s.id, run, provider)
            self.count("approved")
        elif roll < 0.75:
            self.act("approve-always", s.id, run, provider)
            self.count("approved_always")
        else:
            self.act("deny", s.id, run, provider)
            self.count("denied")

    VERBS = [("done", 26), ("long", 8), ("stream 60 15", 8), ("approval", 16),
             ("question", 10), ("work", 10), ("tasks 3 run", 4), ("tasks 5", 3),
             ("fail", 3), ("rate-limit", 2), ("interrupt", 3), ("context 40", 2)]
    REAL_TASKS = [
        "In numbers.txt, how many of the numbers are prime? Answer with just the count.",
        "Append a line 'checked {tok}' to notes.txt (create it if missing).",
        "Read README.md and reply with its first line only.",
        "Run `git status --short` and tell me in one line what changed.",
        "Write a file sum-{tok}.txt containing the sum of the numbers in numbers.txt.",
    ]

    def send(self, s, rng, queue_only=False, steer=False):
        s.seq += 1
        tok = f"soak-{s.id[-6:]}-{s.seq}"
        if self.real:
            verb = "task"
            text = rng.choice(self.REAL_TASKS).format(tok=tok) + f" ({tok})"
        else:
            verb = rng.choices([v for v, _ in self.VERBS], [w for _, w in self.VERBS])[0]
            if steer:
                verb = "done"
            text = f"{verb} {tok}"
        args = ["send", s.id, text]
        consume = None
        if steer:
            args.append("--steer")
        elif not queue_only and s.draft[1] and rng.random() < 0.4:
            consume = s.draft[0]
            args += ["--draft-rev", str(consume)]
        aid, res = self.act(*args)
        s.sent_at = now()
        if res is None:
            s.pending[aid] = text
            if consume is not None:
                s.draft_unknown = True
        if is_done(res):
            s.sent[aid] = text
            s.queued.append(aid)
            s.last_verb = verb.split()[0]
            self.count("sent")
            rev = (res["Done"] or {}).get("draft_rev")
            if consume is not None and rev is not None:
                s.draft = (rev, "")
        elif rejection(res) == "DraftConflict":
            self.anomaly("draft_conflict", session=s.id, model=s.draft,
                         result=res, action=aid)
            cur = res["Rejected"]["reason"]["DraftConflict"]["current"]
            s.draft = (cur["rev"], cur["text"])

    def set_draft(self, s, rng):
        words = rng.randint(0, 30)
        text = " ".join(rng.choice(["fix", "the", "tests", "äö", "🙂", "line\nbreak",
                                    "cache", "`code`", "draft"]) for _ in range(words))
        text = f"draft {s.id[-6:]} r{s.draft[0] + 1}: {text}" if words else ""
        aid, res = self.act("set-draft", "--base-rev", str(s.draft[0]), s.id, text)
        if res is None:
            s.draft_unknown = True
        if is_done(res):
            rev = res["Done"].get("draft_rev")
            if rev != s.draft[0] + 1:
                self.anomaly("draft_rev_jump", session=s.id, model=s.draft, got=rev)
            s.draft = (rev, text)
            self.count("draft_set")
        elif rejection(res) == "DraftConflict":
            cur = res["Rejected"]["reason"]["DraftConflict"]["current"]
            self.anomaly("draft_conflict", session=s.id, model=s.draft, current=cur,
                         action=aid)
            s.draft = (cur["rev"], cur["text"])

    def queue_op(self, s, rng):
        with self.db() as con:
            rows = con.execute(
                "SELECT action_id, text FROM prompts WHERE session_id = ? AND "
                "status = 'queued' ORDER BY seq", (s.id,)).fetchall()
        if not rows:
            return
        prompt, text = rng.choice(rows)
        roll = rng.random()
        if roll < 0.35:
            aid, res = self.act("remove-queued", s.id, prompt)
            if is_done(res):
                s.removed.add(prompt)
                self.count("queue_removed")
        elif roll < 0.65:
            aid, res = self.act("edit-queued", "--base-rev", str(s.draft[0]), s.id, prompt)
            if is_done(res):
                s.removed.add(prompt)
                new = text if not s.draft[1] else f"{s.draft[1]}\n\n{text}"
                s.draft = (res["Done"].get("draft_rev"), new)
                self.count("queue_edited")
            elif rejection(res) == "DraftConflict":
                self.anomaly("draft_conflict", session=s.id, model=s.draft, result=res)
                cur = res["Rejected"]["reason"]["DraftConflict"]["current"]
                s.draft = (cur["rev"], cur["text"])
            elif res is None:
                s.draft_unknown = True
        else:
            aid, res = self.act("send-queued-now", s.id, prompt)
            if is_done(res):
                self.count("queue_sent_now")

    # -- chaos

    def kill_chasmd(self, still=None):
        """kill -9 chasmd, if `still()` (checked under the chaos lock)
        allows; whether it was signalled."""
        with self.chaos_lock:
            if still is not None and not still():
                return False
            self.chaos_gen += 1
            return self._kill_chasmd()

    def _kill_chasmd(self):
        st = self.status()
        if not st:
            self.anomaly("status_unavailable_before_kill")
            return False
        pid = int(st["pid"])
        attached = {k: v for k, v in st["runs"].items() if v.get("state") == "attached"}
        offset = self.app_offset()
        self.log(f"kill -9 chasmd {pid} ({len(attached)} attached runs)")
        # Actions in flight as chasmd dies: their results are lost with the
        # connection, and the same IDs sent again must be decided once.
        burst = self.burst(self.rng.randint(3, 8))
        time.sleep(self.rng.uniform(0, 0.05))
        if not self.send_signal(pid, signal.SIGKILL, "chasmd"):
            self.anomaly("chasmd_not_signalled", pid=pid)
            return False
        self.count("chasmd_kill9")
        time.sleep(self.rng.uniform(0.2, 4))
        self.restart_check(attached, offset, "kill9", st.get("epoch"))
        for t in burst:
            t.join(300)
        return True

    def restart_chasmd(self):
        with self.chaos_lock:
            self.chaos_gen += 1
            self._restart_chasmd()

    def _restart_chasmd(self):
        st = self.status()
        attached = {k: v for k, v in (st or {}).get("runs", {}).items()
                    if v.get("state") == "attached"}
        offset = self.app_offset()
        self.log("chasmd stop/start")
        if self.ctl("stop", timeout=60) is None:
            self.anomaly("chasmd_stop_failed")
        self.count("chasmd_restart")
        self.restart_check(attached, offset, "stop", (st or {}).get("epoch"))

    def ctl_restart(self):
        """`chasm ctl restart`, which must leave a recovered chasmd behind
        by itself: nothing here starts one."""
        with self.chaos_lock:
            self.chaos_gen += 1
            st = self.status()
            if not st:
                self.anomaly("status_unavailable_before_restart")
                return
            attached = {k: v for k, v in st["runs"].items() if v.get("state") == "attached"}
            offset = self.app_offset()
            self.log(f"chasm ctl restart (chasmd {st['pid']})")
            out, err = self.chasm("ctl", "restart", timeout=120)
            self.count("chasmd_ctl_restart")
            if out is None or out.returncode != 0:
                self.anomaly("ctl_restart_failed", code=out.returncode if out else None,
                             err=(err or "")[-400:])
                # Bring chasmd back for the rest of the soak.
                self.restart_check(attached, offset, "ctl_restart_failed", st.get("epoch"))
                return
            # It prints the new chasmd's status once recovered, as `start`
            # judges it: ready, or its scheduler on with a run blocked.
            after = self.fields(out.stdout)
            if after.get("pid") == st.get("pid"):
                self.anomaly("ctl_restart_same_pid", pid=st.get("pid"))
            if after.get("phase") != "ready" and after.get("scheduler_enabled") != "true":
                self.anomaly("ctl_restart_returned_unready", printed=out.stdout[-400:])
            self.restart_check(attached, offset, "ctl_restart", st.get("epoch"), start=False)

    def restart_check(self, attached, app_offset, how, epoch=None, start=True):
        t0 = now()
        # The app may start chasmd itself; ctl start does if it hasn't.
        out = self.ctl("start", timeout=120) if start else None
        st = self.wait_ready(120)
        if not st:
            self.anomaly("chasmd_not_ready", how=how, start_out=out)
            return
        self.count("chasmd_ready")
        self.journal("chasmd_ready", how=how, pid=st["pid"], epoch=st.get("epoch"),
                     secs=round(now() - t0, 2))
        if epoch is not None and int(st.get("epoch", 0)) <= int(epoch):
            self.anomaly("epoch_not_advanced", how=how, before=epoch, after=st.get("epoch"))
        # Every run attached before is attached again, to the same child,
        # unless the soak killed its shim meanwhile.
        end = now() + 30
        missing = {}
        while now() < end:
            st = self.status() or {"runs": {}}
            missing = {}
            for key, before in attached.items():
                if key in self.killed_runs:
                    continue
                after = st["runs"].get(key)
                if not after or after.get("state") != "attached" or \
                        after.get("child_pid") != before.get("child_pid"):
                    missing[key] = (before, after)
            if not missing:
                break
            time.sleep(1)
        # A run whose child exited by itself meanwhile isn't a loss.
        for key, (before, after) in list(missing.items()):
            if after is None or after.get("state") in ("ended", "exited"):
                child = before.get("child_pid")
                if child and not pid_alive(int(child)):
                    self.journal("run_ended_during_outage", run=list(key))
                    del missing[key]
        if missing:
            self.anomaly("runs_not_reattached", how=how,
                         runs={f"{k[0]}/{k[1]}": v for k, v in missing.items()})
        else:
            self.journal("reattached", how=how, runs=len(attached))
        if self.app:
            if not self.wait_log(self.app[1], "chasm-app: ready on channel", app_offset, 60):
                self.anomaly("app_not_ready_after_chasmd", how=how, tail=tail(self.app[1]))

    def burst(self, n):
        """Starts draft edits on up to `n` idle sessions in threads of
        their own; returns the threads."""
        with self.lock:
            free = [s for s in self.sessions.values() if not s.busy and not s.settled]
            picked = self.rng.sample(free, min(n, len(free)))
            for s in picked:
                s.busy = True
                self.busy += 1

        def one(s):
            try:
                self.set_draft(s, random.Random(s.id + str(now())))
            finally:
                with self.lock:
                    s.busy = False
                    self.busy -= 1
                    self.busy_cv.notify_all()
        threads = [threading.Thread(target=one, args=(s,), daemon=True) for s in picked]
        for t in threads:
            t.start()
        return threads

    def kill_shim(self):
        st = self.status()
        if not st:
            return
        try:
            pids = self.ours("chasm-shim")
        except (RuntimeError, OSError) as e:
            self.anomaly("selection_refused", role="chasm-shim", error=str(e))
            return
        candidates = []
        for pid in pids:
            a = args_of(pid)
            m = re.search(r"/sessions/([0-9A-Z]{26})/runs/(\d+)$", a)
            if m and (m.group(1) in self.sessions or m.group(1) in self.terminals):
                candidates.append((pid, (m.group(1), m.group(2))))
        if not candidates:
            return
        # Keep a long-lived cohort: the first third of the sessions, and
        # the first terminal, are never killed.
        cohort = set(list(self.sessions)[: max(1, len(self.sessions) // 3)])
        cohort |= set(list(self.terminals)[:1])
        candidates = [c for c in candidates if c[1][0] not in cohort]
        if not candidates:
            return
        pid, key = self.rng.choice(candidates)
        self.log(f"kill -9 shim {pid} of {key[0][-6:]}/{key[1]}")
        with self.lock:
            self.killed_runs.add(key)
        if not self.send_signal(pid, signal.SIGKILL, "chasm-shim"):
            with self.lock:
                self.killed_runs.discard(key)
        else:
            self.count("shim_kill9")
            if key[0] in self.terminals:
                self.terminals[key[0]]["killed"] = True

    def reopen_terminals(self):
        for tid, t in self.terminals.items():
            if not t.get("killed"):
                continue
            st = self.status() or {"runs": {}}
            runs = {int(r): f for (i, r), f in st["runs"].items() if i == tid}
            if runs and runs[max(runs)].get("state") == "attached" and \
                    max(runs) > int(t.get("run") or 1):
                continue
            run = str(max(runs)) if runs else (t.get("run") or "1")
            aid, res = self.act("reopen-terminal", tid, run)
            self.journal("terminal_reopen", terminal=tid, result=res)
            if not is_done(res):
                t["reopen_failures"] = t.get("reopen_failures", 0) + 1
                if t["reopen_failures"] >= 2:
                    self.anomaly("terminal_not_reopened", terminal=tid, result=res)
            if is_done(res):
                t["killed"] = False
                t["reopened"] = True
                st = self.status() or {"runs": {}}
                runs = [int(r) for (i, r) in st["runs"] if i == tid]
                t["run"] = str(max(runs)) if runs else run

    def chaos(self, steady):
        """One chaos event. In a steady window only shims die."""
        roll = self.rng.random()
        if self.real:
            # Few events in a real run, so each kind comes round in turn.
            if steady:
                return
            events = [self.kill_chasmd, self.restart_app, self.restart_chasmd]
            events[self.counts.get("real_chaos", 0) % len(events)]()
            self.count("real_chaos")
            return
        if steady:
            if roll < 0.3:
                self.kill_shim()
            return
        if roll < 0.35:
            self.kill_chasmd()
        elif roll < 0.5:
            if self.opts.integration and self.rng.random() < 0.5:
                self.ctl_restart()
            else:
                self.restart_chasmd()
        elif roll < 0.8:
            self.kill_shim()
        else:
            self.restart_app()

    def restart_app(self):
        if not self.opts.app:
            return
        sig = signal.SIGKILL if self.rng.random() < 0.5 else signal.SIGTERM
        self.log(f"restart app ({signal.Signals(sig).name})")
        # Not under a chasmd restart's check of the app's log.
        with self.chaos_lock, self.app_lock:
            self.app_stop(sig)
            self.count("app_restart")
            time.sleep(self.rng.uniform(0.5, 5))
            self.app_start()

    # -- sampling

    def sample(self):
        t = round(now(), 1)
        rows = []
        for role in ROLES:
            try:
                pids = self.ours(role)
            except RuntimeError as e:
                self.anomaly("selection_refused", role=role, error=str(e))
                continue
            for pid in pids:
                m = mem_kb(pid)
                fds = fd_count(pid)
                if m is None:
                    continue
                key = ""
                if role == "chasm-shim":
                    a = args_of(pid)
                    mm = re.search(r"/sessions/([0-9A-Z]{26})/runs/(\d+)$", a)
                    if mm:
                        kind = "t" if mm.group(1) in self.terminals else "s"
                        key = f"{kind}:{mm.group(1)}/{mm.group(2)}"
                rows.append(f"{t},{self.window},{role},{pid},{key},{m[0]},{m[1]},{fds}")
        for name in ("chasm.sqlite", "chasm.sqlite-wal", "history.sqlite-wal", "cache.sqlite-wal"):
            try:
                size = (Path(self.data_dir) / name).stat().st_size
            except FileNotFoundError:
                continue
            rows.append(f"{t},{self.window},file,0,{name},{size // 1024},0,0")
        size = 0
        for f in Path(self.data_dir).rglob("*"):
            try:
                size += f.stat().st_size if f.is_file() else 0
            except FileNotFoundError:
                pass
        rows.append(f"{t},{self.window},file,0,data_dir,{size // 1024},0,0")
        with self.lock:
            self.metrics_f.write("\n".join(rows) + "\n")

    def sampler(self):
        while not self.stop.wait(30):
            try:
                self.sample()
                self.app_check_alive()
            except Exception as e:  # noqa: BLE001
                self.anomaly("sampler_error", error=repr(e))

    # -- checkpoints

    def pause(self):
        """Stops the drivers; whether they all finished their steps."""
        with self.busy_cv:
            self.drive.clear()
            if not self.busy_cv.wait_for(lambda: self.busy == 0, timeout=300):
                self.anomaly("pause_timeout", busy=self.busy)
                return False
            return True

    def quiesce(self, timeout=240):
        """Answers requests, interrupts working turns, resumes ended runs
        and restores settled sessions until every agent is idle with
        nothing queued."""
        end = now() + timeout
        rng = random.Random(self.opts.seed)
        while now() < end:
            pending = []
            for s in self.sessions.values():
                live = self.live(s.id)
                if live is None:
                    pending.append(s.id)
                    continue
                busy = ("Running" in live.get("turn", {}) or live.get("open_requests")
                        or s.settled)
                if busy:
                    pending.append(s.id)
                    self.step(s, rng, quiesce=True)
                elif "Ended" in live.get("run", {}):
                    with self.db() as con:
                        waiting = con.execute(
                            "SELECT count(*) FROM prompts WHERE session_id = ? AND "
                            "status = 'queued'", (s.id,)).fetchone()[0]
                    if waiting:
                        # Its resume was blocked or failed: try it by hand.
                        pending.append(s.id)
                        out, err = self.chasm("ctl", "resume", s.id, timeout=60)
                        self.journal("quiesce_resume", session=s.id,
                                     ok=bool(out and out.returncode == 0),
                                     err=(err or "")[-300:])
            if not pending:
                ids = list(self.sessions)
                with self.db() as con:
                    queued = con.execute(
                        "SELECT count(*) FROM prompts WHERE status = 'queued' AND session_id "
                        f"IN ({','.join('?' * len(ids))})", ids).fetchone()[0]
                if queued == 0:
                    return True
            time.sleep(2)
        self.anomaly("quiesce_timeout", pending=pending[:10])
        return False

    def checkpoint(self, label):
        self.log(f"checkpoint {label}")
        idle = self.pause()
        settled = self.quiesce()
        t0 = now()
        problems = 0
        problems += self.check_receipts()
        problems += self.check_replays()
        problems += self.check_drafts()
        problems += self.check_transcripts(settled)
        problems += self.check_index()
        problems += self.check_runs()
        problems += self.check_terminals()
        problems += self.check_db()
        problems += self.check_app_logs()
        problems += self.check_pruning()
        if self.lane:
            problems += self.lane_check(idle)
        self.journal("checkpoint", label=label, problems=problems, settled=settled,
                     secs=round(now() - t0, 1))
        self.log(f"checkpoint {label}: {problems} problems ({now() - t0:.0f}s)")
        self.sample()
        if not self.stop.is_set():
            self.drive.set()

    def retained(self, aid, margin=0):
        """Whether chasmd surely still keeps what action `aid` left behind,
        its receipt and prompt row, `margin` seconds from now (a negative
        margin is in the past): always, unless the soak shortened the
        window with --retain."""
        if self.opts.retain is None:
            return True
        return ulid_secs(aid) > now() + margin - self.opts.retain

    def check_receipts(self):
        results = {}
        unresolved = set()
        started, answered, kills = {}, {}, []
        with open(self.work / "journal.jsonl") as f:
            for line in f:
                e = json.loads(line)
                if e["kind"] == "result":
                    results[e["id"]] = e["result"]
                    answered[e["id"]] = e["t"]
                elif e["kind"] == "act":
                    started[e["id"]] = e["t"]
                elif e["kind"] == "unresolved":
                    unresolved.add(e["id"])
                elif e["kind"] == "signal" and e["role"] == "chasmd" and e["sig"] == 9:
                    kills.append(e["t"])
        problems = 0
        with self.db() as con:
            rows = con.execute("SELECT action_id, result, created_at FROM receipts").fetchall()
        stored = {aid: result for aid, result, _ in rows}
        created = {aid: at / 1000 for aid, _, at in rows}
        # Actions in flight across a chasmd kill -9, and of those the ones
        # committed before it: their answer was lost with the connection,
        # and the client's resend got the stored receipt.
        straddled = [aid for aid in answered
                     if any(started.get(aid, k) < k < answered[aid] for k in kills)]
        before = [aid for aid in straddled if created.get(aid, 1e18) < max(
            k for k in kills if started[aid] < k < answered[aid])]
        self.journal("straddled", n=len(straddled), committed_before_kill=len(before))
        # OpenProject keeps no receipt: registering again finds the project.
        unstored = {e for e, a in self.act_args().items() if a[0] == "open-project"}
        for aid, result in results.items():
            if aid in unstored:
                continue
            got = stored.get(aid)
            if got is None and not self.retained(aid, margin=5):
                self.count("receipt_pruned")
            elif got is None:
                self.anomaly("receipt_missing", id=aid, result=result)
                problems += 1
            elif json.loads(got) != result:
                self.anomaly("receipt_differs", id=aid, result=result, stored=json.loads(got))
                problems += 1
        # An unresolved action may still have been decided; its receipt
        # then shows once, which a retry with its ID returns.
        for aid in unresolved - set(results):
            if aid in stored:
                self.journal("unresolved_has_receipt", id=aid, stored=stored[aid])
        self.journal("receipts_checked", n=len(results), stored=len(stored))
        return problems

    def act_args(self):
        """Each action's arguments, by ID, from the journal."""
        args = {}
        with open(self.work / "journal.jsonl") as f:
            for line in f:
                e = json.loads(line)
                if e["kind"] == "act":
                    args[e["id"]] = e["args"]
        return args

    def check_replays(self, n=20):
        """Sends a sample of decided actions again, same ID and payload:
        each must answer with its first result and change nothing."""
        decided = {}
        args = {}
        with open(self.work / "journal.jsonl") as f:
            for line in f:
                e = json.loads(line)
                if e["kind"] == "act":
                    args[e["id"]] = e["args"]
                elif e["kind"] == "result" and e["id"] in args:
                    decided[e["id"]] = e["result"]
        problems = 0
        # Only those whose receipts outlast the replay; an older one is
        # refused as Expired.
        decided = {aid: r for aid, r in decided.items() if self.retained(aid, margin=120)
                   and args[aid][0] != "open-project"}
        sample = self.rng.sample(sorted(decided), min(n, len(decided)))
        before = self.db_state()
        for aid in sample:
            out, err = self.chasm("ctl", "act", "--action-id", aid, *args[aid], timeout=60)
            got = None
            for line in (out.stdout if out else "").splitlines():
                if line.startswith("{"):
                    try:
                        got = json.loads(line).get("result")
                    except ValueError:
                        pass
            if got != decided[aid]:
                self.anomaly("replay_differs", id=aid, args=args[aid], first=decided[aid],
                             replay=got, err=(err or "")[-200:])
                problems += 1
        after = self.db_state()
        if after != before:
            self.anomaly("replay_changed_state", before=before, after=after, ids=sample)
            problems += 1
        self.count("replayed", len(sample))
        return problems

    def db_state(self):
        """What a replayed action must not change: row counts and the
        drafts' revisions."""
        # Retention may delete prompts and receipts meanwhile.
        tables = ("sessions", "dispositions", "terminals")
        if self.opts.retain is None:
            tables += ("prompts", "receipts")
        with self.db() as con:
            counts = {t: con.execute(f"SELECT count(*) FROM {t}").fetchone()[0]
                      for t in tables}
            counts["draft_revs"] = con.execute(
                "SELECT coalesce(sum(rev), 0) FROM drafts").fetchone()[0]
        return counts

    def check_drafts(self):
        problems = 0
        with self.db() as con:
            rows = {sid: (rev, text) for sid, rev, text in
                    con.execute("SELECT session_id, rev, text FROM drafts")}
        for s in self.sessions.values():
            got = rows.get(s.id, (0, ""))
            if s.draft_unknown:
                s.draft, s.draft_unknown = tuple(got), False
                continue
            if tuple(got) != tuple(s.draft):
                self.anomaly("draft_lost", session=s.id, model=s.draft, stored=got)
                problems += 1
                s.draft = tuple(got)
        # What chasmd publishes matches what it stores, for a sample.
        for s in random.sample(list(self.sessions.values()), min(4, len(self.sessions))):
            body = self.watch_snapshot(f"live:{s.id}")
            if not body:
                self.anomaly("live_snapshot_unavailable", session=s.id)
                problems += 1
                continue
            d = body.get("Live", {}).get("live", {}).get("draft", {})
            if (d.get("rev"), d.get("text")) != tuple(s.draft):
                self.anomaly("draft_published_differs", session=s.id, model=s.draft,
                             published=d)
                problems += 1
        return problems

    def timeline_prompts(self, sid):
        """{action id: [first line of each user item it shows as]} from the
        session's timeline, or None."""
        text = self.ctl("timeline", sid, timeout=120)
        if text is None:
            return None
        seen = {}
        for m in re.finditer(r"^  user \(([0-9A-Z]{26})\): (.*)$", text, re.M):
            seen.setdefault(m.group(1), []).append(m.group(2))
        return seen

    def check_transcripts(self, settled):
        """Each prompt the soak sent is in its session's transcript once,
        with its text; one taken off the queue never is."""
        problems = 0
        with self.db() as con:
            prompts = {aid: (sid, status, run, intent) for aid, sid, status, run, intent in
                       con.execute("SELECT action_id, session_id, status, run, intent_id "
                                   "FROM prompts")}
            outbox = dict(con.execute("SELECT intent_id, status FROM outbox"))
        for s in self.sessions.values():
            self.adopt_pending(s, prompts)
            seen = self.timeline_prompts(s.id)
            missing = [aid for aid in s.sent if aid not in s.removed and aid not in s.undelivered
                       and prompts.get(aid, (0, ""))[1] == "dispatched" and aid not in (seen or {})]
            if seen is not None and missing and settled:
                # The projection may trail the outbox by a moment.
                time.sleep(3)
                seen = self.timeline_prompts(s.id)
            if seen is None:
                self.anomaly("timeline_unavailable", session=s.id)
                problems += 1
                continue
            for aid, shown in seen.items():
                if len(shown) > 1:
                    self.anomaly("prompt_duplicated", session=s.id, action=aid, times=len(shown))
                    problems += 1
                if aid in s.removed:
                    self.anomaly("removed_prompt_ran", session=s.id, action=aid,
                                 text=s.sent.get(aid))
                    problems += 1
                elif aid in s.sent and shown[0] != s.sent[aid].split("\n")[0][:len(shown[0])]:
                    self.anomaly("prompt_text_differs", session=s.id, action=aid,
                                 sent=s.sent[aid], shown=shown[0])
                    problems += 1
            for aid in list(s.sent):
                if aid in s.removed or aid in s.undelivered:
                    continue
                row = prompts.get(aid)
                if row is None and not self.retained(aid, margin=5):
                    self.count("prompt_pruned")
                    continue
                if row is None:
                    self.anomaly("prompt_row_missing", session=s.id, action=aid,
                                 text=s.sent[aid])
                    problems += 1
                    continue
                sid, status, run, intent = row
                if sid != s.id:
                    self.anomaly("prompt_wrong_session", session=s.id, action=aid, stored=sid)
                    problems += 1
                if status == "dispatched":
                    if aid in seen:
                        continue
                    ostatus = outbox.get(intent)
                    killed = (s.id, str(run)) in self.killed_runs
                    if ostatus in ("uncertain", "unsent", "failed") or (
                            killed and ostatus == "written"):
                        # Its run died before or while it was written, or
                        # before the agent echoed it; the UI offers Resend.
                        self.count(f"prompt_{ostatus}")
                        s.undelivered.add(aid)
                        if not killed and ostatus != "unsent":
                            self.anomaly("prompt_undelivered_on_live_run", session=s.id,
                                         action=aid, run=run, outbox=ostatus)
                            problems += 1
                        continue
                    if settled:
                        self.anomaly("prompt_not_in_transcript", session=s.id, action=aid,
                                     text=s.sent[aid], run=run, outbox=ostatus)
                        problems += 1
                elif settled:
                    self.anomaly("prompt_still_queued", session=s.id, action=aid)
                    problems += 1
        return problems

    def adopt_pending(self, s, prompts):
        """A send whose result the soak never got counts as sent if chasmd
        stored its prompt."""
        for aid, text in list(s.pending.items()):
            if aid in prompts:
                s.sent[aid] = text
            del s.pending[aid]

    def check_index(self):
        body = self.watch_snapshot("index")
        if not body:
            self.anomaly("index_unavailable")
            return 1
        rows = body.get("Index", {}).get("rows", [])
        listed = {}
        terms = set()
        for row in rows:
            if "Session" in row:
                listed[row["Session"]["id"]] = row["Session"]
            elif "Terminal" in row:
                terms.add(row["Terminal"].get("id"))
        problems = 0
        for s in self.sessions.values():
            row = listed.get(s.id)
            if row is None:
                self.anomaly("session_not_listed", session=s.id)
                problems += 1
            elif row.get("cwd") != s.cwd:
                self.anomaly("session_cwd_changed", session=s.id, cwd=row.get("cwd"),
                             expected=s.cwd)
                problems += 1
        for tid in self.terminals:
            if tid not in terms:
                self.anomaly("terminal_not_listed", terminal=tid)
                problems += 1
        return problems

    def check_runs(self):
        st = self.status()
        if not st:
            self.anomaly("status_unavailable")
            return 1
        problems = 0
        for key, f in st["runs"].items():
            state = f.get("state")
            if state in ("blocked", "spawn_failed", "missing", "starting") or (
                    state == "interrupted" and key not in self.killed_runs):
                self.anomaly("run_bad_state", run="/".join(key), state=state, line=f)
                problems += 1
        # Each session's latest run is attached.
        for s in self.sessions.values():
            runs = sorted(int(r) for (sid, r) in st["runs"] if sid == s.id)
            if not runs and s.max_run:
                self.anomaly("runs_unlisted", session=s.id, max=s.max_run)
                problems += 1
            if runs and runs[-1] < s.max_run:
                self.anomaly("run_went_back", session=s.id, runs=runs, max=s.max_run)
                problems += 1
            if runs:
                s.max_run = max(s.max_run, runs[-1])
        return problems

    def check_terminals(self):
        problems = 0
        for tid, t in self.terminals.items():
            beat = t["beat"]
            try:
                n = int(beat.read_text().strip())
            except (OSError, ValueError):
                n = 0
            last = t.get("count", 0)
            # A reopened terminal runs an interactive shell, not the flood:
            # its latest run is attached instead.
            if t.get("reopened") and not t.get("killed"):
                st = self.status() or {"runs": {}}
                runs = {int(r): f for (i, r), f in st["runs"].items() if i == tid}
                if not runs or runs[max(runs)].get("state") != "attached":
                    self.anomaly("terminal_reopened_not_attached", terminal=tid,
                                 runs={k: v.get("state") for k, v in runs.items()})
                    problems += 1
            elif not t.get("killed") and n <= last:
                self.anomaly("terminal_stalled", terminal=tid, count=n)
                problems += 1
            t["count"] = n
        self.reopen_terminals()
        return problems

    def check_app_logs(self):
        """An app that keeps losing sync with a topic says so on stderr;
        more than a few times between checkpoints is a loop."""
        problems = 0
        for log in sorted(self.work.glob("app-*.log")):
            try:
                lines = log.read_text(errors="replace").splitlines()
            except OSError:
                continue
            seen = self.app_log_seen.get(log.name, 0)
            new = [l for l in lines[seen:] if " desynced: " in l]
            self.app_log_seen[log.name] = len(lines)
            if len(new) > 20:
                self.anomaly("app_desync_loop", log=str(log), count=len(new), first=new[0])
                problems += 1
        return problems

    def check_db(self):
        problems = 0
        for name in ("chasm.sqlite", "history.sqlite", "cache.sqlite"):
            path = Path(self.data_dir) / name
            if not path.exists():
                continue
            con = sqlite3.connect(f"file:{path}?mode=ro", uri=True, timeout=30)
            try:
                result = [r[0] for r in con.execute("PRAGMA quick_check").fetchall()]
            finally:
                con.close()
            if result != ["ok"]:
                self.anomaly("db_check_failed", db=name, result=result[:20])
                problems += 1
        return problems

    # -- pruning

    def check_pruning(self):
        """With a short --retain, chasmd's own passes advance the receipt
        cutoff, delete old receipts, and refuse a pruned action ID as
        Expired without carrying it out."""
        if self.opts.retain is None:
            return 0
        problems = 0
        with self.db() as con:
            cutoff = con.execute(
                "SELECT receipts_pruned_before FROM daemon WHERE id = 1").fetchone()[0]
            kept = {r[0] for r in con.execute("SELECT action_id FROM receipts")}
        cutoff_s = cutoff / 1000
        every = self.opts.prune_every or 600
        self.journal("prune_cutoff", cutoff=cutoff, age=round(now() - cutoff_s, 1))
        if cutoff < self.prune_cutoff:
            self.anomaly("prune_cutoff_went_back", before=self.prune_cutoff, after=cutoff)
            problems += 1
        self.prune_cutoff = max(self.prune_cutoff, cutoff)
        # What the pass deletes is gone, but for a minute's batches.
        margin = cutoff - 60_000
        first = ulid_at(margin)
        with self.db() as con:
            stale = con.execute(
                "SELECT count(*) FROM receipts WHERE created_at < ? AND action_id < ? AND "
                "action_id NOT IN (SELECT action_id FROM dispositions WHERE action_id IS NOT "
                "NULL)", (margin, first)).fetchone()[0]
        if stale:
            self.anomaly("prune_left_receipts", count=stale, cutoff=cutoff)
            problems += 1
        # A pass waits for recovery after each restart, so allow a few
        # intervals beyond the window.
        if now() - self.start > self.opts.retain + 4 * every + 120 and \
                now() - cutoff_s > self.opts.retain + 4 * every + 120:
            self.anomaly("prune_not_running", cutoff_age=round(now() - cutoff_s),
                         retain=self.opts.retain, every=every)
            problems += 1
        args = {}
        with open(self.work / "journal.jsonl") as f:
            for line in f:
                e = json.loads(line)
                if e["kind"] == "act":
                    args[e["id"]] = e["args"]
                elif e["kind"] == "result" and e["id"] in args and \
                        not is_done(e["result"]):
                    # A rejection with no receipt isn't stored.
                    args.pop(e["id"], None)
        old = [aid for aid in args if aid not in kept and ulid_secs(aid) < cutoff_s - 5
               and args[aid][0] in ("send", "set-draft", "snooze", "wake", "mark-seen")]
        if not old:
            return problems
        before = self.db_state()
        for aid in self.rng.sample(old, min(3, len(old))):
            out, err = self.chasm("ctl", "act", "--action-id", aid, *args[aid], timeout=60)
            got = None
            for line in (out.stdout if out else "").splitlines():
                if line.startswith("{"):
                    try:
                        got = json.loads(line).get("result")
                    except ValueError:
                        pass
            self.count("expired_replayed")
            if rejection(got) != "Expired":
                self.anomaly("pruned_action_not_expired", id=aid, args=args[aid], got=got,
                             err=(err or "")[-200:])
                problems += 1
        if self.db_state() != before:
            self.anomaly("expired_replay_changed_state", before=before, after=self.db_state())
            problems += 1
        return problems

    # -- the integration lane

    def lane_setup(self):
        """A repository whose worktrees the lane creates and removes, one
        it opens and closes as a project, and two agents that message
        each other."""
        git_id = ["-c", "user.name=soak", "-c", "user.email=soak@example.invalid"]
        lane = {"cycle": 0, "editor": None, "messages": [], "project": None,
                "proj_session": None}
        wt = self.work / "repo-wt"
        subprocess.run(["git", "init", "-q", "-b", "main", str(wt)], check=True)
        (wt / "README.md").write_text("# repo-wt\n")
        # The first hook says the hooks started, so the lane can kill
        # chasmd while the second runs; both are safe to run again after an
        # interruption.
        (wt / ".workmux.yaml").write_text(
            "post_create:\n"
            "  - 'pwd > .soak-hook-started'\n"
            "  - 'sleep 2; pwd > .soak-post-create'\n")
        subprocess.run(["git", "-C", str(wt), *git_id, "add", "."], check=True)
        subprocess.run(["git", "-C", str(wt), *git_id, "commit", "-q", "-m", "init"],
                       check=True)
        (wt / ".git" / "info" / "exclude").write_text(".soak-*\n")
        added = self.fields(self.ctl("project", "add", str(wt)))
        if "project" not in added:
            die("cannot add project repo-wt")
        lane["repo_wt"] = wt
        lane["repo_wt_id"] = added["project"]
        lane["base"] = self.git("-C", str(wt), "rev-parse", "HEAD")
        proj = self.work / "repo-proj"
        subprocess.run(["git", "init", "-q", "-b", "main", str(proj)], check=True)
        (proj / "README.md").write_text("# repo-proj\n")
        subprocess.run(["git", "-C", str(proj), *git_id, "add", "."], check=True)
        subprocess.run(["git", "-C", str(proj), *git_id, "commit", "-q", "-m", "init"],
                       check=True)
        lane["repo_proj"] = proj
        # The rewind cycle's worktrees: one per cycle, removed at its end.
        rw = self.work / "repo-rw"
        subprocess.run(["git", "init", "-q", "-b", "main", str(rw)], check=True)
        (rw / "README.md").write_text("# repo-rw\n")
        (rw / "tracked.txt").write_text("tracked 0\n")
        (rw / "staged.txt").write_text("staged 0\n")
        subprocess.run(["git", "-C", str(rw), *git_id, "add", "."], check=True)
        subprocess.run(["git", "-C", str(rw), *git_id, "commit", "-q", "-m", "init"],
                       check=True)
        (rw / ".git" / "info" / "exclude").write_text(".soak-*\n")
        # Files of the main checkout, which no rewind of a linked worktree
        # may touch: one untracked, one ignored.
        (rw / "main-untracked.txt").write_text(f"main {secrets.token_hex(8)}\n")
        (rw / ".soak-main-ignored").write_text(f"ignored {secrets.token_hex(8)}\n")
        added = self.fields(self.ctl("project", "add", str(rw)))
        if "project" not in added:
            die("cannot add project repo-rw")
        lane["repo_rw"] = rw
        lane["repo_rw_id"] = added["project"]
        lane["rw_main"] = manifest(rw)
        lane["rewinds"] = 0
        # Handed over sessions, for the carrier check: (session, nonce).
        lane["handovers"] = []
        pair = []
        for _ in range(2):
            aid, res = self.act("new-session", "--cwd", self.worktrees[0])
            sid = created_session(res)
            if not sid:
                die(f"new-session for the lane failed: {res}")
            pair.append(sid)
        lane["pair"] = pair
        self.lane = lane
        self.log(f"integration lane: repo-wt, repo-proj, agents {pair[0][-6:]} {pair[1][-6:]}")

    def lane_loop(self):
        steps = [self.lane_worktree, self.lane_message, self.lane_rewind, self.lane_project,
                 self.lane_config]
        rng = random.Random(f"{self.opts.seed}-lane")
        n = 0
        while not self.stop.is_set():
            if not self.drive.wait(1):
                continue
            with self.lock:
                if self.stop.is_set() or not self.drive.is_set():
                    continue
                self.busy += 1
            step = steps[n % len(steps)]
            n += 1
            t0 = now()
            ok = False
            try:
                step(rng)
                ok = True
            except Exception as e:  # noqa: BLE001 - logged and the soak goes on
                self.anomaly("lane_error", step=step.__name__, error=repr(e))
            finally:
                self.journal("lane_step", step=step.__name__, ok=ok,
                             secs=round(now() - t0, 1))
                with self.lock:
                    self.busy -= 1
                    self.busy_cv.notify_all()
            self.stop.wait(rng.uniform(5, 20))

    def targeted(self, rng):
        """Whether the lane kills chasmd itself during its next operation:
        sometimes, in a chaos window."""
        return self.window.startswith("chaos") and rng.random() < 0.5

    def targeted_kill(self, what, still):
        """Kills chasmd if `still()` holds once the chaos lock is taken;
        counts it only if chasmd was signalled."""
        if self.kill_chasmd(still=still):
            self.count("lane_targeted_kill")
            self.journal("lane_targeted_kill", at=what)
        else:
            self.count("lane_targeted_missed")

    def lane_act(self, *args):
        """`act` for a worktree operation, whose hooks take a while."""
        return self.act(*args, deadline=400)

    def git(self, *args):
        out = subprocess.run(["git", "-c", "user.name=soak", "-c",
                              "user.email=soak@example.invalid", *args],
                             capture_output=True, text=True)
        return out.stdout.strip() if out.returncode == 0 else None

    def index_rows(self, tries=3):
        """The Index's rows, trying again while chasmd restarts; None if it
        never answered."""
        for i in range(tries):
            body = self.watch_snapshot("index")
            if body:
                return body.get("Index", {}).get("rows", [])
            if i + 1 < tries:
                self.wait_ready(60)
        return None

    def worktree_op(self, *args, op=None):
        """Runs a create or restore, then runs it again from the step it
        stopped at while chasmd interrupted it; (action id, result)."""
        aid, res = self.lane_act(*args)
        # The run a retry acts on: the operation's own, then each retry's.
        attempt = aid
        for _ in range(3):
            if rejection(res) != "WorktreeFailed" or \
                    res["Rejected"]["reason"]["WorktreeFailed"].get("stage") != "Interrupted":
                break
            self.count(f"wt_{op}_interrupted")
            attempt, res = self.lane_act("retry-worktree-op", "--attempt", attempt, aid)
            self.journal("wt_retry", op=aid, result=res)
            if is_done(res):
                self.count(f"wt_{op}_retried")
        return aid, res

    def wt_create(self, rng, branch):
        """Creates worktree `branch` in repo-wt; its path, or None
        (reported)."""
        lane = self.lane
        killer, done = None, threading.Event()
        if self.targeted(rng):
            # The worktree goes in `<repo>__worktrees/<branch>` by default.
            started = self.work / "repo-wt__worktrees" / branch / ".soak-hook-started"
            hooked = self.work / "repo-wt__worktrees" / branch / ".soak-post-create"

            def go():
                end = now() + 60
                while now() < end and not done.is_set() and not started.exists():
                    time.sleep(0.05)
                if started.exists():
                    self.targeted_kill("post_create hook",
                                       lambda: not done.is_set() and not hooked.exists())
            killer = threading.Thread(target=go, daemon=True)
            killer.start()
        aid, res = self.worktree_op("new-worktree", "--project", str(lane["repo_wt"]), branch,
                                    op="create")
        done.set()
        if killer:
            # The kill and its recovery belong to this step.
            killer.join()
        self.journal("wt_create", branch=branch, id=aid, result=res)
        if not is_done(res):
            self.anomaly("wt_create_failed", branch=branch, id=aid, result=res)
            return None
        try:
            path = res["Done"]["created"]["Worktree"]["path"]
        except (KeyError, TypeError):
            # A retry's Done names no worktree: find it in git.
            path = self.wt_path(branch)
        if path is None:
            self.anomaly("wt_create_no_path", branch=branch, result=res)
        return path

    def wt_path(self, branch):
        text = self.git("-C", str(self.lane["repo_wt"]), "worktree", "list", "--porcelain") or ""
        path = None
        for line in text.splitlines():
            if line.startswith("worktree "):
                path = line[len("worktree "):]
            elif line == f"branch refs/heads/{branch}":
                return path
        return None

    def lane_worktree(self, rng):
        """Create (hooks), dirty, remove (snapshot), restore, verify the
        bytes came back, then remove the restored one."""
        lane = self.lane
        lane["cycle"] += 1
        branch = f"soak-{lane['cycle']}"
        self.log(f"lane: worktree {branch}")
        path = self.wt_create(rng, branch)
        if not path:
            return
        p = Path(path).resolve()
        marker = p / ".soak-post-create"
        if not marker.exists() or marker.read_text().strip() not in (path, str(p)):
            self.anomaly("wt_hook_marker", path=path,
                         marker=marker.read_text() if marker.exists() else None)
        rows = self.index_rows()
        listed = lambda rows: any("Worktree" in r and r["Worktree"].get("path") in (path, str(p))
                                  for r in rows)
        if rows is not None and not listed(rows):
            time.sleep(3)
            rows = self.index_rows()
            if rows is not None and not listed(rows):
                self.anomaly("wt_not_listed", path=path)
        # Local work only this worktree has: a commit, a tracked edit and
        # an untracked file.
        nonce = secrets.token_hex(8)
        (p / "committed.txt").write_text(f"commit {nonce}\n")
        if self.git("-C", str(p), "add", "committed.txt") is None or \
                self.git("-C", str(p), "commit", "-q", "-m", f"soak {nonce}") is None:
            self.anomaly("wt_fixture_commit_failed", path=path)
            return
        (p / "README.md").write_text(f"# repo-wt\nedited {nonce}\n")
        (p / "untracked.txt").write_text(f"untracked {nonce}\n")
        head = self.git("-C", str(p), "rev-parse", "HEAD")
        snapshot = self.wt_remove(str(p), delete_branch=False)
        if not snapshot:
            return
        if p.exists():
            self.anomaly("wt_dir_left", path=path)
        listed_snaps = self.ctl("worktree", "removed", str(lane["repo_wt"]))
        if listed_snaps is not None and snapshot not in listed_snaps:
            self.anomaly("wt_snapshot_not_listed", snapshot=snapshot,
                         listed=listed_snaps[-400:])
        aid, res = self.worktree_op("restore-worktree", "--project", str(lane["repo_wt"]),
                                    snapshot, op="restore")
        self.journal("wt_restore", snapshot=snapshot, id=aid, result=res)
        if not is_done(res):
            self.anomaly("wt_restore_failed", snapshot=snapshot, result=res)
            return
        try:
            rpath = res["Done"]["created"]["Worktree"]["path"]
        except (KeyError, TypeError):
            rpath = self.wt_path(branch)
        if not rpath:
            self.anomaly("wt_restore_no_path", snapshot=snapshot, result=res)
            return
        rp = Path(rpath).resolve()
        lost = []
        for name, want in (("committed.txt", f"commit {nonce}\n"),
                           ("README.md", f"# repo-wt\nedited {nonce}\n"),
                           ("untracked.txt", f"untracked {nonce}\n")):
            try:
                got = (rp / name).read_text()
            except OSError:
                got = None
            if got != want:
                lost.append(name)
        if self.git("-C", str(rp), "rev-parse", "HEAD") != head:
            lost.append("HEAD")
        if lost:
            self.anomaly("wt_restore_lost", snapshot=snapshot, path=rpath, lost=lost)
        else:
            self.count("wt_round_trip")
        self.wt_remove(str(rp), delete_branch=True)

    def wt_remove(self, path, delete_branch, project_id=None, repo=None):
        """Inspects and removes a worktree (its canonical path) of repo-wt,
        or of `repo` with `project_id`; the snapshot ref, or None
        (reported)."""
        project_id = project_id or self.lane["repo_wt_id"]
        repo = repo or self.lane["repo_wt"]
        res = None
        for attempt in range(3):
            out, err = self.chasm("ctl", "worktree", "inspect", path, timeout=90)
            try:
                token = json.loads(out.stdout)["InspectWorktree"]["inspection"]["token"]
            except (AttributeError, ValueError, KeyError, TypeError):
                token = None
            if not token:
                if attempt == 2:
                    self.anomaly("wt_inspect_failed", path=path, err=(err or "")[-300:],
                                 out=(out.stdout if out else "")[-300:])
                    return None
                self.wait_ready(60)
                continue
            # With the project named, the same action can be sent again
            # once the directory is gone.
            args = ["remove-worktree", path, "--project-id", project_id,
                    "--token", token, "--allow-processes"]
            if delete_branch:
                args.append("--delete-branch")
            aid, res = self.lane_act(*args)
            self.journal("wt_remove", path=path, id=aid, result=res)
            if is_done(res):
                self.count("wt_removed")
                try:
                    return res["Done"]["created"]["Removed"]["snapshot"]
                except (KeyError, TypeError):
                    self.anomaly("wt_remove_no_snapshot", path=path, result=res)
                    return None
            reason = rejection(res)
            stage = res["Rejected"]["reason"]["WorktreeFailed"].get("stage") \
                if reason == "WorktreeFailed" else None
            if stage == "Interrupted" and not Path(path).exists():
                # Gone before chasmd died: its snapshot is the newest.
                self.count("wt_remove_interrupted_after")
                return self.newest_snapshot(path, repo)
            if reason == "WorktreeChanged" or stage == "Interrupted":
                self.count(f"wt_remove_again:{stage or reason}")
                continue
            break
        self.anomaly("wt_remove_failed", path=path, result=res)
        return None

    def newest_snapshot(self, path, repo):
        """The newest snapshot of the worktree at `path` of `repo`."""
        text = self.ctl("worktree", "removed", str(repo)) or ""
        for line in text.splitlines():
            try:
                snap = json.loads(line)
            except ValueError:
                continue
            if snap.get("path") == path:
                return snap.get("snapshot")
        self.anomaly("wt_interrupted_remove_no_snapshot", path=path, listed=text[-400:])
        return None

    def lane_message(self, rng):
        """`chasm agent send --wait` from one lane agent to the other, as
        the sender: the wait ends with the turn of that prompt, which is
        in the receiver's transcript once and names its sender."""
        a, b = self.lane["pair"]
        if rng.random() < 0.5:
            a, b = b, a
        nonce = f"msg-{secrets.token_hex(6)}"
        targeted = self.targeted(rng)
        if targeted or rng.random() < 0.5:
            # A turn ahead, so the message queues and the wait follows it.
            self.act("send", b, "stream 200 20")
        env = dict(self.env, CHASM_SESSION=a)
        self.log(f"lane: agent send {a[-6:]} -> {b[-6:]}{' (kill)' if targeted else ''}")
        t0 = now()
        proc = subprocess.Popen([str(self.bin / "chasm"), "agent", "send", b, f"done {nonce}",
                                 "--wait", "--timeout", "120s", "--json"], env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if targeted:
            # Once the prompt is stored, while the CLI still waits.
            def stored():
                try:
                    with self.db() as con:
                        return con.execute(
                            "SELECT count(*) FROM prompts WHERE session_id = ? AND text LIKE ?",
                            (b, f"%{nonce}%")).fetchone()[0] > 0
                except sqlite3.Error:
                    return False
            end = now() + 20
            while now() < end and proc.poll() is None and not stored():
                time.sleep(0.05)
            self.targeted_kill("agent send --wait", lambda: proc.poll() is None)
        try:
            out, err = proc.communicate(timeout=200)
        except subprocess.TimeoutExpired:
            proc.kill()
            out, err = proc.communicate()
            self.anomaly("agent_send_hung", sender=a, to=b, nonce=nonce)
            return
        self.journal("agent_send", sender=a, to=b, nonce=nonce, code=proc.returncode,
                     secs=round(now() - t0, 1), out=out[-600:], err=err[-400:],
                     targeted=targeted)
        self.count(f"agent_send_exit:{proc.returncode}")
        if proc.returncode != 0:
            self.anomaly("agent_send_failed", sender=a, to=b, nonce=nonce,
                         code=proc.returncode, out=out[-400:], err=err[-400:],
                         targeted=targeted)
        else:
            try:
                turn = json.loads(out)["turns"][-1]
            except (ValueError, KeyError, IndexError, TypeError):
                turn = None
            prompt = (turn or {}).get("prompt") or {}
            if nonce not in (prompt.get("text") or "") or prompt.get("from") != a or \
                    not (turn or {}).get("reply"):
                self.anomaly("agent_send_wrong_turn", sender=a, to=b, nonce=nonce,
                             out=out[-600:])
        with self.db() as con:
            rows = con.execute(
                "SELECT action_id, from_session, status FROM prompts WHERE session_id = ? "
                "AND text LIKE ?", (b, f"%{nonce}%")).fetchall()
        if len(rows) != 1:
            self.anomaly("agent_send_prompt_rows", to=b, nonce=nonce, rows=rows)
            return
        aid, sender, status = rows[0]
        if sender != a:
            self.anomaly("agent_send_wrong_sender", to=b, nonce=nonce, stored=sender,
                         sender=a)
        self.lane["messages"].append({"to": b, "from": a, "nonce": nonce, "action": aid,
                                      "code": proc.returncode})

    def live_retry(self, sid, tries=3):
        for i in range(tries):
            live = self.live(sid)
            if live is not None:
                return live
            if i + 1 < tries:
                self.wait_ready(60)
        return None

    def lane_project(self, rng):
        """Open repo-proj as the picker does, start a shell and an agent in
        it (or restore the agent it settled), then close it as the app's
        Close project does for what has no tab: settle the agent, close the
        shell."""
        lane = self.lane
        proj = lane["repo_proj"]
        self.log("lane: project open/close")
        aid, res = self.act("open-project", str(proj))
        if not is_done(res):
            self.anomaly("project_open_failed", result=res)
            return
        try:
            created = res["Done"]["created"]["Project"]
        except (KeyError, TypeError):
            self.anomaly("project_open_no_project", result=res)
            return
        if lane["project"] and created["project"] != lane["project"]:
            self.anomaly("project_id_changed", before=lane["project"], after=created["project"])
        lane["project"] = created["project"]
        root = created["root"]
        aid, res = self.act("create-shell", root)
        try:
            tid = res["Done"]["created"]["Terminal"]["terminal"]
        except (KeyError, TypeError):
            self.anomaly("project_shell_failed", result=res)
            tid = None
        try:
            self.project_agent(root)
        finally:
            self.project_close(tid)

    def project_agent(self, root):
        """Starts or restores the project's agent and has it finish a turn."""
        lane = self.lane
        sid = lane["proj_session"]
        if sid:
            aid, res = self.act("restore", sid)
            if not is_done(res):
                self.anomaly("project_restore_failed", session=sid, result=res)
        else:
            aid, res = self.act("new-session", "--cwd", root)
            sid = created_session(res)
            if not sid:
                self.anomaly("project_session_failed", result=res)
                return
            lane["proj_session"] = sid
        live = self.live_retry(sid)
        if live is None:
            self.anomaly("project_live_unavailable", session=sid)
            return
        before = live.get("last_turn")
        aid, res = self.act("send", sid, f"done proj-{lane['cycle']}")
        if not is_done(res):
            self.anomaly("project_send_failed", session=sid, result=res)
            return
        # A restored session's send resumes it in a new run: wait for that
        # run's turn to end.
        end = now() + 90
        while now() < end:
            live = self.live(sid) or {}
            if "Running" in live.get("run", {}) and "Running" not in live.get("turn", {}) \
                    and not live.get("open_requests") and live.get("last_turn") \
                    and live.get("last_turn") != before:
                return
            time.sleep(1)
        self.anomaly("project_turn_not_done", session=sid, live=live)

    def project_close(self, tid):
        lane = self.lane
        sid = lane["proj_session"]
        if tid:
            aid, res = self.act("close-terminal", tid)
            if not is_done(res):
                self.anomaly("project_close_terminal_failed", terminal=tid, result=res)
        if not sid:
            return
        for _ in range(10):
            aid, res = self.act("settle", sid)
            # Not attached yet after a restart: the app would try again.
            if rejection(res) != "RunUnavailable":
                break
            time.sleep(2)
        if not is_done(res):
            self.anomaly("project_settle_failed", session=sid, result=res)
        end = now() + 30
        left = None
        while now() < end:
            st = self.status()
            if st is None:
                time.sleep(1)
                continue
            left = [k for k, v in st["runs"].items()
                    if k[0] in (sid, tid) and v.get("state") == "attached"]
            if not left:
                break
            time.sleep(1)
        if left is None:
            self.anomaly("project_close_status_unavailable")
        elif left:
            self.anomaly("project_close_left_runs", runs=[list(k) for k in left])
        rows = self.index_rows()
        if rows is None:
            self.anomaly("project_close_index_unavailable")
            return
        session = next((r["Session"] for r in rows if "Session" in r and
                        r["Session"]["id"] == sid), None)
        if tid and any("Terminal" in r and r["Terminal"].get("id") == tid for r in rows):
            self.anomaly("project_closed_terminal_listed", terminal=tid)
        if session is None or "Settled" not in (session.get("disposition") or {}):
            self.anomaly("project_session_not_settled", session=sid,
                         disposition=(session or {}).get("disposition"))
        else:
            self.count("project_cycles")

    def lane_config(self, rng):
        """Edits config.yaml under a live Workspace subscription: it must
        publish the new editor, and a broken file must keep the last good
        config and say why."""
        lane = self.lane
        n = self.counts.get("config_edits", 0) + 1
        self.count("config_edits")
        path = self.work / "config.yaml"
        base = [l for l in path.read_text().splitlines() if not l.startswith("editor:")]
        prev = lane["editor"]
        good = "\n".join(base + ([f"editor: {prev}"] if prev else [])) + "\n"
        editor = f"soak-editor-{n}"
        text = "\n".join(base + [f"editor: {editor}"]) + "\n"

        def write(content):
            tmp = self.work / "config.yaml.tmp"
            tmp.write_text(content)
            os.replace(tmp, path)

        gen = self.chaos_gen
        try:
            if rng.random() < 0.4:
                self.log("lane: config.yaml broken, then fixed")
                ok, cfg = self.watch_config(lambda: write(good + "retention: [unclosed\n"),
                                            lambda c: bool(c.get("diagnostics")))
                # A chasmd started on a broken file has only the defaults.
                if gen == self.chaos_gen:
                    if not ok:
                        self.anomaly("config_broken_not_reported", config=cfg)
                    elif cfg.get("editor") != prev:
                        self.anomaly("config_broken_changed_editor", expected=prev, config=cfg)
            else:
                self.log(f"lane: config.yaml editor {editor}")
            gen = self.chaos_gen
            ok, cfg = self.watch_config(lambda: write(text),
                                        lambda c: c.get("editor") == editor
                                        and not c.get("diagnostics"))
        finally:
            # Never leave a broken file behind.
            if path.read_text() != text:
                write(text)
        lane["editor"] = editor
        if not ok and gen != self.chaos_gen:
            # chasmd restarted under the subscription: a new one must see it.
            self.wait_ready(120)
            body = self.watch_snapshot("workspace")
            cfg = ((body or {}).get("Workspace") or {}).get("config") or {}
            ok = cfg.get("editor") == editor and not cfg.get("diagnostics")
            self.count("config_watch_restarted")
        if not ok:
            self.anomaly("config_edit_not_published", editor=editor, config=cfg)

    def watch_config(self, change, want, timeout=20):
        """Subscribes to `workspace`, takes its first snapshot, calls
        `change`, and reads snapshots on the same subscription until one's
        config satisfies `want`. (ok, last config seen, {} if none)."""
        proc = subprocess.Popen([str(self.bin / "chasm"), "ctl", "watch", "workspace"],
                                env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL)
        sel = selectors.DefaultSelector()
        sel.register(proc.stdout, selectors.EVENT_READ)
        buf = b""
        changed = False
        cfg = {}
        end = now() + timeout
        try:
            while now() < end:
                if not sel.select(end - now()):
                    break
                chunk = os.read(proc.stdout.fileno(), 1 << 16)
                if not chunk:
                    break
                buf += chunk
                while b"\n" in buf:
                    line, buf = buf.split(b"\n", 1)
                    if not line.startswith(b'{"Snapshot"'):
                        continue
                    try:
                        body = json.loads(line)["Snapshot"]["body"]["Workspace"]
                    except (ValueError, KeyError, TypeError):
                        continue
                    cfg = body.get("config") or {}
                    if not changed:
                        change()
                        changed = True
                    elif want(cfg):
                        return True, cfg
            if not changed:
                change()
            return False, cfg
        finally:
            sel.close()
            if proc.poll() is None:
                proc.kill()
            proc.wait()

    # -- rewind, changes, fork and handoff

    def lane_rewind(self, rng):
        """One worktree's life with a session that rewinds: a turn, local
        edits, a held turn whose changes are fetched while it runs (and
        chasmd or the app restarts under it), another turn and edits; a
        fork at the first reply; a rewind without files and its undo, a
        rewind with files (sometimes undone and made again) while another
        session sends there; a turn that makes the rewind permanent and a
        retention pass that must take its refs; a handoff to Codex whose
        carrier goes out once; then the sessions settled and the worktree
        removed with every checkpoint ref of it. Each file change is
        checked against a manifest the lane took."""
        lane = self.lane
        lane["rewinds"] += 1
        cycle = lane["rewinds"]
        nonce = secrets.token_hex(4)
        branch = f"rw-{cycle}"
        self.log(f"lane: rewind cycle {branch}")
        aid, res = self.worktree_op("new-worktree", "--project", str(lane["repo_rw"]), branch,
                                    op="create")
        if not is_done(res):
            self.anomaly("rw_create_failed", branch=branch, result=res)
            return
        try:
            path = res["Done"]["created"]["Worktree"]["path"]
        except (KeyError, TypeError):
            path = self.git_wt_path(lane["repo_rw"], branch)
        if not path:
            self.anomaly("rw_create_no_path", branch=branch, result=res)
            return
        p = Path(path).resolve()
        cyc = {"path": str(p), "sessions": [], "nonce": nonce}
        lane["rw_cycle"] = cyc
        completed = False
        try:
            completed = self.rewind_cycle(rng, p, cyc)
        finally:
            if self.rewind_teardown(p, cyc) and completed:
                self.count("rw_cycles")

    def git_wt_path(self, repo, branch):
        text = self.git("-C", str(repo), "worktree", "list", "--porcelain") or ""
        path = None
        for line in text.splitlines():
            if line.startswith("worktree "):
                path = line[len("worktree "):]
            elif line == f"branch refs/heads/{branch}":
                return path
        return None

    def lane_session(self, cwd, cyc, harness=None):
        args = ["new-session", "--cwd", str(cwd)] + (["--harness", harness] if harness else [])
        aid, res = self.act(*args)
        sid = created_session(res)
        if not sid:
            self.anomaly("rw_session_failed", result=res)
            return None
        cyc["sessions"].append(sid)
        return sid

    def lane_turn(self, sid, text, timeout=120):
        """Sends `text` and waits for its turn to end; the send's action ID,
        or None (reported)."""
        live = self.live_retry(sid)
        if live is None:
            self.anomaly("rw_live_unavailable", session=sid)
            return None
        before = live.get("last_turn")
        aid, res = self.act("send", sid, text)
        if not is_done(res):
            self.anomaly("rw_send_failed", session=sid, text=text, result=res)
            return None
        if not self.wait_turn_done(sid, before, timeout):
            return None
        return aid

    def wait_turn_done(self, sid, before, timeout=120, report=True):
        end = now() + timeout
        live = None
        while now() < end:
            live = self.live(sid) or {}
            if "Running" in live.get("run", {}) and "Running" not in live.get("turn", {}) \
                    and not live.get("open_requests") and live.get("last_turn") \
                    and live.get("last_turn") != before:
                return True
            time.sleep(0.5)
        if report:
            self.anomaly("rw_turn_not_done", session=sid, live=live)
        return False

    def wait_running(self, sid, timeout=60):
        """The running turn of `sid` once it runs: {"run", "n"}, or None."""
        end = now() + timeout
        while now() < end:
            turn = (self.live(sid) or {}).get("turn", {})
            if "Running" in turn:
                return turn["Running"]["turn"]
            time.sleep(0.3)
        return None

    def checkpoint_row(self, sid, aid, timeout=30):
        """The status of the checkpoint before prompt `aid`, once recorded."""
        end = now() + timeout
        while now() < end:
            with self.db() as con:
                row = con.execute("SELECT status FROM turn_checkpoints WHERE session_id = ? "
                                  "AND action_id = ?", (sid, aid)).fetchone()
            if row:
                return row[0]
            time.sleep(0.3)
        return None

    def items(self, sid):
        """[(item id, prompt action id or None)] of the timeline."""
        text = self.timeline(sid) or ""
        out = []
        for m in re.finditer(r"^#\d+ \S+ (\S+)\n(?:  (?:user|from \S+) \(([0-9A-Z]{26})\))?",
                             text, re.M):
            out.append((m.group(1), m.group(2)))
        return out

    def expect_files(self, what, p, want, cyc):
        """Checks worktree `p` and the main checkout against manifests."""
        got = manifest(p)
        diff = manifest_diff(want, got)
        main = manifest_diff(self.lane["rw_main"], manifest(self.lane["repo_rw"]))
        if diff or main:
            self.anomaly("rw_files_differ", at=what, path=str(p), diff=diff, main=main)
            return False
        self.count(f"rw_files_ok:{what}")
        return True

    def wait_files_done(self, sid, timeout=120):
        """Waits until no rewind or undo of `sid` is changing files."""
        end = now() + timeout
        while now() < end:
            with self.db() as con:
                n = con.execute("SELECT count(*) FROM rewind_files WHERE session_id = ?",
                                (sid,)).fetchone()[0]
            if n == 0:
                return True
            time.sleep(0.3)
        self.anomaly("rw_files_step_left", session=sid)
        return False

    def fetch(self, req, tries=3):
        """`chasm ctl fetch`, trying again while chasmd restarts: the body,
        or {"error": …}."""
        last = None
        for i in range(tries):
            # The CLI waits up to a minute for chasmd's welcome, then for
            # the answer.
            out, err = self.chasm("ctl", "fetch", json.dumps(req), timeout=150)
            line = (out.stdout.strip().splitlines() or [""])[-1] if out else ""
            try:
                last = json.loads(line)
            except ValueError:
                last = {"error": {"cli": (err or "")[-300:]}}
            else:
                # The client answers its fetches so when chasmd goes away.
                internal = (last.get("error") or {}).get("Internal") or {}
                if internal.get("message") != "disconnected":
                    return last
                self.count("fetch_disconnected")
            if i + 1 < tries:
                self.wait_ready(60)
        return last

    def changes(self, p, scope, turns_of=None):
        req = {"worktree": {"project": self.lane["repo_rw_id"], "path": str(p)},
               "scope": scope}
        if turns_of:
            req["turns_of"] = turns_of
        body = self.fetch({"Changes": req})
        self.count("rw_changes_fetch")
        return (body or {}).get("Changes", {}).get("changes"), body

    def rewind_cycle(self, rng, p, cyc):
        lane = self.lane
        nonce = cyc["nonce"]
        (p / ".soak-ignored").write_text(f"ignored {nonce}\n")
        sid = self.lane_session(p, cyc)
        bystander = self.lane_session(p, cyc)
        if not sid or not bystander:
            return
        a_aid = self.lane_turn(sid, f"done a-{nonce}")
        if not a_aid:
            return
        # Before B: a tracked edit, a staged one and an untracked file.
        (p / "tracked.txt").write_text(f"tracked b0 {nonce}\n")
        (p / "staged.txt").write_text(f"staged b0 {nonce}\n")
        self.git("-C", str(p), "add", "staged.txt")
        (p / "untracked-a.txt").write_text(f"untracked a {nonce}\n")
        b0 = manifest(p)
        b_before = (self.live_retry(sid) or {}).get("last_turn")
        b_aid, res = self.act("send", sid, "work")
        if not is_done(res):
            self.anomaly("rw_send_failed", session=sid, text="work", result=res)
            return
        turn = self.wait_running(sid)
        status = self.checkpoint_row(sid, b_aid)
        if not turn or status is None:
            self.anomaly("rw_turn_not_running", session=sid, turn=turn, checkpoint=status)
            return
        if status != "ready":
            # Under load a checkpoint may be given up; nothing to restore.
            self.count(f"rw_checkpoint:{status}")
        # The agent's work while the turn runs.
        (p / "tracked.txt").write_text(f"tracked b1 {nonce}\n")
        os.remove(p / "untracked-a.txt")
        (p / "new-b.txt").write_text(f"new b {nonce}\n")
        self.changes_during_turn(rng, p, sid, b_aid, status)
        for _ in range(3):
            turn = self.wait_running(sid, timeout=10)
            if not turn:
                break
            self.act("interrupt", sid, str(turn["run"]), str(turn["n"]))
            if self.wait_turn_done(sid, b_before, timeout=30, report=False):
                break
        if not self.wait_turn_done(sid, b_before):
            return
        c_aid = self.lane_turn(sid, f"done c-{nonce}")
        if not c_aid:
            return
        # After C the index changes too, and the work tree differs from it.
        (p / "tracked.txt").write_text(f"tracked c1 {nonce}\n")
        (p / "new-c.txt").write_text(f"new c {nonce}\n")
        (p / "staged.txt").write_text(f"staged c1 {nonce}\n")
        if self.git("-C", str(p), "add", "staged.txt") is None:
            self.anomaly("rw_git_failed", at="add staged.txt")
            return
        (p / "staged.txt").write_text(f"staged c2 {nonce}\n")
        c1 = manifest(p)
        c_status = self.checkpoint_row(sid, c_aid)
        if status == "ready" and c_status == "ready":
            got, body = self.changes(p, {"Turn": {"session": sid, "prompt": b_aid}})
            paths = {f["path"] for f in (got or {}).get("files", [])}
            if got is None or got.get("live") or "new-b.txt" not in paths \
                    or "new-c.txt" in paths:
                self.anomaly("rw_turn_changes", at="after next turn", body=body)
        items = self.items(sid)
        b_item = next((i for i, a in items if a == b_aid), None)
        a_at = next((k for k, (i, a) in enumerate(items) if a == a_aid), None)
        reply = next((i for i, a in items[a_at + 1:] if i.startswith("msg:")), None) \
            if a_at is not None else None
        if not b_item or not reply:
            self.anomaly("rw_items_missing", items=items[:20], b=b_aid)
            return

        # A fork at A's reply, while B and C are still in the conversation.
        self.lane_fork(sid, reply, nonce, cyc)
        self.expect_files("fork", p, c1, cyc)

        body = self.fetch({"RewindPreview": {"session": sid, "to": b_item}})
        preview = (body or {}).get("RewindPreview", {}).get("preview")
        if not preview and not self.retained(b_aid):
            # Retention took B's prompt row: there is nothing to rewind to.
            self.count("rw_skipped_expired")
            return
        if not preview or preview.get("prompts") != 2 or preview.get("refused") or \
                (status == "ready" and "Available" not in (preview.get("files") or {})):
            self.anomaly("rw_preview", body=body, checkpoint=status)

        # Without files: the conversation goes back, the files stay.
        r1, res = self.act("rewind", sid, b_item)
        if not is_done(res):
            if not self.retained(b_aid):
                self.count("rw_skipped_expired")
            else:
                self.anomaly("rw_rewind_failed", files=False, result=res)
            return
        self.expect_files("rewind_no_files", p, c1, cyc)
        self.expect_prompts(sid, [a_aid], [b_aid, c_aid], "rewound")
        r, res = self.act("undo-rewind", sid, r1)
        if not is_done(res):
            self.anomaly("rw_undo_failed", files=False, result=res)
            return
        self.expect_files("undo_no_files", p, c1, cyc)
        self.expect_prompts(sid, [a_aid, b_aid, c_aid], [], "undone")
        self.count("rw_rewind_undo")

        if status != "ready":
            final = None
        else:
            final = self.rewind_files(rng, sid, bystander, b_item, p, b0, c1, cyc)
            if final is None:
                return
            if rng.random() < 0.5:
                r, res = self.act("undo-rewind", sid, final)
                if not is_done(res) or not self.wait_files_done(sid):
                    self.anomaly("rw_undo_failed", files=True, result=res)
                    return
                self.expect_files("undo_files", p, c1, cyc)
                self.expect_prompts(sid, [a_aid, b_aid, c_aid], [], "undone")
                self.count("rw_undo_files")
                final = self.rewind_files(rng, sid, bystander, b_item, p, b0, c1, cyc)
                if final is None:
                    return
        if final is None:
            final, res = self.act("rewind", sid, b_item)
            if not is_done(res):
                self.anomaly("rw_rewind_failed", files=False, result=res)
                return
        here = manifest(p)

        # A turn after the rewind makes it permanent; retention then takes
        # the checkpoints of the prompts it discarded and its undo ref.
        with self.db() as con:
            kept = [a for (a,) in con.execute(
                "SELECT action_id FROM turn_checkpoints WHERE session_id = ? AND "
                "status = 'ready' AND action_id = ?", (sid, a_aid))]
        d_aid = self.lane_turn(sid, f"done d-{nonce}")
        if not d_aid:
            return
        self.expect_files("after_rewind", p, here, cyc)
        if self.checkpoint_row(sid, d_aid) == "ready":
            kept.append(d_aid)
        if status == "ready":
            kept.append(b_aid)
        self.prune_after_rewind(sid, final, [c_aid], kept)

        if not self.lane_handoff(rng, sid, nonce, cyc):
            return
        self.expect_files("handoff", p, here, cyc)
        return True

    def expect_prompts(self, sid, shown, hidden, what):
        """The timeline shows prompts `shown` and none of `hidden`, once the
        projection caught up."""
        end = now() + 15
        while True:
            seen = {a for _, a in self.items(sid) if a}
            ok = all(a in seen for a in shown) and not any(a in seen for a in hidden)
            if ok or now() > end:
                break
            time.sleep(0.5)
        if not ok:
            self.anomaly("rw_timeline", at=what, session=sid, shown=shown, hidden=hidden,
                         seen=sorted(seen))

    def changes_during_turn(self, rng, p, sid, b_aid, status):
        """Fetches the worktree's changes while turn B runs; in a chaos
        window, also across a chasmd kill or an app restart."""
        def check(label):
            got, body = self.changes(p, {"Uncommitted": {}}, turns_of=sid)
            paths = {f["path"]: f["status"] for f in (got or {}).get("files", [])}
            turns = [t["prompt"] for t in (got or {}).get("turns", [])]
            if got is None or "new-b.txt" not in paths or "tracked.txt" not in paths \
                    or "untracked-a.txt" in paths or (status == "ready" and b_aid not in turns):
                self.anomaly("rw_changes", at=label, scope="Uncommitted", body=body)
            got, body = self.changes(p, {"Branch": {}})
            if got is None:
                self.anomaly("rw_changes", at=label, scope="Branch", body=body)
            if status == "ready":
                got, body = self.changes(p, {"Turn": {"session": sid, "prompt": b_aid}})
                paths = {f["path"]: f["status"] for f in (got or {}).get("files", [])}
                if got is None or not got.get("live") or paths.get("new-b.txt") != "A" \
                        or paths.get("untracked-a.txt") != "D" or "tracked.txt" not in paths:
                    self.anomaly("rw_changes", at=label, scope="Turn", body=body)
                body = self.fetch({"ChangedFile": {
                    "worktree": {"project": self.lane["repo_rw_id"], "path": str(p)},
                    "scope": {"Turn": {"session": sid, "prompt": b_aid}},
                    "path": "tracked.txt"}})
                hunks = (((body or {}).get("ChangedFile") or {}).get("patch") or {}) \
                    .get("Hunks", {}).get("hunks", [])
                lines = [l for h in hunks for l in h.get("lines", [])]
                if f"-tracked b0 {self.lane['rw_cycle']['nonce']}" not in lines or \
                        f"+tracked b1 {self.lane['rw_cycle']['nonce']}" not in lines:
                    self.anomaly("rw_changed_file", at=label, body=body)
            self.count("rw_changes_during_turn")

        check("running")
        if self.targeted(rng):
            if self.opts.app and rng.random() < 0.5:
                self.restart_app()
                self.count("rw_app_restart_in_turn")
            else:
                self.targeted_kill("held turn", lambda: True)
                self.wait_ready(120)
            if not self.wait_running(sid, timeout=30):
                self.anomaly("rw_turn_lost", session=sid)
                return
            check("after restart")

    def files_step(self, sid):
        """Whether a rewind or undo of `sid` is changing files."""
        with self.db() as con:
            return con.execute("SELECT count(*) FROM rewind_files WHERE session_id = ?",
                               (sid,)).fetchone()[0] > 0

    def rewind_files(self, rng, sid, bystander, b_item, p, b0, c1, cyc):
        """Rewinds to B with its files: they must be B0's once the step is
        done, and a send from the bystander meanwhile either waits out the
        fence or is refused. In a chaos window chasmd is killed while the
        files go back. The rewind's action ID, or None (reported)."""
        killer, done = None, threading.Event()
        if self.targeted(rng):
            def go():
                end = now() + 30
                while now() < end and not done.is_set():
                    if self.files_step(sid):
                        self.targeted_kill("rewind files", lambda: self.files_step(sid))
                        return
                    time.sleep(0.01)
            killer = threading.Thread(target=go, daemon=True)
            killer.start()
        before = (self.live_retry(bystander) or {}).get("last_turn")
        r, res = self.act("rewind", sid, b_item, "--files")
        # The fence: a send there now, while the files may still be going
        # back, must not start a turn before they are.
        f_aid, fres = self.act("send", bystander, f"done fence-{cyc['nonce']}")
        self.count(f"rw_fence_send:{rejection(fres) or 'Done'}")
        self.wait_files_done(sid)
        done.set()
        if killer:
            killer.join()
        if is_done(fres):
            # Nothing else may run in the worktree while the next step
            # changes its files.
            self.wait_turn_done(bystander, before)
        if not is_done(res):
            self.anomaly("rw_rewind_failed", files=True, result=res)
            return None
        with self.db() as con:
            row = con.execute("SELECT files FROM session_rewinds WHERE action_id = ?",
                              (r,)).fetchone()
        outcome = json.loads(row[0]) if row else None
        if not outcome or "Restored" not in outcome:
            self.anomaly("rw_files_not_restored", rewind=r, outcome=outcome)
            self.expect_files("rewind_files_failed", p, c1, cyc)
            return None
        self.expect_files("rewind_files", p, b0, cyc)
        if is_done(fres):
            # Its turn started after the files went back: the checkpoint
            # taken before it holds B0's files.
            status = self.checkpoint_row(bystander, f_aid)
            ref = f"refs/chasm/checkpoints/{bystander}/{f_aid}"
            seen = self.git("-C", str(p), "show", f"{ref}:tracked.txt")
            want = f"tracked b0 {cyc['nonce']}"
            self.journal("rw_fence_send", action=f_aid, checkpoint=status, tracked=seen)
            if status == "ready" and seen != want:
                self.anomaly("rw_fence_crossed", action=f_aid, tracked=seen, want=want)
            elif status == "ready":
                self.count("rw_fence_held")
        elif rejection(fres) != "WorktreeBusy":
            self.anomaly("rw_fence_send", action=f_aid, result=fres)
        self.count("rw_rewind_files")
        return r

    def lane_fork(self, sid, reply, nonce, cyc):
        """Forks at A's reply while B and C follow it: the child shows A and
        none of what came after, and its agent forks the source's session
        at that reply (the fake refuses a reply it doesn't have)."""
        aid, res = self.act("fork-session", sid, reply)
        child = created_session(res)
        if not child:
            self.anomaly("rw_fork_failed", at=reply, result=res)
            return
        cyc["sessions"].append(child)
        f_aid = self.lane_turn(child, f"done fork-{nonce}")
        if not f_aid:
            return
        text = self.timeline(child) or ""
        # A's prompt and its own, nothing of B's or C's.
        users = re.findall(r"^  user(?: \([0-9A-Z]+\))?: (.*)$", text, re.M)
        if len(users) != 2 or f"done a-{nonce}" not in users[0] or \
                f"done fork-{nonce}" not in users[1]:
            self.anomaly("rw_fork_timeline", child=child, timeline=text[-1500:])
        launches = [r for r in self.fake_records("claude") if r[1] == child]
        args = launches[0][2] if launches else []
        if "--fork-session" not in args or "--resume-session-at" not in args:
            self.anomaly("rw_fork_launch", child=child, args=args[-6:])
        self.count("rw_fork")

    def timeline(self, sid, tries=3):
        """`chasm ctl timeline`, trying again while chasmd restarts."""
        for i in range(tries):
            text = self.ctl("timeline", sid, timeout=120)
            if text is not None:
                return text
            if i + 1 < tries:
                self.wait_ready(60)
        return None

    def prune_cutoff_now(self):
        with self.db() as con:
            return con.execute("SELECT receipts_pruned_before FROM daemon WHERE id = 1") \
                .fetchone()[0]

    def retention_pass(self):
        """Waits for one of chasmd's own retention passes to start after now
        and finish, as the receipt cutoff it advances shows; without
        --retain, which leaves the passes unchecked, runs one with `ctl
        prune`. Whether one ran."""
        if self.opts.retain is None:
            for _ in range(3):
                if self.ctl("prune", timeout=120) is not None:
                    return True
                self.wait_ready(60)
            return False
        # The first advance may end a pass that began before now.
        seen = [self.prune_cutoff_now()]
        end = now() + 4 * (self.opts.prune_every or 600) + 60
        while now() < end:
            time.sleep(1)
            try:
                cutoff = self.prune_cutoff_now()
            except sqlite3.Error:
                continue
            if cutoff > seen[-1]:
                seen.append(cutoff)
                if len(seen) == 3:
                    return True
        return False

    def prune_after_rewind(self, sid, rewind, discarded, kept):
        """After a retention pass, the checkpoints of the prompts the
        rewind discarded but the first, and its undo ref, are gone with
        their rows; the first's stays, as the end of the turn before the
        cut, and so do the `kept` prompts' ready checkpoints."""
        if not self.retention_pass():
            self.anomaly("rw_no_retention_pass", session=sid)
            return
        refs = self.checkpoint_refs(self.lane["repo_rw"])
        if refs is None:
            self.anomaly("rw_git_failed", at="for-each-ref")
            return
        mine = {r for s, r in refs if s == sid}
        with self.db() as con:
            rows = {a for (a,) in con.execute(
                "SELECT action_id FROM turn_checkpoints WHERE session_id = ?", (sid,))}
        left = [a for a in discarded + [f"undo-{rewind}"] if a in mine or a in rows]
        gone = [a for a in kept if a not in mine or a not in rows]
        if left or gone:
            self.anomaly("rw_prune_refs", session=sid, left=left, gone=gone, refs=sorted(mine))
        else:
            self.count("rw_prune_ok")

    def lane_handoff(self, rng, sid, nonce, cyc):
        """Hands the session over to Codex and sends two prompts: the
        first must carry the conversation and the second not, each reaching
        the agent once (checked with every other delivery); in a chaos
        window chasmd is killed while the first is on its way or its turn
        runs. Whether both turns ended."""
        aid, res = self.act("hand-over", sid, "codex")
        to = created_session(res)
        if not to:
            self.anomaly("rw_handoff_failed", session=sid, result=res)
            return False
        cyc["sessions"].append(to)
        handover = {"session": to, "nonce": nonce, "prompts": []}
        self.lane["handovers"].append(handover)
        before = (self.live_retry(to) or {}).get("last_turn")
        p1, res = self.act("send", to, f"first-{nonce}")
        if not is_done(res):
            self.anomaly("rw_send_failed", session=to, result=res)
            return False
        handover["prompts"].append(p1)
        if self.targeted(rng):
            at = "handoff prompt"
            if rng.random() < 0.5:
                # Its turn is held open a moment once the agent has it.
                at = "handoff turn"
                end = now() + 20
                while now() < end and not self.codex_starts().get(to):
                    time.sleep(0.05)
            self.targeted_kill(at, lambda: at == "handoff prompt" or
                               "Running" in (self.live(to) or {}).get("turn", {}))
        if not self.wait_turn_done(to, before):
            return False
        p2 = self.lane_turn(to, f"second-{nonce}")
        if not p2:
            return False
        handover["prompts"].append(p2)
        self.count("rw_handoff")
        return True

    def codex_starts(self):
        """{session: [turn/start messages its fake Codex agents read, in
        order]}."""
        starts = {}
        for n, session, _ in self.fake_records("codex"):
            path = self.work / "fake-codex" / f"received-{n}"
            for line in (path.read_text().splitlines() if path.exists() else []):
                try:
                    msg = json.loads(line)
                except ValueError:
                    continue
                if msg.get("method") == "turn/start":
                    starts.setdefault(session, []).append(msg)
        return starts

    def fake_records(self, kind):
        """[(n, session, args)] of every fake agent process started."""
        d = self.work / ("fake" if kind == "claude" else "fake-codex")
        out = []
        for path in sorted(d.glob("record-*"), key=lambda x: int(x.name.split("-")[1])):
            try:
                r = json.loads(path.read_text())
            except (OSError, ValueError):
                continue
            out.append((int(path.name.split("-")[1]), r["env"].get("CHASM_SESSION"), r["args"]))
        return out

    def checkpoint_refs(self, repo):
        """[(session, name under it)] of the checkpoint refs in `repo`, or
        None if git failed."""
        text = self.git("-C", str(repo), "for-each-ref", "--format=%(refname)",
                        "refs/chasm/checkpoints/")
        if text is None:
            return None
        out = []
        for ref in text.splitlines():
            parts = ref[len("refs/chasm/checkpoints/"):].split("/", 1)
            if len(parts) == 2:
                out.append(tuple(parts))
        return out

    def rewind_teardown(self, p, cyc):
        """Stops what the cycle's sessions still run, settles them and
        removes the worktree with its branch: no checkpoint ref of theirs
        may be left in the repository. Whether it all went."""
        lane = self.lane
        ok = True
        try:
            for sid in cyc["sessions"]:
                turn = (self.live_retry(sid) or {}).get("turn", {})
                if "Running" in turn:
                    t = turn["Running"]["turn"]
                    self.act("interrupt", sid, str(t["run"]), str(t["n"]))
                    self.wait_turn_done(sid, None, timeout=30, report=False)
                for _ in range(10):
                    aid, res = self.act("settle", sid)
                    if rejection(res) not in ("RunUnavailable", "Busy"):
                        break
                    time.sleep(2)
                if not is_done(res):
                    self.anomaly("rw_settle_failed", session=sid, result=res)
                    ok = False
            end = now() + 30
            while now() < end:
                st = self.status()
                if st and not [k for k, v in st["runs"].items()
                               if k[0] in cyc["sessions"] and v.get("state") == "attached"]:
                    break
                time.sleep(1)
            if p.exists():
                snap = self.wt_remove(str(p), delete_branch=True, project_id=lane["repo_rw_id"],
                                      repo=lane["repo_rw"])
                if snap is None:
                    return False
            if self.git("-C", str(lane["repo_rw"]), "rev-parse", "--verify", "-q",
                        f"refs/heads/{Path(cyc['path']).name}") is not None:
                self.anomaly("rw_branch_left", branch=Path(cyc["path"]).name)
                ok = False
            refs = self.checkpoint_refs(lane["repo_rw"])
            left = [r for r in refs or [] if r[0] in cyc["sessions"]]
            if refs is None or left:
                self.anomaly("rw_refs_after_removal", refs=left, git_failed=refs is None)
                ok = False
            main = manifest_diff(lane["rw_main"], manifest(lane["repo_rw"]))
            if main:
                self.anomaly("rw_main_changed", diff=main)
                ok = False
            return ok
        finally:
            lane["rw_cycle"] = None

    def check_delivery(self):
        """Every prompt reached its agent at most once: a fake-claude
        prompt by its uuid, a fake-codex turn by the action it names; and
        each handed over session's carrier went out once, with its first
        prompt."""
        problems = 0
        seen = {}
        for n, sid, _ in self.fake_records("claude"):
            path = self.work / "fake" / f"received-{n}"
            for line in (path.read_text().splitlines() if path.exists() else []):
                try:
                    uuid_ = json.loads(line).get("uuid")
                except ValueError:
                    continue
                if uuid_:
                    seen.setdefault((sid, uuid_), []).append(n)
        starts = self.codex_starts()
        unnamed = 0
        for sid, msgs in starts.items():
            for msg in msgs:
                key = msg.get("params", {}).get("clientUserMessageId")
                if key:
                    seen.setdefault((sid, key), []).append(sid)
                else:
                    unnamed += 1
        if unnamed:
            self.anomaly("codex_turn_without_message_id", n=unnamed)
            problems += 1
        twice = {f"{k[0]}/{k[1]}": v for k, v in seen.items() if len(v) > 1}
        if twice:
            self.anomaly("prompt_delivered_twice", prompts=dict(list(twice.items())[:10]),
                         n=len(twice))
            problems += 1
        self.count("delivery_checked", len(seen))
        for h in self.lane["handovers"]:
            msgs = starts.get(h["session"], [])
            ids = [m.get("params", {}).get("clientUserMessageId") for m in msgs]
            texts = [json.dumps(m.get("params", {}).get("input")) for m in msgs]
            carriers = [t.count("<earlier-conversation>") for t in texts]
            nonce = h["nonce"]
            # The carrier holds what the session kept, not what its rewind
            # discarded.
            bad = ids != h["prompts"][:len(ids)] or len(ids) < len(h["prompts"]) or \
                carriers != [1] + [0] * (len(texts) - 1) or \
                f"first-{nonce}" not in texts[0] or f"done a-{nonce}" not in texts[0] or \
                f"done d-{nonce}" not in texts[0] or f"done c-{nonce}" in texts[0]
            if bad:
                self.anomaly("handoff_carrier", session=h["session"], prompts=h["prompts"],
                             ids=ids, carriers=carriers, starts=[t[:300] for t in texts])
                problems += 1
        return problems

    def check_checkpoint_refs(self):
        """With the lane idle: every checkpoint ref is a prompt's ready
        checkpoint, taken in a worktree of the same repository, or an
        undo ref a rewind names; an undo keeps the files it replaced in
        one only when they changed after the rewind, and says so."""
        problems = 0
        with self.db() as con:
            ready = {(s, a): top for s, a, top in con.execute(
                "SELECT session_id, action_id, top FROM turn_checkpoints "
                "WHERE status = 'ready'")}
            undo = {r for (r,) in con.execute("SELECT undo_ref FROM session_rewinds "
                                              "WHERE undo_ref IS NOT NULL")}
        lane = self.lane
        repos = [Path(w) for w in self.worktrees if not (Path(w) / ".git").is_file()]
        repos += [lane["repo_wt"], lane["repo_proj"], lane["repo_rw"]]
        common = {}

        def common_dir(path):
            if path not in common:
                out = self.git("-C", path, "rev-parse", "--path-format=absolute",
                               "--git-common-dir")
                common[path] = str(Path(out).resolve()) if out else None
            return common[path]
        orphans, elsewhere, kept = [], [], []
        total = 0
        log = Path(self.data_dir) / "chasmd.log"
        log_text = log.read_text(errors="replace") if log.exists() else ""
        for repo in repos:
            refs = self.checkpoint_refs(repo)
            if refs is None:
                self.anomaly("git_failed", at="for-each-ref", repo=str(repo))
                problems += 1
                continue
            here = common_dir(str(repo))
            for sid, name in refs:
                total += 1
                full = f"refs/chasm/checkpoints/{sid}/{name}"
                if (sid, name) in ready:
                    top = ready[(sid, name)]
                    if top and Path(top).exists() and common_dir(top) != here:
                        elsewhere.append(f"{repo.name}:{sid}/{name}")
                    continue
                if full in undo:
                    continue
                if name.startswith("undo-") and full in log_text:
                    kept.append(f"{repo.name}:{sid}/{name}")
                    continue
                orphans.append(f"{repo.name}:{sid}/{name}")
        self.count("checkpoint_refs_checked", total)
        if kept:
            self.journal("undo_kept_refs", refs=kept)
        if orphans or elsewhere:
            self.anomaly("orphaned_checkpoint_refs", refs=orphans[:20], n=len(orphans),
                         elsewhere=elsewhere[:20])
            problems += 1
        return problems

    def lane_check(self, idle=True):
        """At a checkpoint, with the lane idle: no worktree operation is
        left over, git and the Index agree on repo-wt's worktrees, every
        message is in its receiver's transcript once, and a fresh
        subscription sees the config the lane last wrote."""
        problems = 0
        rows = self.index_rows()
        if rows is None:
            self.anomaly("lane_index_unavailable")
            problems += 1
        else:
            ops = [r["WorktreeOp"] for r in rows if "WorktreeOp" in r]
            if ops:
                self.anomaly("wt_op_left", ops=[{k: o.get(k) for k in
                                                 ("id", "kind", "path", "state", "step")}
                                                for o in ops])
                problems += 1
            listed = {r["Worktree"]["path"] for r in rows if "Worktree" in r
                      and r["Worktree"].get("project") == self.lane["repo_wt_id"]}
            git = self.git("-C", str(self.lane["repo_wt"]), "worktree", "list",
                           "--porcelain") or ""
            on_disk = {l[len("worktree "):] for l in git.splitlines()
                       if l.startswith("worktree ")}
            if on_disk != listed or len(on_disk) != 1:
                self.anomaly("wt_listing_differs", git=sorted(on_disk), index=sorted(listed))
                problems += 1
        by_to = {}
        for m in self.lane["messages"]:
            by_to.setdefault(m["to"], []).append(m)
        for to, msgs in by_to.items():
            text = self.ctl("timeline", to, timeout=120)
            if text is None:
                self.anomaly("timeline_unavailable", session=to)
                problems += 1
                continue
            seen = {}
            for mm in re.finditer(r"^  (?:user|from (\S+)) \(([0-9A-Z]{26})\): ", text, re.M):
                seen.setdefault(mm.group(2), []).append(mm.group(1))
            for m in msgs:
                got = seen.get(m["action"], [])
                if len(got) != 1:
                    self.anomaly("agent_message_in_transcript", to=to, nonce=m["nonce"],
                                 action=m["action"], times=len(got))
                    problems += 1
                elif got[0] != m["from"]:
                    self.anomaly("agent_message_sender_shown", to=to, nonce=m["nonce"],
                                 shown=got[0], sender=m["from"])
                    problems += 1
        problems += self.check_delivery()
        if idle:
            # A step still running could be between a ref and its row.
            problems += self.check_checkpoint_refs()
        if self.lane["editor"]:
            body = self.watch_snapshot("workspace")
            cfg = ((body or {}).get("Workspace") or {}).get("config") or {}
            if cfg.get("editor") != self.lane["editor"] or cfg.get("diagnostics"):
                self.anomaly("config_not_in_force", expected=self.lane["editor"], config=cfg)
                problems += 1
        return problems

    # -- the run

    def schedule(self, duration):
        """Windows as (name, seconds): warm-up, chaos, a long steady one
        for memory, and chaos again."""
        warm = min(600, duration * 0.08)
        rest = duration - warm
        return [("warmup", warm), ("chaos1", rest * 0.25), ("steady", rest * 0.5),
                ("chaos2", rest * 0.25)]

    def run(self):
        self.setup()
        self.app_start()
        workers = 3 if self.real else max(4, min(10, len(self.sessions) // 4))
        self.threads = [threading.Thread(target=self.worker, args=(i,), daemon=True)
                        for i in range(workers)]
        self.threads.append(threading.Thread(target=self.sampler, daemon=True))
        if self.lane:
            self.threads.append(threading.Thread(target=self.lane_loop, daemon=True))
        for t in self.threads:
            t.start()
        self.sample()
        self.drive.set()
        every = min(600, max(120, self.opts.duration / 12))
        for name, secs in self.schedule(self.opts.duration):
            self.window = name
            self.log(f"window {name} for {secs / 60:.1f} min")
            end = now() + secs
            next_check = now() + every
            while now() < end and not self.stop.is_set():
                if name.startswith("chaos"):
                    gap = self.rng.uniform(20, 60) if not self.real else self.rng.uniform(120, 240)
                elif name == "steady":
                    gap = self.rng.uniform(60, 180)
                else:
                    gap = 30
                wake = min(now() + gap, end, next_check)
                time.sleep(max(0, wake - now()))
                if now() >= next_check:
                    self.checkpoint(f"{name}@{(now() - self.start) / 60:.0f}m")
                    next_check = now() + every
                elif now() < end and name != "warmup":
                    self.chaos(steady=(name == "steady"))
            self.checkpoint(f"end-{name}")
        self.window = "final"
        self.checkpoint("final")
        self.journal("counts", counts=dict(self.counts))
        self.stop.set()

    def cleanup(self):
        """Stops chasmd, the app and every process of the soak's."""
        self.stop.set()
        self.drive.clear()
        # Nothing acts on the channel while it is taken down.
        for t in self.threads:
            t.join(120)
        if any(t.is_alive() for t in self.threads):
            print("soak: a worker is still running; cleaning up anyway", file=sys.stderr)
        self.app_stop(signal.SIGTERM)
        if not self.owns_channel:
            return True
        self.ctl("stop", timeout=60)
        clean = True
        for sig in (signal.SIGTERM, signal.SIGKILL):
            for role in ROLES:
                try:
                    pids = self.ours(role)
                except (RuntimeError, OSError) as e:
                    print(f"soak: {e}; leaving {role} processes", file=sys.stderr)
                    clean = False
                    continue
                for pid in pids:
                    self.send_signal(pid, sig, role)
            time.sleep(1)
        for role in ROLES:
            try:
                clean = clean and not self.ours(role)
            except (RuntimeError, OSError):
                clean = False
        return clean


class Session:
    def __init__(self, sid, cwd):
        self.id = sid
        self.cwd = cwd
        self.busy = False
        self.draft = (0, "")
        self.seq = 0
        self.sent = {}  # action id -> text of each Send that was Done
        self.queued = []
        self.removed = set()  # sends taken off the queue or moved to the draft
        # Sends whose run died before the agent got them.
        self.undelivered = set()
        # Sends with no result (chasmd never answered): text by action id.
        self.pending = {}
        # The draft after an action with no result is whatever chasmd has.
        self.draft_unknown = False
        self.settled = False
        self.settled_at = 0
        self.last_verb = None
        self.last_turn = None
        self.max_run = 0
        self.sent_at = 0


def rejection(result):
    if not result or "Rejected" not in result:
        return None
    reason = result["Rejected"].get("reason")
    return next(iter(reason)) if isinstance(reason, dict) and reason else str(reason)


def is_done(result):
    return bool(result) and "Done" in result


def created_session(result):
    try:
        return result["Done"]["created"]["Session"]["session"]
    except (KeyError, TypeError):
        return None


def pid_alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


CODEX_FIXTURE = ROOT / "crates" / "chasm-codex" / "fixtures" / "session.ndjson"
# The recorded thread, and the IDs of turns and items, renamed per script.
CODEX_THREAD = "01a24df0-4e49-7532-a01e-c4730af5d480"
CODEX_IDS = re.compile(r"01a24df0-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"
                       r"|(?:msg|rs)_[0-9a-f]{20,}|exec-[0-9a-f-]{36}")
# Turns each fake-codex process plays; a lane handoff sends this many.
CODEX_TURNS = 2


def codex_scripts(dir, n):
    """`script-0` … `script-<n-1>` and `script-default` for fake-codex:
    the recorded handshake and thread start, then CODEX_TURNS turns that
    each reply without a tool, every thread, turn and item ID new."""
    lines = CODEX_FIXTURE.read_text().splitlines()
    msgs = [json.loads(l) for l in lines]
    starts = [i for i, m in enumerate(msgs)
              if m["dir"] == "in" and m["msg"].get("method") == "turn/start"]
    # The recording's second turn replies with one word and no tool.
    first = starts[1]
    end = next(i for i in range(first, len(msgs))
               if msgs[i]["msg"].get("method") == "turn/completed")
    head = "\n".join(lines[:starts[0]]) + "\n"
    turn = "\n".join(lines[first:end + 1]) + "\n"
    # The first turn stays open a while, for chasmd to die during it.
    held = "\n".join(lines[first:end] + [json.dumps({"do": "sleep", "ms": 1500}),
                                         lines[end]]) + "\n"

    def fresh(text):
        names = {}

        def rename(m):
            old = m.group(0)
            if old not in names:
                if old.startswith("exec-"):
                    names[old] = f"exec-{uuid.uuid4()}"
                elif "_" in old:
                    kind, rest = old.split("_", 1)
                    names[old] = f"{kind}_{secrets.token_hex(len(rest) // 2)}"
                else:
                    names[old] = str(uuid.uuid4())
            return names[old]
        return CODEX_IDS.sub(rename, text)

    for name in [f"script-{k}" for k in range(n)] + ["script-default"]:
        thread = str(uuid.uuid4())
        text = head.replace(CODEX_THREAD, thread)
        for k in range(CODEX_TURNS):
            text += fresh((held if k == 0 else turn).replace(CODEX_THREAD, thread))
        (dir / name).write_text(text)


def manifest(root):
    """A worktree's files, as {relative path: (sha256, executable)}, every
    one but `.git`, ignored ones included; with its index and HEAD."""
    root = Path(root)
    files = {}
    for dirpath, dirnames, filenames in os.walk(root):
        if dirpath == str(root):
            dirnames[:] = [d for d in dirnames if d != ".git"]
            filenames = [f for f in filenames if f != ".git"]
        for name in filenames:
            path = Path(dirpath) / name
            rel = str(path.relative_to(root))
            if path.is_symlink():
                files[rel] = ("link:" + os.readlink(path), False)
                continue
            files[rel] = (hashlib.sha256(path.read_bytes()).hexdigest(),
                          os.access(path, os.X_OK))
    git = ["git", "-C", str(root)]
    index = subprocess.run(git + ["ls-files", "--stage"], capture_output=True,
                           text=True, check=True).stdout
    head = subprocess.run(git + ["rev-parse", "HEAD"], capture_output=True,
                          text=True, check=True).stdout.strip()
    return {"files": files, "index": index, "head": head}


def manifest_diff(want, got):
    """What differs between two manifests, briefly."""
    out = {}
    for path in sorted(set(want["files"]) | set(got["files"])):
        if want["files"].get(path) != got["files"].get(path):
            out[path] = ("missing" if path not in got["files"] else
                         "extra" if path not in want["files"] else "changed")
    if want["index"] != got["index"]:
        out[":index"] = "changed"
    if want["head"] != got["head"]:
        out[":HEAD"] = "changed"
    return out


def tail(path, n=20):
    try:
        return path.read_text(errors="replace").splitlines()[-n:]
    except OSError:
        return []


# ----------------------------------------------------------------- report


def report(work):
    work = Path(work)
    meta = json.loads((work / "channel.json").read_text())
    events = [json.loads(line) for line in open(work / "journal.jsonl")]
    anomalies = [json.loads(line) for line in open(work / "anomalies.jsonl")]
    start = events[0]["t"] if events else 0
    print(f"# Soak {meta['channel']} ({meta['commit'][:9]})\n")
    end = events[-1]["t"] if events else 0
    print(f"Ran {(end - start) / 60:.0f} min, seed {meta['seed']}, options {meta['opts']}\n")
    kinds = {}
    for e in events:
        kinds[e["kind"]] = kinds.get(e["kind"], 0) + 1
    acts = [e for e in events if e["kind"] == "act"]
    verbs = {}
    for e in acts:
        verbs[e["args"][0]] = verbs.get(e["args"][0], 0) + 1
    results = [e for e in events if e["kind"] == "result"]
    retried = sum(1 for e in results if e.get("failed_attempts"))
    print("## Activity\n")
    print(f"- actions: {len(acts)} ({', '.join(f'{k} {v}' for k, v in sorted(verbs.items()))})")
    print(f"- decided after a failed attempt (retried with the same id): {retried}")
    sig = {}
    for e in events:
        if e["kind"] == "signal":
            sig[(e["role"], e["sig"])] = sig.get((e["role"], e["sig"]), 0) + 1
    print(f"- signals: {', '.join(f'{r} sig{s} x{n}' for (r, s), n in sorted(sig.items()))}")
    print(f"- chasmd restarts ready: {kinds.get('chasmd_ready', 0)}, reattach checks passed: "
          f"{kinds.get('reattached', 0)}, app launches: {kinds.get('app_start', 0)}")
    straddled = [e for e in events if e["kind"] == "straddled"]
    if straddled:
        e = straddled[-1]
        print(f"- actions in flight across a chasmd kill -9: {e['n']}, committed before "
              f"the kill (answered by the client's resend from the receipt): "
              f"{e['committed_before_kill']}")
    cps = [e for e in events if e["kind"] == "checkpoint"]
    print(f"- checkpoints: {len(cps)}, with problems: "
          f"{sum(1 for e in cps if e['problems'])}")
    counts = [e for e in events if e["kind"] == "counts"]
    if counts:
        c = counts[-1]["counts"]
        print(f"- counts: {', '.join(f'{k} {v}' for k, v in sorted(c.items()))}")
    lane = {}
    for e in events:
        if e["kind"] == "lane_step":
            lane[e["step"]] = lane.get(e["step"], 0) + 1
    if lane:
        print(f"- integration lane steps: {', '.join(f'{k} {v}' for k, v in sorted(lane.items()))}")
    print("\n## Timeline\n")
    print("| min | event |")
    print("|---|---|")
    for e in events:
        if e["kind"] in ("checkpoint", "chasmd_ready", "app_start", "lane_targeted_kill"):
            what = {
                "checkpoint": lambda e: f"checkpoint {e['label']}: {e['problems']} problems",
                "chasmd_ready": lambda e: f"chasmd ready after {e['how']} in {e['secs']}s "
                                         f"(epoch {e['epoch']})",
                "app_start": lambda e: f"app start {e['pid']}",
                "lane_targeted_kill": lambda e: f"lane kills chasmd at {e['at']}",
            }[e["kind"]](e)
            print(f"| {(e['t'] - start) / 60:.1f} | {what} |")
    print("\n## Anomalies\n")
    if not anomalies:
        print("None.")
    by = {}
    for a in anomalies:
        by.setdefault(a["kind"], []).append(a)
    for k, items in sorted(by.items()):
        print(f"- **{k}** x{len(items)}: first at {items[0]['elapsed_min']} min: "
              f"`{json.dumps(items[0])[:300]}`")
    print("\n## Memory and file descriptors\n")
    metrics(work / "metrics.csv", start)


def metrics(path, start):
    rows = []
    with open(path) as f:
        next(f)
        for line in f:
            t, window, role, pid, key, rss, foot, fds = line.rstrip("\n").split(",")
            rows.append((float(t), window, role, int(pid), key, int(rss), int(foot),
                         int(fds) if fds not in ("", "None") else 0))
    if not rows:
        return
    # Per role, per 10-minute bucket: process count, total and max RSS,
    # max footprint, total and max fds.
    print("Per 10 minutes, as of each period's last sample (RSS and footprint "
          "in MiB):\n")
    print("| min | window | chasmd rss/foot/fds | app rss/foot/fds | shims n, rss sum/max, "
          "fds max | fake-claude n, rss sum | db / wal KiB |")
    print("|---|---|---|---|---|---|---|")
    buckets = {}
    for r in rows:
        b = int((r[0] - start) // 600)
        buckets.setdefault(b, []).append(r)
    for b in sorted(buckets):
        rs = buckets[b]
        last_t = max(r[0] for r in rs)
        snap = [r for r in rs if r[0] == last_t]  # the bucket's last sample

        def one(role):
            p = [r for r in snap if r[2] == role]
            if not p:
                return "-"
            return "/".join([f"{sum(r[5] for r in p) / 1024:.0f}",
                             f"{sum(r[6] for r in p) / 1024:.0f}",
                             str(sum(r[7] for r in p))])
        shims = [r for r in snap if r[2] == "chasm-shim"]
        fakes = [r for r in snap if r[2] == "fake-claude"]
        files = {r[4]: r[5] for r in snap if r[2] == "file"}
        print(f"| {b * 10} | {snap[0][1]} | {one('chasmd')} | {one('chasm-app')} | "
              f"{len(shims)}, {sum(r[5] for r in shims) / 1024:.0f}/"
              f"{max((r[5] for r in shims), default=0) / 1024:.1f}, "
              f"{max((r[7] for r in shims), default=0)} | "
              f"{len(fakes)}, {sum(r[5] for r in fakes) / 1024:.0f} | "
              f"{files.get('chasm.sqlite', 0)} / {files.get('chasm.sqlite-wal', 0)} |")
    # Long-lived processes: first and last 15 minutes of their life.
    print("\nLong-lived processes (alive 30+ min), median of first and last 15 min:\n")
    print("| role | key | pid | minutes | rss MiB first → last | footprint MiB "
          "first → last | fds first → last |")
    print("|---|---|---|---|---|---|---|")
    life = {}
    for r in rows:
        if r[2] == "file":
            continue
        life.setdefault((r[2], r[3]), []).append(r)
    for (role, pid), rs in sorted(life.items()):
        span = rs[-1][0] - rs[0][0]
        if span < 1800:
            continue
        first = [r for r in rs if r[0] - rs[0][0] <= 900]
        last = [r for r in rs if rs[-1][0] - r[0] <= 900]

        def med(rs, i):
            return statistics.median(r[i] for r in rs)
        if role == "chasm-shim" and len(life) > 12 and not rs[0][4].startswith("t:") \
                and pid % 4:
            continue  # a sample of the agent shims; every terminal shim
        print(f"| {role} | {rs[0][4][-12:]} | {pid} | {span / 60:.0f} | "
              f"{med(first, 5) / 1024:.1f} → {med(last, 5) / 1024:.1f} | "
              f"{med(first, 6) / 1024:.1f} → {med(last, 6) / 1024:.1f} | "
              f"{med(first, 7):.0f} → {med(last, 7):.0f} |")


# ----------------------------------------------------------------- main


def main():
    if len(sys.argv) < 2 or sys.argv[1] in ("-h", "--help"):
        print(USAGE)
        return 0 if len(sys.argv) >= 2 else 2
    cmd = sys.argv[1]
    if cmd in ("report", "dry-run-cleanup") and len(sys.argv) != 3:
        print(USAGE, file=sys.stderr)
        return 2
    if cmd == "report":
        report(sys.argv[2])
        return 0
    if cmd == "dry-run-cleanup":
        work = Path(sys.argv[2]).resolve()
        if not WORK_RE.match(str(work)):
            die(f"not a /private/tmp/chasm-soak.XXXXXX directory: {work}")
        for role in ROLES:
            target = str(work / "bin" / role)
            pids = [p for p in all_pids() if p > 1 and pidpath(p) == target]
            refuse = " (more than the limit: cleanup would refuse)" \
                if len(pids) > MAX_SELECTION else ""
            print(f"{role}: {len(pids)}{refuse}")
            for pid in pids:
                print(f"  would signal {pid}: {args_of(pid)[:160]}")
        return 0
    if cmd != "run":
        print(USAGE, file=sys.stderr)
        return 2
    p = argparse.ArgumentParser(prog="scripts/soak run")
    p.add_argument("--duration", type=parse_duration, default=parse_duration("2h"))
    p.add_argument("--sessions", type=int, default=32)
    p.add_argument("--worktrees", type=int, default=4)
    p.add_argument("--terminals", type=int, default=3)
    p.add_argument("--no-app", dest="app", action="store_false")
    p.add_argument("--real", type=int, default=0)
    p.add_argument("--seed", type=int, default=random.randrange(1 << 30))
    p.add_argument("--keep", action="store_true")
    p.add_argument("--no-build", dest="build", action="store_false")
    # chasmd's retention window and pass interval, shortened to see it work.
    p.add_argument("--retain", type=int, metavar="SECS")
    p.add_argument("--prune-every", type=int, metavar="SECS")
    p.add_argument("--integration", action="store_true")
    opts = p.parse_args(sys.argv[2:])
    if opts.real:
        opts.sessions = opts.real
    if opts.real and opts.integration:
        die("--integration drives fake agents only")
    if min(opts.sessions, opts.worktrees, opts.terminals + 1, opts.real + 1) < 1:
        die("--sessions and --worktrees must be positive, --terminals and --real not negative")
    # One shim per session and terminal; a role's selection must stay
    # under the limit with room for resumed runs' brief overlap.
    # The integration lane adds seven agents and a shell.
    if opts.sessions + opts.terminals + (8 if opts.integration else 0) > MAX_SELECTION - 5:
        die(f"--sessions plus --terminals must be at most {MAX_SELECTION - 5}")
    if opts.build:
        pkgs = ["-p", "chasm", "-p", "chasm-daemon", "-p", "chasm-shim", "-p", "chasm-claude-rpc",
                "-p", "chasm-codex"]
        subprocess.run(["cargo", "build", "-j", "2", "--manifest-path",
                        str(ROOT / "Cargo.toml"), *pkgs], check=True)
        if opts.app:
            subprocess.run(["cargo", "build", "-j", "2", "--manifest-path",
                            str(ROOT / "Cargo.toml"), "-p", "chasm-app"], check=True)
    os.umask(0o077)
    work = Path(subprocess.run(["mktemp", "-d", "/tmp/chasm-soak.XXXXXX"], check=True,
                               capture_output=True, text=True).stdout.strip()).resolve()
    if not WORK_RE.match(str(work)):
        die(f"unexpected work directory {work}")
    channel = "soak-" + work.name.split(".")[1].lower()
    soak = Soak(work, channel, opts)
    signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(KeyboardInterrupt))
    status = 0
    try:
        soak.run()
    except KeyboardInterrupt:
        print("soak: interrupted", file=sys.stderr)
        status = 130
    except SystemExit as e:
        status = e.code if isinstance(e.code, int) else 1
    finally:
        # A second signal must not cut the cleanup short.
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        clean = soak.cleanup()
    return finish(soak, work, opts, status, clean)


def finish(soak, work, opts, status, clean):
    """Writes and prints the report, removes the channel's directories if
    the soak owned them and stopped everything, and returns the status."""
    if not (work / "channel.json").exists():
        print(f"soak: setup did not finish; kept {work}", file=sys.stderr)
        return status or 1
    report_path = work / "report.md"
    with open(report_path, "w") as f:
        old = sys.stdout
        sys.stdout = f
        try:
            report(work)
        finally:
            sys.stdout = old
    print(report_path.read_text())
    if (work / "anomalies.jsonl").read_text().strip():
        status = status or 1
    if clean and soak.owns_channel and not opts.keep:
        for d in (soak.data_dir, soak.runtime_dir):
            if d and os.path.isdir(d):
                shutil.rmtree(d, ignore_errors=True)
        print(f"soak: kept {work} for the report; data dirs removed")
    elif not clean:
        print(f"soak: processes may remain; kept {work} and the channel's dirs",
              file=sys.stderr)
        status = status or 1
    else:
        print(f"soak: kept {work} and the channel's dirs")
    return status


if __name__ == "__main__":
    sys.exit(main())
