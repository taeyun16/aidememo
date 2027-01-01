# AideMemo Plugin for Rex

<p>
  <img src="../../website/static/img/aidememo-logo.png" alt="AideMemo logo" width="48" height="48">
  <img src="../../website/static/img/rex-icon.png" alt="Rex logo" width="48" height="48">
</p>

Lua 5.1 integration for [Rex](https://www.superlogical.com/rex) (`>= 1.0.1`),
adding AideMemo command-palette actions, OSC 7577 resume trust rules, and an
event listener for OSC 7501 status updates across Rex sessions.

For the architecture and full multi-agent workflow guides, see
[docs/REX.md](../../docs/REX.md) and
[setup-rex.md](../../aidememo-skill/setup-rex.md)
([한국어](../../aidememo-skill/setup-rex.ko.md)).

## Files

| File | Purpose |
|---|---|
| `aidememo.lua` | Rex config module (`require("aidememo")`): resume trust rules + 12 palette actions. |
| `aidememo-events.lua` | `rex do` event script: watches `terminal.program_status_changed` and `terminal.child_exited` across sessions. |
| `aidememo-memory.lua` | Embedded observer used by `aidememo rex memory start` for local pane metadata. |

## Install

Run one-command auto-bootstrap to install the Lua files, promote the default
host-shared SQLite store (`~/.aidememo/store.sqlite` with
`store.lock_retry_ms = 5000`), register agent skills/MCP, and configure
`SessionStart` hooks:

```bash
aidememo rex setup --force
```

Add `--memory` to start the local observer. The installer sets absolute
executable paths in the managed block of `init.lua` so **View Pane Memory**
works when the GUI has a different PATH. For a manual installation, set
`binary` and `rex_binary` on the table returned by `require("aidememo")`
if needed. The observer script is embedded in the CLI.

Alternatively, link the two configuration files into your Rex configuration directory
(`~/.config/rex`, or `$XDG_CONFIG_HOME/rex`):

```bash
mkdir -p ~/.config/rex
ln -sf "$(pwd)/plugins/rex/aidememo.lua" ~/.config/rex/aidememo.lua
ln -sf "$(pwd)/plugins/rex/aidememo-events.lua" ~/.config/rex/aidememo-events.lua
```

Load the module from `~/.config/rex/init.lua`:

```lua
require("aidememo")

-- Optional keybindings:
rex.bind("alt+m > s", "aidememo_search")
rex.bind("alt+m > r", "aidememo_remember")
rex.bind("alt+m > b", "aidememo_handoff_board")
rex.bind("alt+m > c", "aidememo_session_canvas")
rex.bind("alt+m > w", "aidememo_workspace")
rex.bind("alt+m > l", "aidememo_tab_link")
rex.bind("alt+m > h", "aidememo_hosts")
rex.bind("alt+m > v", "aidememo_pane_context")
rex.bind("alt+m > p", "aidememo_prime_pane")
```

Validate and reload Rex:

```bash
rex config check
rex config reload
rex actions
```

## Actions

The palette uses the invoking pane. If Rex omits its identity, choose a
terminal from the list by session, agent, directory and block suffix.
Remote views on configured peers show previews, sharing status and pending
counts only. Run changes on the machine that owns the terminal.
Run `python3 scripts/test-rex-palette.py` from the repository root with Rex
or Lua installed to exercise all actions without opening windows or writing facts.

| Action name | Palette title | What it does |
|---|---|---|
| `aidememo_search` | `AideMemo: Search Memory…` | Prompts for a query, runs `aidememo --json search <q> -l 15`, opens the picked fact. |
| `aidememo_remember` | `AideMemo: Remember Fact…` | Picks a fact type (`decision`, `lesson`, `error`, `convention`, `preference`, `note`), prompts for content, runs `aidememo fact add`. |
| `aidememo_handoff_board` | `AideMemo: Handoff Board…` | Runs `aidememo --json handoff board --include-completed` and opens `aidememo handoff show <id>` on selection. |
| `aidememo_session_canvas` | `AideMemo: Open Session Canvas` | Opens the bound canvas or lets you select a tracked session in scope. |
| `aidememo_workspace` | `AideMemo: Agent + Memory Split` | Opens a 65/35 horizontal split with a shell on the left and `session canvas` / `handoff board` on the right. |
| `aidememo_tab_link` | `AideMemo: Link / Unlink Tab…` | Lists Rex Tabs across sessions and runs `aidememo rex link <window_id>` or `aidememo rex unlink --all`. |
| `aidememo_hosts` | `AideMemo: Rex Hosts & Cluster…` | Inspects Rex cluster role/hosts, confirms a full bidirectional exchange (`aidememo rex sync`), or opens `rex hosts --probe` / `sessions` / `tabs`. |
| `aidememo_agent_mcp` | `AideMemo: Check Agent MCP` | Checks the local agent, toggles after-turn notices and shows optional restart and resume steps when idle. |
| `aidememo_pane_context` | `AideMemo: View Pane Memory` | Shows recent facts and handoffs for the local terminal without sending input. |
| `aidememo_project_share` | `AideMemo: Project Sharing…` | Shows the pane's project and last exchange, pauses or resumes sharing, and offers manual sync on the client. |
| `aidememo_review_memory` | `AideMemo: Review Memory…` | Reviews this scope's suggestions. Save, keep pending or discard. |
| `aidememo_prime_pane` | `AideMemo: Prime Current Agent Pane` | Runs `aidememo rex wake` on the active block to prime an already-open agent pane with tab scope and pending handoffs. |

For [two-machine setup](../../docs/REX.md#share-selected-projects-between-two-trusted-machines),
use a dedicated Rex forward. Choose **Keep on this Mac** in a selected
project to exclude a new fact from project sharing. The review and sharing
actions accept `json=true` for a read-only pending count or status.

## Event Listener (OSC 7501 + Child Exit)

Run the event script across all sessions:

```bash
rex do ~/.config/rex/aidememo-events.lua --all
```

When a pane running `aidememo` emits an OSC 7501 status of `done`, `blocked`,
or `error` (or exits non-zero after reporting `app = "aidememo"`), the script
logs the event via `rex.log` and displays a macOS notification (`osascript`)
when running on macOS.

## OSC 7577 Resume Trust Rules

`aidememo.lua` registers three `resume.trust.*` rules (with underscore names,
as required by Rex):

- `resume.trust.aidememo_watch`: trusts `aidememo watch <dir under ~>` with
  `--store`, `--project`, `--backend`, `--interval`, `-i`, `--search`.
- `resume.trust.aidememo_serve`: trusts `aidememo mcp-serve` with
  `--store`, `--project`, `--backend`, `--port`, `--bind`.
- `resume.trust.aidememo_pending`: trusts `aidememo pending review` with
  `--store`, `--project`, `--backend`.

## Diagnostics

Run `aidememo doctor` inside a Rex pane (or `aidememo --json doctor`) to verify
pane detection (`REX_BLOCK`), `~/.config/rex/init.lua` configuration, and
bound Rex sessions under the `"rex"` field.
