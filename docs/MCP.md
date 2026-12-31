---
title: MCP Setup
description: Register AideMemo as an MCP server and use its core tools.
---

# MCP Setup

AideMemo exposes the same memory store through MCP so agents can search and
write memory as tools.
For the complete tool inventory, see [`Feature Inventory`](FEATURES.md).
For guidance on choosing the right tool per turn, see
[`Agent Workflows`](AGENT_WORKFLOWS.md).

## Stdio MCP

Use stdio MCP for local agents.

```bash
aidememo mcp
```

Example Codex config:

```toml
[mcp_servers.aidememo]
command = "aidememo"
args = ["--backend", "libsqlite", "--store", "/absolute/project/_meta/wiki.sqlite", "mcp"]

[mcp_servers.aidememo.env]
AIDEMEMO_SOURCE_ID = "project:my-app"
AIDEMEMO_ACTOR_ID = "codex:account-a"
```

Claude Code standalone registration:

```bash
aidememo --store /absolute/project/_meta/wiki.sqlite mcp-install \
  --target claude \
  --source-id project:my-app \
  --actor-id claude:local
```

This uses Claude Code's current CLI argument order and pins the resolved store.
The bundled Claude plugin is an alternative that also includes focused skills
and read-only hooks. Hermes, Cursor, OpenClaw, and OpenCode also have installer
targets. pi is intentionally skill-only because it does not accept MCP. See
[`Coding Agent Setup`](CODING_AGENTS.md) for the complete matrix.

### Zero-config Rex & user-scoped MCP

Inside the [Rex terminal multiplexer](REX.md), run `aidememo rex setup --force`
once to register user-scoped MCP servers across all tabs (`claude mcp add -s
user` for Claude Code, plus Codex, Cursor, OpenCode, Antigravity, and Hermes),
install `~/.agents/skills/aidememo` and `SessionStart` hooks, and promote the
default store to `~/.aidememo/store.sqlite` with `store.lock_retry_ms = 5000`.

Inside a Rex pane (`REX_BLOCK`), `aidememo mcp` honors explicit `source_id`
and `AIDEMEMO_SOURCE_ID` overrides. Without a session binding or linked tabs,
the deepest matching workspace or worktree on the same store supplies the
project source. The fallback write scope is `rex-tab:<window_id>`. Linked
reads merge sources with `|`. Bound sessions attach `session_id` to
`aidememo_fact_add` and `aidememo_fact_add_many`.

On Unix, `aidememo mcp --shared enable` enables a local model worker.
`aidememo rex share status` reports separately configured project exchanges
between machines. See [Operations](OPERATIONS.md) and [Rex setup](REX.md).

When `rex.role = "client"` and the configured Primary is reachable,
stdio `tools/call` requests (except local `topology` and `hosts` queries)
forward to the Primary HTTP MCP endpoint automatically.

## HTTP MCP server

Use HTTP when multiple agents should share one warm process:

```bash
aidememo --store ~/.aidememo/team.sqlite mcp-serve --port 3000
```

Then point MCP clients at:

```text
http://127.0.0.1:3000/mcp
```

HTTP `mcp-serve` mode is useful for warm model reuse, Primary/Client Rex clusters, and
sustained concurrent writes over the shared SQLite 3.51 WAL store.

For a network-exposed shared store, bind each bearer token to one source and
writer identity instead of giving every client the same unscoped token:

```json title="/etc/aidememo/token-bindings.json"
{
  "tokens": [
    {
      "token": "replace-with-a-random-secret",
      "source_id": "project:my-app",
      "actor_id": "codex:account-a"
    }
  ]
}
```

```bash
chmod 600 /etc/aidememo/token-bindings.json
aidememo --store ~/.aidememo/team.sqlite mcp-serve \
  --bind 0.0.0.0 \
  --auth-bindings-file /etc/aidememo/token-bindings.json
```

`AIDEMEMO_MCP_AUTH_BINDINGS_FILE` is the environment-variable equivalent.
The file may be either the wrapped `{"tokens": [...]}` object shown above or
a top-level JSON array. Every `token`, `source_id`, and `actor_id` is trimmed
and must be non-empty, and token values must be unique. `--auth-bindings-file`
cannot be combined with `--auth-token` or `--auth-token-file`; an explicit CLI
auth option takes precedence over the auth environment variables.

For a bound token, the server injects the configured `source_id` and
`actor_id` into every MCP tool call and rejects a caller-supplied mismatch,
including overrides inside `aidememo_fact_add_many` items. Bound tokens cannot
use the unscoped `/sync/since` or `/admin/status` endpoints; `/health` returns
only the health and semantic-prewarm state. Keep the existing
`--auth-token-file` mode for a trusted, unscoped administrator. A single-token
administrator is not source-bound: that client may choose `source_id` and
`actor_id` in tool arguments and can use the global status and sync endpoints.

`mcp-serve` itself speaks plain HTTP. Bearer binding provides identity and
scope enforcement, not transport encryption. For any non-loopback deployment,
put the server behind a TLS-terminating reverse proxy or an encrypted private
tunnel and restrict direct access to the backend port.

## Core tools

Most agent workflows only need these tools:

| Tool | Use when |
|---|---|
| `aidememo_workflow_start` | A task starts from an issue, PR, ticket, or sparse prompt |
| `aidememo_context` | The agent needs opening-turn project context |
| `aidememo_query` | The agent needs a focused topic dive |
| `aidememo_search` | The agent needs pinpoint retrieval |
| `aidememo_aggregate` | The agent needs exact counts, totals, date sets, or timelines |
| `aidememo_session_canvas` | The agent is resuming a long tracked workflow |
| `aidememo_handoff` | An orchestrator is routing the tracked workflow to another agent, profile, or Rex pane/host |
| `aidememo_handoff_inbox` | Receiver list/accept/return, sender outbox/status, or Rex `topology` / `hosts` inspection |
| `aidememo_profile_export` | The agent needs a compact read-only project profile |
| `aidememo_fact_add` | The agent learned a new fact |
| `aidememo_fact_add_many` | The agent learned several facts and should batch them |

For a short opening prompt, call `aidememo_context` with a topic and the options below. Text shows ranked hits first and renders each fact ID once. The character limit includes the truncation marker and counts Unicode characters. It does not measure tokens. Use `bm25_only: true` for lexical searches. Use the default JSON format for complete IDs and metadata.

```json
{"topic":"Rex","format":"text","limit":5,"preview_chars":120,"max_chars":1500}
```

For Korean technical questions, lexical search keeps the original words, recognizes particles attached to names such as PostgreSQL, and adds up to 16 terms from a small local engineering glossary. For example, 백업 can also find backup. This works with `bm25_only` and the lexical part of hybrid search. The embedding model still receives the original question. With multiple result slots, hybrid fusion keeps the best lexical hit if it matches English terms for at least two distinct glossary concepts. This fallback can use the last slot.

## Recommended agent pattern

At the start of a ticket:

```json
{
  "title": "Fix Redis timeout in worker",
  "body": "Worker jobs intermittently time out against Redis.",
  "source": "github:org/app#123",
  "source_id": "team-a",
  "bm25_only": true
}
```

Call:

```text
aidememo_workflow_start
```

Then use the returned `session_id` when adding follow-up facts:

```json
{
  "content": "Lesson: the timeout was DNS resolution, not pool size.",
  "fact_type": "lesson",
  "entities": ["Redis", "Worker"],
  "session_id": "session-..."
}
```

Call:

```text
aidememo_fact_add
```

> Handoff is currently an unreleased `main` feature. Public v0.1.0 MCP servers
> and Hermes packages do not expose these tools.

Start with [`Hand off a tracked task`](HANDOFF.md) for the user-facing
round trip. The calls below document the lower-level MCP envelope.

Before another worker takes over, call `aidememo_handoff` (including optional
Rex routing fields `rex_host`, `rex_session`, `rex_tab`, `rex_block`, `rex_wake`,
`rex_spawn`, `workspace`, and `with_patch`):

```json
{
  "session_id": "session-...",
  "from_actor": "codex-one",
  "to_actor": "codex-two",
  "from": "codex/coding",
  "to": "codex/reviewer",
  "focus": "Verify the patch and run the focused regression test",
  "done_when": "Focused tests pass and review findings are recorded",
  "source_id": "team-a",
  "rex_host": "auto",
  "rex_session": "Future",
  "rex_spawn": "window",
  "with_patch": true,
  "dispatch": true
}
```

Without `dispatch`, the result is the existing read-only Markdown preview. With
dispatch, AideMemo additionally stores a pending pointer that the receiving
account pulls through `aidememo_handoff_inbox`. Use `action: "topology"` or
`action: "hosts"` before dispatch to inspect Rex sessions, tabs, and host spare
capacity (`probe: true` by default). For assignment lifecycle calls, use
`action: "list"`, then `action: "accept"` with the returned `handoff_id`; accept
returns the packet rendered from the current session plus a structured resume
environment. The installable worker also passes a unique `claim_id`; only that
claim may retry an active automatic assignment. After a fact-linked failed
return, a new claim may reclaim it and increments `attempt_count`. The
receiver persists its evidence fact and calls `action: "return"` with
`result_fact_id` and `outcome`. The sender uses `action: "outbox"` or
`action: "status"` to recover that link. `outcome: "failed"` remains accepted;
no retry is scheduled by AideMemo. Return fails closed unless the fact belongs
to the handed-off session and exact source scope and carries the receiving actor
as writer provenance. Legacy `action: "complete"` is an evidence-free
acknowledgement and does not prove task success.

`session_id` identifies task continuity, `source_id` scopes retrieval,
`actor_id` names a user-assigned account/installation, and agent/profile names
describe runtime role. Actor ids and profiles are routing metadata, not
authentication. The assignment record contains no topic, offset, consumer
group, retry state, or copied content payload.

The SDK exposes both consumption shapes:

```python
packet = memory.handoff_packet(..., from_actor="codex-one",
                               to_actor="codex-two", dispatch=True)
pending = memory.handoff_inbox(actor_id="codex-two")
accepted = memory.handoff_accept(pending[0]["handoff_id"], actor_id="codex-two")
[result_id] = memory.remember([
    {"content": "Focused tests pass", "entities": ["Release"]}
])
memory.handoff_return(pending[0]["handoff_id"], result_id,
                      outcome="succeeded", actor_id="codex-two")
memory.handoff_outbox(actor_id="codex-one", include_completed=True)
```

Hermes' `aidememo_handoff` tool returns the same structured envelope rather
than a JSON-encoded Markdown string.

## Source scoping

Use `source_id` when a shared store contains multiple teams, projects, users, or
agents.

```bash
aidememo --backend libsqlite --store ~/.aidememo/team.sqlite \
  mcp-install --target codex --source-id team-a --actor-id codex-one
```

MCP tools then default to that source namespace when the client does not pass an
explicit `source_id`; inbox calls similarly fall back to the installed
`AIDEMEMO_ACTOR_ID`. The installed command also pins the selected storage
backend and resolved store path so an agent process does not drift back to a
different config default or working directory. Use `--actor-id` independently
when multiple agent profiles share that namespace and writes need provenance.

Source scoping applies consistently to fact search/list/get, pinned context,
entity reads, graph traversal/path/export, and ID-based fact mutations. A
source-scoped entity result is returned only when that entity has facts in the
source; global entity metadata without source provenance is omitted. Identical
fact content deduplicates within one source, while the same text in two sources
keeps two independent fact IDs. Graph relations have their own source
provenance: a scoped graph read accepts only an exact relation namespace match,
so legacy unscoped edges and another source's evidence, weight, or relation type
are not exposed. Use token bindings above when the client must not be allowed to
choose or override its own scope.

This is a strong partition for cooperating agents in one trusted team store,
not a full hostile multi-tenant database boundary. Entity names and entity
types intentionally form a shared ontology across sources. If tenants must not
share even that ontology or must be protected from one another's resource use,
give them separate stores (or separate AideMemo processes) instead.
See [`Shared Memory Layer`](SHARED_MEMORY.md) for the deployment shapes,
trust boundary, and production checklist behind this choice.

For isolated Codex accounts, repeat `--codex-home` and `--actor-id` while
pointing every profile at the same explicit store. See
[`Share Memory Across Codex Profiles`](CODEX_MULTI_PROFILE.md).

## Troubleshooting

| Symptom | Fix |
|---|---|
| Agent cannot see tools | Confirm MCP config path and restart the agent |
| Claude isolated profile cannot see its skill | Set `CLAUDE_CONFIG_DIR` before `skill install --target claude` |
| One Codex profile cannot see AideMemo | Install into its active `CODEX_HOME`, or pass `--codex-home` explicitly |
| Hermes isolated profile cannot see AideMemo | Set `HERMES_HOME` before installing both the skill and MCP entry |
| pi suggests an MCP step | Update AideMemo and use `skill install --target pi` only |
| `command not found: aidememo` | Use an absolute path in MCP config |
| Agent opens the wrong store | Reinstall with global `--store`; `aidememo doctor` reports Codex store mismatches |
| Store lock errors | Use one `aidememo mcp-serve` process for shared writes |
| Wrong project context appears | Add or verify `source_id` scoping |
