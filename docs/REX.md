---
title: Rex Memory Layer
description: Use AideMemo as the local-first memory and CAS handoff plane inside the Rex terminal multiplexer.
---

<p><img src="/img/aidememo-logo.png" alt="AideMemo logo" width="56" height="56" /> &nbsp;&nbsp; <img src="/img/rex-icon.png" alt="Rex terminal icon" width="56" height="56" /></p>

# Rex Memory Layer

[Rex](https://www.superlogical.com/rex) (`>= 1.0.1`) is a programmable terminal multiplexer with Lua configuration, session restore (`OSC 7577`), program status tracking (`OSC 7501`), and multi-host SSH forwarding. AideMemo pairs with Rex as a local-first memory and compare-and-swap (CAS) handoff pointer layer so interactive coding agents and worker panes share durable project context without losing tab isolation.

The pane observer, review queue and selected project sharing described here
are available in this checkout after the v0.2.2 tag. Check `aidememo rex --help`
for both `memory` and `share` before setup. A checkout build may still report
the tagged version number.

## 1. 3-Layer Split

AideMemo keeps terminal execution, memory persistence, and agent orchestration strictly separated:

| Layer | Responsibility | Examples |
|---|---|---|
| **Rex Execution Plane** | Window/pane lifecycle, SSH tunnels, status badges, and session restore | `rex`, Lua palette actions, `OSC 7501`, `OSC 7577` |
| **AideMemo Memory + CAS Handoff Pointer Plane** | Embedded SQLite 3.51 WAL store (FTS5 + JSONB + semantic HNSW) and revision-checked assignment pointers | `aidememo`, `~/.aidememo/store.sqlite`, `aidememo_handoff` |
| **Coding Agents** | Interactive reasoning, code edits, and explicit fact writes inside panes | Claude Code, Codex, Cursor, OpenCode, Antigravity, Hermes Agent, pi |

High-level fleet control stays outside AideMemo. Upstream orchestrators and dispatchers (such as Hermes Kanban or user scripts) own scheduling, retries, and task lifecycle; AideMemo is neither a message broker nor a fleet controller.

## 2. One-Command Zero-Config Bootstrap

Run one command to configure Rex, promote the shared SQLite WAL ledger, and register every detected coding agent:

```bash
aidememo rex setup --force
```

`aidememo rex setup --force` performs four steps:

1. **Rex Lua integration**: writes `~/.config/rex/aidememo.lua` and `~/.config/rex/aidememo-events.lua`, inserts `require("aidememo")` into `~/.config/rex/init.lua`, and runs `rex config check`.
2. **Global WAL store promotion**: promotes an unconfigured default store to `~/.aidememo/store.sqlite` and sets `store.lock_retry_ms = 5000` in `~/.aidememo/config.toml` so concurrent CLI and MCP callers across tabs share one WAL database with retries for lock contention (pass `--keep-store` to keep the existing `store.path`).
3. **Agent skills & user-scoped MCP**: installs `~/.agents/skills/aidememo` plus per-agent skills and registers user-scoped MCP servers (for example `claude mcp add -s user` so all tabs see AideMemo).
4. **`SessionStart` hooks**: installs `SessionStart` hooks in `~/.claude/settings.json` and `~/.codex/hooks.json` that execute `aidememo rex session-start --agent <AGENT>`.

Useful flags and manual reload commands:

```bash
# Preview changes without writing files
aidememo rex setup --print

# Skip agent bootstrap or install for all file-based agent targets
aidememo rex setup --no-agents
aidememo rex setup --force --all-agents

# Validate and reload Rex configuration manually
rex config check
rex config reload
```

### Check existing connections after an upgrade

Use **AideMemo: View Pane Memory** in any local terminal, including a busy
agent pane. It reads the active project or tab without sending input.
**Prime Current Agent Pane** sends a prompt. It does not reconnect MCP.

Open **AideMemo: Check Agent MCP** in a local Codex or Claude pane,
directly or through **View Pane Memory**. Once the observer sees a working
agent become idle on macOS, it requests a desktop notice if the executable
differs or no direct child was seen. An unchanged finding for the same
process does not repeat. Check already idle panes manually. Visibility
depends on macOS notification settings.

```bash
aidememo rex memory start
aidememo --json rex memory connections
aidememo rex memory connections --alerts off
aidememo rex memory connections --alerts on
```

The notice setting covers all local panes using this store. A `current`
image matches the installed executable. An `unobserved` child can be normal
for daemon clients. Neither result establishes MCP responsiveness.

When `ready` is true, the menu rechecks the process and idle state before
showing instructions. If you need a new connection, confirm work has
finished, save drafts and exit the agent normally. In the same directory
and account, append `resume` (Codex) or `--resume` (Claude) to your usual
launcher and choose the original conversation. Only a trusted Claude
record matching the current process and directory can supply a conversation
ID. Rex sends no input and closes no panes. Verify with the menu and an
actual memory read after resuming.

For a local store with tab isolation, run the following from the checkout
after reloading the palette. The second command uses Python 3.9+.

```bash
aidememo mcp --shared status
python3 scripts/rex-connections.py --json
```

Each row compares the palette's session and window with Rex and tests a
fresh stdio inbox read using the same pane, directory and store. A temporary
read-only actor hint checks automatic source selection. The check uses
offline routing. It prints no transcripts, assignment text or memory content.

On macOS and Linux, `direct` compares the executable of each immediate
AideMemo child with the installed CLI by device and inode. `different`
can mean an old executable or another installation. `unknown` means the
image could not be identified. An empty array means no direct child was
observed, which is normal for some daemon clients. A fresh probe cannot
verify an existing client's environment or approvals. The script exits 1
for no terminals, a failed probe or a different executable.

Use `--all-processes --json` to include desktop and background clients,
the shared worker and the observer. The report contains `panes`, `processes`
and the totals `images` and `probes`. A null block means the immediate parent
was not observed in a foreground pane. Process names alone cannot establish
which AideMemo subcommand is running. Verify the owner before restarting
anything. Both process modes report unreadable executable identities as
`unknown` and exit 1 on unknown or different images.

For a quick check without calling Rex, opening a store or counting cache
hits, run `python3 scripts/rex-connections.py --processes-only`. On macOS
a single lsof snapshot checks the selected PIDs.

If sharing is already enabled, `aidememo mcp --shared restart` updates the
shared worker. Each agent still owns its stdio process, including inbox
defaults. Reload the client's MCP configuration when supported. Otherwise
wait for tasks to finish, preserve drafts, and resume the exact conversation
in its original profile and directory. Reuse the original launcher, including
any Rex shell function that configures companion servers like Regent.
Copying process arguments alone can lose per-launch credentials. Older clients can pass both
`actor_id` and `source_id` explicitly to `aidememo_handoff_inbox` for
`list` or `outbox` in the meantime.

### Local pane memory on Unix

Run `aidememo rex setup --memory` for initial setup. On a configured host, use
`aidememo rex memory start` to leave existing agent settings untouched. To
upgrade the bundled palette on such a host, review local Lua customizations
before using `aidememo rex setup --memory --no-agents --force`.

```bash
aidememo rex setup --memory --no-agents --print
aidememo rex memory start
aidememo --json rex memory status
aidememo --json rex memory context
aidememo rex memory stop
```

One observer per store starts an embedded Lua script with `rex do --all`.
It follows local terminal process changes for the current OS user and checks
open panes again every five seconds. It needs access to the local Rex Unix
socket. It reads process metadata only and never types into panes. A dropped
stream triggers a reconnect. Use `aidememo rex memory run` for foreground
diagnostics or a per-user service manager. Background start does not install
a login service. Restart it after reboot or a binary upgrade.

Use **AideMemo: View Pane Memory** in the Rex palette for any local terminal.
Codex and Claude can use their existing trusted SessionStart hooks. Other
agents can run `aidememo rex memory context` from the pane. The observer
does not send unsolicited model prompts or replace MCP tools.

The observer holds up to three current fact previews per pane in memory.
A hook checks the store, host, session, window, block, canonical working
directory, read source, and SQLite data version. A miss or an unavailable
observer falls back to a live read. Actor-specific handoffs always use a
live read. Check `memory_cache_hit` in JSON context output. The status
counters describe observed processes and requests, without recording the
fact text. They cannot confirm that a model used a result.

In JSON status, `sessions` is keyed by Rex session ID. A row expires when a
successful scan no longer sees any of its panes. Agent totals last until the
observer restarts. `nonempty_hits` counts cached replies with previews and
`empty_hits` counts cached replies without them. Their sum is `hits`.
`miss_reasons` separates stale snapshots, unseen panes, moved tabs, directory
changes, source changes and changes to the store. A miss can still return
useful facts from a live read. These counters exclude direct MCP calls and
requests that never reach the observer. SessionStart previews show the
observation date in UTC, falling back to creation time.

To share one project source across explicitly selected local checkouts,
repeat `--worktree` as needed. Register independent repositories under
different names. The deepest matching registered directory wins for the
same store. Existing session bindings and linked tabs keep their scope.

```bash
aidememo project create app --path "$HOME/.aidememo/store.sqlite" \
  --workspace "$HOME/lab/app" --worktree "$HOME/lab/app-review"
aidememo project show app
```

To save a summary for review, pass a short message or pipe up to 8192
bytes on stdin. The configured write privacy policy runs before queuing.
Suggestions are stored locally in a private directory under
`~/.aidememo/rex-memory`. Only the same store and primary source may
review them. Approval uses the original actor ID when provided. Automatic
suggestions are disabled by default.

```bash
printf '%s\n' 'Lesson: check the migration before deploying.' | aidememo rex memory suggest --type lesson
aidememo rex memory pending
aidememo rex memory approve ID
# To reject a different suggestion
aidememo rex memory discard ID
```

In **View Pane Memory**, select the count of current facts for **Memory Audit**.
The same counts are available from `aidememo --json rex memory audit` on Unix.
The audit covers the primary write source only, even with linked reads. It
shows how that source was chosen, how many records were replaced, how many
current facts are pinned or have an author or reference, and how many
suggestions await review. Counts measure field presence. Check the actual
evidence before relying on a decision.

Use **Review Memory… → Save with reference…** or
`aidememo rex memory approve --source docs/adr.md#utc ID` for a reviewed
document or commit reference. Add `--local-only` to keep a new fact on this Mac.
References stay local in selected project sharing. Set `AIDEMEMO_ACTOR_ID`
when suggesting a fact to identify its author. Approval preserves that identity
and the observation time. A matching older record with different evidence
leaves the suggestion pending. Automatic capture recognizes bold labels such
as `**Lesson:**` and `**교훈:**` and skips exact text already saved in the same source,
including superseded records.

For automatic reference capture, put a plain `Source:` or `근거:` line immediately after a labeled decision, lesson or error. Use a relative document or code path such as `docs/adr.md#utc` or a hexadecimal commit ID. The hook never opens that path. Review the attached reference before approving. To correct it, choose **Replace reference…** or pass `--source` at approval. A matching registered Git workspace also supplies its revision at suggestion time. Use **Use captured commit…** only after checking it. The revision alone does not establish evidence.

### Carry a verified lesson into another session

Local Unix Rex stdio clients expose `aidememo_memory_suggest` alongside the 29
common tools. Send a one-line `summary` (up to 1024 UTF-8 bytes), `fact_type`
(decision, lesson, error, convention or pattern) and optional `source` (checked
relative file path or commit). The local client determines scope and actor.
HTTP, Primary forwarding and the shared worker never handle the proposal.
No final-answer label or Stop hook is needed. For an older client, check
the scope and use the CLI.

```bash
aidememo rex memory suggest --type lesson --source docs/REX.md "Verify the agent is still idle before showing resume steps."
aidememo --json rex memory audit
aidememo rex memory promote --to PROJECT FACT_ID
```

CLI, MCP and Stop capture share exact-content checks, secret-prefix filtering
and a limit of 50 pending items per scope. Direct proposals report `queued`
(new), `duplicate` (pending), `known` (already saved or superseded) or `full`
(at capacity). Nothing is auto-approved. On macOS, when the observer sees a
working pane become idle, new pending items from that turn are counted in
the same after-turn notice.

In **Review Memory**, verify evidence and choose local or project storage.
In **View Pane Memory**, propose one tab-only fact to a registered workspace
on the same store. The original stays intact. Private, local-only or replaced
facts cannot be proposed. Review in the target project. **Memory Audit** shows
local `review` event counts since instrumentation began. The `ratings` section
counts explicit search ratings per session and current fact. A read alone
never counts as a rating.

### Reviewed Stop hooks and local inbox profiles

On Unix, use an installed binary and preview the profile change first.
The hook pins the executable and selected store. It applies to local Rex
panes using this agent profile. Leave it disabled on profiles where final
answers must stay private to the conversation. Use the same binary and
store to remove it. Existing hooks are preserved.

```bash
aidememo rex memory hook --agent codex --print
aidememo rex memory hook --agent codex
# Alternatively choose --agent claude
aidememo rex memory pending
aidememo rex memory approve ID
aidememo rex memory hook --agent codex --remove
```

The command reads only the Stop event on stdin. It never follows transcript
paths. Clients that omit `last_assistant_message` produce no candidates.
Use a single line starting with `Decision:`, `Lesson:`, or `Error:` in the
final answer for durable findings. Korean labels `결정`, `교훈`, and `오류`
work too. Fenced examples, known credential prefixes and duplicate pending
summaries in the same store and source are skipped. The input limit is 64 KiB.
At most three candidates of up to 1024 bytes each are queued per event,
with a cap of 50 pending items per scope for automatic capture.
The configured privacy filter still applies. Review each candidate before
approval. The hook does not replay failed MCP calls.

For local Rex stdio, the MCP installer sets `AIDEMEMO_INBOX_ACTOR` for
standard profiles such as `~/.codex2` and `~/.claude` when no writer alias is
configured. These resolve to `codex2` and `claude`. Reinstall the MCP entry
to pick up this setting. The hint applies only to scoped list and outbox
reads. An explicit actor or `AIDEMEMO_ACTOR_ID` takes precedence. Use
`--actor-id` for custom profiles and to perform handoff transitions.

## 3. 4-Tier Topology (`Host -> Session -> Tab -> Pane`)

AideMemo models Rex's full four-tier hierarchy: **Host -> Session -> Tab -> Pane**:

```mermaid
flowchart TB
  host["Host (host_id)<br/>local or remote SSH peer"]
  session_work["Session: work<br/>rex-session:&lt;id&gt;"]
  session_future["Session: Future<br/>rex-session:&lt;id&gt;"]
  tab_a["Tab A (window_id)<br/>write source: rex-tab:&lt;window_id&gt;"]
  tab_b["Tab B (window_id)<br/>write source: rex-tab:&lt;window_id&gt;"]
  pane_1["Pane 1 ($REX_BLOCK)<br/>Claude Code"]
  pane_2["Pane 2 ($REX_BLOCK)<br/>Codex"]
  pane_3["Pane 3 ($REX_BLOCK)<br/>Worker"]
  read_merge["Multi-source read scope<br/>rex-tab:A|rex-tab:B"]

  host --> session_work
  host --> session_future
  session_work --> tab_a
  session_future --> tab_b
  tab_a --> pane_1
  tab_a --> pane_2
  tab_b --> pane_3
  tab_a -. "aidememo rex link" .-> read_merge
  tab_b -. "aidememo rex link" .-> read_merge
```

With `rex.tab_isolation = true` (the default), each Rex Tab (`window_id`) is keyed by `host_id::window_id` in `~/.aidememo/rex-sessions.json` with a fallback write namespace of `rex-tab:<window_id>`. Without a bound `aidememo_session_id` or linked sources, the deepest registered workspace or worktree on the same store supplies the `source_id`. Two panes in one tab can therefore use different project sources. Explicit source overrides take precedence.

When you link tabs or sessions, writes remain bound to the active Tab's primary `source_id`, while reads join the primary scope and linked namespaces with `|`:

```bash
# Inspect sessions and tabs across the host
aidememo rex sessions
aidememo rex tabs --session Future
aidememo rex tabs --all

# Move a tab to another Rex session while keeping its source_id and session_history
aidememo rex move-tab "Build Tab" --to Future --focus

# Link another tab, an entire Rex session, or a shared group namespace for | multi-source reads
aidememo rex link "Future:Build Tab"
aidememo rex link --session Future
aidememo rex link --group team-sprint "Worker Tab"

# Remove one link or clear all linked sources from the current tab
aidememo rex unlink "Review Tab"
aidememo rex unlink --all
```

Manual session bindings can also be managed with `aidememo rex status`, `aidememo rex bind`, and `aidememo rex unbind`.

## 4. Live-Pane & Worker Handoff

AideMemo supports two Rex-native handoff patterns over the same CAS assignment ledger (`aidememo handoff send` / `accept` / `return`):

- **Live-pane wakeup (`--rex-wake`)**: keeps long-lived interactive agents open in separate Rex panes and sends a sanitized single-line prompt (`aidememo rex wake`) to the target pane:

  ```bash
  aidememo handoff send reviewer \
    --focus "Review the SQLite WAL lock retry patch" \
    --done-when "Focused tests pass and review fact recorded" \
    --rex-session Future \
    --rex-tab "Review Tab" \
    --rex-wake
  ```

- **Pure-Rust worker launch (`--via rex` or `--rex-spawn`)**: spawns a one-shot worker inside a Rex window or split pane with zero Python runtime dependency:

  ```bash
  # Launch an existing pending handoff inside a Rex window or split
  aidememo handoff run --via rex codex-two --next

  # Or dispatch and immediately spawn a Rex window for the worker
  aidememo handoff send codex-two \
    --focus "Run regression suite" \
    --done-when "All tests pass and result fact recorded" \
    --rex-session Future \
    --rex-spawn window
  ```

When multiple agents edit the same repository in parallel Rex panes, isolate each worker in its own `git worktree` while pointing `--store` at the single shared `~/.aidememo/store.sqlite` WAL ledger and assigning distinct `--actor-id` values:

```bash
git worktree add ../repo-worker-a -b feat/worker-a
git worktree add ../repo-worker-b -b feat/worker-b
```

## 5. Multi-Host Cluster & Spare-Host Handoff

When working across multiple Rex hosts (such as a laptop and a remote build or GPU workstation), AideMemo can probe host capacity and offload handoffs automatically or sync through a Primary/Client cluster.

```bash
# Probe CPU load, available RAM, reachability, and active sessions/panes across hosts
aidememo rex hosts --probe

# Auto-select the spare host and attach uncommitted git changes (<=256 KiB)
aidememo handoff send reviewer \
  --rex-host auto \
  --rex-session Future \
  --rex-spawn window \
  --with-patch \
  --focus "Run full test suite on spare host" \
  --done-when "Tests pass and result fact recorded"
```

### Share selected projects between two trusted machines

Open **AideMemo: View Pane Memory** from a local terminal. The sharing row
opens **Project Sharing…** with the current project, role, matched projects,
last exchange and pause control. The client also offers **Sync selected
projects now**. **Review Memory…** lists suggestions for the active write
scope. In a selected project, choose **Keep on this Mac** when reviewing a
suggestion or saving a new fact via **Remember Fact…** to exclude it from
this exchange. This does not retract any previously shared copy.

Each machine keeps its own SQLite store, MCP, review queue and local Rex
role. Project sharing runs separately. Use a trusted Rex connection between
two accounts you control. The transport relies on the Rex connection and
private Unix sockets under `~/.aidememo/rex-share`. A process with access
to that account can also use the socket. No HTTP listener is required.

Register the same project name on each machine, using its local workspace
and existing store path. Check `aidememo project list` first. Skip creation
for an existing matching project. The examples assume the default store.

```bash
aidememo project create example --workspace "$HOME/src/example" --path "$HOME/.aidememo/store.sqlite"
```

On the client, configure the allowed names and start the service. On macOS,
run the installer from the checkout, omitting `--apply` for a preview.

```bash
aidememo rex share setup --role client --source example
python3 scripts/rex-share-launchd.py --apply
```

On the primary, use the client's Rex host label and a persistent session
that already exists there. Keep that session available across restarts.

```bash
aidememo rex share setup --role primary --source example
python3 scripts/rex-share-launchd.py --peer laptop --session Memory --apply
```

The per-user agents run at login and retry after exit. For manual operation
on Unix, run `aidememo rex share run` on both machines and keep this reverse
forward running on the primary in a separate terminal.

```bash
rex -S laptop --autostart=false forward new -s Memory -R "~/.aidememo/rex-share/peer.sock:$HOME/.aidememo/rex-share/primary.sock"
```

Repeat `--source` for each allowed name. Running setup again replaces
the list and preserves pause state. The client sends its list of names to
the primary during negotiation. Only exact matches can exchange facts.
By default this includes existing and future current decisions, lessons
and conventions. Both sides must specify `--include-notes` to add notes,
claims, patterns and errors. The exchange sends project, type, text and
observation time. Review the text itself for sensitive details. Known secret
prefixes, private/local-only/no-share tags, imported records, and items
over 16 KiB are excluded. Each message is limited to 4 MiB.

The client retries every 30 seconds. When the eligible set changes it sends
a snapshot. Received facts are deduplicated locally and tagged `rex-shared`.
Counts refer to exchanged items, including duplicates. An edit can add
a new fact. Deletions, pins, references, review queues and handoffs stay
local. Each side must remove unwanted copies independently.

When both peers support replacements, a new import also gets a version tag.
If the original writer later uses `aidememo fact supersede OLD NEW`, the next
exchange can link the unchanged copy to its successor in the same project.
Only fingerprints of previously exchanged versions accompany the new text.
Eligible intermediate replacements can be skipped while offline. A private
or excluded intermediate breaks the chain. Local originals, edited or pinned
copies, imports from older versions and records that collide with a local
fact require manual review. In **Project Sharing…** or
`aidememo --json rex share status`, `replacements` shows negotiated support
and `superseded` counts local links applied during the last exchange.

```bash
aidememo --json rex share status
aidememo rex share sync                  # client only
aidememo rex share pause                 # all selected projects on this machine
aidememo rex share resume
aidememo rex memory approve --local-only ID
python3 scripts/rex-share-launchd.py --remove --apply  # run on each Mac to unload jobs
```

For an active project check `running`, `matched` and `recent_exchange`.
The last field indicates an exchange within 90 seconds while sharing is unpaused. If stale, check both
services, pause state, project names, the remote session and
`rex -S laptop forward ls --json`. Local reads and writes remain available
while offline. Unloading the jobs preserves settings and stored facts.

### Full-store cluster

`aidememo rex sync` exchanges the entire store in both directions.
Project filters and local-only tags above apply only to `rex share`.
Use the following commands only when both hosts may access all sources. Before joining, securely provision the generated token file on the client at the indicated path.

```bash
# On the Primary host: starts authenticated mcp-serve and generates ~/.aidememo/primary.token
aidememo rex promote --port 3030 --rex-host primary-box

# On a Client host: opens an SSH tunnel via `rex -S` and points rex.primary_url at Primary
aidememo rex join --rex-host primary-box --port 3030 --tunnel --token-file ~/.aidememo/primary.token

# Pull/push incremental changes between Client cache and Primary
aidememo rex sync

# Return the Client host to standalone local mode
aidememo rex leave
```

From MCP, agents call `aidememo_handoff_inbox` with `action: "topology"` or `action: "hosts"` to inspect Rex sessions, tabs, and host capacity scores, then call `aidememo_handoff` with `rex_host: "auto"`, `rex_session`, `rex_tab`, `rex_wake`, `rex_spawn`, and `with_patch`. See [`MCP Setup`](MCP.md) and [`Hand off a tracked task`](HANDOFF.md) for full tool schemas and lifecycle rules.

## 6. Terminal Protocols, Palette Actions & Diagnostics

### Terminal Protocols (`OSC 7501` & `OSC 7577`)

- **Program status (`OSC 7501`)**: `aidememo` emits `working`, `blocked`, `done`, and `error` updates under `app=aidememo`. Run the event listener across all sessions to log transitions and trigger desktop notifications:

  ```bash
  rex do ~/.config/rex/aidememo-events.lua --all
  ```

- **Resume trust (`OSC 7577`)**: `~/.config/rex/aidememo.lua` registers `resume.trust.aidememo_watch`, `resume.trust.aidememo_serve`, and `resume.trust.aidememo_pending` so Rex can restore long-running AideMemo processes cleanly. `aidememo` strips `OSC7577_TOKEN` from spawned child processes so child CLIs cannot spoof the parent pane's resume frame.

### Choose the terminal for a palette action

Each action uses the terminal that invoked it. The foreground process can
identify the project directory even when a full-screen agent has never
reported a shell path. If Rex omits the target, choose the terminal by
session, agent, directory and block suffix. Cancel to leave everything
unchanged. When there is no eligible terminal, open a shell in the project.
For a noninteractive read from a Rex terminal, target its exact block.

```bash
rex do -s "$REX_BLOCK" -b "$REX_BLOCK" aidememo_pane_context json=true --json
```

On a desktop connected to a registered Rex peer, **View Pane Memory**,
**Project Sharing…** and **Review Memory…** can show the remote previews,
sharing status and suggestion count. These views are read-only. Use the
owning machine to approve suggestions or change settings. Both machines
need the updated plugin. If the peer cannot be resolved the action stops,
so a remote selection cannot write to the local store.

### Lua Palette Actions

`~/.config/rex/aidememo.lua` registers twelve Rex command-palette actions (and forwards `REX_BLOCK` on every invocation):

| Action name | Purpose |
|---|---|
| `aidememo_search` | Prompt for a query, run `aidememo search`, and open the selected fact |
| `aidememo_remember` | Pick a fact type and record a durable fact |
| `aidememo_handoff_board` | Browse `ready`, `in_progress`, `attention`, and `returned` handoffs |
| `aidememo_session_canvas` | Open `aidememo session canvas` for the bound session or choose a tracked session in the current scope |
| `aidememo_workspace` | Open a 65/35 split with a shell on the left and canvas/board on the right |
| `aidememo_tab_link` | Link another Rex Tab or unlink existing Tab links |
| `aidememo_hosts` | Inspect cluster role, probe `rex hosts`, or run `rex sync` |
| `aidememo_agent_mcp` | Check the local agent executable and see optional resume steps after a turn |
| `aidememo_pane_context` | View recent memory and pending handoffs in the current pane |
| `aidememo_project_share` | Inspect project sharing and pause, resume or sync |
| `aidememo_review_memory` | Review suggestions and save or discard a selected item |
| `aidememo_prime_pane` | Send a one-line context-loading prompt to the active agent pane |

### Diagnostics

Run `aidememo doctor --json` inside any Rex pane to verify `REX_BLOCK` detection, `~/.config/rex/init.lua` wiring, `rex.role`, `tab_isolation`, `window_id`, `linked_sources`, host count, and bound sessions under the `"rex"` JSON field:

```bash
aidememo doctor --json
```
