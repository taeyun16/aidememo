"""Offline regression checks for the Rex connection report."""
import importlib.util
import json
import os
from pathlib import Path
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "connections", Path(__file__).with_name("rex-connections.py")
)
connections = importlib.util.module_from_spec(spec)
spec.loader.exec_module(connections)


class Connections(unittest.TestCase):
    def test_only_the_selected_pane_is_probed(self):
        def run(*cmd, **options):
            self.assertEqual(cmd, ("/bin/aidememo", "--store", "/store.sqlite", "mcp"))
            self.assertEqual(options["cwd"], "/project")
            env = options["env"]
            self.assertEqual(env["REX_BLOCK"], "target")
            self.assertEqual(env["AIDEMEMO_OFFLINE"], "1")
            self.assertNotIn("AIDEMEMO_SOURCE_ID", env)
            self.assertNotIn("AIDEMEMO_ACTOR_ID", env)
            self.assertNotIn("AIDEMEMO_PRIMARY_URL", env)
            params = json.loads(options["input"])["params"]
            self.assertEqual(params["name"], "aidememo_handoff_inbox")
            self.assertEqual(params["arguments"], {"action": "list", "limit": 1})
            reply = {"actor_id": env["AIDEMEMO_INBOX_ACTOR"], "source_id": "a|b"}
            return json.dumps({"result": {"content": [{"text": json.dumps(reply)}]}})

        with patch.dict(os.environ, REX_BLOCK="caller", AIDEMEMO_SOURCE_ID="another",
                        AIDEMEMO_ACTOR_ID="writer", AIDEMEMO_PRIMARY_URL="unused"), \
                patch.object(connections, "run", run):
            args = ("/bin/aidememo", "/bin/rex", "/project", "target", "/store.sqlite")
            self.assertEqual(connections.probe(*args, "a|b"), "ok")
            self.assertEqual(connections.probe(*args, "a"), "scope-mismatch")

    def test_moved_window_does_not_trigger_a_probe(self):
        process = {"foreground": {"pid": 42, "name": "codex", "cwd": "/project"}}
        palette = {"ok": True, "in_rex_pane": True,
                   "scope": {"rex_session_id": "s", "window_id": "moved"}}
        row = {}
        with patch.object(connections, "run", side_effect=map(json.dumps, (process, palette))):
            status = connections.check("a", "r", {42: ["different"]}, [], "s",
                                       {"window_id": "w", "block_id": "b"}, row, {})
        self.assertEqual(status, "pane-mismatch")
        self.assertEqual(row["direct"], ["different"])

    def test_atomic_replacement_uses_inode_even_with_the_same_path(self):
        binary = Path(__file__)
        stat = binary.stat()
        with patch.object(connections, "run", return_value=(
                "1 11 /bin/aidememo\n2 12 aidememo\n3 13 aidememo\n4 14 unrelated\n")), \
                patch.object(connections, "images", return_value={
                    1: (stat.st_dev, stat.st_ino), 2: (stat.st_dev, stat.st_ino + 1)}):
            self.assertEqual(connections.direct_children(connections.inventory(binary)),
                             {11: ["current"], 12: ["different"], 13: ["unknown"]})

    def test_background_and_desktop_survive_pane_filter(self):
        binary = Path(__file__)
        stat = binary.stat()
        processes = ("100 1 /Applications/An App/codex\n101 100 aidememo\n"
                     "102 1 /bin/claude\n103 102 aidememo\n104 1 /private/tool\n"
                     "105 104 /bin/aidememo\n")
        with patch.object(connections, "run", return_value=processes), \
                patch.object(connections, "images", return_value={
                    101: (stat.st_dev, stat.st_ino + 1), 103: (stat.st_dev, stat.st_ino)}):
            result = connections.report([{"check": "ok"}], connections.inventory(binary),
                                        {102: "block:b"})
        self.assertEqual(result["images"], {"different": 1, "current": 1, "unknown": 1})
        self.assertEqual(result["probes"], {"ok": 1})
        self.assertEqual([(p["owner"], p["block"]) for p in result["processes"]],
                         [("codex", None), ("claude", "block:b"), ("other", None)])
        self.assertNotIn("/private", json.dumps(result))

    def test_darwin_uses_one_snapshot_and_never_mixes_file_records(self):
        with patch.object(connections.sys, "platform", "darwin"), \
                patch.object(connections.subprocess, "run") as command:
            command.return_value.stdout = (
                "p5\nftxt\nD0x21\ni99\nn/bin/aidememo\n"
                "p6\nftxt\nD0x21\ni34\nn/lib/libc\nftxt\nn/bin/aidememo\n"
                "p7\nftxt\nD0x22\ni45\nn/path with space/aidememo\n"
            )
            self.assertEqual(connections.images([5, 6, 7]), {5: (33, 99), 7: (34, 45)})
            command.assert_called_once()
            self.assertIn("5,6,7", command.call_args.args[0])

    def test_process_only_never_calls_rex(self):
        with patch.object(connections.sys, "argv", ["audit", "--processes-only"]), \
                patch.object(connections.shutil, "which", side_effect=["/bin/aidememo", None]), \
                patch.object(connections, "inventory", return_value=[
                    {"pid": 7, "owner": "codex", "image": "different"}]), \
                patch.object(connections, "run") as run, patch("builtins.print"):
            self.assertEqual(connections.main(), 1)
            run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
