"""Run only inside the disposable Jammy runtime, or with `browser` inside the
disposable browser image. No host session or network."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

# Jammy's WebKitGTK 2.50 can't show pages with its sandbox on.
RENDERS = sys.argv[1:] == ["browser"]


def run(*args, timeout=30, **kwargs):
    return subprocess.check_output(args, text=True, timeout=timeout, **kwargs).strip()


def eventually(test):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if result := test():
            return result
        time.sleep(0.2)
    raise RuntimeError(f"timed out waiting for {test}")


def audit(binary):
    assert "X86-64" in run("readelf", "-h", binary)
    dynamic = run("readelf", "-Wd", binary)
    assert "RPATH" not in dynamic and "RUNPATH" not in dynamic
    versions = run("readelf", "-WV", binary)
    glibc = max(tuple(map(int, v.split("."))) for v in re.findall(r"GLIBC_([0-9.]+)", versions))
    needed = re.findall(r"Shared library: \[(.*?)\]", dynamic)
    print(binary.name, "glibc", ".".join(map(str, glibc)), *needed)
    # Test tools in the runtime image can mask an undocumented dependency.
    allowed = {"libc.so.6", "libgcc_s.so.1", "ld-linux-x86-64.so.2"}
    if binary.name in ("chasmd", "chasm-app"):
        allowed.add("libm.so.6")
    if binary.name == "chasm-app":
        allowed.update({"libxcb.so.1", "libxkbcommon.so.0", "libxkbcommon-x11.so.0"})
    if binary.name == "chasm-webkit":
        allowed = {"libc.so.6", "libm.so.6", "libwebkit2gtk-4.1.so.0", "libgtk-3.so.0",
                   "libgdk-3.so.0", "libcairo.so.2", "libjavascriptcoregtk-4.1.so.0",
                   "libgobject-2.0.so.0", "libglib-2.0.so.0"}
    assert set(needed) <= allowed, set(needed) - allowed
    assert glibc <= (2, 35) and "GLIBC_PRIVATE" not in versions
    resolved = run("ldd", "-r", binary, stderr=subprocess.STDOUT)
    assert "not found" not in resolved and "undefined symbol" not in resolved, resolved


home = Path("/home/tester")
data = home / "data"
channel = "release-test"
app = home / "lib" / f"chasm-{channel}"
cli = home / "bin" / app.name
entry = data / f"applications/fi.zendit.chasm.{channel}.desktop"
icon = data / f"icons/hicolor/scalable/apps/fi.zendit.chasm.{channel}.svg"
options = ["--channel", channel, "--dest", app.parent, "--bin-dir", cli.parent]


def install(which, desktop=True):
    dest = home / which
    dest.mkdir()
    run("tar", "-xzf", f"/{which}.tar.gz", "-C", dest)
    tree = dest / "chasm-linux"
    assert list(dest.iterdir()) == [tree] and not tree.is_symlink()
    expected = {"install", "chasm.svg", "README.md", "SHA256SUMS", "chasm-file-picker"}
    binaries = {"chasm-app", "chasmd", "chasm-shim", "chasm", "chasm-webkit"}
    assert {p.name for p in tree.iterdir()} == expected | binaries
    assert all(p.is_file() and not p.is_symlink() for p in tree.iterdir())
    run("sha256sum", "--check", "SHA256SUMS", cwd=tree)
    assert (tree / "README.md").stat().st_size
    if desktop:
        for name in sorted(binaries):
            audit(tree / name)
    print(run(tree / "install", *options))
    if desktop:
        run("desktop-file-validate", entry)
    assert icon.samefile(app / "chasm.svg") and cli.samefile(app / "chasm")
    assert f'Exec="{app}/chasm-app"' in entry.read_text()
    assert f"channel={channel}" in run(cli, "ctl", "channel").splitlines()
    browse()
    return run(cli, "--version").split()[1]


def browse():
    """Render and freeze a loopback page with the installed helper, away
    from the build tree, then check a moved app runs only its sibling."""
    built = Path(run(app / "chasm-app", "--print-webkit-helper"))
    assert not built.exists() and not Path("/target").exists(), built
    check(app)
    moved = home / "moved"
    decoy = home / "decoy"
    for directory in (moved, decoy):
        shutil.rmtree(directory, ignore_errors=True)
        directory.mkdir()
    shutil.copy(app / "chasm-app", moved)
    sentinel = home / "decoy-ran"
    (decoy / "chasm-webkit").write_text(f"#!/bin/sh\ntouch {sentinel}\n")
    (decoy / "chasm-webkit").chmod(0o755)
    env = dict(os.environ, PATH=f"{decoy}:{os.environ['PATH']}")

    def failure():
        result = subprocess.run([moved / "chasm-app", "--check-browser"], env=env, text=True,
                                capture_output=True, timeout=60)
        assert result.returncode != 0, result
        return result.stderr

    missing = failure()
    assert f"Cannot start the page: {moved}/chasm-webkit is missing; reinstall chasm" in missing
    # What the dynamic loader writes when a library is missing.
    loader = ("chasm-webkit: error while loading shared libraries: libwebkit2gtk-4.1.so.0: "
              "cannot open shared object file: No such file or directory")
    (moved / "chasm-webkit").write_text(f"#!/bin/sh\necho '{loader}' >&2\nexit 127\n")
    (moved / "chasm-webkit").chmod(0o755)
    assert f"the page helper stopped as it started: {loader}" in failure()
    shutil.copy(app / "chasm-webkit", moved)
    check(moved, env)
    assert not sentinel.exists()
    shutil.rmtree(moved)
    shutil.rmtree(decoy)
    # Every helper removed its private directory.
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    eventually(lambda: not list(runtime.glob("chasm-webkit-*")))


def check(directory, env=None):
    result = subprocess.run([directory / "chasm-app", "--check-browser"], env=env, text=True,
                            capture_output=True, timeout=60)
    print(result.stdout + result.stderr)
    assert f"helper {directory}/chasm-webkit" in result.stdout, result
    if RENDERS:
        assert result.returncode == 0 and "browser check passed" in result.stdout, result
    else:
        assert result.returncode and "the page needs 2.52 or later" in result.stderr, result


def launch(build):
    # Only one app runs on the private X server at a time.
    exe = app / "chasm-app"
    assert "fi.zendit.chasm" not in run("xwininfo", "-root", "-tree")
    process = subprocess.Popen([exe], stdin=subprocess.DEVNULL)

    def opened():
        assert process.poll() is None, process.returncode
        return "fi.zendit.chasm" in run("xwininfo", "-root", "-tree")

    eventually(opened)
    time.sleep(2)
    assert opened()
    assert Path(f"/proc/{process.pid}/exe").samefile(exe)
    print(f"X11 window from {build} pid={process.pid}")
    return process


def stop(process):
    process.terminate()
    process.wait(timeout=10)


def status(build):
    report = run(cli, "ctl", "status")
    fields = dict(re.findall(r"^(\w+)=(\S+)", report, re.M))
    print(f"chasmd {build} pid={fields['pid']} epoch={fields['epoch']}")
    assert fields["build_id"] == build
    runs = {}
    for line in report.splitlines():
        if line.startswith("run "):
            row = dict(re.findall(r"(\w+)=(\S+)", line))
            assert row["state"] == "attached"
            pid = row["child_pid"]
            shim = re.search(r"PPid:\s+(\d+)", Path(f"/proc/{pid}/status").read_text())[1]
            assert Path(f"/proc/{shim}/comm").read_text().strip() == "chasm-shim"
            runs[row["session"]] = row["kind"], row["build_id"], row["run"], pid, shim
    print("live runs (kind, build, run, child, shim)", runs)
    return fields, runs


def sequence():
    # Same-protocol restarts also accept older builds. Check the handshake.
    with subprocess.Popen([cli, "ctl", "watch", "index"], stdout=subprocess.PIPE) as watch:
        try:
            return json.loads(watch.stdout.readline())["Welcome"]["build_seq"]
        finally:
            watch.terminate()


def upgrade():
    old = install("old")
    run(cli, "ctl", "start")
    run(cli, "ctl", "project", "add", ".")
    window = launch(old)
    wait = ["--wait", "--timeout", "20s"]
    assert "reply:" in run(cli, "agent", "new", *wait, "done beforeupgrade")
    eventually(lambda: "beforeupgrade" in run(cli, "history", "search", "beforeupgrade"))
    run(cli, "terminal", "create", "--command",
        "test -t 0 && while :; do echo tick >> ticks; sleep 0.2; done")
    ticks = Path("ticks")
    eventually(ticks.exists)
    first, live = status(old)
    previous = sequence()
    assert sorted(row[0] for row in live.values()) == ["agent", "pty"]
    assert all(row[1] == old for row in live.values())

    new = install("new")
    assert old != new and window.poll() is None
    assert not Path(f"/proc/{window.pid}/exe").samefile(app / "chasm-app")
    stop(window)
    run(cli, "ctl", "restart")
    window = launch(new)
    second, recovered = status(new)
    replacement = sequence()
    assert replacement > previous, (previous, replacement)
    assert first["pid"] != second["pid"] and int(second["epoch"]) > int(first["epoch"])
    assert recovered == live
    size = ticks.stat().st_size
    eventually(lambda: ticks.stat().st_size > size)
    assert "reply:" in run(cli, "agent", "send", "proj", *wait, "done afterupgrade")
    eventually(lambda: "afterupgrade" in run(cli, "history", "search", "afterupgrade"))
    history = run(cli, "history", "show", "proj")
    print(history)
    assert "prompt:\n  done beforeupgrade" in history and "prompt:\n  done afterupgrade" in history
    assert status(new)[1] == live
    run(cli, "agent", "new", *wait, "done fresh")
    _, current = status(new)
    assert live.items() <= current.items()
    fresh, = current.keys() - live.keys()
    assert current[fresh][:2] == ("agent", new)
    stop(window)
    run(cli, "ctl", "stop")
    print(run(home / "new/chasm-linux/install", *options, "--uninstall"))
    assert not any(os.path.lexists(p) for p in (app, entry, icon, cli))
    for db in ("chasm.sqlite", "history.sqlite"):
        assert (data / "chasm" / channel / db).stat().st_size


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("release checks require Python assertions")
    if RENDERS:
        assert Path.home() == home
        (home / "runtime").mkdir(mode=0o700)
        os.environ.update(XDG_RUNTIME_DIR=str(home / "runtime"), XDG_DATA_HOME=str(data))
        install("new", desktop=False)
        print(run(home / "new/chasm-linux/install", *options, "--uninstall"))
        raise SystemExit
    assert Path.home() == home and Path("/fake-claude").is_file()
    assert run("getconf", "GNU_LIBC_VERSION") == "glibc 2.35"
    assert not any(shutil.which(x) for x in ("cc", "gcc", "clang", "cargo", "rustc"))
    print(run("getconf", "GNU_LIBC_VERSION"), run("git", "--version"))
    (home / "runtime").mkdir(mode=0o700)
    fake = home / ".claude"
    fake.mkdir()
    (fake / "script-default").write_text("### respond\n")
    wrapper = home / "claude"
    wrapper.write_text('#!/bin/sh\nFAKE_CLAUDE_DIR="$HOME/.claude" exec /fake-claude "$@"\n')
    wrapper.chmod(0o755)
    os.environ.update(CHASM_CLAUDE_BIN=str(wrapper), CLAUDE_CONFIG_DIR=str(fake),
                      XDG_RUNTIME_DIR=str(home / "runtime"), XDG_DATA_HOME=str(data))
    run("git", "init", "-q", "-b", "main", "proj")
    os.chdir("proj")
    run("git", "-c", "user.name=t", "-c", "user.email=t@example.invalid",
        "commit", "-q", "--allow-empty", "-m", "init")
    upgrade()
