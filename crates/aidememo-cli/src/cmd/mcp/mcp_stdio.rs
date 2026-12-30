//! `aidememo mcp` — MCP server over stdio (newline-delimited JSON-RPC 2.0).
//!
//! This is the transport used by local agents that spawn the server as a
//! subprocess: Claude Code (`claude mcp add aidememo -- aidememo --backend libsqlite mcp`),
//! OpenAI Codex CLI (`[mcp_servers.aidememo] command = "aidememo"
//! args = ["--backend", "libsqlite", "mcp"]`), and any other client that follows the MCP
//! stdio convention.
//!
//! Protocol:
//! - Each request is one JSON object on a single line read from stdin.
//! - Each response is one JSON object on a single line written to stdout.
//! - Logs and diagnostics go to stderr (never stdout — that channel is
//!   reserved for protocol traffic).

use std::path::{Path, PathBuf};
use std::time::Duration;

use bpaf::*;
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::cmd::mcp_tools::{JsonRpcRequest, JsonRpcResponse, dispatch};
use crate::{AideMemo, Config, cmd::Command};

#[derive(Debug, Clone, Bpaf)]
pub struct McpStdioSub {
    /// Manage this store's Unix socket server (enable, disable, status, start, stop, restart)
    #[bpaf(long("shared"), argument("ACTION"))]
    pub shared: Option<String>,
    /// Path to wiki root (uses store path if omitted)
    #[bpaf(positional("WIKI_ROOT"))]
    pub wiki_root: Option<PathBuf>,
}

pub fn mcp_command() -> impl Parser<Command> {
    mcp_stdio_sub()
        .map(Command::Mcp)
        .to_options()
        .command("mcp")
        .help("Start MCP server over stdio (for Claude Code / Codex CLI)")
}

fn is_unscoped_sentinel(val: Option<&Value>) -> bool {
    val.and_then(Value::as_str).is_some_and(|s| {
        let t = s.trim();
        t == "*" || t.eq_ignore_ascii_case("global")
    })
}

fn is_missing_or_blank(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        _ => false,
    }
}

fn is_write_tool(name: &str) -> bool {
    matches!(
        name,
        "aidememo_fact_add"
            | "aidememo_fact_add_many"
            | "aidememo_workflow_start"
            | "aidememo_handoff"
            | "aidememo_fact_edit"
            | "aidememo_fact_pin"
            | "aidememo_fact_supersede"
            | "aidememo_fact_archive"
            | "aidememo_extract"
            | "aidememo_entity_describe"
            | "aidememo_feedback"
    )
}

fn is_read_tool(name: &str) -> bool {
    matches!(
        name,
        "aidememo_search"
            | "aidememo_query"
            | "aidememo_context"
            | "aidememo_recent"
            | "aidememo_fact_list"
            | "aidememo_fact_get"
            | "aidememo_entity_get"
            | "aidememo_entity_list"
            | "aidememo_path"
            | "aidememo_traverse"
            | "aidememo_pinned_context"
            | "aidememo_session_start"
            | "aidememo_session_canvas"
            | "aidememo_aggregate"
    )
}

fn inject_rex_tool_defaults(req_val: &mut Value, store_path: &Path, config: &Config) {
    let Some(params) = req_val.get_mut("params").and_then(Value::as_object_mut) else {
        return;
    };
    let Some(tool_name) = params
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return;
    };
    if params.get("arguments").is_none_or(Value::is_null) {
        params.insert("arguments".into(), Value::Object(Map::new()));
    }
    let Some(arguments) = params.get_mut("arguments").and_then(Value::as_object_mut) else {
        return;
    };

    let rex_scope = crate::cmd::rex::resolve_rex_scope(store_path, config);
    if is_unscoped_sentinel(arguments.get("source_id")) {
        arguments.remove("source_id");
    } else if is_missing_or_blank(arguments.get("source_id")) {
        let env_source = crate::rex_tty::env_nonempty("AIDEMEMO_SOURCE_ID");
        let scoped = env_source.as_deref().or_else(|| {
            if is_write_tool(&tool_name) {
                rex_scope.write_source_id.as_deref()
            } else if is_read_tool(&tool_name) {
                rex_scope.read_source_id.as_deref()
            } else {
                None
            }
        });
        if let Some(sid) = scoped {
            arguments.insert("source_id".into(), Value::String(sid.to_string()));
        }
    }

    if tool_name == "aidememo_fact_add_many"
        && let Some(items) = arguments.get_mut("items").and_then(Value::as_array_mut)
    {
        for item in items.iter_mut() {
            if let Some(obj) = item.as_object_mut()
                && is_unscoped_sentinel(obj.get("source_id"))
            {
                obj.remove("source_id");
            }
        }
    }

    let fact_write = matches!(
        tool_name.as_str(),
        "aidememo_fact_add" | "aidememo_fact_add_many"
    );
    let actor_field = match tool_name.as_str() {
        "aidememo_handoff" => Some("from_actor"),
        "aidememo_handoff_inbox"
        | "aidememo_fact_add"
        | "aidememo_fact_add_many"
        | "aidememo_workflow_start" => Some("actor_id"),
        _ => None,
    };
    if let Some(field) = actor_field
        && is_missing_or_blank(arguments.get(field))
        && let Some(actor) = crate::rex_tty::env_nonempty("AIDEMEMO_ACTOR_ID")
    {
        arguments.insert(field.into(), Value::String(actor));
    }
    // An installer hint is only for local, scoped mailbox reads. It must never
    // authorize transitions, stamp facts, or be forwarded to a remote Primary.
    if tool_name == "aidememo_handoff_inbox"
        && config.rex.role == "local"
        && crate::rex_tty::env_nonempty("AIDEMEMO_PRIMARY_URL").is_none()
        && rex_scope.window_id.is_some()
        && let Some(source) = rex_scope.read_source_id
        && matches!(
            arguments.get("action").and_then(Value::as_str),
            None | Some("list" | "outbox")
        )
        && is_missing_or_blank(arguments.get("actor_id"))
        && let Some(actor) = crate::rex_tty::env_nonempty("AIDEMEMO_INBOX_ACTOR")
    {
        if is_missing_or_blank(arguments.get("source_id")) {
            arguments.insert("source_id".into(), Value::String(source));
        }
        arguments.insert("actor_id".into(), Value::String(actor));
    }
    if (fact_write
        || (tool_name == "aidememo_handoff" && is_missing_or_blank(arguments.get("session"))))
        && is_missing_or_blank(arguments.get("session_id"))
        && let Some(sess_id) =
            crate::rex_tty::env_nonempty("AIDEMEMO_SESSION_ID").or(rex_scope.session_id)
    {
        arguments.insert("session_id".into(), Value::String(sess_id));
    }
}

fn is_mutating_mcp_call(req_val: &Value) -> bool {
    let Some(tool_name) = req_val.pointer("/params/name").and_then(Value::as_str) else {
        return false;
    };
    if tool_name == "aidememo_handoff" {
        let dispatch = req_val
            .pointer("/params/arguments/dispatch")
            .and_then(Value::as_bool)
            == Some(true);
        let auto_session = req_val
            .pointer("/params/arguments/auto_session")
            .and_then(Value::as_bool)
            == Some(true);
        return dispatch || auto_session;
    }
    if tool_name == "aidememo_handoff_inbox" {
        return matches!(
            req_val
                .pointer("/params/arguments/action")
                .and_then(Value::as_str),
            Some("accept" | "complete" | "return" | "heartbeat")
        );
    }
    is_write_tool(tool_name) || tool_name == "aidememo_analytics_rebuild"
}

fn handle_jsonrpc_line(
    line: &str,
    store_path: &Path,
    config: &Config,
    wiki: &mut Option<AideMemo>,
    #[cfg(unix)] endpoint: Option<&super::shared::Endpoint>,
) -> Option<Value> {
    let mut req_val: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return serde_json::to_value(JsonRpcResponse::error(
                Value::Null,
                -32700,
                &format!("Parse error: {e}"),
            ))
            .ok();
        }
    };

    let is_notification = req_val.get("id").is_none_or(Value::is_null)
        && req_val
            .get("method")
            .and_then(Value::as_str)
            .is_some_and(|m| m.starts_with("notifications/"));
    if is_notification {
        return None;
    }

    if req_val.get("method").and_then(Value::as_str) == Some("tools/call") {
        inject_rex_tool_defaults(&mut req_val, store_path, config);
        let tool = req_val
            .pointer("/params/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let is_local_topology_query = tool == "aidememo_handoff_inbox"
            && matches!(
                req_val
                    .pointer("/params/arguments/action")
                    .and_then(Value::as_str),
                Some("topology" | "hosts")
            );
        let handoff_write = matches!(tool, "aidememo_handoff" | "aidememo_handoff_inbox")
            && is_mutating_mcp_call(&req_val);
        let session_fact =
            crate::cmd::rex::cluster::is_session_fact(tool, &req_val["params"]["arguments"]);
        let primary = if is_local_topology_query {
            None
        } else if handoff_write || session_fact {
            match crate::cmd::rex::cluster::session_primary(config, false) {
                Ok(url) => url,
                Err(err) => {
                    return serde_json::to_value(JsonRpcResponse::error(
                        req_val.get("id").cloned().unwrap_or(Value::Null),
                        -32000,
                        &err.to_string(),
                    ))
                    .ok();
                }
            }
        } else {
            crate::cmd::rex::active_primary_endpoint(config)
        };
        if let Some(primary_url) = primary {
            let token = crate::cmd::rex::cluster::resolve_token_for_url(&primary_url);
            match crate::forward_mcp_jsonrpc(&primary_url, &req_val, token) {
                Ok(resp_val) => return Some(resp_val),
                Err(err) => {
                    if is_mutating_mcp_call(&req_val) {
                        let id = req_val.get("id").cloned().unwrap_or(Value::Null);
                        return serde_json::to_value(JsonRpcResponse::error(
                            id,
                            -32000,
                            &format!(
                                "Primary MCP write failed or outcome uncertain (not re-executed locally): {err}"
                            ),
                        ))
                        .ok();
                    }
                    tracing::warn!(
                        primary = %primary_url,
                        error = %err,
                        "Primary MCP proxy failed; falling through to local store"
                    );
                }
            }
        }
    }

    // The proxy owns Rex context, the caller's working directory and API credentials.
    #[cfg(unix)]
    if let Some(endpoint) = endpoint
        && !matches!(
            req_val.pointer("/params/name").and_then(Value::as_str),
            Some("aidememo_handoff" | "aidememo_handoff_inbox" | "aidememo_extract")
        )
    {
        match endpoint.forward(&req_val) {
            Ok(Some(response)) => return Some(response),
            Ok(None) => {} // sharing disabled
            Err(e) => {
                return serde_json::to_value(JsonRpcResponse::error(
                    req_val["id"].clone(),
                    -32000,
                    &format!("Shared MCP: {e:#}"),
                ))
                .ok();
            }
        }
    }
    if wiki.is_none() {
        match AideMemo::open(store_path, config.clone()) {
            Ok(local) => *wiki = Some(local),
            Err(e) => {
                return serde_json::to_value(JsonRpcResponse::error(
                    req_val["id"].clone(),
                    -32000,
                    &e.to_string(),
                ))
                .ok();
            }
        }
    }
    let req: JsonRpcRequest = match serde_json::from_value(req_val) {
        Ok(r) => r,
        Err(e) => {
            return serde_json::to_value(JsonRpcResponse::error(
                Value::Null,
                -32700,
                &format!("Parse error: {e}"),
            ))
            .ok();
        }
    };
    dispatch(req, wiki.as_ref()?).and_then(|resp| serde_json::to_value(resp).ok())
}

pub(super) fn model_idle_timeout(provider: &str, seconds: Option<&str>) -> Option<Duration> {
    if !matches!(provider.trim(), "" | "model2vec") {
        return None;
    }
    let seconds = seconds.and_then(|s| s.trim().parse().ok()).unwrap_or(60);
    (seconds != 0).then(|| Duration::from_secs(seconds))
}

pub fn run_mcp(
    store_path: PathBuf,
    config: Config,
) -> Result<String, aidememo_core::AideMemoError> {
    #[cfg(unix)]
    let endpoint = super::shared::Endpoint::new(&store_path);
    #[cfg(unix)]
    let shared = endpoint.as_ref().is_some_and(|ep| ep.enabled());
    #[cfg(not(unix))]
    let shared = false;
    let mut wiki = if shared {
        None
    } else {
        Some(AideMemo::open(&store_path, config.clone())?)
    };
    let idle = model_idle_timeout(
        &config.model.provider,
        std::env::var("AIDEMEMO_MCP_MODEL_IDLE_SECS")
            .ok()
            .as_deref(),
    );

    // Requests are dispatched serially. Avoid a worker per CPU in every pane.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| {
            aidememo_core::AideMemoError::Internal(format!("failed to create runtime: {}", e))
        })?;

    runtime.block_on(async move {
        tracing::info!(store = %store_path.display(), "aidememo mcp: stdio transport ready");

        let stdin = tokio::io::stdin();
        let mut reader = BufReader::new(stdin).lines();
        let mut stdout = tokio::io::stdout();

        loop {
            // Lines::next_line is cancellation safe, including partial JSON frames.
            // Only model use renews the deadline, so client pings cannot pin it.
            let next = match idle.and_then(|ttl| wiki.as_mut()?.release_idle_embeddings(ttl)) {
                Some(wait) => match tokio::time::timeout(wait, reader.next_line()).await {
                    Ok(next) => next,
                    Err(_) => continue,
                },
                None => reader.next_line().await,
            };
            let Some(line) = next
                .map_err(|e| aidememo_core::AideMemoError::Internal(format!("stdin read: {e}")))?
            else {
                break;
            };
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            let response = handle_jsonrpc_line(
                line,
                &store_path,
                &config,
                &mut wiki,
                #[cfg(unix)]
                endpoint.as_ref(),
            );

            if let Some(resp) = response {
                let payload = serde_json::to_string(&resp).map_err(|e| {
                    aidememo_core::AideMemoError::Internal(format!("serialize response: {}", e))
                })?;
                stdout.write_all(payload.as_bytes()).await.map_err(|e| {
                    aidememo_core::AideMemoError::Internal(format!("stdout write: {}", e))
                })?;
                stdout.write_all(b"\n").await.map_err(|e| {
                    aidememo_core::AideMemoError::Internal(format!("stdout write: {}", e))
                })?;
                stdout.flush().await.map_err(|e| {
                    aidememo_core::AideMemoError::Internal(format!("stdout flush: {}", e))
                })?;
            }
        }

        tracing::info!("aidememo mcp: stdin closed, shutting down");
        Ok::<(), aidememo_core::AideMemoError>(())
    })?;

    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_timeout_only_applies_to_local_model2vec() {
        let default = Some(Duration::from_secs(60));
        assert_eq!(model_idle_timeout("model2vec", None), default);
        assert_eq!(model_idle_timeout("", Some("invalid")), default);
        assert_eq!(model_idle_timeout("model2vec", Some("0")), None);
        assert_eq!(model_idle_timeout("tei", Some("10")), None);
        assert_eq!(
            model_idle_timeout(" model2vec ", Some(" 10 ")),
            Some(Duration::from_secs(10))
        );
    }
}
