#!/usr/bin/env python3
"""Check local Rex palette and fresh MCP scope agreement without driving terminals."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


def run(*args, **options):
    return subprocess.run(args, text=True, capture_output=True, timeout=12,
                          check=True, **options).stdout


def image(pid):
    """Identify a mapped executable even after an atomic replacement."""
    try:
        if sys.platform.startswith("linux"):
            stat = Path(f"/proc/{pid}/exe").stat()
            return stat.st_dev, stat.st_ino
        if sys.platform == "darwin":
            mapped = run("/usr/sbin/lsof", "-nP", "-a", "-p", pid, "-d", "txt", "-FDin")
            device = inode = None
            for field in mapped.splitlines():
                if field == "ftxt":
                    device = inode = None
                elif field.startswith("D"):
                    device = int(field[1:], 0)
                elif field.startswith("i"):
                    inode = int(field[1:])
                elif field.startswith("n") and Path(field[1:]).name == "aidememo":
                    if device is not None and inode is not None:
                        return device, inode
    except (OSError, subprocess.SubprocessError, ValueError):
        pass
    return None


def direct_children(binary):
    """Direct children only. Shared agent daemons cannot be attributed to a pane."""
    stat = Path(binary).stat()
    identities = {}
    for line in run("ps", "-axo", "pid=,ppid=,comm=").splitlines():
        fields = line.split(None, 2)
        if len(fields) == 3 and Path(fields[2]).name == "aidememo":
            pid, parent, _ = fields
            identity = image(pid)
            state = "unknown" if identity is None else (
                "current" if identity == (stat.st_dev, stat.st_ino) else "different"
            )
            identities.setdefault(int(parent), []).append(state)
    return identities


def probe(binary, rex, cwd, block, store, source):
    # Request only the read-only inbox. Never reuse this shell's pane, credentials,
    # actor, source or Primary routing, and never print the response body.
    keep = ("HOME", "PATH", "TMPDIR", "LANG", "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "REX_SERVER")
    env = {k: os.environ[k] for k in keep if k in os.environ}
    env.update(REX_BLOCK=block, AIDEMEMO_REX_BIN=rex, AIDEMEMO_OFFLINE="1",
               AIDEMEMO_INBOX_ACTOR="rex-connection-check")
    request = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": "aidememo_handoff_inbox",
                          "arguments": {"action": "list", "limit": 1}}}
    output = run(binary, "--store", store, "mcp", env=env, cwd=cwd,
                 input=json.dumps(request) + "\n")
    result = json.loads(output)["result"]
    if result.get("isError"):
        return "mcp-error"
    reply = json.loads(result["content"][0]["text"])
    if reply.get("actor_id") != env["AIDEMEMO_INBOX_ACTOR"] or reply.get("source_id") != source:
        return "scope-mismatch"
    return "ok"


def check(binary, rex, children, target, session, block, row):
    proc = json.loads(run(rex, "block", "call", *target, "process"))
    fg = proc.get("foreground") or {}
    row["agent"] = fg.get("name") if fg.get("name") in ("codex", "claude") else "other"
    row["direct"] = children.get(fg.get("pid"), [])
    cwd = fg.get("cwd")
    if not cwd or not Path(cwd).is_absolute():
        return "no-cwd"
    data = json.loads(run(rex, "do", *target, "aidememo_pane_context", "json=true", "--json"))
    scope = data["scope"]
    if (not data.get("ok") or data.get("disabled") or not data.get("in_rex_pane")
            or scope.get("rex_session_id") != session
            or scope.get("window_id") != block["window_id"]):
        return "pane-mismatch"
    if not scope.get("read_source_id"):
        return "unscoped"
    store = data["store_path"]
    if not Path(store).is_absolute() or not Path(store).is_file():
        return "missing-store"
    return probe(binary, rex, cwd, block["block_id"], store, scope["read_source_id"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    binary, rex = (shutil.which(name) for name in ("aidememo", "rex"))
    if not all(p and Path(p).is_absolute() for p in (binary, rex)):
        parser.error("install aidememo and rex on an absolute PATH")
    server = os.getenv("REX_SERVER", "")
    if os.getenv("REX_HOST") or (server and not server.startswith("unix:///")):
        parser.error("run from a local Rex shell without a remote host or server override")
    children = direct_children(binary)
    rows = []
    for session in json.loads(run(rex, "ls", "--json"))["sessions"]:
        sid = session["session_id"]
        for block in json.loads(run(rex, "block", "ls", "-s", sid, "--json"))["blocks"]:
            if block["creator_name"] != "com.superlogical.terminal":
                continue
            bid = block["block_id"]
            row = {"session": sid, "block": bid, "agent": "unknown", "direct": []}
            try:
                row["check"] = check(binary, rex, children, ["-s", sid, "-b", bid],
                                     sid, block, row)
            except (OSError, subprocess.SubprocessError, LookupError, ValueError, TypeError, AttributeError):
                row["check"] = "unavailable"
            rows.append(row)
    if args.json:
        print(json.dumps(rows, indent=2))
    else:
        for row in rows:
            print(row["session"][-6:], row["block"][-6:], row["agent"], row["check"],
                  "direct=" + (",".join(row["direct"]) or "unobserved"))
    return int(not rows or any(r["check"] != "ok" or "different" in r["direct"] for r in rows))


if __name__ == "__main__":
    sys.exit(main())
