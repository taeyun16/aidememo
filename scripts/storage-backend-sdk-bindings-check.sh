#!/usr/bin/env bash

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TOOLCHAIN="${AIDEMEMO_CI_TOOLCHAIN:-$(sed -n 's/^channel = "\(.*\)"/\1/p' "$ROOT_DIR/rust-toolchain.toml" | head -n1)}"

cargo_cmd=(cargo)
if [[ -n "${TOOLCHAIN}" ]]; then
    cargo_cmd+=("+${TOOLCHAIN}")
fi

run() {
    echo "==> $*"
    "$@"
}

run "${cargo_cmd[@]}" check -p aidememo-python
run "${cargo_cmd[@]}" test -p aidememo-napi
run "${cargo_cmd[@]}" check -p aidememo-python --no-default-features --features sqlite
run "${cargo_cmd[@]}" test -p aidememo-napi --no-default-features --features sqlite

echo "storage backend SDK bindings check ok"
