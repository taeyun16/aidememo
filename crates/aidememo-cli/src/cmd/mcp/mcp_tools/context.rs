use aidememo_core::AideMemo;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

use super::{
    ToolCallResult, arg_bool, arg_str, arg_u64, arg_usize, json_result, mcp_source_id,
    memory::slim_fact_record, now_epoch_ms, short_id_suffix, text_result, trim_markdown_to_budget,
    truncate_in_place,
};

pub(super) fn collect_personalisation(
    wiki: &AideMemo,
    per_type_limit: usize,
    source_id: Option<&str>,
) -> Vec<Value> {
    let mut out = Vec::new();
    for ftype in [
        aidememo_core::FactType::Preference,
        aidememo_core::FactType::Lesson,
        aidememo_core::FactType::Error,
    ] {
        let facts = wiki
            .recent_facts(aidememo_core::FactListOpts {
                fact_type: Some(ftype),
                source_id: source_id.map(str::to_string),
                limit: Some(per_type_limit),
                current_only: true,
                ..Default::default()
            })
            .unwrap_or_default();
        for f in facts {
            out.push(json!({
                "id": f.id.to_string(),
                "type": f.fact_type.to_string(),
                "content": f.content,
            }));
        }
    }
    out
}

fn collect_topic_context(
    wiki: &AideMemo,
    topic: &str,
    limit: usize,
    depth: u32,
    bm25_only: bool,
    source_id: Option<&str>,
) -> Result<Value, String> {
    let qres = wiki
        .query(
            topic,
            aidememo_core::QueryOpts {
                search_limit: limit,
                depth,
                recent_limit: 5,
                since: None,
                current_only: true,
                mode: aidememo_core::QueryMode::default(),
                bm25_only,
                source_id: source_id.map(str::to_string),
            },
        )
        .map_err(|e| e.to_string())?;

    let mut topic_entity_ids = Vec::new();
    let mut seen_entities = HashSet::new();
    for hit in &qres.search {
        for name in &hit.entity_names {
            if let Ok(entity) = wiki.entity_get_scoped(name, source_id)
                && seen_entities.insert(entity.id)
            {
                topic_entity_ids.push(entity.id);
            }
        }
    }
    let mut topic_lessons = Vec::new();
    let mut topic_errors = Vec::new();
    let mut related_ids = HashSet::new();
    for eid in topic_entity_ids {
        for ftype in [
            aidememo_core::FactType::Lesson,
            aidememo_core::FactType::Error,
        ] {
            let facts = wiki
                .recent_facts(aidememo_core::FactListOpts {
                    fact_type: Some(ftype),
                    entity_id: Some(eid),
                    source_id: source_id.map(str::to_string),
                    limit: Some(5),
                    current_only: true,
                    ..Default::default()
                })
                .unwrap_or_default();
            for f in facts {
                if !related_ids.insert(f.id) {
                    continue;
                }
                let v = slim_fact_record(&f, wiki);
                match ftype {
                    aidememo_core::FactType::Lesson => topic_lessons.push(v),
                    aidememo_core::FactType::Error => topic_errors.push(v),
                    _ => {}
                }
            }
        }
    }
    Ok(json!({
        "topic": topic,
        "query_result": qres,
        "topic_lessons": topic_lessons,
        "topic_errors": topic_errors,
    }))
}

pub(super) fn tool_context(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let topic = arg_str(args, "topic").filter(|s| !s.is_empty());
    let limit = arg_usize(args, "limit", 10);
    let pinned_limit = arg_usize(args, "pinned_limit", 10);
    let recent_limit = arg_usize(args, "recent_limit", 10);
    let recent_days = arg_u64(args, "recent_days", 7);
    let depth = arg_u64(args, "depth", 2) as u32;
    let bm25_only = arg_bool(args, "bm25_only", false);
    let source_id = mcp_source_id(args);
    let source_id = source_id.as_deref();

    let pinned: Vec<Value> = wiki
        .pinned_facts_scoped(pinned_limit, source_id)
        .map_err(|e| e.to_string())?
        .iter()
        .map(|f| slim_fact_record(f, wiki))
        .collect();
    let personalisation = collect_personalisation(wiki, 50, source_id);

    let since = Some(now_epoch_ms().saturating_sub(recent_days.saturating_mul(86_400_000)));
    let recent: Vec<Value> = wiki
        .recent_facts(aidememo_core::FactListOpts {
            source_id: source_id.map(str::to_string),
            limit: Some(recent_limit),
            since,
            current_only: true,
            ..Default::default()
        })
        .map_err(|e| e.to_string())?
        .iter()
        .map(|f| slim_fact_record(f, wiki))
        .collect();

    let topic_section = topic
        .map(|t| collect_topic_context(wiki, t, limit, depth, bm25_only, source_id))
        .transpose()?;

    let mut payload = Map::new();
    payload.insert("pinned".into(), Value::Array(pinned));
    payload.insert("personalisation".into(), Value::Array(personalisation));
    payload.insert("recent".into(), Value::Array(recent));
    if let Some(t) = topic_section {
        payload.insert("topic".into(), t);
    }

    let format = arg_str(args, "format").unwrap_or("full");
    let preview_chars = arg_usize(args, "preview_chars", 160);
    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);

    if format == "text" {
        return Ok(text_result(render_context_markdown(
            &payload,
            topic,
            preview_chars,
            max_chars,
        )));
    }
    json_result(&Value::Object(payload))
}

fn render_context_fact_line(f: &Value, preview: usize) -> String {
    let id_short = short_id_suffix(f.get("id").and_then(|v| v.as_str()).unwrap_or(""));
    let ftype = f.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let mut content = f
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    truncate_in_place(&mut content, preview);
    let entities = f
        .get("entities")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let ent_tag = if entities.is_empty() {
        String::new()
    } else {
        format!(" _[{}]_", entities)
    };
    format!("- ({} …{}) {}{}", ftype, id_short, content, ent_tag)
}

// The full JSON response retains each section's membership. Prompt text
// spends its budget only once per fact, using the full ID before shortening.
fn render_context_markdown(
    payload: &Map<String, Value>,
    topic: Option<&str>,
    preview_chars: usize,
    budget: Option<usize>,
) -> String {
    let section = payload.get("topic");
    let hits = section
        .and_then(|t| t.pointer("/query_result/search"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let pins = payload
        .get("pinned")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut seen = HashSet::new();
    let mut out = String::from("# context\n");
    if let Some(topic) = topic {
        let mut title = topic.to_owned();
        // Repeating a long user question must not consume the answer budget.
        if let Some(limit) = budget {
            truncate_in_place(&mut title, (limit / 12).min(96));
        }
        out.push_str(&format!("\n## topic: {title}\n"));
    }
    if !hits.is_empty() {
        out.push_str(&format!("### hits ({})\n", hits.len()));
        // In a short prompt keep multiple ranked hits, even with large previews.
        let preview = budget.map_or(preview_chars, |limit| {
            let rows = hits.len().min(5);
            let share = limit.saturating_sub(out.chars().count() + 16) / rows;
            preview_chars.min(share.saturating_sub(36).max(32))
        });
        for hit in hits {
            let id = hit["fact_id"].as_str().unwrap_or_default();
            if !id.is_empty() && !seen.insert(id) {
                continue;
            }
            let pinned = if pins.iter().any(|f| f["id"] == id) {
                " pinned"
            } else {
                ""
            };
            let mut content = hit["content"].as_str().unwrap_or_default().to_owned();
            truncate_in_place(&mut content, preview);
            let score = hit["score"].as_f64().unwrap_or_default();
            let kind = hit["fact_type"].as_str().unwrap_or_default();
            out.push_str(&format!(
                "- ({score:.2} {kind}{pinned} …{}) {content}\n",
                short_id_suffix(id)
            ));
        }
    }
    for (title, values) in [
        ("## pinned", payload.get("pinned")),
        ("## recent", payload.get("recent")),
        ("### lessons", section.and_then(|t| t.get("topic_lessons"))),
        ("### errors", section.and_then(|t| t.get("topic_errors"))),
        ("## personalisation", payload.get("personalisation")),
    ] {
        let Some(facts) = values.and_then(Value::as_array) else {
            continue;
        };
        let unique: Vec<_> = facts
            .iter()
            .filter(|f| {
                f["id"]
                    .as_str()
                    .is_none_or(|id| id.is_empty() || seen.insert(id))
            })
            .collect();
        if unique.is_empty() {
            continue;
        }
        out.push_str(&format!("\n{title} ({})\n", unique.len()));
        for f in unique {
            out.push_str(&render_context_fact_line(f, preview_chars));
            out.push('\n');
        }
    }
    trim_markdown_to_budget(&mut out, budget);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranked_hits_survive_long_korean_prompts_and_repeated_facts() -> Result<(), String> {
        let fact = json!({"id":"pin123456","type":"lesson","content":"duplicate"});
        let other = json!({"id":"other123456","type":"lesson","content":"different"});
        let payload = json!({
            "pinned":[fact],"recent":[fact, other],
            "personalisation":vec![fact.clone(); 50],
            "topic":{"query_result":{"search":[{"fact_id":"pin123456","content":"한글 정답".repeat(200),"score":1.0,"fact_type":"lesson"}]},
                     "topic_lessons":[fact,other]}
        });
        let fields = payload.as_object().ok_or("invalid fixture")?;
        let text = render_context_markdown(fields, Some("질문"), 160, None);
        assert!(text.contains("pinned …123456"));
        assert!(!text.contains("duplicate"));
        assert_eq!(text.matches("different").count(), 1);
        let question = "긴 질문".repeat(500);
        for limit in [0, 1, 2, 15, 32, 96, 128, 512, 1500] {
            let short = render_context_markdown(fields, Some(&question), 4096, Some(limit));
            assert!(short.chars().count() <= limit);
            if limit >= 128 {
                assert!(short.contains("한글 정답"), "{short}");
            }
        }
        Ok(())
    }

    #[test]
    fn character_budget_includes_marker_and_handles_one_line() {
        for limit in 0..120 {
            let mut out = "한🙂".repeat(50);
            trim_markdown_to_budget(&mut out, Some(limit));
            assert!(out.chars().count() <= limit);
            if limit >= 100 {
                assert_eq!(out, "한🙂".repeat(50));
            }
        }
    }
}
