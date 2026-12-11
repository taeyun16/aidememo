#!/usr/bin/env python3
"""Cut a lockstep AideMemo release: bump versions, cut CHANGELOG.md, or extract notes."""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
SEMVER_RE = re.compile(r"^([0-9]+)\.([0-9]+)\.([0-9]+)(?:[-+][0-9A-Za-z.-]+)?$")
DATE_RE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
SECTION_RE = re.compile(r"^## \[([^\]]+)\](.*)$", flags=re.MULTILINE)


def workspace_version(root: Path = ROOT) -> str:
    with (root / "Cargo.toml").open("rb") as handle:
        return tomllib.load(handle)["workspace"]["package"]["version"]


def resolve_target_version(current: str, target: str) -> str:
    match = SEMVER_RE.fullmatch(current)
    if not match:
        raise ValueError(f"current workspace version is not semver: {current!r}")
    major, minor, patch = (int(match.group(1)), int(match.group(2)), int(match.group(3)))
    if target == "patch":
        return f"{major}.{minor}.{patch + 1}"
    if target == "minor":
        return f"{major}.{minor + 1}.0"
    if target == "major":
        return f"{major + 1}.0.0"
    if not SEMVER_RE.fullmatch(target):
        raise ValueError(f"invalid release target {target!r}: pass patch, minor, major, or X.Y.Z")
    return target


def cut_changelog_text(text: str, version: str, release_date: str) -> tuple[str, str]:
    """Move [Unreleased] notes into ## [<version>] - YYYY-MM-DD and leave an empty [Unreleased]."""
    if not text.startswith("# Changelog\n"):
        raise ValueError("CHANGELOG.md must start with '# Changelog'")
    if not DATE_RE.fullmatch(release_date):
        raise ValueError(f"invalid ISO release date: {release_date!r}")

    matches = list(SECTION_RE.finditer(text))
    if not matches or matches[0].group(1) != "Unreleased":
        raise ValueError("CHANGELOG.md must start sections with ## [Unreleased]")
    if matches[0].group(2).strip():
        raise ValueError(f"unexpected suffix on [Unreleased]: {matches[0].group(2)!r}")
    if any(m.group(1) == version for m in matches):
        raise ValueError(f"CHANGELOG.md already contains section [{version}]")

    unreleased_start = matches[0].start()
    body_start = matches[0].end()
    body_end = matches[1].start() if len(matches) > 1 else len(text)
    unreleased_body = text[body_start:body_end].strip()

    if not re.search(r"^###\s+\S", unreleased_body, flags=re.MULTILINE):
        raise ValueError("[Unreleased] must contain at least one '###' subsection before cutting")
    if not re.search(r"^\s*-\s+\S", unreleased_body, flags=re.MULTILINE):
        raise ValueError("[Unreleased] must contain at least one '- ' bullet before cutting")

    prefix = text[:unreleased_start]
    suffix = text[body_end:]
    cut_block = (
        "## [Unreleased]\n\n"
        f"## [{version}] - {release_date}\n\n"
        f"{unreleased_body}\n"
    )
    if suffix:
        new_text = prefix + cut_block + "\n" + suffix.lstrip("\n")
    else:
        new_text = prefix + cut_block
    return new_text, unreleased_body


def extract_version_notes(text: str, version: str) -> str:
    matches = list(SECTION_RE.finditer(text))
    for idx, match in enumerate(matches):
        if match.group(1) != version:
            continue
        body_start = match.end()
        body_end = matches[idx + 1].start() if idx + 1 < len(matches) else len(text)
        body = text[body_start:body_end].strip()
        if not body:
            raise ValueError(f"CHANGELOG.md section [{version}] has empty release notes")
        return body + "\n"
    raise ValueError(f"CHANGELOG.md has no section for [{version}]")


def check_tag_absent(version: str, root: Path = ROOT) -> None:
    tag = f"v{version}"
    proc = subprocess.run(
        ["git", "rev-parse", "-q", "--verify", f"refs/tags/{tag}"],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode == 0:
        raise RuntimeError(f"tag {tag} already exists locally")


def run_step(label: str, cmd: list[str], root: Path = ROOT) -> None:
    print(f"==> {label}")
    subprocess.check_call(cmd, cwd=root)


def run_self_test() -> None:
    assert resolve_target_version("0.1.0", "patch") == "0.1.1"
    assert resolve_target_version("0.1.0", "minor") == "0.2.0"
    assert resolve_target_version("0.1.0", "major") == "1.0.0"
    assert resolve_target_version("0.1.0", "0.2.0") == "0.2.0"

    sample = (
        "# Changelog\n\n"
        "## [Unreleased]\n\n"
        "### Added\n\n"
        "- Feature A\n\n"
        "## [0.1.0] - 2026-07-09\n\n"
        "### Added\n\n"
        "- Initial release\n"
    )
    updated, cut_body = cut_changelog_text(sample, "0.2.0", "2026-12-11")
    assert "### Added\n\n- Feature A" in cut_body
    extracted = extract_version_notes(updated, "0.2.0")
    assert extracted.strip() == cut_body

    with tempfile.TemporaryDirectory() as tmpdir:
        tmp = Path(tmpdir)
        changelog_path = tmp / "CHANGELOG.md"
        changelog_path.write_text(updated, encoding="utf-8")

        import importlib.util

        spec = importlib.util.spec_from_file_location(
            "changelog_release_check", ROOT / "scripts" / "changelog-release-check.py"
        )
        assert spec and spec.loader
        checker = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = checker
        spec.loader.exec_module(checker)
        checker.CHANGELOG = changelog_path
        _, failures, parsed_date = checker.validate_changelog("0.2.0")
        assert not failures, f"unexpected changelog validation failures: {failures}"
        assert parsed_date == "2026-12-11"

        try:
            cut_changelog_text(updated, "0.2.1", "2026-12-11")
        except ValueError:
            pass
        else:
            raise AssertionError("expected ValueError when cutting empty [Unreleased]")

    print("OK: cut-release.py self-test passed")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "target",
        nargs="?",
        help="Target bump (patch, minor, major) or explicit SemVer (e.g. 0.2.0)",
    )
    parser.add_argument(
        "--date",
        default=datetime.now(timezone.utc).strftime("%Y-%m-%d"),
        help="UTC release date YYYY-MM-DD (default: today UTC)",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Preview version bump and CHANGELOG cut without modifying files",
    )
    parser.add_argument(
        "--allow-existing-tag",
        action="store_true",
        help="Allow target version equal to current workspace version or existing git tag",
    )
    parser.add_argument(
        "--extract-notes",
        nargs="?",
        const="",
        default=None,
        metavar="VERSION",
        help="Print CHANGELOG.md notes for VERSION (defaults to Cargo.toml workspace version)",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run offline self-tests without touching workspace files",
    )
    args = parser.parse_args()

    if args.self_test:
        run_self_test()
        return 0

    changelog_path = ROOT / "CHANGELOG.md"
    if args.extract_notes is not None:
        version = args.extract_notes or workspace_version(ROOT)
        sys.stdout.write(extract_version_notes(changelog_path.read_text(encoding="utf-8"), version))
        return 0

    if not args.target:
        parser.error("target (patch|minor|major|X.Y.Z), --extract-notes, or --self-test is required")

    current = workspace_version(ROOT)
    version = resolve_target_version(current, args.target)
    if version == current and not args.allow_existing_tag:
        raise SystemExit(f"target version {version} equals current workspace version")
    if not args.dry_run and not args.allow_existing_tag:
        check_tag_absent(version, ROOT)

    updated_changelog, cut_body = cut_changelog_text(
        changelog_path.read_text(encoding="utf-8"),
        version,
        args.date,
    )

    if args.dry_run:
        preview = "\n".join(cut_body.splitlines()[:12])
        print(f"dry-run: {current} -> {version} ({args.date})")
        print(preview)
        return 0

    changelog_path.write_text(updated_changelog, encoding="utf-8")
    run_step("sync lockstep package versions", [str(ROOT / "scripts" / "aidememo-release-version.sh"), version])
    run_step("validate cut changelog", [sys.executable, str(ROOT / "scripts" / "changelog-release-check.py"), version])
    run_step("validate registry readiness", [sys.executable, str(ROOT / "scripts" / "registry-readiness-check.py")])
    print(f"OK: cut release {version} ({args.date}); next commit/merge PR then tag v{version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
