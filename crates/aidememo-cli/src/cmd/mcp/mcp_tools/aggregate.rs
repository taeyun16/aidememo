use aidememo_core::AideMemo;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

use super::{
    ToolCallResult, arg_bool, arg_str, arg_usize, json_pretty_result, mcp_source_id,
    parse_time_arg, truncate_in_place,
};

fn aggregate_enumerate(
    query: &str,
    filtered: &[&aidememo_core::SearchResult],
    preview_chars: usize,
) -> Value {
    let items: Vec<Value> = filtered
        .iter()
        .map(|h| {
            let mut content = h.content.clone();
            truncate_in_place(&mut content, preview_chars);
            json!({
                "id": h.fact_id.to_string(),
                "content": content,
                "fact_type": format!("{:?}", h.fact_type).to_lowercase(),
                "score": h.score,
                "entities": h.entity_names,
            })
        })
        .collect();
    json!({
        "op": "enumerate",
        "query": query,
        "matched": filtered.len(),
        "items": items,
    })
}

fn aggregate_by_entity(query: &str, filtered: &[&aidememo_core::SearchResult]) -> Value {
    let mut groups: BTreeMap<String, Vec<&aidememo_core::SearchResult>> = BTreeMap::new();
    for hit in filtered {
        let key = hit
            .entity_names
            .first()
            .cloned()
            .unwrap_or_else(|| "(no entity)".into());
        groups.entry(key).or_default().push(hit);
    }
    let mut group_arr: Vec<Value> = groups
        .into_iter()
        .map(|(entity, hits)| {
            let mut types: Vec<String> = hits
                .iter()
                .map(|h| format!("{:?}", h.fact_type).to_lowercase())
                .collect();
            types.sort();
            types.dedup();
            let max_score = hits.iter().map(|h| h.score).fold(0.0_f32, f32::max);
            json!({
                "entity": entity,
                "count": hits.len(),
                "fact_types": types,
                "max_score": max_score,
            })
        })
        .collect();
    group_arr.sort_by(|a, b| {
        let s_a = a.get("max_score").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let s_b = b.get("max_score").and_then(|v| v.as_f64()).unwrap_or(0.0);
        s_b.partial_cmp(&s_a).unwrap_or(std::cmp::Ordering::Equal)
    });
    json!({
        "op": "by_entity",
        "query": query,
        "matched": filtered.len(),
        "groups": group_arr,
    })
}

pub(super) fn tool_aggregate(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let query = arg_str(args, "query").ok_or("query required")?;
    let op = arg_str(args, "op").unwrap_or("count");
    let limit = arg_usize(args, "limit", 50);
    let preview_chars = arg_usize(args, "preview_chars", 120);
    let fact_type_filter = arg_str(args, "fact_type").map(aidememo_core::FactType::parse);
    let source_id = mcp_source_id(args);
    let entity_filter = match arg_str(args, "entity") {
        Some(name) => Some(vec![
            wiki.entity_get_scoped(name, source_id.as_deref())
                .map_err(|e| e.to_string())?
                .id,
        ]),
        None => None,
    };
    let since = parse_time_arg(args.get("since"), false)?;
    let hits = wiki
        .hybrid_search(
            query,
            aidememo_core::SearchOpts {
                limit: Some(limit),
                bm25_only: arg_bool(args, "bm25_only", false),
                current_only: arg_bool(args, "current_only", true),
                since,
                entity_filter,
                source_id,
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())?;

    let filtered: Vec<&aidememo_core::SearchResult> = hits
        .iter()
        .filter(|h| fact_type_filter.as_ref().is_none_or(|t| &h.fact_type == t))
        .collect();

    let payload = match op {
        "count" => json!({
            "op": "count",
            "query": query,
            "matched": filtered.len(),
            "facts_considered": hits.len(),
        }),
        "enumerate" => aggregate_enumerate(query, &filtered, preview_chars),
        "by_entity" => aggregate_by_entity(query, &filtered),
        "sum_currency" | "sum_duration" | "count_distinct_dates" | "timeline" => {
            let threshold = args
                .get("relevance_threshold")
                .and_then(|v| v.as_f64())
                .map(|x| x as f32)
                .unwrap_or(0.0);
            let totals = collect_structured_totals(query, &filtered, wiki, threshold);
            format_structured_payload(op, query, totals)
        }
        _ => {
            return Err(format!(
                "invalid op '{op}': must be one of count, enumerate, by_entity, \
                 sum_currency, sum_duration, count_distinct_dates, timeline"
            ));
        }
    };

    json_pretty_result(&payload)
}

#[derive(Default)]
struct StructuredTotals {
    currency_total: BTreeMap<String, f64>,
    currency_mentions: BTreeMap<String, Vec<String>>,
    duration_total_secs: f64,
    duration_mentions: Vec<String>,
    distinct_dates: BTreeSet<String>,
    timeline: Vec<(i64, String, String)>,
    considered: usize,
    filtered_out: usize,
}

fn collect_structured_totals(
    query: &str,
    facts: &[&aidememo_core::SearchResult],
    wiki: &AideMemo,
    relevance_threshold: f32,
) -> StructuredTotals {
    use aidememo_core::extract_structured::{ValueKind, extract};

    let q_vec: Option<Vec<f32>> = wiki.embed(query).ok();
    let mut totals = StructuredTotals::default();

    for hit in facts {
        if let Some(q) = &q_vec {
            let rel = wiki
                .embed(&hit.content)
                .ok()
                .map(|f| AideMemo::cosine_similarity(q, &f))
                .unwrap_or(1.0);
            if rel < relevance_threshold {
                totals.filtered_out += 1;
                continue;
            }
        }
        totals.considered += 1;
        let anchor = hit
            .observed_at
            .and_then(|ms| DateTime::<Utc>::from_timestamp_millis(ms as i64));
        for v in extract(&hit.content, anchor) {
            match v.kind {
                ValueKind::Currency => {
                    let divisor = if matches!(v.unit.as_str(), "KRW" | "JPY") {
                        1.0
                    } else {
                        100.0
                    };
                    *totals.currency_total.entry(v.unit.clone()).or_insert(0.0) +=
                        v.value / divisor;
                    totals
                        .currency_mentions
                        .entry(v.unit.clone())
                        .or_default()
                        .push(v.raw);
                }
                ValueKind::Duration => {
                    totals.duration_total_secs += v.value;
                    totals.duration_mentions.push(v.raw);
                }
                ValueKind::EventDate => {
                    let d = DateTime::<Utc>::from_timestamp_millis(v.value as i64)
                        .map(|dt| dt.date_naive().to_string())
                        .unwrap_or_default();
                    if !d.is_empty() {
                        totals.distinct_dates.insert(d);
                        totals
                            .timeline
                            .push((v.value as i64, hit.fact_id.to_string(), v.raw));
                    }
                }
                ValueKind::Count => {}
            }
        }
    }
    totals
}

fn format_structured_payload(op: &str, query: &str, mut totals: StructuredTotals) -> Value {
    match op {
        "sum_currency" => {
            let by_unit: Vec<Value> = totals
                .currency_total
                .iter()
                .map(|(unit, total)| {
                    let mentions = totals
                        .currency_mentions
                        .get(unit)
                        .cloned()
                        .unwrap_or_default();
                    json!({
                        "unit": unit,
                        "total": total,
                        "mentions": mentions.len(),
                        "samples": mentions.into_iter().take(20).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({
                "op": "sum_currency",
                "query": query,
                "facts_considered": totals.considered,
                "facts_filtered_out": totals.filtered_out,
                "by_unit": by_unit,
            })
        }
        "sum_duration" => json!({
            "op": "sum_duration",
            "query": query,
            "facts_considered": totals.considered,
            "facts_filtered_out": totals.filtered_out,
            "total_seconds": totals.duration_total_secs,
            "total_minutes": totals.duration_total_secs / 60.0,
            "total_hours": totals.duration_total_secs / 3600.0,
            "total_days": totals.duration_total_secs / 86400.0,
            "total_weeks": totals.duration_total_secs / (86400.0 * 7.0),
            "mentions": totals.duration_mentions.len(),
            "samples": totals.duration_mentions.into_iter().take(20).collect::<Vec<_>>(),
        }),
        "count_distinct_dates" => {
            let dates: Vec<String> = totals.distinct_dates.into_iter().collect();
            json!({
                "op": "count_distinct_dates",
                "query": query,
                "facts_considered": totals.considered,
                "facts_filtered_out": totals.filtered_out,
                "distinct_count": dates.len(),
                "dates": dates,
            })
        }
        "timeline" => {
            totals.timeline.sort_by_key(|t| t.0);
            let events: Vec<Value> = totals
                .timeline
                .into_iter()
                .map(|(ms, fid, raw)| {
                    let dt = DateTime::<Utc>::from_timestamp_millis(ms)
                        .map(|d| d.to_rfc3339())
                        .unwrap_or_default();
                    json!({ "date": dt, "fact_id": fid, "raw": raw })
                })
                .collect();
            json!({
                "op": "timeline",
                "query": query,
                "facts_considered": totals.considered,
                "facts_filtered_out": totals.filtered_out,
                "events": events,
            })
        }
        _ => unreachable!("op pre-validated by caller"),
    }
}
