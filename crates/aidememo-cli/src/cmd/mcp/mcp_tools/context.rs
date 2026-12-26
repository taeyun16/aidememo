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

    let mut topic_entity_ids = HashSet::new();
    for hit in &qres.search {
        for name in &hit.entity_names {
            if let Ok(entity) = wiki.entity_get_scoped(name, source_id) {
                topic_entity_ids.insert(entity.id);
            }
        }
    }
    let mut topic_lessons = Vec::new();
    let mut topic_errors = Vec::new();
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

    let since = Some(now_epoch_ms().saturating_sub(recent_days * 24 * 60 * 60 * 1000));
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

fn render_context_topic_section(
    out: &mut String,
    topic_section: &Map<String, Value>,
    preview_chars: usize,
) {
    let t = topic_section
        .get("topic")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    out.push_str(&format!("\n## topic: {}\n", t));
    if let Some(qres) = topic_section.get("query_result")
        && let Some(arr) = qres.get("search").and_then(|v| v.as_array())
        && !arr.is_empty()
    {
        out.push_str(&format!("### hits ({})\n", arr.len()));
        for hit in arr {
            let mut content = hit
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            truncate_in_place(&mut content, preview_chars);
            let id_short =
                short_id_suffix(hit.get("fact_id").and_then(|v| v.as_str()).unwrap_or(""));
            let score = hit.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let ftype = hit.get("fact_type").and_then(|v| v.as_str()).unwrap_or("");
            out.push_str(&format!(
                "- ({:.2} {} …{}) {}\n",
                score, ftype, id_short, content
            ));
        }
    }
    for (key, header) in [
        ("topic_lessons", "### lessons"),
        ("topic_errors", "### errors"),
    ] {
        if let Some(arr) = topic_section.get(key).and_then(|v| v.as_array())
            && !arr.is_empty()
        {
            out.push_str(&format!("{} ({})\n", header, arr.len()));
            for f in arr {
                out.push_str(&render_context_fact_line(f, preview_chars));
                out.push('\n');
            }
        }
    }
}

fn render_context_markdown(
    payload: &Map<String, Value>,
    topic: Option<&str>,
    preview_chars: usize,
    budget: Option<usize>,
) -> String {
    let mut out = if let Some(t) = topic {
        format!("# context · topic: {}\n", t)
    } else {
        "# context\n".to_string()
    };

    for (key, title) in [
        ("pinned", "pinned"),
        ("personalisation", "personalisation"),
        ("recent", "recent"),
    ] {
        if let Some(arr) = payload.get(key).and_then(|v| v.as_array())
            && !arr.is_empty()
        {
            out.push_str(&format!("\n## {} ({})\n", title, arr.len()));
            for f in arr {
                out.push_str(&render_context_fact_line(f, preview_chars));
                out.push('\n');
            }
        }
    }
    if let Some(topic_section) = payload.get("topic").and_then(|v| v.as_object()) {
        render_context_topic_section(&mut out, topic_section, preview_chars);
    }

    trim_markdown_to_budget(&mut out, budget);
    out
}
