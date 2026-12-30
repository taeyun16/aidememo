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
                                       {"window_id": "w"}, row)
        self.assertEqual(status, "pane-mismatch")
        self.assertEqual(row["direct"], ["different"])

    def test_atomic_replacement_uses_inode_even_with_the_same_path(self):
        binary = Path(__file__)
        stat = binary.stat()
        with patch.object(connections, "run", return_value=(
                "1 11 /bin/aidememo\n2 12 aidememo\n3 13 aidememo\n4 14 unrelated\n")), \
                patch.object(connections, "image", side_effect=[
                    (stat.st_dev, stat.st_ino), (stat.st_dev, stat.st_ino + 1), None]):
            self.assertEqual(connections.direct_children(binary),
                             {11: ["current"], 12: ["different"], 13: ["unknown"]})


if __name__ == "__main__":
    unittest.main()
