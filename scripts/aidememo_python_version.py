#!/usr/bin/env python3

import re
import sys
import tomllib
from pathlib import Path


SEMVER = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.-]+)?$")
WORKSPACE_MEMBERS = (
    "aidememo-core",
    "aidememo-cli",
    "aidememo-napi",
    "aidememo-python",
)
CORE_DEP_MANIFESTS = (
    Path("crates") / "aidememo-cli" / "Cargo.toml",
    Path("crates") / "aidememo-napi" / "Cargo.toml",
    Path("crates") / "aidememo-python" / "Cargo.toml",
)
CORE_DEP_RE = re.compile(
    r'^(\s*aidememo-core\s*=\s*\{\s*version\s*=\s*)"([^"]+)"(.*)$'
)


def read_toml(path: Path) -> dict:
    with path.open("rb") as f:
        return tomllib.load(f)


def replace_section_version(path: Path, section: str, version: str) -> None:
    lines = path.read_text().splitlines()
    in_section = False
    replaced = False
    out = []

    for line in lines:
        stripped = line.strip()
        if stripped == f"[{section}]":
            in_section = True
            out.append(line)
            continue
        if in_section and stripped.startswith("[") and stripped.endswith("]"):
            if not replaced:
                out.append(f'version = "{version}"')
                replaced = True
            in_section = False
        if in_section and stripped.startswith("version"):
            out.append(f'version = "{version}"')
            replaced = True
            continue
        out.append(line)

    if in_section and not replaced:
        out.append(f'version = "{version}"')
        replaced = True

    if not replaced:
        raise SystemExit(f"{path}: missing [{section}] version")

    path.write_text("\n".join(out) + "\n")


def sync_internal_core_dep(path: Path, version: str) -> None:
    lines = path.read_text().splitlines()
    replaced = False
    out = []
    for line in lines:
        match = CORE_DEP_RE.match(line)
        if match:
            out.append(f'{match.group(1)}"{version}"{match.group(3)}')
            replaced = True
        else:
            out.append(line)
    if not replaced:
        raise SystemExit(f"{path}: missing aidememo-core workspace dependency version")
    path.write_text("\n".join(out) + "\n")


def sync_cargo_lock(lock_path: Path, version: str) -> None:
    if not lock_path.exists():
        return
    member_set = set(WORKSPACE_MEMBERS)
    lines = lock_path.read_text().splitlines()
    out = []
    in_pkg = False
    pkg_name = ""
    has_source = False
    pending: list[str] = []

    def flush_block() -> None:
        nonlocal pending
        if not pending:
            return
        if in_pkg and pkg_name in member_set and not has_source:
            updated = []
            for item in pending:
                if item.startswith('version = "'):
                    updated.append(f'version = "{version}"')
                else:
                    updated.append(item)
            out.extend(updated)
        else:
            out.extend(pending)
        pending = []

    for line in lines:
        stripped = line.strip()
        if stripped == "[[package]]":
            flush_block()
            in_pkg = True
            pkg_name = ""
            has_source = False
            pending.append(line)
            continue
        if in_pkg:
            if stripped.startswith('name = "') and stripped.endswith('"'):
                pkg_name = stripped[len('name = "') : -1]
            elif stripped.startswith("source = "):
                has_source = True
            pending.append(line)
        else:
            out.append(line)
    flush_block()
    lock_path.write_text("\n".join(out) + "\n")


def main() -> None:
    if len(sys.argv) not in (2, 3):
        raise SystemExit("usage: aidememo_python_version.py <repo-root> [semver]")

    root = Path(sys.argv[1]).resolve()
    next_version = sys.argv[2] if len(sys.argv) == 3 else ""
    if next_version and not SEMVER.match(next_version):
        raise SystemExit(f"invalid semver: {next_version}")

    cargo_path = root / "Cargo.toml"
    pyproject_path = root / "crates" / "aidememo-python" / "pyproject.toml"
    lock_path = root / "Cargo.lock"

    if next_version:
        replace_section_version(cargo_path, "workspace.package", next_version)
        replace_section_version(pyproject_path, "project", next_version)
        for rel in CORE_DEP_MANIFESTS:
            sync_internal_core_dep(root / rel, next_version)
        sync_cargo_lock(lock_path, next_version)

    cargo = read_toml(cargo_path)
    pyproject = read_toml(pyproject_path)

    cargo_version = cargo["workspace"]["package"]["version"]
    project = pyproject["project"]
    python_version = project["version"]

    if cargo_version != python_version:
        raise SystemExit(
            "aidememo-python version drift: "
            f"Cargo workspace={cargo_version} pyproject={python_version}"
        )
    for rel in CORE_DEP_MANIFESTS:
        manifest = read_toml(root / rel)
        dep = manifest.get("dependencies", {}).get("aidememo-core", {})
        dep_version = dep.get("version") if isinstance(dep, dict) else None
        if dep_version != cargo_version:
            raise SystemExit(
                f"{rel}: aidememo-core dependency version={dep_version!r} != Cargo workspace {cargo_version}"
            )
    if lock_path.exists():
        lock = read_toml(lock_path)
        for pkg in lock.get("package", []):
            if pkg.get("name") in WORKSPACE_MEMBERS and "source" not in pkg:
                if pkg.get("version") != cargo_version:
                    raise SystemExit(
                        f"Cargo.lock {pkg['name']} version={pkg.get('version')!r} != {cargo_version}"
                    )
    if project["name"] != "aidememo-python":
        raise SystemExit(f"unexpected Python package name: {project['name']}")
    if pyproject["build-system"]["build-backend"] != "maturin":
        raise SystemExit("aidememo-python build-backend must be maturin")
    if pyproject["tool"]["maturin"]["module-name"] != "aidememo_python":
        raise SystemExit("aidememo-python module-name must be aidememo_python")

    print(f"OK: aidememo-python version pinned at {python_version}")


if __name__ == "__main__":
    main()
