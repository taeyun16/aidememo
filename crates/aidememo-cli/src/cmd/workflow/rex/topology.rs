//! 4-Tier Rex topology: `host_id::window_id` registry, scope resolution, and tab-move lineage.

use crate::cmd::internal_err;
use crate::rex_tty::{clean_opt, env_nonempty, normalize_store_path, scrub_command, write_atomic};
use crate::to_pretty_json;
use aidememo_core::time::current_epoch_ms;
use aidememo_core::types::join_source_scopes;
use aidememo_core::{AideMemoError, Config};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const MAX_REX_BINDINGS: usize = 256;
pub(super) const MAX_SESSION_HISTORY: usize = 32;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexSessionMove {
    pub from_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session_label: Option<String>,
    pub to_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_session_label: Option<String>,
    pub moved_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexLocation {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexSessionBinding {
    pub rex_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rex_session_label: Option<String>,
    pub aidememo_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<String>,
    pub store_path: String,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_history: Vec<RexSessionMove>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexSessionRegistry {
    #[serde(default)]
    pub sessions: BTreeMap<String, RexSessionBinding>,
    #[serde(default)]
    pub block_sessions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub block_locations: BTreeMap<String, RexLocation>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ResolvedRexScope {
    pub host_id: Option<String>,
    pub rex_session_id: Option<String>,
    pub rex_session_label: Option<String>,
    pub window_id: Option<String>,
    pub window_label: Option<String>,
    pub session_id: Option<String>,
    pub write_source_id: Option<String>,
    pub read_source_id: Option<String>,
    pub linked_sources: Vec<String>,
    pub session_moves: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct RexWindowList {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub active_window_id: Option<String>,
    #[serde(default)]
    pub windows: Vec<RexWindowInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct RexWindowInfo {
    pub window_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub focused_block_id: Option<String>,
    #[serde(default)]
    pub layers: Vec<RexLayerInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct RexLayerInfo {
    #[serde(default)]
    pub blocks: Vec<RexBlockInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct RexBlockInfo {
    #[serde(default)]
    pub block_id: Option<String>,
    #[serde(default)]
    pub host_id: Option<String>,
}

pub(super) fn binding_key(loc: &RexLocation) -> String {
    match loc.window_id.as_deref().and_then(|s| clean_opt(Some(s))) {
        Some(wid) => format!("{}::{wid}", loc.host_id.as_deref().unwrap_or("local")),
        None => loc.session_id.clone(),
    }
}

pub fn bind_current_rex_session_best_effort(
    store_path: &Path,
    session_id: &str,
    source_id: Option<&str>,
    actor_id: Option<&str>,
) {
    if is_rex_disabled() {
        return;
    }
    let Some(block_id) = env_nonempty("REX_BLOCK") else {
        return;
    };
    let Ok(registry_path) = rex_sessions_path() else {
        return;
    };
    let mut registry = load_registry(&registry_path).unwrap_or_default();
    let Some(loc) = query_rex_location(env_nonempty("REX_HOST").as_deref())
        .ok()
        .or_else(|| registry.block_locations.get(&block_id).cloned())
        .or_else(|| {
            registry
                .block_sessions
                .get(&block_id)
                .map(|sid| RexLocation {
                    session_id: sid.clone(),
                    ..Default::default()
                })
        })
    else {
        return;
    };
    let tab_isolation = Config::load().unwrap_or_default().rex.tab_isolation;
    let key = binding_key(&loc);
    let existing_source = registry
        .sessions
        .get(&key)
        .and_then(|b| b.source_id.clone());
    let effective_source = clean_opt(source_id).or(existing_source).or_else(|| {
        tab_isolation
            .then(|| loc.window_id.as_ref().map(|w| format!("rex-tab:{w}")))
            .flatten()
    });
    bind_in_registry(
        &mut registry,
        &loc,
        Some(&block_id),
        store_path,
        session_id,
        effective_source.as_deref(),
        actor_id,
    );
    let _ = save_registry(&registry_path, &registry);
}

pub fn resolve_rex_session_fallback(expected_store: &Path) -> Option<RexSessionBinding> {
    if is_rex_disabled() {
        return None;
    }
    let block_id = env_nonempty("REX_BLOCK")?;
    let registry_path = rex_sessions_path().ok()?;
    let mut registry = load_registry(&registry_path).ok()?;
    let loc = resolve_location_for_block(&mut registry, &registry_path, &block_id, expected_store)?;
    let key = binding_key(&loc);
    let binding = resolve_binding_for_store(&registry, &key, expected_store, false)?;
    (!binding.aidememo_session_id.trim().is_empty()).then_some(binding)
}

pub fn resolve_rex_scope(store_path: &Path, config: &Config) -> ResolvedRexScope {
    with_workspace(tab_scope(store_path, config), || {
        crate::cmd::project::workspace_source(config, store_path)
    })
}

pub(super) fn with_workspace(
    mut scope: ResolvedRexScope,
    workspace: impl FnOnce() -> Option<String>,
) -> ResolvedRexScope {
    // A bound session retains its original source and explicit links.
    if scope.session_id.is_none()
        && scope.linked_sources.is_empty()
        && let Some(source) = workspace()
    {
        scope.write_source_id = Some(source.clone());
        scope.read_source_id = Some(source);
    }
    scope
}

fn tab_scope(store_path: &Path, config: &Config) -> ResolvedRexScope {
    if is_rex_disabled() {
        return ResolvedRexScope::default();
    }
    let Some(block_id) = env_nonempty("REX_BLOCK") else {
        return ResolvedRexScope::default();
    };
    let Ok(registry_path) = rex_sessions_path() else {
        return ResolvedRexScope::default();
    };
    let mut registry = load_registry(&registry_path).unwrap_or_default();
    let Some(loc) =
        resolve_location_for_block(&mut registry, &registry_path, &block_id, store_path)
    else {
        return ResolvedRexScope::default();
    };
    scope_for_location(store_path, config, &registry, loc)
}

pub(super) fn scope_for_location(
    store_path: &Path,
    config: &Config,
    registry: &RexSessionRegistry,
    loc: RexLocation,
) -> ResolvedRexScope {
    let allow_any_store = config.rex.role.eq_ignore_ascii_case("client");
    let binding =
        resolve_binding_for_store(registry, &binding_key(&loc), store_path, allow_any_store);
    let write_source_id = binding
        .as_ref()
        .and_then(|b| clean_opt(b.source_id.as_deref()))
        .or_else(|| {
            config
                .rex
                .tab_isolation
                .then(|| loc.window_id.as_ref().map(|wid| format!("rex-tab:{wid}")))
                .flatten()
        });
    let linked_sources = binding
        .as_ref()
        .map(|b| b.linked_sources.clone())
        .unwrap_or_default();
    let read_source_id = join_source_scopes(
        write_source_id.as_deref(),
        linked_sources.iter().map(String::as_str),
    );
    ResolvedRexScope {
        host_id: loc.host_id,
        rex_session_id: clean_opt(Some(&loc.session_id)),
        rex_session_label: binding
            .as_ref()
            .and_then(|b| b.rex_session_label.clone())
            .or(loc.session_label),
        window_id: loc.window_id,
        window_label: binding
            .as_ref()
            .and_then(|b| b.window_label.clone())
            .or(loc.window_label),
        session_id: binding
            .as_ref()
            .and_then(|b| clean_opt(Some(&b.aidememo_session_id))),
        write_source_id,
        read_source_id,
        linked_sources,
        session_moves: binding.map(|b| b.session_history.len()).unwrap_or(0),
    }
}

pub(super) fn resolve_location_for_block(
    registry: &mut RexSessionRegistry,
    registry_path: &Path,
    block_id: &str,
    store_path: &Path,
) -> Option<RexLocation> {
    let host = env_nonempty("REX_HOST");
    if let Ok(mut discovered) = query_rex_location(host.as_deref()) {
        if discovered.block_id.is_none() {
            discovered.block_id = Some(block_id.to_string());
        }
        if discovered.block_id.as_deref() == Some(block_id) {
            let mut changed =
                sync_tab_session_lineage(registry, block_id, &mut discovered, store_path);
            let key = binding_key(&discovered);
            if registry.block_locations.get(block_id) != Some(&discovered) {
                registry
                    .block_locations
                    .insert(block_id.to_string(), discovered.clone());
                changed = true;
            }
            if registry.block_sessions.get(block_id).map(String::as_str) != Some(key.as_str()) {
                registry.block_sessions.insert(block_id.to_string(), key);
                changed = true;
            }
            if changed {
                let _ = save_registry(registry_path, registry);
            }
            return Some(discovered);
        }
    }
    if let Some(cached) = registry.block_locations.get(block_id) {
        return Some(cached.clone());
    }
    registry
        .block_sessions
        .get(block_id)
        .map(|sid| RexLocation {
            session_id: sid.clone(),
            ..Default::default()
        })
}

fn sync_tab_session_lineage(
    registry: &mut RexSessionRegistry,
    block_id: &str,
    discovered: &mut RexLocation,
    store_path: &Path,
) -> bool {
    let key = binding_key(discovered);
    let prev_loc = registry.block_locations.get(block_id).cloned();
    if let Some(binding) = registry.sessions.get_mut(&key) {
        if discovered.session_label.is_none() && binding.rex_session_id == discovered.session_id {
            discovered.session_label = binding.rex_session_label.clone();
        }
        return apply_session_transition(
            binding,
            &discovered.session_id,
            discovered.session_label.clone(),
        );
    }
    if let Some(prev) = prev_loc
        && binding_key(&prev) == key
        && !prev.session_id.trim().is_empty()
        && prev.session_id != discovered.session_id
    {
        ensure_tab_binding(registry, &prev, store_path, None);
        if let Some(binding) = registry.sessions.get_mut(&key) {
            return apply_session_transition(
                binding,
                &discovered.session_id,
                discovered.session_label.clone(),
            );
        }
    }
    false
}

pub(super) fn apply_session_transition(
    binding: &mut RexSessionBinding,
    to_session_id: &str,
    to_session_label: Option<String>,
) -> bool {
    let to_sid = to_session_id.trim();
    if to_sid.is_empty() {
        return false;
    }
    if binding.rex_session_id.trim().is_empty() {
        binding.rex_session_id = to_sid.to_string();
        if to_session_label.is_some() {
            binding.rex_session_label = to_session_label;
        }
        binding.updated_at = current_epoch_ms();
        return true;
    }
    if binding.rex_session_id == to_sid {
        if binding.rex_session_label.is_none() && to_session_label.is_some() {
            binding.rex_session_label = to_session_label;
            binding.updated_at = current_epoch_ms();
            return true;
        }
        return false;
    }
    let from_sid = std::mem::replace(&mut binding.rex_session_id, to_sid.to_string());
    let from_label = std::mem::replace(&mut binding.rex_session_label, to_session_label.clone());
    binding.session_history.push(RexSessionMove {
        from_session_id: from_sid,
        from_session_label: from_label,
        to_session_id: to_sid.to_string(),
        to_session_label,
        moved_at: current_epoch_ms(),
    });
    if binding.session_history.len() > MAX_SESSION_HISTORY {
        let excess = binding.session_history.len() - MAX_SESSION_HISTORY;
        binding.session_history.drain(0..excess);
    }
    binding.updated_at = current_epoch_ms();
    true
}

pub(super) fn record_tab_session_move(
    registry_path: &Path,
    store_path: &Path,
    before_loc: &RexLocation,
    to_session_id: &str,
    to_session_label: Option<String>,
) -> Result<RexSessionBinding, AideMemoError> {
    let mut registry = load_registry(registry_path).unwrap_or_default();
    let key = binding_key(before_loc);
    ensure_tab_binding(&mut registry, before_loc, store_path, None);
    if let Some(binding) = registry.sessions.get_mut(&key) {
        apply_session_transition(binding, to_session_id, to_session_label.clone());
    }
    if let Some(blk) = before_loc.block_id.as_deref() {
        let mut updated_loc = before_loc.clone();
        updated_loc.session_id = to_session_id.to_string();
        updated_loc.session_label = to_session_label;
        registry
            .block_locations
            .insert(blk.to_string(), updated_loc);
    }
    save_registry(registry_path, &registry)?;
    registry
        .sessions
        .get(&key)
        .cloned()
        .ok_or_else(|| AideMemoError::Internal("missing binding after session move".into()))
}

pub(super) struct BindRequest {
    pub rex_session: Option<String>,
    pub block: Option<String>,
    pub source_id: Option<String>,
    pub actor_id: Option<String>,
    pub session: Option<String>,
}

pub(super) fn run_bind(
    store_path: &Path,
    config: &Config,
    req: BindRequest,
    json: bool,
) -> Result<String, AideMemoError> {
    let session_id = clean_opt(req.session.as_deref())
        .or_else(|| env_nonempty("AIDEMEMO_SESSION_ID"))
        .ok_or_else(|| {
            AideMemoError::InvalidInput(
                "pass SESSION_ID or set AIDEMEMO_SESSION_ID before `aidememo rex bind`".into(),
            )
        })?;
    let actor_id = clean_opt(req.actor_id.as_deref()).or_else(|| env_nonempty("AIDEMEMO_ACTOR_ID"));
    let block_id = clean_opt(req.block.as_deref()).or_else(|| env_nonempty("REX_BLOCK"));
    let registry_path = rex_sessions_path()?;
    let mut registry = load_registry(&registry_path).unwrap_or_default();
    let loc = match clean_opt(req.rex_session.as_deref()) {
        Some(rsid) => RexLocation {
            session_id: rsid,
            ..Default::default()
        },
        None => match query_rex_location(env_nonempty("REX_HOST").as_deref()) {
            Ok(loc) => loc,
            Err(err) => block_id
                .as_deref()
                .and_then(|b| {
                    registry.block_locations.get(b).cloned().or_else(|| {
                        registry.block_sessions.get(b).map(|sid| RexLocation {
                            session_id: sid.clone(),
                            ..Default::default()
                        })
                    })
                })
                .ok_or(err)?,
        },
    };
    let key = binding_key(&loc);
    let existing_source = registry
        .sessions
        .get(&key)
        .and_then(|b| b.source_id.clone());
    let effective_source = clean_opt(req.source_id.as_deref())
        .or_else(|| env_nonempty("AIDEMEMO_SOURCE_ID"))
        .or(existing_source)
        .or_else(|| {
            config
                .rex
                .tab_isolation
                .then(|| loc.window_id.as_ref().map(|w| format!("rex-tab:{w}")))
                .flatten()
        });
    let binding = bind_in_registry(
        &mut registry,
        &loc,
        block_id.as_deref(),
        store_path,
        &session_id,
        effective_source.as_deref(),
        actor_id.as_deref(),
    );
    save_registry(&registry_path, &registry)?;
    if json {
        return to_pretty_json(&binding, "rex bind");
    }
    Ok(format!(
        "Bound Rex session {} -> {} (store={})",
        binding.rex_session_id, binding.aidememo_session_id, binding.store_path
    ))
}

pub(super) fn run_unbind(
    rex_session: Option<String>,
    block: Option<String>,
    all: bool,
    json: bool,
) -> Result<String, AideMemoError> {
    let registry_path = rex_sessions_path()?;
    let mut registry = load_registry(&registry_path).unwrap_or_default();
    let removed_count = if all {
        let count = registry.sessions.len();
        registry.sessions.clear();
        registry.block_sessions.clear();
        registry.block_locations.clear();
        count
    } else {
        let block_id = clean_opt(block.as_deref()).or_else(|| env_nonempty("REX_BLOCK"));
        let target = clean_opt(rex_session.as_deref())
            .or_else(|| {
                block_id
                    .as_deref()
                    .and_then(|b| registry.block_sessions.get(b).cloned())
            })
            .or_else(|| {
                block_id
                    .as_deref()
                    .and_then(|b| registry.block_locations.get(b).map(binding_key))
            })
            .or_else(|| {
                query_rex_location(env_nonempty("REX_HOST").as_deref())
                    .ok()
                    .map(|l| binding_key(&l))
            })
            .ok_or_else(|| {
                AideMemoError::InvalidInput(
                    "pass --rex-session, --block, --all, or run inside Rex".into(),
                )
            })?;
        let mut existed = registry.sessions.remove(&target).is_some();
        if !existed {
            let matching_keys: Vec<String> = registry
                .sessions
                .iter()
                .filter(|(_, b)| b.rex_session_id == target)
                .map(|(k, _)| k.clone())
                .collect();
            for key in matching_keys {
                existed |= registry.sessions.remove(&key).is_some();
            }
        }
        registry.block_sessions.retain(|blk, key| {
            registry.sessions.contains_key(key) && block_id.as_deref() != Some(blk.as_str())
        });
        registry.block_locations.retain(|blk, loc| {
            block_id.as_deref() != Some(blk.as_str())
                && registry.sessions.contains_key(&binding_key(loc))
        });
        usize::from(existed)
    };
    save_registry(&registry_path, &registry)?;
    if json {
        return Ok(serde_json::json!({ "removed": removed_count }).to_string());
    }
    Ok(format!("Removed {removed_count} Rex session binding(s)"))
}

pub(super) fn resolve_current_tab_location(
    registry: &mut RexSessionRegistry,
    host: Option<&str>,
) -> Result<RexLocation, AideMemoError> {
    let block_id = env_nonempty("REX_BLOCK");
    if let Ok(mut loc) = query_rex_location(host) {
        if loc.block_id.is_none() {
            loc.block_id = block_id;
        }
        return Ok(loc);
    }
    if let Some(blk) = block_id
        && let Some(loc) = registry.block_locations.get(&blk)
    {
        return Ok(loc.clone());
    }
    Err(AideMemoError::InvalidInput(
        "cannot resolve current Rex tab; run inside a Rex pane or pass a valid REX_BLOCK".into(),
    ))
}

pub(super) fn default_tab_source(loc: &RexLocation) -> String {
    match loc.window_id.as_deref() {
        Some(wid) => format!("rex-tab:{wid}"),
        None => format!("rex-session:{}", loc.session_id),
    }
}

pub(super) fn ensure_tab_binding<'a>(
    registry: &'a mut RexSessionRegistry,
    loc: &RexLocation,
    store_path: &Path,
    default_session: Option<&str>,
) -> &'a str {
    let key = binding_key(loc);
    let default_src = default_tab_source(loc);
    let entry = registry
        .sessions
        .entry(key.clone())
        .or_insert_with(|| RexSessionBinding {
            rex_session_id: loc.session_id.clone(),
            rex_session_label: loc.session_label.clone(),
            aidememo_session_id: default_session
                .map(str::to_string)
                .or_else(|| env_nonempty("AIDEMEMO_SESSION_ID"))
                .unwrap_or_default(),
            source_id: Some(default_src.clone()),
            actor_id: env_nonempty("AIDEMEMO_ACTOR_ID"),
            store_path: normalize_store_path(store_path).display().to_string(),
            updated_at: current_epoch_ms(),
            host_id: loc.host_id.clone(),
            window_id: loc.window_id.clone(),
            window_label: loc.window_label.clone(),
            linked_sources: Vec::new(),
            session_history: Vec::new(),
        });
    if entry.source_id.is_none() {
        entry.source_id = Some(default_src);
    }
    if entry.host_id.is_none() {
        entry.host_id = loc.host_id.clone();
    }
    if entry.window_id.is_none() {
        entry.window_id = loc.window_id.clone();
    }
    if loc.window_label.is_some() {
        entry.window_label = loc.window_label.clone();
    }
    apply_session_transition(entry, &loc.session_id, loc.session_label.clone());
    entry.updated_at = current_epoch_ms();
    if let Some(blk) = loc.block_id.as_deref() {
        registry.block_sessions.insert(blk.to_string(), key.clone());
        registry
            .block_locations
            .insert(blk.to_string(), loc.clone());
    }
    registry
        .sessions
        .get(&key)
        .and_then(|b| b.source_id.as_deref())
        .unwrap_or("")
}

pub(super) fn query_rex_location(host: Option<&str>) -> Result<RexLocation, AideMemoError> {
    let stdout = run_rex_cmd(&rex_binary(), host, &["whoami", "--json"], "rex whoami")?;
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim())
        .map_err(|e| internal_err("parse `rex whoami --json`", e))?;
    let session_id = parsed
        .get("session_id")
        .or_else(|| parsed.get("rex_session_id"))
        .or_else(|| parsed.get("session").and_then(|s| s.get("id")))
        .and_then(|v| v.as_str())
        .and_then(|s| clean_opt(Some(s)))
        .ok_or_else(|| {
            AideMemoError::Internal("`rex whoami --json` returned no session_id".into())
        })?;
    let str_field = |key: &str| {
        parsed
            .get(key)
            .and_then(|v| v.as_str())
            .and_then(|s| clean_opt(Some(s)))
    };
    Ok(RexLocation {
        session_id,
        session_label: str_field("session_label"),
        host_id: str_field("host_id"),
        window_id: str_field("window_id"),
        window_label: str_field("window_label").or_else(|| str_field("label")),
        block_id: str_field("block_id"),
    })
}

pub(super) fn query_rex_window_list(host: Option<&str>) -> Result<RexWindowList, AideMemoError> {
    query_rex_window_list_for_session(host, None)
}

pub(super) fn query_rex_window_list_for_session(
    host: Option<&str>,
    session: Option<&str>,
) -> Result<RexWindowList, AideMemoError> {
    let mut args = vec!["window", "ls", "--short=false", "--json"];
    if let Some(s) = session {
        args.extend(["-s", s]);
    }
    let stdout = run_rex_cmd(&rex_binary(), host, &args, "rex window ls")?;
    serde_json::from_str(stdout.trim()).map_err(|e| internal_err("parse `rex window ls --json`", e))
}

pub(super) fn run_rex_cmd(
    rex_bin: &str,
    host: Option<&str>,
    extra: &[&str],
    context: &str,
) -> Result<String, AideMemoError> {
    let mut args = Vec::with_capacity(extra.len() + 2);
    if let Some(h) = host {
        args.extend(["-S", h]);
    }
    args.extend_from_slice(extra);
    let mut cmd = Command::new(rex_bin);
    scrub_command(&mut cmd);
    cmd.args(&args);
    let output = cmd
        .output()
        .map_err(|e| internal_err(&format!("{context} failed to start {rex_bin:?}"), e))?;
    if !output.status.success() {
        return Err(AideMemoError::Internal(format!(
            "{context} failed ({}): {}",
            output.status,
            crate::cmd::output_detail(&output)
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn bind_in_registry(
    registry: &mut RexSessionRegistry,
    loc: &RexLocation,
    block_id: Option<&str>,
    store_path: &Path,
    session_id: &str,
    source_id: Option<&str>,
    actor_id: Option<&str>,
) -> RexSessionBinding {
    let key = binding_key(loc);
    if let Some(blk) = clean_opt(block_id) {
        registry.block_sessions.insert(blk.clone(), key.clone());
        registry.block_locations.insert(blk, loc.clone());
    }
    let existing = registry.sessions.get(&key).cloned();
    let mut binding = RexSessionBinding {
        rex_session_id: existing
            .as_ref()
            .map(|b| b.rex_session_id.clone())
            .unwrap_or_else(|| loc.session_id.trim().to_string()),
        rex_session_label: existing
            .as_ref()
            .and_then(|b| b.rex_session_label.clone())
            .or_else(|| loc.session_label.clone()),
        aidememo_session_id: session_id.trim().to_string(),
        source_id: clean_opt(source_id),
        actor_id: clean_opt(actor_id),
        store_path: normalize_store_path(store_path).display().to_string(),
        updated_at: current_epoch_ms(),
        host_id: loc
            .host_id
            .clone()
            .or_else(|| existing.as_ref().and_then(|b| b.host_id.clone())),
        window_id: loc
            .window_id
            .clone()
            .or_else(|| existing.as_ref().and_then(|b| b.window_id.clone())),
        window_label: loc
            .window_label
            .clone()
            .or_else(|| existing.as_ref().and_then(|b| b.window_label.clone())),
        linked_sources: existing
            .as_ref()
            .map(|b| b.linked_sources.clone())
            .unwrap_or_default(),
        session_history: existing.map(|b| b.session_history).unwrap_or_default(),
    };
    apply_session_transition(
        &mut binding,
        loc.session_id.trim(),
        loc.session_label.clone(),
    );
    registry.sessions.insert(key, binding.clone());
    evict_if_needed(registry);
    binding
}

pub(super) fn evict_if_needed(registry: &mut RexSessionRegistry) {
    let mut evicted: Vec<String> = Vec::new();
    while registry.sessions.len() > MAX_REX_BINDINGS {
        let Some(oldest) = registry
            .sessions
            .iter()
            .min_by_key(|(_, b)| b.updated_at)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        registry.sessions.remove(&oldest);
        evicted.push(oldest);
    }
    registry
        .block_sessions
        .retain(|_, key| registry.sessions.contains_key(key));
    if !evicted.is_empty() || registry.block_locations.len() > MAX_REX_BINDINGS {
        registry.block_locations.retain(|blk, loc| {
            let key = binding_key(loc);
            !evicted.contains(&key)
                && (registry.block_sessions.contains_key(blk)
                    || registry.sessions.contains_key(&key))
        });
    }
}

pub(super) fn resolve_binding_for_store(
    registry: &RexSessionRegistry,
    key: &str,
    expected_store: &Path,
    allow_any_store: bool,
) -> Option<RexSessionBinding> {
    let binding = registry.sessions.get(key)?;
    (allow_any_store
        || normalize_store_path(Path::new(&binding.store_path))
            == normalize_store_path(expected_store))
    .then(|| binding.clone())
}

pub(super) fn load_registry(path: &Path) -> Result<RexSessionRegistry, AideMemoError> {
    if !path.exists() {
        return Ok(RexSessionRegistry::default());
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| internal_err(&format!("read {}", path.display()), e))?;
    serde_json::from_str(&raw).map_err(|source| AideMemoError::Deserialize {
        context: format!("rex registry {}", path.display()),
        source,
    })
}

pub(super) fn save_registry(
    path: &Path,
    registry: &RexSessionRegistry,
) -> Result<(), AideMemoError> {
    let body = to_pretty_json(registry, "rex registry")?;
    write_atomic(path, body.as_bytes())
        .map_err(|e| internal_err(&format!("write {}", path.display()), e))
}

pub fn rex_home_dir() -> Result<PathBuf, AideMemoError> {
    dirs::home_dir().ok_or_else(|| AideMemoError::InvalidInput("cannot find home directory".into()))
}

pub(super) fn rex_sessions_path() -> Result<PathBuf, AideMemoError> {
    Ok(rex_home_dir()?.join(".aidememo/rex-sessions.json"))
}

pub(super) fn rex_binary() -> String {
    env_nonempty("AIDEMEMO_REX_BIN").unwrap_or_else(|| "rex".into())
}

pub(super) fn is_rex_disabled() -> bool {
    ["AIDEMEMO_NO_REX", "AIDEMEMO_REX_DISABLE"]
        .into_iter()
        .any(|name| {
            env_nonempty(name).is_some_and(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
        })
}
