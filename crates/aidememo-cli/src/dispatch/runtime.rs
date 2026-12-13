//! Shared runtime helpers for CLI command dispatch.

use aidememo_core::{AideMemo, AideMemoError, Config, EntitySort, EntityType, FactId};
use std::path::Path;

pub(super) use crate::to_pretty_json as to_json;

pub(super) fn with_wiki<F>(path: &Path, config: Config, f: F) -> Result<String, AideMemoError>
where
    F: FnOnce(AideMemo) -> Result<String, AideMemoError>,
{
    f(AideMemo::open(path, config)?)
}

pub(super) fn with_wiki_mut<F>(path: &Path, config: Config, f: F) -> Result<String, AideMemoError>
where
    F: FnOnce(&mut AideMemo) -> Result<String, AideMemoError>,
{
    let mut wiki = AideMemo::open(path, config)?;
    f(&mut wiki)
}

fn is_remote_write_tool(tool: &str) -> bool {
    matches!(
        tool,
        "aidememo_fact_add"
            | "aidememo_fact_add_many"
            | "aidememo_fact_edit"
            | "aidememo_fact_pin"
            | "aidememo_fact_supersede"
            | "aidememo_fact_archive"
            | "aidememo_fact_delete"
            | "aidememo_workflow_start"
            | "aidememo_handoff"
            | "aidememo_extract"
            | "aidememo_entity_describe"
            | "aidememo_feedback"
            | "aidememo_analytics_rebuild"
    )
}

pub(super) fn try_daemon_tool(
    path: &Path,
    config: &Config,
    tool: &str,
    args: serde_json::Value,
) -> Option<Result<String, AideMemoError>> {
    let primary = if crate::cmd::rex::cluster::is_session_fact(tool, &args) {
        match crate::cmd::rex::cluster::session_primary(config, false) {
            Ok(url) => url,
            Err(err) => return Some(Err(err)),
        }
    } else {
        crate::cmd::rex::active_primary_endpoint(config)
    };
    if let Some(primary_url) = primary {
        tracing::debug!(primary = %primary_url, tool, "routing CLI tool via Rex Primary");
        match crate::call_primary_tool(&primary_url, tool, args.clone()) {
            Ok(output) => return Some(Ok(output)),
            Err(err) => {
                if is_remote_write_tool(tool) || matches!(err, AideMemoError::InvalidInput(_)) {
                    return Some(Err(err));
                }
                tracing::warn!(
                    primary = %primary_url,
                    tool,
                    error = %err,
                    "Rex Primary unreachable or failed; falling back to local store"
                );
            }
        }
    }
    let via = crate::cmd::daemon::registered_endpoint(path, &config.store.backend)?;
    tracing::debug!(via = %via, tool, "auto-discovered daemon");
    Some(crate::call_daemon_tool(&via, tool, args))
}

pub(super) fn resolve_cli_source_id(
    explicit: Option<&str>,
    write: bool,
    store_path: &Path,
    config: &Config,
) -> Option<String> {
    let is_unscoped = |s: &str| s == "*" || s.eq_ignore_ascii_case("global");
    if let Some(val) = clean_value(explicit) {
        return (!is_unscoped(&val)).then_some(val);
    }
    if let Some(val) = env_value("AIDEMEMO_SOURCE_ID") {
        return (!is_unscoped(&val)).then_some(val);
    }
    let scope = crate::cmd::rex::resolve_rex_scope(store_path, config);
    if write {
        scope.write_source_id
    } else {
        scope.read_source_id
    }
}

pub(super) fn set_opt_strs(obj: &mut serde_json::Value, pairs: &[(&str, Option<&str>)]) {
    for &(k, v) in pairs {
        if let Some(s) = v {
            obj[k] = serde_json::Value::String(s.to_string());
        }
    }
}

pub(super) fn fmt(json: bool) -> crate::output::Format {
    if json {
        crate::output::Format::Json
    } else {
        crate::output::Format::Table
    }
}

pub(super) fn default_actor_id() -> Option<String> {
    env_value("AIDEMEMO_ACTOR_ID")
}

pub(super) fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(super) fn clean_value(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub(super) fn parse_fact_id_str(s: &str) -> Result<FactId, AideMemoError> {
    aidememo_core::ulid::Ulid::from_string(s)
        .map(FactId)
        .map_err(|_| AideMemoError::InvalidInput(format!("Invalid fact ID: {s}")))
}

pub(super) fn parse_entity_type(s: Option<String>) -> Option<EntityType> {
    s.map(|t| EntityType::parse(&t))
}

pub(super) fn parse_csv_list(s: Option<Vec<String>>) -> Option<Vec<String>> {
    s.map(|items| {
        items
            .into_iter()
            .flat_map(|t| {
                t.split(',')
                    .map(|s| s.trim().to_string())
                    .collect::<Vec<_>>()
            })
            .collect()
    })
}

pub(super) fn split_csv_flags(values: Option<&Vec<String>>) -> Vec<String> {
    values
        .map(|v| {
            v.iter()
                .flat_map(|raw| raw.split(',').map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn parse_entity_sort(s: Option<String>) -> EntitySort {
    match s.as_deref() {
        Some("name") => EntitySort::Name,
        Some("fact-count") | Some("facts") => EntitySort::FactCount,
        _ => EntitySort::UpdatedAt,
    }
}

pub(super) fn resolve_until(until: Option<&str>) -> Result<Option<u64>, AideMemoError> {
    until.map(crate::parse_iso_to_epoch_ms).transpose()
}

pub(super) fn read_stdin_string() -> Result<String, AideMemoError> {
    use std::io::Read;
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| AideMemoError::Internal(format!("stdin read: {e}")))?;
    Ok(buf)
}
