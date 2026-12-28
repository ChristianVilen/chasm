"""Run only inside the disposable Jammy runtime, with `core` inside the
disposable Jammy image without WebKitGTK, or with `browser` inside the
disposable browser image. No host session or network."""
import ctypes
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

MODE = sys.argv[1] if sys.argv[1:] in (["core"], ["browser"]) else None
assert sys.argv[1:] in ([], [MODE]), sys.argv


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
    if binary.name in ("chasm", "chasmd", "chasm-app"):
        allowed.add("libm.so.6")
    if binary.name == "chasm-app":
        allowed.update({"libxcb.so.1", "libxkbcommon.so.0", "libxkbcommon-x11.so.0"})
    if binary.name == "chasm-webkit":
        allowed = {"libc.so.6", "libm.so.6", "libwebkit2gtk-4.1.so.0", "libgtk-3.so.0",
                   "libgdk-3.so.0", "libcairo.so.2", "libjavascriptcoregtk-4.1.so.0",
                   "libgobject-2.0.so.0", "libglib-2.0.so.0",
                   # WebKitGTK 4.1 needs it itself, so it is always there.
                   "libsoup-3.0.so.0"}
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
# The scalable icon of releases before the PNG-only icon.
svg = data / f"icons/hicolor/scalable/apps/fi.zendit.chasm.{channel}.svg"
pngs = {data / f"icons/hicolor/{size}x{size}/apps/fi.zendit.chasm.{channel}.png": f"chasm-{size}.png"
        for size in (32, 48, 64, 128, 256, 512)}
options = ["--channel", channel, "--dest", app.parent, "--bin-dir", cli.parent]


def extract(which):
    """The checked distribution in archive `which`, and its binaries."""
    dest = home / which
    dest.mkdir()
    run("tar", "-xzf", f"/{which}.tar.gz", "-C", dest)
    tree = dest / "chasm-linux"
    assert list(dest.iterdir()) == [tree] and not tree.is_symlink()
    expected = {"install", *pngs.values(), "README.md", "SHA256SUMS", "chasm-file-picker",
                "LICENSE", "THIRD_PARTY_LICENSES"}
    binaries = {"chasm-app", "chasmd", "chasm-shim", "chasm", "chasm-webkit"}
    names = {p.name for p in tree.iterdir()}
    # Releases before the license notices can still be upgraded from.
    if which == "old" and "LICENSE" not in names:
        expected -= {"LICENSE", "THIRD_PARTY_LICENSES"}
    # Releases with the SVG icon and fewer PNG sizes, or none, can still be
    # upgraded from.
    if which == "old" and "chasm.svg" in names:
        expected = expected - set(pngs.values()) | {"chasm.svg"} | (set(pngs.values()) & names)
    # Releases before the page helper can still be upgraded from.
    if which == "old" and "chasm-webkit" not in names:
        binaries.remove("chasm-webkit")
    assert names == expected | binaries
    assert all(p.is_file() and not p.is_symlink() for p in tree.iterdir())
    run("sha256sum", "--check", "SHA256SUMS", cwd=tree)
    assert (tree / "README.md").stat().st_size
    return tree, binaries


def setup(tree, ok=True, warns=False):
    """Runs the installer in `tree`, returning what it printed. Only a
    helper that can't load warns."""
    result = subprocess.run([tree / "install", *options], text=True, capture_output=True,
                            timeout=60)
    print(result.stdout + result.stderr)
    assert (result.returncode == 0) == ok, result
    assert ok or result.stderr, result
    assert not ok or ("Browser pages won't show" in result.stderr) == warns, result
    return result.stdout + result.stderr


def install(which, desktop=True):
    tree, binaries = extract(which)
    if desktop:
        for name in sorted(binaries):
            audit(tree / name)
    print(setup(tree))
    if desktop:
        run("desktop-file-validate", entry)
    assert cli.samefile(app / "chasm")
    if (tree / "chasm.svg").exists():
        assert svg.samefile(app / "chasm.svg")
    else:
        assert not os.path.lexists(svg) and not (app / "chasm.svg").exists()
        assert json.loads((app / ".chasm-links").read_text()) == [str(cli), str(entry)]
    for png, name in pngs.items():
        if (tree / name).exists():
            assert png.samefile(app / name), name
        else:
            assert not os.path.lexists(png), name
    for notice in {"LICENSE", "THIRD_PARTY_LICENSES"} & {p.name for p in tree.iterdir()}:
        assert (app / notice).read_bytes() == (tree / notice).read_bytes(), notice
    assert f'Exec="{app}/chasm-app"' in entry.read_text()
    assert f"channel={channel}" in run(cli, "ctl", "channel").splitlines()
    if "chasm-webkit" in binaries:
        browse()
    return run(cli, "--version").split()[1]


def webkit():
    """The installed WebKitGTK's version, as the helper reads it."""
    library = ctypes.CDLL("libwebkit2gtk-4.1.so.0")
    return library.webkit_get_major_version(), library.webkit_get_minor_version()


def browse():
    """Render and freeze a loopback page with the installed helper, away
    from the build tree, then check a moved app runs only its sibling."""
    built = subprocess.run([app / "chasm-app", "--print-webkit-helper"], text=True,
                           capture_output=True, timeout=30)
    # Releases up to v0.1.12 print where it was built, here or not.
    assert built.returncode != 0 or not Path(built.stdout.strip()).exists(), built
    assert not Path("/target").exists()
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
    assert f"Cannot start the page: {moved}/chasm-webkit is missing; reinstall Chasm" in missing, missing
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
    # Before 2.52, WebKitGTK can't show pages with its sandbox on.
    version = webkit()
    if version >= (2, 52):
        assert result.returncode == 0 and "browser check passed" in result.stdout, result
    else:
        too_old = "WebKitGTK {}.{} is too old; the page needs 2.52 or later".format(*version)
        assert result.returncode and too_old in result.stderr, result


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
    assert not any(os.path.lexists(p) for p in (app, entry, svg, cli, *pngs))
    for db in ("chasm.sqlite", "history.sqlite"):
        assert (data / "chasm" / channel / db).stat().st_size


def without_webkit():
    """Without WebKitGTK, chasm installs and upgrades with its helper and says
    what pages need. Another helper is refused all the same."""
    try:
        webkit()
    except OSError:
        pass
    else:
        raise AssertionError("WebKitGTK is installed")
    tree, _ = extract("new")
    printed = setup(tree, warns=True)
    advice = re.search(r"Browser pages won't show: chasm-webkit can't load (\S+)\. Install "
                       r".* then check with (\S+) --check-browser\. No reinstall", printed)
    assert advice and advice[2] == f"{app}/chasm-app", printed
    missing = advice[1]
    assert missing.startswith(("libwebkit2gtk-4.1.", "libjavascriptcoregtk-4.1.", "libgtk-3.",
                               "libgdk-3.")), missing
    installed = app.stat().st_ino
    # One more byte makes it another helper, though neither can start.
    damaged = home / "damaged"
    shutil.copytree(tree, damaged)
    with open(damaged / "chasm-webkit", "ab") as helper:
        helper.write(b"\0")
    why = "chasm-webkit is not the page helper built with this chasm-app"
    assert why in setup(damaged, ok=False)
    assert app.stat().st_ino == installed
    assert f"can't load {missing}." in setup(tree, warns=True)
    assert app.stat().st_ino != installed
    assert (app / "chasm-webkit").read_bytes() == (tree / "chasm-webkit").read_bytes()
    assert f"channel={channel}" in run(cli, "ctl", "channel").splitlines()
    run(cli, "ctl", "start")
    assert "build_id=" in run(cli, "ctl", "status")
    run(cli, "ctl", "stop")
    result = subprocess.run([app / "chasm-app", "--check-browser"], text=True,
                            capture_output=True, timeout=60)
    print(result.stdout + result.stderr)
    assert result.returncode and "the page helper stopped as it started: " in result.stderr
    assert f"{missing}: cannot open shared object file" in result.stderr, result
    print(run(tree / "install", *options, "--uninstall"))
    assert not any(os.path.lexists(p) for p in (app, entry, svg, cli, *pngs))


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("release checks require Python assertions")
    if MODE:
        assert Path.home() == home
        (home / "runtime").mkdir(mode=0o700)
        os.environ.update(XDG_RUNTIME_DIR=str(home / "runtime"), XDG_DATA_HOME=str(data))
        if MODE == "core":
            without_webkit()
            raise SystemExit
        # The installed and moved app must show pages here.
        assert webkit() >= (2, 52), webkit()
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
