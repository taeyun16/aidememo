use aidememo_core::AideMemo;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use super::{
    ToolCallResult, arg_bool, arg_str, arg_usize, json_pretty_result, json_result, mcp_source_id,
};
use crate::cmd::{artifacts, sharing::collect_sharing_status};

/// Map a lint code to an actionable hint the agent can carry out
/// without further deliberation.
pub(super) fn lint_action_hint(code: &str) -> &'static str {
    match code {
        "orphan" => {
            "No relations point to or from this entity. Either link it to a related one (`aidememo relation add`) or delete it via the CLI if it's irrelevant."
        }
        "duplicate" => {
            "Two facts have near-identical content. Read both via aidememo_fact_get; if they say the same thing, retire the older one with aidememo_fact_supersede."
        }
        "conflict" => {
            "Atomic fact types (decision / pattern / convention) are mutually exclusive per entity. Pick the survivor and run aidememo_fact_supersede on the others — the timeline is preserved."
        }
        "stale" => {
            "Fact hasn't been touched in a while. Verify it's still accurate. If reality changed, run aidememo_fact_supersede with an updated version."
        }
        "malformed_entity" => {
            "Entity record is incomplete or broken. Read it with aidememo_entity_get and repair via aidememo_entity_describe + fact_update."
        }
        _ => "See the message field for details.",
    }
}

pub(super) fn lint_summary_by_code(issues: &[aidememo_core::LintIssue]) -> Vec<Value> {
    let mut codes: BTreeMap<&str, usize> = BTreeMap::new();
    for issue in issues {
        *codes.entry(issue.code.as_str()).or_insert(0) += 1;
    }
    codes
        .into_iter()
        .map(|(code, count)| json!({ "code": code, "count": count, "action": lint_action_hint(code) }))
        .collect()
}

fn reject_source_scoped_global_tool(args: &Value, tool: &str) -> Result<(), String> {
    if mcp_source_id(args).is_some() {
        return Err(aidememo_core::AideMemoError::InvalidInput(format!(
            "{tool} reports global store metadata and is unavailable to a source-scoped MCP identity"
        ))
        .to_string());
    }
    Ok(())
}

pub(super) fn tool_overview(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    reject_source_scoped_global_tool(args, "aidememo_overview")?;
    let mut opts = aidememo_core::OverviewOpts::default();
    if let Some(n) = args.get("top_n").and_then(|v| v.as_u64()) {
        opts.top_n_entities = n as usize;
    }
    if let Some(d) = args.get("recent_days").and_then(|v| v.as_u64()) {
        opts.recent_days = d;
    }
    let result = wiki.overview(opts).map_err(|e| e.to_string())?;

    let entity_types: Vec<Value> = result
        .entity_types
        .iter()
        .map(|b| {
            let top: Vec<Value> = b
                .top_examples
                .iter()
                .map(|e| json!({"name": e.name, "facts": e.fact_count}))
                .collect();
            json!({ "type": b.entity_type.to_string(), "count": b.count, "top": top })
        })
        .collect();
    let fact_types: Vec<Value> = result
        .fact_types
        .iter()
        .map(|b| json!({"type": b.fact_type.to_string(), "count": b.count}))
        .collect();
    let top_entities: Vec<Value> = result
        .top_entities
        .iter()
        .map(
            |e| json!({ "name": e.name, "type": e.entity_type.to_string(), "facts": e.fact_count }),
        )
        .collect();
    json_result(&json!({
        "stats": {
            "entities": result.stats.entity_count,
            "facts": result.stats.fact_count,
            "relations": result.stats.relation_count,
        },
        "entity_types": entity_types,
        "fact_types": fact_types,
        "top_entities": top_entities,
        "orphans": result.orphan_entity_count,
        "recent_facts": result.recent_fact_count,
        "current_facts": result.current_fact_count,
        "pinned_facts": result.pinned_fact_count,
    }))
}

pub(super) fn tool_doctor(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    reject_source_scoped_global_tool(args, "aidememo_doctor")?;
    let issues = wiki.lint().map_err(|e| e.to_string())?;
    let stats = wiki.stats().map_err(|e| e.to_string())?;
    let sharing = collect_sharing_status(
        wiki.store_path(),
        wiki.store_backend(),
        wiki.lock_retry_ms(),
    );
    let by_code = lint_summary_by_code(&issues);
    json_pretty_result(&json!({
        "ok": issues.is_empty(),
        "stats": stats,
        "issue_count": issues.len(),
        "by_code": by_code,
        "sharing": sharing,
        "issues": issues,
    }))
}

pub(super) fn tool_profile_export(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let limit = arg_usize(args, "limit", 80);
    let source_id = mcp_source_id(args);
    let include_sessions = arg_bool(args, "include_sessions", false);

    let artifact = artifacts::project_profile(wiki, limit, source_id.clone(), include_sessions)
        .map_err(|e| e.to_string())?;
    json_result(&json!({
        "artifact": "project_profile",
        "source_id": source_id,
        "fact_count": artifact.fact_count,
        "entity_count": artifact.entity_count,
        "bytes": artifact.body.len(),
        "content": artifact.body,
    }))
}

fn analytics_stats_json(stats: &aidememo_core::AnalyticsStats) -> Value {
    json!({
        "engine": stats.engine,
        "entity_count": stats.entity_count,
        "fact_count": stats.fact_count,
        "current_fact_count": stats.current_fact_count,
        "relation_count": stats.relation_count,
        "total_size_bytes": stats.total_size_bytes,
    })
}

pub(super) fn tool_analytics_rebuild(
    args: &Value,
    wiki: &AideMemo,
) -> Result<ToolCallResult, String> {
    reject_source_scoped_global_tool(args, "aidememo_analytics_rebuild")?;
    let stats = wiki
        .analytics_rebuild()
        .map_err(|e| format!("analytics rebuild failed: {e}"))?;
    json_pretty_result(&analytics_stats_json(&stats))
}

pub(super) fn tool_analytics_stats(
    args: &Value,
    wiki: &AideMemo,
) -> Result<ToolCallResult, String> {
    reject_source_scoped_global_tool(args, "aidememo_analytics_stats")?;
    let stats = wiki
        .analytics_stats()
        .map_err(|e| format!("analytics stats failed: {e}"))?;
    json_pretty_result(&analytics_stats_json(&stats))
}

pub(super) fn tool_analytics_query(
    args: &Value,
    wiki: &AideMemo,
) -> Result<ToolCallResult, String> {
    reject_source_scoped_global_tool(args, "aidememo_analytics_query")?;
    let sql = arg_str(args, "sql").ok_or("sql required")?;
    let limit = arg_usize(args, "limit", 200);
    let result = wiki
        .query_sql(sql, limit)
        .map_err(|e| format!("analytics query failed: {e}"))?;
    json_pretty_result(&json!({
        "sql": sql,
        "columns": result.columns,
        "rows": result.rows,
        "row_count": result.row_count,
        "truncated": result.truncated,
    }))
}
