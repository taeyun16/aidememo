#!/usr/bin/env python3
"""Check local Rex palette and fresh MCP scope agreement without driving terminals."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


def run(*args, **options):
    return subprocess.run(args, text=True, capture_output=True, timeout=12,
                          check=True, **options).stdout


def images(pids):
    """Inspect mapped executables even after atomic replacement. Omit unreadable PIDs."""
    found = {}
    if sys.platform.startswith("linux"):
        for pid in pids:
            try:
                stat = Path(f"/proc/{pid}/exe").stat()
                found[pid] = (stat.st_dev, stat.st_ino)
            except OSError:
                continue
    if sys.platform == "darwin" and pids:
        # A worker can exit during the snapshot. lsof may still return valid
        # records for the other PIDs despite a nonzero status.
        try:
            mapped = subprocess.run(
                ["/usr/sbin/lsof", "-nP", "-a", "-p", ",".join(map(str, pids)),
                 "-d", "txt", "-FDin"], capture_output=True, text=True,
                errors="replace", timeout=12, check=False,
            ).stdout
        except (OSError, subprocess.SubprocessError):
            return found
        pid = device = inode = None
        for field in mapped.splitlines():
            if field.startswith("p"):
                pid = int(field[1:]) if field[1:].isdigit() else None
                device = inode = None
            elif field.startswith("f"):
                device = inode = None
            elif field.startswith(("D", "i")):
                try:
                    if field.startswith("D"):
                        device = int(field[1:], 0)
                    else:
                        inode = int(field[1:])
                except ValueError:
                    device = inode = None
            elif field.startswith("n") and Path(field[1:]).name == "aidememo":
                if pid in pids and device is not None and inode is not None:
                    found.setdefault(pid, (device, inode))
    return found


def inventory(binary):
    """Include desktop and background processes even when Rex has no foreground pane."""
    stat = Path(binary).stat()
    processes = {}
    for line in run("ps", "-axo", "pid=,ppid=,comm=").splitlines():
        fields = line.split(None, 2)
        if len(fields) == 3 and fields[0].isdigit() and fields[1].isdigit():
            pid, parent, _ = fields
            processes[int(pid)] = (int(parent), Path(fields[2]).name)
    rows = []
    candidates = {p: parent for p, (parent, name) in processes.items() if name == "aidememo"}
    identities = images(candidates)
    for pid, parent in candidates.items():
        identity = identities.get(pid)
        state = "unknown" if identity is None else (
            "current" if identity == (stat.st_dev, stat.st_ino) else "different"
        )
        owner = processes.get(parent, (0, ""))[1]
        rows.append({"pid": pid, "parent": parent, "image": state,
                     "owner": owner if owner in ("codex", "claude") else "other"})
    return rows


def direct_children(processes):
    identities = {}
    for proc in processes:
        identities.setdefault(proc["parent"], []).append(proc["image"])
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


def check(binary, rex, children, target, session, block, row, foreground):
    proc = json.loads(run(rex, "block", "call", *target, "process"))
    fg = proc.get("foreground") or {}
    row["agent"] = fg.get("name") if fg.get("name") in ("codex", "claude") else "other"
    row["direct"] = children.get(fg.get("pid"), [])
    if row["direct"]:
        foreground[fg["pid"]] = block["block_id"]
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


def report(rows, processes, foreground):
    for proc in processes:
        proc["block"] = foreground.get(proc["parent"])
    return {"panes": rows, "processes": processes,
            "images": dict(Counter(p["image"] for p in processes)),
            "probes": dict(Counter(row["check"] for row in rows))}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--all-processes", action="store_true",
                        help="also check AideMemo outside foreground Rex panes")
    parser.add_argument("--processes-only", action="store_true",
                        help="scan executable images without invoking Rex or probing memory")
    args = parser.parse_args()
    binary, rex = (shutil.which(name) for name in ("aidememo", "rex"))
    if not binary or not Path(binary).is_absolute():
        parser.error("install aidememo on an absolute PATH")
    if not args.processes_only and (not rex or not Path(rex).is_absolute()):
        parser.error("install rex on an absolute PATH")
    processes = inventory(binary)
    if args.processes_only:
        print(json.dumps(processes, indent=2) if args.json else
              "\n".join(f'{p["pid"]} {p["owner"]} {p["image"]}' for p in processes))
        return int(any(p["image"] != "current" for p in processes))
    server = os.getenv("REX_SERVER", "")
    if os.getenv("REX_HOST") or (server and not server.startswith("unix:///")):
        parser.error("run from a local Rex shell without a remote host or server override")
    children = direct_children(processes)
    foreground = {}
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
                                     sid, block, row, foreground)
            except (OSError, subprocess.SubprocessError, LookupError, ValueError, TypeError, AttributeError):
                row["check"] = "unavailable"
            rows.append(row)
    result = report(rows, processes, foreground)
    if args.json:
        print(json.dumps(result if args.all_processes else rows, indent=2))
    else:
        for row in rows:
            print(row["session"][-6:], row["block"][-6:], row["agent"], row["check"],
                  "direct=" + (",".join(row["direct"]) or "unobserved"))
        if args.all_processes:
            for p in processes:
                if not p["block"]:
                    print("outside-foreground", p["pid"], p["owner"], p["image"])
            print("images", result["images"], "probes", result["probes"])
    if args.all_processes and any(p["image"] != "current" for p in processes):
        return 1
    return int(not rows or any(r["check"] != "ok" or "different" in r["direct"] for r in rows))


if __name__ == "__main__":
    sys.exit(main())
