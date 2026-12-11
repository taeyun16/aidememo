---
title: Install
description: Install AideMemo and verify the CLI.
---

# Install

The main binary is `aidememo`. It includes the CLI and MCP server.

## Prebuilt binary

The recommended installer downloads the latest macOS or Linux release for arm64
or x64, verifies it against the release SHA-256 manifest, and installs it to
`~/.local/bin` by default. It does not require a Rust toolchain.

```bash
curl -fsSL https://raw.githubusercontent.com/taeyun16/aidememo/main/scripts/install.sh | bash
```

Set `AIDEMEMO_INSTALL_DIR` to choose another destination or
`AIDEMEMO_VERSION=v0.1.0` to pin a release.

## From crates.io

```bash
cargo install aidememo-cli
```

## From Git

```bash
cargo install --git https://github.com/taeyun16/aidememo aidememo-cli
```

Verify the binary:

```bash
aidememo --help
aidememo stats
```

If your shell cannot find the command, add the installer destination or Cargo's
bin directory to your path:

```bash
export PATH="$HOME/.local/bin:$PATH"
export PATH="$HOME/.cargo/bin:$PATH"
```

## From a checkout

```bash
git clone https://github.com/taeyun16/aidememo.git
cd aidememo
mise install
cargo build -p aidememo-cli --release
export PATH="$PWD/target/release:$PATH"
```

For local development, the repo pins tool versions in `mise.toml`.

```bash
mise run changelog-release-check
mise run release-preflight
mise run cargo-package-readiness
mise run public-registry-smoke
mise run public-portability-check
mise run fresh-checkout-smoke
mise run docs-build
mise run ci-lint
mise run ci-test
```

The same release preflight is available in GitHub Actions as
`.github/workflows/release-preflight.yml` for a runner-backed pre-publish pass.
The clean-checkout onboarding path is also available as
`.github/workflows/fresh-checkout-smoke.yml`; it runs manually and on pull
requests that change the installer, CLI, core, or the smoke itself.

`changelog-release-check` is the fast release-note gate. It verifies that
`CHANGELOG.md` has been cut for the current workspace version before the broader
release preflight runs docs, registry, and workflow checks. The full release
preflight and `cargo-package-readiness` gate cover Rust publish dry-runs:
`aidememo-core` is verified first, and dependent Rust crates are checked only
after that core crate is published at the matching version.
`scripts/fresh-checkout-smoke.sh` copies the checkout to a temporary directory
without `target` or `node_modules`, builds the CLI, and verifies the deterministic
quickstart path.
`scripts/public-portability-check.py` rejects developer-specific macOS, Linux,
and Windows home paths from first-party tracked files so public examples and
workflows do not silently depend on one machine.
`public-registry-smoke` is a post-release plan by default; after a real
registry publish, run it with `AIDEMEMO_PUBLIC_REGISTRY_SMOKE_MODE=verify` to
install the public packages in temporary environments.

The native Python binding release path uses `uvx` to run the pinned `maturin`
build tool, so `mise install` is enough to reproduce the local wheel and
publish dry-run checks:

```bash
mise run python-pack-smoke
mise run python-publish-dry-run
```

The pure-Python agent package publish dry-runs use the local Python build
backend:

```bash
mise run agent-sdk-publish-dry-run
mise run hermes-publish-dry-run
```

## Store location

By default, AideMemo uses its configured local store. For examples and scripts,
you can pass an explicit store path:

```bash
aidememo --store ./memory.sqlite stats
aidememo --store ./memory.sqlite fact add "A first note" --entities Project
```

Using `--store` is useful for demos, tests, and per-project memory files.

Agent installation pins the resolved store path into the generated MCP command.
For isolated Codex accounts, install the same store into each profile while keeping
writer provenance separate:

```bash
aidememo --store ./_meta/wiki.sqlite mcp-install --target codex \
  --codex-home "$HOME/.codex-account-a" --actor-id codex:account-a \
  --codex-home "$HOME/.codex-account-b" --actor-id codex:account-b \
  --source-id project:my-app
```

See [`Share Memory Across Codex Profiles`](CODEX_MULTI_PROFILE.md) for the complete
handoff and concurrency pattern.

## Install into a coding agent and Rex

If you run coding agents inside the Rex terminal multiplexer, one command
installs the Rex Lua integration, promotes the default store to the shared
`~/.aidememo/store.sqlite` WAL database (`store.lock_retry_ms = 5000`), and
registers skills, user-scoped MCP servers, and `SessionStart` hooks for all
detected agents:

```bash
aidememo rex setup --force
```

See [`Rex Memory Layer`](REX.md) for 4-tier tab isolation, live-pane handoffs,
and multi-host cluster sync.

For individual agent installation without Rex, connect each agent using its
native surface:

| Agent | Install path |
|---|---|
| Claude Code | bundled plugin, or `mcp-install --target claude` plus `skill install --target claude` |
| Codex | `mcp-install --target codex` with optional repeated `--codex-home` profiles |
| Hermes Agent | `skill install --target hermes` plus `mcp-install --target hermes`, or the `hermes-aidememo` plugin |
| pi coding agent | `skill install --target pi`; there is no MCP step |
| Cursor / OpenClaw / OpenCode | their corresponding `mcp-install` target, with skills where supported |

See [`Coding Agent Setup`](CODING_AGENTS.md) for exact commands, profile
variables, plugin choices, and verification steps. The CLI can print its live
support matrix at any time:

```bash
aidememo mcp-install --list-targets
aidememo skill install --list-targets
```

## Recommended first check

Run this in a temporary directory:

```bash
STORE="$(mktemp -d)/wiki.sqlite"

aidememo --store "$STORE" fact add \
  "Decision: AideMemo stores typed project memory locally." \
  --type decision \
  --entities AideMemo

aidememo --store "$STORE" search "typed project memory"
```

You should see the fact you just added.
