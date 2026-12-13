//! Parser definitions for `aidememo handoff ...` subcommands.

use bpaf::*;
use std::path::PathBuf;

use super::{actor_id_opt, limit_opt, source_id_opt};
use crate::cmd::Command;

#[derive(Debug, Clone, Bpaf)]
pub enum HandoffSub {
    /// Send the current tracked session to a configured agent alias
    #[bpaf(command("send"))]
    Send {
        /// Sending account alias; falls back to AIDEMEMO_ACTOR_ID
        #[bpaf(long("from"), argument("ACTOR_ID"))]
        from_actor: Option<String>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        /// Explicit next objective for the receiving agent
        #[bpaf(long("focus"), argument("TEXT"))]
        focus: Option<String>,
        /// Observable completion condition for the receiving agent
        #[bpaf(long("done-when"), argument("TEXT"))]
        done_when: Option<String>,
        /// Upstream Hermes Kanban task; defaults to HERMES_KANBAN_TASK
        #[bpaf(long("kanban-task"), argument("TASK_ID"))]
        kanban_task: Option<String>,
        /// Upstream Hermes Kanban board; defaults to HERMES_KANBAN_BOARD
        #[bpaf(long("kanban-board"), argument("BOARD_ID"))]
        kanban_board: Option<String>,
        /// Upstream orchestrator/control-plane system name (e.g. `regent`)
        #[bpaf(long("upstream-system"), argument("SYSTEM"))]
        upstream_system: Option<String>,
        /// Upstream task/workstream ID (overrides --kanban-task)
        #[bpaf(long("upstream-task-id"), argument("TASK_ID"))]
        upstream_task_id: Option<String>,
        /// Upstream board/group ID (overrides --kanban-board)
        #[bpaf(long("upstream-board-id"), argument("BOARD_ID"))]
        upstream_board_id: Option<String>,
        /// Allow dispatching to an ad-hoc actor not registered via `aidememo agent add`
        #[bpaf(long("allow-unregistered"), switch)]
        allow_unregistered: bool,
        /// Auto-create a tracked session entity if no session or AIDEMEMO_SESSION_ID exists
        #[bpaf(long("auto-session"), switch)]
        auto_session: bool,
        /// Stable key for retries of this dispatch, scoped to source and sender
        #[bpaf(long("idempotency-key"), argument("KEY"))]
        idempotency_key: Option<String>,
        /// Refuse local dispatch when no reachable Primary is configured
        #[bpaf(long("require-primary"), switch)]
        require_primary: bool,
        /// Send a sanitized 1-line wakeup prompt to the receiving Rex pane after dispatch
        #[bpaf(long("rex-wake"), switch)]
        rex_wake: bool,
        /// Override target Rex block id when waking a live pane
        #[bpaf(long("rex-block"), argument("BLOCK_ID"))]
        rex_block: Option<String>,
        /// Target Rex host (`auto`, host label, or server endpoint) for cross-host dispatch/spawn
        #[bpaf(long("rex-host"), argument("HOST"))]
        rex_host: Option<String>,
        /// Target Rex session (label or id, e.g. Future) for cross-session wake or spawn
        #[bpaf(long("rex-session"), argument("SESSION"))]
        rex_session: Option<String>,
        /// Target Rex tab/window (label or id) for cross-tab wake
        #[bpaf(long("rex-tab"), argument("TAB"))]
        rex_tab: Option<String>,
        /// Spawn worker in Rex immediately after dispatch (`window` or `split`)
        #[bpaf(long("rex-spawn"), argument("MODE"))]
        rex_spawn: Option<String>,
        /// Workspace path hint / source root for git patch capture
        #[bpaf(long("workspace"), argument("PATH"))]
        workspace: Option<PathBuf>,
        /// Capture bounded uncommitted git diff (<=256 KiB) into the handoff packet for remote/branch workers
        #[bpaf(long("with-patch"), switch)]
        with_patch: bool,
        #[bpaf(positional("AGENT"))]
        installation: String,
        #[bpaf(positional("SESSION"))]
        session: Option<String>,
    },
    /// List session assignments addressed to this agent account/installation
    #[bpaf(command("inbox"))]
    Inbox {
        #[bpaf(external(actor_id_opt))]
        actor_id: Option<String>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        /// Also show acknowledged assignments that are already completed
        #[bpaf(long("include-completed"), switch)]
        include_completed: bool,
        #[bpaf(external(limit_opt))]
        limit: Option<usize>,
    },
    /// List assignments sent by this account/installation, including returned results
    #[bpaf(command("outbox"))]
    Outbox {
        #[bpaf(external(actor_id_opt))]
        actor_id: Option<String>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        /// Deprecated compatibility flag; completed results are shown by default
        #[bpaf(long("include-completed"), switch)]
        include_completed: bool,
        /// Hide completed assignments and returned results
        #[bpaf(long("pending-only"), switch)]
        pending_only: bool,
        #[bpaf(external(limit_opt))]
        limit: Option<usize>,
    },
    /// Show one handoff and its linked result without requiring an actor alias
    #[bpaf(command("show"))]
    Show {
        #[bpaf(positional("HANDOFF_ID"))]
        handoff_id: String,
    },
    /// Record worker liveness for an accepted external handoff
    #[bpaf(command("heartbeat"))]
    Heartbeat {
        #[bpaf(external(actor_id_opt))]
        actor_id: Option<String>,
        #[bpaf(positional("HANDOFF_ID"))]
        handoff_id: String,
    },
    /// Derive a minimal work view without creating a second task system
    #[bpaf(command("board"))]
    Board {
        #[bpaf(external(actor_id_opt))]
        actor_id: Option<String>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        /// Move inactive pending/accepted work to attention (default 1h)
        #[bpaf(
            long("stale-after"),
            argument("DURATION"),
            fallback("1h".to_string())
        )]
        stale_after: String,
        /// Include returned assignments in the derived board
        #[bpaf(long("include-completed"), switch)]
        include_completed: bool,
        #[bpaf(external(limit_opt))]
        limit: Option<usize>,
    },
    /// Inspect one routed assignment and its linked result fact
    #[bpaf(command("status"))]
    Status {
        #[bpaf(external(actor_id_opt))]
        actor_id: Option<String>,
        #[bpaf(positional("HANDOFF_ID"))]
        handoff_id: String,
    },
    /// Acknowledge one assignment and return its resumable handoff packet
    #[bpaf(command("accept"))]
    Accept {
        #[bpaf(external(actor_id_opt))]
        actor_id: Option<String>,
        #[bpaf(positional("HANDOFF_ID"))]
        handoff_id: String,
    },
    /// Mark an accepted assignment completed; this does not prove task success
    #[bpaf(command("complete"))]
    Complete {
        #[bpaf(external(actor_id_opt))]
        actor_id: Option<String>,
        #[bpaf(positional("HANDOFF_ID"))]
        handoff_id: String,
    },
    /// Validate and link receiver evidence, then return the assignment to the sender
    #[bpaf(command("return"))]
    Return {
        #[bpaf(external(actor_id_opt))]
        actor_id: Option<String>,
        /// Worker outcome: succeeded completes the acknowledgement; failed stays accepted
        #[bpaf(long("outcome"), argument("succeeded|failed"))]
        outcome: String,
        /// Receiver-written fact attached to this handoff's session and source
        #[bpaf(long("result-fact-id"), argument("FACT_ID"))]
        result_fact_id: String,
        #[bpaf(positional("HANDOFF_ID"))]
        handoff_id: String,
    },
    /// Run one handoff through a configured Codex/Claude installation
    #[bpaf(command("run"))]
    Run {
        /// Run the oldest pending assignment for the selected installation
        #[bpaf(long("next"), switch)]
        next: bool,
        /// Legacy form of the positional agent alias
        #[bpaf(long("installation"), argument("ALIAS"))]
        installation: Option<String>,
        /// Override the installation profile workspace for this run
        #[bpaf(long("workspace"), argument("PATH"))]
        workspace: Option<PathBuf>,
        /// Optional upstream Hermes Kanban card id carried into result evidence
        #[bpaf(long("kanban-task"), argument("TASK_ID"))]
        kanban_task: Option<String>,
        /// External worker timeout in seconds (default 1800)
        #[bpaf(long("timeout"), argument("SECONDS"))]
        timeout_seconds: Option<u64>,
        /// Worker heartbeat interval in seconds (default 3600)
        #[bpaf(long("heartbeat-interval"), argument("SECONDS"))]
        heartbeat_interval_seconds: Option<u64>,
        /// Worker launch mode: direct (default) or rex
        #[bpaf(long("via"), argument("MODE"))]
        via: Option<String>,
        /// Split direction when launching via Rex (right, left, above, below)
        #[bpaf(long("rex-split"), argument("DIR"))]
        rex_split: Option<String>,
        /// Remote Rex host label / ssh:// target / `auto` when launching via Rex
        #[bpaf(long("rex-host"), argument("HOST"))]
        rex_host: Option<String>,
        /// Target Rex session (label or id) when spawning via Rex
        #[bpaf(long("rex-session"), argument("SESSION"))]
        rex_session: Option<String>,
        /// Target Rex tab (label or id) when targeting an existing tab
        #[bpaf(long("rex-tab"), argument("TAB"))]
        rex_tab: Option<String>,
        /// Primary HTTP/MCP server URL for remote cross-host worker execution
        #[bpaf(long("primary-url"), argument("URL"))]
        primary_url: Option<String>,
        /// Bearer token file for `--primary-url`
        #[bpaf(long("token-file"), argument("PATH"))]
        token_file: Option<PathBuf>,
        /// Auto-apply any git patch embedded in the handoff packet before running the worker
        #[bpaf(long("apply-patch"), switch)]
        apply_patch: bool,
        #[bpaf(positional("AGENT"))]
        installation_alias: Option<String>,
        #[bpaf(positional("HANDOFF_ID"))]
        handoff_id: Option<String>,
    },
}

pub(super) fn handoff_command() -> impl Parser<Command> {
    handoff_sub()
        .map(Box::new)
        .map(Command::Handoff)
        .to_options()
        .command("handoff")
        .help("Small pull-based assignment ledger over tracked sessions (not a message queue)")
}
