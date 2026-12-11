//! `aidememo mcp-serve` — MCP server over HTTP + SSE.
//!
//! Speaks MCP JSON-RPC 2.0 over an HTTP POST endpoint (`/mcp`) plus an SSE
//! endpoint (`/sse`) for browser-based or remote clients. For local agents
//! (Claude Code, Codex CLI), prefer `aidememo mcp` (stdio transport) instead.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicU64, Ordering},
};

use crate::cmd::mcp_tools::{JsonRpcRequest, JsonRpcResponse, dispatch};
use crate::{AideMemo, Config, cmd::Command};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use bpaf::*;
use serde::{Deserialize, Serialize};

pub(crate) use crate::cmd::auth::read_token_file;

#[derive(Clone)]
struct AppState {
    wiki: Arc<AideMemo>,
    status: Arc<ServerStatus>,
}

struct ServerStatus {
    started_at_ms: u64,
    store_path: PathBuf,
    bind_addr: String,
    port: u16,
    auth_mode: &'static str,
    semantic_prewarm: AtomicU8,
    counters: RequestCounters,
}

#[derive(Default)]
struct RequestCounters {
    total: AtomicU64,
    mcp: AtomicU64,
    sse: AtomicU64,
    sync_since: AtomicU64,
    sync_push: AtomicU64,
    health: AtomicU64,
    admin_status: AtomicU64,
}

#[derive(Debug, Serialize)]
struct RouteCounts {
    mcp: u64,
    sse: u64,
    sync_since: u64,
    sync_push: u64,
    health: u64,
    admin_status: u64,
}

#[derive(Debug, Serialize)]
struct AdminStatusReport {
    status: &'static str,
    store_path: String,
    bind_addr: String,
    port: u16,
    auth_mode: &'static str,
    semantic_prewarm: &'static str,
    started_at_ms: u64,
    uptime_ms: u64,
    request_count: u64,
    routes: RouteCounts,
    sync: SyncStatusReport,
}

#[derive(Debug, Serialize)]
struct SyncStatusReport {
    cursor_file: String,
    exists: bool,
    remotes_count: usize,
    remotes: Vec<SyncRemoteReport>,
}

#[derive(Debug, Serialize)]
struct SyncRemoteReport {
    url: String,
    #[serde(flatten)]
    cursor: StoredCursor,
    age_ms: u64,
}

#[derive(Debug, Serialize)]
struct ScopedHealthReport {
    status: &'static str,
    semantic_prewarm: &'static str,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(crate) struct StoredCursor {
    pub(crate) entity: Option<String>,
    pub(crate) fact: Option<String>,
    #[serde(default)]
    pub(crate) entity_updated_at: Option<u64>,
    #[serde(default)]
    pub(crate) entity_updated_id: Option<String>,
    #[serde(default)]
    pub(crate) fact_updated_at: Option<u64>,
    #[serde(default)]
    pub(crate) fact_updated_id: Option<String>,
    #[serde(default)]
    pub(crate) relation_created_at: Option<u64>,
    #[serde(default)]
    pub(crate) relation_key: Option<String>,
    #[serde(default)]
    pub(crate) relation_generation: Option<String>,
    #[serde(default)]
    pub(crate) relation_scan_key: Option<String>,
    pub(crate) last_pulled_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct SyncCursorFile {
    pub(crate) remotes: HashMap<String, StoredCursor>,
}

impl ServerStatus {
    fn record(&self, route: &AtomicU64) {
        self.counters.total.fetch_add(1, Ordering::Relaxed);
        route.fetch_add(1, Ordering::Relaxed);
    }

    fn semantic_prewarm_label(&self) -> &'static str {
        match self.semantic_prewarm.load(Ordering::Relaxed) {
            PREWARM_WARMING => "warming",
            PREWARM_READY => "ready",
            PREWARM_FAILED => "failed",
            _ => "disabled",
        }
    }
}

const PREWARM_DISABLED: u8 = 0;
const PREWARM_WARMING: u8 = 1;
const PREWARM_READY: u8 = 2;
const PREWARM_FAILED: u8 = 3;

#[derive(Clone)]
struct BoundIdentity {
    source_id: String,
    actor_id: String,
}

enum AuthConfig {
    None,
    Single(String),
    Bound(HashMap<String, BoundIdentity>),
}

impl AuthConfig {
    fn enabled(&self) -> bool {
        !matches!(self, Self::None)
    }

    fn label(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Single(_) => "bearer",
            Self::Bound(_) => "bearer-bound",
        }
    }

    fn authenticate(&self, token: &str) -> Option<AuthenticatedPrincipal> {
        match self {
            Self::None => Some(AuthenticatedPrincipal::Unbound),
            Self::Single(expected) if !token.is_empty() && token == expected => {
                Some(AuthenticatedPrincipal::Unbound)
            }
            Self::Bound(bindings) => bindings
                .get(token)
                .cloned()
                .map(AuthenticatedPrincipal::Bound),
            _ => None,
        }
    }
}

enum AuthenticatedPrincipal {
    Unbound,
    Bound(BoundIdentity),
}

#[derive(Deserialize)]
struct TokenBindingEntry {
    token: String,
    source_id: String,
    actor_id: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TokenBindingsDocument {
    Object { tokens: Vec<TokenBindingEntry> },
    Array(Vec<TokenBindingEntry>),
}

type AuthState = Arc<AuthConfig>;

fn build_router(state: AppState, auth_state: AuthState, auth_enabled: bool) -> Router {
    let mut app = Router::new()
        .route("/mcp", post(handle_post))
        .route("/sse", get(handle_sse))
        .route("/sync/since", get(handle_sync_since))
        .route(
            "/sync/push",
            post(handle_sync_push).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route("/health", get(handle_health))
        .route("/admin/status", get(handle_admin_status))
        .with_state(state);

    if auth_enabled {
        app = app.layer(middleware::from_fn_with_state(auth_state, require_bearer));
    }
    app
}

async fn handle_post(
    State(state): State<AppState>,
    identity: Option<Extension<BoundIdentity>>,
    Json(mut req): Json<JsonRpcRequest>,
) -> Response {
    state.status.record(&state.status.counters.mcp);
    if let Some(Extension(identity)) = identity
        && let Err(message) = bind_request_identity(&mut req, &identity)
    {
        return Json(JsonRpcResponse::error(req.id, -32602, &message)).into_response();
    }

    match dispatch(req, state.wiki.as_ref()) {
        Some(resp) => Json(resp).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

fn bind_request_identity(req: &mut JsonRpcRequest, identity: &BoundIdentity) -> Result<(), String> {
    if req.method != "tools/call" {
        return Ok(());
    }

    let params = req
        .params
        .get_or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let params = params
        .as_object_mut()
        .ok_or_else(|| "authenticated tools/call params must be an object".to_string())?;
    let tool_name = params
        .get("name")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();
    let arguments = params
        .entry("arguments")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if arguments.is_null() {
        *arguments = serde_json::Value::Object(serde_json::Map::new());
    }
    let arguments = arguments
        .as_object_mut()
        .ok_or_else(|| "authenticated tool arguments must be an object".to_string())?;

    enforce_identity_field(arguments, "source_id", &identity.source_id)?;
    enforce_identity_field(arguments, "actor_id", &identity.actor_id)?;

    if tool_name == "aidememo_handoff"
        && (arguments.get("rex_wake").and_then(|v| v.as_bool()) == Some(true)
            || arguments
                .get("rex_spawn")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty()))
    {
        return Err("source-bound tokens cannot trigger host-level Rex wake or spawn".to_string());
    }
    if tool_name == "aidememo_handoff_inbox"
        && matches!(
            arguments.get("action").and_then(|v| v.as_str()),
            Some("topology" | "hosts")
        )
    {
        return Err(
            "source-bound tokens cannot inspect host-level Rex topology or hosts".to_string(),
        );
    }

    if tool_name == "aidememo_fact_add_many"
        && let Some(items) = arguments
            .get_mut("items")
            .and_then(|value| value.as_array_mut())
    {
        for (index, item) in items.iter_mut().enumerate() {
            let item = item
                .as_object_mut()
                .ok_or_else(|| format!("items[{index}] must be an object"))?;
            enforce_identity_field(item, "source_id", &identity.source_id)?;
            enforce_identity_field(item, "actor_id", &identity.actor_id)?;
        }
    }

    Ok(())
}

fn enforce_identity_field(
    object: &mut serde_json::Map<String, serde_json::Value>,
    field: &str,
    expected: &str,
) -> Result<(), String> {
    if let Some(value) = object.get(field)
        && !value.is_null()
    {
        let presented = value
            .as_str()
            .ok_or_else(|| format!("{field} must be a string or null"))?;
        if presented.trim() != expected {
            return Err(format!(
                "authenticated token fixes {field}={expected:?}; caller override denied"
            ));
        }
    }
    object.insert(
        field.to_string(),
        serde_json::Value::String(expected.to_string()),
    );
    Ok(())
}

async fn handle_sse(State(state): State<AppState>) -> Response {
    use axum::response::sse::{Event, Sse};
    use std::convert::Infallible;

    state.status.record(&state.status.counters.sse);
    let stream = tokio_stream::iter(vec![Ok::<Event, Infallible>(
        Event::default()
            .event("message")
            .data(r#"{"jsonrpc":"2.0","method":"initialized","params":{} }"#),
    )]);
    Sse::new(stream).into_response()
}

async fn handle_health(
    State(state): State<AppState>,
    identity: Option<Extension<BoundIdentity>>,
) -> Response {
    state.status.record(&state.status.counters.health);
    if identity.is_some() {
        return Json(ScopedHealthReport {
            status: "ok",
            semantic_prewarm: state.status.semantic_prewarm_label(),
        })
        .into_response();
    }
    Json(status_report(&state.status)).into_response()
}

async fn handle_admin_status(
    State(state): State<AppState>,
    identity: Option<Extension<BoundIdentity>>,
) -> Response {
    state.status.record(&state.status.counters.admin_status);
    if identity.is_some() {
        return (
            StatusCode::FORBIDDEN,
            "source-bound tokens cannot inspect global server status",
        )
            .into_response();
    }
    Json(status_report(&state.status)).into_response()
}

#[derive(Debug, Clone, Bpaf)]
pub struct McpSub {
    /// Port to listen on (default: 3000)
    #[bpaf(long("port"), short('p'), argument("PORT"))]
    pub port: Option<u16>,
    /// Address to bind. Default 127.0.0.1 (loopback only); pass 0.0.0.0 with --auth-token-file or --auth-bindings-file for network exposure
    #[bpaf(long("bind"), argument("ADDR"))]
    pub bind: Option<String>,
    /// Bearer token (prefer --auth-token-file or AIDEMEMO_MCP_AUTH_TOKEN)
    #[bpaf(long("auth-token"), argument("TOKEN"))]
    pub auth_token: Option<String>,
    /// Path to a file holding the bearer token (single line, trimmed)
    #[bpaf(long("auth-token-file"), argument("PATH"))]
    pub auth_token_file: Option<PathBuf>,
    /// JSON file containing bearer-token identity bindings (token, source_id, actor_id)
    #[bpaf(long("auth-bindings-file"), argument("PATH"))]
    pub auth_bindings_file: Option<PathBuf>,
    /// Path to wiki root (uses store path if omitted)
    #[bpaf(positional("WIKI_ROOT"))]
    pub wiki_root: Option<PathBuf>,
}

pub fn mcp_serve_command() -> impl Parser<Command> {
    mcp_sub()
        .map(Command::McpServe)
        .to_options()
        .command("mcp-serve")
        .help("Start MCP server over HTTP + SSE (use `aidememo mcp` for stdio)")
}

pub fn run_mcp_serve(
    port: Option<u16>,
    bind: Option<String>,
    auth_token: Option<String>,
    auth_token_file: Option<PathBuf>,
    auth_bindings_file: Option<PathBuf>,
    store_path: PathBuf,
    config: Config,
) -> Result<String, aidememo_core::AideMemoError> {
    let port = port.unwrap_or(3000);
    // Default to loopback so a casual `aidememo mcp-serve` doesn't expose
    // the store on every network interface.
    let bind_addr = bind.unwrap_or_else(|| "127.0.0.1".to_string());

    let auth = resolve_auth_config(auth_token, auth_token_file, auth_bindings_file)?;
    let prewarm_semantic = config.search.auto_hybrid || env_bool("AIDEMEMO_PREWARM_SEMANTIC");
    let wiki = Arc::new(AideMemo::open(store_path.as_ref(), config)?);
    let auth_label = auth.label();
    let auth_enabled = auth.enabled();

    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        aidememo_core::AideMemoError::Internal(format!("failed to create runtime: {}", e))
    })?;

    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind((bind_addr.as_str(), port))
            .await
            .map_err(|e| aidememo_core::AideMemoError::Internal(format!("failed to bind: {e}")))?;
        let local_addr = listener.local_addr().map_err(|e| {
            aidememo_core::AideMemoError::Internal(format!(
                "failed to inspect bound server address: {e}"
            ))
        })?;
        if !local_addr.ip().is_loopback() && !auth_enabled {
            return Err(aidememo_core::AideMemoError::InvalidInput(format!(
                "non-loopback bind '{}' requires an auth token — pass \
                 --auth-token <SECRET>, --auth-bindings-file <PATH>, or set \
                 AIDEMEMO_MCP_AUTH_TOKEN / AIDEMEMO_MCP_AUTH_BINDINGS_FILE. \
                 Refusing to expose an unauthenticated store on the network.",
                local_addr
            )));
        }

        let state = AppState {
            wiki,
            status: Arc::new(ServerStatus {
                started_at_ms: aidememo_core::time::current_epoch_ms(),
                store_path: store_path.clone(),
                bind_addr: local_addr.ip().to_string(),
                port: local_addr.port(),
                auth_mode: auth_label,
                semantic_prewarm: AtomicU8::new(if prewarm_semantic {
                    PREWARM_WARMING
                } else {
                    PREWARM_DISABLED
                }),
                counters: RequestCounters::default(),
            }),
        };
        let app = build_router(state.clone(), Arc::new(auth), auth_enabled);

        tracing::info!(
            address = %local_addr,
            auth = auth_label,
            "aidememo mcp-serve: listening (POST /mcp, GET /sse, GET /health, GET /admin/status)"
        );
        let resume_argv: Vec<String> = std::env::args().collect();
        let resume_cwd = std::env::current_dir().ok();
        crate::rex_tty::emit_resume_current(&resume_argv, resume_cwd.as_deref());

        if prewarm_semantic {
            spawn_semantic_prewarm(Arc::clone(&state.wiki), Arc::clone(&state.status));
        }

        axum::serve(listener, app)
            .await
            .map_err(|e| aidememo_core::AideMemoError::Internal(format!("server error: {}", e)))?;

        crate::rex_tty::emit_resume_clear();
        Ok::<(), aidememo_core::AideMemoError>(())
    })?;

    Ok("MCP server stopped".into())
}

fn spawn_semantic_prewarm(wiki: Arc<AideMemo>, status: Arc<ServerStatus>) {
    tokio::task::spawn_blocking(move || {
        let started = std::time::Instant::now();
        match wiki.semantic_prewarm() {
            Ok(()) => {
                status
                    .semantic_prewarm
                    .store(PREWARM_READY, Ordering::Relaxed);
                tracing::info!(
                    ms = started.elapsed().as_secs_f64() * 1000.0,
                    "semantic provider prewarmed"
                );
            }
            Err(err) => {
                status
                    .semantic_prewarm
                    .store(PREWARM_FAILED, Ordering::Relaxed);
                tracing::warn!(
                    error = %err,
                    "semantic provider prewarm failed; server will fall back on demand"
                );
            }
        }
    });
}

fn env_bool(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

#[derive(Debug, Deserialize)]
struct SyncSinceQuery {
    entity: Option<String>,
    fact: Option<String>,
    entity_updated_at: Option<u64>,
    entity_updated_id: Option<String>,
    fact_updated_at: Option<u64>,
    fact_updated_id: Option<String>,
    relation_created_at: Option<u64>,
    relation_key: Option<String>,
    relation_generation: Option<String>,
    relation_scan_key: Option<String>,
    limit: Option<usize>,
    relations: Option<bool>,
}

async fn handle_sync_since(
    State(state): State<AppState>,
    identity: Option<Extension<BoundIdentity>>,
    Query(q): Query<SyncSinceQuery>,
) -> Response {
    state.status.record(&state.status.counters.sync_since);
    if identity.is_some() {
        return (
            StatusCode::FORBIDDEN,
            "source-bound tokens cannot export an unscoped store; use an unbound admin token",
        )
            .into_response();
    }

    let parse_id = |raw: Option<String>, field: &str| {
        raw.map(|v| {
            ulid::Ulid::from_string(&v)
                .map_err(|e| format!("invalid {field} cursor ULID `{v}`: {e}"))
        })
        .transpose()
    };
    let (entity, fact, entity_updated_id, fact_updated_id) = match (
        parse_id(q.entity, "entity"),
        parse_id(q.fact, "fact"),
        parse_id(q.entity_updated_id, "entity_updated_id"),
        parse_id(q.fact_updated_id, "fact_updated_id"),
    ) {
        (Ok(a), Ok(b), Ok(c), Ok(d)) => (a, b, c, d),
        (Err(m), _, _, _) | (_, Err(m), _, _) | (_, _, Err(m), _) | (_, _, _, Err(m)) => {
            return (StatusCode::BAD_REQUEST, m).into_response();
        }
    };

    let opts = aidememo_core::sync::SyncExportOpts {
        since: aidememo_core::sync::SyncCursor {
            entity: entity.map(aidememo_core::EntityId),
            fact: fact.map(aidememo_core::FactId),
            entity_updated_at: q.entity_updated_at,
            entity_updated_id: entity_updated_id.map(aidememo_core::EntityId),
            fact_updated_at: q.fact_updated_at,
            fact_updated_id: fact_updated_id.map(aidememo_core::FactId),
            relation_created_at: q.relation_created_at,
            relation_key: q.relation_key,
            relation_generation: q.relation_generation,
            relation_scan_key: q.relation_scan_key,
        },
        limit: q.limit.unwrap_or(5000),
        include_relations: q.relations.unwrap_or(true),
    };

    let mut buf = Vec::new();
    if let Err(e) = state.wiki.sync_export(opts, &mut buf) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("sync_export: {e}"),
        )
            .into_response();
    }
    (
        StatusCode::OK,
        [("content-type", "application/x-ndjson")],
        buf,
    )
        .into_response()
}

async fn handle_sync_push(
    State(state): State<AppState>,
    identity: Option<Extension<BoundIdentity>>,
    body: String,
) -> Response {
    state.status.record(&state.status.counters.sync_push);
    if identity.is_some() {
        return (
            StatusCode::FORBIDDEN,
            "source-bound tokens cannot push into an unscoped store; use an unbound admin token",
        )
            .into_response();
    }

    match state.wiki.sync_import(&body) {
        Ok(stats) => (StatusCode::OK, Json(stats)).into_response(),
        Err(
            err @ (aidememo_core::AideMemoError::InvalidInput(_)
            | aidememo_core::AideMemoError::Deserialize { .. }),
        ) => (StatusCode::BAD_REQUEST, format!("sync_import: {err}")).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("sync_import: {err}"),
        )
            .into_response(),
    }
}

fn status_report(status: &ServerStatus) -> AdminStatusReport {
    let now = aidememo_core::time::current_epoch_ms();
    AdminStatusReport {
        status: "ok",
        store_path: status.store_path.display().to_string(),
        bind_addr: status.bind_addr.clone(),
        port: status.port,
        auth_mode: status.auth_mode,
        semantic_prewarm: status.semantic_prewarm_label(),
        started_at_ms: status.started_at_ms,
        uptime_ms: now.saturating_sub(status.started_at_ms),
        request_count: status.counters.total.load(Ordering::Relaxed),
        routes: RouteCounts {
            mcp: status.counters.mcp.load(Ordering::Relaxed),
            sse: status.counters.sse.load(Ordering::Relaxed),
            sync_since: status.counters.sync_since.load(Ordering::Relaxed),
            sync_push: status.counters.sync_push.load(Ordering::Relaxed),
            health: status.counters.health.load(Ordering::Relaxed),
            admin_status: status.counters.admin_status.load(Ordering::Relaxed),
        },
        sync: sync_status_report(&status.store_path, now),
    }
}

fn sync_status_report(store_path: &Path, now_ms: u64) -> SyncStatusReport {
    let cursor_path = sync_cursor_path(store_path);
    let exists = cursor_path.exists();
    let cursor = try_load_sync_cursor(&cursor_path).unwrap_or_default();
    let mut remotes: Vec<SyncRemoteReport> = cursor
        .remotes
        .into_iter()
        .map(|(url, cursor)| {
            let age_ms = now_ms.saturating_sub(cursor.last_pulled_at);
            SyncRemoteReport {
                url,
                cursor,
                age_ms,
            }
        })
        .collect();
    remotes.sort_by(|a, b| a.url.cmp(&b.url));
    SyncStatusReport {
        cursor_file: cursor_path.display().to_string(),
        exists,
        remotes_count: remotes.len(),
        remotes,
    }
}

pub(crate) fn sync_cursor_path(store_path: &Path) -> PathBuf {
    let mut p = store_path.to_path_buf();
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "wiki".into());
    p.set_file_name(format!("{stem}.sync.json"));
    p
}

pub(crate) fn try_load_sync_cursor(
    path: &Path,
) -> Result<SyncCursorFile, aidememo_core::AideMemoError> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SyncCursorFile::default());
        }
        Err(source) => {
            return Err(aidememo_core::AideMemoError::Internal(format!(
                "read sync cursor {}: {source}",
                path.display()
            )));
        }
    };
    serde_json::from_str(&contents).map_err(|source| aidememo_core::AideMemoError::Deserialize {
        context: format!("sync cursor {}", path.display()),
        source,
    })
}

fn resolve_auth_config(
    auth_token: Option<String>,
    auth_token_file: Option<PathBuf>,
    auth_bindings_file: Option<PathBuf>,
) -> Result<AuthConfig, aidememo_core::AideMemoError> {
    if auth_bindings_file.is_some() && (auth_token.is_some() || auth_token_file.is_some()) {
        return Err(aidememo_core::AideMemoError::InvalidInput(
            "--auth-bindings-file cannot be combined with --auth-token or --auth-token-file"
                .to_string(),
        ));
    }
    if let Some(path) = auth_bindings_file {
        return read_token_bindings_file(&path).map(AuthConfig::Bound);
    }
    if let Some(token) = auth_token {
        return normalise_inline_token(token, "--auth-token").map(AuthConfig::Single);
    }
    if let Some(path) = auth_token_file {
        return read_token_file(&path).map(AuthConfig::Single);
    }
    if let Some(path) = std::env::var_os("AIDEMEMO_MCP_AUTH_BINDINGS_FILE") {
        return read_token_bindings_file(Path::new(&path)).map(AuthConfig::Bound);
    }
    match std::env::var("AIDEMEMO_MCP_AUTH_TOKEN") {
        Ok(token) => {
            normalise_inline_token(token, "AIDEMEMO_MCP_AUTH_TOKEN").map(AuthConfig::Single)
        }
        Err(std::env::VarError::NotPresent) => Ok(AuthConfig::None),
        Err(err) => Err(aidememo_core::AideMemoError::InvalidInput(format!(
            "failed to read AIDEMEMO_MCP_AUTH_TOKEN: {err}"
        ))),
    }
}

fn normalise_inline_token(
    token: String,
    origin: &str,
) -> Result<String, aidememo_core::AideMemoError> {
    let token = token.trim();
    if token.is_empty() {
        return Err(aidememo_core::AideMemoError::InvalidInput(format!(
            "{origin} is empty after trimming whitespace"
        )));
    }
    Ok(token.to_string())
}

fn read_token_bindings_file(
    path: &Path,
) -> Result<HashMap<String, BoundIdentity>, aidememo_core::AideMemoError> {
    let raw = std::fs::read_to_string(path).map_err(|err| {
        aidememo_core::AideMemoError::InvalidInput(format!(
            "failed to read auth bindings file {}: {err}",
            path.display()
        ))
    })?;
    let document: TokenBindingsDocument = serde_json::from_str(&raw).map_err(|err| {
        aidememo_core::AideMemoError::InvalidInput(format!(
            "failed to parse auth bindings file {}: {err}",
            path.display()
        ))
    })?;
    let entries = match document {
        TokenBindingsDocument::Object { tokens } | TokenBindingsDocument::Array(tokens) => tokens,
    };
    if entries.is_empty() {
        return Err(aidememo_core::AideMemoError::InvalidInput(format!(
            "auth bindings file {} contains no token bindings",
            path.display()
        )));
    }

    let mut bindings = HashMap::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        let token = normalise_binding_value(entry.token, "token", index, path)?;
        let source_id = normalise_binding_value(entry.source_id, "source_id", index, path)?;
        let actor_id = normalise_binding_value(entry.actor_id, "actor_id", index, path)?;
        if bindings
            .insert(
                token,
                BoundIdentity {
                    source_id,
                    actor_id,
                },
            )
            .is_some()
        {
            return Err(aidememo_core::AideMemoError::InvalidInput(format!(
                "auth bindings file {} contains a duplicate token at entry {index}",
                path.display()
            )));
        }
    }
    Ok(bindings)
}

fn normalise_binding_value(
    value: String,
    field: &str,
    index: usize,
    path: &Path,
) -> Result<String, aidememo_core::AideMemoError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(aidememo_core::AideMemoError::InvalidInput(format!(
            "auth bindings file {} entry {index} has an empty {field}",
            path.display()
        )));
    }
    Ok(value.to_string())
}

async fn require_bearer(State(auth): State<AuthState>, mut req: Request, next: Next) -> Response {
    let header = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let presented = header.strip_prefix("Bearer ").unwrap_or("");
    match auth.authenticate(presented) {
        Some(AuthenticatedPrincipal::Unbound) => next.run(req).await,
        Some(AuthenticatedPrincipal::Bound(identity)) => {
            req.extensions_mut().insert(identity);
            next.run(req).await
        }
        None => (StatusCode::UNAUTHORIZED, "missing or invalid bearer token").into_response(),
    }
}
