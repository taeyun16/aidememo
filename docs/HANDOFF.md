---
title: Hand off a tracked task
description: Move one AideMemo workflow to another coding-agent account without copying chat history.
---

# Hand off a tracked task

Shared memory keeps project context available to every connected agent. A
handoff is the deliberate step you take when ownership changes: it sends the
same tracked session to a named agent account with a clear focus and definition
of done, then links the returned evidence to that session.

> Handoff is currently an unreleased `main` feature. Public v0.1.0 artifacts do
> not include these commands. Build the current-main CLI before following the
> automatic path:
>
> ```bash
> cargo install --path crates/aidememo-cli
> aidememo handoff --help
> ```
>
> `aidememo handoff run` executes the built-in pure-Rust worker lane directly
> with zero Python runtime dependency (you can still set
> `AIDEMEMO_WORKER_LANE_BIN` to delegate to `aidememo-worker-lane` from
> `packages/aidememo-agent-sdk`).

## The short path

### 1. Start tracked work

```bash
eval "$(aidememo session new --source-id release-team 'Review the Redis timeout patch')"
export AIDEMEMO_ACTOR_ID=codex-one
```

Facts added while `AIDEMEMO_SESSION_ID` is set stay attached to this workflow.
Record any decision, failed attempt, lesson, or open question that the next
worker will need.

### 2. Connect the destination once

```bash
aidememo agent add codex-two --type codex \
  --home /path/to/codex-two-home \
  --workspace "$PWD" \
  --source-id release-team
```

The profile contains routing metadata and paths, never credentials. AideMemo
passes the configured home to the coding agent at execution time.

### 3. Send the active session

```bash
aidememo handoff send codex-two \
  --focus "Review the Redis timeout patch" \
  --done-when "Focused tests pass and review findings are recorded"
```

`send` infers the current session and sender from the environment. It stores a
small assignment pointer rather than copying the chat or session facts.

### 4. Continue in the receiving account

```bash
aidememo handoff run codex-two
```

The runner accepts the oldest pending assignment for `codex-two`, reconstructs
the current packet from the tracked session, launches the configured coding
agent, and returns its result to the same session.

### 5. Inspect what came back

Use the id printed by `send`:

```bash
aidememo handoff show handoff-...
aidememo handoff outbox --actor-id codex-one
```

The sender sees the returned outcome and linked result fact without opening the
receiver's vendor-local chat.

## Rex live-pane, cross-session, and spare-host handoff

Inside the [Rex terminal multiplexer](REX.md), handoffs can wake a live
interactive pane, spawn a worker inside another Rex session or split, or offload
automatically onto a spare peer host:

- **Wake a live interactive pane (`--rex-wake`)**: send a sanitized one-line
  wakeup prompt to an already-running Claude Code, Codex, or Hermes pane in
  another Rex session or tab:

  ```bash
  aidememo handoff send codex-two \
    --focus "Review the Redis timeout patch" \
    --done-when "Focused tests pass and review findings are recorded" \
    --rex-session Future \
    --rex-tab "Review Tab" \
    --rex-wake
  ```

- **Launch inside a Rex window or split (`--via rex` / `--rex-spawn`)**: run
  the receiving worker inside a Rex-managed pane instead of a foreground shell:

  ```bash
  aidememo handoff run --via rex codex-two --next
  aidememo handoff send codex-two \
    --focus "Run full integration tests" \
    --done-when "Integration suite passes and result fact recorded" \
    --rex-session Future \
    --rex-spawn window
  ```

- **Offload to a spare host (`--rex-host auto` + `--with-patch`)**: probe CPU
  load, free RAM, and active panes across Rex hosts, pick the highest-scoring
  spare host, and attach any uncommitted git diff (up to 256 KiB) to the
  handoff packet so the remote worker can apply it with `--apply-patch`:

  ```bash
  aidememo rex hosts --probe

  aidememo handoff send codex-two \
    --rex-host auto \
    --rex-session Future \
    --rex-spawn window \
    --with-patch \
    --focus "Run tests on spare host" \
    --done-when "All tests pass and result fact recorded"
  ```

To share one canonical SQLite WAL store across those hosts, promote one host to
Primary, join from Client hosts over a `rex -S` SSH tunnel, and sync
incrementally:

```bash
# On the Primary host
aidememo rex promote --port 3030 --rex-host primary-box

# On a Client host
aidememo rex join --rex-host primary-box --port 3030 --tunnel \
  --token-file ~/.aidememo/primary.token
aidememo rex sync
```

See [`Rex Memory Layer`](REX.md) for the full 4-tier topology (`Host -> Session
-> Tab -> Pane`) and `git worktree` parallel editing guidelines.

## Regent and remote handoffs

Upgrade the Primary, client CLI and Regent together. Earlier MCP servers may
ignore retry keys. On a client, set up the Primary with `rex join` or use
`AIDEMEMO_PRIMARY_URL` and `AIDEMEMO_PRIMARY_TOKEN_FILE`. Health probes and
Primary tool calls use the same token.

```bash
# Generate once per assignment. Keep this value if the response is lost.
request_id=$(uuidgen)
aidememo --json handoff send reviewer --from regent --allow-unregistered \
  --auto-session --source-id rex-tab:w1 --upstream-system regent \
  --upstream-task-id 'host::w1' --focus 'Review cache changes' \
  --require-primary --idempotency-key "$request_id"
```

- A configured client rejects handoff writes when the Primary is unavailable.
  Local installations can omit `--require-primary`. Explicit
  `AIDEMEMO_OFFLINE=1` selects local operation unless the flag is required.
  `session handoff --dispatch` also sends to the configured Primary. The
  preview without `--dispatch` reads local data. Any `--output` file is
  written on the client.
- After an uncertain remote send the CLI exits nonzero and `--json` prints
  `status=unknown`. Check the sender's outbox. Retry with the original
  arguments and key. A matching request returns the current assignment with
  `replayed=true` and skips Rex wake and spawn. Verify the pane separately.
- Keys are scoped to the store, source and sending actor. The same key with
  changed assignment content in that scope is rejected. Use a fresh key for
  each new assignment, even on the same workstream. MCP accepts
  `idempotency_key` on `aidememo_handoff` with `dispatch=true`.
- The receiver can run the resume command from `handoff accept` while online
  without syncing first. When the configured Primary is unreachable, session
  resume and session-bound fact writes fail. Reconnect and retry the operation
  with the same session. This includes MCP batches with a session on any item.
  Notes without a session can still fall back to the local store.
- For a smaller board response, call `aidememo_handoff_inbox` with
  `{"action":"board","upstream_system":"regent","compact":true}`.
  The server filters before applying the limit and omits patches, base
  commits, workspace paths and request hashes.

### Private Regent receiver over Rex

To keep normal notes local, install `scripts/aidememo-handoff` in
`~/.local/bin` on both hosts. The sender needs the AideMemo CLI in
`~/.cargo/bin`. Both hosts need Python 3.9+ and a private socket directory
(`mkdir -p -m 700 ~/.aidememo/regent`). Start these two long-running commands
on the sender, replacing the Rex host and session with the receiver's values.

```bash
aidememo-handoff serve --actor air --store "$HOME/.aidememo/store.sqlite"
rex -S receiver-host forward new -s Regent \
  -R "~/.aidememo/regent/handoff.sock:$HOME/.aidememo/regent/handoff.sock"
```

Use a process supervisor to restart both commands after login. Access to the
private socket grants access to Regent assignments for the configured actor,
including their session context on acceptance. Only forward it to a trusted
account. The receiver has no general memory or sync methods. No Primary URL,
token, `rex join` or `rex sync` is needed.

Send to `air` in Regent. In a terminal on the receiver, run
`aidememo-handoff` with no arguments. Select a task number, check the sender,
focus and completion criteria, then enter an action. Press Enter on an empty
line to cancel. The number refers to the task in the displayed list even if
another assignment arrives. Reopen the menu to see newer tasks.

| Key | Action |
| --- | --- |
| `a` | Accept a pending assignment |
| `h` | Record progress on an active assignment |
| `r` | Enter a one-line result and return success |
| `f` | Enter a one-line failure report |

Run the command again when ready to report progress or a result. The menu
uses Korean in a Korean locale. With redirected input or output, the default
command prints the inbox as JSON and performs no writes. For scripts and
multiline results, use the explicit commands with the full ID.

```bash
aidememo-handoff inbox
aidememo-handoff accept "$id"
aidememo-handoff heartbeat "$id"
aidememo-handoff result "$id" "Verified the cache change"
aidememo-handoff status "$id"
aidememo-handoff recent
aidememo-handoff receipt "$id"
```

After reconnecting, run `aidememo-handoff recent` to check whether a report
arrived. In a terminal, choose a number to see the handoff ID and a read-only
preview. The list shows the latest report per assignment, including failures
and completed tasks, up to 20 from the last 1,000 Regent board entries for
the actor. Times use the receiver's local clock. With redirected input or
output, `recent` prints JSON summaries without result text.

Use `receipt "$id"` for a JSON summary with up to 500 characters of the
current result. The sender checks the fact against the recipient, session
and source. The preview is empty if evidence is missing or superseded.
The open-task menu also shows the last failed report before prompting for
a new result. If the task changed after the menu opened, reopen it to review
the new state before submitting.

The sender records the result in the assigned session and returns the fact
ID to Regent. Use `--outcome failed` to report a failed attempt. If the
connection drops, check `aidememo-handoff status "$id"`. You can repeat the
same `result` command with the same text and outcome. If only the evidence
was saved, the store reuses its ID and the receiver finishes the return.
Replaying the current result preserves the revision and return time. A
completed handoff rejects different text or a different outcome. A failed
handoff stays open for a new report or a later success.

If you know the fact ID, you can also retry
`aidememo-handoff return "$id" "$fact_id"` with the same outcome. Use the
ID if a privacy filter changed the stored text.

## What stays the same

| Stays with the workflow | Changes with the worker |
|---|---|
| `session_id`, durable facts, decisions, failures, and result evidence | `actor_id`, coding-agent installation, runtime, and role |
| Project or tenant scope under `source_id` | The explicit `focus` and `done_when` for this assignment |
| The auditable fact history | Vendor-local chat or process state |

Shared memory and handoff are complementary:

- **Shared memory is always on.** Connected agents can retrieve durable project
  knowledge from the same source-scoped store.
- **Handoff is deliberate.** Use it when a named worker should take ownership of
  a tracked task and return evidence.

## Manual receiver flow

Use the manual lifecycle when the receiving runtime has no verified automatic
adapter or an orchestrator needs explicit control:

```bash
aidememo agent add cursor-review --type manual --workspace "$PWD" \
  --source-id release-team
aidememo handoff send cursor-review --focus "Review the patch"

AIDEMEMO_ACTOR_ID=cursor-review aidememo handoff inbox
AIDEMEMO_ACTOR_ID=cursor-review aidememo handoff accept handoff-...

# Resume the session id printed by accept, then record receiver-owned evidence:
eval "$(aidememo session resume --source-id release-team session-...)"
export AIDEMEMO_ACTOR_ID=cursor-review
aidememo fact add "Review passed" --type note --entities Release \
  --source-id release-team --actor-id cursor-review
aidememo handoff return \
  --outcome succeeded \
  --result-fact-id 01... \
  handoff-...
```

`handoff run cursor-review` intentionally refuses because a manual profile has
no process adapter. `return` also fails closed unless the result fact is
attached to the handed-off session, uses its exact `source_id`, and was written
by the receiving actor.

## Routing model

| Field | Job |
|---|---|
| `session_id` | Continuity: the tracked workflow the receiver resumes |
| `source_id` | Scope: the project, team, or tenant facts the workflow can retrieve |
| `actor_id` | Address: a user-assigned account or installation alias; not authentication |
| agent/profile | Runtime metadata describing where the work should run |
| `focus` | The next concrete objective |
| `done_when` | The observable completion condition |

Without dispatch, `aidememo session handoff` remains a read-only packet preview.
With dispatch, the receiver pulls one assignment pointer and `accept`
reconstructs the packet from current session evidence.

## Operational boundary

- `handoff board` is a derived view of `ready`, `in_progress`, `attention`, and
  `returned` assignments. It is not another Kanban system.
- Automatic runs time out after 1800 seconds by default. Use
  `handoff run codex-two --timeout 14400` for longer work.
- Long-running workers record an AideMemo heartbeat every 3600 seconds by
  default.
- A linked Hermes card remains owned by Hermes for claims, dependencies, retry,
  and completion. AideMemo carries the external session pointer and result
  evidence.
- The assignment ledger is not a message broker. It has no topics, offsets,
  consumer groups, delivery retries, or exactly-once execution guarantee.
- Concurrent accept, heartbeat, and return writers use compare-and-swap
  revisions. Automatic workers also use a unique claim token, so an active
  assignment rejects competing claims. A fact-linked failed assignment may be
  reclaimed by a new token and increments `attempt_count`. A stale writer fails
  with `transaction_conflict`; this prevents lost updates and duplicate active
  claims but does not provide a renewable worker lease or crash retry.
- Result return is fail-closed: the fact must belong to the handed-off session
  and exact source scope and carry the receiving actor as writer provenance.
- A returned result is linked evidence, not automatic proof that the downstream
  model completed the task correctly. Validate `done_when` separately.

## Hermes project and tenant scopes

The Hermes plugin can derive a default AideMemo scope from dispatcher metadata
without copying Kanban lifecycle state into the handoff ledger:

```yaml
plugins:
  aidememo:
    store_path: ~/.aidememo/hermes-shared.sqlite
    source_from_hermes: board_tenant
    actor_from_hermes_profile: true
    lock_retry_ms: 5000
```

`board` maps `HERMES_KANBAN_BOARD=aidememo` to
`source_id=hermes:board:aidememo`. The recommended `board_tenant` mode appends
the task tenant when `HERMES_TENANT` is present, while non-tenant cards share
the board scope. An explicit plugin `source_id` or `AIDEMEMO_SOURCE_ID` always
wins. Likewise, an explicit actor wins before the optional
`hermes:<HERMES_PROFILE>` provenance mapping.

This mapping is a trusted-process convenience. It does not authenticate a
gateway user or channel. A single gateway process with one fixed plugin source
shares that memory across its sessions. For mutually untrusted gateway clients,
run separate Hermes profiles/gateways and stores, or use AideMemo HTTP MCP with
`--auth-bindings-file` so bearer tokens are bound to fixed `source_id` and
`actor_id` values.

For tool-level schemas, read [`MCP setup`](MCP.md). For SDK and lower-level
orchestrator patterns, read [`Agent workflows`](AGENT_WORKFLOWS.md). Run
`scripts/demo-agent-handoff.sh` for the zero-token protocol smoke.
