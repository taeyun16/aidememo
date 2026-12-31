//! `aidememo rex session-start` context emission and hook probe helpers.

use super::topology::{ResolvedRexScope, is_rex_disabled, resolve_rex_scope, rex_home_dir};
use crate::cmd::{handoff, single_line_preview};
use crate::rex_tty::{clean_opt, env_nonempty};
use crate::to_pretty_json;
use aidememo_core::{AideMemo, AideMemoError, Config, FactListOpts, FactType};
use serde::Serialize;
use std::path::{Path, PathBuf};

const SESSION_START_HOOK_MARKER: &str = "aidememo rex session-start";

#[derive(Debug, Clone, Serialize)]
struct PendingHandoffSummary {
    handoff_id: String,
    from_actor: String,
    to_actor: String,
    lane: String,
    focus: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_rex_session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_rex_tab: Option<String>,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub(super) struct RecentFactSummary {
    id: String,
    fact_type: String,
    preview: String,
    #[serde(default)]
    observed_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
struct SessionStartPayload {
    ok: bool,
    disabled: bool,
    in_rex_pane: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    store_path: String,
    scope: ResolvedRexScope,
    pending_handoffs: Vec<PendingHandoffSummary>,
    recent_facts: Vec<RecentFactSummary>,
    memory_cache_hit: bool,
}

/// Returns `(shared_skill_installed, claude_hook_installed, codex_hook_installed)`.
pub(super) fn hook_and_skill_status() -> (bool, bool, bool) {
    let Ok(home) = rex_home_dir() else {
        return (false, false, false);
    };
    let shared_skill = home.join(".agents/skills/aidememo/SKILL.md").exists();
    (
        shared_skill,
        file_has_hook(&claude_settings_path(&home)),
        file_has_hook(&codex_hooks_path(&home)),
    )
}

pub fn is_aidememo_hook_item(item: &serde_json::Value) -> bool {
    let top_cmd = item
        .get("command")
        .and_then(|v| v.as_str())
        .is_some_and(|c| c.contains(SESSION_START_HOOK_MARKER));
    let nested_cmd = item
        .get("hooks")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| {
            arr.iter().any(|h| {
                h.get("command")
                    .and_then(|v| v.as_str())
                    .is_some_and(|c| c.contains(SESSION_START_HOOK_MARKER))
            })
        });
    top_cmd || nested_cmd
}

fn file_has_hook(path: &Path) -> bool {
    let Ok(body) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&body) else {
        return false;
    };
    doc.pointer("/hooks/SessionStart")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| arr.iter().any(is_aidememo_hook_item))
}

pub fn claude_settings_path(home: &Path) -> PathBuf {
    env_nonempty("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"))
        .join("settings.json")
}

pub fn codex_hooks_path(home: &Path) -> PathBuf {
    env_nonempty("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"))
        .join("hooks.json")
}

/// Only conventional per-user profile names are safe to use as local routing hints.
/// Custom directories need an explicit alias. Never expose arbitrary path components.
pub(crate) fn profile_actor(agent: &str, settings: &Path) -> Option<String> {
    let dir = settings.parent()?;
    if dir.parent()? != rex_home_dir().ok()? {
        return None;
    }
    let name = dir.file_name()?.to_str()?.strip_prefix('.')?;
    let suffix = name.strip_prefix(agent)?;
    suffix
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| name.to_owned())
}

fn inbox_hint(agent: &str) -> Option<String> {
    let home = rex_home_dir().ok()?;
    let path = match agent {
        "codex" => codex_hooks_path(&home),
        "claude" => claude_settings_path(&home),
        _ => return clean_opt(Some(agent)),
    };
    profile_actor(agent, &path)
}

pub(super) fn run_session_start(
    store_path: &Path,
    config: &Config,
    agent: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    if is_rex_disabled() {
        return format_disabled_session_start(store_path, agent, json);
    }
    let in_rex_pane = env_nonempty("REX_BLOCK").is_some();
    if !in_rex_pane && !json {
        return Ok(String::new());
    }
    let mut scope = resolve_rex_scope(store_path, config);
    if let Some(source) = env_nonempty("AIDEMEMO_SOURCE_ID") {
        scope.write_source_id = aidememo_core::types::primary_write_source_id(Some(&source));
        scope.read_source_id =
            aidememo_core::types::join_source_scopes(Some(&source), std::iter::empty());
        scope.linked_sources.clear();
    }
    let actor_hint = env_nonempty("AIDEMEMO_ACTOR_ID")
        .or_else(|| env_nonempty("AIDEMEMO_INBOX_ACTOR"))
        .or_else(|| agent.as_deref().and_then(inbox_hint));
    let (pending_handoffs, recent_facts, memory_cache_hit) = if store_path.is_file() {
        collect_pane_context(
            store_path,
            config,
            &scope,
            actor_hint.as_deref(),
            agent.as_deref(),
        )
    } else {
        (Vec::new(), Vec::new(), false)
    };
    let payload = SessionStartPayload {
        ok: true,
        disabled: false,
        in_rex_pane,
        agent: clean_opt(agent.as_deref()),
        store_path: store_path.display().to_string(),
        scope,
        pending_handoffs,
        recent_facts,
        memory_cache_hit,
    };
    if json {
        return to_pretty_json(&payload, "rex session-start");
    }
    Ok(format_session_start_text(&payload))
}

fn format_disabled_session_start(
    store_path: &Path,
    agent: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    if !json {
        return Ok(String::new());
    }
    let payload = SessionStartPayload {
        ok: true,
        disabled: true,
        in_rex_pane: env_nonempty("REX_BLOCK").is_some(),
        agent: clean_opt(agent.as_deref()),
        store_path: store_path.display().to_string(),
        scope: ResolvedRexScope::default(),
        pending_handoffs: Vec::new(),
        recent_facts: Vec::new(),
        memory_cache_hit: false,
    };
    to_pretty_json(&payload, "rex session-start")
}

fn collect_pane_context(
    store_path: &Path,
    config: &Config,
    scope: &ResolvedRexScope,
    actor_hint: Option<&str>,
    agent: Option<&str>,
) -> (Vec<PendingHandoffSummary>, Vec<RecentFactSummary>, bool) {
    let cached = super::memory::cached(store_path, scope, agent);
    let mut cfg = config.clone();
    cfg.store.lock_retry_ms = cfg.store.lock_retry_ms.max(500);
    let Ok(wiki) = AideMemo::open(store_path, cfg) else {
        return (Vec::new(), Vec::new(), false);
    };
    let handoffs = collect_pane_handoffs(&wiki, scope, actor_hint);
    if let Some(facts) = cached {
        return (handoffs, facts, true);
    }
    (
        handoffs,
        collect_tab_facts(&wiki, scope).unwrap_or_default(),
        false,
    )
}

fn collect_pane_handoffs(
    wiki: &AideMemo,
    scope: &ResolvedRexScope,
    actor_hint: Option<&str>,
) -> Vec<PendingHandoffSummary> {
    let Ok(board) = handoff::board(wiki, None, None, None, 3_600_000, false, 64) else {
        return Vec::new();
    };
    board
        .assignments
        .into_iter()
        .filter(|item| handoff_matches_pane(&item.assignment, scope, actor_hint))
        .take(5)
        .map(|item| PendingHandoffSummary {
            handoff_id: item.assignment.handoff_id,
            from_actor: item.assignment.from_actor,
            to_actor: item.assignment.to_actor,
            lane: item.lane.to_string(),
            focus: single_line_preview(
                item.assignment.focus.as_deref().unwrap_or("(no focus)"),
                80,
                "...",
            ),
            target_rex_session: item.assignment.target_rex_session,
            target_rex_tab: item.assignment.target_rex_tab,
        })
        .collect()
}

fn handoff_matches_pane(
    record: &handoff::HandoffAssignment,
    scope: &ResolvedRexScope,
    actor_hint: Option<&str>,
) -> bool {
    let host_ok = match (record.target_host.as_deref(), scope.host_id.as_deref()) {
        (Some(th), Some(sh)) => th == sh || th == "local",
        (Some(th), None) => th == "local",
        _ => true,
    };
    if !host_ok {
        return false;
    }
    if let Some(target_tab) = clean_opt(record.target_rex_tab.as_deref()) {
        return scope.window_id.as_deref() == Some(target_tab.as_str())
            || scope.window_label.as_deref() == Some(target_tab.as_str());
    }
    if let Some(target_sess) = clean_opt(record.target_rex_session.as_deref())
        && scope.rex_session_id.as_deref() != Some(target_sess.as_str())
        && scope.rex_session_label.as_deref() != Some(target_sess.as_str())
    {
        return false;
    }
    let actor_matches = actor_hint.is_some_and(|a| record.to_actor == a);
    let source_matches = record.source_id.as_deref().is_some_and(|src| {
        scope.write_source_id.as_deref() == Some(src)
            || scope.linked_sources.iter().any(|l| l == src)
    });
    actor_matches || source_matches
}

pub(super) fn collect_tab_facts(
    wiki: &AideMemo,
    scope: &ResolvedRexScope,
) -> Result<Vec<RecentFactSummary>, AideMemoError> {
    let Some(source) = scope
        .read_source_id
        .clone()
        .or_else(|| scope.write_source_id.clone())
    else {
        return Ok(Vec::new());
    };
    let mut facts = wiki.fact_list(FactListOpts {
        source_id: Some(source),
        current_only: true,
        ..Default::default()
    })?;
    // fact_list returns oldest first. Rank the scoped set before truncating.
    let pinned = facts
        .iter()
        .filter(|f| f.pinned)
        .max_by_key(|f| f.last_accessed_at)
        .cloned();
    facts.retain(|f| !f.pinned);
    facts.sort_by_key(|f| {
        let high_signal = matches!(
            f.fact_type,
            FactType::Decision
                | FactType::Lesson
                | FactType::Error
                | FactType::Convention
                | FactType::Pattern
                | FactType::Preference
        );
        std::cmp::Reverse((high_signal, f.observed_at.unwrap_or(f.created_at)))
    });
    Ok(pinned
        .into_iter()
        .chain(facts)
        .take(3)
        .map(|f| RecentFactSummary {
            id: f.id.to_string(),
            fact_type: f.fact_type.to_string(),
            preview: single_line_preview(&f.content, 90, "..."),
            observed_at: Some(f.observed_at.unwrap_or(f.created_at)),
        })
        .collect())
}

fn format_session_start_text(payload: &SessionStartPayload) -> String {
    let s = &payload.scope;
    let sess = s
        .rex_session_label
        .as_deref()
        .or(s.rex_session_id.as_deref())
        .unwrap_or("-");
    let tab = s
        .window_label
        .as_deref()
        .or(s.window_id.as_deref())
        .unwrap_or("-");
    let src = s.write_source_id.as_deref().unwrap_or("-");
    let mut lines = vec![
        "AideMemo Rex context is active for this pane (auto-scoped by $REX_BLOCK):".to_string(),
        format!(
            "  store={}  session={sess}  tab={tab}  source={src}  linked=[{}]",
            payload.store_path,
            s.linked_sources.join(",")
        ),
    ];
    if !payload.pending_handoffs.is_empty() {
        lines.push(format!(
            "  pending_handoffs ({}):",
            payload.pending_handoffs.len()
        ));
        for h in &payload.pending_handoffs {
            lines.push(format!(
                "    - {} [{}] to={} from={}: {}",
                h.handoff_id, h.lane, h.to_actor, h.from_actor, h.focus
            ));
        }
    }
    if !payload.recent_facts.is_empty() {
        lines.push("  recent_tab_memory:".to_string());
        for f in &payload.recent_facts {
            let date = f
                .observed_at
                .and_then(|ms| i64::try_from(ms).ok())
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|t| format!(" ({} UTC)", t.format("%Y-%m-%d")))
                .unwrap_or_default();
            lines.push(format!(
                "    - [{}] {}{date}: {}",
                f.fact_type, f.id, f.preview
            ));
        }
    }
    lines.push(
        "For prior decisions use `aidememo_context` (topic, text, limit 3, max_chars 1200) and verify against current code. For assignments use `aidememo_handoff_inbox`."
            .to_string(),
    );
    if s.write_source_id.is_some() {
        lines.push("For a new, verified, reusable project finding, queue at most one `aidememo_memory_suggest` (or `aidememo rex memory suggest`) with evidence for review. Skip routine updates, private data and duplicates.".into());
    }
    lines.join("\n")
}
