"""Installs and runs an arm64 server archive. Run only inside the disposable
arm64 Jammy image, natively or emulated. No host session or network."""
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import time

BINARIES = ("chasm", "chasmd", "chasm-shim")
CHANNEL = "release-test"
home = Path("/home/tester")


def run(*args, timeout=60, **kwargs):
    return subprocess.check_output(args, text=True, timeout=timeout, **kwargs).strip()


def eventually(test):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        if result := test():
            return result
        time.sleep(0.2)
    raise RuntimeError(f"timed out waiting for {test}")


def audit(binary):
    assert "AArch64" in run("readelf", "-h", binary)
    dynamic = run("readelf", "-Wd", binary)
    assert "RPATH" not in dynamic and "RUNPATH" not in dynamic
    # Some arm64 kernels have 64 KiB pages.
    for line in run("readelf", "-Wl", binary).splitlines():
        if line.split()[:1] == ["LOAD"]:
            assert int(line.split()[-1], 16) >= 0x10000, line
    versions = run("readelf", "-WV", binary)
    glibc = max(tuple(map(int, v.split("."))) for v in re.findall(r"GLIBC_([0-9.]+)", versions))
    needed = re.findall(r"Shared library: \[(.*?)\]", dynamic)
    print(binary.name, "glibc", ".".join(map(str, glibc)), *needed)
    allowed = {"libc.so.6", "libgcc_s.so.1", "libm.so.6", "ld-linux-aarch64.so.1"}
    assert set(needed) <= allowed, set(needed) - allowed
    assert glibc <= (2, 35) and "GLIBC_PRIVATE" not in versions
    resolved = run("ldd", "-r", binary, stderr=subprocess.STDOUT)
    assert "not found" not in resolved and "undefined symbol" not in resolved, resolved
    # Only the update-test feature, which no release has, reads this.
    assert b"CHASM_UPDATE_PUBKEY" not in binary.read_bytes(), binary


def ready(cli):
    """The first frame `chasm bridge` sends: length, checksum, JSON."""
    with subprocess.Popen([cli, "bridge", "--channel", CHANNEL], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as bridge:
        try:
            size = int.from_bytes(bridge.stdout.read(8)[:4], "little")
            assert 0 < size <= 64 << 10, size
            return json.loads(bridge.stdout.read(size))
        finally:
            bridge.kill()


def main(version):
    assert Path.home() == home and platform.machine() == "aarch64", platform.machine()
    assert run("getconf", "GNU_LIBC_VERSION") == "glibc 2.35"
    run("tar", "-xzf", "/new.tar.gz", "-C", home)
    tree = home / "chasm-linux"
    assert {p.name for p in tree.iterdir()} == {
        *BINARIES, "install", "README.md", "SHA256SUMS", "LICENSE", "THIRD_PARTY_LICENSES"}
    assert all(p.is_file() and not p.is_symlink() for p in tree.iterdir())
    run("sha256sum", "--check", "SHA256SUMS", cwd=tree)
    for name in BINARIES:
        audit(tree / name)
        assert run(tree / name, "--version") == f"{name} {version}"

    runtime = home / "runtime"
    runtime.mkdir(mode=0o700)
    os.environ.update(XDG_RUNTIME_DIR=str(runtime), XDG_DATA_HOME=str(home / "data"))
    options = ["--headless", "--channel", CHANNEL, "--dest", home / "lib", "--bin-dir", home / "bin"]
    print(run(tree / "install", *options))
    cli = home / "bin" / f"chasm-{CHANNEL}"
    run(cli, "ctl", "start")
    status = json.loads(run(cli, "bridge", "--status", "--channel", CHANNEL))
    print("bridge status", status)
    assert status["daemon_state"] == "running" and status["compatible"], status
    assert status["platform"] == "linux-aarch64" and status["build_id"] == version, status
    first = ready(cli)
    print("bridge ready", first)
    assert (first["kind"], first["magic"], first["mode"]) == ("ready", "chasm-bridge", "daemon")
    assert (first["build_id"], first["store_id"]) == (version, status["store_id"])

    project = home / "proj"
    # Not a repository: Jammy's Git is too old to list worktrees.
    project.mkdir()
    run(cli, "ctl", "project", "add", project)
    run(cli, "terminal", "create", "--command", "test -t 0 && uname -m >arch", cwd=project)
    eventually(lambda: (project / "arch").exists() and (project / "arch").read_text() == "aarch64\n")
    print("a terminal ran in its shim")
    run(cli, "ctl", "stop")
    print(run(tree / "install", *options, "--uninstall"))
    assert not os.path.lexists(cli) and not (home / "lib" / cli.name).exists()


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("release checks require Python assertions")
    main(*sys.argv[1:])
