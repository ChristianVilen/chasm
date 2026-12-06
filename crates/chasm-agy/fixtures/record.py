#!/usr/bin/env python3
"""Record `agy acp` sessions as NDJSON fixtures.

Each fixture line is one JSON-RPC frame:

    {"t_ms": <ms since agy started>, "dir": "in"|"out", "msg": <frame>}

`in` is what the client wrote to agy's stdin, `out` what agy wrote to
stdout. Non-JSON stdout lines are kept as {"raw": "<line>"}.

Usage: record.py SCENARIO FIXTURE_DIR WORK_DIR [extra agy acp args...]
"""

import json
import os
import queue
import subprocess
import sys
import threading
import time

AGY = os.environ.get("AGY_BIN", "agy")


class Agy:
    def __init__(self, fixture, cwd, extra=(), log_name=None):
        self.cwd = cwd
        self.fixture = open(fixture, "w")
        self.lock = threading.Lock()
        self.q = queue.Queue()
        self.next_id = 0
        argv = [AGY, "acp", "--disable-telemetry", *extra]
        if log_name:
            argv += ["--log-file", log_name]
        self.argv = argv
        env = dict(os.environ, AGY_CLI_DISABLE_AUTO_UPDATE="true")
        self.stderr = open(fixture + ".stderr", "w")
        self.t0 = time.monotonic()
        self.proc = subprocess.Popen(
            argv,
            cwd=cwd,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.stderr,
            bufsize=0,
        )
        print(f"started agy pid {self.proc.pid}: {' '.join(argv)}", file=sys.stderr)
        threading.Thread(target=self._read, daemon=True).start()

    def _t(self):
        return int((time.monotonic() - self.t0) * 1000)

    def _log(self, direction, msg):
        with self.lock:
            self.fixture.write(
                json.dumps({"t_ms": self._t(), "dir": direction, "msg": msg}) + "\n"
            )
            self.fixture.flush()

    def _read(self):
        for raw in self.proc.stdout:
            line = raw.decode("utf-8", "replace").rstrip("\n")
            if not line:
                continue
            try:
                msg = json.loads(line)
            except ValueError:
                msg = {"raw": line}
            self._log("out", msg)
            self.q.put(msg)
        self.q.put(None)

    def send(self, msg):
        self._log("in", msg)
        self.proc.stdin.write((json.dumps(msg) + "\n").encode())
        self.proc.stdin.flush()

    def request(self, method, params):
        self.next_id += 1
        rid = self.next_id
        self.send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        return rid

    def notify(self, method, params):
        self.send({"jsonrpc": "2.0", "method": method, "params": params})

    def respond(self, rid, result):
        self.send({"jsonrpc": "2.0", "id": rid, "result": result})

    def wait(self, pred, timeout=120, on=None):
        """Read frames until pred(frame) is true; on(frame) sees every frame."""
        end = time.monotonic() + timeout
        while True:
            left = end - time.monotonic()
            if left <= 0:
                raise TimeoutError("timed out waiting")
            try:
                msg = self.q.get(timeout=left)
            except queue.Empty:
                raise TimeoutError("timed out waiting")
            if msg is None:
                raise EOFError("agy exited")
            if on:
                on(msg)
            if pred(msg):
                return msg

    def wait_response(self, rid, timeout=120, on=None):
        return self.wait(
            lambda m: m.get("id") == rid and "method" not in m, timeout, on
        )

    def handshake(self, form=False):
        caps = {
            "fs": {"readTextFile": False, "writeTextFile": False},
            "terminal": False,
        }
        if form:
            caps["elicitation"] = {"form": {}}
        rid = self.request(
            "initialize",
            {
                "protocolVersion": 1,
                "clientCapabilities": caps,
                "clientInfo": {"name": "chasm-spike", "version": "0.0.0"},
            },
        )
        return self.wait_response(rid, 60)

    def new_session(self):
        rid = self.request("session/new", {"cwd": self.cwd, "mcpServers": []})
        res = self.wait_response(rid, 60)
        return res["result"]["sessionId"], res

    def close(self, grace=3):
        try:
            self.proc.stdin.close()
        except OSError:
            pass
        try:
            self.proc.wait(grace)
        except subprocess.TimeoutExpired:
            self.proc.terminate()
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self.fixture.close()
        self.stderr.close()
        if os.path.getsize(self.stderr.name) == 0:
            os.remove(self.stderr.name)
        print(f"agy pid {self.proc.pid} exited {self.proc.returncode}", file=sys.stderr)


def is_perm(m):
    return m.get("method") == "session/request_permission"


def pick(options, kind):
    for o in options:
        if o.get("kind") == kind:
            return o["optionId"]
    raise KeyError(f"no option of kind {kind}: {options}")


def text(s):
    return [{"type": "text", "text": s}]
