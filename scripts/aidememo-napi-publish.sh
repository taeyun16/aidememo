#!/usr/bin/env bash

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NAPI_DIR="$ROOT_DIR/crates/aidememo-napi"
MODE="${AIDEMEMO_NAPI_PUBLISH_MODE:-dry-run}" # dry-run | publish
EXPECT_VERSION="${AIDEMEMO_NAPI_EXPECT_VERSION:-}"
SKIP_BUILD="${AIDEMEMO_NAPI_SKIP_BUILD:-0}" # 0 | 1
REQUIRE_ALL_TARGETS="${AIDEMEMO_NAPI_REQUIRE_ALL_TARGETS:-0}" # 0 | 1
BASE="${AIDEMEMO_NAPI_PUBLISH_BASE:-$(mktemp -d "${TMPDIR:-/tmp}/aidememo-napi-publish.XXXXXX")}"
SUMMARY_TSV="$BASE/aidememo-napi-publish.tsv"

run() {
    local label start end status elapsed
    label="$*"
    echo "==> $label"
    start="$(python3 - <<'PY'
import time
print(time.perf_counter())
PY
)"
    set +e
    "$@"
    status="$?"
    set -e
    end="$(python3 - <<'PY'
import time
print(time.perf_counter())
PY
)"
    elapsed="$(python3 - "$start" "$end" <<'PY'
import sys
start = float(sys.argv[1])
end = float(sys.argv[2])
print(f"{end - start:.2f}")
PY
)"
    if [[ "$status" == "0" ]]; then
        printf "ok\t%s\t%s\t\n" "$elapsed" "$label" >> "$SUMMARY_TSV"
    else
        printf "fail\t%s\t%s\texit %s\n" "$elapsed" "$label" "$status" >> "$SUMMARY_TSV"
    fi
    echo "    elapsed: ${elapsed}s"
    return "$status"
}

run_labeled() {
    local label start end status elapsed
    label="$1"
    shift
    echo "==> $label"
    start="$(python3 - <<'PY'
import time
print(time.perf_counter())
PY
)"
    set +e
    "$@"
    status="$?"
    set -e
    end="$(python3 - <<'PY'
import time
print(time.perf_counter())
PY
)"
    elapsed="$(python3 - "$start" "$end" <<'PY'
import sys
start = float(sys.argv[1])
end = float(sys.argv[2])
print(f"{end - start:.2f}")
PY
)"
    if [[ "$status" == "0" ]]; then
        printf "ok\t%s\t%s\t\n" "$elapsed" "$label" >> "$SUMMARY_TSV"
    else
        printf "fail\t%s\t%s\texit %s\n" "$elapsed" "$label" "$status" >> "$SUMMARY_TSV"
    fi
    echo "    elapsed: ${elapsed}s"
    return "$status"
}

run_capture() {
    local outvar label start end status elapsed output
    outvar="$1"
    shift
    label="$1"
    shift
    echo "==> $label"
    start="$(python3 - <<'PY'
import time
print(time.perf_counter())
PY
)"
    set +e
    output="$("$@")"
    status="$?"
    set -e
    end="$(python3 - <<'PY'
import time
print(time.perf_counter())
PY
)"
    elapsed="$(python3 - "$start" "$end" <<'PY'
import sys
start = float(sys.argv[1])
end = float(sys.argv[2])
print(f"{end - start:.2f}")
PY
)"
    if [[ "$status" == "0" ]]; then
        printf "ok\t%s\t%s\t\n" "$elapsed" "$label" >> "$SUMMARY_TSV"
    else
        printf "fail\t%s\t%s\texit %s\n" "$elapsed" "$label" "$status" >> "$SUMMARY_TSV"
    fi
    printf '%s\n' "$output"
    echo "    elapsed: ${elapsed}s"
    printf -v "$outvar" '%s' "$output"
    return "$status"
}

record_skip() {
    local label="$1"
    local detail="$2"
    echo "==> skip: $label ($detail)"
    printf "skip\t-\t%s\t%s\n" "$label" "$detail" >> "$SUMMARY_TSV"
}

run_npm_publish_capture() {
    local outvar="$1"
    local label="$2"
    shift 2
    run_capture "$outvar" "$label" npm publish "$@"
}

print_summary() {
    if [[ ! -s "$SUMMARY_TSV" ]]; then
        return
    fi

    python3 - "$SUMMARY_TSV" <<'PY'
from pathlib import Path
import os
import sys

rows = []
for line in Path(sys.argv[1]).read_text().splitlines():
    status, elapsed, label, detail = line.split("\t", 3)
    rows.append((status, elapsed, label, detail))

total = sum(float(elapsed) for _, elapsed, _, _ in rows if elapsed != "-")
lines = [
    "## aidememo-napi-publish",
    "",
    "| Status | Step | Seconds | Detail |",
    "|---|---|---:|---|",
]
for status, elapsed, label, detail in rows:
    lines.append(f"| {status} | `{label}` | {elapsed} | {detail} |")
lines.append(f"| total | | {total:.2f} | |")

text = "\n".join(lines)
print(text)

summary_path = os.environ.get("GITHUB_STEP_SUMMARY")
if summary_path:
    with open(summary_path, "a", encoding="utf-8") as handle:
        handle.write(text)
        handle.write("\n")
PY
}

case "$MODE" in
    dry-run | publish) ;;
    *)
        echo "AIDEMEMO_NAPI_PUBLISH_MODE must be dry-run or publish (got $MODE)" >&2
        exit 1
        ;;
esac

publish_args=(--access public --json)
if [[ "$MODE" == "dry-run" ]]; then
    publish_args=(--dry-run "${publish_args[@]}")
fi

mkdir -p "$BASE"
: > "$SUMMARY_TSV"
trap print_summary EXIT

cd "$NAPI_DIR"

run "$ROOT_DIR/scripts/aidememo-napi-version.sh"

root_version="$(node -p "require('./package.json').version")"
if [[ -n "$EXPECT_VERSION" && "$root_version" != "$EXPECT_VERSION" ]]; then
    echo "expected aidememo-napi version $EXPECT_VERSION but package.json has $root_version" >&2
    exit 1
fi

if [[ "$SKIP_BUILD" != "1" ]]; then
    run npm install --no-audit --fund=false
    rm -f aidememo-napi.*.node
    run npm run build
fi

test -f "$NAPI_DIR/index.js"
test -f "$NAPI_DIR/index.d.ts"

expected_targets=(
    "aidememo-napi.darwin-arm64.node"
    "aidememo-napi.darwin-x64.node"
    "aidememo-napi.linux-arm64-gnu.node"
    "aidememo-napi.linux-x64-gnu.node"
    "aidememo-napi.win32-x64-msvc.node"
)

if [[ "$REQUIRE_ALL_TARGETS" == "1" ]]; then
    for bin_name in "${expected_targets[@]}"; do
        if [[ ! -f "$NAPI_DIR/$bin_name" ]]; then
            echo "missing prebuilt native binary: $NAPI_DIR/$bin_name" >&2
            exit 1
        fi
    done
fi

run node tests/smoke.js

rm -f aidememo-napi-*.tgz
if [[ "$MODE" == "publish" ]] && npm view "aidememo-napi@$root_version" version --json >/dev/null 2>&1; then
    record_skip "npm publish (aidememo-napi)" "aidememo-napi@$root_version already exists"
    exit 0
fi

publish_json=""
run_npm_publish_capture publish_json "npm publish ${publish_args[*]} (aidememo-napi)" "${publish_args[@]}"
run_labeled "validate publish payload" env PUBLISH_JSON="$publish_json" REQUIRE_ALL_TARGETS="$REQUIRE_ALL_TARGETS" python3 - <<'PY'
import json
import os

raw_payload = json.loads(os.environ["PUBLISH_JSON"])
if isinstance(raw_payload, dict) and "files" in raw_payload:
    payload = raw_payload
else:
    candidates = [
        value
        for value in raw_payload.values()
        if isinstance(value, dict) and "files" in value
    ]
    if len(candidates) != 1:
        raise SystemExit(f"could not find package payload in npm JSON: {raw_payload}")
    payload = candidates[0]
files = payload.get("files") or []
paths = {item.get("path") for item in files}
required = {"package.json", "README.md", "index.js", "index.d.ts"}
missing = sorted(required - paths)
if missing:
    raise SystemExit(f"publish payload missing required files: {missing}")

node_files = sorted(path for path in paths if path and path.endswith(".node"))
expected_targets = [
    "aidememo-napi.darwin-arm64.node",
    "aidememo-napi.darwin-x64.node",
    "aidememo-napi.linux-arm64-gnu.node",
    "aidememo-napi.linux-x64-gnu.node",
    "aidememo-napi.win32-x64-msvc.node",
]
if os.environ.get("REQUIRE_ALL_TARGETS") == "1":
    if node_files != expected_targets:
        raise SystemExit(
            f"bundled publish payload mismatch: expected {expected_targets}, got {node_files}"
        )
elif len(node_files) < 1:
    raise SystemExit("publish payload must include at least one .node binary")

pkg = payload.get("name", "aidememo-napi")
version = payload.get("version", "<unknown>")
size = payload.get("size", 0)
unpacked = payload.get("unpackedSize", 0)
print(
    "OK: npm publish payload package="
    f"{pkg}@{version} files={len(files)} node_files={','.join(node_files)} "
    f"size={size} unpacked={unpacked}"
)
PY
