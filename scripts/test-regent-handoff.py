"""Smoke test for the private receiver. Pass the path to a built aidememo."""
import json
import os
import pty
import select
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

    def send(actor, upstream, focus="Review"):
        return run(*local, "handoff", "send", actor, "--from", "regent",
                   "--auto-session", "--allow-unregistered", "--focus", focus, "--done-when", "Tests pass",
                   "--source-id", "rex-tab:w1", "--upstream-system", upstream)["handoff_id"]

    def pick(keys, on_menu=None, *, ok=True, lang="en_US.UTF-8"):
        master, slave = pty.openpty()
        try:
            with subprocess.Popen(bridge, env=dict(env, LANG=lang), stdin=slave,
                                  stdout=slave, stderr=slave) as proc:
                try:
                    result = bytearray()
                    deadline = time.monotonic() + 10
                    answers = iter(keys.splitlines(keepends=True))
                    prompts = 0
                    while True:
                        if time.monotonic() > deadline:
                            raise AssertionError(bytes(result))
                        if not select.select([master], [], [], 0.05)[0]:
                            if proc.poll() is not None:
                                break
                            continue
                        result.extend(os.read(master, 4096))
                        if result.count(b" > ") > prompts:
                            if prompts == 0 and on_menu:
                                on_menu()
                            os.write(master, next(answers).encode())
                            prompts += 1
                    code = proc.returncode
                    assert (code == 0) == ok, bytes(result)
                    return result.decode()
                finally:
                    if proc.poll() is None:
                        proc.kill()
        finally:
            os.close(master)
            os.close(slave)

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
        for tool in ("aidememo_fact_list", "aidememo_fact_get"):
            with socket.socket(socket.AF_UNIX) as sock:
                sock.connect(str(path))
                sock.sendall(json.dumps({"action": tool}).encode() + b"\n")
                assert "error" in json.loads(sock.recv(1024))
        assert run(*bridge, "accept", hid)["assignment"]["status"] == "accepted"
        active = run(*bridge, "heartbeat", hid)["assignment"]
        assert active["heartbeat_count"] == 1

        # Simulate a stop between recording evidence and updating the ledger.
        fact = run(*local, "fact", "add", "--actor-id", "air", "--source-id", active["source_id"],
                   "--entities", active["session_id"], "Verified")
        assert not run(*bridge, "status", hid).get("result_fact_id")
        result = run(*bridge, "result", hid, "Verified")
        assert result["result_fact_id"] == fact["id"]
        assert result["status"] == "completed" and result["outcome"] == "succeeded"
        assert run(*bridge, "result", hid, "Verified") == result
        assert run(*bridge, "return", hid, result["result_fact_id"]) == result
        assert subprocess.run([*bridge, "result", hid, "Verified", "--outcome", "failed"],
                              env=env, capture_output=True).returncode
        assert subprocess.run([*bridge, "result", hid, "Retry"], env=env, capture_output=True).returncode
        assert not run(*bridge, "inbox")["assignments"]
        facts = run(*local, "fact", "list")
        assert sum(f["content"] == "Verified" for f in facts) == 1
        assert all(f["content"] != "Retry" for f in facts)
        assert run(*bridge, "status", hid) == result
        assert run(*bridge) == run(*bridge, "inbox")
        assert "No open handoffs" in pick("")
        original = send("air", "regent", "Original\n[2] decoy\x1b[31m")
        assert "Invalid task number" in pick("2\n", ok=False)
        menu = pick("1\n\n")
        assert "Tests pass" in menu and "\x1b" not in menu
        assert run(*bridge, "status", original)["status"] == "pending"
        newer = []
        menu = pick("1\na\n", lambda: newer.append(send("air", "regent", "New task")))
        assert "Accepted." in menu and "session resume" not in menu and "fact add" not in menu
        assert run(*bridge, "status", newer[0])["status"] == "pending"
        assert run(*bridge, "status", original)["status"] == "accepted"
        current = run(*bridge, "inbox")["assignments"]
        index = next(str(i) for i, row in enumerate(current, 1) if row["handoff_id"] == original)
        assert "진행 신호를 보냈습니다" in pick(index + "\nh\n", lang="ko_KR.UTF-8")
        pick(index + "\nr\n\n")
        assert run(*bridge, "status", original)["status"] == "accepted"
        pick(index + "\nf\nMissing dependency\n")
        failed = run(*bridge, "status", original)
        assert failed["outcome"] == "failed"
        assert run(*bridge, "result", original, "Missing dependency", "--outcome", "failed") == failed
        assert run(*bridge, "return", original, failed["result_fact_id"], "--outcome", "failed") == failed
        assert run(*bridge, "status", original) == failed
        assert "Result returned." in pick(index + "\nr\nFixed dependency\n")
        assert run(*bridge, "status", original)["status"] == "completed"
        assert run(*bridge, "status", newer[0])["status"] == "pending"
        # Disconnect before reading the response. The serial server finishes
        # the first request before the next connection can read its status.
        task = newer[0]
        run(*bridge, "accept", task)
        body = "재연결\nVerified after disconnect"
        with socket.socket(socket.AF_UNIX) as sock:
            sock.connect(str(path))
            request = {"action": "result", "handoff_id": task, "content": body, "outcome": "succeeded"}
            sock.sendall(json.dumps(request).encode() + b"\n")
        completed = run(*bridge, "status", task)
        assert completed["status"] == "completed"
        assert run(*bridge, "result", task, body) == completed
        assert sum(f["content"] == body for f in run(*local, "fact", "list")) == 1
        print("Regent receiver isolation, interactive selection and result retries passed")
    finally:
        server.terminate()
        server.wait(timeout=5)
