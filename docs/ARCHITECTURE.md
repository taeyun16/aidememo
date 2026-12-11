---
title: Architecture
description: Visual system map for AideMemo's CLI, MCP, agent SDK, bindings, core, stores, retrieval flows, and opt-in local SLM sidecars.
---

# Architecture

AideMemo is one Rust core with several access surfaces. The same typed facts,
entities, relations, validity windows, BM25 index, semantic HNSW sidecar, and
archive semantics are exposed through the CLI, MCP tools, Python agent SDK, and
native bindings.

## System map

```mermaid
flowchart TB
  codex["Coding agents<br/>Codex / Claude Code / Cursor / Hermes"]
  human["Human CLI user"]
  scripts["Scripts and tests"]
  plugins["Tool builders<br/>Python / Node"]

  cli["aidememo-cli<br/>commands and daemon"]
  mcp["MCP transports<br/>stdio: aidememo mcp<br/>HTTP/SSE: aidememo mcp-serve"]
  sdk["aidememo-agent-sdk<br/>Memory.open / search_rows / remember"]
  bindings["Native bindings<br/>aidememo-python / aidememo-napi"]

  core["aidememo-core<br/>AideMemo API"]
  backend["SqliteStore dispatch<br/>SQLite 3.51 WAL (FTS5 + JSONB)"]
  sqlite[("SQLite 3.51 WAL hot store<br/>entities / facts / relations / FTS5 / JSONB")]
  cold[("Cold tier<br/>*.cold.sqlite")]
  indexes["Retrieval sidecars<br/>BM25 (FTS5) + semantic HNSW"]
  shadow["Optional fact-type shadow log<br/>reviewed JSONL; no write mutation"]

  subgraph optional_models["Opt-in local model sidecars - downloaded separately"]
    external_embed["External embedding provider<br/>TEI-compatible / OpenAI-compatible"]
    external_rerank["External reranker<br/>TEI-compatible"]
    privacy_model["OpenAI Privacy Filter MLX mxfp4<br/>report / redact / block"]
  end

  human --> cli
  codex --> mcp
  codex --> sdk
  scripts --> sdk
  scripts --> cli
  plugins --> bindings
  cli --> core
  mcp --> core
  sdk --> bindings
  sdk --> cli
  bindings --> core
  core --> backend
  backend --> sqlite
  core --> cold
  core --> indexes
  cli -. "AIDEMEMO_FACT_TYPE_SHADOW_LOG" .-> shadow
  mcp -. "AIDEMEMO_FACT_TYPE_SHADOW_LOG" .-> shadow
  external_embed -. "model.provider" .-> indexes
  external_rerank -. "optional compatible reranker" .-> indexes
  privacy_model -. "privacy.provider" .-> core
```

The public dispatch point is `AideMemo` in `aidememo-core`. Storage runs
directly on the unified `SQLite` 3.51 WAL engine (`SqliteStore` with FTS5 and
JSONB, retiring the legacy `StoreKind` multi-backend split) with
`store.lock_retry_ms` backoff for concurrent local CLI and MCP writers.

The solid storage and retrieval path runs without an external LLM API. The
dotted model edges are explicit local opt-ins, not hidden dependencies:
LFM2.5 Embedding can supply vectors to the existing HNSW path, ColBERT can
rerank an already-recalled candidate set, the 1.2B LoRA path emits review-only
`fact_type_hint` values from shadow data, and the privacy model runs before
persistence when its policy is enabled.

| Boundary | Concrete opt-in used by the measured path |
|---|---|
| Semantic fallback | `mlx-community/LFM2.5-Embedding-350M-4bit` via `model.provider=lfm-sidecar` |
| Candidate rerank | `mlx-community/LFM2.5-ColBERT-350M-4bit` through a compatible local scorer |
| Shadow fact typing | `LiquidAI/LFM2.5-1.2B-Instruct-MLX-4bit` + LoRA, review hints only |
| Write-time privacy | OpenAI Privacy Filter MLX `mxfp4`, policy opt-in |

## Shared-memory boundary

One store can serve several agents through stdio MCP, a local daemon, or HTTP
MCP. `source_id` selects the fact and relation namespace; `actor_id` records
writer provenance. For authenticated HTTP clients, a token-binding file fixes
both values at the server boundary and rejects caller overrides before MCP tool
dispatch. Scoped reads filter facts, pinned context, entity visibility, and
graph relations before limits are applied.

Entity names and types remain a shared ontology, so this is a cooperating-agent
partition rather than hostile tenant isolation. See
[`Shared Memory Layer`](SHARED_MEMORY.md) for the deployment patterns and trust
boundary, and [`Rex Memory Layer`](REX.md) for tab-isolated multi-pane and
multi-host Rex cluster topologies.

## Rex 4-Tier Topology & Cluster

```mermaid
flowchart TB
  rex_primary["Primary Rex Host<br/>~/.aidememo/store.sqlite WAL<br/>authenticated mcp-serve :3030"]
  rex_client["Client Rex Host<br/>rex -S tunnel + rex sync<br/>local read/write cache"]
  rex_session["Rex Session<br/>work / Future"]
  rex_tab["Rex Tab (window_id)<br/>primary write: rex-tab:&lt;window_id&gt;<br/>read merge: | linked sources"]
  rex_pane["Rex Pane ($REX_BLOCK)<br/>SessionStart + MCP + CAS handoff"]

  rex_primary <-->|"aidememo rex join --tunnel / rex sync"| rex_client
  rex_primary --> rex_session
  rex_session --> rex_tab
  rex_tab --> rex_pane
```

`aidememo rex setup --force` promotes the unconfigured store to
`~/.aidememo/store.sqlite`, sets `store.lock_retry_ms = 5000`, installs
`~/.config/rex/aidememo.lua` and `SessionStart` hooks, and isolates each Rex
Tab (`window_id`) to `rex-tab:<window_id>` while joining linked namespaces with
`|` on reads. See [`Rex Memory Layer`](REX.md) for `rex promote`, `rex join`,
`rex link`, and `--rex-host auto` spare-host handoffs.

## Retrieval flow

```mermaid
flowchart TD
  request["User or agent asks a question"]
  entry{"Entry point"}
  search["aidememo_search<br/>aidememo search"]
  query["aidememo_query<br/>aidememo query"]
  context["aidememo_context"]
  filters["Apply filters<br/>source_id / current_only / include_archive / as_of"]
  bm25["BM25 lexical search"]
  auto_gate{"Lexical evidence strong?"}
  model2vec["model2vec<br/>built-in default semantic provider"]
  external_embed["External embedding provider<br/>opt-in TEI / OpenAI-compatible sidecar"]
  hnsw["Semantic HNSW lookup"]
  fuse["RRF fusion with BM25"]
  candidates["Candidate facts"]
  rerank_gate{"rerank.provider enabled?"}
  rerank["TEI-compatible candidate rerank<br/>non-fatal fallback"]
  graphCtx["Optional graph and recent context"]
  result["Ranked facts and context pack"]

  request --> entry
  entry --> search
  entry --> query
  entry --> context
  search --> filters
  query --> filters
  context --> filters
  filters --> bm25
  bm25 --> auto_gate
  auto_gate -->|yes| candidates
  auto_gate -->|weak or CJK and semantic ready| hnsw
  model2vec --> hnsw
  external_embed -. "configured provider" .-> hnsw
  bm25 --> fuse
  hnsw --> fuse
  fuse --> candidates
  candidates --> rerank_gate
  rerank_gate -->|no| graphCtx
  rerank_gate -->|yes| rerank
  rerank --> graphCtx
  graphCtx --> result
```

Use `search` for direct ranked hits, `query` for a focused context pack, and
`context` for the broad opening-turn envelope. The CLI defaults to the
auto-hybrid policy: a BM25 probe stays lexical when confidence is good and
promotes weak or CJK queries to semantic retrieval when the semantic path is
ready. `--hybrid` forces semantic ranking for every query. MCP callers can pass
`bm25_only:true` when they need deterministic low-latency behavior.

`model2vec` remains the global default semantic provider. The LFM embedding
sidecar is selected only with `model.provider=lfm-sidecar` and participates in
the same auto-hybrid + HNSW contract; daemon startup prewarms it when that path
is configured. ColBERT remains off by default and belongs after candidate
recall, not in place of retrieval.

## Write and lifecycle flow

```mermaid
flowchart TD
  fact["fact add / fact_add_many<br/>typed content + entities"]
  classify["Agent classifies fact_type<br/>decision / lesson / error / preference / note"]
  privacy_gate{"privacy.provider enabled?"}
  privacy["Write-time privacy policy<br/>report / redact / block"]
  privacy_model["OpenAI Privacy Filter MLX mxfp4<br/>opt-in local sidecar"]
  entities["Auto-create or resolve entities"]
  hot["Hot store write<br/>facts + entity links + relations"]
  session["Optional session link<br/>AIDEMEMO_SESSION_ID or session_id"]
  pin["Pinned context"]
  supersede["Validity window<br/>supersede old fact"]
  archive["Cold-tier archive<br/>preserve FactId"]
  consolidate["Consolidate / GAC / TTL"]
  rebuild["vector-rebuild --current-only"]
  read["Future search / query / context"]
  shadow["Reviewed shadow corpus<br/>explicit labels + hints"]
  external_classifier["External classifier<br/>offline trained model"]
  hint["Confidence + margin gated fact_type_hint<br/>pending review only"]

  fact --> classify --> privacy_gate
  privacy_gate -->|no| entities
  privacy_gate -->|yes| privacy --> entities
  privacy_model -. "local policy model" .-> privacy
  entities --> hot
  hot --> session
  hot --> pin
  hot --> supersede
  hot --> archive
  hot --> consolidate
  consolidate --> rebuild
  pin --> read
  supersede --> read
  archive --> read
  rebuild --> read
  hot -. "AIDEMEMO_FACT_TYPE_SHADOW_LOG" .-> shadow
  shadow --> external_classifier --> hint
```

Facts are intentionally explicit. AideMemo does not need a built-in hosted
extractor for normal agent loops because the calling agent already has the
stronger model and should classify durable facts before writing them. The
`extract` and `pending` commands exist for opt-in capture and review workflows.
The local 1.2B + LoRA path is deliberately outside the persistence edge: it
learns from reviewed shadow logs and emits hints, but never silently changes an
explicit type or writes a fact. The privacy sidecar has the opposite placement:
when enabled, its policy executes synchronously before persistence.

## Cloud and branch-log flow

```mermaid
sequenceDiagram
  participant C as Coordinator store
  participant B as Baseline backup
  participant A as Agent candidate store
  participant L as Branch log

  C->>B: backup create
  B->>A: backup restore --force
  A->>A: local fact writes during experiment
  A->>L: branch push --base backup
  C->>L: inspect selected branch
  L->>C: branch merge --branch winner
```

Branch logs are append-only artifacts for cloud agents and speculative memory
experiments. They are not full multi-master conflict resolution: duplicate
records are skipped through `sync_import`, independent facts are appended, and
semantic conflicts between competing decisions remain application policy.

## Source map

| System area | Primary implementation | Public docs |
|---|---|---|
| CLI commands and parsers | `crates/aidememo-cli/src/cmd/mod.rs`, `crates/aidememo-cli/src/main.rs` | [`CLI Usage`](CLI.md), [`Feature Inventory`](FEATURES.md) |
| MCP tools and schemas | `crates/aidememo-cli/src/cmd/mcp/mcp_tools/mod.rs`, `crates/aidememo-cli/src/cmd/mcp/mcp_tools/schemas.json` | [`MCP Setup`](MCP.md), [`Agent Workflows`](AGENT_WORKFLOWS.md) |
| Shared-memory identity boundary | `crates/aidememo-cli/src/cmd/mcp/mcp_serve.rs`, `crates/aidememo-core/src/sqlite_store/mod.rs` | [`Shared Memory Layer`](SHARED_MEMORY.md), [`MCP Setup`](MCP.md) |
| Rex terminal binding | `crates/aidememo-cli/src/cmd/workflow/rex/mod.rs`, `crates/aidememo-cli/src/cmd/setup/rex_bootstrap.rs`, `plugins/rex/aidememo.lua` | [`Rex Memory Layer`](REX.md), [`Shared Memory Layer`](SHARED_MEMORY.md) |
| Core API and retrieval | `crates/aidememo-core/src/lib.rs`, `crates/aidememo-core/src/search/mod.rs`, `crates/aidememo-core/src/graph.rs` | [`Architecture`](ARCHITECTURE.md), [`Operations`](OPERATIONS.md) |
| Storage dispatch | `crates/aidememo-core/src/sqlite_store/mod.rs`, `crates/aidememo-core/src/sqlite_store/ops.rs` | [`Operations`](OPERATIONS.md), [`Feature Inventory`](FEATURES.md) |
| Python agent SDK | `packages/aidememo-agent-sdk/src/aidememo_agent/sdk.py` | [`Python SDK`](SDK.md), [`Agent Workflows`](AGENT_WORKFLOWS.md) |
| Native bindings | `crates/aidememo-python`, `crates/aidememo-napi` | [`Python SDK`](SDK.md), package READMEs |
| Privacy filtering sidecar | `scripts/privacy_filter_mlx_sidecar.py` | [`Operations`](OPERATIONS.md) |
| Validation and release gates | `scripts/changelog-release-check.py`, `scripts/registry-readiness-check.py`, `scripts/cargo-package-readiness.sh`, `scripts/docs-feature-gate.py`, `scripts/docs-i18n-status.py`, `scripts/docs-site-e2e.py`, `scripts/*smoke*.sh`, `scripts/ci-local.sh` | [`Measurements`](MEASUREMENTS.md), [`Release Checklist`](RELEASE.md) |

## Documentation contract

Documentation validation has two layers:

`scripts/docs-feature-gate.py` is the source-level public-docs drift gate. It
currently checks:

- every top-level CLI command and subcommand listed by `aidememo --help` appears
  in [`Feature Inventory`](FEATURES.md);
- every MCP tool declared in `cmd/mcp_tools.rs::list_tools()` appears in
  [`Feature Inventory`](FEATURES.md);
- public numeric claims such as MCP tool counts, CLI command counts, architecture
  diagram counts, and AGENTS core-tool counts match implementation-derived
  values; the count-claim detector self-tests this rejection path on every run;
- core explanatory docs such as this page, [`Agent Workflows`](AGENT_WORKFLOWS.md),
  and [`Measurements`](MEASUREMENTS.md) are exposed through Docusaurus;
- Mermaid is enabled so system diagrams render as diagrams, not inert code;
- README and English/Korean architecture diagrams retain the default local path
  plus the opt-in LFM embedding, ColBERT rerank, fact-type hint, and privacy
  sidecar boundaries;
- Korean translation coverage and source fingerprints match the public English
  docs, with intentional English fallbacks recorded explicitly;
- public wording keeps `SQLite` 3.51 WAL as the default local backend and
  documents Rex integration in [`Rex Memory Layer`](REX.md).

`scripts/docs-site-e2e.py` is the rendered-site gate. It builds Docusaurus and
checks that the English and Korean sitemaps, sidebar, homepage cards,
locale-specific page H1s, `html lang` / `hreflang`, baseUrl-scoped links,
static assets, anchors, and architecture-doc implementation paths still match
the current repo.

Run it before publishing docs:

```bash
python3 scripts/docs-feature-gate.py
python3 scripts/docs-site-e2e.py
```
