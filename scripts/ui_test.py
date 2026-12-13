"""Batch tests without a live worker or demo. Run python3 scripts/ui_test.py."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import ui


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
        demo.write_text(ui.DEMO.read_text().replace("png_size() {", """
load() { :; }
control() {
    case "$1" in
        info) echo scale=2 ;;
        capture*) touch "${1#capture }"; sleep 10 ;;
    esac
}
png_size() {
"""))
        demo.chmod(0o700)
        command = ui.command

        def short(argv, timeout, **kwargs):
            return command(argv, 0.5, **kwargs)

        with (patch.dict(os.environ, TMPDIR=str(self.out.parent)),
              patch.object(ui, "DEMO", demo), patch.object(ui, "command", short),
              self.assertRaisesRegex(ui.Failure, "timed out")):
            ui.UI(state, []).shot("test")
        self.assertEqual(len(list(self.out.glob("shot.*/shot.png"))), 1)
        self.assertEqual(list(state.iterdir()), [])

    def test_failed_identity_filter_rejects_partial_patterns(self):
        sessions = self.out / ".claude/projects/example"
        sessions.mkdir(parents=True)
        (sessions / "session.jsonl").write_text(json.dumps(
            dict(type="summary", summary="Synthetic session title")))
        source = ui.DEMO.read_text()
        collect = source[source.index("needles() {"):source.index("# Recognizes the text")]
        code = """set -euo pipefail
linux=false
id() { echo synthetic; }
hostname() { echo synthetic; }
awk() { cat >/dev/null; return 2; }
""" + collect + "needles | cat >/dev/null || exit 1"
        result = subprocess.run(["bash", "-c", code], env=dict(os.environ, HOME=str(self.out)),
                                capture_output=True, timeout=5)
        self.assertEqual(result.returncode, 1)

    @unittest.skipUnless(os.uname().sysname == "Darwin" and shutil.which("magick"),
                         "requires macOS Vision and ImageMagick")
    def test_shoot_scans_only_current_captures(self):
        root = self.out.parent
        state = root / "state"
        state.mkdir()
        (state / "data").write_text("lumen")
        stale = self.out / "nested" / "old.png"
        stale.parent.mkdir(parents=True)
        for name, label in (("control", "lumen project"), ("other", "demo project"),
                            ("blank", " ")):
            subprocess.run(["magick", "-size", "900x200", "xc:white", "-font", "Arial",
                            "-pointsize", "72", "-gravity", "center", "-annotate", "0",
                            label, root / f"{name}.png"], check=True)

        # Run shoot's capture loop and Vision with synthetic frames and needles.
        source = ui.DEMO.read_text()
        scanner = source[source.index("ocr() {"):source.index("# shoot's exit")]
        start = source.index("    scenes=${scenes:-")
        selection = source[start:source.index("    mkdir", start)]
        start = source.index('    for capture in "${captures[@]}"')
        loop = source[start:source.index("\n    exit\n", start)]
        script = """set -euo pipefail
state=$1; out=$2; scenes=$4; size=900x200; scale=1
die() { echo "$*" >&2; exit 1; }
check_scene() { :; }
needles() { echo syntheticsecret; }
scene() { :; }
undo_scene() { :; }
sleep() { :; }
control() { cp "$s.png" "${1#capture }"; }
""" + scanner + 'if [[ $3 == batch ]]; then scan "" "$out"; exit; fi\n' + selection + loop

        def check(first, second, old, error=None, mode="shoot", scenes="overview,approval"):
            for name, image in (("overview.png", first), ("approval.png", second), (stale, old)):
                shutil.copyfile(root / f"{image}.png", root / name)
            result = subprocess.run(["/bin/bash", "-c", script, "test", state, self.out, mode, scenes],
                                    cwd=root, capture_output=True, timeout=30)
            self.assertEqual(result.returncode == 0, error is None, result.stderr)
            if error:
                self.assertIn(error, result.stderr)

        shutil.copyfile(root / "blank.png", self.out / "history.png")
        check("control", "other", "blank")
        (self.out / "history.png").unlink()
        check("control", "other", "blank", b"OCR failed", "batch")
        check("other", "other", "control", b"OCR found none")
        check("control", "blank", "control", b"OCR failed")
        check("control", "other", "blank", b"duplicate scene", scenes="overview,overview")
        check("control", "other", "blank", b"no scenes", scenes=",")

    def test_scan_privacy(self):
        # Exercise the scanner with synthetic inputs on either platform.
        root = self.out.parent
        self.out.mkdir()
        data = self.out / "data"
        data.write_bytes(b"lumen\0clean")
        source = ui.DEMO.read_text()
        scan = source[source.index("scan() ("):].split("\n)\n", 1)[0]
        script = root / "scan"
        script.write_text("""set -euo pipefail
die() { echo "$*" >&2; exit 1; }
needles() { printf '%s\\n' '  ' "$PATTERN"; return "$STATUS"; }
ocr() { printf '%100000s\\n%s\\n' "" "$OCR"; }
""" + scan + '\n)\nscan "$1" "$2"\n')
        env = dict(os.environ, TMPDIR=str(root), PATTERN="-Synthetic.*", STATUS="0",
                   OCR="lumen", PATH=f"{root}:{os.environ['PATH']}")
        argv = ["bash", script, self.out, self.out]

        def check(ok, **changes):
            result = subprocess.run(argv, env=dict(env, **changes), capture_output=True,
                                    timeout=5)
            self.assertNotIn(b"synthetic", (result.stdout + result.stderr).lower())
            self.assertEqual(result.returncode == 0, ok)
            self.assertEqual(b"scan: clean" in result.stdout, ok)

        check(True, OCR="lumen -syntheticX")
        check(False, OCR="lumen -SYNTHETIC.*")
        check(False, OCR="no control")
        check(False, STATUS="1")
        check(False, PATTERN="")
        data.write_bytes(b"lumen\0-synthetic.*")
        check(False)
        data.write_bytes(b"lumen")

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
        env["OCR"] = "lumen -SYNTHETIC.*"
        with patch.dict(os.environ, env), self.assertRaisesRegex(ui.Failure, "timed out"):
            ui.command(["bash", script, "", self.out], 1, private=True)
        self.assertTrue((root / "matching").exists())
        for path in root.rglob("*"):
            if path.is_file():
                self.assertNotIn(b"-synthetic.*", path.read_bytes().lower())

    def test_duplicate_shot(self):
        case = ui.UI(self.out, [])
        case.shots["history.png"] = "first"
        with patch.object(ui, "command") as command, self.assertRaises(ui.Failure):
            case.shot("history")
        command.assert_not_called()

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
