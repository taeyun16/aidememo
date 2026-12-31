//! Shared MCP tool definitions and JSON-RPC dispatch.
//!
//! Used by both the stdio transport (`aidememo mcp`) and the HTTP+SSE transport
//! (`aidememo mcp-serve`). Speaks MCP JSON-RPC 2.0.

mod aggregate;
mod context;
pub(crate) mod fact_write;
pub(crate) mod memory;
mod ops;
pub(crate) mod query;
mod schemas;
pub(crate) mod workflow;

use aidememo_core::AideMemo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use schemas::list_tools;

pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const SERVER_NAME: &str = "aidememo";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------------------
// JSON-RPC types
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    #[serde(default, rename = "jsonrpc")]
    _jsonrpc: String,
    #[serde(default)]
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcResponse {
    pub fn success(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn error(id: Value, code: i32, message: &str) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// Tool schema types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

#[derive(Debug, Serialize)]
pub struct ToolListResult {
    pub tools: Vec<Tool>,
}

#[derive(Debug, Deserialize)]
pub struct ToolCallArgs {
    pub name: String,
    #[serde(default)]
    pub arguments: Option<Value>,
}

#[derive(Debug, Serialize)]
pub struct ToolCallResult {
    pub content: Vec<ContentBlock>,
    #[serde(rename = "isError", skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

#[derive(Debug, Serialize, Default)]
pub struct ContentBlock {
    #[serde(rename = "type")]
    pub block_type: String,
    pub text: Option<String>,
}

impl ContentBlock {
    pub fn text(s: impl Into<String>) -> Self {
        Self {
            block_type: "text".into(),
            text: Some(s.into()),
        }
    }
}

// ---------------------------------------------------------------------------
// Shared argument, response, time, and identity helpers
// ---------------------------------------------------------------------------

pub(super) fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(|v| v.as_str())
}

pub(super) fn arg_trimmed_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    arg_str(args, key).map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn arg_bool(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

pub(super) fn arg_usize(args: &Value, key: &str, default: usize) -> usize {
    args.get(key)
        .and_then(|v| v.as_u64())
        .unwrap_or(default as u64) as usize
}

pub(super) fn arg_u64(args: &Value, key: &str, default: u64) -> u64 {
    args.get(key).and_then(|v| v.as_u64()).unwrap_or(default)
}

pub(super) fn arg_string_list(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn text_result(text: impl Into<String>) -> ToolCallResult {
    ToolCallResult {
        content: vec![ContentBlock::text(text)],
        is_error: None,
    }
}

pub(super) fn json_result(payload: &Value) -> Result<ToolCallResult, String> {
    serde_json::to_string(payload)
        .map(text_result)
        .map_err(|e| e.to_string())
}

pub(super) fn json_pretty_result(payload: &Value) -> Result<ToolCallResult, String> {
    serde_json::to_string_pretty(payload)
        .map(text_result)
        .map_err(|e| e.to_string())
}

pub(crate) fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) fn truncate_in_place(s: &mut String, n: usize) {
    if s.chars().count() <= n {
        return;
    }
    let byte_idx = s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len());
    s.truncate(byte_idx);
    s.push('…');
}

pub(super) fn short_id_suffix(id: &str) -> String {
    id.chars()
        .rev()
        .take(6)
        .collect::<String>()
        .chars()
        .rev()
        .collect()
}

pub(super) fn trim_markdown_to_budget(out: &mut String, budget: Option<usize>) {
    let Some(limit) = budget else { return };
    if out.chars().count() <= limit {
        return;
    }
    // max_chars counts Unicode scalar values, not UTF-8 bytes. Bound even
    // a single overlong first line and budgets smaller than the marker.
    const MARKER: &str = "\n… (truncated)\n";
    let marker = if limit > MARKER.chars().count() * 2 {
        MARKER
    } else {
        "…"
    };
    let keep = limit.saturating_sub(marker.chars().count());
    if let Some((end, _)) = out.char_indices().nth(keep) {
        out.truncate(end);
    }
    if let Some(pos) = out.rfind('\n')
        && out[..pos].chars().count() >= keep / 2
    {
        out.truncate(pos);
    }
    if limit > 0 {
        out.push_str(marker);
    }
}

pub(super) fn parse_fact_id(s: &str) -> Result<aidememo_core::FactId, String> {
    aidememo_core::ulid::Ulid::from_string(s)
        .map(aidememo_core::FactId)
        .map_err(|_| format!("invalid fact ID: {s}"))
}

pub(super) fn parse_time_arg(arg: Option<&Value>, as_of_mode: bool) -> Result<Option<u64>, String> {
    let Some(v) = arg else { return Ok(None) };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(n) = v.as_u64() {
        return Ok(Some(n));
    }
    let s = v
        .as_str()
        .ok_or("time argument must be a number or string")?;
    if let Ok(ms) = crate::parse_iso_to_epoch_ms(s) {
        return Ok(Some(ms));
    }
    if !as_of_mode && let Ok(window_ms) = crate::parse_duration_to_ms(s) {
        return Ok(Some(now_epoch_ms().saturating_sub(window_ms)));
    }
    Err(format!("unrecognised time argument: {s:?}"))
}

fn is_unscoped_source_sentinel(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed == "*" || trimmed.eq_ignore_ascii_case("global")
}

fn trimmed_nonempty_value(value: Option<&Value>) -> Option<String> {
    value
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn trimmed_nonempty_opt(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(super) fn source_id_from_value(value: Option<&Value>) -> Option<String> {
    trimmed_nonempty_value(value).filter(|s| !is_unscoped_source_sentinel(s))
}

pub(super) fn normalise_source_id(source_id: Option<String>) -> Option<String> {
    trimmed_nonempty_opt(source_id).filter(|s| !is_unscoped_source_sentinel(s))
}

pub(super) fn mcp_source_id(args: &Value) -> Option<String> {
    if args
        .get("source_id")
        .and_then(|v| v.as_str())
        .is_some_and(is_unscoped_source_sentinel)
    {
        return None;
    }
    source_id_from_value(args.get("source_id"))
        .or_else(|| normalise_source_id(std::env::var("AIDEMEMO_SOURCE_ID").ok()))
}

pub(super) fn mcp_actor_id(args: &Value) -> Option<String> {
    trimmed_nonempty_value(args.get("actor_id"))
        .or_else(|| trimmed_nonempty_opt(std::env::var("AIDEMEMO_ACTOR_ID").ok()))
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

fn classify_error(msg: &str) -> &'static str {
    let lower = msg.to_lowercase();
    if lower.starts_with("unknown tool:") || lower.starts_with("unknown mode:") {
        return "unknown_tool";
    }
    if lower.contains(" required")
        || lower.contains("missing field")
        || lower.contains("invalid params")
        || lower.starts_with("invalid ")
        || lower.contains("must be ")
    {
        return "invalid_input";
    }
    if lower.contains("not found") || lower.contains("does not exist") || lower.contains("no such")
    {
        return "not_found";
    }
    if lower.contains("already exists")
        || lower.contains("conflict")
        || lower.contains("superseded")
        || lower.contains("duplicate")
    {
        return "conflict";
    }
    "internal"
}

fn format_tool_error(tool: &str, msg: &str) -> String {
    json!({ "error_kind": classify_error(msg), "tool": tool, "message": msg }).to_string()
}

fn call_tool(name: &str, args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    match name {
        "aidememo_search" => query::tool_search(args, wiki),
        "aidememo_feedback" => memory::tool_feedback(args, wiki),
        "aidememo_extract" => memory::tool_extract(args, wiki),
        "aidememo_pinned_context" => memory::tool_pinned_context(args, wiki),
        "aidememo_fact_pin" => memory::tool_fact_pin(args, wiki),
        "aidememo_session_start" => workflow::tool_session_start(args, wiki),
        "aidememo_entity_get" => memory::tool_entity_get(args, wiki),
        "aidememo_entity_list" => memory::tool_entity_list(args, wiki),
        "aidememo_fact_get" => memory::tool_fact_get(args, wiki),
        "aidememo_fact_list" => memory::tool_fact_list(args, wiki),
        "aidememo_path" => query::tool_path(args, wiki),
        "aidememo_traverse" => query::tool_traverse(args, wiki),
        "aidememo_doctor" => ops::tool_doctor(args, wiki),
        "aidememo_overview" => ops::tool_overview(args, wiki),
        "aidememo_recent" => query::tool_recent(args, wiki),
        "aidememo_query" => query::tool_query(args, wiki),
        "aidememo_context" => context::tool_context(args, wiki),
        "aidememo_workflow_start" => workflow::tool_workflow_start(args, wiki),
        "aidememo_session_canvas" => workflow::tool_session_canvas(args, wiki),
        "aidememo_handoff" => workflow::tool_agent_handoff(args, wiki),
        "aidememo_handoff_inbox" => workflow::tool_handoff_inbox(args, wiki),
        "aidememo_profile_export" => ops::tool_profile_export(args, wiki),
        "aidememo_entity_describe" => memory::tool_entity_describe(args, wiki),
        "aidememo_fact_add" => fact_write::tool_fact_add(args, wiki),
        "aidememo_fact_add_many" => fact_write::tool_fact_add_many(args, wiki),
        "aidememo_fact_supersede" => fact_write::tool_fact_supersede(args, wiki),
        "aidememo_fact_archive" => fact_write::tool_fact_archive(args, wiki),
        "aidememo_fact_edit" => fact_write::tool_fact_edit(args, wiki),
        "aidememo_aggregate" => aggregate::tool_aggregate(args, wiki),
        "aidememo_analytics_rebuild" => ops::tool_analytics_rebuild(args, wiki),
        "aidememo_analytics_stats" => ops::tool_analytics_stats(args, wiki),
        "aidememo_analytics_query" => ops::tool_analytics_query(args, wiki),
        _ => Err(format!("Unknown tool: {}", name)),
    }
}

/// Dispatch a single JSON-RPC request to a response.
///
/// Returns `None` for notifications (which have no response).
pub fn dispatch(req: JsonRpcRequest, wiki: &AideMemo) -> Option<JsonRpcResponse> {
    if req.id.is_null() && req.method.starts_with("notifications/") {
        return None;
    }

    let id = req.id.clone();

    match req.method.as_str() {
        "initialize" => Some(JsonRpcResponse::success(
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION}
            }),
        )),
        "ping" => Some(JsonRpcResponse::success(id, json!({}))),
        "tools/list" => Some(JsonRpcResponse::success(
            id,
            serde_json::to_value(ToolListResult {
                tools: list_tools().to_vec(),
            })
            .unwrap_or_else(|_| json!({"tools": []})),
        )),
        "tools/call" => {
            let args: ToolCallArgs = match serde_json::from_value(req.params.unwrap_or_default()) {
                Ok(a) => a,
                Err(e) => {
                    return Some(JsonRpcResponse::error(
                        id,
                        -32602,
                        &format!("Invalid params: {}", e),
                    ));
                }
            };
            let arg_value = args.arguments.unwrap_or(Value::Null);
            match call_tool(&args.name, &arg_value, wiki) {
                Ok(r) => Some(JsonRpcResponse::success(
                    id,
                    serde_json::to_value(r).unwrap_or_else(|_| json!({"content": []})),
                )),
                Err(e) => Some(JsonRpcResponse::success(
                    id,
                    serde_json::to_value(ToolCallResult {
                        content: vec![ContentBlock::text(format_tool_error(&args.name, &e))],
                        is_error: Some(true),
                    })
                    .unwrap_or_else(|_| json!({})),
                )),
            }
        }
        _ => Some(JsonRpcResponse::error(
            id,
            -32601,
            &format!("Method not found: {}", req.method),
        )),
    }
}
