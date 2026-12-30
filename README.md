<div align="center">
  <p>
    <a href="https://aidememo.taeyun.me"><img src="./website/static/img/aidememo-logo.png" alt="AideMemo logo" width="84" height="84"></a>
    &nbsp;&nbsp;&nbsp;
    <a href="https://www.superlogical.com/rex"><img src="./website/static/img/rex-icon.png" alt="Rex terminal icon" width="84" height="84"></a>
  </p>
  <h1 align="center">AideMemo</h1>
  <p><strong>Local-first Memory Layer for Rex and Coding Agents.</strong></p>
  <p>
    One Rust binary. One embedded SQLite 3.51 WAL store (FTS5 + JSONB + optional HNSW). Built for <a href="https://www.superlogical.com/rex">Rex</a> terminal topology and coding agents that need typed facts, graph traversal, temporal history, and CAS handoff pointers.
  </p>
  <p>
    <a href="https://github.com/taeyun16/aidememo/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/taeyun16/aidememo/actions/workflows/ci.yml/badge.svg?branch=main"></a>
    <a href="./docs/REX.md"><img alt="Built for Rex 1.0+" src="https://img.shields.io/badge/built%20for-Rex%201.0%2B-111827?style=flat-square"></a>
    <a href="./Cargo.toml"><img alt="Rust 1.95+" src="https://img.shields.io/badge/rust-1.95%2B-f46623?logo=rust&style=flat-square"></a>
    <a href="#architecture"><img alt="SQLite 3.51 WAL + FTS5 + JSONB" src="https://img.shields.io/badge/SQLite%203.51-WAL%20%2B%20FTS5%20%2B%20JSONB-0284c7?style=flat-square"></a>
    <a href="./Cargo.toml"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-0f766e?style=flat-square"></a>
    <a href="#install"><img alt="Install with Cargo" src="https://img.shields.io/badge/install-cargo%20install-2563eb?style=flat-square"></a>
  </p>
  <p>
    <a href="./packages/aidememo-agent-sdk/README.md"><img alt="Agent SDK: Python" src="https://img.shields.io/badge/agent%20SDK-Python-0891b2?style=flat-square"></a>
    <a href="./AGENTS.md"><img alt="29 MCP tools (stdio + HTTP)" src="https://img.shields.io/badge/MCP-29%20tools%20(stdio%20%2B%20HTTP)-7c3aed?style=flat-square"></a>
    <a href="#architecture"><img alt="Native bindings: Python | Node" src="https://img.shields.io/badge/native%20bindings-Python%20%7C%20Node-0f766e?style=flat-square"></a>
    <a href="./docs/EVIDENCE.md"><img alt="Measured agent UX and retrieval" src="https://img.shields.io/badge/measured-agent%20UX%20%2B%20retrieval-ca8a04?style=flat-square"></a>
    <a href="./COMPARE.md"><img alt="Compare with mem0 Graphiti Letta" src="https://img.shields.io/badge/compare-mem0%20%7C%20Graphiti%20%7C%20Letta-475569?style=flat-square"></a>
  </p>
</div>

<p align="center">
  <strong>English</strong> | <a href="./README.ko.md">한국어</a>
</p>

---

**AideMemo** (`aidememo`) is the local-first **Memory Layer** for
[Rex](https://www.superlogical.com/rex) and coding agents: **Claude Code**,
**Codex**, **Antigravity**, **Hermes**, **pi**, **Cursor**, **OpenClaw**, and
**OpenCode**. It stores project knowledge as typed facts, entities, and temporal
relations in a single embedded **SQLite 3.51 WAL** file and hands tracked
work across panes, accounts, and hosts without copying chat logs.

## Clean 3-Layer Architecture

| Layer | Component | Responsibility |
|---|---|---|
| **Execution Plane** | [**Rex**](https://www.superlogical.com/rex) (`>= 1.0.1`) | 4-tier topology (`Host -> Session -> Tab -> Pane`), `OSC 7501` status badges, `OSC 7577` session restore, Lua command palette (`plugins/rex`), and live-pane wakeup (`rex send`). |
| **Memory + Pointer Plane** | **AideMemo** (`aidememo`) | Embedded SQLite 3.51 WAL store (`aidememo-core`), FTS5 BM25 + JSONB analytics + optional HNSW, temporal validity (`as_of` / `supersede`), and compare-and-swap (CAS) handoff pointers. |
| **Coding Agents** | Claude Code, Codex, Antigravity, Hermes, pi, Cursor, OpenClaw, OpenCode | Read and write memory via `29 MCP tools` (stdio/HTTP), `aidememo-agent-sdk` (Python), CLI (`47 CLI commands`, `105 CLI subcommands`), or Python/Node native bindings. |

> **Scope boundary:** High-level **Fleet Control** (queues, leases, retries,
> board policy) belongs **above AideMemo**. The default memory loop makes **no
> external LLM API calls**; remote extraction, embedding, and rerank services
> are explicit opt-ins.

## Zero-Config Rex Onboarding

Wire Rex and every detected coding agent on your host in two lines:

```bash
aidememo rex setup --force
rex config reload
```

`aidememo rex setup --force` installs `~/.config/rex/aidememo.lua` and
`aidememo-events.lua`, promotes the default store to `~/.aidememo/store.sqlite`
(SQLite 3.51 WAL with `store.lock_retry_ms = 5000`), isolates each Rex Tab to
`rex-tab:<window_id>` via `$REX_BLOCK`, and configures detected agents with
bundled skills, MCP entries, and `SessionStart` hooks.

```bash
# Inspect and link Rex's 4-tier topology (Host -> Session -> Tab -> Pane)
aidememo rex sessions
aidememo rex tabs [--session Future]
aidememo rex move-tab "Build Tab" --to Future
aidememo rex link "Future:Build Tab"

# Hand off a tracked session to a live Rex pane or offload to a spare host
aidememo handoff send reviewer --rex-wake --focus "Review Redis patch" --done-when "Tests pass"
aidememo handoff run --via rex codex-two
aidememo rex hosts --probe
aidememo handoff send reviewer --rex-host auto --rex-session Future --rex-spawn window --with-patch \
  --focus "Run full integration suite" --done-when "All tests pass and fact recorded"
```

See [Rex Integration Guide](docs/REX.md) and
[Tracked Workflow Handoff](docs/HANDOFF.md) for palette actions, git worktree
isolation, CAS claim tokens, and multi-host cluster setup.

### Share memory across tabs in one workspace

```bash
aidememo project create my-app --path "$HOME/.aidememo/store.sqlite" --workspace "$PWD"
```

For source-aware CLI commands and stdio MCP, the deepest registered workspace
containing the process directory supplies the source name (`my-app`) when the
store also matches. Start MCP in the workspace or pass `source_id` explicitly.
Explicit sources, environment overrides and bound Rex sessions take precedence.
Registration leaves the default store unchanged. The Rex startup hook shows
one current pin and up to two recent updates when a pin exists.
For registered workspace sources, search, query and fact list default to current facts.
Use MCP `current_only: false` to review superseded entries.
Use `aidememo project remove my-app` to remove the mapping and keep the data.

### Share project memory across two machines

Check that `aidememo rex --help` lists `memory` and `share` in your checkout build.
Open **View Pane Memory** in Rex to check scope and **Review Memory…** to review
suggestions. **Project Sharing…** and `aidememo rex share status` show the last exchange.

After [pairing two machines](docs/REX.md#share-selected-projects-between-two-trusted-machines),
run `aidememo rex share sync` on the client to exchange decisions, lessons and
conventions for mutually selected projects by default. The separate `aidememo rex sync`
command pushes and pulls changes across all sources without project filters.

## Install

The default binary ships with bundled **SQLite 3.51 WAL** (FTS5 + JSONB) and
needs no external database or C++ compiler:

```bash
# Prebuilt CLI and MCP server (macOS / Linux, arm64 / x64)
curl -fsSL https://raw.githubusercontent.com/taeyun16/aidememo/main/scripts/install.sh | bash

# Or build with Cargo (MSRV 1.95; optional: --features s3 | --features fastembed)
cargo install aidememo-cli
cargo install --path crates/aidememo-cli
```

Python SDK and native bindings (`aidememo-python` / `aidememo-napi`) are also
published on PyPI and npm:

```bash
python -m pip install aidememo-agent-sdk
python -m pip install "aidememo-agent-sdk[binding]"
npm install aidememo-napi
```

> For [unreleased features](CHANGELOG.md) added after the
> [`v0.2.2`](https://github.com/taeyun16/aidememo/releases/tag/v0.2.2) tag, run
> `cargo install --locked --path crates/aidememo-cli` from this checkout.
> A build can report the same version number as the tag and offer more commands.

## Quickstart & Agent Setup

Verify the zero-token workflow locally or exercise the core primitives directly:

```bash
scripts/demo-workflow.sh            # seeds temp store, starts sparse ticket, prints recovered context

aidememo init ./my-wiki
aidememo fact add "Use Redis Cluster for cache HA" --type decision --entities Redis,Cache
aidememo query "Redis cache" --bm25-only
aidememo analytics stats            # SQLite 3.51 JSONB analytics
```

For code-executing agents, compose memory in Python via `aidememo-agent-sdk`:

```python
from aidememo_agent import Memory

mem = Memory.open(source_id="research-alpha")
rows = mem.search_rows(["release preflight decisions", {"query": "lock retry lessons", "topic": "Shared store"}])
coverage = mem.coverage_by(rows, ["fact_type"])
mem.remember([{"content": "Lesson: source-scoped fanout avoids cross-agent leakage.", "fact_type": "lesson", "entities": ["aidememo"]}])
```

| Agent / Terminal | Recommended setup |
|---|---|
| **Rex Terminal** | `aidememo rex setup --force` + `rex config reload` (`plugins/rex`) |
| **Claude Code** | `plugins/claude` plugin, or `mcp-install --target claude` + `skill install --target claude` |
| **Codex** | `mcp-install --target codex` (supports isolated `--codex-home` profiles) |
| **Antigravity** | Auto-configured by `aidememo rex setup --force`, or `~/.agents/skills/aidememo` |
| **Hermes Agent** | `skill install --target hermes` + `mcp-install --target hermes`, or `plugins/hermes` |
| **pi coding agent** | `skill install --target pi` (no MCP step required) |
| **Cursor / OpenClaw / OpenCode** | `mcp-install --target <agent>`, with skills where supported |

See [`docs/CODING_AGENTS.md`](docs/CODING_AGENTS.md) for profile variables and
troubleshooting.

## Architecture

**`aidememo-core` is the Single Source of Truth (SSOT) for all writes** on top
of embedded **SQLite 3.51 WAL** (`hot.sqlite` + optional cold archive), with
FTS5 BM25, JSONB analytics, and derived semantic HNSW vectors.

```mermaid
flowchart TB
    subgraph access["Rex Execution Plane and Agent Entry Points"]
        rex["Rex Terminal<br/>Host -> Session -> Tab -> Pane"]
        agent["Claude Code / Codex / Antigravity / Hermes / pi / Cursor / OpenClaw / OpenCode"]
        sdk["aidememo-agent-sdk"]
        mcp["MCP (29 tools)<br/>stdio / HTTP"]
        cli["CLI<br/>query / search / rex / handoff"]
        bindings["Python / Node"]
        rex --> cli
        agent --> sdk
        agent --> mcp
    end

    subgraph default_path["Default local path - no external LLM API"]
        core["aidememo-core"]
        write_path["Typed writes<br/>graph + lifecycle + CAS handoff"]
        store[("SQLite 3.51 WAL<br/>FTS5 + JSONB")]
        bm25["BM25 lexical probe (FTS5)"]
        auto_gate{"Lexical evidence strong?"}
        semantic["Semantic HNSW<br/>model2vec by default"]
        ranked["Ranked facts / context"]
        core --> write_path --> store
        core --> bm25 --> auto_gate
        auto_gate -->|yes| ranked
        auto_gate -->|weak or CJK| semantic --> ranked
    end

    subgraph optional_models["Opt-in local model sidecars - downloaded separately"]
        privacy_model["OpenAI Privacy Filter<br/>redact / block on write"]
        external_embed["External embedding provider<br/>TEI / lfm-sidecar / OpenAI"]
        external_rerank["External reranker<br/>TEI / LFM ColBERT"]
    end

    sdk --> core
    mcp --> core
    cli --> core
    bindings --> core
    external_embed -. "optional embedding provider" .-> semantic
    external_rerank -. "optional rerank" .-> ranked
    privacy_model -. "pre-persistence policy" .-> write_path
```

Opt-in local MLX sidecars (`lfm-sidecar`, ColBERT reranking, LoRA `fact_type_hint`,
and MLX Privacy Filter) are detailed in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)
and [`docs/OPERATIONS.md`](docs/OPERATIONS.md#pick-embedding-mode).

| Component | Path | Purpose |
|---|---|---|
| `aidememo-core` | `crates/aidememo-core` | SQLite 3.51 WAL store, FTS5 BM25, JSONB analytics, HNSW, graph, CAS handoff ledger |
| `aidememo-cli` | `crates/aidememo-cli` | CLI (`47 CLI commands`, `105 CLI subcommands`), Rex integration, stdio & HTTP MCP (`29 MCP tools`) |
| `aidememo-python` / `aidememo-napi` | `crates/aidememo-{python,napi}` | Native in-process Python (PyO3) and Node.js (N-API) bindings |
| `aidememo-agent-sdk` | `packages/aidememo-agent-sdk` | Python composition SDK (`Memory.open`, `search_rows`, handoff, `aidememo-worker-lane`) |
| `plugins/{rex,claude,hermes}` | `plugins/` | Rex Lua module/events, Claude Code plugin, Hermes Kanban bridge plugin |

## Documentation & Reference

Full docs live at **`https://aidememo.taeyun.me/`** ([한국어](https://aidememo.taeyun.me/ko/) / [`website/`](website/)).

| Topic | Guide |
|---|---|
| Rex 4-Tier Topology & Sync | [`docs/REX.md`](docs/REX.md), [`aidememo-skill/setup-rex.md`](aidememo-skill/setup-rex.md) |
| Tracked Handoff & Multi-Profile | [`docs/HANDOFF.md`](docs/HANDOFF.md), [`docs/CODEX_MULTI_PROFILE.md`](docs/CODEX_MULTI_PROFILE.md) |
| CLI, MCP & Agent Workflows | [`docs/CLI.md`](docs/CLI.md), [`docs/MCP.md`](docs/MCP.md), [`docs/AGENT_WORKFLOWS.md`](docs/AGENT_WORKFLOWS.md), [`AGENTS.md`](AGENTS.md) |
| Architecture, Ops & Branches | [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md), [`docs/OPERATIONS.md`](docs/OPERATIONS.md), [`docs/BRANCHES.md`](docs/BRANCHES.md), [`docs/SHARED_MEMORY.md`](docs/SHARED_MEMORY.md) |
| Benchmarks & Claim Boundaries | [`docs/EVIDENCE.md`](docs/EVIDENCE.md), [`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md) |
| System Comparison & References | [`COMPARE.md`](COMPARE.md) (Mem0, Letta, Graphiti/Zep, OMEGA, beads, LongMemEval, SkillOpt) |
| Releases & Scripts Inventory | [`docs/RELEASE.md`](docs/RELEASE.md), [`scripts/README.md`](scripts/README.md) |

## Repository & Community

```text
crates/           aidememo-core, aidememo-cli, aidememo-python, aidememo-napi
packages/         aidememo-agent-sdk (Python SDK + aidememo-worker-lane)
plugins/          rex, claude, hermes integrations
aidememo-skill/   Agent skill and setup guides (English / Korean)
docs/ & website/  Docusaurus documentation source and static site
scripts/          Install, release, verification, and CI helpers
```

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
See [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md),
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), and [SUPPORT.md](SUPPORT.md).
