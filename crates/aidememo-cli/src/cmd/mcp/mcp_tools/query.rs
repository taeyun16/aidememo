use aidememo_core::AideMemo;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use super::{
    ToolCallResult, arg_bool, arg_str, arg_u64, arg_usize, json_pretty_result, json_result,
    mcp_source_id, memory::slim_fact_record, now_epoch_ms, parse_time_arg, short_id_suffix,
    text_result, trim_markdown_to_budget, truncate_in_place,
};

pub(crate) fn run_search_query(
    wiki: &AideMemo,
    query: &str,
    opts: aidememo_core::SearchOpts,
    adaptive: bool,
    traverse_from: Option<&str>,
    traverse_depth: u32,
) -> Result<Vec<aidememo_core::SearchResult>, aidememo_core::AideMemoError> {
    if let Some(start) = traverse_from {
        wiki.search_with_traverse(query, start, traverse_depth, opts)
    } else if adaptive && !opts.bm25_only {
        wiki.adaptive_search(query, opts)
    } else {
        wiki.hybrid_search(query, opts)
    }
}

fn format_search_text(
    query: &str,
    session_id: &str,
    results: &[aidememo_core::SearchResult],
    preview_chars: usize,
    max_chars: Option<usize>,
) -> ToolCallResult {
    let mut out = format!("# search: {}\nsession: {}\n\n", query, session_id);
    for r in results {
        let mut content = r.content.clone();
        truncate_in_place(&mut content, preview_chars);
        let id_short = short_id_suffix(&r.fact_id.to_string());
        let src = r.source.as_deref().unwrap_or("");
        out.push_str(&format!(
            "- ({:.2}{}{} …{}) {}\n",
            r.score,
            if src.is_empty() { "" } else { " " },
            src,
            id_short,
            content
        ));
    }
    trim_markdown_to_budget(&mut out, max_chars);
    text_result(out)
}

fn format_search_json(
    session_id: &str,
    mut results: Vec<aidememo_core::SearchResult>,
    format: &str,
    preview_chars: usize,
    max_chars: Option<usize>,
) -> ToolCallResult {
    if format == "compact" {
        for r in &mut results {
            truncate_in_place(&mut r.content, preview_chars);
        }
    }
    let results_json: Vec<Value> = results
        .iter()
        .map(|r| {
            json!({
                "fact_id": r.fact_id.to_string(),
                "content": r.content,
                "score": r.score,
                "rank": r.rank,
                "source": r.source,
                "source_id": r.source_id,
                "actor_id": r.actor_id,
            })
        })
        .collect();
    let mut payload = json!({ "session_id": session_id, "results": results_json });
    if let Some(b) = max_chars {
        let mut text = payload.to_string();
        while text.len() > b
            && payload
                .get("results")
                .and_then(|v| v.as_array())
                .is_some_and(|a| a.len() > 1)
        {
            if let Some(arr) = payload.get_mut("results").and_then(|v| v.as_array_mut()) {
                arr.pop();
            }
            text = payload.to_string();
        }
    }
    text_result(payload.to_string())
}

pub(super) fn tool_search(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let query = arg_str(args, "query").ok_or("query required")?;
    let limit = arg_usize(args, "limit", 10);
    let bm25_only = arg_bool(args, "bm25_only", false);
    let auto_hybrid = args
        .get("auto_hybrid")
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| wiki.auto_hybrid_default());
    let since = parse_time_arg(args.get("since"), false)?;
    let until = parse_time_arg(args.get("until"), false)?;
    let as_of = parse_time_arg(args.get("as_of"), true)?;
    let source_id = mcp_source_id(args);
    let entity_filter = match arg_str(args, "entity") {
        Some(name) => Some(vec![
            wiki.entity_get_scoped(name, source_id.as_deref())
                .map_err(|e| e.to_string())?
                .id,
        ]),
        None => None,
    };
    let min_confidence = args
        .get("min_confidence")
        .and_then(|v| v.as_f64())
        .map(|x| x as f32);
    let session_id = arg_str(args, "session_id")
        .map(String::from)
        .unwrap_or_else(|| aidememo_core::ulid::Ulid::new().to_string());
    let opts = aidememo_core::SearchOpts {
        limit: Some(limit),
        bm25_only,
        current_only: arg_bool(args, "current_only", true),
        since,
        until,
        as_of,
        entity_filter,
        min_confidence,
        source_id,
        session_id: Some(session_id.clone()),
        include_archive: arg_bool(args, "include_archive", false),
        ..Default::default()
    };
    let results =
        run_search_query(wiki, query, opts, auto_hybrid, None, 2).map_err(|e| e.to_string())?;

    let format = arg_str(args, "format").unwrap_or("full");
    let preview_chars = arg_usize(args, "preview_chars", 200);
    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);

    if format == "text" {
        return Ok(format_search_text(
            query,
            &session_id,
            &results,
            preview_chars,
            max_chars,
        ));
    }
    Ok(format_search_json(
        &session_id,
        results,
        format,
        preview_chars,
        max_chars,
    ))
}

pub(super) fn tool_path(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let from = arg_str(args, "from").ok_or("from required")?;
    let to = arg_str(args, "to").ok_or("to required")?;
    let source_id = mcp_source_id(args);
    let result = wiki
        .path_find_scoped(from, to, source_id.as_deref())
        .map_err(|e| e.to_string())?;
    json_pretty_result(&json!({ "from": from, "to": to, "path": result }))
}

pub(super) fn tool_traverse(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let entity = arg_str(args, "entity").ok_or("entity required")?;
    let depth = arg_u64(args, "depth", 2) as u32;
    let direction = match arg_str(args, "direction").unwrap_or("forward") {
        "reverse" | "backward" | "back" => aidememo_core::TraverseDirection::Reverse,
        _ => aidememo_core::TraverseDirection::Forward,
    };

    let result = wiki
        .traverse_scoped(
            entity,
            aidememo_core::TraverseOpts {
                depth,
                relation_types: None,
                direction,
            },
            mcp_source_id(args).as_deref(),
        )
        .map_err(|e| e.to_string())?;

    Ok(text_result(format!(
        "Traversed from '{}' (depth={}, direction={:?})\n{:#?}",
        entity, depth, direction, result
    )))
}

pub(super) fn tool_recent(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let limit = arg_usize(args, "limit", 20);
    let window_ms = if let Some(s) = arg_str(args, "last") {
        crate::parse_duration_to_ms(s).map_err(|e| e.to_string())?
    } else {
        arg_u64(args, "last_days", 7) * 24 * 60 * 60 * 1000
    };

    let since = Some(now_epoch_ms().saturating_sub(window_ms));
    let facts = wiki
        .recent_facts(aidememo_core::FactListOpts {
            source_id: mcp_source_id(args),
            limit: Some(limit),
            since,
            current_only: arg_bool(args, "current_only", true),
            ..Default::default()
        })
        .map_err(|e| e.to_string())?;
    let slim: Vec<Value> = facts.iter().map(|f| slim_fact_record(f, wiki)).collect();
    json_result(&json!({ "facts": slim }))
}

pub(super) fn tool_query(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let topic = arg_str(args, "topic").ok_or("topic required")?;
    let mode = arg_str(args, "mode")
        .map(aidememo_core::QueryMode::parse)
        .unwrap_or_default();
    let source_id = mcp_source_id(args);
    let opts = aidememo_core::QueryOpts {
        search_limit: arg_usize(args, "limit", 10),
        depth: arg_u64(args, "depth", 2) as u32,
        recent_limit: arg_usize(args, "recent_limit", 10),
        since: None,
        current_only: arg_bool(args, "current_only", true),
        mode,
        bm25_only: arg_bool(args, "bm25_only", false),
        source_id: source_id.clone(),
    };
    let format = arg_str(args, "format").unwrap_or("full");
    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let preview_chars = arg_usize(args, "preview_chars", 200);
    let level = arg_str(args, "level").unwrap_or("fact");
    let mut result = wiki.query(topic, opts).map_err(|e| e.to_string())?;
    if format == "compact" {
        compact_query_result(&mut result, preview_chars);
    }
    if let Some(budget) = max_chars {
        fit_query_result_to_budget(&mut result, budget);
    }
    let text = match (format, level) {
        ("text", "session") => {
            let blocks = collect_session_blocks(&result.search, wiki, 20, source_id.as_deref());
            render_session_blocks_markdown(&result, &blocks, preview_chars, max_chars)
        }
        ("text", "entity") => {
            render_query_result_markdown_by_entity(&result, preview_chars, max_chars)
        }
        ("text", _) => render_query_result_markdown(&result, preview_chars, max_chars),
        _ => serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?,
    };
    Ok(text_result(text))
}

fn push_query_header(out: &mut String, r: &aidememo_core::QueryResult) {
    out.push_str(&format!("# {}\n", r.topic));
    if let Some(e) = &r.entity {
        out.push_str(&format!(
            "entity: **{}** ({})\n",
            e.name,
            format!("{:?}", e.entity_type).to_lowercase()
        ));
        if let Some(s) = &e.summary
            && !s.is_empty()
        {
            out.push_str(&format!("> {s}\n"));
        }
    }
}

fn push_related_section(out: &mut String, related: &[aidememo_core::EntitySummary]) {
    if !related.is_empty() {
        out.push_str("\n## related\n");
        let names: Vec<String> = related.iter().map(|e| e.name.clone()).collect();
        out.push_str(&format!("- {}\n", names.join(", ")));
    }
}

fn render_query_result_markdown(
    r: &aidememo_core::QueryResult,
    preview_chars: usize,
    budget: Option<usize>,
) -> String {
    let mut out = String::new();
    push_query_header(&mut out, r);
    if !r.search.is_empty() {
        out.push_str("\n## hits\n");
        for h in &r.search {
            let mut content = h.content.clone();
            truncate_in_place(&mut content, preview_chars);
            let id_short = short_id_suffix(&h.fact_id.to_string());
            let ents = if h.entity_names.is_empty() {
                String::new()
            } else {
                format!(" _[{}]_", h.entity_names.join(", "))
            };
            let ftype = format!("{:?}", h.fact_type).to_lowercase();
            out.push_str(&format!(
                "- ({:.2} {} …{}) {}{}\n",
                h.score, ftype, id_short, content, ents
            ));
        }
    }
    push_related_section(&mut out, &r.related);
    if !r.recent_facts.is_empty() {
        out.push_str("\n## recent\n");
        for f in &r.recent_facts {
            let mut content = f.content.clone();
            truncate_in_place(&mut content, preview_chars);
            let id_short = short_id_suffix(&f.id.to_string());
            out.push_str(&format!("- (…{}) {}\n", id_short, content));
        }
    }
    trim_markdown_to_budget(&mut out, budget);
    out
}

fn group_hits_by_entity(
    r: &aidememo_core::QueryResult,
) -> (
    BTreeMap<String, Vec<&aidememo_core::SearchResult>>,
    Vec<String>,
) {
    let mut groups: BTreeMap<String, Vec<&aidememo_core::SearchResult>> = BTreeMap::new();
    let mut group_order = Vec::new();
    for hit in &r.search {
        let key = hit
            .entity_names
            .first()
            .cloned()
            .unwrap_or_else(|| "(no entity)".to_string());
        if !groups.contains_key(&key) {
            group_order.push(key.clone());
        }
        groups.entry(key).or_default().push(hit);
    }
    let topic_entity_name = r.entity.as_ref().map(|e| e.name.clone());
    group_order.sort_by(|a, b| {
        if Some(a) == topic_entity_name.as_ref() {
            return std::cmp::Ordering::Less;
        }
        if Some(b) == topic_entity_name.as_ref() {
            return std::cmp::Ordering::Greater;
        }
        let max_a = groups[a].iter().map(|h| h.score).fold(0.0_f32, f32::max);
        let max_b = groups[b].iter().map(|h| h.score).fold(0.0_f32, f32::max);
        max_b
            .partial_cmp(&max_a)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    (groups, group_order)
}

fn render_query_result_markdown_by_entity(
    r: &aidememo_core::QueryResult,
    preview_chars: usize,
    budget: Option<usize>,
) -> String {
    let mut out = String::new();
    push_query_header(&mut out, r);
    let (groups, group_order) = group_hits_by_entity(r);

    if !group_order.is_empty() {
        out.push_str("\n## hits by entity\n");
        for ent_name in &group_order {
            let hits = &groups[ent_name];
            let mut types: Vec<String> = hits
                .iter()
                .map(|h| format!("{:?}", h.fact_type).to_lowercase())
                .collect();
            types.sort();
            types.dedup();
            out.push_str(&format!(
                "### {} _({} · {} fact{})_\n",
                ent_name,
                types.join(" · "),
                hits.len(),
                if hits.len() == 1 { "" } else { "s" }
            ));
            for hit in hits {
                let mut content = hit.content.clone();
                truncate_in_place(&mut content, preview_chars);
                let id_short = short_id_suffix(&hit.fact_id.to_string());
                out.push_str(&format!("- ({:.2} …{}) {}\n", hit.score, id_short, content));
            }
        }
    }
    push_related_section(&mut out, &r.related);
    trim_markdown_to_budget(&mut out, budget);
    out
}

pub(super) struct SessionBlock {
    pub(super) session_id: String,
    pub(super) content: String,
    pub(super) n_facts: usize,
    pub(super) matched_count: usize,
    pub(super) max_score: f32,
}

pub(super) fn collect_session_blocks(
    hits: &[aidememo_core::SearchResult],
    wiki: &AideMemo,
    max_blocks: usize,
    source_id: Option<&str>,
) -> Vec<SessionBlock> {
    let mut by_session: BTreeMap<String, Vec<&aidememo_core::SearchResult>> = BTreeMap::new();
    let mut order = Vec::new();
    for hit in hits {
        for name in &hit.entity_names {
            if name.starts_with("session-") || name.starts_with("session:") {
                if !by_session.contains_key(name) {
                    order.push(name.clone());
                }
                by_session.entry(name.clone()).or_default().push(hit);
                break;
            }
        }
    }

    let mut blocks = Vec::new();
    for sess_name in &order {
        let Some(hits_in_sess) = by_session.get(sess_name) else {
            continue;
        };
        let Ok(entity) = wiki.entity_get_scoped(sess_name, source_id) else {
            continue;
        };
        let Ok(mut facts) = wiki.fact_list(aidememo_core::FactListOpts {
            entity_id: Some(entity.id),
            source_id: source_id.map(str::to_string),
            limit: Some(200),
            current_only: true,
            ..Default::default()
        }) else {
            continue;
        };
        facts.sort_by_key(|f| f.observed_at.unwrap_or(f.created_at));
        let content = facts
            .iter()
            .map(|f| f.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let max_score = hits_in_sess.iter().map(|h| h.score).fold(0.0_f32, f32::max);
        blocks.push(SessionBlock {
            session_id: sess_name
                .strip_prefix("session-")
                .or_else(|| sess_name.strip_prefix("session:"))
                .unwrap_or(sess_name)
                .to_string(),
            content,
            n_facts: facts.len(),
            matched_count: hits_in_sess.len(),
            max_score,
        });
    }

    blocks.sort_by(|a, b| {
        b.max_score
            .partial_cmp(&a.max_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    blocks.truncate(max_blocks);
    blocks
}

fn render_session_blocks_markdown(
    r: &aidememo_core::QueryResult,
    blocks: &[SessionBlock],
    preview_chars: usize,
    budget: Option<usize>,
) -> String {
    let mut out = String::new();
    push_query_header(&mut out, r);
    if blocks.is_empty() {
        if !r.search.is_empty() {
            out.push_str("\n_(no session-tagged hits — see flat snippets via level=\"fact\")_\n");
        }
    } else {
        out.push_str(&format!(
            "\n## hits by session ({} block{})\n",
            blocks.len(),
            if blocks.len() == 1 { "" } else { "s" }
        ));
        for b in blocks {
            out.push_str(&format!(
                "\n### session {} _(score {:.2}, {} fact{}, {} matched in search)_\n",
                b.session_id,
                b.max_score,
                b.n_facts,
                if b.n_facts == 1 { "" } else { "s" },
                b.matched_count,
            ));
            let mut content = b.content.clone();
            truncate_in_place(&mut content, preview_chars);
            out.push_str(&content);
            out.push('\n');
        }
    }
    push_related_section(&mut out, &r.related);
    trim_markdown_to_budget(&mut out, budget);
    out
}

fn compact_query_result(result: &mut aidememo_core::QueryResult, preview_chars: usize) {
    for hit in &mut result.search {
        truncate_in_place(&mut hit.content, preview_chars);
    }
    for fact in &mut result.recent_facts {
        truncate_in_place(&mut fact.content, preview_chars);
    }
}

fn fit_query_result_to_budget(result: &mut aidememo_core::QueryResult, budget: usize) {
    let size_of = |r: &aidememo_core::QueryResult| serde_json::to_string(r).map_or(0, |s| s.len());
    if size_of(result) <= budget {
        return;
    }
    if !result.related.is_empty() {
        result.related.clear();
        if size_of(result) <= budget {
            return;
        }
    }
    for preview in [200, 120, 80, 50, 30] {
        compact_query_result(result, preview);
        if size_of(result) <= budget {
            return;
        }
    }
    while size_of(result) > budget && result.recent_facts.pop().is_some() {}
    while result.search.len() > 1 && size_of(result) > budget {
        result.search.pop();
    }
}
