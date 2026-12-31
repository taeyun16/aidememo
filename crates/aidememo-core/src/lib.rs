//! AideMemo — local-first memory SDK for coding agents.

pub mod adapt;
pub mod config;
pub mod error;
pub mod extract;
pub mod graph;
pub mod ingest;
pub mod lint;
pub mod privacy;
pub mod search;
pub mod sqlite_store;
pub mod sync;
pub mod types;
mod workflow;

pub use extract::relations;
pub use extract::structured as extract_structured;
pub use search::embedding;
#[cfg(feature = "semantic")]
pub use search::{rerank, vector_index};
pub use sqlite_store::migrate;
pub use sync::{backup, branch};

/// Cold-tier archive path helpers.
pub mod archive {
    use std::path::{Path, PathBuf};

    /// Compute the cold-tier db path for a hot db file and selected backend.
    pub fn cold_path_for_backend(hot_path: &Path, _backend: &str) -> PathBuf {
        let mut s = hot_path.as_os_str().to_os_string();
        s.push(".cold.sqlite");
        PathBuf::from(s)
    }
}

/// Centralised wall-clock helpers.
pub mod time {
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Return the current epoch in milliseconds, honouring the `AIDEMEMO_NOW_MS`
    /// override when set.
    pub fn current_epoch_ms() -> u64 {
        if let Ok(v) = std::env::var("AIDEMEMO_NOW_MS")
            && let Ok(n) = v.parse::<u64>()
        {
            return n;
        }
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

use parking_lot::RwLock;
use std::path::Path;
use std::sync::Arc;

#[cfg(feature = "semantic")]
use std::sync::OnceLock;
#[cfg(feature = "semantic")]
use std::time::{Duration, Instant};

pub use config::{Config, InstallationConfig, ProjectConfig, RexConfig};
pub use error::{AideMemoError, ErrorCategory, Result};
pub use ingest::{IngestStats, ParsedFile, Section, Wikilink};

// Re-export ulid for external use
pub use ulid;

use graph::Graph;
use sqlite_store::SqliteStore;

#[cfg(feature = "semantic")]
struct CachedProvider {
    model: Arc<dyn embedding::EmbeddingProvider>,
    last_used: Instant,
}

/// AideMemo instance.
///
/// Thread-safe, can be shared across multiple operations.
pub struct AideMemo {
    store: Arc<RwLock<SqliteStore>>,
    /// Absolute path to the store file. Captured at `open` time so
    /// sidecars (HNSW index, i8 quant cache, etc.) live next to it
    /// regardless of how the caller spelled the path.
    store_path: std::path::PathBuf,
    config: Arc<Config>,
    /// Serialize fallible initialization and timestamp updates, never inference.
    #[cfg(feature = "semantic")]
    provider: Arc<parking_lot::Mutex<Option<CachedProvider>>>,
    /// LRU of recently-seen query embeddings.
    #[cfg(feature = "semantic")]
    query_embed_cache: Arc<parking_lot::Mutex<lru::LruCache<String, Vec<f32>>>>,
    /// In-memory cache of fact embeddings, quantized to i8.
    #[cfg(feature = "semantic")]
    fact_embed_cache: Arc<
        parking_lot::RwLock<std::collections::HashMap<types::FactId, search::QuantizedEmbedding>>,
    >,
    /// HNSW ANN index over fact embeddings.
    #[cfg(feature = "semantic")]
    vector_index: Arc<parking_lot::RwLock<Option<vector_index::HnswIndex>>>,
    /// Optional cross-encoder reranker that runs after RRF fusion.
    #[cfg(feature = "semantic")]
    reranker: OnceLock<Option<Arc<dyn rerank::Reranker>>>,
    /// Cold-tier sibling. Lazy-opened on first archive_facts /
    /// include_archive search call.
    cold_sibling: parking_lot::Mutex<Option<Arc<AideMemo>>>,
    /// True for cold-tier AideMemos so they refuse nested archives.
    is_cold: bool,
}

impl AideMemo {
    // === Lifecycle ===

    /// Open or create an AideMemo store at the given path.
    ///
    /// # Errors
    /// Returns an error if opening or migrating the SQLite store fails.
    pub fn open(path: &Path, config: Config) -> Result<Self> {
        Self::open_inner(path, config, false)
    }

    fn open_inner(path: &Path, config: Config, is_cold: bool) -> Result<Self> {
        let store = SqliteStore::open(path, config.clone())?;
        Ok(Self {
            store: Arc::new(RwLock::new(store)),
            store_path: path.to_path_buf(),
            config: Arc::new(config),
            #[cfg(feature = "semantic")]
            provider: Arc::default(),
            #[cfg(feature = "semantic")]
            query_embed_cache: Arc::new(parking_lot::Mutex::new(lru::LruCache::new(
                std::num::NonZeroUsize::new(256).expect("non-zero"),
            ))),
            #[cfg(feature = "semantic")]
            fact_embed_cache: Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new())),
            #[cfg(feature = "semantic")]
            vector_index: Arc::new(parking_lot::RwLock::new(None)),
            #[cfg(feature = "semantic")]
            reranker: OnceLock::new(),
            cold_sibling: parking_lot::Mutex::new(None),
            is_cold,
        })
    }

    /// Return a cloned snapshot of the effective [`Config`].
    pub fn config_snapshot(&self) -> Config {
        (*self.config).clone()
    }

    /// Lazy-open the cold-tier sibling AideMemo. Returns the same
    /// `Arc<AideMemo>` on every call; opens the backend-specific cold file
    /// and runs schema init the first time. Returns `None` when
    /// called on a cold AideMemo (cold's-cold is forbidden).
    pub fn cold(&self) -> Result<Option<Arc<AideMemo>>> {
        if self.is_cold {
            return Ok(None);
        }
        let mut guard = self.cold_sibling.lock();
        if let Some(c) = guard.as_ref() {
            return Ok(Some(c.clone()));
        }
        let cold_path = self.store.read().cold_store_path();
        let mut cfg = (*self.config).clone();
        cfg.store.path = cold_path.to_string_lossy().into_owned();
        let cold = AideMemo::open_inner(&cold_path, cfg, true)?;
        // Both tiers have the same model configuration. Keep the indexes
        // and fact caches separate, but load only one copy of the weights.
        #[cfg(feature = "semantic")]
        let cold = AideMemo {
            provider: Arc::clone(&self.provider),
            ..cold
        };
        let arc = Arc::new(cold);
        *guard = Some(arc.clone());
        Ok(Some(arc))
    }

    /// Lazy-load (or return) the configured reranker. Returns `None`
    /// when reranking is disabled in config (`rerank.provider = ""`)
    /// or when the reranker construction failed — in the latter case
    /// we cache the `None` so we don't keep retrying every search.
    #[cfg(feature = "semantic")]
    fn reranker(&self) -> Option<Arc<dyn rerank::Reranker>> {
        if let Some(slot) = self.reranker.get() {
            return slot.clone();
        }
        let resolved = match rerank::load_reranker(&self.config) {
            Ok(Some(r)) => Some(Arc::from(r)),
            Ok(None) => None,
            Err(e) => {
                tracing::warn!("reranker disabled — failed to construct: {e}");
                None
            }
        };
        let _ = self.reranker.set(resolved.clone());
        resolved
    }

    /// Detect external commits on a long-lived read connection. Compare values
    /// only on this same handle. Writes through this handle do not increment it.
    ///
    /// # Errors
    /// Returns an error if SQLite cannot read its data version.
    pub fn data_version(&self) -> Result<i64> {
        self.store.read().data_version()
    }

    /// Execute a read-only SQL analytics query against the SQLite store.
    ///
    /// # Errors
    /// Returns `InvalidInput` on blank SQL, syntax errors, or write attempts.
    pub fn query_sql(&self, sql: &str, max_rows: usize) -> Result<SqlQueryResult> {
        self.store.read().query_sql(sql, max_rows)
    }

    /// Return native SQLite analytics statistics.
    ///
    /// # Errors
    /// Returns an error if SQLite count queries fail.
    pub fn analytics_stats(&self) -> Result<AnalyticsStats> {
        self.store.read().analytics_stats()
    }

    /// Rebuild persistent FTS5 indexes and return updated analytics stats.
    ///
    /// # Errors
    /// Returns an error if rebuilding FTS5 or reading stats fails.
    pub fn analytics_rebuild(&self) -> Result<AnalyticsStats> {
        self.store.write().fts_rebuild()?;
        self.store.read().analytics_stats()
    }

    /// A failed load leaves the cache empty so a later call can retry.
    #[cfg(feature = "semantic")]
    fn embed_provider(&self) -> Result<Arc<dyn embedding::EmbeddingProvider>> {
        let mut slot = self.provider.lock();
        if let Some(cached) = slot.as_mut() {
            cached.last_used = Instant::now();
            return Ok(Arc::clone(&cached.model));
        }
        let model = Arc::from(embedding::load_provider(&self.config)?);
        *slot = Some(CachedProvider {
            model: Arc::clone(&model),
            last_used: Instant::now(),
        });
        Ok(model)
    }

    /// Return the model's remaining idle budget, or None if no model is cached.
    /// A shared process can retire at expiry to reclaim allocator pages as well.
    #[cfg(feature = "semantic")]
    pub fn embedding_idle_remaining(&self, idle: Duration) -> Option<Duration> {
        let slot = self.provider.lock();
        Some(idle.saturating_sub(slot.as_ref()?.last_used.elapsed()))
    }

    /// Drop idle embedding models between requests, retaining the store and indexes.
    /// Returns the time until the next expiry, or None if no timer is needed.
    /// Both tiers refresh the same deadline. Active users retain their Arc.
    #[cfg(feature = "semantic")]
    pub fn release_idle_embeddings(&mut self, idle: Duration) -> Option<Duration> {
        let mut slot = self.provider.lock();
        let remaining = idle.saturating_sub(slot.as_ref()?.last_used.elapsed());
        if !remaining.is_zero() {
            return Some(remaining);
        }
        let expired = slot.take();
        drop(slot);
        drop(expired);
        tracing::debug!("released idle embedding provider");
        None
    }

    /// Where the HNSW sidecar lives. Sits next to the store file
    /// (using the path the caller passed to `open`, not the config
    /// path which may be a default placeholder).
    #[cfg(feature = "semantic")]
    fn hnsw_sidecar_path(&self) -> std::path::PathBuf {
        self.store_path.with_extension("hnsw.bin")
    }

    /// Embed an arbitrary string via the configured provider.
    /// Public surface so callers (e.g. the bench harness) can use the
    /// same model aidememo uses for hybrid search to score per-fact relevance
    /// against a query — no need to instantiate their own embedder.
    /// Returns an error if `semantic` feature is off or the provider
    /// fails to load.
    #[cfg(feature = "semantic")]
    pub fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let provider = self.embed_provider()?;
        provider.embed(text)
    }

    /// Preload the semantic provider and, when configured, the HNSW sidecar.
    /// Long-lived servers call this at startup so the first semantic search
    /// doesn't pay the model cold-load cost on the user's request path.
    #[cfg(feature = "semantic")]
    pub fn semantic_prewarm(&self) -> Result<()> {
        let provider = self.embed_provider()?;
        if self.config.search.semantic_index == "hnsw" {
            let _ = self.vector_index_get(provider.as_ref());
        }
        Ok(())
    }

    /// Cosine similarity between two equal-length embedding vectors.
    /// Returns 0 when either vector has zero norm. Pure-Rust scalar
    /// loop — kept here so bench / tooling can stay dependency-free.
    pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
        if a.len() != b.len() || a.is_empty() {
            return 0.0;
        }
        let mut dot = 0.0_f32;
        let mut na = 0.0_f32;
        let mut nb = 0.0_f32;
        for i in 0..a.len() {
            dot += a[i] * b[i];
            na += a[i] * a[i];
            nb += b[i] * b[i];
        }
        if na == 0.0 || nb == 0.0 {
            return 0.0;
        }
        dot / (na.sqrt() * nb.sqrt())
    }

    /// Get-or-load-or-build the HNSW index. Three paths:
    ///   1. already loaded → return Arc clone
    ///   2. sidecar exists + model matches → load from disk
    ///   3. otherwise → return None (caller falls back to BM25 prefilter)
    ///
    /// Loading is cheap (bincode of a graph + Vec<f32> table). This
    /// is the lazy entry point — `vector_index_rebuild` is the
    /// explicit one.
    #[cfg(feature = "semantic")]
    fn vector_index_get(
        &self,
        provider: &dyn embedding::EmbeddingProvider,
    ) -> Option<std::sync::Arc<parking_lot::RwLock<Option<vector_index::HnswIndex>>>> {
        // Already loaded?
        if self.vector_index.read().is_some() {
            return Some(self.vector_index.clone());
        }
        // Try sidecar
        let path = self.hnsw_sidecar_path();
        match vector_index::HnswIndex::load_from(&path) {
            Ok(Some(idx)) if idx.matches_provider(&provider.name(), provider.dimension()) => {
                *self.vector_index.write() = Some(idx);
                Some(self.vector_index.clone())
            }
            _ => None,
        }
    }

    /// Fast readiness check for auto-hybrid promotion. The default semantic
    /// index is HNSW, so promoting without a sidecar would load the embedding
    /// provider and then fall back to the slower BM25-prefilter semantic path.
    /// Keep the default search path cheap unless an operator has explicitly
    /// selected `search.semantic_index=bm25` or built the HNSW sidecar.
    #[cfg(feature = "semantic")]
    fn auto_hybrid_semantic_ready(&self) -> bool {
        if self.config.search.semantic_index != "hnsw" {
            return true;
        }
        self.vector_index.read().is_some() || self.hnsw_sidecar_path().is_file()
    }

    /// Build the HNSW index from every fact in the store, persist
    /// it as `wiki.hnsw.bin`, and replace the in-memory copy.
    /// Idempotent + safe to call repeatedly; cost is dominated by
    /// the embedding inference (≈1 ms per fact for model2vec, much
    /// more for HTTP-based providers).
    ///
    /// Reuses cached vectors from an existing sidecar when the
    /// model and dimension still match — embedding inference is the
    /// most expensive stage (~38% of rebuild on 5500-fact corpora),
    /// so reusing untouched fact embeddings drops a no-op rebuild
    /// from 3.7s to ~2.3s for model2vec providers and proportionally
    /// more for HTTP-served transformers.
    #[cfg(feature = "semantic")]
    pub fn vector_index_rebuild(&self) -> Result<usize> {
        self.vector_index_rebuild_with_opts(types::VectorRebuildOpts::default())
            .map(|s| s.facts_indexed)
    }

    /// Same as `vector_index_rebuild`, but accepts options. Set
    /// `opts.current_only = true` after `consolidate_gac` / supersede
    /// passes to drop superseded facts from the rebuilt HNSW index —
    /// the most direct way to keep the index size proportional to the
    /// representative set instead of the raw fact count.
    ///
    /// Trade-off: when `current_only` is on, `as_of` historical
    /// searches that need a superseded fact will fall back to the
    /// BM25-only path (HNSW won't return it). Default off preserves
    /// the existing time-travel surface.
    #[cfg(feature = "semantic")]
    pub fn vector_index_rebuild_with_opts(
        &self,
        opts: types::VectorRebuildOpts,
    ) -> Result<types::VectorRebuildStats> {
        let provider = self.embed_provider()?;
        let all_facts = self.fact_list(FactListOpts {
            limit: None,
            ..Default::default()
        })?;
        let total = all_facts.len();
        let facts: Vec<_> = if opts.current_only {
            all_facts
                .into_iter()
                .filter(|f| f.superseded_at.is_none())
                .collect()
        } else {
            all_facts
        };
        let superseded_skipped = total - facts.len();

        if facts.is_empty() {
            *self.vector_index.write() = None;
            // Remove a stale sidecar if it exists; otherwise harmless.
            let _ = std::fs::remove_file(self.hnsw_sidecar_path());
            return Ok(types::VectorRebuildStats {
                facts_indexed: 0,
                superseded_skipped,
            });
        }

        // Pull cached vectors off the existing sidecar (if any) so we
        // only re-embed facts the cache hasn't seen. Mismatched model
        // / dim invalidates the whole cache — cosine across two
        // different embedding spaces is meaningless.
        let cached: std::collections::HashMap<types::FactId, Vec<f32>> = {
            let in_memory = self.vector_index.read();
            if let Some(idx) = in_memory.as_ref() {
                if idx.matches_provider(&provider.name(), provider.dimension()) {
                    idx.extract_vectors()
                } else {
                    std::collections::HashMap::new()
                }
            } else {
                drop(in_memory);
                vector_index::HnswIndex::load_from(&self.hnsw_sidecar_path())
                    .ok()
                    .flatten()
                    .filter(|idx| idx.matches_provider(&provider.name(), provider.dimension()))
                    .map(|idx| idx.extract_vectors())
                    .unwrap_or_default()
            }
        };

        let mut entries: Vec<(types::FactId, Vec<f32>)> = Vec::with_capacity(facts.len());
        let mut to_embed: Vec<(types::FactId, String)> = Vec::new();
        for fact in facts {
            if let Some(v) = cached.get(&fact.id) {
                entries.push((fact.id, v.clone()));
            } else {
                to_embed.push((fact.id, fact.content));
            }
        }

        if !to_embed.is_empty() {
            let texts: Vec<String> = to_embed.iter().map(|(_, t)| t.clone()).collect();
            let embeddings = provider.embed_document_batch(&texts)?;
            for ((id, _), v) in to_embed.into_iter().zip(embeddings) {
                entries.push((id, v));
            }
        }

        let count = entries.len();
        let idx = vector_index::HnswIndex::build(&provider.name(), provider.dimension(), entries);
        idx.save_to(&self.hnsw_sidecar_path())?;
        *self.vector_index.write() = Some(idx);
        Ok(types::VectorRebuildStats {
            facts_indexed: count,
            superseded_skipped,
        })
    }

    /// Close the AideMemo store.
    pub fn close(self) -> Result<()> {
        Ok(())
    }

    // === Entity Operations ===

    /// Add a new entity.
    pub fn entity_add(&self, input: EntityInput) -> Result<EntityId> {
        self.store.write().entity_add(input)
    }

    /// Get an entity by name.
    pub fn entity_get(&self, name: &str) -> Result<EntityRecord> {
        self.store.read().entity_get(name)
    }

    /// Get an entity by name when it is visible in an optional source
    /// namespace. `None` is identical to [`Self::entity_get`].
    pub fn entity_get_scoped(&self, name: &str, source_id: Option<&str>) -> Result<EntityRecord> {
        self.store.read().entity_get_scoped(name, source_id)
    }

    /// Get an entity by ID.
    pub fn entity_get_by_id(&self, id: EntityId) -> Result<EntityRecord> {
        self.store.read().entity_get_by_id(id)
    }

    /// Get an entity by id when it is visible in an optional source
    /// namespace. `None` is identical to [`Self::entity_get_by_id`].
    pub fn entity_get_by_id_scoped(
        &self,
        id: EntityId,
        source_id: Option<&str>,
    ) -> Result<EntityRecord> {
        self.store.read().entity_get_by_id_scoped(id, source_id)
    }

    /// Update an entity.
    pub fn entity_update(&self, name: &str, input: EntityUpdate) -> Result<()> {
        self.store.write().entity_update(name, input)
    }

    /// List entities with options.
    pub fn entity_list(&self, opts: ListOpts) -> Result<Vec<EntitySummary>> {
        self.store.read().entity_list(opts)
    }

    /// Load full entity records of one type.
    ///
    /// SQLite uses its structured type index and returns the records directly,
    /// avoiding the generic list path's fact counts and follow-up point reads.
    pub fn entity_records_by_type(&self, entity_type: &EntityType) -> Result<Vec<EntityRecord>> {
        self.store.read().entity_records_by_type(entity_type)
    }

    /// Load full entity records matching one type and every required tag.
    pub fn entity_records_by_type_and_tags(
        &self,
        entity_type: &EntityType,
        required_tags: &[String],
    ) -> Result<Vec<EntityRecord>> {
        self.store
            .read()
            .entity_records_by_type_and_tags(entity_type, required_tags)
    }

    /// List entities that have facts in an optional source namespace.
    /// Source filtering and source-local fact counts happen before pagination,
    /// preventing unrelated entities from displacing a bounded page.
    pub fn entity_list_scoped(
        &self,
        opts: ListOpts,
        source_id: Option<&str>,
    ) -> Result<Vec<EntitySummary>> {
        let Some(source_id) = source_id else {
            return self.entity_list(opts);
        };

        let store = self.store.read();
        let entities = store.entity_list(ListOpts {
            entity_type: opts.entity_type.clone(),
            min_facts: None,
            sort_by: types::EntitySort::Name,
            limit: None,
            offset: 0,
        })?;
        let mut scoped = Vec::with_capacity(entities.len());
        for mut entity in entities {
            let fact_count = store.count_entity_facts_scoped(&entity.id, Some(source_id))?;
            if fact_count == 0 || opts.min_facts.is_some_and(|minimum| fact_count < minimum) {
                continue;
            }
            entity.fact_count = fact_count;
            // Entity tags are global metadata without source provenance.
            entity.tags.clear();
            let updated_at = store.entity_get_by_id(entity.id)?.updated_at;
            scoped.push((entity, updated_at));
        }

        match opts.sort_by {
            types::EntitySort::Name => scoped.sort_by(|a, b| a.0.name.cmp(&b.0.name)),
            types::EntitySort::UpdatedAt => {
                scoped.sort_by_key(|(_, updated_at)| std::cmp::Reverse(*updated_at));
            }
            types::EntitySort::FactCount => {
                scoped.sort_by_key(|(entity, _)| std::cmp::Reverse(entity.fact_count));
            }
        }

        Ok(scoped
            .into_iter()
            .skip(opts.offset)
            .take(opts.limit.unwrap_or(usize::MAX))
            .map(|(entity, _)| entity)
            .collect())
    }

    /// Delete an entity.
    pub fn entity_delete(&self, name: &str) -> Result<()> {
        self.store.write().entity_delete(name)
    }

    /// Rename an entity (alias for entity_update with name change).
    pub fn entity_rename(&self, old_name: &str, new_name: &str) -> Result<()> {
        self.store.write().entity_update(
            old_name,
            EntityUpdate {
                name: Some(new_name.to_string()),
                ..Default::default()
            },
        )
    }

    /// Set the "compiled truth" summary prose for an entity.
    ///
    /// Pass `""` to clear an existing summary, or any non-empty text to set
    /// it. Updates `summary_updated_at` to now in either direction.
    pub fn entity_describe(&self, name: &str, summary: &str) -> Result<()> {
        self.store.write().entity_update(
            name,
            EntityUpdate {
                summary: Some(summary.to_string()),
                ..Default::default()
            },
        )
    }

    /// Add an alias to an entity.
    pub fn entity_alias_add(&self, name: &str, alias: &str) -> Result<()> {
        let record = self.store.read().entity_get(name)?;
        let mut updated_aliases = record.aliases;
        updated_aliases.push(alias.to_string());
        self.store.write().entity_update(
            name,
            EntityUpdate {
                aliases: Some(updated_aliases),
                ..Default::default()
            },
        )
    }

    /// Resolve entity ULID strings and an optional `session_id` entity into `FactInput::entity_ids`.
    pub fn resolve_fact_entities(
        &self,
        raw_entity_ids: Option<&[String]>,
        session_id: Option<&str>,
        source_id: Option<&str>,
    ) -> Result<Option<Vec<EntityId>>> {
        let mut ids = match raw_entity_ids {
            Some(raw) => raw
                .iter()
                .map(|s| {
                    EntityId::parse(s).ok_or_else(|| {
                        AideMemoError::InvalidInput(format!("invalid entity id: {s}"))
                    })
                })
                .collect::<Result<Vec<_>>>()?,
            None => Vec::new(),
        };
        if let Some(session_id) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
            let session_entity_id = self.entity_get_scoped(session_id, source_id)?.id;
            if !ids.contains(&session_entity_id) {
                ids.push(session_entity_id);
            }
        }
        Ok(if ids.is_empty() { None } else { Some(ids) })
    }

    /// Resolve an entity name (or alias) to an ID.
    pub fn resolve_entity(&self, name: &str) -> Result<EntityId> {
        self.store.read().resolve_entity(name)
    }

    /// Suggest similar entity names for fuzzy matching.
    pub fn suggest_similar_entities(&self, name: &str) -> Result<Vec<String>> {
        self.store.read().suggest_similar_entities(name)
    }

    // === Fact Operations ===

    /// Add a new fact.
    /// Run the heuristic conversation-to-fact extractor against a
    /// chunk of text. Returns ranked [`extract::ExtractCandidate`]s
    /// the agent can review before persisting via `fact_add_many`.
    /// See `crates/aidememo-core/src/extract.rs` for the scoring rules.
    pub fn extract_candidates(
        &self,
        text: &str,
        max_candidates: usize,
    ) -> Result<Vec<extract::ExtractCandidate>> {
        self.extract_candidates_scoped(text, max_candidates, None)
    }

    /// Run heuristic extraction using only entity names visible in an optional
    /// source namespace.
    pub fn extract_candidates_scoped(
        &self,
        text: &str,
        max_candidates: usize,
        source_id: Option<&str>,
    ) -> Result<Vec<extract::ExtractCandidate>> {
        let store = self.store.read();
        extract::extract_candidates_scoped(text, &store, max_candidates, source_id)
    }

    /// LLM-aided extractor — same return shape as
    /// [`Self::extract_candidates`], but routes through the chat
    /// completions endpoint configured by `extract.provider`. Returns
    /// an error if the provider is unset; callers should fall back to
    /// the heuristic in that case.
    #[cfg(feature = "semantic")]
    pub fn extract_candidates_llm(
        &self,
        text: &str,
        max_candidates: usize,
    ) -> Result<Vec<extract::ExtractCandidate>> {
        self.extract_candidates_llm_scoped(text, max_candidates, None)
    }

    /// Run LLM extraction without exposing entity names from neighbouring
    /// source namespaces in the remote model prompt.
    #[cfg(feature = "semantic")]
    pub fn extract_candidates_llm_scoped(
        &self,
        text: &str,
        max_candidates: usize,
        source_id: Option<&str>,
    ) -> Result<Vec<extract::ExtractCandidate>> {
        let store = self.store.read();
        extract::extract_candidates_llm_scoped(
            text,
            &store,
            &self.config.extract,
            max_candidates,
            source_id,
        )
    }

    /// Top-N currently-pinned (`pinned=true` AND not superseded)
    /// facts, sorted by `last_accessed_at` descending. The agent's
    /// "always loaded" tier — Letta-style memory hierarchy without
    /// the runtime.
    pub fn pinned_facts(&self, limit: usize) -> Result<Vec<types::FactRecord>> {
        self.store.read().pinned_facts(limit)
    }

    /// Top-N pinned facts in an optional source namespace. Filtering is
    /// applied before the limit so other namespaces cannot crowd out results.
    pub fn pinned_facts_scoped(
        &self,
        limit: usize,
        source_id: Option<&str>,
    ) -> Result<Vec<types::FactRecord>> {
        self.store.read().pinned_facts_scoped(limit, source_id)
    }

    /// Toggle the pinned flag on a single fact. Wraps `fact_update`
    /// with only the `pinned` field set so call sites don't have to
    /// build a full FactUpdate just to flip one boolean.
    pub fn fact_pin(&self, id: &FactId, pinned: bool) -> Result<()> {
        self.store.write().fact_update(
            id,
            types::FactUpdate {
                pinned: Some(pinned),
                ..Default::default()
            },
        )
    }

    pub fn add_fact(&self, input: FactInput) -> Result<FactId> {
        let input = self.prepare_fact_input(input)?;
        let id = self.store.write().fact_add(input)?;
        if self.config.lifecycle.auto_supersede_atomic_types {
            let _ = self.maybe_resolve_atomic_conflict(&id);
        }
        Ok(id)
    }

    /// If the just-inserted fact is an atomic type (decision /
    /// convention) attached to one or more entities, mark any other
    /// not-yet-superseded fact of the same type on the same entity
    /// as superseded by this new one. The intent: the agent's
    /// "current state" view of an entity (`current_only=true`) only
    /// ever shows the most recent decision per entity.
    ///
    /// Best-effort: errors are returned to the caller, but the new
    /// fact is already inserted, so callers may choose to log and
    /// continue.
    fn maybe_resolve_atomic_conflict(&self, new_id: &FactId) -> Result<()> {
        let new_fact = self.fact_get(new_id)?;
        // Skip when this insert was a dedup-collapsed return — the
        // returned id matches an existing record whose entities /
        // type we don't want to touch.
        let is_atomic = matches!(
            new_fact.fact_type,
            FactType::Decision | FactType::Convention
        );
        if !is_atomic || new_fact.entity_ids.is_empty() {
            return Ok(());
        }
        let mut to_supersede: Vec<FactId> = Vec::new();
        for entity_id in &new_fact.entity_ids {
            let opts = types::FactListOpts {
                fact_type: Some(new_fact.fact_type),
                entity_id: Some(*entity_id),
                min_confidence: None,
                source_id: new_fact.source_id.clone(),
                limit: None,
                offset: 0,
                since: None,
                until: None,
                current_only: true,
                as_of: None,
            };
            let candidates = self.store.read().fact_list(opts)?;
            for c in candidates {
                if c.id != *new_id
                    && c.source_id == new_fact.source_id
                    && !to_supersede.contains(&c.id)
                {
                    to_supersede.push(c.id);
                }
            }
        }
        if to_supersede.is_empty() {
            return Ok(());
        }
        for old in &to_supersede {
            self.fact_supersede(old, new_id)?;
        }
        Ok(())
    }

    /// Backwards-compatible alias for add_fact.
    pub fn fact_add(&self, input: FactInput) -> Result<FactId> {
        self.add_fact(input)
    }

    /// Insert N facts in one transaction.
    pub fn fact_add_many(&self, inputs: Vec<FactInput>) -> Result<Vec<FactId>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let inputs: Vec<FactInput> = inputs
            .into_iter()
            .map(|input| self.prepare_fact_input(input))
            .collect::<Result<Vec<_>>>()?;
        self.store.write().fact_add_many(inputs)
    }

    fn prepare_fact_input(&self, mut input: FactInput) -> Result<FactInput> {
        if input.fact_type.is_none() {
            input.fact_type = Some(extract::infer_fact_type(&input.content));
        }
        input.content = privacy::screen_fact_content(input.content, &self.config.privacy)?;
        Ok(input)
    }

    /// Get a fact by ID.
    pub fn fact_get(&self, id: &FactId) -> Result<FactRecord> {
        match self.store.read().fact_get(id) {
            Ok(fact) => Ok(fact),
            Err(hot_err) if !self.is_cold => {
                let cold_path =
                    archive::cold_path_for_backend(&self.store_path, &self.config.store.backend);
                if !cold_path.exists() {
                    return Err(hot_err);
                }
                match self.cold()? {
                    Some(cold) => cold.fact_get(id).or(Err(hot_err)),
                    None => Err(hot_err),
                }
            }
            Err(err) => Err(err),
        }
    }

    /// Fetch many facts by id, preserving input order and skipping missing ids.
    pub fn fact_get_many(&self, ids: &[FactId]) -> Result<Vec<FactRecord>> {
        self.store.read().fact_get_many(ids)
    }

    /// Get a fact by id only when it belongs to the optional source
    /// namespace. A mismatched source is reported as not found so scoped reads
    /// do not expose the neighbouring fact's contents.
    pub fn fact_get_scoped(&self, id: &FactId, source_id: Option<&str>) -> Result<FactRecord> {
        let fact = self.fact_get(id)?;
        if !types::source_scope_matches(fact.source_id.as_deref(), source_id) {
            return Err(AideMemoError::FactNotFound(id.to_string()));
        }
        Ok(fact)
    }

    /// Update a fact.
    pub fn fact_update(&self, id: &FactId, input: FactUpdate) -> Result<()> {
        self.store.write().fact_update(id, input)?;
        #[cfg(feature = "semantic")]
        {
            self.fact_embed_cache.write().remove(id);
        }
        Ok(())
    }

    /// Delete a fact.
    pub fn fact_delete(&self, id: &FactId) -> Result<()> {
        self.store.write().fact_delete(id)?;
        #[cfg(feature = "semantic")]
        {
            self.fact_embed_cache.write().remove(id);
        }
        Ok(())
    }

    /// Record feedback for a fact.
    pub fn fact_feedback(&self, id: &FactId, helpful: bool) -> Result<()> {
        self.store.write().fact_feedback(id, helpful)
    }

    /// Move facts from the hot store to the cold-tier archive (`<store>.cold.sqlite`).
    pub fn archive_facts(&self, fact_ids: &[FactId]) -> Result<usize> {
        if self.is_cold {
            return Err(AideMemoError::InvalidInput(
                "archive_facts called on a cold AideMemo (no nested archives)".into(),
            ));
        }
        let hot_ids = self.store.read().existing_fact_ids(fact_ids)?;
        if hot_ids.is_empty() {
            return Ok(0);
        }
        let cold = self.cold()?.ok_or_else(|| {
            AideMemoError::InvalidInput("archive_facts called without a cold sibling".into())
        })?;
        let mut store = self.store.write();
        let mut cold_store = cold.store.write();
        store.fact_archive_to(&mut cold_store, &hot_ids)
    }

    /// Link two current facts in the same source only if both still match
    /// the caller's snapshots. A pinned predecessor is always protected.
    ///
    /// # Errors
    /// Returns an error if either fact is missing or the transaction fails.
    pub fn supersede_if_unchanged(
        &self,
        previous: &types::FactRecord,
        replacement: &types::FactRecord,
    ) -> Result<bool> {
        self.store
            .write()
            .supersede_if_unchanged(previous, replacement)
    }

    /// Mark `old_id` as superseded by `new_id`. Sets `old.superseded_at = now`
    /// and `old.superseded_by = new_id`. Errors if either ID doesn't exist or
    /// `old_id` is already superseded.
    pub fn fact_supersede(&self, old_id: &FactId, new_id: &FactId) -> Result<()> {
        let old = self.store.read().fact_get(old_id)?;
        if old.superseded_at.is_some() {
            return Err(AideMemoError::InvalidInput(format!(
                "fact {old_id} already superseded"
            )));
        }
        // Verify the replacement exists in the hot store. Archived facts are
        // readable through fact_get for audit, but write-side timeline changes
        // operate only on the live tier.
        let _ = self.store.read().fact_get(new_id)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.fact_update(
            old_id,
            FactUpdate {
                content: None,
                fact_type: None,
                tags: None,
                source: None,
                source_id: None,
                actor_id: None,
                observed_at: None,
                superseded_at: Some(now),
                superseded_by: Some(*new_id),
                pinned: None,
            },
        )
    }

    /// Record a search session.
    pub fn search_session_add(&self, session: &SearchSession) -> Result<()> {
        self.store.write().search_session_add(session)
    }

    /// Record feedback for a search result.
    pub fn search_feedback_add(&self, feedback: &SearchFeedback) -> Result<()> {
        self.store.write().search_feedback_add(feedback)
    }

    /// List facts with options.
    pub fn fact_list(&self, opts: FactListOpts) -> Result<Vec<FactRecord>> {
        self.store.read().fact_list(opts)
    }

    /// Apply the time ordering before pagination. Ordinary fact_list keeps its
    /// stable id order for exports, sync and clients using offsets.
    pub fn recent_facts(&self, mut opts: FactListOpts) -> Result<Vec<FactRecord>> {
        let offset = std::mem::take(&mut opts.offset);
        let limit = opts.limit.take().unwrap_or(usize::MAX);
        let mut facts = self.fact_list(opts)?;
        facts.sort_unstable_by_key(|f| {
            std::cmp::Reverse((f.observed_at.unwrap_or(f.created_at), f.created_at, f.id.0))
        });
        Ok(facts.into_iter().skip(offset).take(limit).collect())
    }

    /// Count facts with `superseded_at` set. Used by `aidememo doctor` to
    /// detect a stale HNSW sidecar after `consolidate` (the sidecar
    /// keeps superseded facts indexed unless rebuilt with
    /// `vector-rebuild --current-only`).
    pub fn fact_count_superseded(&self) -> Result<usize> {
        let facts = self.store.read().fact_list(FactListOpts::default())?;
        Ok(facts.iter().filter(|f| f.superseded_at.is_some()).count())
    }

    // === Relation Operations ===

    /// Add a new relation.
    pub fn relation_add(&self, input: RelationInput) -> Result<()> {
        self.store.write().relation_add(input)
    }

    /// Insert or update a raw relation record.
    pub fn relation_upsert_record(&self, record: RelationRecord) -> Result<bool> {
        self.store.write().relation_upsert_record(record)
    }

    pub(crate) fn upsert_merged_visibility(
        &self,
        entities: Vec<EntityRecord>,
        facts: Vec<FactRecord>,
    ) -> Result<()> {
        let mut store = self.store.write();
        for record in entities {
            let _ = store.entity_upsert_record(record)?;
        }
        for record in facts {
            let _ = store.fact_upsert_record(record)?;
        }
        Ok(())
    }

    /// Remove a relation.
    pub fn relation_remove(&self, source: &str, target: &str, rel_type: &str) -> Result<()> {
        self.store.write().relation_remove(source, target, rel_type)
    }

    /// Get relations for an entity.
    pub fn relations_get(
        &self,
        entity: &str,
        direction: TraverseDirection,
    ) -> Result<Vec<RelationRecord>> {
        self.store.read().relations_get(entity, direction)
    }

    /// Get relations for an entity in an optional source namespace. `None`
    /// preserves the unscoped view; `Some` returns only edges explicitly owned
    /// by that source and never inherits legacy unscoped edges.
    pub fn relations_get_scoped(
        &self,
        entity: &str,
        direction: TraverseDirection,
        scope_source_id: Option<&str>,
    ) -> Result<Vec<RelationRecord>> {
        self.store
            .read()
            .relations_get_scoped(entity, direction, scope_source_id)
    }

    // === Graph Operations ===

    /// Traverse the graph from a starting entity.
    pub fn traverse(&self, start: &str, opts: TraverseOpts) -> Result<TraverseResult> {
        let store = self.store.read();
        let graph = Graph::new(&store);
        graph.traverse(start, opts)
    }

    /// Traverse only entities attached to facts in an optional source
    /// namespace. `None` is identical to [`Self::traverse`].
    pub fn traverse_scoped(
        &self,
        start: &str,
        opts: TraverseOpts,
        source_id: Option<&str>,
    ) -> Result<TraverseResult> {
        let store = self.store.read();
        let graph = Graph::new(&store);
        graph.traverse_scoped(start, opts, source_id)
    }

    /// Find a path between two entities.
    pub fn path_find(&self, from: &str, to: &str) -> Result<Option<Vec<PathStep>>> {
        let store = self.store.read();
        let graph = Graph::new(&store);
        graph.path_find(from, to)
    }

    /// Find a path whose entities are visible in an optional source
    /// namespace. `None` is identical to [`Self::path_find`].
    pub fn path_find_scoped(
        &self,
        from: &str,
        to: &str,
        source_id: Option<&str>,
    ) -> Result<Option<Vec<PathStep>>> {
        let store = self.store.read();
        let graph = Graph::new(&store);
        graph.path_find_scoped(from, to, source_id)
    }

    // === Ingest ===

    /// Ingest markdown files from a wiki root directory.
    pub fn ingest(&self, wiki_root: &Path, incremental: bool) -> Result<ingest::IngestStats> {
        let stats = {
            let mut store = self.store.write();
            ingest::ingest_wiki_with_privacy(
                wiki_root,
                &mut store,
                incremental,
                &self.config.privacy,
            )?
        };
        #[cfg(feature = "semantic")]
        if self.config.search.semantic_index == "hnsw"
            && self.config.search.semantic_weight > 0.0
            && let Err(e) = self.vector_index_rebuild()
        {
            tracing::warn!("HNSW index rebuild after ingest failed: {e}");
        }
        Ok(stats)
    }

    // === Search ===

    /// Search for facts matching a query using persistent FTS5.
    pub fn search(&self, query: &str, opts: SearchOpts) -> Result<Vec<SearchResult>> {
        use search::SearchEngine;
        let want_archive = opts.include_archive && !self.is_cold;
        let limit = opts.limit.unwrap_or(self.config.search.default_limit);
        let mut results = {
            let store = self.store.read();
            let engine = SearchEngine::new(&store, &self.config);
            engine.search(query, opts.clone())?
        };
        if want_archive {
            self.merge_archive_results(query, &mut results, opts, limit, false)?;
        }
        Ok(results)
    }

    /// Run a cheap BM25 probe first, then promote to semantic retrieval only
    /// when the lexical signal is weak. This is the routing point for small
    /// local embedding models such as LFM: they pay for themselves on
    /// multilingual/paraphrase misses, while saturated lexical queries stay on
    /// the fast path.
    #[cfg(feature = "semantic")]
    #[tracing::instrument(level = "debug", skip(self, opts), fields(query_len = query.len()))]
    pub fn adaptive_search(&self, query: &str, opts: SearchOpts) -> Result<Vec<SearchResult>> {
        if opts.bm25_only || self.config.search.semantic_weight == 0.0 {
            return self.search(query, opts);
        }

        let user_limit = opts.limit.unwrap_or(self.config.search.default_limit);
        let probe_limit = user_limit.max(self.config.search.auto_hybrid_min_bm25_hits);
        let probe_opts = SearchOpts {
            limit: Some(probe_limit),
            bm25_only: true,
            ..opts.clone()
        };
        let bm25_results = self.search(query, probe_opts)?;

        let should_promote = should_promote_auto_hybrid(query, &bm25_results, &self.config.search);
        if should_promote && self.auto_hybrid_semantic_ready() {
            tracing::debug!(
                bm25_hits = bm25_results.len(),
                bm25_top_score = bm25_results.first().map(|r| r.score),
                "auto_hybrid promoted to semantic"
            );
            return match self.hybrid_search(
                query,
                SearchOpts {
                    limit: Some(user_limit),
                    bm25_only: false,
                    ..opts
                },
            ) {
                Ok(results) => Ok(results),
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "auto_hybrid semantic promotion failed; falling back to bm25 probe results"
                    );
                    Ok(finalize_bm25_probe(bm25_results, user_limit))
                }
            };
        } else if should_promote {
            tracing::debug!(
                bm25_hits = bm25_results.len(),
                bm25_top_score = bm25_results.first().map(|r| r.score),
                sidecar = %self.hnsw_sidecar_path().display(),
                "auto_hybrid semantic promotion skipped; hnsw sidecar missing"
            );
        }

        tracing::debug!(
            bm25_hits = bm25_results.len(),
            bm25_top_score = bm25_results.first().map(|r| r.score),
            "auto_hybrid stayed on bm25"
        );
        Ok(finalize_bm25_probe(bm25_results, user_limit))
    }

    /// Pull cold-tier results in to fill out the hot result list, up
    /// to `limit`. Hot results keep their order; cold supplies
    /// fillers that don't already appear (dedup on fact_id). Used by
    /// both `search` and `hybrid_search` so the merge logic is in one
    /// place. `use_hybrid=true` routes the cold call through
    /// `hybrid_search`; otherwise plain `search`.
    fn merge_archive_results(
        &self,
        query: &str,
        results: &mut Vec<SearchResult>,
        opts: SearchOpts,
        limit: usize,
        _use_hybrid: bool,
    ) -> Result<()> {
        if results.len() >= limit {
            return Ok(());
        }
        let Some(cold) = self.cold()? else {
            return Ok(());
        };
        let mut cold_opts = opts;
        cold_opts.include_archive = false;
        #[cfg(feature = "semantic")]
        let cold_results = if _use_hybrid {
            cold.hybrid_search(query, cold_opts)?
        } else {
            cold.search(query, cold_opts)?
        };
        #[cfg(not(feature = "semantic"))]
        let cold_results = cold.search(query, cold_opts)?;
        let existing: std::collections::HashSet<FactId> =
            results.iter().map(|r| r.fact_id).collect();
        for cr in cold_results {
            if results.len() >= limit {
                break;
            }
            if existing.contains(&cr.fact_id) {
                continue;
            }
            results.push(cr);
        }
        for (i, r) in results.iter_mut().enumerate() {
            r.rank = i + 1;
        }
        Ok(())
    }

    /// Search using hybrid BM25 + semantic ranking.
    #[cfg(feature = "semantic")]
    #[tracing::instrument(level = "debug", skip(self, opts), fields(query_len = query.len()))]
    pub fn hybrid_search(&self, query: &str, opts: SearchOpts) -> Result<Vec<SearchResult>> {
        // Lazy fast path. `bm25_only` (or zero semantic weight in
        // config) tells us we don't need the embedding model — skip
        // the provider load and run pure BM25. This saves ~700-900ms
        // of cold-start tax on a fresh CLI spawn.
        if opts.bm25_only || self.config.search.semantic_weight == 0.0 {
            tracing::debug!(reason = "bm25_only", "lazy fast path");
            return self.search(query, opts);
        }
        // A new Rex tab often has no facts yet. Check actual scope membership,
        // never BM25 hits: semantic search can find facts with no keyword overlap.
        if matches!(self.config.model.provider.trim(), "" | "model2vec")
            && !self
                .store
                .read()
                .has_facts_in_scope(opts.source_id.as_deref())?
        {
            if opts.include_archive
                && let Some(cold) = self.cold()?
            {
                return cold.hybrid_search(
                    query,
                    SearchOpts {
                        include_archive: false,
                        ..opts
                    },
                );
            }
            return Ok(Vec::new());
        }
        let provider_start = std::time::Instant::now();
        let provider = self.embed_provider()?;
        tracing::debug!(
            ms = provider_start.elapsed().as_secs_f64() * 1000.0,
            "embed_provider loaded"
        );

        // Two-stage retrieval: when a reranker is configured, ask for
        // a wider candidate pool than the user wants in the final
        // result. The reranker can then promote correct evidence from
        // ranks 11..K into the user's top-10. This is the standard
        // pattern (cf. Pinecone's "rerankers and two-stage retrieval"
        // and OMEGA's 5-stage pipeline). Without this, even a perfect
        // reranker can only re-order what RRF already cut to the
        // user's `limit` — capping the upside.
        let user_limit = opts.limit.unwrap_or(self.config.search.default_limit);
        // Capture the include_archive flag before opts moves into the
        // engine — we need it back for the cold-tier merge step.
        let include_archive = opts.include_archive;
        let archive_opts = opts.clone();
        let opts = if self.config.rerank.provider.trim().is_empty() {
            opts
        } else {
            let wider = user_limit.max(self.config.rerank.top_k).max(20);
            SearchOpts {
                limit: Some(wider),
                ..opts
            }
        };

        // Try the HNSW path when configured. If the sidecar is
        // missing, model-mismatched, or fails to load for any
        // reason, fall through to the BM25-prefilter path so the
        // search still works (just without the +recall benefit).
        // Operators can run `aidememo vector-rebuild` to fix the sidecar.
        let mut results = if self.config.search.semantic_index == "hnsw" && {
            let _ = self.vector_index_get(provider.as_ref());
            self.vector_index.read().is_some()
        } {
            let guard = self.vector_index.read();
            let idx = guard.as_ref().expect("checked is_some above");
            let store = self.store.read();
            search::hybrid_search_with_hnsw(
                &store,
                &self.config,
                query,
                opts,
                provider.as_ref(),
                &self.query_embed_cache,
                idx,
            )?
        } else {
            if self.config.search.semantic_index == "hnsw" {
                tracing::warn!(
                    sidecar = %self.hnsw_sidecar_path().display(),
                    "semantic_index=hnsw configured but no sidecar; \
                     falling back to FTS5 prefilter. Run `aidememo vector-rebuild`.",
                );
            }
            let store = self.store.read();
            search::hybrid_search_with_ctx(
                &store,
                &self.config,
                query,
                opts,
                provider.as_ref(),
                &self.query_embed_cache,
                &self.fact_embed_cache,
            )?
        };

        // Optional cross-encoder rerank of the top-K. `apply_rerank`
        // logs and falls through on reranker failure, so a flaky
        // reranker degrades to RRF order rather than failing the
        // search.
        if let Some(reranker) = self.reranker() {
            let top_k = self.config.rerank.top_k;
            rerank::apply_rerank(&mut results, query, reranker.as_ref(), top_k);
            // Now trim back to the user's original limit. The
            // reranker may have promoted a previously-rank-11 hit
            // into the top-10; truncating after the reorder is what
            // realises that gain.
            results.truncate(user_limit);
        }

        // Stage 3 of the cold-tier work: when the caller asked for
        // archive-included search, top up from cold to fill any
        // remaining slots up to user_limit. Reuse the captured flag
        // (opts itself moved into the engine above).
        if include_archive && !self.is_cold {
            let mut cold_opts = archive_opts;
            cold_opts.limit = Some(user_limit);
            cold_opts.bm25_only = false;
            cold_opts.include_archive = false;
            self.merge_archive_results(query, &mut results, cold_opts, user_limit, true)?;
        }

        Ok(results)
    }

    /// Search with graph traversal scope.
    pub fn search_with_traverse(
        &self,
        query: &str,
        start: &str,
        depth: u32,
        opts: SearchOpts,
    ) -> Result<Vec<SearchResult>> {
        use search::SearchEngine;
        let store = self.store.read();
        let engine = SearchEngine::new(&store, &self.config);
        engine.search_with_traverse(query, start, depth, opts)
    }

    // === Query (unified context fetch) ===

    /// Fetch a coherent context dossier for `topic` in a single call.
    ///
    /// Always runs hybrid search. If `topic` resolves to an entity (by name
    /// or alias), additionally returns the entity record, related entities
    /// reachable within `opts.depth` hops, and the most recent facts attached
    /// to that entity.
    ///
    /// This collapses what would otherwise be 3–4 separate calls (search →
    /// entity_get → traverse → fact_list) into one round trip — useful for
    /// LLM agents and MCP clients minimizing context-window spend.
    #[cfg(feature = "semantic")]
    pub fn query(&self, topic: &str, opts: types::QueryOpts) -> Result<types::QueryResult> {
        use types::QueryMode;

        let source_id = opts.source_id.as_deref();

        // 1. Hybrid search — every mode except `Local` runs it.
        let search = if opts.mode == QueryMode::Local {
            Vec::new()
        } else {
            self.hybrid_search(
                topic,
                SearchOpts {
                    limit: Some(opts.search_limit),
                    since: opts.since,
                    current_only: opts.current_only,
                    bm25_only: opts.bm25_only,
                    source_id: opts.source_id.clone(),
                    ..Default::default()
                },
            )?
        };

        // 2. Entity resolution — every mode except `Naive` runs it.
        let entity = if opts.mode == QueryMode::Naive {
            None
        } else {
            self.entity_get_scoped(topic, source_id).ok()
        };

        // 3. Traverse depth — Global widens, Local narrows.
        let depth = match opts.mode {
            QueryMode::Local => opts.depth.max(1),
            QueryMode::Global => opts.depth.max(4),
            _ => opts.depth,
        };

        // 4. Recent facts — Global drops the recency cap.
        let recent_limit = match opts.mode {
            QueryMode::Global => 200, // big-but-bounded
            _ => opts.recent_limit,
        };
        let recent_since = match opts.mode {
            QueryMode::Global => None,
            _ => opts.since,
        };

        let (related, recent_facts) = if let Some(ref e) = entity {
            let traverse = self.traverse_scoped(
                &e.name,
                TraverseOpts {
                    depth,
                    relation_types: None,
                    direction: TraverseDirection::Both,
                },
                source_id,
            )?;
            let recent = self.recent_facts(FactListOpts {
                entity_id: Some(e.id),
                limit: Some(recent_limit),
                since: recent_since,
                current_only: opts.current_only,
                source_id: opts.source_id.clone(),
                ..Default::default()
            })?;
            (traverse.entities, recent)
        } else {
            (Vec::new(), Vec::new())
        };

        Ok(types::QueryResult {
            topic: topic.to_string(),
            entity,
            search,
            related,
            recent_facts,
        })
    }

    // === Lint ===

    /// Run graph health checks.
    pub fn lint(&self) -> Result<Vec<LintIssue>> {
        use crate::lint::LintEngine;
        let store = self.store.read();
        let engine = LintEngine::new(&store, &self.config.lint);
        Ok(engine.lint()?.issues)
    }

    // === Adapt (semantic-adapt feature) ===

    /// Train the domain adapter using all search feedback.
    #[cfg(feature = "semantic-adapt")]
    pub fn adapt_train(&self) -> Result<crate::types::AdaptResult> {
        let mut store = self.store.write();
        store.adapt_train()
    }

    /// Get current adapter status.
    #[cfg(feature = "semantic-adapt")]
    pub fn adapt_status(&self) -> Result<crate::types::AdaptStatus> {
        let store = self.store.read();
        store.adapt_status()
    }

    /// Evaluate the adapter on all feedback.
    #[cfg(feature = "semantic-adapt")]
    pub fn adapt_eval(&self) -> Result<crate::types::AdaptEvalReport> {
        let store = self.store.read();
        store.adapt_eval()
    }

    // === Import/Export ===

    /// Export data to JSONL.
    pub fn export_jsonl(
        &self,
        writer: &mut dyn std::io::Write,
        scope: ExportScope,
    ) -> Result<ExportStats> {
        use crate::migrate::Exporter;
        let store = self.store.read();
        let exporter = Exporter::new(&store);
        exporter.export_jsonl(writer, scope)
    }

    /// Import data from JSONL.
    pub fn import_jsonl(&mut self, reader: &mut dyn std::io::Read) -> Result<ImportStats> {
        use crate::migrate::Importer;
        let mut store = self.store.write();
        let mut importer = Importer::new(&mut store);
        importer.import_jsonl(reader)
    }

    // === Statistics ===

    /// Get store statistics.
    pub fn stats(&self) -> Result<StoreStats> {
        self.store.read().stats()
    }

    /// Configured storage backend name.
    pub fn store_backend(&self) -> &str {
        &self.config.store.backend
    }

    /// Configured SQLite lock retry budget in milliseconds.
    pub fn lock_retry_ms(&self) -> u64 {
        self.config.store.lock_retry_ms
    }

    /// Whether auto-hybrid search promotion is enabled by default in config.
    pub fn auto_hybrid_default(&self) -> bool {
        self.config.search.auto_hybrid
    }

    /// Get the store path captured when this graph was opened.
    pub fn store_path(&self) -> &std::path::Path {
        &self.store_path
    }
}

#[cfg(feature = "semantic")]
fn finalize_bm25_probe(mut results: Vec<SearchResult>, limit: usize) -> Vec<SearchResult> {
    results.truncate(limit);
    for (i, result) in results.iter_mut().enumerate() {
        result.rank = i + 1;
    }
    results
}

#[cfg(feature = "semantic")]
fn should_promote_auto_hybrid(
    query: &str,
    bm25_results: &[types::SearchResult],
    config: &config::SearchConfig,
) -> bool {
    if config.semantic_weight == 0.0 {
        return false;
    }
    if bm25_results.len() < config.auto_hybrid_min_bm25_hits {
        return true;
    }
    match bm25_results.first() {
        Some(result) => {
            if result.score < config.auto_hybrid_min_top_score {
                return true;
            }
            config.auto_hybrid_cjk
                && contains_cjk(query)
                && result.score < config.auto_hybrid_min_top_score * 2.0
        }
        None => true,
    }
}

#[cfg(feature = "semantic")]
fn contains_cjk(text: &str) -> bool {
    text.chars().any(|ch| {
        let code = ch as u32;
        matches!(
            code,
            0x1100..=0x11ff
                | 0x3040..=0x309f
                | 0x30a0..=0x30ff
                | 0x3130..=0x318f
                | 0x31f0..=0x31ff
                | 0x3400..=0x4dbf
                | 0x4e00..=0x9fff
                | 0xac00..=0xd7af
        )
    })
}

// Re-export types for convenience
pub use types::{
    AdaptEvalReport, AdaptResult, AdaptStatus, AnalyticsStats, AutoRelateOpts, AutoRelateStats,
    ConsolidateOpts, ConsolidateStats, EntityId, EntityInput, EntityRecord, EntitySort,
    EntitySummary, EntityType, EntityTypeBucket, EntityUpdate, ExportScope, ExportStats, FactId,
    FactInput, FactListOpts, FactRecord, FactType, FactTypeBucket, FactUpdate, ImportStats,
    LintIssue, LintReport, LintSeverity, ListOpts, OverviewOpts, OverviewResult, PathStep,
    QueryMode, QueryOpts, QueryResult, RelationInput, RelationRecord, RelationType, SearchFeedback,
    SearchOpts, SearchResult, SearchSession, SqlQueryResult, StoreStats, TraverseDirection,
    TraverseOpts, TraverseResult, WorkflowStartOpts, WorkflowStartPack,
};

#[cfg(feature = "semantic")]
pub use types::VectorRecord;

#[cfg(all(test, feature = "semantic"))]
mod provider_tests {
    use super::*;

    #[test]
    fn empty_scope_skips_model_but_linked_and_archived_facts_still_need_it() -> Result<()> {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut cfg = Config::default();
        cfg.model.name = "absent-model".into();
        cfg.model.cache_dir = dir.path().display().to_string();
        cfg.model.auto_download = false;
        let wiki = AideMemo::open(&dir.path().join("test.sqlite"), cfg)?;
        let search = |scope: &str, include_archive| {
            wiki.hybrid_search(
                "unrelated",
                SearchOpts {
                    source_id: Some(scope.into()),
                    include_archive,
                    ..Default::default()
                },
            )
        };
        assert!(search("", false)?.is_empty());
        let fact = || FactInput {
            content: "a visible fact".into(),
            source_id: Some("one".into()),
            ..Default::default()
        };
        wiki.cold()?.expect("archive").fact_add(fact())?;
        assert!(search("one", false)?.is_empty());
        assert!(matches!(
            search("one", true),
            Err(AideMemoError::ModelNotFound { .. })
        ));
        wiki.fact_add(fact())?;
        assert!(search("two", true)?.is_empty());
        for scope in ["one", "two | one", " | "] {
            assert!(matches!(
                search(scope, false),
                Err(AideMemoError::ModelNotFound { .. })
            ));
        }
        Ok(())
    }

    #[test]
    fn idle_eviction_releases_hot_and_archive_models_and_allows_reload() -> Result<()> {
        let dir = tempfile::tempdir().expect("tempdir");
        // Construct a lightweight provider without sending an HTTP request.
        let mut cfg = Config::default();
        cfg.model.provider = "openai".into();
        cfg.model.endpoint = "http://localhost:1".into();
        let mut wiki = AideMemo::open(&dir.path().join("test.sqlite"), cfg)?;
        let ttl = Duration::from_secs(300);
        assert_eq!(wiki.release_idle_embeddings(ttl), None);

        let hot = Arc::downgrade(&wiki.embed_provider()?);
        let cold = wiki.cold()?.expect("archive");
        let archived = Arc::downgrade(&cold.embed_provider()?);
        assert!(hot.ptr_eq(&archived));
        assert!(wiki.release_idle_embeddings(ttl).is_some());
        assert!(Arc::ptr_eq(
            &wiki.embed_provider()?,
            &hot.upgrade().expect("cached")
        ));
        assert_eq!(wiki.release_idle_embeddings(Duration::ZERO), None);
        assert!(hot.upgrade().is_none());
        assert!(archived.upgrade().is_none());
        assert_eq!(wiki.release_idle_embeddings(ttl), None);
        let _ = wiki.embed_provider()?;
        assert!(wiki.release_idle_embeddings(ttl).is_some());
        Ok(())
    }
}
