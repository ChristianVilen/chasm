"""Client failure tests, without a worker or demo. Run python3 scripts/ui_test.py."""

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
        self.out = Path(tmp.name) / "unique"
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
