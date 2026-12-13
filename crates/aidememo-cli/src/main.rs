//! AideMemo CLI — local-first memory SDK for coding agents.

mod cmd;
mod dispatch;
mod output;
mod rex_tty;

pub(crate) use aidememo_core::{AideMemo, Config};
use aidememo_core::{AideMemoError, FactType};
use std::process::exit;

// Hook into the global allocator so `aidememo bench` can report Rust-heap-only
// memory use (independent of mmap'd model weights / shared libs that
// dominate RSS). `dhat-heap` swaps in dhat::Alloc instead; mutually exclusive.
#[cfg(not(feature = "dhat-heap"))]
#[global_allocator]
static PEAK_ALLOC: peak_alloc::PeakAlloc = peak_alloc::PeakAlloc;

#[cfg(feature = "dhat-heap")]
#[global_allocator]
static DHAT_ALLOC: dhat::Alloc = dhat::Alloc;

fn main() {
    #[cfg(feature = "dhat-heap")]
    let _dhat = dhat::Profiler::new_heap();

    rex_tty::init();
    init_tracing();

    let args = cmd::build_cli().run();
    if let Err(e) = dispatch::run(args) {
        eprintln!("Error: {}", e);
        exit(1);
    }
}

/// Set up the global tracing subscriber (stderr so stdout stays clean for `--json`).
/// Filter precedence: `RUST_LOG` > `AIDEMEMO_LOG` > `aidememo=info,aidememo_core=warn`.
fn init_tracing() {
    use tracing_subscriber::{EnvFilter, fmt};
    let filter = std::env::var("RUST_LOG")
        .or_else(|_| std::env::var("AIDEMEMO_LOG"))
        .ok()
        .and_then(|s| EnvFilter::try_new(s).ok())
        .unwrap_or_else(|| EnvFilter::new("aidememo=info,aidememo_core=warn"));
    fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .compact()
        .try_init()
        .ok();
}

fn resolve_mcp_bearer_token(base_url: &str) -> Option<String> {
    std::env::var("AIDEMEMO_MCP_AUTH_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| cmd::auth::load_token_for(base_url))
}

/// Forward a raw MCP JSON-RPC 2.0 request to `<base_url>/mcp` with optional
/// Bearer authentication and a 15-second timeout.
pub(crate) fn forward_mcp_jsonrpc(
    base_url: &str,
    body: &serde_json::Value,
    token: Option<String>,
) -> Result<serde_json::Value, AideMemoError> {
    let url = format!("{}/mcp", base_url.trim_end_matches('/'));
    let mut req = ureq::post(&url)
        .timeout(std::time::Duration::from_secs(15))
        .set("Content-Type", "application/json");
    if let Some(tok) = token {
        req = req.set("Authorization", &format!("Bearer {tok}"));
    }
    req.send_json(body)
        .map_err(|e| AideMemoError::Internal(format!("daemon POST {url} failed: {e}")))?
        .into_json()
        .map_err(|e| AideMemoError::Internal(format!("daemon response parse: {e}")))
}

/// Shared helper for `--via` daemon dispatch: POST a JSON-RPC `tools/call`
/// request to `<base_url>/mcp` and unwrap the text content.
pub(crate) fn call_daemon_tool(
    base_url: &str,
    tool: &str,
    arguments: serde_json::Value,
) -> Result<String, AideMemoError> {
    call_tool_with_token(
        base_url,
        tool,
        arguments,
        resolve_mcp_bearer_token(base_url),
    )
}

pub(crate) fn call_primary_tool(
    base_url: &str,
    tool: &str,
    arguments: serde_json::Value,
) -> Result<String, AideMemoError> {
    call_tool_with_token(
        base_url,
        tool,
        arguments,
        cmd::rex::cluster::resolve_token_for_url(base_url),
    )
}

fn call_tool_with_token(
    base_url: &str,
    tool: &str,
    arguments: serde_json::Value,
    token: Option<String>,
) -> Result<String, AideMemoError> {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    });
    let resp = forward_mcp_jsonrpc(base_url, &body, token)?;
    if let Some(err) = resp.get("error") {
        return Err(AideMemoError::Internal(format!(
            "daemon {tool} error: {err}"
        )));
    }
    let is_error = resp.pointer("/result/isError").and_then(|v| v.as_bool()) == Some(true);
    let text = resp
        .pointer("/result/content/0/text")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            AideMemoError::Internal(format!("unexpected daemon {tool} response: {resp}"))
        })?;
    if is_error {
        return Err(AideMemoError::InvalidInput(format!(
            "daemon {tool} error: {text}"
        )));
    }
    Ok(text.to_string())
}

pub(crate) fn to_pretty_json<T: serde::Serialize>(
    val: &T,
    context: &str,
) -> Result<String, AideMemoError> {
    serde_json::to_string_pretty(val).map_err(|source| AideMemoError::Serialize {
        context: context.into(),
        source,
    })
}

pub(crate) fn parse_fact_type(s: Option<String>) -> Option<FactType> {
    s.map(|t| FactType::parse(&t))
}

/// Parse an ISO 8601 date (`YYYY-MM-DD`) or RFC3339 timestamp into epoch ms.
pub(crate) fn parse_iso_to_epoch_ms(s: &str) -> Result<u64, AideMemoError> {
    let s = s.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return u64::try_from(dt.timestamp_millis())
            .map_err(|_| AideMemoError::InvalidInput(format!("date out of range: {s}")));
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let dt = d
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| AideMemoError::InvalidInput(format!("invalid date: {s}")))?
            .and_utc();
        return u64::try_from(dt.timestamp_millis())
            .map_err(|_| AideMemoError::InvalidInput(format!("date out of range: {s}")));
    }
    Err(AideMemoError::InvalidInput(format!(
        "expected YYYY-MM-DD or RFC3339 date, got: {s}"
    )))
}

/// Parse a relative-duration string like `30d`, `12h`, `4w`, `1y`, `45m` into ms.
pub(crate) fn parse_duration_to_ms(s: &str) -> Result<u64, AideMemoError> {
    let s = s.trim();
    if s.is_empty() {
        return Err(AideMemoError::InvalidInput("empty duration".to_string()));
    }
    let (num_part, unit) = match s.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => (&s[..i], c.to_ascii_lowercase()),
        _ => {
            return Err(AideMemoError::InvalidInput(format!(
                "duration needs a unit suffix (s/m/h/d/w/y), got: {s}"
            )));
        }
    };
    let n: u64 = num_part
        .parse()
        .map_err(|_| AideMemoError::InvalidInput(format!("invalid number in duration: {s}")))?;
    let ms = match unit {
        's' => n * 1_000,
        'm' => n * 60 * 1_000,
        'h' => n * 60 * 60 * 1_000,
        'd' => n * 24 * 60 * 60 * 1_000,
        'w' => n * 7 * 24 * 60 * 60 * 1_000,
        'y' => n * 365 * 24 * 60 * 60 * 1_000,
        _ => {
            return Err(AideMemoError::InvalidInput(format!(
                "unknown duration unit '{unit}' in: {s}"
            )));
        }
    };
    Ok(ms)
}

/// Resolve `--since` and `--last` into a single lower-bound epoch ms (`--last` wins).
pub(crate) fn resolve_since(
    since: Option<&str>,
    last: Option<&str>,
) -> Result<Option<u64>, AideMemoError> {
    if let Some(last) = last {
        let delta_ms = parse_duration_to_ms(last)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        return Ok(Some(now.saturating_sub(delta_ms)));
    }
    if let Some(s) = since {
        return Ok(Some(parse_iso_to_epoch_ms(s)?));
    }
    Ok(None)
}
