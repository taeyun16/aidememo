//! Search engine for AideMemo.
//!
//! Provides SQLite FTS5 lexical search and hybrid semantic search.

pub mod embedding;
#[cfg(feature = "semantic")]
pub mod rerank;
#[cfg(feature = "semantic")]
pub mod vector_index;

use crate::config::Config;
use crate::error::Result;
use crate::graph::Graph;
use crate::sqlite_store::SqliteStore;
use crate::types::*;

/// Search engine for AideMemo.
pub struct SearchEngine<'a> {
    store: &'a SqliteStore,
    config: &'a Config,
}

impl<'a> SearchEngine<'a> {
    /// Create a new search engine bound to `store`.
    pub fn new(store: &'a SqliteStore, config: &'a Config) -> Self {
        Self { store, config }
    }

    /// Search for facts matching a query.
    ///
    /// # Errors
    /// Returns an error if FTS5 querying or fact loading fails.
    pub fn search(&self, query: &str, opts: SearchOpts) -> Result<Vec<SearchResult>> {
        let limit = opts.limit.unwrap_or(self.config.search.default_limit);
        let min_confidence = opts.min_confidence.unwrap_or(self.config.search.min_trust);

        let candidate_limit = limit.max(limit.saturating_mul(8).min(512));
        let fts_hits = self.store.fts_search(query, candidate_limit)?;

        let mut results = Vec::new();
        for (rank, (fact_id, score)) in fts_hits.into_iter().enumerate() {
            if let Ok(fact) = self.store.fact_get(&fact_id) {
                if fact.source_confidence < min_confidence
                    || !matches_entity_filter(&fact, opts.entity_filter.as_ref())
                    || !matches_source_id(&fact, opts.source_id.as_ref())
                    || !matches_time_window(&fact, opts.since, opts.until)
                    || !matches_as_of(&fact, opts.as_of)
                    || (opts.current_only && fact.superseded_at.is_some())
                {
                    continue;
                }
                results.push(build_search_result(
                    self.store,
                    fact,
                    fact_id,
                    score,
                    rank + 1,
                    #[cfg(feature = "semantic")]
                    opts.session_id.clone(),
                ));
            }
        }

        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.content.cmp(&b.content))
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| a.source_id.cmp(&b.source_id))
                .then_with(|| a.fact_type.to_string().cmp(&b.fact_type.to_string()))
                .then_with(|| a.entity_names.cmp(&b.entity_names))
                .then_with(|| a.observed_at.cmp(&b.observed_at))
                .then_with(|| a.fact_id.0.cmp(&b.fact_id.0))
        });
        for (rank, result) in results.iter_mut().enumerate() {
            result.rank = rank + 1;
        }
        results.truncate(limit);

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
        let traverse_result = Graph::new(self.store).traverse(
            start,
            TraverseOpts {
                depth,
                relation_types: None,
                direction: TraverseDirection::Forward,
            },
        )?;

        let entity_ids: Vec<EntityId> = traverse_result.entities.iter().map(|e| e.id).collect();

        let mut search_opts = opts;
        search_opts.entity_filter = Some(entity_ids);

        self.search(query, search_opts)
    }
}

fn matches_entity_filter(fact: &FactRecord, entity_filter: Option<&Vec<EntityId>>) -> bool {
    match entity_filter {
        Some(filter) => fact.entity_ids.iter().any(|eid| filter.contains(eid)),
        None => true,
    }
}

fn matches_source_id(fact: &FactRecord, source_id: Option<&String>) -> bool {
    source_scope_matches(fact.source_id.as_deref(), source_id.map(String::as_str))
}

/// Check whether a fact's timestamp falls within `[since, until]` (inclusive).
/// Prefers `observed_at` (real-world time) over `created_at` (DB insertion).
fn matches_time_window(fact: &FactRecord, since: Option<u64>, until: Option<u64>) -> bool {
    if since.is_none() && until.is_none() {
        return true;
    }
    let ts = fact.observed_at.unwrap_or(fact.created_at);
    if let Some(s) = since
        && ts < s
    {
        return false;
    }
    if let Some(u) = until
        && ts > u
    {
        return false;
    }
    true
}

/// "As of" check — fact must have existed and still been current at
/// `as_of`. Used by `--as-of` queries to walk back the timeline
/// without manually following supersede chains.
fn matches_as_of(fact: &FactRecord, as_of: Option<u64>) -> bool {
    let Some(as_of) = as_of else { return true };
    if fact.created_at > as_of {
        return false;
    }
    if let Some(superseded_at) = fact.superseded_at
        && superseded_at <= as_of
    {
        return false;
    }
    true
}

fn build_search_result(
    store: &SqliteStore,
    fact: FactRecord,
    fact_id: FactId,
    score: f32,
    rank: usize,
    #[cfg(feature = "semantic")] session_id: Option<String>,
) -> SearchResult {
    let entity_names: Vec<String> = fact
        .entity_ids
        .iter()
        .filter_map(|eid| store.entity_get_by_id(*eid).ok())
        .map(|e| e.name)
        .collect();

    SearchResult {
        fact_id,
        content: fact.content,
        fact_type: fact.fact_type,
        entity_names,
        source: fact.source,
        source_id: fact.source_id,
        actor_id: fact.actor_id,
        score,
        rank,
        created_at: fact.created_at,
        observed_at: fact.observed_at,
        #[cfg(feature = "semantic")]
        session_id,
    }
}

/// Tier 7-C: fact embedding stored as i8 + a per-vector scale.
///
/// Per-vector scaling lets us keep the dynamic range of each fact
/// independent (some embeddings have outlier dimensions). Cosine
/// is invariant to positive scale, so as long as we apply the same
/// quantization to the query side, similarity rankings are preserved
/// up to quantization noise.
#[cfg(feature = "semantic")]
#[derive(Debug, Clone)]
pub struct QuantizedEmbedding {
    pub data: Vec<i8>,
}

#[cfg(feature = "semantic")]
impl QuantizedEmbedding {
    /// Quantize an f32 vector to i8 using max-abs scaling. Empty input
    /// yields an empty vector.
    pub fn from_f32(v: &[f32]) -> Self {
        if v.is_empty() {
            return Self { data: Vec::new() };
        }
        let max = v.iter().fold(0f32, |acc, x| acc.max(x.abs()));
        if max <= 0.0 {
            return Self {
                data: vec![0; v.len()],
            };
        }
        let scale = 127.0 / max;
        let data = v
            .iter()
            .map(|x| (x * scale).round().clamp(-127.0, 127.0) as i8)
            .collect();
        Self { data }
    }
}

#[cfg(feature = "semantic")]
mod semantic {
    use super::*;
    use crate::embedding::EmbeddingProvider;
    use lru::LruCache;
    use parking_lot::{Mutex, RwLock};
    use std::cmp::Ordering;
    use std::collections::{HashMap, HashSet};

    /// Cosine similarity between two i8 vectors via simsimd. Returns 0.0
    /// on size mismatch or empty input. Range mirrors the f32 path:
    /// 0 (orthogonal) → 1 (identical).
    fn cosine_i8(a: &[i8], b: &[i8]) -> f32 {
        use simsimd::SpatialSimilarity;
        if a.is_empty() || b.is_empty() || a.len() != b.len() {
            return 0.0;
        }
        match i8::cosine(a, b) {
            Some(distance) => (1.0 - distance) as f32,
            None => 0.0,
        }
    }

    /// Hybrid search combining BM25 and semantic vectors.
    ///
    /// Loads a fresh provider on every call. Prefer `hybrid_search_with_ctx`
    /// from `AideMemo::hybrid_search`, which reuses a singleton provider +
    /// query-embedding cache. This convenience wrapper exists for tests and
    /// one-off callers (bindings, scripts) that don't want to plumb a context.
    pub fn hybrid_search(
        store: &SqliteStore,
        config: &Config,
        query: &str,
        opts: SearchOpts,
    ) -> Result<Vec<SearchResult>> {
        let provider = crate::embedding::load_provider(config)?;
        let cache = Mutex::new(LruCache::new(
            std::num::NonZeroUsize::new(8).expect("non-zero"),
        ));
        let fact_cache = RwLock::new(HashMap::new());
        hybrid_search_with_ctx(store, config, query, opts, &*provider, &cache, &fact_cache)
    }

    /// Hybrid search with a caller-owned provider + query-embedding cache.
    /// Used by `AideMemo` to avoid reloading the Model2Vec model on every
    /// search and to memoize repeated queries.
    pub fn hybrid_search_with_ctx(
        store: &SqliteStore,
        config: &Config,
        query: &str,
        opts: SearchOpts,
        provider: &dyn EmbeddingProvider,
        query_cache: &Mutex<LruCache<String, Vec<f32>>>,
        fact_cache: &RwLock<HashMap<FactId, QuantizedEmbedding>>,
    ) -> Result<Vec<SearchResult>> {
        // Phase timings: emitted as DEBUG-level tracing events so they
        // show up under `RUST_LOG=aidememo_core=debug aidememo search …`. The
        // legacy AIDEMEMO_SEARCH_PROFILE env still works (it eprintln's the
        // same numbers for users who want a self-contained dump
        // without configuring a tracing subscriber).
        let profile = std::env::var("AIDEMEMO_SEARCH_PROFILE").is_ok();
        let phase = |label: &str, t0: std::time::Instant| {
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            tracing::debug!(scope = "bm25-prefilter", phase = label, ms, "phase");
            if profile {
                eprintln!("[search/bm25-prefilter] {label}: {ms:.2}ms");
            }
        };

        let engine = SearchEngine::new(store, config);

        // Tier 7-B: pull a wider BM25 candidate slate than the final
        // limit. The semantic re-ranker scores only these candidates,
        // capping per-query embedding inference at `semantic_prefilter`
        // facts instead of the whole store. Final RRF fusion still uses
        // BM25 results too, so any candidate ranked highly by either
        // signal can win.
        let limit = opts.limit.unwrap_or(config.search.default_limit);
        let prefilter = config.search.semantic_prefilter;
        let bm25_opts = SearchOpts {
            limit: Some(limit.max(prefilter).max(1)),
            ..opts.clone()
        };
        let t = std::time::Instant::now();
        let bm25_results = engine.search(query, bm25_opts)?;
        phase("bm25_search", t);

        // Tier 7-D: graph-aware prefilter. Take the entities surfaced
        // by BM25 hits, walk N hops outward, and pull facts attached
        // to those neighbors into the candidate pool. aidememo's graph is
        // the differentiator — semantic neighborhoods + relation
        // structure together catch matches that pure keyword overlap
        // misses (e.g. a fact about "PostgreSQL replication" is a
        // strong candidate when the user searched for "Redis" and
        // those entities are linked in the graph).
        let t = std::time::Instant::now();
        let semantic_candidates: Option<Vec<FactId>> = if prefilter > 0 {
            let mut ids: Vec<FactId> = bm25_results
                .iter()
                .take(prefilter)
                .map(|r| r.fact_id)
                .collect();
            if config.search.graph_prefilter {
                let extra = graph_expand_candidates(
                    store,
                    &bm25_results,
                    config.search.graph_depth,
                    config.search.graph_fact_cap,
                    &ids,
                )?;
                ids.extend(extra);
            }
            Some(ids)
        } else {
            None
        };
        phase("graph_prefilter", t);

        let t = std::time::Instant::now();
        let sem_ctx = SemanticCtx {
            provider,
            query_cache,
            fact_cache,
        };
        let semantic_results = semantic_search(
            store,
            config,
            query,
            &opts,
            &sem_ctx,
            semantic_candidates.as_deref(),
        )?;
        phase("semantic_search", t);

        let bm25_weight = effective_weight(opts.bm25_weight, config.search.bm25_weight);
        let semantic_weight = effective_weight(opts.semantic_weight, config.search.semantic_weight);

        let t = std::time::Instant::now();
        let fused = rrf_fusion(
            store,
            config,
            &bm25_results,
            Some(semantic_results.as_slice()),
            (bm25_weight, semantic_weight),
            query,
            limit,
        );
        phase("rrf_fusion", t);

        Ok(fused)
    }

    /// HNSW-backed hybrid search. Replaces the BM25 prefilter step
    /// with a vector-index lookup; everything downstream (semantic
    /// re-rank, RRF, graph prefilter) still applies. Same accuracy
    /// as `prefilter=0` (brute force) at lower latency, which is
    /// the whole point.
    pub fn hybrid_search_with_hnsw(
        store: &SqliteStore,
        config: &Config,
        query: &str,
        opts: SearchOpts,
        provider: &dyn EmbeddingProvider,
        query_cache: &Mutex<LruCache<String, Vec<f32>>>,
        index: &crate::vector_index::HnswIndex,
    ) -> Result<Vec<SearchResult>> {
        // Phase timings — same scope name as hybrid_search_with_ctx
        // so users grepping `RUST_LOG=aidememo_core=debug` see one
        // consistent label for "the BM25/semantic blend ran here."
        let phase = |label: &str, t0: std::time::Instant| {
            tracing::debug!(
                scope = "hnsw-hybrid",
                phase = label,
                ms = t0.elapsed().as_secs_f64() * 1000.0,
                "phase",
            );
        };

        let engine = SearchEngine::new(store, config);

        let limit = opts.limit.unwrap_or(config.search.default_limit);
        // We still run BM25 — its scores feed into RRF fusion alongside
        // semantic. HNSW only changes which facts the *semantic* side
        // scores, not which facts BM25 nominates.
        let bm25_opts = SearchOpts {
            limit: Some(limit),
            ..opts.clone()
        };
        let t = std::time::Instant::now();
        let bm25_results = engine.search(query, bm25_opts)?;
        phase("bm25", t);

        // Embed the query (cached) and pull top candidates from the
        // index. We over-fetch (cap × 2) to mirror the BM25 path's
        // habit of pulling more than `limit` so the re-rank has
        // headroom.
        let t = std::time::Instant::now();
        let mut q_norm = embed_query_cached(query, provider, query_cache)?;
        phase("query_embed", t);
        crate::vector_index::l2_normalize(&mut q_norm);
        let cap = config.search.semantic_prefilter.max(limit) * 2;
        let t = std::time::Instant::now();
        let hnsw_ids = index.search(&q_norm, cap);
        phase("hnsw_lookup", t);

        // Run the existing semantic_search on this candidate slate.
        // We reuse the same fact_embed_cache (it doubles as a query
        // cache for repeated facts) — but pass an empty one because
        // the HNSW path is the authoritative ranking and we don't
        // want quantized re-scoring to perturb it. The semantic
        // step still walks the candidates and scores them so that
        // RRF fusion has consistent ranks.
        let empty_cache: RwLock<HashMap<FactId, QuantizedEmbedding>> = RwLock::new(HashMap::new());
        let sem_ctx = SemanticCtx {
            provider,
            query_cache,
            fact_cache: &empty_cache,
        };
        let semantic_results =
            semantic_search(store, config, query, &opts, &sem_ctx, Some(&hnsw_ids))?;

        let bm25_weight = effective_weight(opts.bm25_weight, config.search.bm25_weight);
        let semantic_weight = effective_weight(opts.semantic_weight, config.search.semantic_weight);

        Ok(rrf_fusion(
            store,
            config,
            &bm25_results,
            Some(semantic_results.as_slice()),
            (bm25_weight, semantic_weight),
            query,
            limit,
        ))
    }

    fn embed_query_cached(
        query: &str,
        provider: &dyn EmbeddingProvider,
        query_cache: &Mutex<LruCache<String, Vec<f32>>>,
    ) -> Result<Vec<f32>> {
        let mut cache = query_cache.lock();
        if let Some(v) = cache.get(query) {
            return Ok(v.clone());
        }
        let v = provider.embed_query(query)?;
        cache.put(query.to_string(), v.clone());
        Ok(v)
    }

    struct SemanticCtx<'a> {
        provider: &'a dyn EmbeddingProvider,
        query_cache: &'a Mutex<LruCache<String, Vec<f32>>>,
        fact_cache: &'a RwLock<HashMap<FactId, QuantizedEmbedding>>,
    }

    fn semantic_search(
        store: &SqliteStore,
        config: &Config,
        query: &str,
        opts: &SearchOpts,
        ctx: &SemanticCtx<'_>,
        candidates: Option<&[FactId]>,
    ) -> Result<Vec<SearchResult>> {
        let query_embedding = embed_query_cached(query, ctx.provider, ctx.query_cache)?;
        let facts = load_filtered_semantic_facts(store, config, opts, candidates)?;
        if facts.is_empty() {
            return Ok(Vec::new());
        }

        let entity_names = fetch_entity_name_map(store, &facts);
        populate_fact_cache(&facts, &entity_names, ctx.provider, ctx.fact_cache)?;

        let q_quantized = QuantizedEmbedding::from_f32(&query_embedding);
        let cache_view = ctx.fact_cache.read();
        let mut scored: Vec<(usize, f32)> = facts
            .iter()
            .enumerate()
            .filter_map(|(idx, fact)| {
                cache_view
                    .get(&fact.id)
                    .map(|q| (idx, cosine_i8(&q_quantized.data, &q.data)))
            })
            .collect();
        drop(cache_view);

        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(Ordering::Equal)
                .then_with(|| facts[a.0].content.cmp(&facts[b.0].content))
                .then_with(|| facts[a.0].id.0.cmp(&facts[b.0].id.0))
        });

        Ok(scored
            .into_iter()
            .enumerate()
            .map(|(rank, (idx, score))| {
                let fact = facts[idx].clone();
                let fact_id = fact.id;
                build_search_result(store, fact, fact_id, score, rank + 1, None)
            })
            .collect())
    }

    fn load_filtered_semantic_facts(
        store: &SqliteStore,
        config: &Config,
        opts: &SearchOpts,
        candidates: Option<&[FactId]>,
    ) -> Result<Vec<FactRecord>> {
        let mut facts: Vec<FactRecord> = match candidates {
            Some(ids) if !ids.is_empty() => store.fact_get_many(ids)?,
            _ => store.fact_list(FactListOpts {
                limit: None,
                offset: 0,
                since: opts.since,
                until: opts.until,
                current_only: opts.current_only,
                as_of: opts.as_of,
                source_id: opts.source_id.clone(),
                ..Default::default()
            })?,
        };
        let min_confidence = opts.min_confidence.unwrap_or(config.search.min_trust);
        facts.retain(|fact| {
            fact.source_confidence >= min_confidence
                && matches_entity_filter(fact, opts.entity_filter.as_ref())
                && matches_source_id(fact, opts.source_id.as_ref())
                && (opts.since.is_none() && opts.until.is_none()
                    || matches_time_window(fact, opts.since, opts.until))
                && matches_as_of(fact, opts.as_of)
                && (!opts.current_only || fact.superseded_at.is_none())
        });
        Ok(facts)
    }

    fn fetch_entity_name_map(
        store: &SqliteStore,
        facts: &[FactRecord],
    ) -> HashMap<EntityId, String> {
        let unique_eids: HashSet<EntityId> = facts
            .iter()
            .flat_map(|f| f.entity_ids.iter().copied())
            .collect();
        unique_eids
            .into_iter()
            .filter_map(|eid| store.entity_get_by_id(eid).ok().map(|e| (eid, e.name)))
            .collect()
    }

    fn populate_fact_cache(
        facts: &[FactRecord],
        entity_names: &HashMap<EntityId, String>,
        provider: &dyn EmbeddingProvider,
        fact_cache: &RwLock<HashMap<FactId, QuantizedEmbedding>>,
    ) -> Result<()> {
        let miss_indices: Vec<usize> = {
            let cache = fact_cache.read();
            facts
                .iter()
                .enumerate()
                .filter_map(|(idx, f)| (!cache.contains_key(&f.id)).then_some(idx))
                .collect()
        };
        if miss_indices.is_empty() {
            return Ok(());
        }
        let miss_texts: Vec<String> = miss_indices
            .iter()
            .map(|&idx| fact_semantic_text_cached(&facts[idx], entity_names))
            .collect();
        let new_embeddings = provider.embed_document_batch(&miss_texts)?;
        let mut writer = fact_cache.write();
        for (slot, embedding) in miss_indices.iter().zip(new_embeddings.iter()) {
            writer.insert(facts[*slot].id, QuantizedEmbedding::from_f32(embedding));
        }
        Ok(())
    }

    // `load_model` and `embed_text` previously lived here and were used
    // directly by semantic_search. They've been replaced by the
    // `crate::embedding::EmbeddingProvider` trait — keeping a single,
    // pluggable seam (Model2Vec by default; OpenAI-compatible HTTP if
    // `model.provider = "openai"`).
    //
    // If you need the StaticModel directly (e.g. for adapt training),
    // construct a `Model2VecProvider` via `embedding::load_provider()` and
    // downcast — but right now nothing else in the crate needs raw access.

    /// Cached variant — used by `semantic_search` after one bulk
    /// entity fetch. The earlier `fact_semantic_text(store, fact)` would
    /// hit redb once per (fact, entity) pair, which dominated wall time
    /// on larger wikis. This version is pure HashMap lookups.
    fn fact_semantic_text_cached(
        fact: &FactRecord,
        entity_names: &std::collections::HashMap<EntityId, String>,
    ) -> String {
        let mut parts = vec![fact.content.clone()];

        if !fact.tags.is_empty() {
            parts.push(fact.tags.join(" "));
        }

        let names: Vec<&str> = fact
            .entity_ids
            .iter()
            .filter_map(|eid| entity_names.get(eid).map(|s| s.as_str()))
            .collect();
        if !names.is_empty() {
            parts.push(names.join(" "));
        }

        if let Some(source) = &fact.source {
            parts.push(source.clone());
        }

        parts.join("\n")
    }

    /// Tier 7-D: expand the candidate pool with facts attached to
    /// graph neighbors of the BM25 hit set. Caps the output at
    /// `fact_cap` to bound the worst case (a hub entity could
    /// transitively reach the entire graph).
    ///
    /// Returns FactIds **excluding** anything already in `existing`,
    /// so the caller can append without dedup work downstream.
    fn graph_expand_candidates(
        store: &SqliteStore,
        bm25_results: &[SearchResult],
        depth: u32,
        fact_cap: usize,
        existing: &[FactId],
    ) -> Result<Vec<FactId>> {
        if depth == 0 || fact_cap == 0 {
            return Ok(Vec::new());
        }

        let already: HashSet<FactId> = existing.iter().copied().collect();

        // 1. Pull the seed entity set from BM25 hits — single batched
        //    fact_get for the whole slate.
        let seed_ids: Vec<FactId> = bm25_results.iter().map(|r| r.fact_id).collect();
        let seed_facts = store.fact_get_many(&seed_ids)?;
        let mut seed_entities: HashSet<EntityId> = HashSet::new();
        for fact in seed_facts {
            for eid in fact.entity_ids {
                seed_entities.insert(eid);
            }
        }
        if seed_entities.is_empty() {
            return Ok(Vec::new());
        }

        // 2. Walk N hops out. Reuses the existing graph BFS rather
        //    than re-implementing it. Direction = Both because
        //    inbound/outbound relations are equally relevant for
        //    augmenting candidates.
        let graph = crate::graph::Graph::new(store);
        let mut neighbor_entities: HashSet<EntityId> = HashSet::new();
        for seed_id in &seed_entities {
            let entity = match store.entity_get_by_id(*seed_id) {
                Ok(e) => e,
                Err(_) => continue,
            };
            let result = graph.traverse(
                &entity.name,
                TraverseOpts {
                    depth,
                    relation_types: None,
                    direction: TraverseDirection::Both,
                },
            )?;
            for e in result.entities {
                neighbor_entities.insert(e.id);
            }
        }

        // 3. Drop seeds — those facts already came in via BM25.
        for seed in &seed_entities {
            neighbor_entities.remove(seed);
        }
        if neighbor_entities.is_empty() {
            return Ok(Vec::new());
        }

        // 4. For each neighbor, pull a bounded slice of its facts.
        //    `per_entity` divides the global cap roughly evenly so
        //    a single hub doesn't monopolize the budget.
        let per_entity = (fact_cap / neighbor_entities.len().max(1)).max(1);
        let mut out: Vec<FactId> = Vec::with_capacity(fact_cap);
        for eid in neighbor_entities {
            if out.len() >= fact_cap {
                break;
            }
            let facts = store.fact_list(FactListOpts {
                entity_id: Some(eid),
                limit: Some(per_entity),
                ..Default::default()
            })?;
            for f in facts {
                if !already.contains(&f.id) && !out.contains(&f.id) {
                    out.push(f.id);
                    if out.len() >= fact_cap {
                        break;
                    }
                }
            }
        }
        Ok(out)
    }

    fn effective_weight(opts_weight: f32, config_weight: f32) -> f32 {
        if opts_weight > 0.0 {
            opts_weight
        } else {
            config_weight
        }
    }

    fn rrf_fusion(
        store: &SqliteStore,
        cfg: &Config,
        bm25_results: &[SearchResult],
        semantic_results: Option<&[SearchResult]>,
        (bm25_weight, semantic_weight): (f32, f32),
        query: &str,
        limit: usize,
    ) -> Vec<SearchResult> {
        const RRF_K: f32 = 60.0;

        #[derive(Clone)]
        struct FusedEntry {
            result: SearchResult,
            base_score: f32,
            weighted_score: f32,
        }

        let mut scores: HashMap<FactId, FusedEntry> = HashMap::new();
        for (list, weight) in [
            (bm25_results, bm25_weight),
            (semantic_results.unwrap_or(&[]), semantic_weight),
        ] {
            for result in list {
                let fused_score = weight / (RRF_K + result.rank as f32);
                scores
                    .entry(result.fact_id)
                    .and_modify(|entry| entry.base_score += fused_score)
                    .or_insert_with(|| FusedEntry {
                        result: result.clone(),
                        base_score: fused_score,
                        weighted_score: 0.0,
                    });
            }
        }

        let now_ms = current_epoch_ms();
        #[cfg(feature = "semantic-adapt")]
        let adapter: Option<crate::adapt::DomainAdapter> = if cfg.search.use_adapter {
            store.load_adapter().ok().filter(|a| !a.is_empty())
        } else {
            None
        };

        let mut entries: Vec<FusedEntry> = scores
            .into_values()
            .map(|mut entry| {
                let base_weight = if let Ok(fact) = store.fact_get(&entry.result.fact_id) {
                    let w = compute_fact_weight(store, cfg, &fact, now_ms);
                    hydrate_result_from_fact(store, &mut entry.result, fact);
                    w
                } else {
                    1.0_f32
                };
                #[cfg(feature = "semantic-adapt")]
                let weight = if let Some(ref adapter) = adapter {
                    base_weight * adapter.weight_factor(&entry.result.fact_id.to_string())
                } else {
                    base_weight
                };
                #[cfg(not(feature = "semantic-adapt"))]
                let weight = base_weight;
                entry.weighted_score = entry.base_score * weight;
                entry
            })
            .collect();

        entries.sort_by(|a, b| {
            b.weighted_score
                .partial_cmp(&a.weighted_score)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.result.rank.cmp(&b.result.rank))
                .then_with(|| a.result.content.cmp(&b.result.content))
                .then_with(|| a.result.fact_id.0.cmp(&b.result.fact_id.0))
        });

        // Keep a lexical winner supported by multiple translated concepts
        // if fusion would drop it entirely. Never displace the first choice.
        if limit > 1
            && bm25_weight > 0.0
            && entries.len() > limit
            && let Some(best) = bm25_results.first()
            && !entries[..limit]
                .iter()
                .any(|e| e.result.fact_id == best.fact_id)
            && query.chars().any(|c| ('가'..='힣').contains(&c))
            && crate::sqlite_store::korean::strong_match(query, &best.content)
            && let Some(pos) = entries
                .iter()
                .position(|e| e.result.fact_id == best.fact_id)
        {
            entries.swap(limit - 1, pos);
        }

        entries
            .into_iter()
            .take(limit)
            .enumerate()
            .map(|(rank, entry)| {
                let mut result = entry.result;
                result.score = entry.weighted_score;
                result.rank = rank + 1;
                result
            })
            .collect()
    }

    fn compute_fact_weight(
        store: &SqliteStore,
        cfg: &Config,
        fact: &FactRecord,
        now_ms: u64,
    ) -> f32 {
        let mut weight = 1.0_f32;
        if cfg.search.weight_by_confidence {
            weight *= fact.source_confidence.clamp(0.0, 1.0);
            weight *= fact.relevance_score.clamp(0.1, 1.0);
        }
        let type_key = fact.fact_type.to_string();
        let exempt = cfg.search.decay_exempt_types.contains(&type_key);
        if cfg.search.time_decay_tau_ms > 0 && !exempt {
            let ts = fact.observed_at.unwrap_or(fact.created_at);
            let age_ms = now_ms.saturating_sub(ts);
            weight *= (-(age_ms as f64) / cfg.search.time_decay_tau_ms as f64).exp() as f32;
        }
        if let Some(w) = cfg.search.fact_type_weights.get(&type_key) {
            weight *= *w;
        }
        if cfg.search.entity_centrality_weight > 0.0 {
            let max_fact_count = fact
                .entity_ids
                .iter()
                .filter_map(|eid| store.count_entity_facts(eid).ok())
                .max()
                .unwrap_or(0);
            if max_fact_count > 0 {
                weight *= 1.0
                    + cfg.search.entity_centrality_weight * (1.0 + max_fact_count as f32).log10();
            }
        }
        weight
    }

    fn hydrate_result_from_fact(store: &SqliteStore, result: &mut SearchResult, fact: FactRecord) {
        result.content = fact.content;
        result.fact_type = fact.fact_type;
        result.entity_names = fact
            .entity_ids
            .iter()
            .filter_map(|eid| store.entity_get_by_id(*eid).ok())
            .map(|entity| entity.name)
            .collect();
        result.source = fact.source;
        result.created_at = fact.created_at;
        result.observed_at = fact.observed_at;
    }
}

#[cfg(feature = "semantic")]
fn current_epoch_ms() -> u64 {
    // Re-export of the shared helper so the rest of search.rs doesn't
    // need to reach into the time module — and so the AIDEMEMO_NOW_MS pin
    // applies uniformly across hybrid_search + ingest.
    crate::time::current_epoch_ms()
}

// `embed_text` was an explicit fn re-export; embedding is now done
// through `crate::embedding::EmbeddingProvider::embed`. External callers
// that need a one-shot embed should call:
//   let p = aidememo_core::embedding::load_provider(config)?;
//   let v = p.embed(text)?;
#[cfg(feature = "semantic")]
pub use semantic::{hybrid_search, hybrid_search_with_ctx, hybrid_search_with_hnsw};
