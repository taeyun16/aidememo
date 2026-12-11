# How Does AideMemo Compare?

This page lays out where AideMemo sits in the 2026 agent-memory landscape
and what it's meaningfully better (or worse) at than its neighbours.
The category is crowded — pick the right tool.

> **Bottom line:** AideMemo is the local-first Memory Layer for
> [Rex](https://www.superlogical.com/rex) and coding agents (Claude Code, Codex,
> Antigravity, Hermes, pi, Cursor, OpenClaw, OpenCode), backed by a lightweight
> temporal knowledge graph and CAS handoff pointers. It ships as one Rust binary
> with one embedded SQLite file by default — powered by **SQLite 3.51 WAL**
> (**FTS5 + JSONB + optional HNSW**). Code-executing agents can use
> `aidememo-agent-sdk`, while model-visible tools are available over stdio and
> HTTP MCP (`29 MCP tools`). The default memory loop is local and makes no
> external LLM API calls, while high-level Fleet Control remains above AideMemo.

## Category map

| Category | Representative | What you give up |
|---|---|---|
| Cloud-first SaaS | [mem0 managed](https://mem0.ai/), [Zep](https://www.getzep.com/) | data egress, vendor lock, network round-trip per call |
| Self-hosted server | [mem0 OSS](https://github.com/mem0ai/mem0), [Letta](https://github.com/letta-ai/letta), [Graphiti](https://github.com/getzep/graphiti) | Python + Postgres + Qdrant + Neo4j footprint |
| Local MCP server | mem0 OpenMemory MCP, [Supermemory](https://supermemory.ai/), OMEGA, **AideMemo** | (most don't have validity windows, graph traversal, or terminal topology integration) |
| Memory OS | [Letta (MemGPT)](https://github.com/letta-ai/letta) | Python runtime, single-language ecosystem |
| Observational | [Mastra](https://mastra.ai/), MemPalace | requires a hosted LLM call per insert |
| Temporal KG | [Graphiti / Zep](https://github.com/getzep/graphiti) | Neo4j install, Python-only client |

AideMemo lives in **Local MCP server + Temporal KG + Rex-native working memory**,
and within that slice carries the smallest operational footprint.

## Head-to-head

### vs **mem0** (the popular default)

|  | mem0 | aidememo |
|---|---|---|
| Default deployment | Managed cloud | Local single binary |
| Open-source local | mem0 OSS = Python + 3 services | 1 Rust binary + 1 SQLite 3.51 WAL file |
| MCP server | OpenMemory MCP (separate package) | Built-in (`aidememo mcp`, 29 MCP tools) |
| Conversation auto-extract | Yes (LLM-driven) | Heuristic / agent-assisted (`aidememo_extract`, `fact_add_many`) |
| Validity windows | No (snapshot model) | Yes (`as_of` replay + `supersede`) |
| Polyglot bindings | Python first | Python and Node (2 native in-process bindings) |
| Rex terminal integration | No | Zero-config `aidememo rex setup`, `$REX_BLOCK` 4-tier scoping, `--rex-wake` / spare-host handoff |
| Importance / pinning | Yes | Yes (`aidememo_fact_pin` + `aidememo_pinned_context`) |

**Pick mem0 if** you want managed cloud and LLM-grade extraction out of the box.
**Pick aidememo if** you want everything local in SQLite 3.51 WAL, no service to run, and memory wired directly into Rex and your coding agents.

### vs **Letta** (memory-OS philosophy)

|  | Letta | aidememo |
|---|---|---|
| Architecture | Stateful agent runtime + memory tiers | Stateless library + MCP + CAS handoff pointers, agent stays where it is |
| Memory hierarchy | Core / archival baked in | `pinned: bool` tier + cold archive on facts |
| Self-editing memory | Yes — agent rewrites its own context | No — agent calls `fact_add` / `fact_supersede` explicitly |
| Polyglot | Python only | 2 native bindings (Python and Node) |
| Terminal & pane topology | No | Rex `Host -> Session -> Tab -> Pane` binding (`$REX_BLOCK`) + `rex link` |
| Footprint | Python server + DB | Single binary |

**Pick Letta if** you want a full agent runtime that manages its own memory pages.
**Pick aidememo if** you bring your own terminal and coding agents (Rex, Claude Code, Codex, Antigravity, Cursor) and want a clean Memory Layer without Fleet Control lock-in.

### vs **Graphiti / Zep** (temporal knowledge graphs)

|  | Graphiti | aidememo |
|---|---|---|
| Validity windows | Yes — pioneered the model | Yes — same `superseded_at` semantics |
| Graph store | Neo4j | Embedded SQLite 3.51 WAL (FTS5 + JSONB + optional HNSW) |
| Community detection | Yes | No |
| Hybrid retrieval | Yes (vector + graph) | Yes (FTS5 BM25 + HNSW + cross-encoder rerank + adapter) |
| Setup | Neo4j install + Python | `scripts/install.sh` or `cargo install --git ...` |
| Bindings | Python | 2 native (Python and Node) |
| Default write path | LLM-aided entity extraction | Deterministic / explicit local capture; optional extractor |
| Benchmark evidence | Follow the project's current published reports | Versioned AideMemo evidence and caveats live in `docs/EVIDENCE.md` and `docs/MEASUREMENTS.md` |

**Pick Graphiti if** you need community / cluster detection and LLM-aided entity
extraction tightly integrated with a graph service.

**Pick AideMemo if** you want temporal validity without committing to a graph
database and prefer an explicit, zero-external-LLM default write path. See
[`docs/EVIDENCE.md`](docs/EVIDENCE.md) for the supported claim boundary.

### vs **OMEGA** (LongMemEval-oriented local memory)

|  | OMEGA | aidememo |
|---|---|---|
| Product emphasis | LongMemEval-oriented memory pipeline | Local-first Memory Layer for Rex and coding agents |
| Embedding | BGE-based retrieval in the published OMEGA report | Multilingual model2vec default; opt-in `bge-small-en-v1.5` or `lfm-sidecar` |
| Storage | SQLite + sqlite-vec | SQLite 3.51 WAL (FTS5 + JSONB + optional HNSW) |
| Bindings | Python only | **Python and Node** in-process |
| Model-visible tools | OMEGA-specific tool surface | 29 MCP tools + CLI |
| Default capture | LLM-aided | Deterministic / explicit; opt-in LLM / local SLM |
| Encryption at rest | AES-256 | ❌ (relies on OS-level FS encryption) |
| Hook-based auto-capture | Built-in deeply integrated | `aidememo rex setup` hooks + `aidememo-skill/hooks/` |
| Forgetting | 5 mechanisms (SHA-256 dedup, 0.85 evolution, TTL, Jaccard compaction, conflict detection) | 4 (exact dedup, atomic conflict, semantic dedup, TTL — all via `aidememo consolidate`) |
| Multi-store & topology | ❌ | ✅ `aidememo project create/use`, `rex-tab:<window_id>` isolation, multi-host `rex sync` |

**Pick OMEGA if** your main objective is a specialized LongMemEval-style memory
pipeline and its capture/runtime trade-offs fit your deployment.

**Pick AideMemo if** you want a multilingual local default, Python and Node
native bindings, Rex 4-tier topology scoping, multi-store support, and
zero-external-LLM cost on the default write path. See
[`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md) for versioned measurements rather
than treating this comparison page as a benchmark ledger.

### vs **beads** (the closest neighbour)

|  | beads | aidememo |
|---|---|---|
| Primary unit | Issues + dependencies | Entities + facts (with typed relations) + CAS handoff pointers |
| Killer verb | `bd ready` (next unblocked issue) | `aidememo query` (search + traverse + recent in one) |
| Storage | Embedded Dolt (MySQL-compat) | SQLite 3.51 WAL (FTS5 + JSONB + optional HNSW) |
| Concurrent / branch writes | Git-style cell merge | SQLite 3.51 WAL same-host writers; daemon for a warm shared path; append-only branch segment merge |
| Free-text search | SQL `LIKE` | FTS5 BM25 + semantic HNSW + rerank |
| Terminal orchestration | No | Rex integration (`aidememo rex setup`, `--rex-wake`, `--via rex`, `--rex-host auto --with-patch`) |
| Performance evidence | Follow the current beads benchmark | AideMemo measurements are reported with backend and execution-envelope caveats |

**Pick beads if** you want a multi-agent dependency-aware issue tracker with git-style merge.
**Pick aidememo if** you want fast hybrid retrieval over a temporal knowledge graph plus Rex-aware session handoff.

## Where aidememo wins on its own merits

1. **Single-binary SQLite 3.51 WAL local-first.** Install from Git or the
   one-line installer; one embedded SQLite 3.51 WAL store gives you FTS5 BM25,
   JSONB analytics (`aidememo analytics`), temporal validity, and optional HNSW
   with no Postgres, Qdrant, or Neo4j service required.

2. **Rex terminal topology & spare-host handoff.** Pair AideMemo with
   [Rex](https://www.superlogical.com/rex) via zero-config
   `aidememo rex setup --force` for `$REX_BLOCK` 4-tier topology scoping
   (`Host -> Session -> Tab -> Pane`), `rex-tab:<window_id>` write isolation
   with symmetric `rex link` cross-tab reads, `OSC 7501`/`7577` status and
   resume hooks, live-pane `--rex-wake`, and `--rex-host auto --with-patch`
   spare-host offload across a Primary/Client cluster.

3. **Clean 3-layer split (no Fleet Control entanglement).** Rex owns the
   Execution Plane, AideMemo owns the low-level Memory + CAS Handoff Pointer
   Plane, and coding agents consume it via MCP, SDK, CLI, or bindings — leaving
   high-level Fleet Control (queues, leases, retries, board policy) cleanly
   above AideMemo.

4. **SDK-first for code-executing agents.** `aidememo-agent-sdk` gives agents a
   programmable memory working set: `Memory.open`, `search_rows`,
   `coverage_by`, `aggregate_many`, and `remember`. MCP remains the
   model-visible tool path when the agent should call tools directly.

5. **MCP-native on both transports.** stdio (`aidememo mcp`) for in-editor
   agents, HTTP/SSE (`aidememo mcp-serve`) for shared / remote clients —
   the same 29-tool surface served by the same dispatcher in-process Rust.

6. **Python and Node in-process bindings.** `aidememo-python` and `aidememo-napi`
   call the same `aidememo-core` API directly without IPC, letting editor
   plugins, IDE extensions, and CLI tools share the store without a service
   intermediary.

7. **Hybrid retrieval without an external vector DB.** FTS5 BM25 + HNSW,
   type-aware ranking, optional in-process cross-encoder rerank, and opt-in
   local MLX LFM sidecars are available locally without an external vector
   service.

8. **Validity windows & inline agent guardrails.** `aidememo fact supersede` +
   `--as-of <date>` reproduces past state, while `aidememo_fact_add` returns
   `existing_similar` (BM25 dedup hint) and `entity_name_alternatives` (typo
   warning) inline in the same response.

## Where aidememo lags (be honest)

| Gap | What's missing | Status |
|---|---|---|
| LLM-grade auto-extraction | Some peers pre-curate chat at insert time with an LLM; AideMemo's default `aidememo_extract` path is heuristic. | An agent can feed reviewed structured output to `aidememo_fact_add_many`; AideMemo keeps this explicit so the default path stays local-first and zero-token. |
| Fleet Control / scheduler | AideMemo deliberately does not act as a message broker, job queue, or renewable-lease supervisor. | High-level Fleet Control belongs above AideMemo (for example, Hermes Kanban or an external orchestrator) using AideMemo's CAS handoff pointers. |
| LongMemEval specialization | Systems with deeper capture hooks and benchmark-specific prompting can optimize harder for LongMemEval. | AideMemo publishes its dated retrieval and reader results in `docs/MEASUREMENTS.md`; this page does not duplicate volatile scores. |
| Distributed conflict resolution | beads has git-style cell merge; AideMemo does not merge arbitrary concurrent edits. | SQLite 3.51 WAL supports same-host writer groups, `aidememo mcp-serve` provides one warm shared path, and branch logs import append-only segments idempotently. |
| Community / cluster detection | Graphiti groups related entities into communities. | Not implemented; out of scope for v0.x. |
| Cloud-managed multi-tenant ops | SaaS peers partition users and operate the service for you. | `source_id` scopes facts/search inside one store and projects provide hard local isolation, but AideMemo does not try to be hosted multi-tenant infrastructure. |
| Entity centrality | Zep / Graphiti boost facts on central nodes. | AideMemo ships `search.entity_centrality_weight`; default off, turning it on adds `1 + w * log10(1 + max_fact_count)` to the RRF weight. |

## When AideMemo Is The Right Call

- You run coding agents inside [Rex](https://www.superlogical.com/rex) (or across
  multiple coding-agent CLIs) and want shared working memory scoped cleanly to
  your `Host -> Session -> Tab -> Pane` topology.
- Your agent needs project memory that survives across IDEs / model
  vendors / agent runtimes — not memory tied to one SaaS account.
- You want one embedded SQLite 3.51 WAL file (`FTS5 + JSONB + optional HNSW`)
  living alongside the repo or host with zero external database services.
- You're embedding into a Python or Node tool/extension and want an in-process
  API rather than a network call.
- You like Graphiti's temporal model but don't want to install Neo4j.

## When AideMemo Is The Wrong Call

- You need cloud-managed multi-tenant memory across thousands of users.
- You need state-of-the-art chat extraction (use a hosted LLM there).
- You need distributed multi-writer cell merge or a full Fleet Control job scheduler.
- You need a memory-OS runtime that rewrites the agent's prompt for it.

## Design Influences And Academic References

AideMemo is not a clone of any one system. The design combines ideas from agent
skill optimization, long-term memory benchmarks, temporal knowledge graphs, and
local coding-agent tools:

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

## See also

- [`docs/REX.md`](docs/REX.md) — Rex terminal topology, `aidememo rex setup`, and multi-host handoff
- [`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md) — benchmark and agent-UX measurement ledger
- [`docs/SDK_POSITIONING.md`](docs/SDK_POSITIONING.md) — SDK promotion criteria and product positioning
- [`bench/multi-agent/README.md`](bench/multi-agent/README.md) — multi-agent scenario benchmarks
- [`AGENTS.md`](./AGENTS.md) — full agent guide (CLI + MCP surface)

## Sources cited

This page draws on the 2026 agent-memory landscape survey:

- [State of AI Agent Memory 2026 — Mem0](https://mem0.ai/blog/state-of-ai-agent-memory-2026)
- [Best AI Agent Memory Frameworks 2026 — Atlan](https://atlan.com/know/best-ai-agent-memory-frameworks-2026/)
- [Mem0 vs Letta (MemGPT) — Vectorize](https://vectorize.io/articles/mem0-vs-letta)
- [Mem0 vs Zep vs Letta vs Cognee — n1n.ai](https://explore.n1n.ai/blog/ai-agent-memory-comparison-2026-mem0-zep-letta-cognee-2026-04-23)
- [Letta forum: agent memory landscape](https://forum.letta.com/t/agent-memory-letta-vs-mem0-vs-zep-vs-cognee/88)
- [LongMemEval — arXiv](https://arxiv.org/abs/2410.10813)
- [LongMemEval-V2 — arXiv](https://arxiv.org/abs/2605.12493)
- [SkillOpt — arXiv](https://arxiv.org/abs/2605.23904)
- [SkillOpt project page](https://microsoft.github.io/SkillOpt/)
- [SkillOps — arXiv](https://arxiv.org/abs/2605.13716)
- [SkillMOO — arXiv](https://arxiv.org/abs/2604.09297)
- [Mastra Observational Memory](https://mastra.ai/research/observational-memory)
- [OMEGA benchmark report](https://omegamax.co/docs/benchmark-report)
- [beads documentation](https://gastownhall.github.io/beads/)
- [The Agent Memory Race of 2026 — OSS Insight](https://ossinsight.io/blog/agent-memory-race-2026)
