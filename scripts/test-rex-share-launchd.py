"""Exercise the job generator without connecting to Rex or launchd."""
import importlib.util
import json
from pathlib import Path
import plistlib
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "installer", Path(__file__).with_name("rex-share-launchd.py")
)
installer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(installer)


class LaunchAgents(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.home = Path(root.name)
        self.store = self.home / "project store.sqlite"
        self.store.touch()
        self.options = SimpleNamespace(store=self.store, peer=None, session=None)

    def jobs(self, role, sessions=()):
        replies = [json.dumps({"configured": True, "role": role}),
                   json.dumps({"sessions": sessions})]
        with patch.object(installer, "executable", lambda name: "/Program Files/" + name), \
                patch.object(Path, "home", return_value=self.home), \
                patch.object(installer.subprocess, "check_output", side_effect=replies):
            return installer.jobs(self.options)

    def test_client_uses_only_store_specific_worker(self):
        jobs = self.jobs("client")
        self.assertEqual(len(jobs), 1)
        self.assertEqual(jobs[0]["ProgramArguments"], [
            "/Program Files/aidememo", "--store", str(self.store.resolve()), "rex", "share", "run"
        ])
        self.options.peer = "another"
        with self.assertRaises(SystemExit):
            self.jobs("client")

    def test_primary_needs_one_stable_target(self):
        with self.assertRaises(SystemExit):
            self.jobs("primary")
        self.options.peer = "laptop"
        self.options.session = "Memory"
        target = {"session_id": "session:123", "label": "Memory"}
        for sessions in ([], [target, target]):
            with self.assertRaises(SystemExit):
                self.jobs("primary", sessions)
        worker, tunnel = self.jobs("primary", [target])
        for job in (worker, tunnel):
            self.assertTrue(job["KeepAlive"])
            self.assertEqual(job["Umask"], 0o077)
            self.assertEqual(plistlib.loads(plistlib.dumps(job)), job)
        self.assertEqual(tunnel["ProgramArguments"], [
            "/Program Files/rex", "-S", "laptop", "--autostart=false", "forward",
            "new", "-s", "Memory", "-R",
            f"~/.aidememo/rex-share/peer.sock:{self.home}/.aidememo/rex-share/primary.sock"
        ])

    def test_remove_preview_preserves_jobs_and_apply_only_removes_ours(self):
        folder = self.home / "Library/LaunchAgents"
        folder.mkdir(parents=True)
        own = folder / (installer.LABEL + ".plist")
        own.write_bytes(plistlib.dumps({"Label": installer.LABEL}))
        other = folder / "unrelated.plist"
        other.touch()
        with patch.object(installer.sys, "platform", "darwin"), \
                patch.object(Path, "home", return_value=self.home), \
                patch.object(installer.subprocess, "run") as run, \
                patch.object(installer.sys, "argv", ["setup", "--remove"]), \
                patch("builtins.print"):
            installer.main()
            self.assertTrue(own.exists())
            run.assert_not_called()
            installer.sys.argv.append("--apply")
            installer.main()
            self.assertFalse(own.exists())
            self.assertTrue(other.exists())


if __name__ == "__main__":
    unittest.main()
