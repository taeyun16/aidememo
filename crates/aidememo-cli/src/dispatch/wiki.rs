//! Handlers for entity, graph, search, query, extract, overview, and auto-relate commands.

use aidememo_core::{
    AideMemo, AideMemoError, Config, EntityInput, FactListOpts, LintReport, ListOpts, QueryOpts,
    SearchOpts, TraverseDirection, TraverseOpts,
};
use std::path::Path;

use super::runtime::{
    default_actor_id, fmt, parse_csv_list, parse_entity_sort, parse_entity_type, read_stdin_string,
    resolve_cli_source_id, resolve_until, set_opt_strs, to_json, try_daemon_tool, with_wiki,
    with_wiki_mut,
};
use crate::cmd::mcp_tools::memory::{
    apply_extracted_candidates, execute_entity_describe, run_extract,
};
use crate::cmd::mcp_tools::query::run_search_query;
use crate::cmd::{
    AutoRelateSub, EntitySub, ExtractSub, LintSub, OverviewSub, PathSub, QuerySub, SearchSub,
    TraverseSub,
};
use crate::{call_daemon_tool, output, parse_iso_to_epoch_ms, resolve_since};

pub(super) fn handle_entity(
    path: &Path,
    config: Config,
    sub: EntitySub,
    json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        EntitySub::Add {
            name,
            entity_type,
            tags,
            aliases,
            source_page,
        } => with_wiki_mut(path, config, |wiki| {
            let id = wiki.entity_add(EntityInput {
                name: name.clone(),
                entity_type: parse_entity_type(entity_type),
                tags: parse_csv_list(tags),
                aliases: parse_csv_list(aliases),
                source_page,
            })?;
            Ok(format!("Added entity '{name}' with ID {id}"))
        }),
        EntitySub::Get { source_id, name } => {
            let source_id = resolve_cli_source_id(source_id.as_deref(), false, path, &config);
            let mut rpc = serde_json::json!({ "name": name });
            set_opt_strs(&mut rpc, &[("source_id", source_id.as_deref())]);
            if let Some(res) = try_daemon_tool(path, &config, "aidememo_entity_get", rpc) {
                return res;
            }
            with_wiki(path, config, |wiki| {
                output::format_entity(
                    &wiki.entity_get_scoped(&name, source_id.as_deref())?,
                    fmt(json),
                )
            })
        }
        EntitySub::List { .. } => entity_list(path, config, sub, json),
        EntitySub::Rename { old_name, new_name } => with_wiki_mut(path, config, |wiki| {
            wiki.entity_rename(&old_name, &new_name)?;
            Ok(format!("Renamed '{old_name}' to '{new_name}'"))
        }),
        EntitySub::Alias { name, alias } => with_wiki_mut(path, config, |wiki| {
            wiki.entity_alias_add(&name, &alias)?;
            Ok(format!("Added alias '{alias}' to entity '{name}'"))
        }),
        EntitySub::Delete { name } => with_wiki_mut(path, config, |wiki| {
            wiki.entity_delete(&name)?;
            Ok(format!("Deleted entity '{name}'"))
        }),
        EntitySub::Describe {
            from_stdin,
            clear,
            content,
            name,
        } => entity_describe(path, config, from_stdin, clear, content, name),
        EntitySub::Show {
            recent,
            source_id,
            name,
        } => entity_show(path, config, recent, source_id, name, json),
    }
}

fn entity_describe(
    path: &Path,
    config: Config,
    from_stdin: bool,
    clear: bool,
    content: Option<String>,
    name: String,
) -> Result<String, AideMemoError> {
    with_wiki_mut(path, config, |wiki| {
        let summary = if clear {
            String::new()
        } else if from_stdin {
            read_stdin_string()?.trim().to_string()
        } else {
            content.clone().ok_or_else(|| {
                AideMemoError::InvalidInput(
                    "describe needs CONTENT, --from-stdin, or --clear".into(),
                )
            })?
        };
        execute_entity_describe(wiki, &name, &summary)
    })
}

fn entity_show(
    path: &Path,
    config: Config,
    recent: Option<usize>,
    source_id: Option<String>,
    name: String,
    json: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(source_id.as_deref(), false, path, &config);
    let current_only = crate::cmd::project::current_only(&config, source_id.as_deref());
    with_wiki(path, config, |wiki| {
        let entity = wiki.entity_get_scoped(&name, source_id.as_deref())?;
        let facts = wiki.recent_facts(FactListOpts {
            entity_id: Some(entity.id),
            source_id,
            limit: Some(recent.unwrap_or(5)),
            current_only,
            ..Default::default()
        })?;
        output::format_entity_show(&entity, &facts, fmt(json))
    })
}

fn entity_list(
    path: &Path,
    config: Config,
    sub: EntitySub,
    json: bool,
) -> Result<String, AideMemoError> {
    let EntitySub::List {
        sort,
        entity_type,
        min_facts,
        limit,
        source_id,
    } = sub
    else {
        unreachable!()
    };
    let source_id = resolve_cli_source_id(source_id.as_deref(), false, path, &config);
    let mut rpc = serde_json::json!({});
    if let Some(l) = limit {
        rpc["limit"] = serde_json::json!(l);
    }
    set_opt_strs(
        &mut rpc,
        &[
            ("type", entity_type.as_deref()),
            ("source_id", source_id.as_deref()),
        ],
    );
    if let Some(res) = try_daemon_tool(path, &config, "aidememo_entity_list", rpc) {
        return res;
    }
    with_wiki(path, config, |wiki| {
        let entities = wiki.entity_list_scoped(
            ListOpts {
                entity_type: parse_entity_type(entity_type),
                min_facts,
                sort_by: parse_entity_sort(sort),
                limit,
                offset: 0,
            },
            source_id.as_deref(),
        )?;
        output::format_entity_list(&entities, fmt(json))
    })
}

pub(super) fn handle_traverse(
    path: &Path,
    config: Config,
    sub: TraverseSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(sub.source_id.as_deref(), false, path, &config);
    let mut rpc = serde_json::json!({ "entity": sub.entity, "depth": sub.depth.unwrap_or(2) });
    set_opt_strs(&mut rpc, &[("source_id", source_id.as_deref())]);
    if let Some(res) = try_daemon_tool(path, &config, "aidememo_traverse", rpc) {
        return res;
    }
    with_wiki(path, config, |wiki| {
        let result = wiki.traverse_scoped(
            &sub.entity,
            TraverseOpts {
                depth: sub.depth.unwrap_or(2),
                relation_types: None,
                direction: TraverseDirection::Forward,
            },
            source_id.as_deref(),
        )?;
        output::format_traverse(&result, fmt(json))
    })
}

pub(super) fn handle_path(
    path: &Path,
    config: Config,
    sub: PathSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(sub.source_id.as_deref(), false, path, &config);
    let mut rpc = serde_json::json!({ "from": sub.from, "to": sub.to });
    set_opt_strs(&mut rpc, &[("source_id", source_id.as_deref())]);
    if let Some(res) = try_daemon_tool(path, &config, "aidememo_path", rpc) {
        return res;
    }
    with_wiki(path, config, |wiki| {
        let path_steps = wiki.path_find_scoped(&sub.from, &sub.to, source_id.as_deref())?;
        if json {
            return to_json(
                &serde_json::json!({ "from": &sub.from, "to": &sub.to, "steps": path_steps }),
                "path",
            );
        }
        let Some(steps) = path_steps else {
            return Ok(format!("No path found from '{}' to '{}'", sub.from, sub.to));
        };
        let mut out = format!("Path from '{}' to '{}':\n", sub.from, sub.to);
        let name_of = |id| {
            wiki.entity_get_by_id_scoped(id, source_id.as_deref())
                .map(|e| e.name)
                .unwrap_or_default()
        };
        for (i, step) in steps.iter().enumerate() {
            out.push_str(&format!(
                "  {}: {} --{}--> {}\n",
                i + 1,
                name_of(step.from),
                step.relation_type,
                name_of(step.to)
            ));
        }
        Ok(out)
    })
}

pub(super) fn handle_lint(
    path: &Path,
    config: Config,
    sub: LintSub,
    json: bool,
) -> Result<String, AideMemoError> {
    if let Some(res) = try_daemon_tool(path, &config, "aidememo_lint", serde_json::json!({})) {
        return res;
    }
    with_wiki(path, config, |wiki| {
        let (issues, stats) = (wiki.lint()?, wiki.stats()?);
        let report = LintReport {
            issues,
            entity_count: stats.entity_count,
            fact_count: stats.fact_count,
            relation_count: stats.relation_count,
        };
        output::format_lint_report(&report, fmt(sub.json || json))
    })
}

struct SearchCtx {
    current_only: bool,
    since_ms: Option<u64>,
    until_ms: Option<u64>,
    as_of_ms: Option<u64>,
    default_limit: usize,
    bm25_weight: f32,
    semantic_weight: f32,
    config_auto_hybrid: bool,
}

impl SearchCtx {
    fn build_opts(&self, sub: &SearchSub, session_id: Option<String>) -> (SearchOpts, bool) {
        let auto_hybrid = !sub.bm25_only && (sub.auto || self.config_auto_hybrid);
        let opts = SearchOpts {
            limit: sub.limit.or(Some(self.default_limit)),
            min_confidence: sub.min_confidence,
            source_id: sub.source_id.clone(),
            entity_filter: None,
            bm25_weight: self.bm25_weight,
            semantic_weight: self.semantic_weight,
            since: self.since_ms,
            until: self.until_ms,
            session_id,
            current_only: self.current_only,
            as_of: self.as_of_ms,
            bm25_only: sub.bm25_only || !(sub.hybrid || auto_hybrid) || self.semantic_weight == 0.0,
            include_archive: sub.include_archive,
        };
        (opts, auto_hybrid && !sub.hybrid)
    }
}

pub(super) fn handle_search(
    path: &Path,
    config: Config,
    mut sub: SearchSub,
    json: bool,
) -> Result<String, AideMemoError> {
    sub.source_id = resolve_cli_source_id(sub.source_id.as_deref(), false, path, &config);
    let ctx = SearchCtx {
        current_only: sub.as_of.is_none()
            && crate::cmd::project::current_only(&config, sub.source_id.as_deref()),
        since_ms: resolve_since(sub.since.as_deref(), sub.last.as_deref())?,
        until_ms: resolve_until(sub.until.as_deref())?,
        as_of_ms: sub
            .as_of
            .as_deref()
            .map(parse_iso_to_epoch_ms)
            .transpose()?,
        default_limit: config.search.default_limit,
        bm25_weight: config.search.bm25_weight,
        semantic_weight: config.search.semantic_weight,
        config_auto_hybrid: config.search.auto_hybrid,
    };

    if sub.all_projects {
        return run_search_all_projects(config, &sub, &ctx, json);
    }
    let search_args = build_search_daemon_args(&sub, &ctx)?;
    if let Some(ref via) = sub.via {
        return call_daemon_tool(via, "aidememo_search", search_args);
    }
    if let Some(res) = try_daemon_tool(path, &config, "aidememo_search", search_args) {
        return res;
    }

    with_wiki_mut(path, config, |wiki| {
        let session_id = aidememo_core::ulid::Ulid::new().to_string();
        let (opts, adaptive) = ctx.build_opts(&sub, Some(session_id.clone()));
        let results = run_search_query(
            wiki,
            &sub.query,
            opts,
            adaptive,
            sub.traverse_from.as_deref(),
            sub.traverse_depth.unwrap_or(2),
        )?;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| AideMemoError::Internal(format!("system clock error: {e}")))?
            .as_millis() as u64;
        wiki.search_session_add(&aidememo_core::SearchSession {
            id: session_id,
            query: sub.query.clone(),
            timestamp,
            result_count: results.len(),
        })?;
        output::format_search_results(&results, wiki, fmt(sub.json || json))
    })
}

fn build_search_daemon_args(
    sub: &SearchSub,
    ctx: &SearchCtx,
) -> Result<serde_json::Value, AideMemoError> {
    let config_auto_hybrid = ctx.config_auto_hybrid;
    let default_limit = ctx.default_limit;
    let mut arguments = serde_json::json!({
        "query": sub.query,
        "limit": sub.limit.unwrap_or(default_limit),
        "bm25_only": sub.bm25_only || !(sub.hybrid || sub.auto || config_auto_hybrid),
        "auto_hybrid": !sub.bm25_only && (sub.auto || config_auto_hybrid) && !sub.hybrid,
        "current_only": ctx.current_only,
        "include_archive": sub.include_archive,
    });
    set_opt_strs(
        &mut arguments,
        &[
            ("since", sub.since.as_deref()),
            ("until", sub.until.as_deref()),
            ("as_of", sub.as_of.as_deref()),
            ("source_id", sub.source_id.as_deref()),
        ],
    );
    if let Some(c) = sub.min_confidence {
        arguments["min_confidence"] =
            serde_json::Value::Number(serde_json::Number::from_f64(c as f64).ok_or_else(|| {
                AideMemoError::InvalidInput(format!("invalid min-confidence: {c}"))
            })?);
    }
    Ok(arguments)
}

fn run_search_all_projects(
    config: Config,
    sub: &SearchSub,
    ctx: &SearchCtx,
    json: bool,
) -> Result<String, AideMemoError> {
    if config.projects.is_empty() {
        return Err(AideMemoError::InvalidInput(
            "no projects registered — `aidememo project create` first".into(),
        ));
    }
    let limit = sub.limit.or(Some(ctx.default_limit));
    let mut all: Vec<(String, aidememo_core::SearchResult)> = config
        .projects
        .keys()
        .flat_map(|proj| search_single_project(proj, &config, sub, ctx))
        .collect();
    all.sort_by(|a, b| {
        b.1.score
            .partial_cmp(&a.1.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if let Some(l) = limit {
        all.truncate(l);
    }
    for (i, (_p, r)) in all.iter_mut().enumerate() {
        r.rank = i + 1;
    }
    render_all_projects_results(&sub.query, config.projects.len(), &all, sub.json || json)
}

fn search_single_project(
    proj_name: &str,
    config: &Config,
    sub: &SearchSub,
    ctx: &SearchCtx,
) -> Vec<(String, aidememo_core::SearchResult)> {
    let Some(store_path) = config.project_path(proj_name) else {
        return Vec::new();
    };
    let wiki = match AideMemo::open(&store_path, config.clone()) {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(project = %proj_name, store = %store_path.display(), "[aidememo search] skipping project: {e}");
            return Vec::new();
        }
    };
    let (opts, adaptive) = ctx.build_opts(sub, None);
    match run_search_query(&wiki, &sub.query, opts, adaptive, None, 2) {
        Ok(hits) => hits
            .into_iter()
            .map(|h| (proj_name.to_string(), h))
            .collect(),
        Err(e) => {
            tracing::warn!(project = %proj_name, "[aidememo search] project search failed: {e}");
            Vec::new()
        }
    }
}

fn render_all_projects_results(
    query: &str,
    project_count: usize,
    all: &[(String, aidememo_core::SearchResult)],
    json: bool,
) -> Result<String, AideMemoError> {
    if json {
        let payload: Vec<_> = all
            .iter()
            .map(|(p, r)| serde_json::json!({ "project": p, "result": r }))
            .collect();
        return to_json(&payload, "all-projects search");
    }
    let mut out = format!(
        "Search '{query}' across {project_count} project(s) — {} hit(s)\n\n",
        all.len()
    );
    for (proj, r) in all {
        out.push_str(&format!(
            "  [{proj}] [{}] {}  (score={:.3})\n",
            r.fact_id,
            r.content.chars().take(60).collect::<String>(),
            r.score
        ));
    }
    Ok(out)
}

pub(super) fn handle_query(
    path: &Path,
    config: Config,
    sub: QuerySub,
    json: bool,
) -> Result<String, AideMemoError> {
    let since_ms = resolve_since(None, sub.last.as_deref())?;
    let source_id = resolve_cli_source_id(sub.source_id.as_deref(), false, path, &config);
    let current_only = crate::cmd::project::current_only(&config, source_id.as_deref());
    let mode = sub
        .mode
        .as_deref()
        .map(aidememo_core::QueryMode::parse)
        .unwrap_or_default();
    let mut rpc = serde_json::json!({
        "topic": sub.topic,
        "limit": sub.limit.unwrap_or(10),
        "depth": sub.depth.unwrap_or(2),
        "recent_limit": sub.recent_limit.unwrap_or(10),
        "mode": sub.mode.as_deref().unwrap_or("hybrid"),
        "bm25_only": sub.bm25_only,
    });
    set_opt_strs(&mut rpc, &[("source_id", source_id.as_deref())]);
    if let Some(res) = try_daemon_tool(path, &config, "aidememo_query", rpc) {
        return res;
    }
    with_wiki(path, config, |wiki| {
        let result = wiki.query(
            &sub.topic,
            QueryOpts {
                search_limit: sub.limit.unwrap_or(10),
                depth: sub.depth.unwrap_or(2),
                recent_limit: sub.recent_limit.unwrap_or(10),
                since: since_ms,
                current_only,
                mode,
                bm25_only: sub.bm25_only,
                source_id,
            },
        )?;
        if json {
            return to_json(&result, "query");
        }
        output::format_query_result(&result)
    })
}

pub(super) fn handle_extract(
    store_path: &Path,
    config: Config,
    sub: ExtractSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let raw_text = if sub.from_stdin {
        read_stdin_string()?
    } else {
        sub.text.ok_or_else(|| {
            AideMemoError::InvalidInput("provide TEXT positional or pass --from-stdin".into())
        })?
    };
    let (min_conf, max_cands) = (
        sub.min_confidence.unwrap_or(0.5),
        sub.max_candidates.unwrap_or(20),
    );

    let read_source_id = resolve_cli_source_id(None, false, store_path, &config);
    let write_source_id = resolve_cli_source_id(None, true, store_path, &config);
    with_wiki_mut(store_path, config, |wiki| {
        let candidates = run_extract(
            wiki,
            &raw_text,
            max_cands,
            min_conf,
            sub.llm,
            read_source_id.as_deref(),
        )?;
        if !sub.apply {
            return render_extract_preview(&candidates, json);
        }
        let added = apply_extracted_candidates(
            wiki,
            &candidates,
            write_source_id.as_deref(),
            default_actor_id(),
            false,
        )?;
        if json {
            return to_json(
                &serde_json::json!({ "applied": true, "added": added }),
                "extract (json)",
            );
        }
        Ok(format!("Added {} fact(s) from extraction.", added.len()))
    })
}

fn render_extract_preview(
    candidates: &[aidememo_core::extract::ExtractCandidate],
    json: bool,
) -> Result<String, AideMemoError> {
    if json {
        return to_json(
            &serde_json::json!({ "applied": false, "candidates": candidates }),
            "extract (json)",
        );
    }
    if candidates.is_empty() {
        return Ok("No candidates above threshold.".into());
    }
    let mut out = format!("{} candidate fact(s):", candidates.len());
    for c in candidates {
        let arrow = if c.suggested_entities.is_empty() {
            "—"
        } else {
            "→"
        };
        let body = if c.suggested_entities.is_empty() {
            c.content.clone()
        } else {
            format!(
                "{} (entities: {})",
                c.content,
                c.suggested_entities.join(", ")
            )
        };
        out.push_str(&format!(
            "\n  [{:.2}] {:10} {arrow} {body}",
            c.confidence, c.suggested_fact_type
        ));
    }
    Ok(out)
}

pub(super) fn handle_overview(
    path: &Path,
    config: Config,
    sub: OverviewSub,
    json: bool,
) -> Result<String, AideMemoError> {
    with_wiki(path, config, |wiki| {
        let mut opts = aidememo_core::OverviewOpts::default();
        if let Some(n) = sub.top_n {
            opts.top_n_entities = n;
        }
        if let Some(d) = sub.recent_days {
            opts.recent_days = d;
        }
        let result = wiki.overview(opts.clone())?;
        if json || sub.json {
            return to_json(&result, "overview");
        }
        Ok(render_overview_text(&result, &opts))
    })
}

fn render_overview_text(
    result: &aidememo_core::OverviewResult,
    opts: &aidememo_core::OverviewOpts,
) -> String {
    let mut lines = vec![
        format!(
            "Wiki overview: {} entities ({} orphan), {} facts ({} current, {} pinned), {} relations.",
            result.stats.entity_count,
            result.orphan_entity_count,
            result.stats.fact_count,
            result.current_fact_count,
            result.pinned_fact_count,
            result.stats.relation_count,
        ),
        format!(
            "Recent activity: {} facts in the last {} day(s).",
            result.recent_fact_count, opts.recent_days
        ),
    ];
    if !result.entity_types.is_empty() {
        lines.extend([String::new(), "Entity types:".to_string()]);
        for b in &result.entity_types {
            let ex: Vec<_> = b
                .top_examples
                .iter()
                .take(3)
                .map(|e| format!("{} ({})", e.name, e.fact_count))
                .collect();
            let suffix = if ex.is_empty() {
                String::new()
            } else {
                format!(" — {}", ex.join(", "))
            };
            lines.push(format!("  {} × {}{suffix}", b.count, b.entity_type));
        }
    }
    if !result.fact_types.is_empty() {
        lines.extend([String::new(), "Fact types:".to_string()]);
        let total = result
            .fact_types
            .iter()
            .map(|b| b.count)
            .sum::<u64>()
            .max(1);
        for b in &result.fact_types {
            lines.push(format!(
                "  {} × {} ({:.0}%)",
                b.count,
                b.fact_type,
                (b.count as f64 / total as f64) * 100.0
            ));
        }
    }
    if !result.top_entities.is_empty() {
        lines.extend([
            String::new(),
            format!("Top {} entities by fact count:", opts.top_n_entities),
        ]);
        for e in &result.top_entities {
            lines.push(format!(
                "  {:<3} {} ({})",
                e.fact_count, e.name, e.entity_type
            ));
        }
    }
    lines.join("\n")
}

pub(super) fn handle_auto_relate(
    path: &Path,
    config: Config,
    sub: AutoRelateSub,
) -> Result<String, AideMemoError> {
    with_wiki(path, config, |wiki| {
        let started = std::time::Instant::now();
        let mut opts = aidememo_core::AutoRelateOpts {
            dry_run: sub.dry_run,
            ..Default::default()
        };
        if let Some(t) = sub.threshold {
            opts.threshold = t;
        }
        if let Some(k) = sub.top_k {
            opts.top_k = k;
        }
        let stats = wiki.auto_relate(opts)?;
        let elapsed_ms = started.elapsed().as_millis();
        if sub.json {
            return to_json(
                &serde_json::json!({
                    "facts_processed": stats.facts_processed,
                    "pairs_evaluated": stats.pairs_evaluated,
                    "edges_created": stats.edges_created,
                    "edges_skipped_same_entity": stats.edges_skipped_same_entity,
                    "edges_skipped_existing": stats.edges_skipped_existing,
                    "dry_run": sub.dry_run,
                    "elapsed_ms": elapsed_ms,
                }),
                "auto-relate",
            );
        }
        let header = if sub.dry_run {
            "auto-relate (dry-run)"
        } else {
            "auto-relate"
        };
        let verb = if sub.dry_run {
            "would create"
        } else {
            "created"
        };
        Ok(format!(
            "{header} — {} facts processed, {} pairs evaluated, {} edges {verb} ({} same-entity, {} pre-existing skipped) in {elapsed_ms} ms.",
            stats.facts_processed,
            stats.pairs_evaluated,
            stats.edges_created,
            stats.edges_skipped_same_entity,
            stats.edges_skipped_existing,
        ))
    })
}
