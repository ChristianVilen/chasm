"""Batch tests without a live worker or demo. Run python3 scripts/ui_test.py."""

import json
from pathlib import Path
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
