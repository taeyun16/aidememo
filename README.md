<div align="center">
  <p>
    <a href="https://aidememo.taeyun.me"><img src="./website/static/img/aidememo-logo.png" alt="AideMemo logo" width="84" height="84"></a>
    &nbsp;&nbsp;&nbsp;
    <a href="https://www.superlogical.com/rex"><img src="./website/static/img/rex-icon.png" alt="Rex terminal icon" width="84" height="84"></a>
  </p>
  <h1 align="center">AideMemo</h1>
  <p><strong>Local-first Memory Layer for Rex and Coding Agents.</strong></p>
  <p>
    One Rust binary. One SQLite 3.51 WAL store (FTS5 + JSONB + optional HNSW). Built for <a href="https://www.superlogical.com/rex">Rex</a> terminal topology and coding agents that need typed facts, graph traversal, temporal history, and auditable handoff pointers.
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
    <a href="./docs/MEASUREMENTS.md"><img alt="Measured agent UX and retrieval" src="https://img.shields.io/badge/measured-agent%20UX%20%2B%20retrieval-ca8a04?style=flat-square"></a>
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
**OpenCode**. It stores project knowledge as typed facts linked to entities and
relations in a single embedded **SQLite 3.51 WAL** database (with FTS5 BM25,
JSONB analytics, temporal validity windows, and optional HNSW vectors), and
moves tracked work cleanly across panes, accounts, and hosts without copying chat
transcripts.

## Clean 3-Layer Architecture

AideMemo keeps responsibilities strictly separated across three layers:

| Layer | Component | Responsibility |
|---|---|---|
| **Execution Plane** | [**Rex**](https://www.superlogical.com/rex) (`>= 1.0.1`) | 4-tier terminal topology (`Host -> Session -> Tab -> Pane`), `OSC 7501` status badges, `OSC 7577` session restore, Lua command palette (`plugins/rex`), and live-pane wakeup (`rex send`). |
| **Memory + Handoff Pointer Plane** | **AideMemo** (`aidememo`) | Low-level SQLite 3.51 WAL memory store (`aidememo-core`), FTS5 + JSONB + optional HNSW retrieval, temporal validity (`as_of` / `supersede`), and compare-and-swap (CAS) handoff session pointers. |
| **Coding Agents** | Claude Code, Codex, Antigravity, Hermes, pi, Cursor, OpenClaw, OpenCode | Consume and update working memory via MCP (`29 MCP tools` over stdio/HTTP), `aidememo-agent-sdk` (Python), CLI (`47 CLI commands`, `103 CLI subcommands`), or native Python/Node bindings. |

> **Scope boundary:** High-level **Fleet Control** (task queues, worker
> supervision, retry/lease scheduling, board state, and fleet policy) belongs
> **above AideMemo**. AideMemo is deliberately not a hosted memory SaaS, a full
> agent runtime, a fleet scheduler, or a vector database you have to operate.
> Its default memory loop makes no external LLM API calls; remote extraction,
> embedding, and rerank services are explicit opt-ins.

## Zero-Config Rex Onboarding

One command wires Rex and every installed coding agent on your host:

```bash
aidememo rex setup --force
rex config reload
```

`aidememo rex setup --force` installs `~/.config/rex/aidememo.lua` and
`aidememo-events.lua`, promotes the default unconfigured store to
`~/.aidememo/store.sqlite` (SQLite 3.51 WAL with `store.lock_retry_ms = 5000`),
scopes every Rex Tab to `rex-tab:<window_id>` via `$REX_BLOCK`, and configures
detected agents (`claude`, `codex`, `cursor`, `opencode`, `antigravity`, `pi`,
and more) with bundled skills, MCP registration, and `SessionStart` hooks.

### 4-tier topology, live-pane handoff, and spare-host offload

```bash
# 1. Inspect and connect Rex's 4-tier topology (Host -> Session -> Tab -> Pane)
aidememo rex sessions
aidememo rex tabs [--session Future]
aidememo rex move-tab "Build Tab" --to Future
aidememo rex link "Future:Build Tab"

# 2. Hand off a tracked session to a live Rex pane or spawn a worker via Rex
aidememo handoff send reviewer --rex-wake \
  --focus "Review the Redis timeout patch" \
  --done-when "Focused tests pass and finding recorded"
aidememo handoff run --via rex codex-two

# 3. Probe cluster capacity and offload work with uncommitted patches to a spare host
aidememo rex hosts --probe
aidememo handoff send reviewer \
  --rex-host auto --rex-session Future --rex-spawn window --with-patch \
  --focus "Run full integration suite on spare host" \
  --done-when "All tests pass and result fact recorded"

# 4. Primary / Client multi-host SQLite WAL cluster sync
aidememo rex promote --port 3030 --rex-host primary-box
aidememo rex join --rex-host primary-box --port 3030 --tunnel --token-file ~/.aidememo/primary.token
aidememo rex sync
```

See the [Rex Integration Guide](docs/REX.md) and the standalone setup guides
([English](aidememo-skill/setup-rex.md) / [한국어](aidememo-skill/setup-rex.ko.md))
for palette actions, `OSC 7501` / `OSC 7577` hooks, git worktree isolation, and
multi-host cluster setup.

### Hand off the work, not the chat

When ownership changes, AideMemo hands a bounded pointer for the active session
to a named coding-agent account or Rex pane with an explicit `focus` and
`done_when`, then links the returned evidence back to the same session:

```bash
eval "$(aidememo session new 'Review the Redis timeout patch')"
export AIDEMEMO_ACTOR_ID=codex-one
aidememo agent add codex-two --type codex --home /path/to/codex-two-home --workspace "$PWD"
aidememo handoff send codex-two --focus "Review the patch" --done-when "Tests pass and findings are recorded"
aidememo handoff run codex-two
aidememo handoff show handoff-...
```

No transcript copy, vendor chat id, or hidden model state is transferred.
[Follow the handoff guide](docs/HANDOFF.md) for the receiver lifecycle and
operational boundaries.

```mermaid
flowchart TB
    subgraph access["Rex Execution Plane and Agent Entry Points"]
        rex["Rex Terminal<br/>Host -> Session -> Tab -> Pane"]
        agent["Claude Code / Codex / Antigravity / Hermes / pi / Cursor / OpenClaw / OpenCode"]
        human["CLI user"]
        sdk["aidememo-agent-sdk"]
        mcp["MCP (29 tools)<br/>stdio / HTTP"]
        cli["CLI<br/>query / search / rex / handoff"]
        bindings["Python / Node"]
        rex --> cli
        agent --> sdk
        agent --> mcp
        human --> cli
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
        external_embed["External embedding provider<br/>TEI-compatible / OpenAI-compatible"]
        external_rerank["External reranker<br/>TEI-compatible"]
    end

    sdk --> core
    mcp --> core
    cli --> core
    bindings --> core
    external_embed -. "optional embedding provider" .-> semantic
    external_rerank -. "optional rerank" .-> ranked
    privacy_model -. "pre-persistence policy" .-> write_path
```

Solid arrows are the shipped default path. Dotted arrows are local, opt-in
model integrations: they are not bundled into the Rust binary and do not
require an external LLM API.

## Local SLM Extensions (Opt In)

AideMemo treats small local models as bounded specialists around a deterministic
memory core, not as the memory engine itself. The default remains explicit
typed writes plus BM25-first auto-hybrid retrieval; each model below must be
downloaded and configured separately.

| Role | Local model | Placement and safety boundary |
|---|---|---|
| First-stage semantic fallback | `mlx-community/LFM2.5-Embedding-350M-4bit` | Set `model.provider=lfm-sidecar`; weak or CJK BM25 probes can promote through the existing HNSW path. Keep a daemon warm so model load is paid once. This is not a global embedding replacement. |
| Candidate rerank | `mlx-community/LFM2.5-ColBERT-350M-4bit` | Reorder a high-recall candidate set through a compatible local sidecar. It is off by default because candidate recall and latency must be measured first. |
| Fact-type assistance | `LiquidAI/LFM2.5-1.2B-Instruct-MLX-4bit` + LoRA | Produce confidence-gated `fact_type_hint` values from reviewed shadow logs. Hints never overwrite an explicit caller-provided type and are not automatic writes. |
| Write-time privacy | OpenAI Privacy Filter MLX `mxfp4` | Report, redact, or block sensitive spans before persistence. It is a separate opt-in policy because its latency and failure policy differ from retrieval. |

See [Pick embedding mode](docs/OPERATIONS.md#pick-embedding-mode) for setup and
[LFM model placement strategy](docs/MEASUREMENTS.md#lfm-model-placement-strategy)
for the measured placement boundaries.

## Why AideMemo

| Need | What AideMemo gives you |
|---|---|
| Rex terminal topology memory | `aidememo rex setup --force` binds `Host -> Session -> Tab -> Pane` (`$REX_BLOCK`) to isolated `rex-tab:<window_id>` namespaces with symmetric tab linking and multi-host cluster sync. |
| Cross-agent and cross-pane handoff | `aidememo_handoff` / `aidememo handoff send` passes a CAS session pointer (`--rex-wake`, `--via rex`, or `--rex-host auto --with-patch`) without copying vendor chat logs. |
| Local agent memory | Single binary + single embedded SQLite 3.51 WAL store (FTS5 + JSONB + optional HNSW). No Postgres, Qdrant, Neo4j, or hosted vendor. |
| Agent-friendly SDK memory | `aidememo-agent-sdk` gives code-executing agents `Memory.open`, `search_rows`, `coverage_by`, `aggregate_many`, and `remember`. |
| Zero-token default path | Default capture, typed writes, BM25-first search, and MCP/SDK reads run locally with no external LLM API calls. |
| Opt-in local SLMs and privacy | MLX LFM sidecars can assist weak-query retrieval, candidate reranking, and shadow `fact_type_hint` typing; OpenAI Privacy Filter guards writes locally. |
| More than vector recall | Typed facts, entities, relations, graph traversal, temporal validity (`as_of` / `supersede`), and JSONB analytics (`aidememo analytics`). |
| Multiple Codex / Claude profiles | Pin one store across isolated `CODEX_HOME` or `CLAUDE_CONFIG_DIR` profiles, keep `actor_id` provenance, and link resumed workflow sessions without sharing login state. |
| Tool-builder embedding | Python (`aidememo-python`) and Node (`aidememo-napi`) bindings call `aidememo-core` in process. |

## Install

Featured use cases: [Rex terminal integration](docs/REX.md) and
[share one project memory across isolated Codex profiles](docs/CODEX_MULTI_PROFILE.md).

### Default Install (SQLite 3.51 WAL, no external dependencies)

The default binary includes bundled SQLite (FTS5 + JSONB) and runs with no C++ compiler required:

```bash
# Install the prebuilt CLI and MCP server (macOS / Linux, arm64 / x64)
curl -fsSL https://raw.githubusercontent.com/taeyun16/aidememo/main/scripts/install.sh | bash

# Or build and install from crates.io
cargo install aidememo-cli

# Or install the latest main branch
cargo install --git https://github.com/taeyun16/aidememo aidememo-cli

# Or install from a local checkout
cargo install --path crates/aidememo-cli
```

The binary is `aidememo`. Add `~/.cargo/bin` to your `PATH` if needed.

### Optional Cargo Features

Build with additional features when needed:

```bash
# Optional S3 backup/restore (AWS S3, R2, MinIO)
cargo install --path crates/aidememo-cli --features s3

# Optional fastembed (ONNX-backed BGE models)
cargo install --path crates/aidememo-cli --features fastembed
```

The workspace MSRV is `1.95`. CI and local development versions are pinned in
[`mise.toml`](mise.toml); run `mise install` from a checkout to use the pinned
toolchain versions.

Public packages are available as `aidememo-cli` on
[crates.io](https://crates.io/crates/aidememo-cli),
[`aidememo-agent-sdk`](https://pypi.org/project/aidememo-agent-sdk/) and
[`aidememo-python`](https://pypi.org/project/aidememo-python/) on PyPI, and
`aidememo-napi` on [npm](https://www.npmjs.com/package/aidememo-napi). See the
[v0.1.0 release](https://github.com/taeyun16/aidememo/releases/tag/v0.1.0) for
release notes and prebuilt standalone CLI archives verified with `SHA256SUMS`.

Language SDKs and native bindings install directly from PyPI and npm:

```bash
python -m pip install aidememo-agent-sdk
python -m pip install "aidememo-agent-sdk[binding]"  # optional native Python fast path (aidememo-python)
npm install aidememo-napi                            # native Node.js binding
```

> **Release boundary:** the public v0.1.0 CLI, `aidememo-agent-sdk`, and
> `hermes-aidememo` packages provide the baseline memory surface, while Rex
> topology commands, CAS handoff pointers, and worker-lane additions live under
> [`Unreleased`](CHANGELOG.md). Until the next release, install from a `main`
> checkout (`cargo install --path crates/aidememo-cli`).

## Documentation Site

The static product and documentation site lives in [`website/`](website/) and
renders [`docs/`](docs/) with Docusaurus at `https://aidememo.taeyun.me/`
(Korean under `/ko/`), with an in-browser local search index.

```bash
mise run docs-install
mise run docs-start
mise run docs-build
npm --prefix website run serve   # test the production-only search index

# Korean local preview, translation drift check, and message refresh
mise run docs-start-ko
mise run docs-i18n-check
npm --prefix website run write-translations:ko
```

`.github/workflows/pages.yml` validates and uploads the production build to
GitHub Pages on `main`.

## 60-Second Quickstart

From a checkout, verify the zero-token workflow in one command:

```bash
scripts/demo-workflow.sh
```

It creates a temporary SQLite store, seeds one Redis decision / lesson / error,
and starts a sparse ticket. Expected result: `OK: sparse ticket recovered
decision + lesson + error context`.

Then try the primitives by hand:

```bash
aidememo init ./my-wiki
aidememo fact add "Decided to use Redis Cluster for cache HA" \
  --type decision \
  --entities Redis,Cache

aidememo query "Redis cache"
aidememo recent -n 10
aidememo graph --from Redis --depth 2 --format mermaid
```

If you use Rex, run `aidememo rex setup --force && rex config reload` to
bootstrap Rex and all detected coding agents at once. Otherwise, register MCP
for an individual agent:

```bash
aidememo init --agent codex ./my-wiki
aidememo mcp-install --target codex --source-id my-project --actor-id codex-one

# Claude Code
aidememo mcp-install --target claude --source-id my-project
```

### Coding agent setup

| Agent / Terminal | Recommended install |
|---|---|
| Rex Terminal | `aidememo rex setup --force` + `rex config reload` (`plugins/rex`) |
| Claude Code | `plugins/claude` plugin, or `mcp-install --target claude` + `skill install --target claude` |
| Codex | `mcp-install --target codex`; supports repeated isolated `--codex-home` profiles |
| Antigravity | Detected automatically by `aidememo rex setup --force`, or shared `~/.agents/skills/aidememo` |
| Hermes Agent | `skill install --target hermes` + `mcp-install --target hermes`, or `plugins/hermes` (`hermes-aidememo`) |
| pi coding agent | `skill install --target pi`; pi intentionally has no MCP step |
| Cursor / OpenClaw / OpenCode | `mcp-install --target <agent>`, with skills where supported |

See [`docs/CODING_AGENTS.md`](docs/CODING_AGENTS.md) for exact commands,
profile variables, verification, and troubleshooting. Standalone guides are
available in English and Korean:

- [Rex Terminal](aidememo-skill/setup-rex.md) / [한국어](aidememo-skill/setup-rex.ko.md)
- [Claude Code](aidememo-skill/setup-claude-code.md) / [한국어](aidememo-skill/setup-claude-code.ko.md)
- [Codex](aidememo-skill/setup-codex.md) / [한국어](aidememo-skill/setup-codex.ko.md)
- [Hermes Agent](aidememo-skill/setup-hermes.md) / [한국어](aidememo-skill/setup-hermes.ko.md)
- [pi coding agent](aidememo-skill/setup-pi.md) / [한국어](aidememo-skill/setup-pi.ko.md)

## Agent Entry Points

Most agent turns should start with one memory read and only branch when the
question shape requires it:

| Task shape | Use | Why |
|---|---|---|
| New issue, ticket, PR, or automation trigger | `aidememo_workflow_start` / `aidememo workflow start` | Creates a tracked session, stores the trigger, and returns decisions, lessons, errors, recent facts, and search hits. |
| Opening a normal interactive turn | `aidememo_context` | One MCP round-trip for pinned facts, personalisation, recent activity, and topic context. |
| Follow-up topic dive | `aidememo_query` | Lighter topic retrieval when pinned/recent context is already loaded. |
| Exact totals, counts, date sets, or timelines | `aidememo_aggregate` | Deterministic arithmetic over matching facts; use it as insurance for cross-fact counting, not for simple recall. |
| Learned a durable fact | `aidememo_fact_add` / `aidememo_fact_add_many` | Store typed memory explicitly; omitted `fact_type` uses deterministic strong-cue inference, and `session_id` keeps follow-up facts on the workflow thread. |
| Resuming a long workflow | `aidememo_session_canvas` / `aidememo session canvas` / SDK `session_canvas()` | Fetch a bounded Markdown + Mermaid map of the session with fact-id drill-down instead of injecting the whole thread. |
| Routing work across panes, accounts, or hosts | `aidememo_handoff` + `aidememo_handoff_inbox` / CLI `handoff` / SDK handoff methods | Dispatch a CAS session pointer across Rex panes/hosts, Codex → Claude Code, Hermes Kanban → external Codex, or `codex-one` → `codex-two`. |
| Preparing project context | `aidememo_profile_export` / `aidememo profile export` / SDK `project_profile()` | Generate a read-only `project_profile.md` text view from current typed facts; the SQLite store remains the source of truth. |

The agent-facing memory profile itself is treated as an auditable artifact.
[`docs/SKILLOPT_LITE.md`](docs/SKILLOPT_LITE.md) describes the
SkillOpt-inspired loop, and `scripts/skillopt-lite-check.sh` gates candidate
`SKILL.md` / memory-profile edits before they are accepted.

## Tracked Workflow Handoff

> This section documents the unreleased `main` branch. The automatic receiver
> path uses `cargo install --path crates/aidememo-cli` and
> `python -m pip install -e ./packages/aidememo-agent-sdk`; verify with
> `aidememo-worker-lane --help`.

The unit of continuity is a tracked workflow, not a static profile or copied
chat. Shared memory is always available; use handoff deliberately when a named
worker or Rex pane should take ownership and return evidence:

```bash
aidememo agent add codex-two --type codex \
  --home /path/to/codex-two-home --workspace "$PWD" \
  --source-id release-team

AIDEMEMO_ACTOR_ID=codex-one aidememo handoff send codex-two \
  --focus "Verify package metadata, then run release preflight" \
  --done-when "The installed wheel matches workspace metadata and preflight passes"

# In the second Codex terminal, or via Rex pane orchestration:
aidememo handoff run --via rex codex-two

# Inspect returned result fact or operational board:
aidememo handoff show handoff-...
aidememo handoff board --stale-after 1h --include-completed
```

[Follow the five-step handoff guide](docs/HANDOFF.md) for the shortest path.

<details>
<summary>Protocol, CAS claim tokens, Rex offload, and Hermes Kanban composition</summary>

`send` infers the current session from `AIDEMEMO_SESSION_ID` (or the active Rex
Tab binding), the sender from `AIDEMEMO_ACTOR_ID`, and the receiving runtime,
workspace, and default source scope from `codex-two`. Lower-level explicit
route fields remain available when an orchestrator needs them:

```bash
aidememo session handoff "$AIDEMEMO_SESSION_ID" \
  --from-actor codex-one \
  --to-actor codex-two \
  --from codex/coding \
  --to codex/reviewer \
  --source-id release-team \
  --focus "Verify package metadata, then run release preflight" \
  --done-when "The installed wheel matches workspace metadata and preflight passes" \
  --dispatch

AIDEMEMO_ACTOR_ID=codex-two aidememo handoff inbox --source-id release-team
AIDEMEMO_ACTOR_ID=codex-two aidememo handoff accept handoff-...
aidememo handoff outbox --actor-id codex-one
aidememo handoff show handoff-...
```

Identifiers have deliberately separate jobs: `session_id` is task continuity,
`source_id` is the project/tenant retrieval scope (such as `rex-tab:<window_id>`),
`actor_id` is a non-secret installation alias, and agent/profile fields
describe the runtime role. Without `--dispatch`, handoff remains a read-only
preview. With it, the receiver pulls a small pointer record and `accept` renders
the context packet from the current session without copying chat payloads.

**This is intentionally not Kafka, a job queue, or Fleet Control.** AideMemo has
no topics, offsets, consumer groups, renewable leases, delivery retries, or
exactly-once broker semantics. Concurrent state writers use compare-and-swap
(CAS) revisions, and automatic workers carry a unique claim token so another
worker cannot reuse an active claim. High-level scheduling, retry policy, and
fleet supervision belong above AideMemo (for example, in Hermes Kanban or an
external orchestrator).

When offloading across Rex hosts (`--rex-host auto --with-patch`), AideMemo
probes host CPU load, free RAM, and active panes via `aidememo rex hosts --probe`,
creates an isolated worktree or branch patch on the spare host, and delivers
only the CAS pointer and patch bundle to the target Rex window or pane.

Agents without an automatic adapter (for example `cursor-review`) can still join
with `--type manual` using CLI, MCP, or SDK `inbox` / `accept` / `heartbeat` /
`return`.

### Hermes Kanban composition

Hermes Kanban and AideMemo have complementary ownership. Kanban is the
canonical task state machine (cards, dependencies, atomic claims, retries,
heartbeats, worker runs, completion). AideMemo owns durable semantic memory and
cross-boundary handoff pointers when work leaves the Hermes board.

Run `scripts/demo-agent-handoff.sh` for a zero-token Codex/coding →
Hermes/reviewer smoke of this path. Scenarios P, Q, R, and S verify `4/4`
critical evidence preservation, `82.8%` packet reduction vs raw session JSON,
zero neighbouring-source leakage, exclusive CAS claim tokens, and shell-free
`aidememo-worker-lane` execution.

</details>

## Common Workflows

### Search and recall

```bash
aidememo search "cache policy" -l 5
aidememo search "레디스 장애 원인" -l 5       # auto-hybrid promotes only weak lexical/CJK probes when vectors are ready
aidememo search "cache policy" --bm25-only    # deterministic lexical fast path
aidememo search "cache policy" --hybrid       # force semantic on every query
aidememo query "Redis" --bm25-only            # deterministic context pack
aidememo query "Redis" --mode hybrid          # richer context, may use semantic retrieval
aidememo overview
```

For optional Mac-local experiments, AideMemo can connect an MLX LFM embedding
model through the TEI-compatible `lfm-sidecar` provider behind the default
BM25-first auto-hybrid gate. See
[Pick embedding mode](docs/OPERATIONS.md#pick-embedding-mode) and
[Evidence](docs/EVIDENCE.md#model-placement) for setup and measured boundaries.

### Write durable memory and query JSONB analytics

```bash
aidememo fact add "Use LRU for Redis edge caches" \
  --type convention \
  --entities Redis,Cache

aidememo fact supersede <OLD_ID> <NEW_ID> [--source-id ID]
aidememo edit fact <ID> --append "Confirmed in load test"

# Local SQLite JSONB fact analytics (zero external dependencies)
aidememo analytics stats
aidememo analytics report
```

### Keep agent memories isolated in one store

```bash
aidememo fact add "Agent A prefers bm25 first" --entities Retrieval --source-id agent-a
aidememo fact add "Agent B is testing rerank" --entities Retrieval --source-id agent-b

aidememo search "retrieval preference" --source-id agent-a
```

SQLite 3.51 WAL is the default shared-store path. Inside Rex, `rex.tab_isolation = true`
automatically binds writes to `rex-tab:<window_id>` and merges linked Tabs'
namespaces via `|` on reads (`aidememo rex link`). For MCP agents outside Rex,
install with `--source-id` to set `AIDEMEMO_SOURCE_ID` once in the server
environment:

```bash
aidememo mcp-install --target codex --source-id agent-a
```

For an HTTP server shared by independently authenticated agents, bind each
bearer token to a fixed `source_id` and `actor_id` instead:

```json
{"tokens":[{"token":"replace-me","source_id":"agent-a","actor_id":"codex-a"}]}
```

```bash
aidememo mcp-serve --port 3000 --auth-bindings-file ./token-bindings.json
```

See [MCP setup](docs/MCP.md#http-mcp-server) and the
[shared-memory deployment guide](docs/SHARED_MEMORY.md) for trust boundaries,
TLS reverse proxy guidance, and multi-project store isolation.

### Compose memory in Python when the agent can run code

Use MCP tools for one-off, model-visible calls. Use `aidememo-agent-sdk` when a task
needs fanout retrieval, dedupe, coverage checks, aggregation, or batch writes
without routing every intermediate row through the LLM context.

```bash
python -m pip install aidememo-agent-sdk
python -m pip install "aidememo-agent-sdk[binding]"  # optional native aidememo-python fast path
```

```python
from aidememo_agent import Memory

mem = Memory.open(source_id="research-alpha")
rows = mem.search_rows([
    "release preflight decisions",
    {"query": "lock retry lessons", "topic": "Shared store"},
])
coverage = mem.coverage_by(rows, ["fact_type"])

mem.remember([
    {
        "content": "Lesson: source-scoped fanout keeps multi-agent memory checks isolated.",
        "fact_type": "lesson",
        "entities": ["aidememo", "Agents"],
    }
])
```

### Start from a sparse issue or ticket

```bash
aidememo workflow start "Fix Redis timeout in worker" \
  --body-file issue.md \
  --source github:org/repo#123 \
  --bm25-only \
  --json
```

For long-running tasks, export a read-only session canvas before resuming:

```bash
aidememo session canvas "$AIDEMEMO_SESSION_ID" --limit 20 --output session_canvas.md
aidememo profile export --output project_profile.md
```

### Share a warm store when concurrency matters

```bash
aidememo daemon start
aidememo daemon status

# Or run the HTTP MCP server explicitly
aidememo mcp-serve --port 3000
curl http://127.0.0.1:3000/health
curl http://127.0.0.1:3000/admin/status
```

Daemon mode keeps the store and optional embedding model warm and avoids
per-command open costs. For same-host WAL sharing without a daemon,
`aidememo config set store.lock_retry_ms 5000` handles concurrent writers cleanly.

## Measured Claims

| Measurement | Result |
|---|---:|
| LongMemEval-S retrieval, bge + two-stage rerank | R@10 `0.992`, MRR `0.958` |
| LongMemEval-S E2E, bge + rerank + MiniMax reader | `74.0%` |
| gbrain-evals BrainBench, aidememo BM25 | P@5 `17.4%`, R@5 `64.1%` |
| gbrain-evals BrainBench, aidememo BM25 via daemon | same score, `5.7x` faster |
| HTTP shared `mcp-serve`, 2 clients x 10 writes | p50 `18.4ms`, p95 `41.8ms`, 20/20 persisted |
| Zero-token workflow demo | decision + lesson + error surfaced in `128ms` |
| MCP source/actor/backend install Scenario M | 28/28 invariants; installed source + per-installation actor drove MCP write/search/inbox defaults in `76.43ms` |
| Hermes Memory-as-Code Scenario N | 9/9 invariants; SDK fanout/dedupe/coverage/aggregate excluded beta-source rows |
| `aidememo-agent-sdk` & `hermes-aidememo` pack smoke | wheel install + artifact/plugin checks passed (`3.38s` / `4.43s`) |
| `aidememo-napi` package split & version gate | root JS/types package + current-platform package install smoke and version pins verified |
| Release, portability & fresh-checkout gates | CI, release preflight, Ubuntu fresh-checkout build, and `public-portability-check.py` enforced |

See [`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md) for methodology, commands,
and caveats. AideMemo leads with operational simplicity, Rex integration, and
temporal memory semantics rather than a SOTA benchmark claim.

## Feature Map

| Area | Features | Status |
|---|---|---|
| Rex integration | `aidememo rex setup`, 4-tier topology (`Host -> Session -> Tab -> Pane`), `rex link` / `move-tab`, `OSC 7501` / `OSC 7577`, `--rex-wake`, `--via rex`, `--rex-host auto --with-patch`, Primary/Client cluster sync | Shipped |
| Retrieval | SQLite FTS5 BM25, semantic HNSW, hybrid RRF, optional TEI / `lfm-sidecar`, fastembed and rerank paths | Shipped |
| Graph | Entities, facts, relations, traversal, shortest path, Mermaid / DOT export | Shipped |
| Time | `supersede`, `current_only`, `as_of`, archive / cold tier | Shipped |
| Analytics | `aidememo analytics` (rebuild, stats, query, report) over local SQLite 3.51 JSONB | Shipped |
| Agent tools | 29 MCP tools including `aidememo_workflow_start`, `aidememo_handoff`, `aidememo_handoff_inbox`, `aidememo_context`, `aidememo_query`, `aidememo_aggregate`, `aidememo_fact_add_many` | Shipped |
| Capture | `aidememo_extract`, pending review queue, review-only LFM LoRA `fact_type_hint` shadow path, opt-in Hermes/OpenClaw capture adapter | Shipped |
| Artifacts | `aidememo session canvas`, `aidememo session handoff`, `aidememo profile export` for bounded, auditable Markdown views over typed facts | Shipped |
| Ops | `doctor` / MCP `aidememo_doctor`, `overview`, `bench`, `vector-rebuild`, `consolidate`, `auto-relate` | Shipped |
| Sharing | `source_id` (`rex-tab:<window_id>`), installation-scoped `actor_id`, CAS handoff pointers, multi-project stores, stdio/HTTP MCP, daemon discovery, branch logs | Shipped |
| Code-first composition | `aidememo-agent-sdk` with `Memory.open`, `search_rows`, `coverage_by`, `aggregate_many`, `remember`, and handoff methods | Shipped |
| Bindings | Python (`aidememo-python`), Node (`aidememo-napi`) | Shipped |

## CLI Reference

47 CLI commands and 103 CLI subcommands across memory, Rex topology, handoff,
analytics, and maintenance:

| Category | Commands |
|---|---|
| Rex Topology & Cluster | `aidememo rex setup/status/sessions/tabs/move-tab/link/unlink/hosts/promote/join/leave/sync/wake/bind/unbind` |
| Setup & Projects | `aidememo init`, `aidememo init --agent codex`, `aidememo project create/use/list` |
| Read & Analytics | `aidememo search`, `aidememo query`, `aidememo recent`, `aidememo overview`, `aidememo traverse`, `aidememo path`, `aidememo graph`, `aidememo analytics stats/query/report/rebuild` |
| Write & Lifecycle | `aidememo fact add/supersede/pin/archive/delete`, `aidememo edit fact`, `aidememo entity describe`, `aidememo consolidate` |
| Handoff & Sessions | `aidememo session new/resume/canvas/handoff`, `aidememo agent add/list/show/remove`, `aidememo handoff send/run/show/board/inbox/accept/return/outbox` |
| Maintenance & Server | `aidememo doctor`, `aidememo lint`, `aidememo bench`, `aidememo backup`, `aidememo branch`, `aidememo pending`, `aidememo workflow`, `aidememo ingest`, `aidememo watch`, `aidememo vector-rebuild`, `aidememo mcp`, `aidememo mcp-serve`, `aidememo daemon`, `aidememo mcp-install`, `aidememo config`, `aidememo auth` |

Useful knobs:

```bash
aidememo config set store.durability eventual    # faster writes, less power-loss safety
aidememo config set store.lock_retry_ms 5000     # smooth concurrent SQLite WAL contention
aidememo doctor --json                           # includes Rex topology, sharing.mode, and daemon guidance
aidememo config set model.provider fastembed
aidememo config set model.name bge-small-en-v1.5
aidememo backup create ~/backups/aidememo       # hot + cold-tier SQLite snapshots + SHA-256 manifest
aidememo backup restore ~/backups/aidememo/backup-01... --force
aidememo branch push --branch agent-a --base ~/backups/aidememo/backup-01... ~/backups/aidememo
aidememo branch merge --branch agent-a ~/backups/aidememo
```

Branch logs let parallel cloud agents or what-if runs diverge from one backup
snapshot and merge only the winning memory branch. See [`docs/BRANCHES.md`](docs/BRANCHES.md).

## Architecture

**`aidememo-core` is the canonical Single Source of Truth (SSOT) for all writes.**
It maintains an embedded **SQLite 3.51 WAL** store (`hot.sqlite` + optional
cold archive) with typed facts, entities, relations, temporal validity windows,
FTS5 full-text search, JSONB analytics, and CAS handoff pointers. Semantic HNSW
vectors act as a derived projection rebuilt from the canonical SQLite store.

### Workspace Crates, SDK, and Plugins

| Component | Path | Purpose |
|---|---|---|
| `aidememo-core` | `crates/aidememo-core` | Canonical SSOT: SQLite 3.51 WAL store, FTS5 BM25, JSONB analytics, semantic HNSW, graph, lint, CAS handoff ledger |
| `aidememo-cli` | `crates/aidememo-cli` | `aidememo` binary: CLI (`47 CLI commands`), Rex topology integration, stdio MCP, HTTP/SSE MCP (`29 MCP tools`) |
| `aidememo-python` | `crates/aidememo-python` | PyO3 native Python bindings |
| `aidememo-napi` | `crates/aidememo-napi` | N-API native Node.js bindings |
| `aidememo-agent-sdk` | `packages/aidememo-agent-sdk` | Python composition layer for code-executing agents (`Memory.open`, `search_rows`, `coverage_by`, `aggregate_many`, `remember`, handoff, `aidememo-worker-lane`) |
| `plugins/rex` | `plugins/rex` | Rex Lua module (`aidememo.lua`), command palette actions, `OSC 7501`/`7577` integration, and background event listener (`aidememo-events.lua`) |
| `plugins/claude` | `plugins/claude` | Claude Code plugin: MCP config, focused skills, and read-only context hooks |
| `plugins/hermes` | `plugins/hermes` | Hermes Agent plugin (`hermes-aidememo`): slash commands, Kanban boundary hooks, and opt-in capture adapter |

## Influences And References

AideMemo is not a clone of any one system. The design combines ideas from agent
skill optimization, long-term memory benchmarks, temporal knowledge graphs,
and local coding-agent tools:

| Reference | What AideMemo borrows or reacts to |
|---|---|
| [SkillOpt](https://arxiv.org/abs/2605.23904) / [project page](https://microsoft.github.io/SkillOpt/) | Treat the agent memory skill/profile as a trainable artifact. AideMemo borrows bounded edits, validation gates, rejected-edit buffers, and static deployment through `scripts/skillopt-lite-check.sh` / `scripts/skillopt-lite-cycle.sh`. |
| [SkillOps](https://arxiv.org/abs/2605.13716) | Adjacent framing for periodic skill-library maintenance. AideMemo keeps the lighter single-profile loop for now instead of a full skill ecosystem graph. |
| [SkillMOO](https://arxiv.org/abs/2604.09297) | Adjacent multi-objective skill tuning work. AideMemo currently gates correctness and workflow invariants first; cost/runtime trade-offs are future optimizer inputs. |
| [LongMemEval](https://arxiv.org/abs/2410.10813) and [LongMemEval-V2](https://arxiv.org/abs/2605.12493) | Benchmark shape for long-term personal / agent memory. AideMemo uses these results to calibrate retrieval, aggregation, and reader-side caveats without leading with SOTA claims. |
| [Graphiti](https://github.com/getzep/graphiti) / [Zep](https://www.getzep.com/) | Temporal knowledge-graph semantics and validity-window comparisons. AideMemo keeps similar history semantics in one embedded SQLite 3.51 WAL store. |
| [Mem0](https://github.com/mem0ai/mem0) and [Letta](https://github.com/letta-ai/letta) | Cloud/default extraction and memory-OS alternatives. AideMemo intentionally stays bring-your-own-agent, explicit, and local-first. |
| [Mastra Observational Memory](https://mastra.ai/research/observational-memory) and [OMEGA](https://omegamax.co/docs/benchmark-report) | High-scoring memory-system references. AideMemo uses them as benchmark context while prioritizing SDK ergonomics and zero-token default ingest. |
| [beads](https://gastownhall.github.io/beads/) | Agent-oriented local task graph and `bd ready` workflow. AideMemo borrows the agent-local tool ergonomics, but focuses on typed memory retrieval rather than issue dependency tracking. |

See [`COMPARE.md`](COMPARE.md) for the broader competitive map and source
ledger, and [`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md) for the commands and
numbers behind claims in this README.

## Compare

| Alternative | Pick it when | Pick AideMemo when |
|---|---|---|
| Mem0 | You want managed memory and automatic cloud extraction. | You want local-first explicit facts, Rex integration, and no default vendor dependency. |
| Letta | You want a full stateful agent runtime. | You already have Rex + coding agents and need a pluggable memory layer. |
| Graphiti / Zep | You need a server-centric temporal graph with Neo4j and community detection. | You want similar temporal semantics in a single embedded SQLite 3.51 WAL binary. |
| beads | You need a dependency-aware issue tracker with merge. | You need hybrid retrieval over facts and graph context. |
| OMEGA-style systems | You optimize for top LongMemEval scores with heavier prompt/hook machinery. | You optimize for portability, deployment simplicity, and explicit memory control. |

Full comparison: [`COMPARE.md`](COMPARE.md). SDK promotion criteria:
[`docs/SDK_POSITIONING.md`](docs/SDK_POSITIONING.md). Current measurements and
release gates: [`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md).

## Repository Guide

```text
crates/           4 Rust workspace crates (aidememo-core, aidememo-cli, aidememo-python, aidememo-napi)
packages/         aidememo-agent-sdk (Python composition SDK + aidememo-worker-lane)
plugins/          Agent and terminal integrations (rex, claude, hermes)
aidememo-skill/   Agent-facing skill and setup docs (Rex, Claude Code, Codex, Hermes, pi)
bench/            Scenario benchmarks and multi-agent checks
scripts/          Install, CI, Hermes, and analysis scripts
docs/             Durable measurement, Rex, and design documentation
```

For agent-specific instructions, read [`AGENTS.md`](AGENTS.md). For local
script organization, read [`scripts/README.md`](scripts/README.md).

## License

AideMemo is licensed under either the [MIT License](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE), at your option.

## Security

Please report vulnerabilities privately. See [SECURITY.md](SECURITY.md).

## Community

- Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.
- Ask usage questions in [GitHub Discussions](https://github.com/taeyun16/aidememo/discussions).
- Use the structured [issue forms](https://github.com/taeyun16/aidememo/issues/new/choose) for bugs and feature requests.
- Participation is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).
- General support expectations are documented in [SUPPORT.md](SUPPORT.md).
