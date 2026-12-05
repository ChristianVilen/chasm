"""Runs inside a terminal under test and times printing workload files.

    term_driver.py RESULT FILE...

For each file: writes it to the terminal, then asks for the cursor position
(DSR 6) and waits for the answer. The terminal answers only after parsing
everything before the question, so the time from the first byte written to
the answer is the time the terminal took to take in the file, PTY
backpressure included. Appends one JSON line per file to RESULT, then
exits. With TERM_PROC set to part of the terminal's process name, each
line also has that ancestor process's CPU time and RSS around the file.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import termios
import time
import tty

CHUNK = 1 << 20


def fence(tty_fd: int) -> None:
    os.write(tty_fd, b"\x1b[6n")
    reply = b""
    while not reply.endswith(b"R"):
        reply += os.read(tty_fd, 64)


def ps(pid: int) -> tuple[int, str, float, int] | None:
    """Parent PID, command, CPU seconds and RSS in KiB of `pid`."""
    out = subprocess.run(["ps", "-o", "ppid=,cputime=,rss=,comm=", "-p", str(pid)],
                         capture_output=True, text=True).stdout.split(None, 3)
    if len(out) < 4:
        return None
    secs = 0.0
    for part in out[1].split(":"):
        secs = secs * 60 + float(part)
    return int(out[0]), out[3].strip(), secs, int(out[2])


def terminal_pid(name: str) -> int | None:
    pid = os.getppid()
    while pid > 1:
        info = ps(pid)
        if info is None:
            return None
        if name.lower() in info[1].lower():
            return pid
        pid = info[0]
    return None


def main() -> None:
    result, files = sys.argv[1], sys.argv[2:]
    tty_fd = os.open("/dev/tty", os.O_RDWR)
    saved = termios.tcgetattr(tty_fd)
    name = os.environ.get("TERM_PROC")
    term = terminal_pid(name) if name else None
    try:
        tty.setraw(tty_fd)
        # The output stays cooked: newlines go out as CR LF, as from `cat`.
        attrs = termios.tcgetattr(tty_fd)
        attrs[1] |= termios.OPOST | termios.ONLCR
        termios.tcsetattr(tty_fd, termios.TCSANOW, attrs)
        fence(tty_fd)
        for path in files:
            with open(path, "rb") as f:
                data = f.read()
            before = ps(term) if term else None
            started = time.perf_counter()
            view = memoryview(data)
            while view:
                n = os.write(tty_fd, view[:CHUNK])
                view = view[n:]
            written = time.perf_counter()
            fence(tty_fd)
            done = time.perf_counter()
            line = {
                "file": os.path.basename(path),
                "bytes": len(data),
                "write_s": round(written - started, 4),
                "fence_s": round(done - started, 4),
            }
            # Let the terminal finish drawing before reading its CPU time.
            time.sleep(0.5)
            after = ps(term) if term else None
            if before and after:
                line.update(term=after[1], term_cpu_s=round(after[2] - before[2], 3),
                            term_rss_kib=after[3])
            with open(result, "a") as out:
                out.write(json.dumps(line) + "\n")
            os.write(tty_fd, b"\x1b[0m\x1b[2J\x1b[H")
    finally:
        termios.tcsetattr(tty_fd, termios.TCSANOW, saved)


if __name__ == "__main__":
    main()
