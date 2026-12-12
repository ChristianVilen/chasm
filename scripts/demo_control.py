"""One bounded request to a demo's dev-control socket."""

import signal
import socket
import sys


def request(path, command):
    line = command.encode() + b"\n"
    if b"\n" in line[:-1] or b"\r" in line or len(line) > 4096:
        raise ValueError("expected one control line of at most 4096 bytes")
    with socket.socket(socket.AF_UNIX) as sock:
        sock.connect(path)
        sock.sendall(line)
        with sock.makefile("rb") as stream:
            answer = stream.readline(65537)
    if not answer.endswith(b"\n") or len(answer) > 65536:
        raise ValueError("incomplete or oversized control reply")
    status, space, fields = answer[:-1].decode().partition(" ")
    if status == "error":
        raise ValueError(fields)
    if status != "ok" or not space:
        raise ValueError("invalid control reply")
    return fields


def timeout(*_):
    raise TimeoutError("control request timed out")


if __name__ == "__main__":
    signal.signal(signal.SIGALRM, timeout)
    signal.alarm(15)
    try:
        print(request(*sys.argv[1:]))
    except (OSError, ValueError) as error:
        sys.exit(f"demo-app: {error}")
