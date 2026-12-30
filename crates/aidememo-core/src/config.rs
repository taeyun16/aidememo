//! Configuration management for AideMemo.
//!
//! Reads ~/.aidememo/config.toml and provides typed access to settings.

use crate::error::{AideMemoError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// AideMemo configuration.
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Config {
    pub store: StoreConfig,
    pub model: ModelConfig,
    pub search: SearchConfig,
    pub lint: LintConfig,
    /// Optional cross-encoder reranker for `hybrid_search` results.
    /// Disabled by default; set `rerank.provider = "tei"` to enable.
    #[serde(default)]
    pub rerank: RerankConfig,
    /// Optional LLM-aided fact extraction. Disabled by default — the
    /// heuristic extractor (regex + entity-match scoring) ships as the
    /// always-on baseline. Set `extract.provider = "openai"` and the
    /// model/endpoint to opt into LLM extraction.
    #[serde(default)]
    pub extract: ExtractConfig,
    /// Optional write-time privacy guard. Disabled by default. Set
    /// `privacy.provider = "openai-privacy-filter"` and point
    /// `privacy.endpoint` at a local sidecar to screen fact content before
    /// persistence.
    #[serde(default)]
    pub privacy: PrivacyConfig,
    /// Memory-lifecycle behaviour: auto-supersede on atomic-type
    /// conflict, semantic dedup at write, etc. Off by default to
    /// preserve the historical "every fact_add creates a new fact"
    /// contract. Opt in for OMEGA-style lifecycle management.
    #[serde(default)]
    pub lifecycle: LifecycleConfig,
    /// Named projects (multi-store support). Empty by default.
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectConfig>,
    /// Local coding-agent installations used by external handoff runners.
    /// Profiles store routing/runtime paths only, never credentials.
    #[serde(default)]
    pub installations: BTreeMap<String, InstallationConfig>,
    /// Name of the project to use when neither --store nor --project is given.
    /// If unset (or the project is missing), falls back to `store.path`.
    #[serde(default)]
    pub default_project: Option<String>,
    /// Rex terminal integration and tab-scoped memory config.
    #[serde(default)]
    pub rex: RexConfig,
}

/// One registered project (name → store path).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ProjectConfig {
    pub path: String,
    /// Absolute workspace root. Opts this store into project-name source scoping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<PathBuf>,
    /// Additional explicitly approved checkouts sharing this project's source.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worktrees: Vec<PathBuf>,
}

/// One local coding-agent installation/account runtime.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct InstallationConfig {
    /// Supported runner adapter (`codex`, `claude`, `gemini`, `opencode`, `pi`, `copilot`, `crush`, `vibe`, or `manual`).
    pub agent: String,
    /// Optional executable override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    /// Agent state/config root. For Codex this becomes `CODEX_HOME`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_home: Option<String>,
    /// Default workspace for handoff execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Default AideMemo retrieval namespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    /// Optional coding-agent model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Child-process environment policy: `core` or `all`.
    #[serde(default = "default_installation_env_policy")]
    pub env_policy: String,
    /// Additional environment-variable names to copy from the launcher.
    /// Values are deliberately not persisted in config.toml.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pass_env: Vec<String>,
    /// Optional Rex terminal block id for `split` and `wake` dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rex_block: Option<String>,
    /// Optional Rex host/socket override (`-S`) for remote Rex dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rex_host: Option<String>,
    /// Optional Rex session (label or ID) for cross-session launch/wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rex_session: Option<String>,
    /// Optional Rex tab/window (label or ID) for cross-tab launch/wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rex_tab: Option<String>,
    /// Optional Rex dispatch mode (`direct`, `window`, `split`, or `wake`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rex_mode: Option<String>,
}

fn default_installation_env_policy() -> String {
    "core".to_string()
}

impl Default for InstallationConfig {
    fn default() -> Self {
        Self {
            agent: String::new(),
            binary: None,
            config_home: None,
            workspace: None,
            source_id: None,
            model: None,
            env_policy: default_installation_env_policy(),
            pass_env: Vec::new(),
            rex_block: None,
            rex_host: None,
            rex_session: None,
            rex_tab: None,
            rex_mode: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StoreConfig {
    /// Storage backend. Supported values:
    ///
    /// - `"sqlite"` (default): bundled local SQLite backend.
    /// - `"libsqlite"`: alias for the bundled local SQLite backend.
    #[serde(default = "default_backend")]
    pub backend: String,
    /// Path to the store file.
    #[serde(default = "default_store_file_path")]
    pub path: String,
    /// SQLite synchronous durability mode:
    ///
    /// - `"immediate"` (default, recommended) — `PRAGMA synchronous = FULL`.
    /// - `"eventual"` — `PRAGMA synchronous = NORMAL` for faster batched writes.
    #[serde(default = "default_durability")]
    pub durability: String,
    /// How long (in milliseconds) to wait on transient SQLite lock contention.
    /// Default 0 keeps fail-fast behaviour.
    #[serde(default)]
    pub lock_retry_ms: u64,
}

fn default_durability() -> String {
    "immediate".to_string()
}

fn default_backend() -> String {
    "sqlite".to_string()
}

fn default_store_file_path() -> String {
    "./_meta/wiki.sqlite".to_string()
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            backend: default_backend(),
            path: default_store_file_path(),
            durability: default_durability(),
            lock_retry_ms: 0,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelConfig {
    /// Embedding provider: "model2vec" (default, offline), "openai"
    /// (HTTP — works for OpenAI / Ollama / OpenRouter / vLLM / LocalAI),
    /// "tei", or "lfm-sidecar" (TEI-compatible local MLX bridge).
    #[serde(default = "default_provider")]
    pub provider: String,
    /// Model name. For model2vec this is the HuggingFace handle; for
    /// openai-compat it's the model id sent in the request body
    /// (e.g. "text-embedding-3-small", "nomic-embed-text").
    pub name: String,
    /// Directory where downloaded model artifacts are stored.
    #[serde(default = "default_model_download_dir")]
    pub download_dir: String,
    /// Model cache directory.
    pub cache_dir: String,
    /// Auto-download model on first use (model2vec only).
    pub auto_download: bool,
    /// HTTP endpoint for openai-compat providers, e.g.
    /// `http://localhost:11434/v1/embeddings` or
    /// `https://api.openai.com/v1/embeddings`.
    #[serde(default)]
    pub endpoint: String,
    /// Env var name to read the API key from (e.g. `OPENAI_API_KEY`).
    /// Empty means no auth header sent — fine for Ollama / LocalAI.
    #[serde(default)]
    pub api_key_env: String,
    /// Vector dimension. Required for openai-compat (different models
    /// have different dims); for model2vec it's auto-detected.
    #[serde(default)]
    pub dimension: usize,
    /// Optional text prefix applied only when embedding search queries.
    /// Useful for asymmetric retrievers such as LFM2.5-Embedding-350M,
    /// which expects `query: ` for queries and `document: ` for passages.
    #[serde(default)]
    pub query_prefix: String,
    /// Optional text prefix applied only when embedding stored facts /
    /// passages. Leave empty for symmetric embedders.
    #[serde(default)]
    pub document_prefix: String,
    /// Legacy model2vec compatibility knob. The current model2vec-rs backend
    /// loads quantized safetensors when the model provides them, but this field
    /// no longer forces an in-process f32 -> int8 conversion.
    #[serde(default)]
    pub quantize: bool,
}

fn default_provider() -> String {
    "model2vec".to_string()
}

fn default_model_download_dir() -> String {
    "~/.aidememo/models/downloads".to_string()
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            provider: default_provider(),
            name: "minishlab/potion-multilingual-128M".to_string(),
            download_dir: default_model_download_dir(),
            cache_dir: "~/.aidememo/models".to_string(),
            auto_download: true,
            endpoint: String::new(),
            api_key_env: String::new(),
            dimension: 0,
            query_prefix: String::new(),
            document_prefix: String::new(),
            quantize: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SearchConfig {
    /// Default number of results to return.
    pub default_limit: usize,
    /// Minimum trust (source_confidence) threshold.
    pub min_trust: f32,
    /// BM25 weight in RRF fusion.
    pub bm25_weight: f32,
    /// Semantic weight in RRF fusion.
    pub semantic_weight: f32,
    /// Tier 7-B: how many BM25 candidates to feed into the semantic
    /// re-ranker. Cap on per-query embedding inference cost. 0 disables
    /// the prefilter (fall back to scoring every fact).
    #[serde(default = "default_semantic_prefilter")]
    pub semantic_prefilter: usize,
    /// Tier 7-D: enable graph-aware prefilter — facts attached to
    /// entities in the BM25 result set, plus their N-hop neighbors,
    /// are added to the semantic re-ranker's candidate pool. Closes
    /// the gap where BM25 misses semantic-only matches but graph
    /// neighborhood would have surfaced them.
    #[serde(default = "default_true")]
    pub graph_prefilter: bool,
    /// Tier 7-D: how many hops to expand from BM25 result entities
    /// (1 = direct neighbors only).
    #[serde(default = "default_graph_depth")]
    pub graph_depth: u32,
    /// Tier 7-D: cap on extra facts pulled in from graph expansion.
    /// Bounds the worst-case candidate pool size.
    #[serde(default = "default_graph_fact_cap")]
    pub graph_fact_cap: usize,
    /// Tier 8: which semantic candidate path to use.
    ///   - `"bm25"` — top-`semantic_prefilter` BM25 hits
    ///     plus graph expansion, then semantic re-rank.
    ///     Cheap; ties on accuracy when fact text shares
    ///     keywords with the query.
    ///   - `"hnsw"` (default) — HNSW ANN over fact embeddings.
    ///     Closes the recall gap on languages where BM25
    ///     tokenization is weak (Korean, Japanese, etc.).
    ///     Requires `aidememo vector-rebuild` once after the
    ///     store is populated; rebuild is automatic if
    ///     the sidecar's model name no longer matches.
    #[serde(default = "default_semantic_index")]
    pub semantic_index: String,
    /// Automatically promote CLI / tool searches from the cheap BM25 path to
    /// semantic retrieval when the lexical probe looks weak. On by default as
    /// the balanced path: strong lexical queries stay BM25-only, while weak
    /// lexical probes can use the semantic provider when a semantic path is
    /// ready.
    /// With the default HNSW index, auto-hybrid does not load the provider just
    /// to discover a missing sidecar. Set `search.auto_hybrid=false` or pass a
    /// per-call BM25-only flag for deterministic demos/hooks.
    #[serde(default = "default_true")]
    pub auto_hybrid: bool,
    /// Minimum number of BM25 hits required before auto-hybrid stays lexical.
    /// If the probe returns fewer hits, AideMemo runs semantic retrieval.
    #[serde(default = "default_auto_hybrid_min_bm25_hits")]
    pub auto_hybrid_min_bm25_hits: usize,
    /// Minimum top BM25 score required before auto-hybrid stays lexical. Lower
    /// scores indicate a weak surface-form match and trigger semantic
    /// retrieval.
    #[serde(default = "default_auto_hybrid_min_top_score")]
    pub auto_hybrid_min_top_score: f32,
    /// Let CJK queries promote more eagerly when lexical evidence is not
    /// strong. The MLX LFM dense smoke showed the clearest benefit when Korean
    /// wording yielded no BM25 candidates, but HF agent traces showed that
    /// Korean wrappers around strong English anchors should stay lexical.
    #[serde(default = "default_true")]
    pub auto_hybrid_cjk: bool,
    /// Multiplicative weighting of `source_confidence` and
    /// `relevance_score` into the final hybrid-search ranking. When
    /// `true` (default), a fact's RRF-fused score is multiplied by
    /// `source_confidence × max(relevance_score, 0.1)` so a low-trust
    /// fact ranks below an equally-relevant high-trust one. Setting
    /// `false` reverts to the binary `min_trust` filter only — useful
    /// for debugging or when every fact in the wiki is hand-curated.
    #[serde(default = "default_true")]
    pub weight_by_confidence: bool,
    /// Time-decay constant in milliseconds. A fact's score is
    /// multiplied by `exp(-age_ms / time_decay_tau_ms)` where
    /// `age_ms = now - (observed_at OR created_at)`. The default is
    /// 90 days — a fact stays at >50% weight for ~62 days, drops to
    /// ~37% at 90 days, and ~5% by 9 months. Set to `0` to disable
    /// (every fact gets weight 1.0 regardless of age).
    #[serde(default = "default_time_decay_tau")]
    pub time_decay_tau_ms: u64,
    /// Apply the trained domain adapter (`aidememo adapt train`) when fusing
    /// hybrid-search results. With no training data the adapter is empty
    /// and the toggle is a no-op, so leaving this on costs nothing for
    /// fresh stores. Set `false` to bypass the adapter — useful for A/B
    /// comparisons against the un-adapted baseline.
    #[serde(default = "default_true")]
    pub use_adapter: bool,
    /// Per-`fact_type` ranking multiplier. Decisions and conventions
    /// are typically the answers users want first, so they get boosted
    /// over background notes; questions are open issues so they're
    /// deprioritized. Inspired by OMEGA's "decisions/lessons get 2×
    /// weight" approach. Override individual entries via
    /// `aidememo config set search.fact_type_weights.decision 3.0`. Missing
    /// types fall back to 1.0 (neutral).
    #[serde(default = "default_fact_type_weights")]
    pub fact_type_weights: std::collections::BTreeMap<String, f32>,
    /// Fact types exempt from time-decay. Long-lived facts (decisions,
    /// conventions, persistent preferences) shouldn't lose ranking
    /// weight just because they're old — once decided, the decision
    /// stays the answer. Notes / questions / claims still decay so
    /// stale chatter doesn't outrank fresh insight. OMEGA exempts
    /// `preference` and `error` from its decay floor; we extend the
    /// pattern to aidememo's `decision` / `convention` / `pattern`.
    #[serde(default = "default_decay_exempt_types")]
    pub decay_exempt_types: Vec<String>,
    /// Entity centrality boost coefficient. When `> 0`, facts attached
    /// to "central" entities (entities with many facts already on
    /// them) get an extra ranking multiplier of
    /// `1 + entity_centrality_weight * log10(1 + max_fact_count)`,
    /// where `max_fact_count` is the maximum across the fact's
    /// linked entities. Mirrors Zep / Graphiti's "central node"
    /// concept: when a query is ambiguous, prefer facts on
    /// well-connected entities (Postgres / our team's hub topics)
    /// over facts on long-tail single-mention entities. Default
    /// `0.0` keeps existing scoring unchanged.
    #[serde(default = "default_entity_centrality_weight")]
    pub entity_centrality_weight: f32,
}

fn default_entity_centrality_weight() -> f32 {
    0.0
}

fn default_fact_type_weights() -> std::collections::BTreeMap<String, f32> {
    let mut m = std::collections::BTreeMap::new();
    // Atomic / governance — we want these on top.
    m.insert("decision".to_string(), 2.0);
    m.insert("convention".to_string(), 2.0);
    // Agent-learned / personalisation — same boost as decisions
    // (these surface durable, repeatedly-useful signal). Mirrors
    // OMEGA's type-weighted scoring.
    m.insert("preference".to_string(), 2.0);
    m.insert("lesson".to_string(), 2.0);
    m.insert("error".to_string(), 2.0);
    // Architectural — slightly above generic notes.
    m.insert("pattern".to_string(), 1.5);
    // Plain / observational.
    m.insert("claim".to_string(), 1.0);
    m.insert("note".to_string(), 1.0);
    // Open questions deprioritised — they're noise once the answer
    // is recorded as a decision/lesson.
    m.insert("question".to_string(), 0.5);
    m.insert("unknown".to_string(), 1.0);
    m
}

fn default_decay_exempt_types() -> Vec<String> {
    vec![
        "decision".to_string(),
        "convention".to_string(),
        "pattern".to_string(),
        // Personalisation + learning — never decay these. A
        // 6-month-old preference is just as relevant as a 6-day-old
        // one. OMEGA exempts the equivalent types from its time-
        // decay floor.
        "preference".to_string(),
        "lesson".to_string(),
        "error".to_string(),
    ]
}

fn default_semantic_prefilter() -> usize {
    50
}

fn default_true() -> bool {
    true
}

fn default_graph_depth() -> u32 {
    1
}

fn default_graph_fact_cap() -> usize {
    50
}

fn default_time_decay_tau() -> u64 {
    // 90 days in milliseconds. Picked so a 60-day-old decision still
    // ranks at >50% weight (e^(-2/3) ≈ 0.51) and a fact older than a
    // year drops below 5% — enough to push stale claims behind fresh
    // ones without erasing them outright. Operators can dial this up
    // for archival wikis or down for fast-moving project notes.
    90 * 24 * 60 * 60 * 1000
}

fn default_semantic_index() -> String {
    // HNSW gives the bigger recall on multilingual / paraphrase
    // workloads (+12% R@10 on Korean MIRACL) and ties on English
    // synthetic data. The build cost at ingest time is sub-4s
    // even at 5500 facts (see docs/MEASUREMENTS.md and
    // the hnsw_timing benchmark). Operators on tiny wikis or
    // latency-bound English-only deployments can flip back to
    // "bm25" with `aidememo config set search.semantic_index bm25`.
    "hnsw".to_string()
}

fn default_auto_hybrid_min_bm25_hits() -> usize {
    1
}

fn default_auto_hybrid_min_top_score() -> f32 {
    1.0
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            default_limit: 10,
            min_trust: 0.0,
            bm25_weight: 1.0,
            semantic_weight: 1.0,
            semantic_prefilter: default_semantic_prefilter(),
            graph_prefilter: default_true(),
            graph_depth: default_graph_depth(),
            graph_fact_cap: default_graph_fact_cap(),
            semantic_index: default_semantic_index(),
            auto_hybrid: true,
            auto_hybrid_min_bm25_hits: default_auto_hybrid_min_bm25_hits(),
            auto_hybrid_min_top_score: default_auto_hybrid_min_top_score(),
            auto_hybrid_cjk: default_true(),
            weight_by_confidence: default_true(),
            time_decay_tau_ms: default_time_decay_tau(),
            use_adapter: default_true(),
            fact_type_weights: default_fact_type_weights(),
            decay_exempt_types: default_decay_exempt_types(),
            entity_centrality_weight: default_entity_centrality_weight(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LintConfig {
    /// Minimum inbound links for an entity to not be considered orphan.
    pub orphan_threshold: u32,
    /// Number of days before an entity/fact is considered stale.
    pub stale_days: u32,
    /// Trigram similarity threshold for duplicate detection.
    pub duplicate_similarity: f32,
}

impl Default for LintConfig {
    fn default() -> Self {
        Self {
            orphan_threshold: 0,
            stale_days: 90,
            duplicate_similarity: 0.9,
        }
    }
}

/// Optional cross-encoder reranker that runs after RRF fusion in
/// `hybrid_search`. Default state is "disabled" — `provider = ""`.
/// Set `rerank.provider = "tei"` and `rerank.endpoint = ...` to
/// enable.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RerankConfig {
    /// Reranker provider name. Empty string disables reranking.
    /// Currently only `"tei"` (HuggingFace text-embeddings-inference,
    /// `/rerank` endpoint) is supported.
    #[serde(default)]
    pub provider: String,
    /// Base URL of the reranker server. The `/rerank` path is added
    /// internally; both `http://host:8081` and the explicit
    /// `http://host:8081/rerank` form are accepted.
    #[serde(default)]
    pub endpoint: String,
    /// Reranker model id (e.g. `BAAI/bge-reranker-base`). Free-form;
    /// shown in the doctor / health output and not validated.
    #[serde(default)]
    pub model: String,
    /// Env var name that holds an `Authorization: Bearer ...` token
    /// for the reranker endpoint. Empty means no auth header.
    #[serde(default)]
    pub api_key_env: String,
    /// How many of the top RRF candidates to send to the reranker.
    /// Cross-encoders cost roughly 10 ms per pair on Metal-accelerated
    /// TEI, ~50 ms per pair under Docker amd64 emulation, so the
    /// per-search rerank tax is `top_k × per-pair-cost` — see
    /// `docs/MEASUREMENTS.md` for the measured curve.
    /// Default 8 is a compromise: it adds ~80 ms p50 on a native
    /// Apple Silicon host while still polishing the head of the
    /// list. Bump to 16/32 for recall-heavy work where the latency
    /// budget allows. Note: TEI's `max_client_batch_size = 32` is
    /// the upstream cap unless the operator redeploys with a higher
    /// flag.
    #[serde(default = "default_rerank_top_k")]
    pub top_k: usize,
}

fn default_rerank_top_k() -> usize {
    8
}

impl Default for RerankConfig {
    fn default() -> Self {
        Self {
            provider: String::new(),
            endpoint: String::new(),
            model: String::new(),
            api_key_env: String::new(),
            top_k: default_rerank_top_k(),
        }
    }
}

/// LLM-aided fact extraction config. Drives the optional `provider =
/// "openai"` (or any OpenAI-compatible chat completions endpoint) path
/// in `extract_candidates_llm`. The heuristic extractor is always
/// available and is the default when `provider` is empty.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ExtractConfig {
    /// Provider name. Empty (default) = heuristic only. Currently
    /// `"openai"` enables LLM extraction via the chat completions
    /// `response_format = json_object` endpoint.
    #[serde(default)]
    pub provider: String,
    /// Base URL of the chat completions endpoint. Defaults to
    /// `https://api.openai.com/v1` when empty. Set to a self-hosted
    /// or proxy host for OpenAI-compatible servers.
    #[serde(default)]
    pub endpoint: String,
    /// Model id passed in the request body. `gpt-4o-mini` is the
    /// recommended default — ~$0.0001 per ~1000-char extraction.
    #[serde(default = "default_extract_model")]
    pub model: String,
    /// Env var name that holds the API key. Defaults to
    /// `OPENAI_API_KEY`. Empty value means no auth header.
    #[serde(default = "default_extract_api_key_env")]
    pub api_key_env: String,
    /// Cap on the number of candidates returned. Mirrors the
    /// heuristic extractor's `max_candidates` ceiling so callers see
    /// a uniform shape.
    #[serde(default = "default_extract_max_candidates")]
    pub max_candidates: usize,
    /// Maximum output tokens to request from the LLM. The JSON object
    /// is bounded by `max_candidates × ~80 tokens/candidate`, plus
    /// envelope. 800 is comfortable for the default 20 candidates.
    #[serde(default = "default_extract_max_tokens")]
    pub max_tokens: u32,
}

fn default_extract_model() -> String {
    "gpt-4o-mini".to_string()
}

fn default_extract_api_key_env() -> String {
    "OPENAI_API_KEY".to_string()
}

fn default_extract_max_candidates() -> usize {
    20
}

fn default_extract_max_tokens() -> u32 {
    800
}

impl Default for ExtractConfig {
    fn default() -> Self {
        Self {
            provider: String::new(),
            endpoint: String::new(),
            model: default_extract_model(),
            api_key_env: default_extract_api_key_env(),
            max_candidates: default_extract_max_candidates(),
            max_tokens: default_extract_max_tokens(),
        }
    }
}

/// Write-time privacy filtering config. Drives an optional local sidecar
/// that returns OpenAI Privacy Filter-compatible spans. Empty `provider`
/// means disabled, preserving the zero-token default write path.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PrivacyConfig {
    /// Provider name. Empty disables the guard. Supported value:
    /// `"openai-privacy-filter"` (alias: `"opf"`).
    #[serde(default)]
    pub provider: String,
    /// Action mode: `"report"` keeps content unchanged, `"redact"` blocks
    /// `block_labels` and masks `redact_labels`, `"block"` rejects writes
    /// containing `block_labels` or `redact_labels`.
    #[serde(default = "default_privacy_mode")]
    pub mode: String,
    /// Local sidecar endpoint. If this is a base URL, `/filter` is appended.
    #[serde(default)]
    pub endpoint: String,
    /// Optional env var containing a bearer token for the sidecar.
    #[serde(default)]
    pub api_key_env: String,
    /// Labels that should reject a write in `redact` or `block` mode.
    #[serde(default = "default_privacy_block_labels")]
    pub block_labels: Vec<String>,
    /// Labels that are masked in `redact` mode and rejected in `block` mode.
    #[serde(default = "default_privacy_redact_labels")]
    pub redact_labels: Vec<String>,
    /// Labels that are only surfaced for review by default.
    #[serde(default = "default_privacy_review_labels")]
    pub review_labels: Vec<String>,
    /// Whether future write responses should include label/count summaries.
    /// The core guard never stores original detected spans.
    #[serde(default = "default_true")]
    pub store_summary: bool,
}

fn default_privacy_mode() -> String {
    "report".to_string()
}

fn default_privacy_block_labels() -> Vec<String> {
    vec!["secret".to_string()]
}

fn default_privacy_redact_labels() -> Vec<String> {
    vec![
        "private_email".to_string(),
        "private_phone".to_string(),
        "private_address".to_string(),
        "account_number".to_string(),
        "private_url".to_string(),
        "private_date".to_string(),
    ]
}

fn default_privacy_review_labels() -> Vec<String> {
    vec!["private_person".to_string()]
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            provider: String::new(),
            mode: default_privacy_mode(),
            endpoint: String::new(),
            api_key_env: String::new(),
            block_labels: default_privacy_block_labels(),
            redact_labels: default_privacy_redact_labels(),
            review_labels: default_privacy_review_labels(),
            store_summary: true,
        }
    }
}

impl PrivacyConfig {
    pub fn enabled(&self) -> bool {
        !self.provider.trim().is_empty()
    }
}

fn parse_label_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect()
}

/// Memory-lifecycle config. Toggles the OMEGA-style write-time
/// behaviours that diverge from the historical aidememo "every fact_add
/// creates a new fact" semantics.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct LifecycleConfig {
    /// When true, `fact_add` of a `decision` or `convention` fact
    /// auto-supersedes any not-yet-superseded fact of the same type
    /// on the same entity. Mirrors OMEGA's "newer decision auto-
    /// resolves" behaviour. Default `false` for backward compat.
    #[serde(default)]
    pub auto_supersede_atomic_types: bool,
}

/// Rex terminal integration and multi-tab memory isolation config.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RexConfig {
    #[serde(default = "default_rex_role")]
    pub role: String,
    #[serde(default = "default_true")]
    pub tab_isolation: bool,
    #[serde(default)]
    pub host_id: String,
    #[serde(default)]
    pub primary_url: String,
    #[serde(default)]
    pub primary_rex_host: String,
}

fn default_rex_role() -> String {
    "local".to_string()
}

impl Default for RexConfig {
    fn default() -> Self {
        Self {
            role: default_rex_role(),
            tab_isolation: true,
            host_id: String::new(),
            primary_url: String::new(),
            primary_rex_host: String::new(),
        }
    }
}

impl Config {
    /// Resolve the store path for a named project.
    ///
    /// Returns `None` if the project doesn't exist; expands `~` to the home
    /// directory if present.
    pub fn project_path(&self, name: &str) -> Option<PathBuf> {
        self.projects.get(name).map(|p| expand_home(&p.path))
    }

    /// Resolve the store path that should be used when no `--store` / `--project`
    /// is given. Falls through `default_project` → `store.path`.
    pub fn default_store_path(&self) -> PathBuf {
        if let Some(name) = &self.default_project
            && let Some(p) = self.project_path(name)
        {
            return p;
        }
        expand_home(&self.store.path)
    }

    /// Load configuration from ~/.aidememo/config.toml.
    pub fn load() -> Result<Self> {
        let path = Self::config_path()?;
        Self::load_from(&path)
    }

    /// Load configuration from a specific path.
    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            // Return default config if file doesn't exist
            return Ok(Config::default());
        }

        let content = std::fs::read_to_string(path).map_err(|e| AideMemoError::ConfigRead {
            path: path.to_path_buf(),
            source: e,
        })?;

        toml::from_str(&content).map_err(|e| AideMemoError::ConfigParse {
            path: path.to_path_buf(),
            source: e,
        })
    }

    /// Save configuration to ~/.aidememo/config.toml.
    pub fn save(&self) -> Result<()> {
        let path = Self::config_path()?;
        self.save_to(&path)
    }

    /// Save configuration to a specific path.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        // Ensure parent directory exists
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| AideMemoError::ConfigRead {
                path: path.to_path_buf(),
                source: e,
            })?;
        }

        let content = toml::to_string_pretty(self)
            .map_err(|e| AideMemoError::Internal(format!("failed to serialize config: {e}")))?;

        std::fs::write(path, content).map_err(|e| AideMemoError::ConfigRead {
            path: path.to_path_buf(),
            source: e,
        })
    }

    /// Get the configuration file path.
    fn config_path() -> Result<PathBuf> {
        let home = dirs::home_dir()
            .ok_or_else(|| AideMemoError::InvalidInput("cannot find home directory".to_string()))?;
        Ok(home.join(".aidememo").join("config.toml"))
    }

    /// Get a config value by key path (e.g., "model.name").
    pub fn get(&self, key: &str) -> Option<String> {
        let (section, field) = key.split_once('.')?;
        match section {
            "store" => self.store.get(field),
            "model" => self.model.get(field),
            "search" => self.search.get(field),
            "lint" => self.lint.get(field),
            "rerank" => self.rerank.get(field),
            "extract" => self.extract.get(field),
            "privacy" => self.privacy.get(field),
            "lifecycle" => self.lifecycle.get(field),
            "rex" => self.rex.get(field),
            _ => None,
        }
    }

    /// Set a config value by key path.
    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        let Some((section, field)) = key.split_once('.') else {
            return Err(AideMemoError::ConfigKeyNotFound(key.to_string()));
        };
        match section {
            "store" => self.store.set(field, value),
            "model" => self.model.set(field, value),
            "search" => self.search.set(field, value),
            "lint" => self.lint.set(field, value),
            "rerank" => self.rerank.set(field, value),
            "extract" => self.extract.set(field, value),
            "privacy" => self.privacy.set(field, value),
            "lifecycle" => self.lifecycle.set(field, value),
            "rex" => self.rex.set(field, value),
            _ => Err(AideMemoError::ConfigKeyNotFound(key.to_string())),
        }
    }
}

fn parse_kind<T: std::str::FromStr>(value: &str, kind: &str) -> Result<T> {
    value
        .parse()
        .map_err(|_| AideMemoError::InvalidInput(format!("invalid {kind}: {value}")))
}

fn parse_field<T: std::str::FromStr>(value: &str, field: &str) -> Result<T>
where
    T::Err: std::fmt::Display,
{
    value
        .parse()
        .map_err(|e| AideMemoError::InvalidInput(format!("{field}: {e}")))
}

macro_rules! config_get_arm {
    ($self:ident, $field:ident, str) => {
        Some($self.$field.clone())
    };
    ($self:ident, $field:ident, trim_str) => {
        Some($self.$field.clone())
    };
    ($self:ident, $field:ident, labels) => {
        Some($self.$field.join(","))
    };
    ($self:ident, $field:ident, $_:tt) => {
        Some($self.$field.to_string())
    };
}

macro_rules! config_set_arm {
    ($self:ident, $field:ident, $section:literal, $key:literal, $value:ident, str) => {{
        $self.$field = $value.to_string();
        Ok(())
    }};
    ($self:ident, $field:ident, $section:literal, $key:literal, $value:ident, trim_str) => {{
        $self.$field = $value.trim().to_string();
        Ok(())
    }};
    ($self:ident, $field:ident, $section:literal, $key:literal, $value:ident, labels) => {{
        $self.$field = parse_label_list($value);
        Ok(())
    }};
    ($self:ident, $field:ident, $section:literal, $key:literal, $value:ident, bool_kind) => {{
        $self.$field = parse_kind($value, "boolean")?;
        Ok(())
    }};
    ($self:ident, $field:ident, $section:literal, $key:literal, $value:ident, int_kind) => {{
        $self.$field = parse_kind($value, "integer")?;
        Ok(())
    }};
    ($self:ident, $field:ident, $section:literal, $key:literal, $value:ident, float_kind) => {{
        $self.$field = parse_kind($value, "float")?;
        Ok(())
    }};
    ($self:ident, $field:ident, $section:literal, $key:literal, $value:ident, field) => {{
        $self.$field = parse_field($value, concat!($section, ".", $key))?;
        Ok(())
    }};
    ($self:ident, $field:ident, $section:literal, $key:literal, $value:ident, trim_field) => {{
        $self.$field = parse_field($value.trim(), concat!($section, ".", $key))?;
        Ok(())
    }};
    ($self:ident, $field:ident, $section:literal, $key:literal, $value:ident, $custom:expr) => {{ $custom($self, $value) }};
}

macro_rules! impl_config_section {
    ($ty:ty, $section:literal, { $($key:literal => $field:ident : $kind:tt),* $(,)? }) => {
        impl $ty {
            fn get(&self, key: &str) -> Option<String> {
                match key {
                    $($key => config_get_arm!(self, $field, $kind),)*
                    _ => None,
                }
            }

            fn set(&mut self, key: &str, value: &str) -> Result<()> {
                match key {
                    $($key => config_set_arm!(self, $field, $section, $key, value, $kind),)*
                    _ => Err(AideMemoError::ConfigKeyNotFound(format!(
                        "{}.{}",
                        $section, key
                    ))),
                }
            }
        }
    };
}

fn set_store_backend(cfg: &mut StoreConfig, value: &str) -> Result<()> {
    let normalized = value.trim().to_lowercase();
    match normalized.as_str() {
        "" | "sqlite" => cfg.backend = "sqlite".to_string(),
        "libsqlite" => cfg.backend = normalized,
        "redb" => {
            return Err(AideMemoError::InvalidInput(
                "store.backend = redb is no longer supported; use 'sqlite' for the local SQLite backend".to_string(),
            ));
        }
        "libsql" => {
            return Err(AideMemoError::InvalidInput(
                "store.backend = libsql is not supported yet; use 'sqlite' for the local SQLite backend".to_string(),
            ));
        }
        _ => {
            return Err(AideMemoError::InvalidInput(format!(
                "store.backend must be 'sqlite' or 'libsqlite', got '{value}'"
            )));
        }
    }
    Ok(())
}

fn set_store_durability(cfg: &mut StoreConfig, value: &str) -> Result<()> {
    let normalized = value.to_lowercase();
    match normalized.as_str() {
        "immediate" | "eventual" => {
            cfg.durability = normalized;
            Ok(())
        }
        _ => Err(AideMemoError::InvalidInput(format!(
            "store.durability must be 'immediate' or 'eventual', got '{value}'"
        ))),
    }
}

fn set_store_lock_retry_ms(cfg: &mut StoreConfig, value: &str) -> Result<()> {
    cfg.lock_retry_ms = value.parse().map_err(|_| {
        AideMemoError::InvalidInput(format!(
            "store.lock_retry_ms must be a non-negative integer, got '{value}'"
        ))
    })?;
    Ok(())
}

fn set_search_semantic_index(cfg: &mut SearchConfig, value: &str) -> Result<()> {
    let v = value.trim().to_ascii_lowercase();
    if v != "bm25" && v != "hnsw" {
        return Err(AideMemoError::InvalidInput(format!(
            "search.semantic_index must be 'bm25' or 'hnsw', got '{value}'"
        )));
    }
    cfg.semantic_index = v;
    Ok(())
}

fn set_search_min_top_score(cfg: &mut SearchConfig, value: &str) -> Result<()> {
    let score: f32 = parse_kind(value, "float")?;
    if score < 0.0 {
        return Err(AideMemoError::InvalidInput(format!(
            "search.auto_hybrid_min_top_score must be >= 0, got '{value}'"
        )));
    }
    cfg.auto_hybrid_min_top_score = score;
    Ok(())
}

fn set_rerank_provider(cfg: &mut RerankConfig, value: &str) -> Result<()> {
    let v = value.trim().to_string();
    if !matches!(v.as_str(), "" | "tei" | "text-embeddings-inference") {
        return Err(AideMemoError::InvalidInput(format!(
            "rerank.provider must be one of [\"\", \"tei\"], got '{value}'"
        )));
    }
    cfg.provider = v;
    Ok(())
}

fn set_privacy_provider(cfg: &mut PrivacyConfig, value: &str) -> Result<()> {
    let v = value.trim().to_ascii_lowercase();
    if !matches!(v.as_str(), "" | "openai-privacy-filter" | "opf") {
        return Err(AideMemoError::InvalidInput(format!(
            "privacy.provider must be one of [\"\", \"openai-privacy-filter\", \"opf\"], got '{value}'"
        )));
    }
    cfg.provider = v;
    Ok(())
}

fn set_privacy_mode(cfg: &mut PrivacyConfig, value: &str) -> Result<()> {
    let v = value.trim().to_ascii_lowercase();
    if !matches!(v.as_str(), "report" | "redact" | "block") {
        return Err(AideMemoError::InvalidInput(format!(
            "privacy.mode must be 'report', 'redact', or 'block', got '{value}'"
        )));
    }
    cfg.mode = v;
    Ok(())
}

fn set_rex_role(cfg: &mut RexConfig, value: &str) -> Result<()> {
    let v = value.trim().to_ascii_lowercase();
    if !matches!(v.as_str(), "local" | "primary" | "client") {
        return Err(AideMemoError::InvalidInput(format!(
            "rex.role must be 'local', 'primary', or 'client', got '{value}'"
        )));
    }
    cfg.role = v;
    Ok(())
}

impl_config_section!(StoreConfig, "store", {
    "backend" => backend: set_store_backend,
    "path" => path: str,
    "durability" => durability: set_store_durability,
    "lock_retry_ms" => lock_retry_ms: set_store_lock_retry_ms,
});

impl_config_section!(ModelConfig, "model", {
    "provider" => provider: str,
    "name" => name: str,
    "download_dir" => download_dir: str,
    "cache_dir" => cache_dir: str,
    "auto_download" => auto_download: bool_kind,
    "endpoint" => endpoint: str,
    "api_key_env" => api_key_env: str,
    "dimension" => dimension: int_kind,
    "query_prefix" => query_prefix: str,
    "document_prefix" => document_prefix: str,
    "quantize" => quantize: bool_kind,
});

impl_config_section!(SearchConfig, "search", {
    "default_limit" => default_limit: int_kind,
    "min_trust" => min_trust: float_kind,
    "bm25_weight" => bm25_weight: float_kind,
    "semantic_weight" => semantic_weight: float_kind,
    "semantic_prefilter" => semantic_prefilter: int_kind,
    "graph_prefilter" => graph_prefilter: bool_kind,
    "graph_depth" => graph_depth: int_kind,
    "graph_fact_cap" => graph_fact_cap: int_kind,
    "semantic_index" => semantic_index: set_search_semantic_index,
    "auto_hybrid" => auto_hybrid: bool_kind,
    "auto_hybrid_min_bm25_hits" => auto_hybrid_min_bm25_hits: int_kind,
    "auto_hybrid_min_top_score" => auto_hybrid_min_top_score: set_search_min_top_score,
    "auto_hybrid_cjk" => auto_hybrid_cjk: bool_kind,
});

impl_config_section!(LintConfig, "lint", {
    "orphan_threshold" => orphan_threshold: int_kind,
    "stale_days" => stale_days: int_kind,
    "duplicate_similarity" => duplicate_similarity: float_kind,
});

impl_config_section!(RerankConfig, "rerank", {
    "provider" => provider: set_rerank_provider,
    "endpoint" => endpoint: trim_str,
    "model" => model: trim_str,
    "api_key_env" => api_key_env: trim_str,
    "top_k" => top_k: trim_field,
});

impl_config_section!(ExtractConfig, "extract", {
    "provider" => provider: str,
    "endpoint" => endpoint: str,
    "model" => model: str,
    "api_key_env" => api_key_env: str,
    "max_candidates" => max_candidates: field,
    "max_tokens" => max_tokens: field,
});

impl_config_section!(PrivacyConfig, "privacy", {
    "provider" => provider: set_privacy_provider,
    "mode" => mode: set_privacy_mode,
    "endpoint" => endpoint: trim_str,
    "api_key_env" => api_key_env: trim_str,
    "block_labels" => block_labels: labels,
    "redact_labels" => redact_labels: labels,
    "review_labels" => review_labels: labels,
    "store_summary" => store_summary: trim_field,
});

impl_config_section!(LifecycleConfig, "lifecycle", {
    "auto_supersede_atomic_types" => auto_supersede_atomic_types: field,
});

impl_config_section!(RexConfig, "rex", {
    "role" => role: set_rex_role,
    "tab_isolation" => tab_isolation: trim_field,
    "host_id" => host_id: trim_str,
    "primary_url" => primary_url: trim_str,
    "primary_rex_host" => primary_rex_host: trim_str,
});

/// Expand a leading `~` in a path string to the user's home directory.
fn expand_home(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(s)
}

/// Simple helper to get home directory.
mod dirs {
    use std::path::PathBuf;

    pub fn home_dir() -> Option<PathBuf> {
        std::env::var("HOME")
            .ok()
            .map(PathBuf::from)
            .or_else(|| std::env::var("USERPROFILE").ok().map(PathBuf::from))
    }
}
