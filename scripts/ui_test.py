"""Batch tests without a live worker or demo. Run python3 scripts/ui_test.py."""

import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from unittest.mock import patch

import ui

# demo-app's own code, run with stand-ins for what a test can't have.
DEMO_TESTS = ui.SCRIPTS / "demo/test"


def bun():
    found = shutil.which("bun") or Path.home() / ".bun/bin/bun"
    return [str(found), "--no-env-file", "--config=/dev/null"]


def bun_path():
    """PATH for a demo-app whose HOME isn't the one that has Bun."""
    return f"{os.environ['PATH']}:{Path(bun()[0]).parent}"


class Batch(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.out = Path(tmp.name).resolve() / "unique"
        self.cases = {"01-example": "example"}

    def publish(self):
        folder = self.out / "01-example"
        folder.mkdir(parents=True)
        shot = folder / "first.png"
        shot.write_bytes(b"capture")
        ui.save(self.out / "worker.json", dict(
            id=self.out.name, ok=True,
            steps=[dict(step=label, seconds=1, ok=True) for label in ("up", "scan", "down")],
            cases={"01-example": {"first.png": ui.digest(shot)}}))
        return shot

    def test_inventory(self):
        shot = self.publish()
        ui.verify(self.out, self.cases)
        extra = shot.with_name("stale.png")
        extra.touch()
        with self.assertRaises(ui.Failure):
            ui.verify(self.out, self.cases)
        extra.unlink()
        shot.write_bytes(b"truncated")
        with self.assertRaises(ui.Failure):
            ui.verify(self.out, self.cases)
        shot.unlink()
        with self.assertRaises(FileNotFoundError):
            ui.verify(self.out, self.cases)

    @patch.dict(ui.os.environ, {"RROUTE": "0", "RROUTE_SIDE": ""})
    def test_failed_pull(self):
        with patch.object(ui, "command") as command, self.assertRaises(FileNotFoundError):
            ui.client(self.out, self.cases, [])
        command.assert_called_once()
        self.assertEqual(ui.os.environ["RROUTE"], "1")
        argv, _ = command.call_args.args
        self.assertEqual(argv[:6], ["scripts/route-check", "exec", "--exclude", "history",
                                   "--pull", f"{self.out}/"])
        self.assertNotIn("--replay-local", argv)
        self.assertFalse(json.loads((self.out / "results.json").read_text())["ok"])

    @patch.dict(ui.os.environ, {"RROUTE_SIDE": "remote"})
    def test_no_nested_route(self):
        with patch.object(ui, "command") as command, self.assertRaises(ui.Failure):
            ui.client(self.out, self.cases, [])
        command.assert_not_called()

    def test_deadline(self):
        with self.assertRaisesRegex(ui.Failure, "timed out"):
            ui.command(["sleep", "10"], 0.05)

    def test_interrupted_shot_stays_in_case(self):
        state = self.out / "state"
        state.mkdir(parents=True)
        demo = self.out.parent / "demo"
        demo.write_text(f"#!/bin/bash\nexec {shlex.join(bun())} "
                        f"{shlex.quote(str(DEMO_TESTS / 'shot.ts'))} \"$@\"\n")
        demo.chmod(0o700)
        with (patch.dict(os.environ, TMPDIR=str(self.out.parent)),
              patch.object(ui, "DEMO", demo),
              self.assertRaisesRegex(ui.Failure, f"exited {-signal.SIGKILL}$")):
            ui.UI(state, []).shot("test")
        self.assertEqual(len(list(self.out.glob("shot.*/shot.png"))), 1)
        self.assertEqual(list(state.iterdir()), [])

    def test_failed_identity_filter_rejects_partial_patterns(self):
        sessions = self.out / ".claude/projects/example"
        sessions.mkdir(parents=True)
        (sessions / "session.jsonl").write_text(json.dumps(
            dict(type="summary", summary="Synthetic session title")))
        tools = self.out / "bin"
        tools.mkdir()
        env = dict(os.environ, HOME=str(self.out), PATH=f"{tools}:{os.environ['PATH']}")

        def collect(**statuses):
            for name in ("id", "hostname", "getent"):
                tool = tools / name
                tool.write_text(f"#!/bin/sh\necho synthetic\nexit {statuses.get(name, 0)}\n")
                tool.chmod(0o700)
            return subprocess.run([*bun(), DEMO_TESTS / "needles.ts"], env=env,
                                  capture_output=True, timeout=30)

        # The home, the account, the machine, the title and, where id
        # gives it, the full name.
        self.assertIn(collect().stdout, (b"4\n", b"5\n"))
        failures = [dict(hostname=2)]
        failures.append(dict(id=2) if os.uname().sysname == "Darwin" else dict(getent=2))
        for statuses in failures:
            result = collect(**statuses)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, b"")

    @unittest.skipUnless(os.uname().sysname == "Darwin" and shutil.which("magick"),
                         "requires macOS Vision and ImageMagick")
    def test_shoot_scans_only_current_captures(self):
        root = self.out.parent
        # Stands in for the demo shoot starts: a fixture, ready at once,
        # that goes when taken down.
        demo = root / "demo"
        demo.write_text("""#!/bin/bash
command=$1
while [[ $1 != --state ]]; do shift; done
if [[ $command == down ]]; then rm -r "$2"; exit; fi
echo yard-portal >"$2/data"
touch "$2/demo.env"
echo "chasm-app: ready"
""")
        demo.chmod(0o755)
        stale = self.out / "nested" / "old.png"
        stale.parent.mkdir(parents=True)
        for name, label in (("control", "yard-portal project"), ("other", "demo project"),
                            ("blank", " ")):
            subprocess.run(["magick", "-size", "900x200", "xc:white", "-font", "Arial",
                            "-pointsize", "72", "-gravity", "center", "-annotate", "0",
                            label, root / f"{name}.png"], check=True)

        # Run shoot and Vision with synthetic frames and needles.
        def check(first, second, old, error=None, mode="shoot", scenes="overview,approval"):
            for name, image in (("overview.png", first), ("approval.png", second), (stale, old)):
                shutil.copyfile(root / f"{image}.png", root / name)
            result = subprocess.run([*bun(), DEMO_TESTS / "shoot.ts", demo, self.out, mode, scenes],
                                    cwd=root, capture_output=True, timeout=30)
            self.assertEqual(result.returncode == 0, error is None, result.stderr)
            if error:
                self.assertIn(error, result.stderr)

        shutil.copyfile(root / "blank.png", self.out / "history.png")
        check("control", "other", "blank")
        (self.out / "history.png").unlink()
        check("control", "other", "blank", b"OCR failed", "scan")
        check("other", "other", "control", b"OCR found none")
        check("control", "blank", "control", b"OCR failed")
        check("control", "other", "blank", b"duplicate scene", scenes="overview,overview")
        check("control", "other", "blank", b"no scenes", scenes=",")

    def test_scan_privacy(self):
        # Exercise the scanner with synthetic inputs on either platform.
        root = self.out.parent
        self.out.mkdir()
        data = self.out / "data"
        data.write_bytes(b"yard-portal\0clean")
        env = dict(os.environ, TMPDIR=str(root), PATTERN="-Synthetic.*", STATUS="0",
                   OCR="yard-portal", PATH=f"{root}:{os.environ['PATH']}")
        script = [*bun(), DEMO_TESTS / "scan.ts"]
        argv = [*script, self.out, self.out]

        def check(ok, **changes):
            result = subprocess.run(argv, env=dict(env, **changes), capture_output=True,
                                    timeout=30)
            self.assertNotIn(b"synthetic", (result.stdout + result.stderr).lower())
            self.assertEqual(result.returncode == 0, ok)
            self.assertEqual(b"scan: clean" in result.stdout, ok)

        check(True, OCR="yard-portal -syntheticX")
        check(False, OCR="yard-portal -SYNTHETIC.*")
        check(False, OCR="no control")
        check(False, STATUS="1")
        check(False, PATTERN="")
        data.write_bytes(b"yard-portal\0-synthetic.*")
        check(False)
        data.write_bytes(b"yard-portal")

        grep = root / "grep"
        grep.write_text("""#!/bin/bash
if [[ $1 == -ciF ]]; then
    [[ -z "${FAIL:-}" ]] || exit 2
    [[ $2 == -f && $3 == - ]] || exit 2
    [[ -p /dev/fd/4 ]] || exit 2
    cat >/dev/null
    touch "$TMPDIR/matching"
    sleep 10
fi
exec /usr/bin/grep "$@"
""")
        grep.chmod(0o700)
        check(False, FAIL="1")
        env["OCR"] = "yard-portal -SYNTHETIC.*"
        with patch.dict(os.environ, env), self.assertRaisesRegex(ui.Failure, "timed out"):
            ui.command([*script, "", self.out], 1, private=True)
        self.assertTrue((root / "matching").exists())
        for path in root.rglob("*"):
            if path.is_file():
                self.assertNotIn(b"-synthetic.*", path.read_bytes().lower())

    def demo_checkout(self):
        """A stand-in checkout with demo-app's code, whose guard, which
        `front --visible` runs first, says what a child is started with."""
        scripts = self.out / "checkout/scripts"
        scripts.mkdir(parents=True)
        shutil.copy(ui.DEMO, scripts)
        shutil.copytree(ui.SCRIPTS / "demo", scripts / "demo", ignore=shutil.ignore_patterns("node_modules"))
        guard = scripts / "agent-visible-guard"
        guard.write_text("""#!/bin/bash
ulimit -Sn
env | grep -c ^BUN_
perl -e 'print(($SIG{PIPE} // "") eq "IGNORE" ? "ignored" : "default", "\\n")'
""")
        guard.chmod(0o700)
        return scripts / "demo-app"

    def test_demo_starts_children_as_it_was_started(self):
        demo = self.demo_checkout()

        def check(*expected, shell="", **changes):
            result = subprocess.run(["bash", "-c", f'{shell}\nexec "$0" front --visible', demo],
                                    env=dict(os.environ, **changes), capture_output=True, text=True, timeout=20)
            self.assertEqual(result.stdout.split(), list(expected), result.stderr)
            self.assertEqual(result.returncode, 2)

        check("300", "0", "default", shell="ulimit -Sn 300")
        check("300", "0", "ignored", shell="ulimit -Sn 300; trap '' PIPE")
        for name, value in (("BUN_OPTIONS", "--print=1"), ("BUN_INSPECT", "1"),
                            ("BUN_INSPECT_PRELOAD", "/no/such/file"), ("BUN_JSC_bogus", "1")):
            check("300", "0", "default", shell="ulimit -Sn 300", **{name: value})

    def test_demo_help_from_odd_places(self):
        demo = self.demo_checkout()
        usage = (demo.parent / "demo/usage.txt").read_text()
        link = self.out / "link"
        link.symlink_to(demo)
        folder = self.out / "folder"
        folder.symlink_to(demo.parent)
        gone = self.out / "gone"
        for start in (link, folder / "demo-app", demo):
            gone.mkdir()
            result = subprocess.run(["bash", "-c", 'cd "$1"; rmdir "$1"; exec "$0" --help', start, gone],
                                    capture_output=True, text=True, timeout=20)
            self.assertEqual((result.returncode, result.stdout), (0, usage), result.stderr)

    @unittest.skipUnless(os.uname().sysname == "Darwin", "demos route from macOS")
    def test_demo_never_leaves_its_worker_for_this_machine(self):
        demo = self.demo_checkout()
        for name in ("route-check", "routed.py"):
            shutil.copy(ui.SCRIPTS / name, demo.parent)
        subprocess.run(["git", "init", "-q", demo.parent.parent], check=True)
        tools = self.out / "tools"
        tools.mkdir()
        calls, answers = self.out / "calls", self.out / "answers"
        # Each line of answers is what one rroute call says before it exits
        # 125, or a status to exit with. A build ends the demo.
        for name, script in (
            ("cargo", 'echo "cargo $*" >>"$CALLS"\nexit 97\n'),
            ("ssh", 'echo "hostname $2"\n'),
            ("rroute", """echo "$*" >>"$CALLS"
answer=$(sed -n "$(grep -c . "$CALLS")p" "$ANSWERS")
case $answer in [0-9]*) exit "$answer" ;; esac
echo "rroute: $answer" >&2
exit 125
"""),
        ):
            (tools / name).write_text(f"#!/bin/bash\n{script}")
            (tools / name).chmod(0o700)
        base = {name: value for name, value in os.environ.items()
                if name not in ("RROUTE", "RROUTE_SIDE", "RROUTE_HOST")}
        base.update(HOME=str(self.out), PATH=f"{tools}:{bun_path()}", CALLS=str(calls), ANSWERS=str(answers),
                    DEMO_DATA_ROOT=str(self.out / "data"), RROUTE_CLIENT_STATE=str(self.out / "client"),
                    RROUTE_WAKE_RELAY="", CHASM_ROUTE_TICK_S="0.05")
        state = self.out / "state"

        def up(*args, said=(), **env):
            calls.write_text("")
            answers.write_text("".join(f"{line}\n" for line in said))
            result = subprocess.run([demo, "up", "--control", "--state", state, *args], env=base | env,
                                    capture_output=True, text=True, timeout=30)
            return result, calls.read_text().splitlines()

        worker = {"RROUTE_HOST": "worker"}
        off = ["1", '"worker" is unreachable']
        for args, env in (((), {}), (("--remote",), {}), ((), {"RROUTE": "1"})):
            result, called = up(*args, said=off, **worker, **env)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertEqual(called, ["machine status", "machine wake"])
            self.assertRegex(result.stderr.splitlines()[-1],
                             "NOT STARTED: .*: worker is unreachable\\. Nothing ran on this Mac; --local ")
            self.assertFalse(state.exists())
        # Errors other than a worker that is off, and a lost configuration.
        result, _ = up(said=["ssh: Permission denied"], **worker)
        self.assertRegex(result.stderr.splitlines()[-1], "NOT STARTED: .*: ssh: Permission denied\\. ")
        (self.out / "client").mkdir()
        (self.out / "client/wake-1").touch()
        result, called = up()
        self.assertRegex(result.stderr.splitlines()[-1], "NOT STARTED: .*has used a Linux worker")
        self.assertEqual((result.returncode, called), (1, []))
        shutil.rmtree(self.out / "client")

        # A demo of this machine: asked for, or without a worker.
        for args, env in ((("--local",), worker), (("--foreground",), worker), ((), worker | {"RROUTE": "0"}),
                          ((), {}), (("--remote",), {}), ((), {"RROUTE_HOST": ""})):
            result, called = up(*args, **env)
            self.assertEqual(result.returncode, 97, result.stderr)
            self.assertRegex("\n".join(called), "^cargo build")
            self.assertFalse(state.exists())
        result, called = up(RROUTE="1")
        self.assertIn("no Linux worker is configured", result.stderr)
        self.assertEqual((result.returncode, called), (1, []))
        state.mkdir()
        (state / "demo.env").touch()
        result, called = up(**worker)
        self.assertRegex("\n".join(called), "^cargo build")
        shutil.rmtree(state)

        busy = "worker failed: no free command slot: slot wait expired"
        result, called = up(said=["0", busy, busy, "0"], **worker)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("worker is still busy", result.stderr)
        self.assertEqual([call.split()[0] for call in called], ["machine", "exec", "exec", "exec"])
        # A set-up handle whose worker has gone.
        result, called = up(said=['"worker" is unreachable'], **worker)
        self.assertEqual((result.returncode, len(called)), (125, 1))
        self.assertRegex(result.stderr, "can't be reached: .*nothing ran on this machine\\. --local with another")
        self.assertNotIn("RROUTE=0", result.stderr)

    @unittest.skipUnless(os.uname().sysname == "Darwin", "demos route from macOS")
    def test_routed_control_uses_direct_ssh_with_keepalive_and_wake(self):
        demo = self.demo_checkout()
        for name in ("route-check", "routed.py"):
            shutil.copy(ui.SCRIPTS / name, demo.parent)
        checkout = demo.parent.parent
        tools = self.out / "tools"
        tools.mkdir()
        calls, ssh_status, rroute_answers = self.out / "calls", self.out / "ssh-status", self.out / "rroute-answers"
        (tools / "ssh").write_text("""#!/bin/bash
if [[ "$1" == -G ]]; then echo "hostname $2"; exit 0; fi
echo "ssh $*" >>"$CALLS"
exit "$(cat "$SSH_STATUS")"
""")
        (tools / "rroute").write_text("""#!/bin/bash
echo "rroute $*" >>"$CALLS"
n=$(grep -c '^rroute ' "$CALLS")
answer=$(sed -n "${n}p" "$ANSWERS")
case $answer in '' | [0-9]*) exit "${answer:-0}" ;; esac
echo "rroute: $answer" >&2
exit 125
""")
        for name in ("ssh", "rroute"):
            (tools / name).chmod(0o700)
        base = {k: v for k, v in os.environ.items() if k not in ("RROUTE", "RROUTE_SIDE", "RROUTE_HOST")}
        base.update(
            HOME=str(self.out), PATH=f"{tools}:{bun_path()}", CALLS=str(calls),
            SSH_STATUS=str(ssh_status), ANSWERS=str(rroute_answers),
            RROUTE_WAKE_RELAY="", RROUTE_CLIENT_STATE=str(self.out / "client"),
        )
        state = self.out / "state"
        state.mkdir()
        fixture = "/tmp/chasm-routed-0123456789abcdef/fixture"
        handle = state / "routed.env"

        def write_handle(touched):
            handle.write_text(f"host=worker\nfixture={fixture}\nroot={checkout}\nmirror=/remote/mirror\ntouched={touched}\n")

        def run_ctl(*args, ssh_rc=0, answers=()):
            calls.write_text("")
            ssh_status.write_text(f"{ssh_rc}\n")
            rroute_answers.write_text("".join(f"{a}\n" for a in answers))
            result = subprocess.run([demo, *args, "--state", state], env=base, capture_output=True, text=True, timeout=30)
            return result, calls.read_text().splitlines()

        # Fresh handle: control calls go straight over SSH, never touching rroute.
        now_ms = int(time.time() * 1000)
        write_handle(now_ms)
        result, called = run_ctl("front")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(called), 1)
        self.assertTrue(called[0].startswith("ssh ") and "/remote/mirror" in called[0], called)

        # Stale handle (>= 10 min): routes through rroute to refresh idle activity and updates touched.
        write_handle(now_ms - 11 * 60 * 1000)
        result, called = run_ctl("front", answers=["0"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(called), 1)
        self.assertTrue(called[0].startswith("rroute exec "), called)
        self.assertGreater(int(dict(line.split("=", 1) for line in handle.read_text().splitlines())["touched"]), now_ms - 60_000)

        # Asleep worker (SSH exits 255): wakes via gate-status and retries via rroute.
        write_handle(now_ms)
        result, called = run_ctl("front", ssh_rc=255, answers=["1", "0", "0"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([c.split()[0] for c in called], ["ssh", "rroute", "rroute", "rroute"])
        self.assertIn("machine wake", called[2])
        self.assertTrue(called[3].startswith("rroute exec "), called)

        # Unreachable worker (SSH exits 255 and wake fails): fails clearly.
        write_handle(now_ms)
        result, called = run_ctl("front", ssh_rc=255, answers=["1", '"worker" is unreachable'])
        self.assertEqual(result.returncode, 1)
        self.assertIn("cannot reach worker: worker is unreachable", result.stderr)

    @unittest.skipUnless(os.uname().sysname == "Darwin", "Linux has demo_linux.py for it")
    def test_demo_reap_passes_odd_leftovers(self):
        demo = self.demo_checkout()
        data = self.out / "data"
        env = dict(os.environ, HOME=str(self.out), PATH=bun_path(), DEMO_DATA_ROOT=str(data))
        env.pop("RROUTE", None)
        env.pop("RROUTE_SIDE", None)
        for name, owner in (
            ("unreadable", None),
            ("below-a-file", "root=/etc/passwd/x\nfixture=/etc/passwd/y\n"),
            ("too-long", f"root={self.out}\nfixture=/tmp/{'a' * 300}\n"),
            ("last", "root=/no/such/checkout\n"),
        ):
            pointer = data / f"demo-test-{name}/demo-owner"
            pointer.parent.mkdir(parents=True)
            pointer.write_text(owner or "")
            if owner is None:
                pointer.chmod(0)

        def reap(*args, **options):
            return subprocess.run([demo, "reap", *args], env=env, capture_output=True, text=True, timeout=30, **options)

        # A copy that is no checkout can't tell what is left over.
        result = reap("--dry-run")
        self.assertEqual((result.returncode, result.stdout), (0, ""), result.stderr)
        self.assertIn("reaping nothing", result.stderr)
        subprocess.run(["git", "init", "-q", self.out / "checkout"], check=True, env=env)
        result = reap("--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        mine = [line for line in result.stdout.splitlines() if "demo-test-" in line and line.startswith("reaping")]
        self.assertEqual([line.split(":")[0].removeprefix("reaping demo-test-") for line in mine],
                         ["below-a-file", "last", "too-long"])

    @unittest.skipUnless(os.uname().sysname == "Darwin", "Linux has demo_linux.py for it")
    def test_demo_of_given_binaries_reaps_nothing(self):
        demo = self.demo_checkout()
        checkout = self.out / "checkout"
        data = self.out / "data"
        leftover = data / "demo-test-leftover"
        leftover.mkdir(parents=True)
        # The test may run where there are channels of others, which nothing
        # here may name: a stand-in for ps shows no processes.
        tools = self.out / "bin"
        tools.mkdir()
        (tools / "ps").write_text("#!/bin/sh\nexit 0\n")
        (tools / "ps").chmod(0o700)
        env = dict(os.environ, HOME=str(self.out), PATH=f"{tools}:{bun_path()}", DEMO_DATA_ROOT=str(data))
        subprocess.run(["git", "init", "-q", checkout], check=True, env=env)
        (leftover / "demo-owner").write_text("root=/no/such/checkout\n")
        given = self.out / "given"
        given.mkdir()

        def up(*args):
            return subprocess.run([demo, "up", "--headless", "--state", self.out / "state", *args],
                                  env=env, capture_output=True, text=True, timeout=30)

        result = up("--local", "--binaries", given)
        self.assertEqual((result.returncode, result.stdout), (1, ""), result.stderr)
        self.assertIn("no chasmd in", result.stderr)
        self.assertTrue(leftover.exists())
        # Only `up` starts any.
        down = subprocess.run([demo, "down", "--state", self.out / "state", "--binaries", given], env=env,
                              capture_output=True, timeout=30)
        self.assertEqual(down.returncode, 2)

    @unittest.skipUnless(os.uname().sysname == "Darwin", "Linux has demo_linux.py for it")
    def test_demo_teardown_outlives_its_terminal(self):
        self.out.mkdir()
        channel = f"demo-test-{os.getpid()}"
        with tempfile.TemporaryDirectory(dir="/private/tmp") as tmp:
            folder = Path(tmp) / channel
            folder.mkdir()
            daemon = folder / "chasmd"
            shutil.copy(bun()[0], daemon)
            data = self.out / channel
            fixture = self.out / "fixture"
            env = dict(os.environ, DEMO_DATA_ROOT=str(self.out), CHASM_CHANNEL=channel)
            for closed in ("stdout", "both"):
                data.mkdir()
                fixture.mkdir()
                with (subprocess.Popen([daemon, "-e", "setInterval(() => {}, 1000)", f"/chasm/{channel}/"]) as process,
                      open("/dev/null") as unwritable):
                    try:
                        result = subprocess.run([*bun(), DEMO_TESTS / "teardown.ts", fixture], env=env, timeout=30,
                                                stdout=unwritable, stderr=unwritable if closed == "both" else None)
                        self.assertEqual(result.returncode, 0)
                        self.assertEqual(process.wait(5), -signal.SIGTERM)
                    finally:
                        process.kill()
                self.assertFalse(data.exists() or fixture.exists())

    @unittest.skipUnless(os.uname().sysname == "Darwin", "Linux has demo_linux.py for it")
    def test_demo_dry_down_fails_unwritten(self):
        demo = self.demo_checkout()
        fixture = self.out / "fixture"
        fixture.mkdir()
        (fixture / "demo.env").write_text(f"channel=demo-test-{os.getpid()}\n")
        env = dict(os.environ, DEMO_DATA_ROOT=str(self.out / "data"))
        with open("/dev/null") as unwritable:
            for stdout, status in ((subprocess.DEVNULL, 0), (unwritable, 1)):
                result = subprocess.run([demo, "down", "--dry-run", "--state", fixture], env=env, stdout=stdout, timeout=30)
                self.assertEqual(result.returncode, status)
        self.assertTrue(fixture.exists())

    @unittest.skipIf(os.geteuid() == 0, "root enters any directory")
    def test_demo_refuses_a_directory_it_cannot_enter(self):
        self.out.mkdir()
        shut = self.out / "shut"
        shut.mkdir(mode=0)
        result = subprocess.run([ui.DEMO, "reap", "--dry-run", "--leaving", shut],
                                capture_output=True, text=True, timeout=20)
        self.assertEqual((result.returncode, result.stdout, result.stderr),
                         (1, "", f"demo-app: cd: {shut}: Permission denied\n"))

    def demo_needles(self, home, *lines):
        """How many strings the scan looks for in `home`, whose only session
        holds `lines`, or None if it fails."""
        session = home / ".claude/projects/example/session.jsonl"
        if lines:
            session.parent.mkdir(parents=True, exist_ok=True)
            session.write_text("\n".join(lines))
        result = subprocess.run([*bun(), DEMO_TESTS / "needles.ts"], env=dict(os.environ, HOME=str(home)),
                                capture_output=True, text=True, timeout=20)
        self.assertNotIn("Synthetic", result.stdout + result.stderr)
        self.assertNotIn(str(home), result.stdout + result.stderr)
        return int(result.stdout) if result.returncode == 0 else None

    def test_scan_collects_every_title(self):
        self.out.mkdir()
        title = json.dumps(dict(type="summary", summary="Synthetic session title"))
        least = self.demo_needles(self.out)
        for lines in (
            [title],
            [title.replace("}", ', "a": NaN, "b": [Infinity, -Infinity], "c": "NaN"}')],
            ['{"type": "summary", "summary": {}}', '{"type": "summary", "summary": []}', title],
            ["{}\r", "", "NaNNaN", '{"type": "summary", "summary": -NaN}', title + "\r"],
            ["{}"] * 40 + [title],
            [json.dumps("x" * 3_000_000), title],
        ):
            self.assertEqual(self.demo_needles(self.out, *lines), least + 1, lines[0][:80])
        self.assertEqual(self.demo_needles(self.out, *["{}"] * 41, title), least)
        # A tail past what a string can hold isn't read.
        session = self.out / ".claude/projects/example/session.jsonl"
        self.demo_needles(self.out, *[title] * 50)
        os.truncate(session, 5 << 30)
        self.assertEqual(self.demo_needles(self.out), least + 1)
        session.chmod(0)
        self.assertEqual(self.demo_needles(self.out), least)
        (self.out / ".claude").chmod(0)
        try:
            self.assertIsNone(self.demo_needles(self.out))
        finally:
            (self.out / ".claude").chmod(0o700)

    def test_scan_counts_bytes(self):
        self.out.mkdir()
        tools = self.out / "bin"
        tools.mkdir()
        counts = []
        for name in ("ab", "\u65e5\u672c"):
            for tool in ("id", "getent"):
                (tools / tool).write_text(f"#!/bin/sh\necho '{name}'\n")
                (tools / tool).chmod(0o700)
            with patch.dict(os.environ, PATH=f"{tools}:{os.environ['PATH']}"):
                counts.append(self.demo_needles(self.out))
        self.assertGreater(counts[1], counts[0])

    def test_scan_shots_takes_a_story(self):
        # Stands in for Swift, reading a name only the stories have.
        self.out.mkdir()
        swift = self.out / "xcrun"
        swift.write_text(f"#!/bin/sh\nif [ $1 = --find ]; then echo '{swift}'; else echo 'question card'; fi\n")
        swift.chmod(0o700)
        env = dict(os.environ, HOME=str(self.out), PATH=f"{self.out}:{bun_path()}")
        for story, ok in ((["--scenario", "agents", "--story", "one"], True), ([], False)):
            # The machine's own names aren't in the text.
            result = subprocess.run([ui.DEMO, "scan-shots", *story, self.out], env=env,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=20)
            self.assertEqual("scan: clean" in result.stdout, ok)
            self.assertEqual(result.returncode == 0, ok)

    def test_duplicate_shot(self):
        case = ui.UI(self.out, [])
        case.shots["history.png"] = "first"
        with patch.object(ui, "command") as command, self.assertRaises(ui.Failure):
            case.shot("history")
        command.assert_not_called()

    def test_target_bounds(self):
        case = ui.UI(self.out, [])
        with patch.object(ui, "command", return_value="x=1 y=2.5 width=30 height=40") as command:
            self.assertEqual(case.wait_id("browser-page"), ui.Bounds(1, 2.5, 30, 40))
        self.assertEqual(command.call_args.args[0][1:], ["wait-id", "--state", self.out,
                                                         "browser-page"])
        for reply in ("", "x=1 y=2 width=3", "x=1 y=2 width=3 height=tall",
                      "x=1 y=2 width=3 height=4 extra", "x=1 x=2 y=2 width=3 height=4",
                      "x=nan y=2 width=3 height=4", "x=1 y=2 width=0 height=4"):
            with (patch.object(ui, "command", return_value=reply),
                  self.assertRaisesRegex(ui.Failure, "malformed")):
                case.wait_id("browser-page")

    def test_demo_options(self):
        case = ui.UI(self.out, [])
        with patch.object(ui, "command", return_value="") as command:
            case.demo("scroll", 10, 20, "--", 0, -900)
            case.demo("browser", "http://127.0.0.1:1/", "id", "down")
        self.assertEqual(command.call_args_list[0].args[0][-5:], ["10", "20", "--", "0", "-900"])
        for action, args in (("scroll", ("--state", "/elsewhere")), ("keys", ("--",)),
                             ("front", ("--",)), ("up", ())):
            with (patch.object(ui, "command") as command,
                  self.assertRaisesRegex(ui.Failure, "unsupported")):
                case.demo(action, *args)
            command.assert_not_called()

    @unittest.skipUnless(shutil.which("magick"), "needs ImageMagick")
    def test_shot_until(self):
        self.out.mkdir(parents=True)
        case = ui.UI(self.out / "state", [])
        path = self.out / "page.png"
        colours = iter(["red", "red", "blue"])

        def capture(args, *_, **__):
            subprocess.run(["magick", "-size", "4x2", f"xc:{next(colours)}", "-fill", "lime",
                            "-draw", "point 2,1", args[-1]], check=True)
            return f"{args[-1]} 2720x1720"

        def blue(image):
            return ui.near(image.at(0, 0), (0, 0, 255))

        with patch.object(ui, "command", side_effect=capture) as command:
            # Each capture starts ImageMagick, which a loaded machine makes slow.
            image = case.shot("page", until=blue, timeout=60)
        self.assertEqual(command.call_count, 3)
        self.assertEqual((image.width, image.height, image.pixel(2, 1)), (4, 2, (0, 255, 0)))
        self.assertEqual(case.shots["page.png"], ui.digest(path))
        with self.assertRaisesRegex(ui.Failure, "outside"):
            image.at(2, 0)
        colours = iter(["red"] * 100)
        with (patch.object(ui, "command", side_effect=capture),
              self.assertRaisesRegex(ui.Failure, "never showed")):
            case.shot("other", until=blue, timeout=0.3)
        self.assertNotIn("other.png", case.shots)

    def test_page_processes(self):
        import demo_linux

        name = "demo-0123456789abcdef01234567"
        private = f"XDG_RUNTIME_DIR={demo_linux.RUNTIME / name}/chasm-webkit-41-0"
        procs = self.out / "proc"

        def role(exe, *env):
            proc = procs / str(len(list(procs.glob("*"))) if procs.exists() else 0)
            proc.mkdir(parents=True)
            (proc / "exe").symlink_to(exe)
            (proc / "environ").write_bytes(b"\0".join(v.encode() for v in env) + b"\0")
            return demo_linux.browser_role(proc, name)

        for exe in ("/usr/lib/webkit2gtk-4.1/WebKitWebProcess", "/usr/bin/bwrap",
                    "/usr/bin/broadwayd", "/build/out/chasm-webkit"):
            self.assertEqual(role(exe, "HOME=/x", private), "browser")
        self.assertIsNone(role("/usr/bin/python3", private))
        for env in (private + "/nested", private + "x", private.replace(name, name + "0"),
                    private.replace("chasm-webkit-41-0", "chasm-webkit-other")):
            self.assertIsNone(role("/usr/bin/bwrap", env))

    def test_disconnect_recovery(self):
        runs = self.out.parent
        old = self.publish()
        unrelated = runs / "tmp-other"
        unrelated.mkdir()
        abandoned = runs / ".staging"
        abandoned.mkdir(mode=0o700)
        (abandoned / "private.png").touch()
        steps = []
        with self.assertRaisesRegex(ui.Failure, "cancel"):
            with ui.staging(runs, steps) as stage:
                self.assertEqual(list(stage.iterdir()), [])
                (stage / "new.png").touch()
                raise ui.Failure("cancel")
        self.assertTrue(steps[0]["ok"])
        self.assertEqual(steps[0]["step"], "recover interrupted staging")
        self.assertFalse(abandoned.exists())
        self.assertTrue(old.exists())
        self.assertTrue(unrelated.exists())

    def test_refuse_redirected_stage(self):
        shot = self.publish()
        stage = self.out.parent / ".staging"
        for target in (self.out, self.out / "missing"):
            stage.symlink_to(target)
            steps = []
            with self.assertRaisesRegex(ValueError, "private directory"):
                with ui.staging(self.out.parent, steps):
                    self.fail("entered redirected staging")
            self.assertFalse(steps[0]["ok"])
            stage.unlink()
        self.assertTrue(shot.exists())

    def worker(self, out):
        with (patch.dict(ui.os.environ, RROUTE_SIDE="remote"),
              patch.object(ui.sys, "platform", "linux"),
              patch.object(ui.sys, "path", ui.sys.path.copy()),
              patch.object(ui.signal, "signal"),
              patch.object(ui, "SCRATCH", self.out.parent / "scratch"),
              patch.object(ui, "command")):
            ui.worker(out, self.cases)

    def test_worker_refuses_redirected_parent(self):
        link = self.out.parent / "link"
        link.symlink_to(self.out.parent)
        with self.assertRaisesRegex(ui.Failure, "redirected UI runs"):
            self.worker(link / "unique")
        self.assertFalse(self.out.exists())

    def test_worker_accepts_linked_target_of_its_own(self):
        root = self.out.parent.resolve()
        cache = root / "cache"
        cache.mkdir(mode=0o755)
        checkout = root / "checkout"
        checkout.mkdir()
        target = checkout / "target"
        runs = target / "ui-runs"
        target.symlink_to(cache)
        ui.refuse_redirected(runs)
        with patch.object(ui, "capture_cases"):
            self.worker(runs / "unique")
        self.assertTrue((cache / "ui-runs" / "unique" / "worker.json").exists())

        def refused(path):
            with self.assertRaisesRegex(ui.Failure, "redirected UI runs"):
                ui.refuse_redirected(path)

        # A directory others can write to, or that another user owns.
        cache.chmod(0o777)
        refused(runs)
        cache.chmod(0o755)
        with patch.object(ui.os, "getuid", return_value=os.getuid() + 1):
            refused(runs)
        # The runs themselves led elsewhere, inside a linked target too.
        (cache / "ui-runs").rename(cache / "other")
        runs.symlink_to(cache / "other")
        refused(runs)
        runs.unlink()
        # A link above the target, and one that leads nowhere.
        (root / "alias").symlink_to(checkout)
        refused(root / "alias" / "target" / "ui-runs")
        target.unlink()
        target.symlink_to(root / "missing")
        refused(runs)

    def test_failed_recovery_preserves_state_and_blocks_capture(self):
        checkout = ui.hashlib.sha256(ui.os.fsencode(Path.cwd())).hexdigest()
        root = self.out.parent / "scratch"
        root.mkdir(mode=0o700)
        (root / checkout).mkdir(mode=0o700)
        state = root / checkout / "run-stale" / "state"
        state.mkdir(parents=True)
        with (patch.object(ui, "teardown", side_effect=ui.Failure("busy")) as down,
              patch.object(ui, "capture_cases") as capture,
              self.assertRaisesRegex(ui.Failure, "busy")):
            self.worker(self.out)
        down.assert_called_once_with(state, partial=True)
        capture.assert_not_called()
        self.assertTrue(state.exists())
        report = json.loads((self.out / "worker.json").read_text())
        self.assertFalse(report["ok"])
        self.assertFalse(report["steps"][-1]["ok"])

    def test_publish(self):
        def capture(checkout, cases, stage, report):
            (stage / "test.png").touch()

        with patch.object(ui, "capture_cases", capture):
            self.worker(self.out)
        self.assertTrue((self.out / "test.png").exists())
        self.assertTrue(json.loads((self.out / "worker.json").read_text())["ok"])
        self.assertFalse((self.out.parent / ".staging").exists())

    def test_failed_publication(self):
        with (patch.object(ui, "capture_cases"),
              patch.object(Path, "rename", side_effect=OSError("rename failed")),
              self.assertRaisesRegex(OSError, "rename failed")):
            self.worker(self.out)
        report = json.loads((self.out / "worker.json").read_text())
        self.assertFalse(report["ok"])
        self.assertEqual(report["failure"], "publish")
        self.assertFalse((self.out.parent / ".staging").exists())

    def test_repeated_cases_have_distinct_states_and_stop_on_failure(self):
        cases = {f"{i:02}-example": "example" for i in range(1, 4)}
        steps = []
        report = dict(steps=steps, cases={})
        states = set()

        def exercise(case, module):
            self.assertTrue(case.state.is_dir())
            states.add(case.state)
            case.state.rmdir()
            if len(states) == 2:
                raise ui.Failure("scenario failed")
            shot = case.state.parent / "test.png"
            shot.touch()
            case.shots[shot.name] = ui.digest(shot)

        self.out.mkdir()
        with patch.object(ui, "exercise", exercise), ui.staging(self.out.parent, steps) as stage:
            with self.assertRaisesRegex(ui.Failure, "scenario failed"):
                ui.capture_cases(self.out, cases, stage, report)
        self.assertEqual(len(states), 2)
        self.assertEqual(list(report["cases"]), ["01-example"])
        self.assertEqual([step["ok"] for step in steps], [True, False])
        self.assertFalse(stage.exists())
        self.assertEqual(list(self.out.iterdir()), [])

    @patch.dict(ui.os.environ, {"RROUTE": "auto", "RROUTE_SIDE": ""})
    def test_prelaunch_failure(self):
        with patch.object(ui, "command", side_effect=ui.Failure("no host")) as command:
            with self.assertRaisesRegex(ui.Failure, "no host"):
                ui.client(self.out, self.cases, [])
        command.assert_called_once()
        self.assertEqual(ui.os.environ["RROUTE"], "1")
        self.assertFalse(json.loads((self.out / "results.json").read_text())["ok"])


if __name__ == "__main__":
    unittest.main()
