"""Run an rroute command on the Linux worker and never on this machine.

usage: routed.py run [--no-wake] ROUTE [-- ARG...] | exec OPTION... -- COMMAND...

scripts/route-check calls this when a worker is configured. rroute's automatic
mode runs a command here when the worker can't; this forces remote runs and
decides by rroute's own error instead:

- The worker is up but busy: ask again, for up to CHASM_ROUTE_WAIT_S seconds
  of waiting (default 1800).
- The connection broke: run it there again, LOST_RETRIES times at most. An
  `exec` that may have started isn't repeated without --replay-local.
- Anything else: fail with the reason.

CHASM_ROUTE_ADVICE replaces the advice that ends the message of a failure.

Exits with the command's status, or 125 when there is no result.
"""

import os
import re
import signal
import subprocess
import sys
import threading
import time

NO_RESULT = 125
LOST_RETRIES = 2
WAIT_S = float(os.environ.get("CHASM_ROUTE_WAIT_S") or 1800)
# Between notices while nothing is heard, and before another try. The
# environment variable is for the tests.
NOTICE_S = float(os.environ.get("CHASM_ROUTE_TICK_S") or 60)
PAUSE_S = min(5, NOTICE_S)
TAIL_BYTES = 16 * 1024

BUSY = re.compile(r"(checkout|slot) wait expired")
STARTED = "remote outcome unknown after dispatch"
# 12, 30 and 255 are rsync's and ssh's statuses for a broken connection.
LOST = re.compile(
    r"SSH transport failed during mirror setup"
    r"|SSH worker handshake timed out"
    r"|rsync failed: exit status: (12|30|255)\b"
)
UNDELIVERED = re.compile(r"(could not send a wake-up|wake relay outcome unknown)\b")
OFFLINE = re.compile(r'"[^"\s]+" (is unreachable|did not wake within \d+s)')
REFUSED = re.compile(
    r"ssh: connect to host .*: (Connection timed out|Operation timed out"
    r"|Connection refused|No route to host|Network is unreachable|Host is down)"
)
CHANGED_KEY = "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!"

host = os.environ.get("RROUTE_HOST", "")
STOPS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
# The signals that asked this to stop, which are passed on to rroute.
stopped = []


def say(message):
    print(f"route-check: {message}", file=sys.stderr, flush=True)


def router_error(tail):
    """rroute's last message, which may span lines when it quotes ssh."""
    text = "\n" + tail.decode(errors="replace").replace("\r\n", "\n")
    return text.rpartition("\nrroute: ")[2].strip() if "\nrroute: " in text else ""


def classify(error):
    """What stopped a run without a result, and why in a few words."""
    if BUSY.search(error):
        return "busy", "it is busy with other checks"
    if error.startswith(STARTED):
        return "lost", "the connection broke during the run"
    if LOST.search(error):
        return "unsent", "the connection broke before the run"
    if UNDELIVERED.match(error):
        return "unreachable", "it doesn't answer, and no wake-up could be sent"
    if CHANGED_KEY in error and "Host key verification failed." in error:
        return "unreachable", "its SSH host key changed, as when the PC runs Windows"
    if match := OFFLINE.fullmatch(error):
        said = match.group(1)
        return "unreachable", "it doesn't answer" if said == "is unreachable" else f"it {said}"
    if match := REFUSED.search(error):
        return "unreachable", match.group(1)
    return "error", error.splitlines()[0] if error else "rroute gave no reason"


def attempt(args):
    """Runs rroute once, passing its output on. Returns its status and the
    end of its stderr."""
    child = subprocess.Popen(
        ["rroute", *args], stderr=subprocess.PIPE, env=os.environ | {"RROUTE": "1"}
    )

    def stop(number, _):
        stopped.append(number)
        child.send_signal(number)

    for number in STOPS:
        signal.signal(number, stop)
    tail = bytearray()
    heard = threading.Event()

    def pump():
        while chunk := os.read(child.stderr.fileno(), 65536):
            heard.set()
            tail.extend(chunk)
            del tail[:-TAIL_BYTES]
            try:
                sys.stderr.buffer.write(chunk)
                sys.stderr.buffer.flush()
            except BrokenPipeError:
                pass

    reader = threading.Thread(target=pump, daemon=True)
    reader.start()
    waited = 0
    while True:
        try:
            status = child.wait(None if heard.is_set() else NOTICE_S)
            break
        except subprocess.TimeoutExpired:
            waited += NOTICE_S
            if not heard.is_set():
                say(f"no output from {host} for {waited:.0f}s; other checks there may go first")
    # A process rroute left behind may keep the pipe open.
    reader.join(5)
    return status, bytes(tail)


def pause():
    # A signal's handler doesn't cut a sleep short.
    end = time.monotonic() + PAUSE_S
    while not stopped and (left := end - time.monotonic()) > 0:
        time.sleep(min(left, 0.1))


def main(args):
    kind = args[0]
    repeatable = kind == "run" or "--replay-local" in args[: args.index("--") if "--" in args else None]
    # The merge gate passes --no-wake and says itself what follows.
    advice = "" if "--no-wake" in args else " " + (
        os.environ.get("CHASM_ROUTE_ADVICE")
        or "RROUTE=0 runs it on this machine, only if the user asks for that."
    )
    lost = 0
    busy_s = 0.0
    while True:
        if stopped:
            return 128 + stopped[0]
        begun = time.monotonic()
        status, tail = attempt(args)
        if status < 0:
            return 128 - status
        if kind == "run" and status == 78:
            say(f"NOT CHECKED: {host} lacks Chasm's pinned tools; install them with `RROUTE=1 "
                "scripts/route-check exec --exclude history -- scripts/install-worker-tools`")
        if status == 4 and args[:2] == ["run", "nextest"]:
            say(f"NOT CHECKED: no test matched on {host}, where macOS-only tests don't exist.{advice}")
        if status != NO_RESULT:
            return status
        error = router_error(tail)
        if not error:
            # The command's own status.
            return status
        problem, why = classify(error)
        if problem == "busy":
            busy_s += time.monotonic() - begun
            if busy_s < WAIT_S:
                say(f"{host} is still busy after {busy_s:.0f}s; waiting on")
                pause()
                continue
            why += f", for {busy_s:.0f}s now"
        elif problem == "unsent" or problem == "lost" and repeatable:
            lost += 1
            if lost <= LOST_RETRIES:
                say(f"{why}; running it on {host} again ({lost} of {LOST_RETRIES})")
                pause()
                continue
            why += f", {lost} times"
        what = f"{host} can't be reached: {why}" if problem == "unreachable" else f"{host}: {why}"
        say(f"NOT CHECKED: {what}. There is no result, and nothing ran on this machine.{advice}")
        return NO_RESULT


sys.exit(main(sys.argv[1:]))
