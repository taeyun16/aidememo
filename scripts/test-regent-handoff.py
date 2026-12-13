"""Smoke test for the private receiver. Pass the path to a built aidememo."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time

receiver = Path(__file__).with_name("aidememo-handoff").resolve()
binary = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(dir="/tmp") as work:
    root = Path(work)
    path = root / "receiver.sock"
    store = root / "pro.sqlite"
    env = dict(HOME=work, PATH="/usr/bin:/bin", AIDEMEMO_REX_DISABLE="1",
               HF_HUB_OFFLINE="1")
    local = [binary, "--store", store, "--json"]
    bridge = [sys.executable, receiver, "--socket", path]

    def run(*args):
        return json.loads(subprocess.check_output(args, env=env))

    def send(actor, upstream):
        return run(*local, "handoff", "send", actor, "--from", "regent",
                   "--auto-session", "--allow-unregistered", "--focus", "Review",
                   "--source-id", "rex-tab:w1", "--upstream-system", upstream)["handoff_id"]

    hid = send("air", "regent")
    denied = [send("someone", "regent"), send("air", "other")]
    server = subprocess.Popen([*bridge, "serve", "--binary", binary, "--store", store,
                               "--actor", "air"], env=env)
    try:
        for _ in range(100):
            if path.exists():
                break
            time.sleep(0.02)
        assert path.stat().st_mode & 0o077 == 0
        assert [a["handoff_id"] for a in run(*bridge, "inbox")["assignments"]] == [hid]
        for other in denied:
            assert subprocess.run([*bridge, "accept", other], env=env, capture_output=True).returncode
        with socket.socket(socket.AF_UNIX) as sock:
            sock.connect(str(path))
            sock.sendall(b'{"action":"aidememo_fact_list"}\n')
            assert "error" in json.loads(sock.recv(1024))
        assert run(*bridge, "accept", hid)["assignment"]["status"] == "accepted"
        assert run(*bridge, "heartbeat", hid)["assignment"]["heartbeat_count"] == 1
        result = run(*bridge, "result", hid, "Verified")
        assert result["status"] == "completed" and result["outcome"] == "succeeded"
        assert run(*bridge, "return", hid, result["result_fact_id"]) == result
        assert subprocess.run([*bridge, "result", hid, "Retry"], env=env, capture_output=True).returncode
        assert not run(*bridge, "inbox")["assignments"]
        facts = run(*local, "fact", "list")
        assert sum(f["content"] == "Verified" for f in facts) == 1
        print("Regent receiver isolation and result round trip passed")
    finally:
        server.terminate()
        server.wait(timeout=5)
