//! Workflow start, overview, and semantic consolidation helpers on `AideMemo`.

use std::collections::BTreeMap;

use crate::AideMemo;
#[cfg(feature = "semantic")]
use crate::AideMemoError;
use crate::error::Result;
use crate::types::{
    EntitySort, EntitySummary, EntityType, EntityTypeBucket, FactListOpts, FactType,
    FactTypeBucket, ListOpts, OverviewOpts, OverviewResult,
};

#[cfg(feature = "semantic")]
use std::collections::{HashMap, HashSet};

#[cfg(feature = "semantic")]
use crate::types::{
    AutoRelateOpts, AutoRelateStats, ConsolidateOpts, ConsolidateStats, EntityId, EntityInput,
    FactId, FactInput, FactRecord, FactUpdate, GacOpts, GacStats, QueryMode, QueryOpts,
    RelationInput, RelationType, SearchOpts, WorkflowStartOpts, WorkflowStartPack,
};

struct EntityTypeBucketAcc {
    entity_type: EntityType,
    count: u64,
    top_examples: Vec<EntitySummary>,
}

struct FactTypeBucketAcc {
    fact_type: FactType,
    count: u64,
}

impl AideMemo {
    /// First-impression overview of the wiki in one round-trip.
    ///
    /// # Errors
    /// Returns an error if reading stats, entities, or facts fails.
    pub fn overview(&self, opts: OverviewOpts) -> Result<OverviewResult> {
        let stats = self.stats()?;
        let entities = self.entity_list(ListOpts {
            sort_by: EntitySort::FactCount,
            limit: None,
            ..Default::default()
        })?;
        let (entity_types, top_entities, orphan_entity_count) =
            summarize_entities(entities, opts.top_n_entities);

        let facts = self.fact_list(FactListOpts {
            limit: None,
            ..Default::default()
        })?;
        let (fact_types, current_fact_count, pinned_fact_count, recent_fact_count) =
            summarize_facts(&facts, opts.recent_days);

        Ok(OverviewResult {
            stats,
            entity_types,
            fact_types,
            top_entities,
            orphan_entity_count,
            recent_fact_count,
            current_fact_count,
            pinned_fact_count,
        })
    }

    /// Start a tracked workflow from a sparse issue or ticket.
    ///
    /// # Errors
    /// Returns an error if `title` is empty, `parent_session_id` is missing,
    /// or persisting the session fails.
    #[cfg(feature = "semantic")]
    pub fn workflow_start(
        &self,
        title: &str,
        opts: WorkflowStartOpts,
    ) -> Result<WorkflowStartPack> {
        let title = title.trim();
        if title.is_empty() {
            return Err(AideMemoError::InvalidInput(
                "workflow title required".into(),
            ));
        }

        let body = trim_opt(opts.body.as_deref());
        let source = trim_opt(opts.source.as_deref());
        let source_id = trim_opt(opts.source_id.as_deref());
        let actor_id = trim_opt(opts.actor_id.as_deref());
        let parent_session_id = trim_opt(opts.parent_session_id.as_deref());

        if let Some(parent_id) = parent_session_id {
            self.entity_get_scoped(parent_id, source_id).map_err(|_| {
                AideMemoError::InvalidInput(format!("parent session `{parent_id}` does not exist"))
            })?;
        }

        let session_name = format!("session-{}", ulid::Ulid::new());
        let session_entity_id = self.entity_add(EntityInput {
            name: session_name.clone(),
            entity_type: Some(EntityType::parse("session")),
            source_page: Some(source.unwrap_or(title).to_string()),
            ..Default::default()
        })?;
        if let Some(parent_id) = parent_session_id {
            self.relation_add(RelationInput {
                source: session_name.clone(),
                target: parent_id.to_string(),
                scope_source_id: source_id.map(str::to_string),
                relation_type: RelationType::new("continued_from"),
                weight: Some(1.0),
                evidence: source.map(|v| vec![v.to_string()]),
            })?;
        }

        let ticket_content = match body {
            Some(b) => format!("Workflow ticket: {title}\n\n{b}"),
            None => format!("Workflow ticket: {title}"),
        };
        let ticket_fact_id = self.add_fact(FactInput {
            content: ticket_content,
            fact_type: Some(FactType::Question),
            entity_ids: Some(vec![session_entity_id]),
            tags: Some(vec!["workflow-start".into(), "ticket".into()]),
            source: source.map(str::to_string),
            source_id: source_id.map(str::to_string),
            actor_id: actor_id.map(str::to_string),
            source_confidence: Some(1.0),
            observed_at: None,
        })?;

        let query_text = match body {
            Some(b) => format!("{title}\n\n{b}"),
            None => title.to_string(),
        };
        let context = self.query(
            &query_text,
            QueryOpts {
                search_limit: opts.limit,
                depth: opts.depth,
                recent_limit: opts.recent_limit,
                since: None,
                current_only: true,
                mode: QueryMode::Hybrid,
                bm25_only: opts.bm25_only,
                source_id: source_id.map(str::to_string),
            },
        )?;

        let typed_hits = self
            .hybrid_search(
                &query_text,
                SearchOpts {
                    limit: Some(30),
                    current_only: true,
                    bm25_only: opts.bm25_only,
                    source_id: source_id.map(str::to_string),
                    ..Default::default()
                },
            )
            .unwrap_or_default();

        Ok(WorkflowStartPack {
            session_id: session_name.clone(),
            export: workflow_resume_exports(&session_name, source_id),
            title: title.to_string(),
            source: source.map(str::to_string),
            source_id: source_id.map(str::to_string),
            actor_id: actor_id.map(str::to_string),
            parent_session_id: parent_session_id.map(str::to_string),
            ticket_fact_id: ticket_fact_id.to_string(),
            context,
            prior_lessons: filter_hits_by_type(&typed_hits, FactType::Lesson, 5),
            prior_errors: filter_hits_by_type(&typed_hits, FactType::Error, 5),
            relevant_decisions: filter_hits_by_type(&typed_hits, FactType::Decision, 5),
        })
    }

    /// Auto-relate sweep: link distinct entities across semantically similar facts.
    ///
    /// # Errors
    /// Returns an error if reading facts/relations or adding edges fails.
    #[cfg(feature = "semantic")]
    pub fn auto_relate(&self, opts: AutoRelateOpts) -> Result<AutoRelateStats> {
        let limit = opts.top_k.saturating_add(1).max(2);
        let facts = self.fact_list(FactListOpts {
            limit: None,
            ..Default::default()
        })?;
        let mut stats = AutoRelateStats {
            facts_processed: 0,
            pairs_evaluated: 0,
            edges_created: 0,
            edges_skipped_same_entity: 0,
            edges_skipped_existing: 0,
        };
        let mut existing: HashSet<(Option<String>, EntityId, EntityId)> = self
            .store
            .read()
            .relations_list_all()?
            .into_iter()
            .map(|r| (r.scope_source_id, r.source_id, r.target_id))
            .collect();

        for fact in &facts {
            stats.facts_processed += 1;
            let candidate_limit = if fact.source_id.is_none() {
                facts.len().max(limit)
            } else {
                limit
            };
            let results = self.hybrid_search(
                &fact.content,
                SearchOpts {
                    limit: Some(candidate_limit),
                    bm25_only: false,
                    current_only: true,
                    source_id: fact.source_id.clone(),
                    ..Default::default()
                },
            )?;
            let mut same_scope = 0usize;
            for hit in results {
                if hit.fact_id == fact.id {
                    continue;
                }
                let other = self.fact_get(&hit.fact_id)?;
                if other.source_id != fact.source_id {
                    continue;
                }
                if same_scope >= opts.top_k {
                    break;
                }
                same_scope += 1;
                if hit.score < opts.threshold {
                    continue;
                }
                self.link_fact_entity_pairs(
                    fact,
                    &other,
                    hit.score,
                    &opts,
                    &mut existing,
                    &mut stats,
                )?;
            }
        }
        Ok(stats)
    }

    #[cfg(feature = "semantic")]
    fn link_fact_entity_pairs(
        &self,
        fact: &FactRecord,
        other: &FactRecord,
        score: f32,
        opts: &AutoRelateOpts,
        existing: &mut HashSet<(Option<String>, EntityId, EntityId)>,
        stats: &mut AutoRelateStats,
    ) -> Result<()> {
        for src in &fact.entity_ids {
            for tgt in &other.entity_ids {
                stats.pairs_evaluated += 1;
                if src == tgt {
                    stats.edges_skipped_same_entity += 1;
                    continue;
                }
                let pair = (fact.source_id.clone(), *src, *tgt);
                if existing.contains(&pair) {
                    stats.edges_skipped_existing += 1;
                    continue;
                }
                if !opts.dry_run {
                    let src_name = self.entity_get_by_id(*src)?.name;
                    let tgt_name = self.entity_get_by_id(*tgt)?.name;
                    self.relation_add(RelationInput {
                        source: src_name,
                        target: tgt_name,
                        scope_source_id: fact.source_id.clone(),
                        relation_type: RelationType::new("related"),
                        weight: Some(score),
                        evidence: Some(vec![format!("auto-relate via fact {}", fact.id)]),
                    })?;
                }
                existing.insert(pair);
                stats.edges_created += 1;
            }
        }
        Ok(())
    }

    /// Pairwise semantic-dedup + TTL expiration pass over current facts.
    ///
    /// # Errors
    /// Returns an error if loading embeddings, reading facts, or superseding fails.
    #[cfg(feature = "semantic")]
    pub fn consolidate_semantic(&self, opts: ConsolidateOpts) -> Result<ConsolidateStats> {
        let mut stats = ConsolidateStats::default();
        if opts.semantic_threshold <= 0.0 && opts.ttl_days_by_type.is_empty() {
            return Ok(stats);
        }
        let facts = self.fact_list(FactListOpts {
            current_only: true,
            limit: None,
            ..Default::default()
        })?;
        stats.facts_processed = facts.len();
        let mut superseded = HashSet::new();

        if opts.semantic_threshold > 0.0 && facts.len() >= 2 {
            self.apply_semantic_dedup(&facts, &opts, &mut superseded, &mut stats)?;
        }
        if !opts.ttl_days_by_type.is_empty() {
            self.apply_ttl_expiry(&facts, &opts, &superseded, &mut stats)?;
        }
        Ok(stats)
    }

    #[cfg(feature = "semantic")]
    fn apply_semantic_dedup(
        &self,
        facts: &[FactRecord],
        opts: &ConsolidateOpts,
        superseded: &mut HashSet<FactId>,
        stats: &mut ConsolidateStats,
    ) -> Result<()> {
        let embeds = self.embed_fact_map(facts)?;
        let mut to_apply: Vec<(FactId, FactId)> = Vec::new();
        let mut max_cos: f32 = 0.0;

        for i in 0..facts.len() {
            if superseded.contains(&facts[i].id) {
                continue;
            }
            for j in (i + 1)..facts.len() {
                if superseded.contains(&facts[j].id)
                    || facts[i].source_id.as_deref() != facts[j].source_id.as_deref()
                {
                    continue;
                }
                let cos = cosine_f32(&embeds[&facts[i].id], &embeds[&facts[j].id]);
                max_cos = max_cos.max(cos);
                if cos < opts.semantic_threshold {
                    continue;
                }
                let (older, newer) = pick_older_fact(&facts[i], &facts[j]);
                superseded.insert(older);
                to_apply.push((older, newer));
            }
        }

        stats.pairs_found = to_apply.len();
        stats.max_cosine = max_cos;
        if !opts.dry_run {
            for (old, new) in &to_apply {
                if let Ok(rec) = self.fact_get(old)
                    && rec.superseded_at.is_none()
                {
                    self.fact_supersede(old, new)?;
                    stats.supersedes_applied += 1;
                }
            }
        }
        Ok(())
    }

    #[cfg(feature = "semantic")]
    fn apply_ttl_expiry(
        &self,
        facts: &[FactRecord],
        opts: &ConsolidateOpts,
        superseded: &HashSet<FactId>,
        stats: &mut ConsolidateStats,
    ) -> Result<()> {
        let now_ms = crate::time::current_epoch_ms();
        for fact in facts {
            if superseded.contains(&fact.id) || fact.superseded_at.is_some() {
                continue;
            }
            let type_str = fact.fact_type.to_string();
            let Some(&ttl_days) = opts.ttl_days_by_type.get(&type_str) else {
                continue;
            };
            let cutoff_ms = now_ms.saturating_sub(ttl_days * 24 * 60 * 60 * 1000);
            if fact.created_at < cutoff_ms {
                if !opts.dry_run {
                    self.fact_update(
                        &fact.id,
                        FactUpdate {
                            superseded_at: Some(now_ms),
                            ..Default::default()
                        },
                    )?;
                }
                stats.expired_applied += 1;
            }
        }
        Ok(())
    }

    /// Geometry-Aware Consolidation (GAC) clustering and routing pass.
    ///
    /// # Errors
    /// Returns an error if `theta` is out of `(0, 1]` or embedding/mutation fails.
    #[cfg(feature = "semantic")]
    pub fn consolidate_gac(&self, opts: GacOpts) -> Result<GacStats> {
        let mut stats = GacStats {
            theta: opts.theta,
            ..Default::default()
        };
        if opts.theta <= 0.0 || opts.theta > 1.0 {
            return Err(AideMemoError::InvalidInput(format!(
                "GacOpts.theta must be in (0, 1], got {}",
                opts.theta
            )));
        }
        let all_current = self.fact_list(FactListOpts {
            current_only: true,
            limit: None,
            ..Default::default()
        })?;
        let total_current = all_current.len();
        let facts: Vec<_> = if opts.protected_types.is_empty() {
            all_current
        } else {
            all_current
                .into_iter()
                .filter(|f| !opts.protected_types.contains(&f.fact_type))
                .collect()
        };
        stats.protected_skipped = total_current - facts.len();
        stats.facts_processed = facts.len();
        if facts.len() < 2 {
            stats.n_clusters = facts.len();
            stats.n_singletons = facts.len();
            return Ok(stats);
        }

        let embeds = self.embed_fact_map(&facts)?;
        let clusters = cluster_facts(&facts, &embeds, opts.theta);
        let decisions = classify_gac_clusters(&clusters, &facts, &embeds, &opts, &mut stats);
        if !opts.dry_run {
            self.execute_gac_decisions(&facts, &decisions, &opts, &mut stats)?;
        }
        Ok(stats)
    }

    #[cfg(feature = "semantic")]
    fn embed_fact_map(&self, facts: &[FactRecord]) -> Result<HashMap<FactId, Vec<f32>>> {
        let provider = self.embed_provider()?;
        let mut embeds = HashMap::with_capacity(facts.len());
        for f in facts {
            embeds.insert(f.id, provider.embed_document(&f.content)?);
        }
        Ok(embeds)
    }

    #[cfg(feature = "semantic")]
    fn execute_gac_decisions(
        &self,
        facts: &[FactRecord],
        decisions: &[GacDecision],
        opts: &GacOpts,
        stats: &mut GacStats,
    ) -> Result<()> {
        for d in decisions {
            let new_id = facts[d.representative].id;
            for &loser_idx in &d.supersede_losers {
                let old_id = facts[loser_idx].id;
                if old_id == new_id {
                    continue;
                }
                if let Ok(rec) = self.fact_get(&old_id)
                    && rec.superseded_at.is_none()
                    && self.fact_supersede(&old_id, &new_id).is_ok()
                {
                    if d.tight {
                        stats.tight_collapsed += 1;
                    } else {
                        stats.spread_archived += 1;
                    }
                }
            }
        }
        if opts.use_cold_tier {
            let mut to_archive = Vec::new();
            for d in decisions {
                for &loser_idx in &d.archive_losers {
                    to_archive.push(facts[loser_idx].id);
                }
            }
            if !to_archive.is_empty() {
                stats.archived_to_cold = self.archive_facts(&to_archive)?;
                for d in decisions {
                    let count = d.archive_losers.len();
                    if d.tight {
                        stats.tight_collapsed += count;
                    } else {
                        stats.spread_archived += count;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(feature = "semantic")]
struct GacDecision {
    representative: usize,
    supersede_losers: Vec<usize>,
    archive_losers: Vec<usize>,
    tight: bool,
}

#[cfg(feature = "semantic")]
fn cluster_facts(
    facts: &[FactRecord],
    embeds: &HashMap<FactId, Vec<f32>>,
    theta: f32,
) -> HashMap<usize, Vec<usize>> {
    fn find(parent: &mut [usize], x: usize) -> usize {
        let mut r = x;
        while parent[r] != r {
            r = parent[r];
        }
        let mut cur = x;
        while parent[cur] != r {
            let nxt = parent[cur];
            parent[cur] = r;
            cur = nxt;
        }
        r
    }

    let n = facts.len();
    let mut parent: Vec<usize> = (0..n).collect();
    for i in 0..n {
        for j in (i + 1)..n {
            if facts[i].source_id.as_deref() != facts[j].source_id.as_deref() {
                continue;
            }
            if cosine_f32(&embeds[&facts[i].id], &embeds[&facts[j].id]) >= theta {
                let ri = find(&mut parent, i);
                let rj = find(&mut parent, j);
                if ri != rj {
                    parent[ri] = rj;
                }
            }
        }
    }
    let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        clusters.entry(find(&mut parent, i)).or_default().push(i);
    }
    clusters
}

#[cfg(feature = "semantic")]
fn classify_gac_clusters(
    clusters: &HashMap<usize, Vec<usize>>,
    facts: &[FactRecord],
    embeds: &HashMap<FactId, Vec<f32>>,
    opts: &GacOpts,
    stats: &mut GacStats,
) -> Vec<GacDecision> {
    let theta_prime = 1.0 - opts.theta;
    let mut decisions = Vec::new();
    for members in clusters.values() {
        stats.n_clusters += 1;
        if members.len() < 2 {
            stats.n_singletons += 1;
            continue;
        }
        stats.n_multi_clusters += 1;
        stats.max_cluster_size = stats.max_cluster_size.max(members.len());

        let m = members.len();
        let (d_bar, per_member_sum) = cluster_distances(members, facts, embeds);
        stats.max_dbar = stats.max_dbar.max(d_bar);
        let tight = d_bar < theta_prime;
        if tight {
            stats.tight_clusters += 1;
            stats.tight_facts += m;
        } else {
            stats.spread_clusters += 1;
            stats.spread_facts += m;
        }

        let (rep_local, survivors) =
            select_cluster_survivors(members, facts, &per_member_sum, tight, opts);
        let mut supersede_losers = Vec::new();
        let mut archive_losers = Vec::new();
        for (i, &member_idx) in members.iter().enumerate() {
            if survivors.contains(&i) {
                continue;
            }
            if opts.use_cold_tier {
                archive_losers.push(member_idx);
            } else {
                supersede_losers.push(member_idx);
            }
        }
        decisions.push(GacDecision {
            representative: members[rep_local],
            supersede_losers,
            archive_losers,
            tight,
        });
    }
    decisions
}

#[cfg(feature = "semantic")]
fn cluster_distances(
    members: &[usize],
    facts: &[FactRecord],
    embeds: &HashMap<FactId, Vec<f32>>,
) -> (f32, Vec<f32>) {
    let m = members.len();
    let mut sum_dist = 0.0_f32;
    let mut pair_count = 0usize;
    let mut per_member_sum = vec![0.0_f32; m];
    for a in 0..m {
        for b in (a + 1)..m {
            let d = 1.0
                - cosine_f32(
                    &embeds[&facts[members[a]].id],
                    &embeds[&facts[members[b]].id],
                );
            sum_dist += d;
            pair_count += 1;
            per_member_sum[a] += d;
            per_member_sum[b] += d;
        }
    }
    let d_bar = if pair_count == 0 {
        0.0
    } else {
        sum_dist / pair_count as f32
    };
    (d_bar, per_member_sum)
}

#[cfg(feature = "semantic")]
fn select_cluster_survivors(
    members: &[usize],
    facts: &[FactRecord],
    per_member_sum: &[f32],
    tight: bool,
    opts: &GacOpts,
) -> (usize, Vec<usize>) {
    let m = members.len();
    if tight {
        let newest = (0..m)
            .max_by_key(|&i| facts[members[i]].created_at)
            .unwrap_or(0);
        return (newest, vec![newest]);
    }
    let medoid = (0..m)
        .min_by(|&a, &b| {
            per_member_sum[a]
                .partial_cmp(&per_member_sum[b])
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(0);
    let mut survivors = vec![medoid];
    if opts.spread_residual_budget > 0 {
        let mut others: Vec<usize> = (0..m).filter(|&i| i != medoid).collect();
        others.sort_by(|&a, &b| {
            per_member_sum[b]
                .partial_cmp(&per_member_sum[a])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        survivors.extend(others.into_iter().take(opts.spread_residual_budget));
    }
    (medoid, survivors)
}

#[cfg(feature = "semantic")]
fn pick_older_fact(a: &FactRecord, b: &FactRecord) -> (FactId, FactId) {
    if a.created_at < b.created_at
        || (a.created_at == b.created_at && a.id.0.to_string() < b.id.0.to_string())
    {
        (a.id, b.id)
    } else {
        (b.id, a.id)
    }
}

#[cfg(feature = "semantic")]
fn filter_hits_by_type(
    hits: &[crate::types::SearchResult],
    fact_type: FactType,
    take_n: usize,
) -> Vec<crate::types::SearchResult> {
    hits.iter()
        .filter(|hit| hit.fact_type == fact_type)
        .take(take_n)
        .cloned()
        .collect()
}

#[cfg(feature = "semantic")]
fn trim_opt(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

#[cfg(feature = "semantic")]
fn workflow_resume_exports(session_id: &str, source_id: Option<&str>) -> String {
    fn shell_quote(value: &str) -> String {
        format!("'{}'", value.replace('\'', "'\"'\"'"))
    }
    let mut exports = format!(
        "export AIDEMEMO_SESSION_ID={}",
        shell_quote(session_id.trim())
    );
    if let Some(source_id) = trim_opt(source_id) {
        exports.push_str("\nexport AIDEMEMO_SOURCE_ID=");
        exports.push_str(&shell_quote(source_id));
    }
    exports
}

#[cfg(feature = "semantic")]
fn cosine_f32(a: &[f32], b: &[f32]) -> f32 {
    use simsimd::SpatialSimilarity;
    if a.is_empty() || b.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    match f32::cosine(a, b) {
        Some(distance) => (1.0 - distance) as f32,
        None => 0.0,
    }
}

fn summarize_entities(
    entities: Vec<EntitySummary>,
    top_n: usize,
) -> (Vec<EntityTypeBucket>, Vec<EntitySummary>, u64) {
    let mut orphan_count = 0u64;
    let mut by_type: BTreeMap<String, EntityTypeBucketAcc> = BTreeMap::new();
    for e in &entities {
        if e.fact_count == 0 {
            orphan_count += 1;
        }
        let bucket =
            by_type
                .entry(e.entity_type.to_string())
                .or_insert_with(|| EntityTypeBucketAcc {
                    entity_type: e.entity_type.clone(),
                    count: 0,
                    top_examples: Vec::new(),
                });
        bucket.count += 1;
        if bucket.top_examples.len() < top_n {
            bucket.top_examples.push(e.clone());
        }
    }
    let mut entity_types: Vec<EntityTypeBucket> = by_type
        .into_values()
        .map(|b| EntityTypeBucket {
            entity_type: b.entity_type,
            count: b.count,
            top_examples: b.top_examples,
        })
        .collect();
    entity_types.sort_by_key(|b| std::cmp::Reverse(b.count));
    let top_entities = entities.into_iter().take(top_n).collect();
    (entity_types, top_entities, orphan_count)
}

fn summarize_facts(
    facts: &[crate::types::FactRecord],
    recent_days: u64,
) -> (Vec<FactTypeBucket>, u64, u64, u64) {
    let cutoff_ms = if recent_days == 0 {
        0
    } else {
        crate::time::current_epoch_ms().saturating_sub(recent_days * 24 * 60 * 60 * 1_000)
    };
    let mut by_type: BTreeMap<String, FactTypeBucketAcc> = BTreeMap::new();
    let (mut current_count, mut pinned_count, mut recent_count) = (0u64, 0u64, 0u64);
    for f in facts {
        let bucket = by_type
            .entry(f.fact_type.to_string())
            .or_insert_with(|| FactTypeBucketAcc {
                fact_type: f.fact_type,
                count: 0,
            });
        bucket.count += 1;
        if f.superseded_at.is_none() {
            current_count += 1;
        }
        if f.pinned {
            pinned_count += 1;
        }
        if f.created_at >= cutoff_ms {
            recent_count += 1;
        }
    }
    let mut fact_types: Vec<FactTypeBucket> = by_type
        .into_values()
        .map(|b| FactTypeBucket {
            fact_type: b.fact_type,
            count: b.count,
        })
        .collect();
    fact_types.sort_by_key(|b| std::cmp::Reverse(b.count));
    (fact_types, current_count, pinned_count, recent_count)
}
