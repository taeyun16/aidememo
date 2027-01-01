//! Host-level zero-config Rex bootstrap: store promotion, agent skills/MCP, and `SessionStart` hooks.

use crate::cmd::rex::{
    LuaSetupReport, claude_settings_path, codex_hooks_path, is_aidememo_hook_item, rex_home_dir,
    setup_lua_integration,
};
use crate::cmd::{McpInstallSub, SkillSub, internal_err, mcp_install, skill, targets};
use crate::rex_tty::{env_nonempty, write_atomic};
use crate::to_pretty_json;
use aidememo_core::{AideMemo, AideMemoError, Config};
use serde::Serialize;
use std::path::{Path, PathBuf};

const AGENT_TARGETS: &[&str] = &[
    "claude",
    "codex",
    "cursor",
    "opencode",
    "antigravity",
    "hermes",
    "openclaw",
    "pi",
];
const ALL_AGENT_TARGETS: &[&str] = &["claude", "codex", "cursor", "opencode", "antigravity", "pi"];

#[derive(Debug, Clone, Serialize)]
pub struct AgentBootstrapEntry {
    pub target: String,
    pub skill: String,
    pub mcp: String,
    pub hook: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

pub struct RexSetupArgs<'a> {
    pub memory: bool,
    pub lua_module: &'a str,
    pub lua_events: &'a str,
    pub force: bool,
    pub print: bool,
    pub no_agents: bool,
    pub all_agents: bool,
    pub keep_store: bool,
    pub json: bool,
}

fn prepare_setup_store(
    store_path: &Path,
    config: &mut Config,
    keep_store: bool,
) -> (PathBuf, bool) {
    let was_unconfigured =
        config.store.path == "./_meta/wiki.sqlite" && config.default_project.is_none();
    let mut store_promoted = false;
    if !keep_store && was_unconfigured {
        config.store.path = "~/.aidememo/store.sqlite".to_string();
        store_promoted = true;
    }
    let effective_store = if store_path == Path::new("./_meta/wiki.sqlite") {
        config.default_store_path()
    } else {
        store_path.to_path_buf()
    };
    (effective_store, store_promoted)
}

pub fn run_rex_setup(
    store_path: &Path,
    mut config: Config,
    args: RexSetupArgs<'_>,
) -> Result<String, AideMemoError> {
    let will_update_lock_retry = config.store.lock_retry_ms == 0;
    let (effective_store, store_promoted) =
        prepare_setup_store(store_path, &mut config, args.keep_store);
    let agents_bootstrapped = if args.no_agents {
        Vec::new()
    } else {
        bootstrap_agents(
            &config.store.backend,
            &effective_store,
            args.all_agents,
            args.print,
        )?
    };
    let lua: LuaSetupReport =
        setup_lua_integration(args.lua_module, args.lua_events, args.force, args.print)?;
    if args.print {
        return format_setup_print(
            &lua,
            args.memory,
            &effective_store,
            will_update_lock_retry,
            &agents_bootstrapped,
            args.json,
        );
    }
    if will_update_lock_retry {
        config.store.lock_retry_ms = 5000;
    }
    if will_update_lock_retry || store_promoted {
        config.save()?;
    }
    ensure_setup_store_initialized(&effective_store, &config)?;
    let memory = if args.memory {
        Some(crate::cmd::rex::memory::start(&effective_store)?)
    } else {
        None
    };
    if args.json {
        return to_pretty_json(
            &serde_json::json!({
                "ok": true, "force": args.force, "memory": memory,
                "module_path": lua.module_path(),
                "events_path": lua.events_path(),
                "init_path": lua.init_path(),
                "module_written": lua.module_written(),
                "events_written": lua.events_written(),
                "store_lock_retry_ms": config.store.lock_retry_ms,
                "store_path": effective_store.display().to_string(),
                "store_promoted": store_promoted,
                "agents_bootstrapped": agents_bootstrapped,
                "config_check": lua.config_check(),
            }),
            "rex setup",
        );
    }
    let mut result = format_setup_human(&lua, &effective_store, &config, &agents_bootstrapped);
    if memory.is_some() {
        result.push_str("\nRex memory watcher started. Check with aidememo rex memory status");
    }
    Ok(result)
}

fn ensure_setup_store_initialized(store_path: &Path, config: &Config) -> Result<(), AideMemoError> {
    if let Some(parent) = store_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| internal_err(&format!("create {}", parent.display()), e))?;
    }
    let mut open_cfg = config.clone();
    open_cfg.store.lock_retry_ms = open_cfg.store.lock_retry_ms.max(5000);
    let _ = AideMemo::open(store_path, open_cfg)?;
    Ok(())
}

fn format_setup_print(
    lua: &LuaSetupReport,
    memory: bool,
    store_path: &Path,
    will_update_lock_retry: bool,
    agents: &[AgentBootstrapEntry],
    json: bool,
) -> Result<String, AideMemoError> {
    if json {
        return to_pretty_json(
            &serde_json::json!({
                "print": true, "would_start_memory": memory,
                "module_path": lua.module_path(),
                "events_path": lua.events_path(),
                "init_path": lua.init_path(),
                "init_block": lua.init_block(),
                "would_set_lock_retry_ms": will_update_lock_retry.then_some(5000u64),
                "store_path": store_path.display().to_string(),
                "agents_bootstrapped": agents,
            }),
            "rex setup --print",
        );
    }
    let note = if will_update_lock_retry {
        "Would set store.lock_retry_ms = 5000"
    } else {
        "store.lock_retry_ms already non-zero"
    };
    Ok(format!(
        "Start memory watcher: {memory}\nWould write:\n  {}\n  {}\nWould update:\n  {}\n{}\nStore: {}\n{note}\nAgents: {}",
        lua.module_path(),
        lua.events_path(),
        lua.init_path(),
        lua.init_block(),
        store_path.display(),
        agents
            .iter()
            .map(|a| a.target.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

fn format_setup_human(
    lua: &LuaSetupReport,
    store_path: &Path,
    config: &Config,
    agents: &[AgentBootstrapEntry],
) -> String {
    let check_label = if lua.config_check().is_empty() {
        "ok"
    } else {
        lua.config_check()
    };
    let mut out = format!(
        "Installed Rex integration in {}\nstore_path={}\nstore.lock_retry_ms={}\nrex config check: {check_label}",
        lua.rex_dir(),
        store_path.display(),
        config.store.lock_retry_ms
    );
    for entry in agents {
        out.push_str(&format!(
            "\n  agent {:<11} skill={} mcp={} hook={}",
            entry.target, entry.skill, entry.mcp, entry.hook
        ));
    }
    out
}

fn bootstrap_agents(
    storage_backend: &str,
    store_path: &Path,
    all_agents: bool,
    print: bool,
) -> Result<Vec<AgentBootstrapEntry>, AideMemoError> {
    let home = rex_home_dir()?;
    let mut entries = Vec::new();
    entries.push(install_shared_agents_skill(print));

    let candidates: Vec<&str> = if all_agents {
        ALL_AGENT_TARGETS.to_vec()
    } else {
        AGENT_TARGETS
            .iter()
            .copied()
            .filter(|id| is_agent_present(id, &home))
            .collect()
    };

    for id in candidates {
        entries.push(bootstrap_one_agent(
            id,
            &home,
            storage_backend,
            store_path,
            print,
        ));
    }
    Ok(entries)
}

fn install_shared_agents_skill(print: bool) -> AgentBootstrapEntry {
    let skill_state = if print {
        "would_install".to_string()
    } else {
        install_skill_target("agents")
    };
    AgentBootstrapEntry {
        target: "agents".into(),
        skill: skill_state,
        mcp: "n/a".into(),
        hook: "n/a".into(),
        detail: Some("shared ~/.agents/skills/aidememo".into()),
    }
}

fn bootstrap_one_agent(
    id: &str,
    home: &Path,
    storage_backend: &str,
    store_path: &Path,
    print: bool,
) -> AgentBootstrapEntry {
    let Some(spec) = targets::find_target(id) else {
        return AgentBootstrapEntry {
            target: id.into(),
            skill: "unsupported".into(),
            mcp: "unsupported".into(),
            hook: "unsupported".into(),
            detail: None,
        };
    };
    let skill_res = if matches!(spec.skill, targets::SkillSpec::None) {
        "n/a".into()
    } else if print {
        "would_install".into()
    } else {
        install_skill_target(id)
    };
    let (mcp_res, mcp_detail) = bootstrap_mcp(spec, storage_backend, store_path, print);
    let hook_res = install_agent_hook(id, home, print);
    AgentBootstrapEntry {
        target: id.into(),
        skill: skill_res,
        mcp: mcp_res,
        hook: hook_res,
        detail: mcp_detail,
    }
}

fn install_skill_target(target: &str) -> String {
    match skill::run_skill(
        SkillSub::Install {
            target: target.to_string(),
            dest: None,
            force: true,
            list_targets: false,
        },
        false,
    ) {
        Ok(_) => "installed".into(),
        Err(e) => format!("error: {e}"),
    }
}

fn bootstrap_mcp(
    spec: &targets::AgentTarget,
    storage_backend: &str,
    store_path: &Path,
    print: bool,
) -> (String, Option<String>) {
    match spec.mcp {
        targets::McpSpec::None { .. } => return ("n/a".into(), None),
        targets::McpSpec::Cli { .. } if !mcp_install::command_exists_on_path(spec.id) => {
            return (
                "skipped_cli_missing".into(),
                Some(format!("`{}` not on PATH", spec.id)),
            );
        }
        _ => {}
    }
    let sub = McpInstallSub {
        target: spec.id.to_string(),
        force: true,
        print,
        list_targets: false,
        no_verify: true,
        source_id: None,
        actor_ids: Vec::new(),
        codex_homes: Vec::new(),
    };
    match mcp_install::run_mcp_install(sub, false, storage_backend, store_path) {
        Ok(_) => (
            if print {
                "would_install".into()
            } else {
                "installed".into()
            },
            Some(store_path.display().to_string()),
        ),
        Err(e) => ("error".into(), Some(e.to_string())),
    }
}

fn install_agent_hook(id: &str, home: &Path, print: bool) -> String {
    let (path, entry) = match id {
        "claude" => (
            claude_settings_path(home),
            serde_json::json!({
                "hooks": [{
                    "type": "command",
                    "command": "/bin/sh -c 'aidememo rex session-start --agent claude 2>/dev/null || true'",
                    "timeout": 5
                }]
            }),
        ),
        "codex" => (
            codex_hooks_path(home),
            serde_json::json!({
                "hooks": [{
                    "type": "command",
                    "command": "/bin/sh -c 'aidememo rex session-start --agent codex 2>/dev/null || true'",
                    "timeout": 5,
                    "statusMessage": "Loading AideMemo memory context"
                }]
            }),
        ),
        _ => return "n/a".into(),
    };
    match upsert_session_start_hook(&path, entry, print) {
        Ok(state) => state.into(),
        Err(e) => format!("error: {e}"),
    }
}

fn upsert_session_start_hook(
    path: &Path,
    entry: serde_json::Value,
    print: bool,
) -> Result<&'static str, AideMemoError> {
    if print {
        return Ok("would_install");
    }
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc = if existing.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(&existing)
            .map_err(|e| internal_err(&format!("parse hook file {}", path.display()), e))?
    };
    let root = doc.as_object_mut().ok_or_else(|| {
        AideMemoError::Internal(format!("{} must be a JSON object", path.display()))
    })?;
    let hooks_obj = root
        .entry("hooks".to_string())
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| {
            AideMemoError::Internal(format!("{}.hooks must be an object", path.display()))
        })?;
    let session_arr = hooks_obj
        .entry("SessionStart".to_string())
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
        .ok_or_else(|| {
            AideMemoError::Internal(format!(
                "{}.hooks.SessionStart must be an array",
                path.display()
            ))
        })?;
    let replaced = session_arr.iter().any(is_aidememo_hook_item);
    session_arr.retain(|item| !is_aidememo_hook_item(item));
    session_arr.push(entry);
    let serialized = serde_json::to_string_pretty(&doc)
        .map_err(|e| internal_err(&format!("serialize {}", path.display()), e))?;
    write_atomic(path, serialized.as_bytes())
        .map_err(|e| internal_err(&format!("write {}", path.display()), e))?;
    Ok(if replaced { "updated" } else { "installed" })
}

fn is_agent_present(id: &str, home: &Path) -> bool {
    match id {
        "claude" => {
            env_nonempty("CLAUDE_CONFIG_DIR").is_some_and(|p| Path::new(&p).is_dir())
                || home.join(".claude").is_dir()
                || home.join(".claude.json").is_file()
        }
        "codex" => {
            env_nonempty("CODEX_HOME").is_some_and(|p| Path::new(&p).is_dir())
                || home.join(".codex").is_dir()
        }
        "cursor" => home.join(".cursor").is_dir(),
        "opencode" => home.join(".config/opencode").is_dir(),
        "antigravity" => {
            env_nonempty("ANTIGRAVITY_CONFIG_DIR").is_some_and(|p| Path::new(&p).is_dir())
                || home.join(".gemini/antigravity").is_dir()
                || home.join(".gemini/antigravity-cli").is_dir()
        }
        "hermes" => {
            env_nonempty("HERMES_HOME").is_some_and(|p| Path::new(&p).is_dir())
                || home.join(".hermes").is_dir()
        }
        "openclaw" => home.join(".openclaw").is_dir(),
        "pi" => {
            env_nonempty("PI_CODING_AGENT_DIR").is_some_and(|p| Path::new(&p).is_dir())
                || home.join(".pi").is_dir()
        }
        _ => false,
    }
}
