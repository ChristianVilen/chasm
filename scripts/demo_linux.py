"""Linux demo ownership and teardown for demo-app.

The private runtime directory is also the registry. Never infer ownership
from the absence of a checkout on a worker shared by multiple checkouts.

A routed demo (started from a Mac checkout through rroute) keeps its
fixture in /tmp/chasm-routed-<id>/fixture, beside its launcher's log and
uploaded files. Its owner is the checkout's mirror, which rroute deletes
once the client's worktree is gone; a routed fixture whose mirror is
gone is reaped by any checkout.

A demo's programs, over a gigabyte of debug builds, are in a directory of
their own in /var/tmp, which the fixture's bin links to. /tmp may be in
memory, while /var/tmp is on the disk, where a copy can share the build's
blocks, and neither path names the user.
"""

from contextlib import contextmanager, ExitStack
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import select
import shutil
import signal
import stat
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
RUNTIME = Path(f"/tmp/chasm-{os.getuid()}")
PROGRAMS = Path("/var/tmp")
ROUTED = re.compile(r"chasm-routed-[0-9a-f]{16}")
SCENARIOS = ("showcase", "lab", "agents")
ROLES = {"chasm-app": "app", "chasmd": "daemon", "chasm-shim": "shim",
         "fake-claude": "agent", "fake-agy": "agent", "fake-pi": "agent", "fake-codex": "agent"}
# What a page's helper runs, some of it inside bubblewrap.
PAGE_EXES = {"chasm-webkit", "broadwayd", "bwrap", "xdg-dbus-proxy", "WebKitNetworkProcess",
             "WebKitWebProcess"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def private(path):
    info = path.lstat()
    require(info.st_uid == os.getuid() and info.st_mode == stat.S_IFDIR | 0o700,
            f"expected a private directory owned by this user: {path}")


def routed(state):
    """Whether `state` is a routed demo's fixture."""
    return (state.name == "fixture" and ROUTED.fullmatch(state.parent.name) is not None
            and state.parent.parent == Path("/tmp"))


def remove_routed(state, dry):
    """Removes a routed fixture's base directory once the fixture is gone."""
    base = state.parent
    if not routed(state) or state.exists() or not (base.exists() or base.is_symlink()):
        return
    private(base)
    if dry:
        print(f"would remove {base}")
    else:
        shutil.rmtree(base)


def channel(state):
    return "demo-" + hashlib.sha256(os.fsencode(state)).hexdigest()[:24]


def programs(name):
    """Where the programs of channel `name`'s demo are; startup.ts copies
    them there."""
    return PROGRAMS / f"chasm-{name}"


def make_programs(name):
    """Makes that directory. It names the demo's runtime directory, which is
    there for as long as it is."""
    path = programs(name)
    try:
        path.mkdir(mode=0o700)
    except FileExistsError:
        private(path)
    (path / ".runtime").write_text(f"{RUNTIME / name}\n")


def reap_programs(dry):
    """Removes the programs of demos that are gone with their runtime
    directory, as after a restart, which empties only /tmp."""
    for path in PROGRAMS.glob("chasm-demo-*"):
        try:
            private(path)
            if Path((path / ".runtime").read_text().strip() or "/").exists():
                continue
            if dry:
                print(f"would remove {path}")
            else:
                shutil.rmtree(path)
        except (ValueError, OSError):
            continue


def proc_stat(pid):
    fields = Path(f"/proc/{pid}/stat").read_bytes().rsplit(b") ", 1)[1].split()
    return fields[0], int(fields[1]), int(fields[19])  # state, parent, start ticks


def staged_role(proc, state, name):
    try:
        exe = Path(os.readlink(proc / "exe").removesuffix(" (deleted)"))
    except PermissionError:
        # The same uid can own non-dumpable system services.
        if (proc / "comm").read_text().strip() in ROLES:
            raise
        return
    if exe.name not in ROLES:
        return
    staged = exe.parent in (state / "bin", programs(name))
    named = f"CHASM_CHANNEL={name}".encode() in (proc / "environ").read_bytes().split(b"\0")
    require(staged == named, f"foreign {exe.name} process {proc.name}, keeping fixture")
    if staged:
        return ROLES[exe.name]


def browser_role(proc, name):
    # A page's helper clears the environment it gives to itself, broadwayd
    # and WebKit's processes, except for its private directory, which the
    # app makes in the channel's runtime directory.
    try:
        exe = Path(os.readlink(proc / "exe").removesuffix(" (deleted)")).name
    except PermissionError:
        return
    if exe not in PAGE_EXES:
        return
    private = re.compile(rb"XDG_RUNTIME_DIR=%s/chasm-webkit-[0-9]+-[0-9]+"
                         % re.escape(bytes(RUNTIME / name)))
    try:
        env = (proc / "environ").read_bytes().split(b"\0")
    except PermissionError:
        return
    if any(private.fullmatch(v) for v in env):
        return "browser"


def role(pid, state, name, child=True):
    """Recheck the process and, for a terminal, its parent before signaling."""
    proc = Path("/proc") / str(pid)
    if pid <= 1 or proc.stat().st_uid != os.getuid():
        return
    status, parent, _ = proc_stat(pid)
    if status == b"Z":
        return
    kind = staged_role(proc, state, name) or browser_role(proc, name)
    if not kind and child and role(parent, state, name, False) == "shim":
        env = (proc / "environ").read_bytes().split(b"\0")
        require(f"CHASM_CHANNEL={name}".encode() in env, f"foreign process {pid} in fixture")
        return "agent"
    return kind


def processes(state, name):
    # Inspect other users' and unrelated processes as little as possible.
    children = []
    shims = set()
    for proc in Path("/proc").glob("[0-9]*"):
        try:
            pid = int(proc.name)
            if pid <= 1 or proc.stat().st_uid != os.getuid():
                continue
            status, parent, _ = proc_stat(pid)
            if status == b"Z":
                continue
            kind = staged_role(proc, state, name) or browser_role(proc, name)
            if kind:
                if kind == "shim":
                    shims.add(pid)
                yield pid, kind
            else:
                children.append((pid, parent))
        except (FileNotFoundError, ProcessLookupError):
            continue
    for pid, parent in children:
        if parent not in shims:
            continue
        try:
            if kind := role(pid, state, name):
                yield pid, kind
        except (FileNotFoundError, ProcessLookupError):
            continue


def channel_busy(name, owner):
    # A terminal can outlive its shim. Its channel blocks deletion but
    # cannot authorize a signal.
    field = f"CHASM_CHANNEL={name}".encode()
    for proc in Path("/proc").glob("[0-9]*"):
        try:
            pid = int(proc.name)
            if pid == os.getpid() or proc.stat().st_uid != os.getuid():
                continue
            if field not in (proc / "environ").read_bytes().split(b"\0"):
                continue
            # The launcher that runs this cleanup waits for it to finish.
            if pid == os.getppid() == owner["pid"] and proc_stat(pid)[2] == owner["start"]:
                continue
            return True
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
    return False


class Cleanup:
    def __init__(self, dry):
        self.dry = dry
        self.remaining = 60

    def stop(self, state, name, kind, sig):
        pending = set()
        with ExitStack() as stack:
            for pid, found in list(processes(state, name)):
                if found != kind:
                    continue
                try:
                    # Pin the process before rechecking ownership. A PID reused
                    # during inspection cannot redirect the signal.
                    fd = os.pidfd_open(pid)
                    stack.callback(os.close, fd)
                    if role(pid, state, name) != kind:
                        continue
                    if self.dry:
                        print(f"would send {sig.name} to {pid} ({kind})")
                        continue
                    require(self.remaining > 0, "stopping after 60 signals")
                    self.remaining -= 1
                    signal.pidfd_send_signal(fd, sig)
                    print(f"{sig.name} {pid} ({kind})")
                    pending.add(fd)
                except (FileNotFoundError, ProcessLookupError):
                    continue
            # All processes in this role share one deadline.
            end = time.monotonic() + 5
            while pending and time.monotonic() < end:
                exited, _, _ = select.select(pending, [], [], max(0, end - time.monotonic()))
                pending.difference_update(exited)
            return bool(pending)

    def down(self, state, name, owner):
        # Pages end once the app is gone; a stuck one is stopped after it.
        for kind in ("app", "browser", "daemon", "agent", "shim"):
            if self.stop(state, name, kind, signal.SIGTERM):
                self.stop(state, name, kind, signal.SIGKILL)
        if self.dry:
            print(f"would remove {state}, {programs(name)} and {RUNTIME / name}")
            return
        require(not list(processes(state, name)), "processes remain, keeping fixture")
        # A launcher of its own may still be ending after the app has.
        end = time.monotonic() + 1
        while channel_busy(name, owner):
            require(time.monotonic() < end, "channel still in use, keeping fixture")
            time.sleep(0.05)
        with locked(RUNTIME):
            runtime = RUNTIME / name
            root = owner["root"]
            verify(state, name, missing=True, root=root)
            slot = clear_claim(root)
            if state.exists():
                write_owner(runtime, dict(owner, removing=True))
                shutil.rmtree(state)
            if programs(name).exists():
                shutil.rmtree(programs(name))
            # Keep the proof through every recursive deletion. Only an
            # owner-only directory can leave the published namespace.
            for entry in runtime.iterdir():
                if entry.name == "demo-owner":
                    continue
                if stat.S_ISDIR(entry.lstat().st_mode):
                    shutil.rmtree(entry)
                else:
                    entry.unlink()
            runtime.rename(slot)
            clear_claim(root)


@contextmanager
def locked(path, *, wait=True):
    fd = os.open(path, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | (0 if wait else fcntl.LOCK_NB))
        require(os.path.samestat(os.fstat(fd), path.stat()), "directory changed")
        yield
    finally:
        os.close(fd)


def read_owner(runtime):
    private(runtime)
    marker = runtime / "demo-owner"
    require(stat.S_ISREG(marker.lstat().st_mode), "invalid demo owner file")
    owner = json.loads(marker.read_text())
    require(isinstance(owner, dict) and isinstance(owner.get("fixture"), str)
            and isinstance(owner.get("pid"), int) and isinstance(owner.get("start"), int)
            and isinstance(owner.get("persistent"), bool), "invalid demo owner")
    return owner


def write_owner(runtime, owner):
    tmp = runtime / "demo-owner.tmp"
    tmp.write_text(json.dumps(owner))
    tmp.replace(runtime / "demo-owner")


def clear_claim(root=None, *, dry=False):
    # The registry lock serializes publication and retirement. A checkout
    # needs just one slot, even when the interrupted fixture is gone.
    root = root or str(ROOT)
    slot = RUNTIME / f".{channel(Path(root))}.claim"
    if slot.exists() or slot.is_symlink():
        private(slot)
        entries = list(slot.iterdir())
        if entries:
            require(entries == [slot / "demo-owner"]
                    and read_owner(slot)["root"] == root, "foreign demo claim")
        if dry:
            print(f"would remove {slot}")
        else:
            if entries:
                entries[0].unlink()
            slot.rmdir()
    return slot


def verify(state, name, *, missing=False, root=None):
    root = root or str(ROOT)
    require(state.is_absolute() and state.resolve() == state and name == channel(state),
            "fixture path does not match channel")
    owner = read_owner(RUNTIME / name)
    require(owner["root"] == root and owner["fixture"] == str(state),
            "foreign demo owner")
    if missing and not state.exists():
        return owner
    private(state)
    require(owner["inode"] == state.stat().st_ino, "fixture directory changed")
    if owner.get("removing"):
        require(missing, "interrupted teardown, use down")
        return owner
    marker = state / "bin/.channel"
    env = state / "demo.env"
    require(not marker.parent.is_symlink() and not marker.is_symlink()
            and not env.is_symlink(), "symlink in fixture metadata")
    if not env.exists() and not marker.exists() and missing:
        # A claim is published before its first files are staged.
        return owner
    require(marker.read_text() == name + "\n", "foreign staged binaries")
    if env.exists():
        lines = env.read_text().splitlines()
        require(any(f"scenario={s}" in lines for s in SCENARIOS) and
                [s for s in lines if s.startswith("channel=")] == [f"channel={name}"],
                "foreign demo.env")
    return owner


def prepare(state, persistent, pid):
    # fd 9 is held through staging and setup by the launcher. The daemon
    # and agents it starts never have it, or teardown couldn't lock.
    fcntl.flock(9, fcntl.LOCK_EX | fcntl.LOCK_NB)
    require(os.path.samestat(os.fstat(9), state.stat()), "fixture changed")
    private(state)
    require(not state.is_relative_to(Path.home().resolve()) and not state.is_relative_to(RUNTIME)
            and not any(c in str(state) for c in "\n\r:'"), "unsafe demo path")
    name = channel(state)
    runtime = RUNTIME / name
    owner = dict(root=str(ROOT), fixture=str(state), inode=state.stat().st_ino,
                 pid=pid, start=proc_stat(pid)[2], persistent=persistent)
    fresh = not any(state.iterdir())
    if fresh:
        for parent in state.parents:
            require(not (RUNTIME / channel(parent) / "demo-owner").exists(),
                    "nested demo fixture")
        require(not list(processes(state, name)), "channel in use")
        require(not runtime.exists() and not runtime.is_symlink(), "channel in use")
        # A published runtime always contains the proof needed to undo
        # even a setup interrupted before staging its first binary.
        staging = clear_claim()
        staging.mkdir(mode=0o700)
        try:
            # An unnamed file leaves no partial owner to trust after SIGKILL.
            fd = os.open(staging, os.O_TMPFILE | os.O_WRONLY, 0o600)
            with os.fdopen(fd, "w") as stream:
                json.dump(owner, stream)
                stream.flush()
                # Force linkat (follow /proc/self/fd) even on older Python.
                os.link(f"/proc/self/fd/{fd}", staging / "demo-owner", src_dir_fd=fd)
            staging.rename(runtime)
        except BaseException:
            clear_claim()
            raise
        marker = state / "bin/.channel"
        tmp = marker.with_suffix(".tmp")
        try:
            marker.parent.mkdir()
            with ExitStack() as rollback:
                rollback.callback(marker.parent.rmdir)
                with tmp.open("x") as stream:
                    rollback.callback(tmp.unlink)
                    stream.write(name + "\n")
                marker.hardlink_to(tmp)
                rollback.pop_all()
            tmp.unlink()
        except BaseException:
            if not any(state.iterdir()):
                runtime.rename(staging)
                clear_claim()
            raise
    else:
        previous = verify(state, name)
        require((state / "demo.env").is_file(), "incomplete fixture, use down")
        require(not any(k == "app" for _, k in processes(state, name)), "app already running")
        owner["persistent"] |= previous["persistent"]
        write_owner(runtime, owner)
    make_programs(name)
    print(name)


def stale(owner, state):
    if not state.exists() or owner.get("removing"):
        return True
    if owner["persistent"] and (state / "demo.env").exists():
        return False
    try:
        status, _, start = proc_stat(owner["pid"])
        return status == b"Z" or start != owner["start"]
    except (FileNotFoundError, ProcessLookupError):
        return True


def main(action, arg, *args):
    if action == "prepare":
        RUNTIME.mkdir(mode=0o700, exist_ok=True)
    elif action == "reap" and not RUNTIME.exists():
        return
    private(RUNTIME)
    if action == "reap":
        cleanup = Cleanup(arg == "true")
        with locked(RUNTIME):
            clear_claim(dry=cleanup.dry)
            reap_programs(cleanup.dry)
        leaving, keep = args
        departing = leaving and ROOT.is_relative_to(Path(leaving).resolve())
        for runtime in RUNTIME.glob("demo-*"):
            try:
                owner = read_owner(runtime)
                state = Path(owner["fixture"])
                # A routed demo whose checkout's mirror rroute removed.
                orphan = routed(state) and not Path(owner["root"]).exists()
                if owner["root"] != str(ROOT) and not orphan:
                    continue
                if state == Path(keep) and (state / "demo.env").exists() and not owner.get("removing"):
                    continue
            except (KeyError, ValueError, OSError):
                continue
            down(state, runtime.name, cleanup, reap=True, departing=departing or orphan,
                 root=owner["root"])
        return
    state = Path(arg)
    if action == "prepare":
        with locked(RUNTIME):
            prepare(state, args[0] == "true", int(args[1]))
    elif action == "verify":
        verify(state, args[0])
    elif action == "down":
        dry = args[0] == "true"
        # A routed setup that failed before claiming its fixture leaves
        # only the base directory.
        if not (routed(state) and not state.exists()
                and not (RUNTIME / channel(state)).exists()):
            down(state, channel(state), Cleanup(dry))
        remove_routed(state, dry)


def down(state, name, cleanup, *, reap=False, departing=False, root=None):
    with ExitStack() as stack:
        try:
            stack.enter_context(locked(RUNTIME / name, wait=False))
            if state.exists():
                stack.enter_context(locked(state, wait=False))
            owner = verify(state, name, missing=True, root=root)
            if reap and not departing and not stale(owner, state):
                return
        except (KeyError, ValueError, OSError):
            if reap:
                # An unproven or busy fixture is never a reaping candidate.
                return
            raise
        cleanup.down(state, name, owner)
    remove_routed(state, cleanup.dry)


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except (OSError, ValueError, KeyError) as error:
        sys.exit(f"demo-app: {error}")
