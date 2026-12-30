#!/usr/bin/env python3
"""Preview or install per-user macOS services for an already configured Rex pair."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile

LABEL = "org.aidememo.rex-share"
FORWARD = LABEL + ".forward"


def job(label, args):
    return {"Label": label, "ProgramArguments": list(map(str, args)),
            "KeepAlive": True, "RunAtLoad": True, "ThrottleInterval": 20, "Umask": 0o077}


def executable(name):
    binary = shutil.which(name)
    if not binary or not os.path.isabs(binary):
        raise SystemExit(f"Expected {name} on an absolute PATH")
    return binary


def jobs(options):
    binary = executable("aidememo")
    store = options.store.expanduser().resolve(strict=True)
    cmd = [binary, "--store", str(store)]
    status = json.loads(subprocess.check_output([*cmd, "--json", "rex", "share", "status"]))
    if not status["configured"]:
        raise SystemExit("Run aidememo rex share setup first")
    services = [job(LABEL, [*cmd, "rex", "share", "run"])]
    if status["role"] == "primary":
        if not options.peer or not options.session:
            raise SystemExit("Primary needs --peer and --session for the Rex forward")
        rex = executable("rex")
        remote = [rex, "-S", options.peer, "--autostart=false"]
        sessions = json.loads(subprocess.check_output([*remote, "ls", "--json"], timeout=25))
        if sum(options.session in (s.get("label"), s.get("session_id"))
               for s in sessions["sessions"]) != 1:
            raise SystemExit("Expected one matching session on the peer")
        target = Path.home() / ".aidememo/rex-share/primary.sock"
        services.append(job(FORWARD, [*remote, "forward", "new", "-s", options.session,
                                      "-R", f"~/.aidememo/rex-share/peer.sock:{target}"]))
    elif options.peer or options.session:
        raise SystemExit("Only the primary creates the reverse forward")
    return services


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--store", type=Path, default=Path.home() / ".aidememo/store.sqlite")
    parser.add_argument("--peer", help="Rex client host label")
    parser.add_argument("--session", help="Existing stable Rex session on the client")
    parser.add_argument("--apply", action="store_true", help="Apply the preview")
    parser.add_argument("--remove", action="store_true", help="Unload services without deleting data")
    options = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("macOS launchd only")
    domain = f"gui/{os.getuid()}"
    folder = Path.home() / "Library/LaunchAgents"
    services = [] if options.remove else jobs(options)
    labels = [FORWARD, LABEL] if options.remove else [s["Label"] for s in services]
    for label in labels:
        path = folder / (label + ".plist")
        if path.is_symlink() or (path.exists() and plistlib.loads(path.read_bytes()).get("Label") != label):
            parser.error(f"Unexpected service file at {path}")
    if not options.apply:
        print(json.dumps({"remove": labels} if options.remove else services, indent=2))
        return
    folder.mkdir(parents=True, exist_ok=True)
    for label in labels:
        path = folder / (label + ".plist")
        service = domain + "/" + label
        if subprocess.run(["launchctl", "print", service], capture_output=True).returncode == 0:
            subprocess.run(["launchctl", "bootout", service], check=True)
        if options.remove:
            path.unlink(missing_ok=True)
            continue
        spec = next(s for s in services if s["Label"] == label)
        with tempfile.NamedTemporaryFile(dir=folder, delete=False) as fp:
            plistlib.dump(spec, fp)
        os.replace(fp.name, path)
        subprocess.run(["launchctl", "bootstrap", domain, path], check=True)
        print("Loaded", label)


if __name__ == "__main__":
    main()
