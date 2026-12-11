use aidememo_core::{
    AideMemo, AideMemoError, EntityId, EntityInput, EntityType, FactId, FactInput, FactListOpts,
    FactRecord, FactType, extract::ExtractCandidate,
};
use serde_json::{Map, Value, json};

use super::{
    ToolCallResult, arg_bool, arg_str, arg_usize, json_result, mcp_actor_id, mcp_source_id,
    now_epoch_ms, parse_fact_id, text_result,
};

pub(crate) fn entity_names_for_ids(
    wiki: &AideMemo,
    entity_ids: &[EntityId],
    source_id: Option<&str>,
) -> Vec<String> {
    entity_ids
        .iter()
        .filter_map(|eid| wiki.entity_get_by_id_scoped(*eid, source_id).ok())
        .map(|e| e.name)
        .collect()
}

pub(crate) struct ResolvedEntities {
    pub(crate) ids: Vec<EntityId>,
    pub(crate) created: Vec<String>,
    pub(crate) alternatives: Vec<EntityNameAlternative>,
}

pub(crate) struct EntityNameAlternative {
    pub(crate) requested: String,
    pub(crate) suggestions: Vec<String>,
}

pub(crate) fn resolve_or_create_entities(
    wiki: &AideMemo,
    names: &[String],
    source_id: Option<&str>,
) -> Result<ResolvedEntities, AideMemoError> {
    let mut ids = Vec::with_capacity(names.len());
    let mut created = Vec::new();
    let mut alternatives = Vec::new();
    for name in names {
        let was_visible = source_id.is_none() || wiki.entity_get_scoped(name, source_id).is_ok();
        match wiki.resolve_entity(name) {
            Ok(id) => {
                ids.push(id);
                if !was_visible {
                    created.push(name.clone());
                }
            }
            Err(_) => {
                let suggestions: Vec<String> = wiki
                    .suggest_similar_entities(name)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|s| wiki.entity_get_scoped(s, source_id).is_ok())
                    .collect();
                let id = wiki.entity_add(EntityInput {
                    name: name.clone(),
                    entity_type: Some(EntityType::Unknown),
                    ..Default::default()
                })?;
                ids.push(id);
                created.push(name.clone());
                if !suggestions.is_empty() {
                    alternatives.push(EntityNameAlternative {
                        requested: name.clone(),
                        suggestions,
                    });
                }
            }
        }
    }
    Ok(ResolvedEntities {
        ids,
        created,
        alternatives,
    })
}

pub(crate) fn alternatives_payload(alts: &[EntityNameAlternative]) -> Value {
    if alts.is_empty() {
        return Value::Null;
    }
    Value::Array(
        alts.iter()
            .map(|a| json!({ "requested": a.requested, "suggestions": a.suggestions }))
            .collect(),
    )
}

/// Compact JSON representation of a `FactRecord` for MCP wire output.
pub(super) fn slim_fact_record(f: &FactRecord, wiki: &AideMemo) -> Value {
    let entity_names = entity_names_for_ids(wiki, &f.entity_ids, None);
    let mut obj = Map::new();
    obj.insert("id".into(), Value::String(f.id.to_string()));
    obj.insert("content".into(), Value::String(f.content.clone()));
    obj.insert("type".into(), Value::String(f.fact_type.to_string()));
    obj.insert("entities".into(), json!(entity_names));
    let age_days = (now_epoch_ms().saturating_sub(f.created_at) / (24 * 60 * 60 * 1000)) as u32;
    if age_days >= 1 {
        obj.insert("age_days".into(), Value::Number(age_days.into()));
    }
    let durable = matches!(
        f.fact_type,
        FactType::Decision
            | FactType::Convention
            | FactType::Pattern
            | FactType::Preference
            | FactType::Lesson
            | FactType::Error
    );
    if !durable && age_days >= 60 {
        obj.insert(
            "freshness_warning".into(),
            Value::String(format!(
                "fact is {age_days} days old; consider re-verifying"
            )),
        );
    }
    if f.pinned {
        obj.insert("pinned".into(), Value::Bool(true));
    }
    if let Some(ts) = f.observed_at {
        obj.insert("observed_at".into(), Value::Number(ts.into()));
    }
    if let Some(s) = &f.source {
        obj.insert("source".into(), Value::String(s.clone()));
    }
    if let Some(source_id) = &f.source_id {
        obj.insert("source_id".into(), Value::String(source_id.clone()));
    }
    if let Some(actor_id) = &f.actor_id {
        obj.insert("actor_id".into(), Value::String(actor_id.clone()));
    }
    if let Some(by) = &f.superseded_by {
        obj.insert("superseded_by".into(), Value::String(by.to_string()));
    }
    if !f.tags.is_empty() {
        obj.insert("tags".into(), json!(f.tags));
    }
    Value::Object(obj)
}

fn slim_entity_summary(e: &aidememo_core::EntitySummary) -> Value {
    let mut obj = Map::new();
    obj.insert("name".into(), Value::String(e.name.clone()));
    obj.insert("type".into(), Value::String(e.entity_type.to_string()));
    obj.insert("facts".into(), Value::Number(e.fact_count.into()));
    if !e.tags.is_empty() {
        obj.insert("tags".into(), json!(e.tags));
    }
    Value::Object(obj)
}

pub(super) fn tool_feedback(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let session_id = arg_str(args, "session_id")
        .ok_or("session_id required (returned by aidememo_search)")?
        .to_string();
    let fact_id_str = arg_str(args, "fact_id").ok_or("fact_id required")?;
    let fact_id = parse_fact_id(fact_id_str)?;
    wiki.fact_get_scoped(&fact_id, mcp_source_id(args).as_deref())
        .map_err(|e| e.to_string())?;
    let helpful = args
        .get("helpful")
        .and_then(|v| v.as_bool())
        .ok_or("helpful (boolean) required")?;
    wiki.search_feedback_add(&aidememo_core::SearchFeedback {
        session_id,
        fact_id,
        helpful,
        timestamp: now_epoch_ms(),
    })
    .map_err(|e| e.to_string())?;
    json_result(&json!({"ok": true, "fact_id": fact_id_str, "helpful": helpful}))
}

pub(super) fn tool_pinned_context(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let limit = arg_usize(args, "limit", 20);
    let source_id = mcp_source_id(args);
    let pinned = wiki
        .pinned_facts_scoped(limit, source_id.as_deref())
        .map_err(|e| e.to_string())?;
    let entries: Vec<Value> = pinned
        .into_iter()
        .map(|f| {
            let entity_names = entity_names_for_ids(wiki, &f.entity_ids, source_id.as_deref());
            json!({
                "id": f.id.to_string(),
                "content": f.content,
                "fact_type": f.fact_type.to_string(),
                "entity_names": entity_names,
                "tags": f.tags,
                "created_at": f.created_at,
                "last_accessed_at": f.last_accessed_at,
            })
        })
        .collect();
    json_result(&json!({"count": entries.len(), "facts": entries}))
}

pub(crate) fn execute_fact_pin(
    wiki: &AideMemo,
    fact_id: &FactId,
    source_id: Option<&str>,
    pinned: bool,
) -> Result<(), AideMemoError> {
    wiki.fact_get_scoped(fact_id, source_id)?;
    wiki.fact_pin(fact_id, pinned)
}

pub(super) fn tool_fact_pin(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let id_str = arg_str(args, "id").ok_or("id required")?;
    let pinned = args
        .get("pinned")
        .and_then(|v| v.as_bool())
        .ok_or("pinned (boolean) required — true to pin, false to unpin")?;
    let fact_id = parse_fact_id(id_str)?;
    execute_fact_pin(wiki, &fact_id, mcp_source_id(args).as_deref(), pinned)
        .map_err(|e| e.to_string())?;
    json_result(&json!({"id": id_str, "pinned": pinned}))
}

pub(crate) fn run_extract(
    wiki: &AideMemo,
    text: &str,
    max_candidates: usize,
    min_confidence: f32,
    llm: bool,
    source_id: Option<&str>,
) -> Result<Vec<ExtractCandidate>, AideMemoError> {
    let mut candidates = if llm {
        match wiki.extract_candidates_llm_scoped(text, max_candidates, source_id) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("LLM extract failed, falling back to heuristic: {e}");
                wiki.extract_candidates_scoped(text, max_candidates, source_id)?
            }
        }
    } else {
        wiki.extract_candidates_scoped(text, max_candidates, source_id)?
    };
    candidates.retain(|c| c.confidence >= min_confidence);
    Ok(candidates)
}

pub(crate) fn apply_extracted_candidates(
    wiki: &AideMemo,
    candidates: &[ExtractCandidate],
    source_id: Option<&str>,
    actor_id: Option<String>,
    include_auto_created: bool,
) -> Result<Vec<Value>, AideMemoError> {
    let mut added = Vec::with_capacity(candidates.len());
    for cand in candidates {
        let resolved = resolve_or_create_entities(wiki, &cand.suggested_entities, source_id)?;
        let id = wiki.add_fact(FactInput {
            content: cand.content.clone(),
            fact_type: Some(cand.suggested_fact_type),
            entity_ids: (!resolved.ids.is_empty()).then_some(resolved.ids),
            tags: None,
            source: None,
            source_id: source_id.map(str::to_string),
            actor_id: actor_id.clone(),
            source_confidence: Some(cand.confidence),
            observed_at: None,
        })?;
        let mut entry = json!({
            "id": id.to_string(),
            "content": cand.content,
            "fact_type": cand.suggested_fact_type.to_string(),
            "entities": cand.suggested_entities,
            "confidence": cand.confidence,
        });
        if include_auto_created {
            entry["auto_created_entities"] = json!(resolved.created);
        }
        added.push(entry);
    }
    Ok(added)
}

pub(super) fn tool_extract(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let text = arg_str(args, "text").ok_or("text required")?;
    let max_candidates = arg_usize(args, "max_candidates", 20);
    let apply = arg_bool(args, "apply", false);
    let llm = arg_bool(args, "llm", false);
    let min_confidence = args
        .get("min_confidence")
        .and_then(|v| v.as_f64())
        .map(|x| x as f32)
        .unwrap_or(0.5);

    let source_id = mcp_source_id(args);
    let candidates = run_extract(
        wiki,
        text,
        max_candidates,
        min_confidence,
        llm,
        source_id.as_deref(),
    )
    .map_err(|e| e.to_string())?;

    if !apply {
        return json_result(&json!({
            "applied": false,
            "candidates": candidates.iter().map(|c| json!({
                "content": c.content,
                "suggested_entities": c.suggested_entities,
                "suggested_fact_type": c.suggested_fact_type.to_string(),
                "confidence": c.confidence,
            })).collect::<Vec<_>>(),
        }));
    }

    let added = apply_extracted_candidates(
        wiki,
        &candidates,
        source_id.as_deref(),
        mcp_actor_id(args),
        true,
    )
    .map_err(|e| e.to_string())?;
    json_result(&json!({ "applied": true, "added": added }))
}

pub(super) fn tool_fact_list(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let limit = arg_usize(args, "limit", 20);
    let offset = arg_usize(args, "offset", 0);
    let source_id = mcp_source_id(args);
    let entity_id = match arg_str(args, "entity") {
        Some(name) => Some(
            wiki.entity_get_scoped(name, source_id.as_deref())
                .map_err(|e| e.to_string())?
                .id,
        ),
        None => None,
    };
    let facts = wiki
        .fact_list(FactListOpts {
            entity_id,
            source_id,
            limit: Some(limit),
            offset,
            current_only: arg_bool(args, "current_only", true),
            ..Default::default()
        })
        .map_err(|e| e.to_string())?;
    let next_offset = (facts.len() == limit).then_some(offset + facts.len());
    let slim: Vec<Value> = facts.iter().map(|f| slim_fact_record(f, wiki)).collect();
    json_result(&json!({ "facts": slim, "next_offset": next_offset }))
}

pub(super) fn tool_entity_get(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let name = arg_str(args, "name").ok_or("name required")?;
    let source_id = mcp_source_id(args);
    let entity = wiki
        .entity_get_scoped(name, source_id.as_deref())
        .map_err(|e| e.to_string())?;
    let mut obj = Map::new();
    obj.insert("name".into(), Value::String(entity.name.clone()));
    obj.insert("type".into(), Value::String(entity.entity_type.to_string()));
    if !entity.aliases.is_empty() {
        obj.insert("aliases".into(), json!(entity.aliases));
    }
    if !entity.tags.is_empty() {
        obj.insert("tags".into(), json!(entity.tags));
    }
    if let Some(s) = &entity.summary
        && !s.is_empty()
    {
        obj.insert("summary".into(), Value::String(s.clone()));
    }
    if let Some(p) = &entity.source_page {
        obj.insert("source_page".into(), Value::String(p.clone()));
    }
    json_result(&Value::Object(obj))
}

pub(super) fn tool_fact_get(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let id = arg_str(args, "id").ok_or("id required")?;
    let fact_id = parse_fact_id(id)?;
    let fact = wiki
        .fact_get_scoped(&fact_id, mcp_source_id(args).as_deref())
        .map_err(|e| e.to_string())?;
    json_result(&slim_fact_record(&fact, wiki))
}

pub(super) fn tool_entity_list(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let limit = arg_usize(args, "limit", 20);
    let entity_type = arg_str(args, "type").map(EntityType::parse);
    let offset = arg_usize(args, "offset", 0);
    let opts = aidememo_core::types::ListOpts {
        entity_type,
        limit: Some(limit),
        offset,
        ..Default::default()
    };
    let source_id = mcp_source_id(args);
    let entities = wiki
        .entity_list_scoped(opts, source_id.as_deref())
        .map_err(|e| e.to_string())?;
    let next_offset = (entities.len() == limit).then_some(offset + entities.len());
    let slim: Vec<Value> = entities.iter().map(slim_entity_summary).collect();
    json_result(&json!({ "entities": slim, "next_offset": next_offset }))
}

pub(crate) fn execute_entity_describe(
    wiki: &AideMemo,
    name: &str,
    summary: &str,
) -> Result<String, AideMemoError> {
    wiki.entity_describe(name, summary)?;
    Ok(if summary.is_empty() {
        format!("Cleared summary for '{name}'")
    } else {
        format!("Updated summary for '{name}' ({} chars)", summary.len())
    })
}

pub(super) fn tool_entity_describe(
    args: &Value,
    wiki: &AideMemo,
) -> Result<ToolCallResult, String> {
    let name = arg_str(args, "name").ok_or("name required")?;
    let summary = arg_str(args, "summary").unwrap_or("");
    if mcp_source_id(args).is_some() {
        return Err(AideMemoError::InvalidInput(
            "entity summaries are global metadata and cannot be changed from a source-scoped MCP identity"
                .to_string(),
        )
        .to_string());
    }
    let msg = execute_entity_describe(wiki, name, summary).map_err(|e| e.to_string())?;
    Ok(text_result(msg))
}
