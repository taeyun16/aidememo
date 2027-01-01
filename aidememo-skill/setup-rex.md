---
kind: doc
title: AideMemo setup for Rex terminal
---

# Use AideMemo with Rex

<p>
  <img src="../website/static/img/aidememo-logo.png" alt="AideMemo logo" width="48" height="48">
  <img src="../website/static/img/rex-icon.png" alt="Rex logo" width="48" height="48">
</p>

[한국어](setup-rex.ko.md)

[Rex](https://www.superlogical.com/rex) (`>= 1.0.1`) is a programmable terminal
with Lua configuration, session restore (`OSC 7577`), program status tracking
(`OSC 7501`), and live pane control via the `rex` CLI. Pairing Rex with
AideMemo lets multiple coding agents work in parallel panes while sharing one
memory store and auditable handoff ledger.

## Prerequisites

```bash
cargo install --path crates/aidememo-cli
rex --version
aidememo --version
```

`aidememo` and `rex` must both be on `PATH`. Inside a Rex pane, Rex puts
`$REX_BIN_DIR` on `PATH` and exports `REX_BLOCK` and `REX_SERVER`.

## 1. Zero-Config Rex & Agent Auto-Bootstrap (`aidememo rex setup`)

Run one command to configure everything for both newly launched and already-open Rex panes:

```bash
aidememo rex setup --force
```

This single command:
1. Installs `~/.config/rex/aidememo.lua`, `aidememo-events.lua`, and loads `require("aidememo")` in `init.lua`.
2. Promotes the default unconfigured store to `~/.aidememo/store.sqlite` (and sets `store.lock_retry_ms = 5000`) so CLI and MCP across every Rex tab/repo share one SQLite WAL ledger while isolating each tab to `rex-tab:<window_id>`.
3. Auto-detects installed agents (`claude`, `codex`, `cursor`, `opencode`, `antigravity`, `pi`, etc.), installs the bundled skill (`~/.agents/skills/aidememo` + agent skill dirs), registers MCP (`claude mcp add -s user` so all tabs see it), and installs `SessionStart` hooks for Claude Code and Codex running `aidememo rex session-start`.

Use **View Pane Memory** in an open pane. **Prime Current Agent Pane** sends a prompt. Use the client's reconnect command to reload MCP.

Open **Review Memory…** for suggestions or **Project Sharing…** for pair status. Use `aidememo rex share sync` on the client for selected projects. `aidememo rex sync` exchanges changes for all sources both ways. See the [setup guide](../docs/REX.md).

To check or reload manually:

```bash
rex config check
rex config reload
```

This adds twelve command-palette actions (`aidememo_search`, `aidememo_remember`,
`aidememo_handoff_board`, `aidememo_session_canvas`, `aidememo_workspace`,
`aidememo_tab_link`, `aidememo_hosts`, `aidememo_pane_context`, `aidememo_agent_mcp`,
`aidememo_project_share`, `aidememo_review_memory`, `aidememo_prime_pane`) and
`resume.trust.aidememo_*` rules for `watch`, `mcp-serve`, and `pending review`.
`aidememo.lua` forwards `REX_BLOCK` when running `aidememo` from palette actions
so Tab-scoped commands resolve the active pane accurately.

Optional background event listener for `OSC 7501` status alerts across all
sessions:

```bash
rex do ~/.config/rex/aidememo-events.lua --all
```

## 2. Multi-Agent Collaboration Patterns

### Pattern A: Live Pane Collaboration (`handoff send --rex-wake`)

Keep long-lived interactive agents (Claude Code, Codex, Hermes, etc.) open in
separate Rex panes, all pointing at one shared AideMemo store via `--store` and
distinct `--actor-id` values:

1. Create a shared tracked session:

   ```bash
   eval "$(aidememo --store "$(pwd)/_meta/wiki.sqlite" session new --source-id project:my-app 'Implement feature X')"
   ```

2. Dispatch an assignment and wake the receiving agent's Rex pane:

   ```bash
   aidememo --store "$(pwd)/_meta/wiki.sqlite" handoff send reviewer \
     --focus "Review the auth changes and run integration tests" \
     --done-when "Focused tests pass and review fact recorded" \
     --rex-wake \
     "$AIDEMEMO_SESSION_ID"
   ```

3. The receiving pane wakes with the handoff context, inspects and accepts it
   (`aidememo handoff accept <handoff_id>`), records evidence as a fact, and
   returns (`aidememo handoff return --outcome succeeded --result-fact-id <id> <handoff_id>`).

### Pattern B: Pure-Rust Orchestration (`handoff run --via rex`)

When you want AideMemo to drive a one-shot worker inside a Rex-managed pane or
split without manually managing the worker pane:

```bash
aidememo --store "$(pwd)/_meta/wiki.sqlite" handoff run --via rex codex-two --next
```

AideMemo launches the configured agent installation (`aidememo agent add ...`)
inside a Rex pane, monitors progress, and records completion back to the
handoff ledger.

## 3. Git Worktree Isolation

When multiple agents edit the same repository in parallel Rex panes, give each
pane its own `git worktree` while keeping a **single shared AideMemo store**:

```bash
git worktree add ../repo-worker-a -b feat/worker-a
git worktree add ../repo-worker-b -b feat/worker-b
```

- Every pane points `--store` (or `AIDEMEMO_STORE`) at the same absolute store
  path and enables retry ergonomics (`aidememo config set store.lock_retry_ms 5000`,
  or `aidememo daemon start` for >4 concurrent writers).
- Each pane uses a distinct `--actor-id` (`codex:worker-a`, `claude:worker-b`)
  so fact provenance and handoff ownership remain unambiguous.

## 4. Terminal Protocols (`OSC 7501` & `OSC 7577`)

- **Program Status (`OSC 7501`)**: `aidememo` panes report `working`, `blocked`,
  `done`, and `error` states under `app=aidememo`. Rex shows spinners/badges in
  unfocused tabs and triggers `terminal.program_status_changed` for
  `aidememo-events.lua`.
- **Program Resume (`OSC 7577`)**: `aidememo.lua` enables `resume.trust` rules
  for `aidememo watch`, `aidememo mcp-serve`, and `aidememo pending review` so
  Rex can restore them after a restart. When `aidememo` spawns external child
  CLIs (such as `claude mcp add` during `mcp-install`), it strips
  `OSC7577_TOKEN` so child processes cannot spoof the parent pane's resume
  report.

## 5. Hot AideMemo -> Cold Canon (`session canvas`)

Use AideMemo as hot working memory during active Rex sessions, then crystallize
verified outcomes into cold documentation or Canon pages with `session canvas`:

```bash
aidememo --store "$(pwd)/_meta/wiki.sqlite" session canvas --output docs/session-summary.md
```

Inside Rex, run the `AideMemo: Open Session Canvas` palette action (or
`aidememo_workspace` for a 65/35 split with your active shell).

## 6. 4-Tier Hierarchy (`rex sessions`, `rex tabs`, `rex move-tab`, `rex link`)

AideMemo tracks Rex's full 4-tier hierarchy: **Host → Session (`work`, `Future`) → Tab (`window_id`) → Pane (`block_id`)**. With `rex.tab_isolation = true` (default), each Rex Tab (window) receives an isolated primary write namespace `rex-tab:<window_id>` keyed by `host_id::window_id` in `~/.aidememo/rex-sessions.json`. Panes split within the same Tab share that Tab's namespace and tracked AideMemo session automatically, and moving a Tab between sessions keeps all history and records `session_history` lineage.

```bash
# List all Rex sessions (work, Future, etc.) and tabs across every session
aidememo rex sessions
aidememo rex tabs [--session Future]

# Move a tab across sessions while preserving memory continuity and move lineage
aidememo rex move-tab "Build Tab" --to Future

# Symmetrically link Tabs across sessions, link an entire session, or attach a shared group
aidememo rex link "Future:Build Tab"
aidememo rex link --session Future
aidememo rex link --group team-sprint "Worker Tab"

# Remove a link (or clear all links for the current Tab)
aidememo rex unlink "Review Tab"
aidememo rex unlink --all
```

Writes always bind to the active Tab's primary `source_id`, while reads merge linked Tabs' namespaces via `|`.

## 7. Multi-Host Cluster & Spare-Host Handoff (`rex hosts --probe`, `--rex-host auto`, `--rex-session`, `--with-patch`)

When working across multiple Rex hosts (e.g., laptop + remote build/GPU box), promote one host to **Primary** and join from **Client** hosts, or let agents automatically offload handoffs onto a spare Rex host:

```bash
# Inspect hosts + probe CPU load, free RAM, active panes, and spare capacity
aidememo rex hosts --probe

# Agent-driven cross-session / auto spare-host handoff with uncommitted git diff
aidememo handoff send reviewer \
  --rex-host auto --rex-session Future --rex-spawn window --with-patch \
  --focus "Run full integration tests on spare host" \
  --done-when "All tests pass and result fact recorded"

# On the Primary host / Client host cluster management:
aidememo rex promote --port 3030 --rex-host primary-box
aidememo rex join --rex-host primary-box --port 3030 --tunnel --token-file ~/.aidememo/primary.token
aidememo rex sync
aidememo rex leave
```

In MCP, agents can call `aidememo_handoff_inbox` with `action: "topology" | "hosts"` to inspect sessions/tabs and host resource scores, then call `aidememo_handoff` with `rex_host: "auto"`, `rex_session`, `rex_tab`, `rex_wake`, `rex_spawn`, and `with_patch`. Inside Rex, run `aidememo_tab_link` or `aidememo_hosts`.

## 8. Verify with `aidememo doctor`

```bash
aidememo doctor
aidememo --json doctor
```

When run inside a Rex pane or with `~/.config/rex/init.lua` configured,
`doctor` reports Rex pane detection (`REX_BLOCK`), `init.lua` status,
`rex.role`, `tab_isolation`, `window_id`, `linked_sources`, host count, and
bound Rex sessions under the `"rex"` JSON field.
