//! Rex terminal multiplexer integration: 4-tier topology, multi-host cluster, wakeup, and Lua setup.

pub mod bootstrap;
pub mod cluster;
pub mod memory;
pub mod sessions;
#[cfg(unix)]
mod share;
pub mod topology;

pub use self::bootstrap::{claude_settings_path, codex_hooks_path, is_aidememo_hook_item};
use self::bootstrap::{hook_and_skill_status, run_session_start};
pub use self::topology::rex_home_dir;
pub use cluster::{
    HostSelection, active_primary_endpoint, collect_hosts_probe_json, count_rex_hosts,
    prepare_remote_offload_endpoint, select_best_rex_host,
};
pub use sessions::{collect_topology_json, resolve_rex_target_block};
pub use topology::{
    MAX_REX_BINDINGS, ResolvedRexScope, RexSessionBinding, RexSessionRegistry,
    bind_current_rex_session_best_effort, resolve_rex_scope, resolve_rex_session_fallback,
};

use self::cluster::{JoinRequest, run_hosts, run_join, run_leave, run_promote};
use self::sessions::{run_link, run_move_tab, run_sessions, run_tabs, run_unlink};
use self::topology::{
    binding_key, is_rex_disabled, load_registry, query_rex_location, resolve_binding_for_store,
    rex_binary, rex_sessions_path, run_bind, run_rex_cmd, run_unbind,
};
use crate::cmd::{handoff, internal_err, output_detail};
use crate::rex_tty::{clean_opt, env_nonempty, normalize_store_path, scrub_command};
use crate::to_pretty_json;
use aidememo_core::{AideMemo, AideMemoError, Config};
use bpaf::*;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;

const REX_INIT_BEGIN: &str = "-- BEGIN aidememo-rex";
const REX_INIT_END: &str = "-- END aidememo-rex";
// Rex may be launched by the GUI without the shell's PATH. Keep the configured
// Rex symlink intact so it continues to follow Rex updates.
fn rex_init_block() -> Result<String, AideMemoError> {
    let binary = std::env::current_exe().map_err(|e| internal_err("resolve aidememo", e))?;
    let rex = PathBuf::from(rex_binary());
    let rex = if rex.is_absolute() {
        rex
    } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|d| d.is_absolute())
            .map(|d| d.join(&rex))
            .find(|p| p.is_file())
            .unwrap_or(rex)
    };
    let quote = |path: &Path| {
        serde_json::to_string(path).map_err(|e| internal_err("quote Rex executable path", e))
    };
    Ok(format!(
        r#"{REX_INIT_BEGIN}
local aidememo = require("aidememo")
aidememo.binary = {}
aidememo.rex_binary = {}
{REX_INIT_END}"#,
        quote(&binary)?,
        quote(&rex)?
    ))
}

#[derive(Debug, Clone, Bpaf)]
pub enum RexSub {
    /// Share selected project memories over a private Rex Unix socket
    #[cfg(unix)]
    #[bpaf(command("share"))]
    Share(#[bpaf(external(share::share_sub))] share::ShareSub),
    /// Manage shared local Rex memory and review explicit memory suggestions
    #[bpaf(command("memory"))]
    Memory(#[bpaf(external(memory::memory_sub))] memory::MemorySub),
    /// Show Rex integration status, active session binding, and Lua setup state
    #[bpaf(command("status"))]
    Status,
    /// Bind a Rex session/tab to an AideMemo tracked session (defaults to AIDEMEMO_SESSION_ID)
    #[bpaf(command("bind"))]
    Bind {
        /// Explicit Rex session id (defaults to `rex whoami` for current REX_BLOCK)
        #[bpaf(long("rex-session"), argument("REX_SESSION_ID"))]
        rex_session: Option<String>,
        /// Rex block id to map into the local block->session cache (defaults to REX_BLOCK)
        #[bpaf(long("block"), short('b'), argument("BLOCK_ID"))]
        block: Option<String>,
        /// AideMemo source namespace for the bound session (defaults to AIDEMEMO_SOURCE_ID)
        #[bpaf(long("source-id"), argument("SOURCE_ID"))]
        source_id: Option<String>,
        /// Actor alias associated with the bound session (defaults to AIDEMEMO_ACTOR_ID)
        #[bpaf(long("actor-id"), argument("ACTOR_ID"))]
        actor_id: Option<String>,
        #[bpaf(positional("SESSION_ID"))]
        session: Option<String>,
    },
    /// Remove persisted Rex-to-AideMemo session binding(s)
    #[bpaf(command("unbind"))]
    Unbind {
        /// Explicit Rex session id to unbind
        #[bpaf(long("rex-session"), argument("REX_SESSION_ID"))]
        rex_session: Option<String>,
        /// Rex block id whose cached session binding should be removed
        #[bpaf(long("block"), short('b'), argument("BLOCK_ID"))]
        block: Option<String>,
        /// Remove all persisted Rex session bindings
        #[bpaf(long("all"), switch)]
        all: bool,
    },
    /// Send a sanitized single-line wakeup prompt to a live Rex agent block
    #[bpaf(command("wake"))]
    Wake {
        /// Target installation alias whose rex_block / rex_host / rex_session / rex_tab defaults should be used
        #[bpaf(long("installation"), short('i'), argument("ALIAS"))]
        installation: Option<String>,
        /// Target Rex block id (overrides installation rex_block)
        #[bpaf(long("block"), short('b'), argument("BLOCK_ID"))]
        block: Option<String>,
        /// Target Rex session (label or id) when resolving target block dynamically
        #[bpaf(long("rex-session"), argument("SESSION"))]
        rex_session: Option<String>,
        /// Target Rex tab (label or window_id) when resolving target block dynamically
        #[bpaf(long("rex-tab"), argument("TAB"))]
        rex_tab: Option<String>,
        /// Target Rex host/socket override (overrides installation rex_host)
        #[bpaf(long("host"), short('S'), argument("HOST"))]
        host: Option<String>,
        /// Single-line wakeup prompt to send to the live terminal block
        #[bpaf(long("message"), short('m'), argument("TEXT"))]
        message: Option<String>,
        #[bpaf(positional("HANDOFF_ID"))]
        handoff_id: Option<String>,
    },
    /// Install Rex Lua integration, host shared store, agent skills/MCP, and SessionStart hooks
    #[bpaf(command("setup"))]
    Setup {
        /// Start the local Rex memory watcher after setup (Unix)
        #[bpaf(long("memory"), switch)]
        memory: bool,
        /// Overwrite existing Aidememo Rex Lua integration and agent registrations
        #[bpaf(long("force"), short('f'), switch)]
        force: bool,
        /// Preview the Lua modules, init.lua block, and config updates without writing
        #[bpaf(long("print"), switch)]
        print: bool,
        /// Skip auto-bootstrapping agent skills, MCP configs, and SessionStart hooks
        #[bpaf(long("no-agents"), switch)]
        no_agents: bool,
        /// Install skill/MCP/hooks for all supported file-based agents even if not yet present in $HOME
        #[bpaf(long("all-agents"), switch)]
        all_agents: bool,
        /// Keep existing store.path (do not promote default ./_meta/wiki.sqlite to ~/.aidememo/store.sqlite)
        #[bpaf(long("keep-store"), switch)]
        keep_store: bool,
    },
    /// Emit concise Rex pane memory scope and pending handoff inbox for agent SessionStart hooks
    #[bpaf(command("session-start"))]
    SessionStart {
        /// Agent identifier invoking the hook (e.g. claude, codex)
        #[bpaf(long("agent"), argument("AGENT"))]
        agent: Option<String>,
    },
    /// List Rex sessions (`work`, `Future`, etc.) and their tab/pane counts
    #[bpaf(command("sessions"))]
    Sessions {
        /// Target Rex host/socket override
        #[bpaf(long("host"), short('S'), argument("HOST"))]
        host: Option<String>,
    },
    /// List Rex tabs (windows) across sessions with AideMemo source isolation and move history
    #[bpaf(command("tabs"))]
    Tabs {
        /// Filter to one Rex session (label or ID)
        #[bpaf(long("session"), short('s'), argument("SESSION"))]
        session: Option<String>,
        /// List tabs across every Rex session (default when --session is omitted)
        #[bpaf(long("all"), short('A'), switch)]
        all: bool,
        /// Target Rex host/socket override
        #[bpaf(long("host"), short('S'), argument("HOST"))]
        host: Option<String>,
    },
    /// Move a Rex tab to another Rex session while preserving AideMemo memory and move lineage
    #[bpaf(command("move-tab"))]
    MoveTab {
        /// Destination Rex session (label or ID)
        #[bpaf(long("to"), argument("SESSION"))]
        to_session: String,
        /// Source Rex session disambiguator when TAB is specified
        #[bpaf(long("session"), short('s'), argument("SESSION"))]
        from_session: Option<String>,
        /// Focus the moved tab in the destination session
        #[bpaf(long("focus"), switch)]
        focus: bool,
        /// Target Rex host/socket override
        #[bpaf(long("host"), short('S'), argument("HOST"))]
        host: Option<String>,
        /// Tab label or window_id (defaults to the active tab)
        #[bpaf(positional("TAB"))]
        tab: Option<String>,
    },
    /// Link the current Rex tab with another tab, session, or shared group namespace
    #[bpaf(command("link"))]
    Link {
        /// Shared group source namespace to attach to linked tab(s)
        #[bpaf(long("group"), short('g'), argument("GROUP"))]
        group: Option<String>,
        /// Link with an entire Rex session's shared source (`rex-session:<id>`)
        #[bpaf(long("session"), short('s'), argument("SESSION"))]
        session: Option<String>,
        /// Target Rex host/socket override
        #[bpaf(long("host"), short('S'), argument("HOST"))]
        host: Option<String>,
        #[bpaf(positional("TARGET_TAB"))]
        target: Option<String>,
    },
    /// Remove a linked tab or source namespace from the current Rex tab
    #[bpaf(command("unlink"))]
    Unlink {
        /// Remove all linked sources from the current tab (and symmetric peer links)
        #[bpaf(long("all"), switch)]
        all: bool,
        /// Target Rex host/socket override
        #[bpaf(long("host"), short('S'), argument("HOST"))]
        host: Option<String>,
        #[bpaf(positional("TARGET_TAB"))]
        target: Option<String>,
    },
    /// Inspect local and remote Rex hosts, resource capacity, and recommended cluster topology
    #[bpaf(command("hosts"))]
    Hosts {
        /// Probe local and peer host resources (CPU load, free RAM, panes) and score offload targets
        #[bpaf(long("probe"), switch)]
        probe: bool,
    },
    /// Promote this host to Primary by starting authenticated mcp-serve and generating a token
    #[bpaf(command("promote"))]
    Promote {
        /// Port for Primary HTTP/MCP server (default: 3030)
        #[bpaf(long("port"), short('p'), argument("PORT"))]
        port: Option<u16>,
        /// Bind address for Primary HTTP/MCP server (default: 127.0.0.1)
        #[bpaf(long("bind"), argument("ADDR"))]
        bind: Option<String>,
        /// Advertised Rex host alias for client `--tunnel` join instructions
        #[bpaf(long("rex-host"), argument("HOST"))]
        rex_host: Option<String>,
    },
    /// Join a remote Primary host (optionally opening an SSH tunnel via Rex)
    #[bpaf(command("join"))]
    Join {
        /// Primary HTTP/MCP server base URL (e.g. http://127.0.0.1:3030)
        #[bpaf(long("url"), argument("URL"))]
        url: Option<String>,
        /// Primary Rex host alias (-S) for tunnel forwarding
        #[bpaf(long("rex-host"), short('S'), argument("HOST"))]
        rex_host: Option<String>,
        /// Primary port when constructing `http://127.0.0.1:<port>` (default: 3030)
        #[bpaf(long("port"), short('p'), argument("PORT"))]
        port: Option<u16>,
        /// Bearer token literal
        #[bpaf(long("token"), argument("TOKEN"))]
        token: Option<String>,
        /// Path to a file holding the Primary bearer token
        #[bpaf(long("token-file"), argument("PATH"))]
        token_file: Option<PathBuf>,
        /// Start a background `rex -S <rex-host> forward new` tunnel
        #[bpaf(long("tunnel"), switch)]
        tunnel: bool,
    },
    /// Leave the Primary cluster and reset rex.role to local
    #[bpaf(command("leave"))]
    Leave,
    /// Pull incremental updates from the configured Primary server into the local cache
    #[bpaf(command("sync"))]
    Sync,
}

pub fn rex_sub_parser() -> impl Parser<RexSub> {
    rex_sub()
}

#[derive(Debug, Clone, Serialize)]
pub struct WakeReport {
    pub ok: bool,
    pub block_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_info: Option<serde_json::Value>,
}

pub fn wake_handoff(
    block_id: &str,
    host: Option<&str>,
    message: &str,
) -> Result<WakeReport, AideMemoError> {
    let block_id = clean_opt(Some(block_id))
        .ok_or_else(|| AideMemoError::InvalidInput("Rex block id must not be empty".into()))?;
    let sanitized = sanitize_wake_message(message)?;
    let host = clean_opt(host);
    let rex_bin = rex_binary();
    let process_info = verify_block_process(&rex_bin, host.as_deref(), &block_id)?;
    run_rex_cmd(
        &rex_bin,
        host.as_deref(),
        &["send", "-b", &block_id, "--", &sanitized],
        "rex send",
    )?;
    run_rex_cmd(
        &rex_bin,
        host.as_deref(),
        &["send-key", "-b", &block_id, "enter"],
        "rex send-key",
    )?;
    Ok(WakeReport {
        ok: true,
        block_id,
        host,
        message: sanitized,
        process_info,
    })
}

pub fn run_rex(
    sub: RexSub,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        #[cfg(unix)]
        RexSub::Share(sub) => share::run(sub, store_path, &config),
        RexSub::Memory(sub) => memory::run(sub, store_path, &config, json),
        RexSub::Status => run_status(store_path, &config, json),
        RexSub::Bind {
            rex_session,
            block,
            source_id,
            actor_id,
            session,
        } => run_bind(
            store_path,
            &config,
            topology::BindRequest {
                rex_session,
                block,
                source_id,
                actor_id,
                session,
            },
            json,
        ),
        RexSub::Unbind {
            rex_session,
            block,
            all,
        } => run_unbind(rex_session, block, all, json),
        RexSub::Wake {
            installation,
            block,
            rex_session,
            rex_tab,
            host,
            message,
            handoff_id,
        } => run_wake(
            store_path,
            config,
            WakeRequest {
                installation,
                block,
                rex_session,
                rex_tab,
                host,
                message,
                handoff_id,
            },
            json,
        ),
        RexSub::SessionStart { agent } => run_session_start(store_path, &config, agent, json),
        RexSub::Sessions { host } => run_sessions(store_path, &config, host, json),
        RexSub::Tabs { session, all, host } => {
            run_tabs(store_path, &config, host, session, all, json)
        }
        RexSub::MoveTab {
            to_session,
            from_session,
            focus,
            host,
            tab,
        } => run_move_tab(store_path, to_session, from_session, focus, host, tab, json),
        RexSub::Link {
            group,
            session,
            host,
            target,
        } => run_link(store_path, group, session, host, target, json),
        RexSub::Unlink { all, host, target } => run_unlink(all, host, target, json),
        RexSub::Hosts { probe } => run_hosts(&config, probe, json),
        RexSub::Promote {
            port,
            bind,
            rex_host,
        } => run_promote(store_path, config, port, bind, rex_host, json),
        RexSub::Join {
            url,
            rex_host,
            port,
            token,
            token_file,
            tunnel,
        } => run_join(
            config,
            JoinRequest {
                url,
                rex_host,
                port,
                token,
                token_file,
                tunnel,
            },
            json,
        ),
        RexSub::Leave => run_leave(config, json),
        RexSub::Setup { .. } => Err(AideMemoError::Internal(
            "rex setup handled by dispatch::setup".into(),
        )),
        RexSub::Sync => Err(AideMemoError::Internal(
            "rex sync handled by dispatch::sync".into(),
        )),
    }
}

fn run_status(store_path: &Path, config: &Config, json: bool) -> Result<String, AideMemoError> {
    let (rex_block, rex_host, disabled) = (
        env_nonempty("REX_BLOCK"),
        env_nonempty("REX_HOST"),
        is_rex_disabled(),
    );
    let registry_path = rex_sessions_path()?;
    let registry: RexSessionRegistry = load_registry(&registry_path).unwrap_or_default();
    let scope = resolve_rex_scope(store_path, config);
    let current_loc = (!disabled)
        .then(|| {
            rex_block.as_deref().and_then(|b| {
                registry
                    .block_locations
                    .get(b)
                    .cloned()
                    .or_else(|| query_rex_location(rex_host.as_deref()).ok())
            })
        })
        .flatten();
    let current_key = current_loc.as_ref().map(binding_key).or_else(|| {
        rex_block
            .as_deref()
            .and_then(|b| registry.block_sessions.get(b).cloned())
    });
    let current_rex_session = scope
        .rex_session_id
        .clone()
        .or_else(|| current_loc.as_ref().map(|l| l.session_id.clone()))
        .or_else(|| current_key.clone());
    let current_rex_session_label = scope
        .rex_session_label
        .clone()
        .or_else(|| current_loc.as_ref().and_then(|l| l.session_label.clone()));
    let allow_any_store = config.rex.role.eq_ignore_ascii_case("client");
    let active_binding = current_key
        .as_deref()
        .and_then(|key| resolve_binding_for_store(&registry, key, store_path, allow_any_store));
    let expected_norm = normalize_store_path(store_path);
    let store_bindings: Vec<&RexSessionBinding> = registry
        .sessions
        .values()
        .filter(|b| normalize_store_path(Path::new(&b.store_path)) == expected_norm)
        .collect();
    let rex_dir = rex_config_dir()?;
    let (lua_mod, lua_events, init_hook) = (
        rex_dir.join("aidememo.lua").is_file(),
        rex_dir.join("aidememo-events.lua").is_file(),
        std::fs::read_to_string(rex_dir.join("init.lua"))
            .is_ok_and(|s| s.contains(REX_INIT_BEGIN) && s.contains(REX_INIT_END)),
    );
    let (shared_skill_installed, claude_hook_installed, codex_hook_installed) =
        hook_and_skill_status();
    if json {
        return to_pretty_json(
            &serde_json::json!({
                "disabled": disabled, "rex_block": rex_block, "rex_host": rex_host,
                "rex_session_id": current_rex_session, "rex_session_label": current_rex_session_label,
                "active_binding": active_binding,
                "scope": scope,
                "cluster": {
                    "role": config.rex.role,
                    "tab_isolation": config.rex.tab_isolation,
                    "host_id": config.rex.host_id,
                    "primary_url": config.rex.primary_url,
                    "primary_rex_host": config.rex.primary_rex_host,
                },
                "store_bindings": store_bindings, "max_bindings": MAX_REX_BINDINGS, "registry_path": registry_path.display().to_string(),
                "setup": {
                    "rex_config_dir": rex_dir.display().to_string(),
                    "aidememo_lua": lua_mod,
                    "aidememo_events_lua": lua_events,
                    "init_lua_hook": init_hook,
                    "store_lock_retry_ms": config.store.lock_retry_ms,
                    "default_store_path": config.default_store_path().display().to_string(),
                    "shared_skill_installed": shared_skill_installed,
                    "claude_hook_installed": claude_hook_installed,
                    "codex_hook_installed": codex_hook_installed
                }
            }),
            "rex status",
        );
    }
    let binding_line = match active_binding {
        Some(b) => {
            let last_move = b.session_history.last().map(|mv| {
                format!(
                    ", last_move={}->{}(@{})",
                    mv.from_session_label
                        .as_deref()
                        .unwrap_or(&mv.from_session_id),
                    mv.to_session_label.as_deref().unwrap_or(&mv.to_session_id),
                    mv.moved_at
                )
            });
            format!(
                "active_binding: {} ({}) -> {} (source={}, actor={}, moves={}{})",
                b.rex_session_id,
                b.rex_session_label.as_deref().unwrap_or("-"),
                b.aidememo_session_id,
                b.source_id.as_deref().unwrap_or("-"),
                b.actor_id.as_deref().unwrap_or("-"),
                b.session_history.len(),
                last_move.as_deref().unwrap_or(""),
            )
        }
        None => "active_binding: none".into(),
    };
    Ok(format!(
        "rex_disabled: {disabled}\nrex_block: {}\nrex_host: {}\nrex_session_id: {} ({})\nwindow_id: {} ({})\nwrite_source_id: {}\nread_source_id: {}\nsession_moves: {}\nrole: {} (tab_isolation={})\n{binding_line}\nsetup: aidememo.lua={lua_mod}, aidememo-events.lua={lua_events}, init.lua={init_hook}, lock_retry_ms={}",
        rex_block.as_deref().unwrap_or("-"),
        rex_host.as_deref().unwrap_or("-"),
        current_rex_session.as_deref().unwrap_or("-"),
        current_rex_session_label.as_deref().unwrap_or("-"),
        scope.window_id.as_deref().unwrap_or("-"),
        scope.window_label.as_deref().unwrap_or("-"),
        scope.write_source_id.as_deref().unwrap_or("-"),
        scope.read_source_id.as_deref().unwrap_or("-"),
        scope.session_moves,
        config.rex.role,
        config.rex.tab_isolation,
        config.store.lock_retry_ms
    ))
}

struct WakeRequest {
    installation: Option<String>,
    block: Option<String>,
    rex_session: Option<String>,
    rex_tab: Option<String>,
    host: Option<String>,
    message: Option<String>,
    handoff_id: Option<String>,
}

fn run_wake(
    store_path: &Path,
    config: Config,
    req: WakeRequest,
    json: bool,
) -> Result<String, AideMemoError> {
    let mut resolved_installation = clean_opt(req.installation.as_deref());
    let mut default_message: Option<String> = None;
    let mut handoff_host: Option<String> = None;
    let mut handoff_session: Option<String> = None;
    let mut handoff_tab: Option<String> = None;
    if let Some(hid) = clean_opt(req.handoff_id.as_deref()) {
        let mut open_cfg = config.clone();
        open_cfg.store.lock_retry_ms = open_cfg.store.lock_retry_ms.max(5_000);
        let record = handoff::get(&AideMemo::open(store_path, open_cfg)?, &hid)?;
        if resolved_installation.is_none() {
            resolved_installation = Some(record.to_actor.clone());
        }
        handoff_host = record.target_host.clone();
        handoff_session = record.target_rex_session.clone();
        handoff_tab = record.target_rex_tab.clone();
        let focus = clean_opt(record.focus.as_deref())
            .unwrap_or_else(|| "review and complete the assigned handoff".into());
        default_message = Some(format!(
            "AideMemo handoff {} (session {}): {focus}",
            record.handoff_id, record.session_id
        ));
    }
    let profile = resolved_installation
        .as_deref()
        .and_then(|alias| config.installations.get(alias));
    let host_id = clean_opt(req.host.as_deref())
        .or(handoff_host)
        .or_else(|| profile.and_then(|p| p.rex_host.clone()));
    let rex_session = clean_opt(req.rex_session.as_deref())
        .or(handoff_session)
        .or_else(|| profile.and_then(|p| p.rex_session.clone()));
    let rex_tab = clean_opt(req.rex_tab.as_deref())
        .or(handoff_tab)
        .or_else(|| profile.and_then(|p| p.rex_tab.clone()));
    let explicit_block =
        clean_opt(req.block.as_deref()).or_else(|| profile.and_then(|p| p.rex_block.clone()));
    let block_id = resolve_rex_target_block(
        host_id.as_deref(),
        rex_session.as_deref(),
        rex_tab.as_deref(),
        explicit_block.as_deref(),
    )?;
    let wake_msg = clean_opt(req.message.as_deref())
        .or(default_message)
        .unwrap_or_else(|| "Check your AideMemo handoff inbox (`aidememo handoff inbox`).".into());
    let report = wake_handoff(&block_id, host_id.as_deref(), &wake_msg)?;
    if json {
        return to_pretty_json(&report, "rex wake");
    }
    Ok(format!(
        "Woke Rex block {} with message: {}",
        report.block_id, report.message
    ))
}

pub struct LuaSetupReport {
    rex_dir: String,
    module_path: String,
    events_path: String,
    init_path: String,
    init_block: String,
    module_written: bool,
    events_written: bool,
    config_check: String,
}

impl LuaSetupReport {
    pub fn rex_dir(&self) -> &str {
        &self.rex_dir
    }
    pub fn module_path(&self) -> &str {
        &self.module_path
    }
    pub fn events_path(&self) -> &str {
        &self.events_path
    }
    pub fn init_path(&self) -> &str {
        &self.init_path
    }
    pub fn init_block(&self) -> &str {
        &self.init_block
    }
    pub fn module_written(&self) -> bool {
        self.module_written
    }
    pub fn events_written(&self) -> bool {
        self.events_written
    }
    pub fn config_check(&self) -> &str {
        &self.config_check
    }
}

pub fn setup_lua_integration(
    lua_module: &str,
    lua_events: &str,
    force: bool,
    print: bool,
) -> Result<LuaSetupReport, AideMemoError> {
    let rex_dir = rex_config_dir()?;
    let (module_path, events_path, init_path) = (
        rex_dir.join("aidememo.lua"),
        rex_dir.join("aidememo-events.lua"),
        rex_dir.join("init.lua"),
    );
    let existing_init = std::fs::read_to_string(&init_path).unwrap_or_default();
    let init_block = rex_init_block()?;
    let updated_init = upsert_rex_init_lua(&existing_init, &init_block);
    let (module_written, events_written, config_check) = if print {
        (false, false, String::new())
    } else {
        std::fs::create_dir_all(&rex_dir)
            .map_err(|e| internal_err(&format!("create {}", rex_dir.display()), e))?;
        let mw = write_lua_plugin_file(&module_path, lua_module, force)?;
        let ew = write_lua_plugin_file(&events_path, lua_events, force)?;
        if force || !init_path.exists() || existing_init != updated_init {
            std::fs::write(&init_path, updated_init)
                .map_err(|e| internal_err(&format!("write {}", init_path.display()), e))?;
        }
        (mw, ew, run_rex_config_check(&rex_binary())?)
    };
    Ok(LuaSetupReport {
        rex_dir: rex_dir.display().to_string(),
        module_path: module_path.display().to_string(),
        events_path: events_path.display().to_string(),
        init_path: init_path.display().to_string(),
        init_block,
        module_written,
        events_written,
        config_check,
    })
}

fn write_lua_plugin_file(path: &Path, content: &str, force: bool) -> Result<bool, AideMemoError> {
    if !force && path.exists() {
        return Ok(false);
    }
    std::fs::write(path, content)
        .map_err(|e| internal_err(&format!("write {}", path.display()), e))?;
    Ok(true)
}

fn run_rex_config_check(rex_bin: &str) -> Result<String, AideMemoError> {
    let mut cmd = Command::new(rex_bin);
    scrub_command(&mut cmd);
    cmd.args(["config", "check"]);
    match cmd.output() {
        Ok(out) if out.status.success() => {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        }
        Ok(out) => Err(AideMemoError::Internal(format!(
            "rex config check failed ({}): {}",
            out.status,
            output_detail(&out)
        ))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok("skipped (rex binary not found)".into())
        }
        Err(err) => Err(AideMemoError::Internal(format!(
            "rex config check failed to start {rex_bin:?}: {err}"
        ))),
    }
}

pub fn sanitize_wake_message(message: &str) -> Result<String, AideMemoError> {
    let mut cleaned = String::with_capacity(message.len());
    let mut prev_space = true;
    for ch in message.chars() {
        if matches!(ch, '\n' | '\r' | '\t' | ' ') {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else if !ch.is_control() {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    let trimmed = cleaned.trim().to_string();
    if trimmed.is_empty() {
        return Err(AideMemoError::InvalidInput(
            "wake message must not be empty".into(),
        ));
    }
    Ok(trimmed)
}

fn upsert_rex_init_lua(existing: &str, block: &str) -> String {
    if let Some(start) = existing.find(REX_INIT_BEGIN)
        && let Some(rel_end) = existing[start..].find(REX_INIT_END)
    {
        let end = start + rel_end + REX_INIT_END.len();
        let mut out = format!("{}{block}{}", &existing[..start], &existing[end..]);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        return out;
    }
    if existing.trim().is_empty() {
        return format!("{block}\n");
    }
    let sep = if existing.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    format!("{existing}{sep}{block}\n")
}

fn verify_block_process(
    rex_bin: &str,
    host: Option<&str>,
    block_id: &str,
) -> Result<Option<serde_json::Value>, AideMemoError> {
    let stdout = run_rex_cmd(
        rex_bin,
        host,
        &["block", "call", "-b", block_id, "process"],
        "rex block call process",
    )?;
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err(AideMemoError::InvalidInput(format!(
            "Rex block {block_id:?} reported no live process"
        )));
    }
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if parsed.is_null() {
            return Err(AideMemoError::InvalidInput(format!(
                "Rex block {block_id:?} has no active foreground process"
            )));
        }
        if let Some(obj) = parsed.as_object() {
            if obj.get("alive").and_then(|v| v.as_bool()) == Some(false)
                || obj.get("running").and_then(|v| v.as_bool()) == Some(false)
            {
                return Err(AideMemoError::InvalidInput(format!(
                    "Rex block {block_id:?} process is not running"
                )));
            }
            if obj.contains_key("pid") && obj.get("pid").is_some_and(|v| v.is_null()) {
                return Err(AideMemoError::InvalidInput(format!(
                    "Rex block {block_id:?} has no active process pid"
                )));
            }
        }
        return Ok(Some(parsed));
    }
    Ok(Some(serde_json::Value::String(trimmed.to_string())))
}

fn rex_config_dir() -> Result<PathBuf, AideMemoError> {
    Ok(rex_home_dir()?.join(".config/rex"))
}
