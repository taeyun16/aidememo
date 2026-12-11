---
title: Shared Memory Layer
description: Deploy AideMemo as a source-scoped memory layer for multiple coding agents.
---

# Shared Memory Layer

AideMemo can serve one durable memory store to multiple coding agents while
keeping project context and writer provenance explicit. The intended boundary
is a trusted agent fleet: use `source_id` to choose the memory namespace,
`actor_id` to record who wrote a fact, and bearer-token bindings when a network
caller must not be allowed to choose either value.

This guide is the deployment-level view. For individual MCP tool schemas, see
[`MCP Setup`](MCP.md). For Rex 4-tier tab isolation and multi-host cluster
sync, see [`Rex Memory Layer`](REX.md). For locking, backup, and sync details,
see [`Operations`](OPERATIONS.md).

## Choose the deployment model

| Situation | Recommended layout |
|---|---|
| One person, one project | One local SQLite 3.51 WAL store, stdio MCP, no `source_id` required |
| Parallel Rex tabs on one host | `aidememo rex setup --force`: one `~/.aidememo/store.sqlite` WAL ledger, `rex-tab:<window_id>` isolation, `|` linked reads |
| Several agents sharing one project | One store and one project `source_id`; give each writer a distinct `actor_id` |
| Multi-host Rex cluster | `aidememo rex promote` on Primary + `aidememo rex join --tunnel` and `aidememo rex sync` on Clients |
| Several trusted projects on one server | One SQLite store, one `mcp-serve`, and a fixed token binding per source/actor |
| Mutually untrusted tenants | Separate stores and preferably separate AideMemo processes |
| Cloud or speculative agent runs | Restore a baseline backup, write locally, then merge only the selected branch log |

These rows describe the implemented shared-store product. They are not a claim
that the current `source_id` model is a hostile multi-tenant SaaS boundary.

SQLite 3.51 WAL (`libsqlite`) is the unified shared-store engine. For sustained
concurrent writes across many processes, configure `store.lock_retry_ms = 5000`
or run one `aidememo daemon` / `mcp-serve` coordinator.

## Reference architecture

```mermaid
flowchart LR
  agent_a["Agent A<br/>token A"]
  agent_b["Agent B<br/>token B"]
  local_agent["Trusted local agent<br/>stdio MCP"]
  auth_gate["HTTP bearer binding<br/>token -> source_id + actor_id"]
  mcp_server["One AideMemo MCP server<br/>identity injection + override rejection"]
  memory_core["AideMemo core<br/>source-scoped reads and writes"]
  hot_store[("SQLite hot store")]
  cold_store[("SQLite cold tier")]
  semantic_index["BM25 + optional HNSW<br/>background prewarm"]
  backup_set["Hot + cold backup<br/>manifest + checksums"]

  agent_a --> auth_gate
  agent_b --> auth_gate
  auth_gate --> mcp_server
  local_agent --> mcp_server
  mcp_server --> memory_core
  memory_core --> hot_store
  memory_core --> cold_store
  memory_core --> semantic_index
  hot_store --> backup_set
  cold_store --> backup_set
```

The server binds its listener before semantic prewarm starts. Lexical requests
and `/health` therefore remain available while the model is warming.
`/admin/status.semantic_prewarm` reports `warming`, `ready`, `failed`, or
`disabled` to an unbound administrator.

## Identity and visibility rules

Keep these three concepts separate:

| Value | Purpose | Security meaning |
|---|---|---|
| `source_id` | Select the project, team, or upstream memory namespace | Filters facts, pinned context, entity visibility, graph reads, and mutations |
| `actor_id` | Record the writer profile or agent instance | Provenance only; it does not grant read access |
| Bearer token | Authenticate an HTTP caller | With a binding file, fixes both identities and rejects caller overrides |

The storage and read contracts are:

| Surface | Scoped behavior |
|---|---|
| Exact-content deduplication | Keyed by normalized `(source_id, content_hash)`; the same text in two sources creates two facts |
| Fact get/list/search/pin/mutations | The fact must belong to the selected source |
| Entity get/list | Returned only when the entity has a fact in the selected source; unscoped summary metadata is omitted |
| Traverse/path/graph | Both visible entities and relation provenance must match the exact source namespace |
| Context/query/recent/aggregate | Only source-visible facts participate before limits or arithmetic are applied |
| Global admin and sync export | Denied to source-bound HTTP tokens |

Entity names and entity types remain a shared ontology inside one store. This
is why `source_id` is a strong cooperating-team partition, not a hostile
multi-tenant database boundary. Separate stores are the isolation unit when
even entity names, resource usage, or administrator access must not be shared.

## Rex Tab isolation, `|` linked reads, and cluster sync

When running inside [Rex](REX.md), `rex.tab_isolation = true` (default) assigns
each Rex Tab (`window_id`) a dedicated write namespace `rex-tab:<window_id>`
keyed by `host_id::window_id` in `~/.aidememo/rex-sessions.json`. Panes split
within the same Tab share that namespace automatically, while different Tabs stay
isolated by default.

When Tabs or Rex sessions need cross-visibility without collapsing their write
provenance, link them:

```bash
# Link another Tab, an entire Rex session, or a shared group
aidememo rex link "Future:Build Tab"
aidememo rex link --session Future
aidememo rex link --group team-sprint "Worker Tab"

# Remove one link or clear all links on the current Tab
aidememo rex unlink "Review Tab"
aidememo rex unlink --all
```

Writes always go to the active Tab's primary `source_id`, while reads join the
primary namespace and linked sources with `|` (`rex-tab:A|rex-tab:B`). Moving a
Tab across Rex sessions with `aidememo rex move-tab` preserves its `source_id`
and records `session_history`.

Across multiple Rex hosts, promote one host to Primary and join from Client
hosts over an encrypted `rex -S` SSH tunnel:

```bash
# Primary host
aidememo rex promote --port 3030 --rex-host primary-box

# Client host
aidememo rex join --rex-host primary-box --port 3030 --tunnel \
  --token-file ~/.aidememo/primary.token
aidememo rex sync
aidememo rex leave
```

`aidememo rex sync` pushes local Client deltas and pulls Primary updates
incrementally against `rex.primary_url`, and `aidememo rex leave` returns the
node to standalone `local` mode.

## Share one project between local agents

Choose one stable project source and a different actor for each writer:

```bash
aidememo --backend libsqlite --store ~/.aidememo/team.sqlite \
  mcp-install --target codex --source-id project:payments --actor-id codex:primary

aidememo --backend libsqlite --store ~/.aidememo/team.sqlite \
  mcp-install --target claude --source-id project:payments --actor-id claude:reviewer
```

Both agents see the same project facts because the `source_id` matches. Their
writes remain attributable because the `actor_id` differs. These installed
environment defaults are appropriate for trusted local processes; explicit MCP
arguments can still override them.

For shared writes, keep one warm coordinator running:

```bash
aidememo --backend libsqlite daemon start \
  --store ~/.aidememo/team.sqlite --port 3000
```

## Bind network callers to fixed identities

For independently authenticated HTTP agents, create a mode-`0600` binding
file. Each token must have a non-empty token, source, and actor, and duplicate
tokens are rejected.

```json
{
  "tokens": [
    {
      "token": "replace-with-agent-a-secret",
      "source_id": "project:payments",
      "actor_id": "codex:primary"
    },
    {
      "token": "replace-with-agent-b-secret",
      "source_id": "project:search",
      "actor_id": "claude:reviewer"
    }
  ]
}
```

```bash
chmod 600 ./token-bindings.json

aidememo --backend libsqlite --store ~/.aidememo/shared.sqlite \
  mcp-serve --bind 127.0.0.1 --port 3000 \
  --auth-bindings-file ./token-bindings.json
```

For every authenticated `tools/call`, the server injects the bound `source_id`
and `actor_id`. A different top-level value, or a different value inside an
`aidememo_fact_add_many` item, is rejected. Bound callers cannot read
`/admin/status` or `/sync/since`; `/health` returns only health and prewarm
state.

`mcp-serve` is plain HTTP. Keep it on loopback, or put any non-loopback bind
behind a TLS-terminating reverse proxy or encrypted private tunnel with rate
limits appropriate for the deployment.

## Use the shared-memory loop

The normal agent loop needs few calls:

1. Open with `aidememo_context` or start ticket work with
   `aidememo_workflow_start`.
2. Use `aidememo_query` for a topic dive.
3. Use `aidememo_aggregate` only for deterministic cross-fact counting,
   currency, duration, or timelines.
4. Persist durable outcomes with `aidememo_fact_add` or
   `aidememo_fact_add_many`, keeping `decision`, `lesson`, `error`, and
   `preference` types explicit.

With a bound token, clients should omit identity fields. The server supplies
them. With a trusted stdio install, the MCP environment supplies defaults.

## Protect continuity

For SQLite stores, a backup includes the hot database and an existing
`<store>.cold.sqlite` archive in one manifest with independent sizes and
SHA-256 checksums:

```bash
aidememo --store ~/.aidememo/shared.sqlite backup create ~/backups/aidememo
aidememo --store ~/.aidememo/shared.sqlite backup restore ~/backups/aidememo --force
```

Restore validates both tiers and preserves complete previous-store safety
snapshots before replacement. Stop writers before restore.

Incremental sync is canonical-writer and pull-only. Cursor persistence is
process-locked and atomic, relation additions and updates replicate, and
relation deletion is not represented. Use branch logs for disposable cloud
agents or what-if memory experiments rather than treating sync as
multi-primary conflict resolution.

## Production checklist

- Use an absolute store path and keep the suffix aligned with the backend.
- Give every shared project a stable `source_id` and every writer a stable
  `actor_id`.
- Use token bindings whenever an HTTP caller must not select its own scope.
- Keep `mcp-serve` on loopback or terminate TLS before it reaches clients.
- Run `aidememo doctor --json` to inspect store health and sharing guidance.
- Back up both hot and cold tiers before upgrades or destructive maintenance.
- Use one daemon/server for sustained shared writes.
- Treat relation deletes and competing semantic decisions as application-level
  coordination concerns.
