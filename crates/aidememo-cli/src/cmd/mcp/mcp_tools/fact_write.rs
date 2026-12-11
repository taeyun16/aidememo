use aidememo_core::{AideMemo, AideMemoError, EntityId, FactId, FactInput, FactRecord, FactType};
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::memory::{
    EntityNameAlternative, alternatives_payload, entity_names_for_ids, resolve_or_create_entities,
};
use super::{
    ToolCallResult, arg_bool, arg_str, arg_string_list, json_result, mcp_actor_id, mcp_source_id,
    now_epoch_ms, parse_fact_id, source_id_from_value, text_result,
};

const FACT_TYPE_SHADOW_LOG_ENV: &str = "AIDEMEMO_FACT_TYPE_SHADOW_LOG";

fn resolve_session_entity(
    wiki: &AideMemo,
    session_id: Option<&str>,
    source_id: Option<&str>,
) -> Result<Option<EntityId>, String> {
    let Some(session_id) = session_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    wiki.entity_get_scoped(session_id, source_id)
        .map(|entity| Some(entity.id))
        .map_err(|e| format!("session_id {session_id:?} does not resolve to an entity: {e}"))
}

fn attach_entity_id(entity_ids: &mut Vec<EntityId>, extra: Option<EntityId>) {
    if let Some(id) = extra
        && !entity_ids.contains(&id)
    {
        entity_ids.push(id);
    }
}

fn parse_fact_type_arg(arg: Option<&Value>) -> Result<Option<FactType>, String> {
    let Some(v) = arg else { return Ok(None) };
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or("fact_type must be a string")?;
    let parsed = FactType::parse(s);
    if matches!(parsed, FactType::Unknown) && s.to_lowercase() != "unknown" {
        return Err(format!(
            "invalid fact_type {s:?}; accepted: decision, pattern, convention, claim, note, question, preference, lesson, error, unknown"
        ));
    }
    Ok(Some(parsed))
}

#[derive(Clone, Copy)]
pub(crate) struct FactTypeWriteMeta {
    pub(crate) fact_type: FactType,
    pub(crate) source: &'static str,
    pub(crate) hint: Option<FactType>,
}

#[derive(Clone, Debug, Serialize)]
struct FactTypeShadowSample {
    id: String,
    text: String,
    fact_type: String,
    label_source: &'static str,
    fact_type_hint: Option<String>,
    entities: Vec<String>,
    source_id: Option<String>,
    origin: &'static str,
    captured_at_ms: u64,
}

fn inferred_write_fact_type(content: &str) -> FactType {
    match aidememo_core::extract::infer_fact_type(content) {
        FactType::Unknown => FactType::Note,
        inferred => inferred,
    }
}

pub(crate) fn resolve_write_fact_type(
    content: &str,
    explicit: Option<FactType>,
    explicit_was_present: bool,
) -> FactTypeWriteMeta {
    let inferred = inferred_write_fact_type(content);
    match explicit {
        Some(fact_type) => {
            let hint =
                (explicit_was_present && fact_type == FactType::Note && inferred != FactType::Note)
                    .then_some(inferred);
            FactTypeWriteMeta {
                fact_type,
                source: "explicit",
                hint,
            }
        }
        None if inferred != FactType::Note => FactTypeWriteMeta {
            fact_type: inferred,
            source: "inferred",
            hint: None,
        },
        None => FactTypeWriteMeta {
            fact_type: FactType::Note,
            source: "default",
            hint: None,
        },
    }
}

pub(crate) fn fact_type_hint_payload(hint: Option<FactType>, cli_flag: bool) -> Value {
    let Some(suggested) = hint else {
        return Value::Null;
    };
    let flag = if cli_flag {
        format!("--type {suggested}")
    } else {
        format!("fact_type=\"{suggested}\"")
    };
    json!({
        "suggested_fact_type": suggested.to_string(),
        "message": format!("content has a strong {suggested} cue; use {flag} to activate type-aware ranking"),
    })
}

fn append_shadow_samples(
    path: &std::path::Path,
    samples: &[FactTypeShadowSample],
) -> Result<usize, String> {
    if samples.is_empty() {
        return Ok(0);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    for sample in samples {
        let line = serde_json::to_string(sample)
            .map_err(|e| format!("serialize fact_type shadow sample: {e}"))?;
        use std::io::Write;
        writeln!(file, "{line}").map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    Ok(samples.len())
}

fn append_shadow_samples_from_env(samples: &[FactTypeShadowSample]) -> Value {
    let Some(path) = std::env::var_os(FACT_TYPE_SHADOW_LOG_ENV).filter(|p| !p.is_empty()) else {
        return Value::Null;
    };
    let path = std::path::PathBuf::from(path);
    match append_shadow_samples(&path, samples) {
        Ok(recorded) => {
            json!({ "enabled": true, "recorded": recorded, "path": path.display().to_string() })
        }
        Err(error) => {
            json!({ "enabled": true, "recorded": 0, "path": path.display().to_string(), "error": error })
        }
    }
}

fn make_shadow_sample(
    id: impl ToString,
    content: impl Into<String>,
    fact_type_meta: FactTypeWriteMeta,
    entity_names: Vec<String>,
    source_id: Option<String>,
    origin: &'static str,
) -> Option<FactTypeShadowSample> {
    if matches!(fact_type_meta.fact_type, FactType::Unknown) {
        return None;
    }
    Some(FactTypeShadowSample {
        id: id.to_string(),
        text: content.into(),
        fact_type: fact_type_meta.fact_type.to_string(),
        label_source: fact_type_meta.source,
        fact_type_hint: fact_type_meta.hint.map(|h| h.to_string()),
        entities: entity_names,
        source_id,
        origin,
        captured_at_ms: now_epoch_ms(),
    })
}

pub(crate) fn find_existing_similar(
    wiki: &AideMemo,
    content: &str,
    source_id: Option<&str>,
) -> Option<Value> {
    wiki.hybrid_search(
        content,
        aidememo_core::SearchOpts {
            limit: Some(1),
            bm25_only: true,
            current_only: true,
            source_id: source_id.map(str::to_string),
            ..Default::default()
        },
    )
    .ok()
    .and_then(|results| results.into_iter().next())
    .filter(|hit| hit.score >= 1.0)
    .map(|hit| {
        json!({ "fact_id": hit.fact_id.to_string(), "content": hit.content, "score": hit.score })
    })
}

pub(crate) struct FactAddRequest {
    pub(crate) content: String,
    pub(crate) entity_names: Vec<String>,
    pub(crate) extra_entity_id: Option<EntityId>,
    pub(crate) tags: Option<Vec<String>>,
    pub(crate) source: Option<String>,
    pub(crate) source_id: Option<String>,
    pub(crate) actor_id: Option<String>,
    pub(crate) source_confidence: Option<f32>,
    pub(crate) observed_at: Option<u64>,
    pub(crate) explicit_fact_type: Option<FactType>,
    pub(crate) explicit_fact_type_present: bool,
    pub(crate) dedup_check: bool,
    pub(crate) cli_hint_style: bool,
}

pub(crate) struct FactAddOutcome {
    pub(crate) id: FactId,
    pub(crate) record: FactRecord,
    pub(crate) entity_names_resolved: Vec<String>,
    pub(crate) fact_type_meta: FactTypeWriteMeta,
    pub(crate) fact_type_hint: Value,
    pub(crate) auto_created_entities: Vec<String>,
    pub(crate) alternatives: Vec<EntityNameAlternative>,
    pub(crate) existing_similar: Option<Value>,
}

impl FactAddOutcome {
    pub(crate) fn to_json_value(
        &self,
        include_source_and_shadow: bool,
        shadow_corpus: Option<Value>,
    ) -> Value {
        let mut obj = Map::new();
        obj.insert("id".into(), json!(self.id.to_string()));
        obj.insert("content".into(), json!(self.record.content));
        obj.insert("fact_type".into(), json!(self.record.fact_type.to_string()));
        obj.insert("fact_type_source".into(), json!(self.fact_type_meta.source));
        obj.insert("fact_type_hint".into(), self.fact_type_hint.clone());
        obj.insert("entity_names".into(), json!(self.entity_names_resolved));
        obj.insert("created_at".into(), json!(self.record.created_at));
        if include_source_and_shadow {
            obj.insert("source_id".into(), json!(self.record.source_id));
        }
        obj.insert("actor_id".into(), json!(self.record.actor_id));
        obj.insert(
            "auto_created_entities".into(),
            json!(self.auto_created_entities),
        );
        obj.insert(
            "entity_name_alternatives".into(),
            alternatives_payload(&self.alternatives),
        );
        obj.insert("existing_similar".into(), json!(self.existing_similar));
        if include_source_and_shadow {
            obj.insert("shadow_corpus".into(), shadow_corpus.unwrap_or(Value::Null));
        }
        Value::Object(obj)
    }
}

pub(crate) fn execute_fact_add(
    wiki: &AideMemo,
    req: FactAddRequest,
) -> Result<FactAddOutcome, AideMemoError> {
    let resolved = resolve_or_create_entities(wiki, &req.entity_names, req.source_id.as_deref())?;
    let mut entity_ids = resolved.ids;
    attach_entity_id(&mut entity_ids, req.extra_entity_id);
    let fact_type_meta = resolve_write_fact_type(
        &req.content,
        req.explicit_fact_type,
        req.explicit_fact_type_present,
    );
    let fact_type_hint = fact_type_hint_payload(fact_type_meta.hint, req.cli_hint_style);
    let existing_similar = if req.dedup_check {
        find_existing_similar(wiki, &req.content, req.source_id.as_deref())
    } else {
        None
    };

    let id = wiki.add_fact(FactInput {
        content: req.content,
        fact_type: Some(fact_type_meta.fact_type),
        entity_ids: (!entity_ids.is_empty()).then_some(entity_ids),
        tags: req.tags.filter(|t| !t.is_empty()),
        source: req.source,
        source_id: req.source_id.clone(),
        actor_id: req.actor_id,
        source_confidence: req.source_confidence,
        observed_at: req.observed_at,
    })?;
    let record = wiki.fact_get_scoped(&id, req.source_id.as_deref())?;
    let entity_names_resolved =
        entity_names_for_ids(wiki, &record.entity_ids, req.source_id.as_deref());
    Ok(FactAddOutcome {
        id,
        record,
        entity_names_resolved,
        fact_type_meta,
        fact_type_hint,
        auto_created_entities: resolved.created,
        alternatives: resolved.alternatives,
        existing_similar,
    })
}

pub(super) fn tool_fact_add(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let content = arg_str(args, "content")
        .ok_or("content required")?
        .to_string();
    let entity_names = arg_string_list(args, "entities");
    let tags = arg_string_list(args, "tags");
    let source_id = mcp_source_id(args);
    let actor_id = mcp_actor_id(args);
    let session_entity_id =
        resolve_session_entity(wiki, arg_str(args, "session_id"), source_id.as_deref())?;
    let fact_type_arg = args.get("fact_type");
    let fact_type_provided = fact_type_arg.is_some_and(|v| !v.is_null());
    let explicit_fact_type = parse_fact_type_arg(fact_type_arg)?;

    let outcome = execute_fact_add(
        wiki,
        FactAddRequest {
            content,
            entity_names,
            extra_entity_id: session_entity_id,
            tags: (!tags.is_empty()).then_some(tags),
            source: None,
            source_id,
            actor_id,
            source_confidence: None,
            observed_at: None,
            explicit_fact_type,
            explicit_fact_type_present: fact_type_provided,
            dedup_check: arg_bool(args, "dedup_check", true),
            cli_hint_style: false,
        },
    )
    .map_err(|e| e.to_string())?;

    let shadow_corpus = make_shadow_sample(
        outcome.id,
        outcome.record.content.clone(),
        outcome.fact_type_meta,
        outcome.entity_names_resolved.clone(),
        outcome.record.source_id.clone(),
        "mcp_fact_add",
    )
    .map(|sample| append_shadow_samples_from_env(&[sample]))
    .unwrap_or(Value::Null);

    json_result(&outcome.to_json_value(true, Some(shadow_corpus)))
}

struct BatchAddState {
    inputs: Vec<FactInput>,
    per_item_entity_names: Vec<Vec<String>>,
    per_item_fact_type_meta: Vec<FactTypeWriteMeta>,
    auto_created_total: Vec<String>,
    alternatives_total: Vec<EntityNameAlternative>,
}

fn resolve_batch_item_entities(
    obj: &Map<String, Value>,
    wiki: &AideMemo,
    default_session_id: Option<&str>,
    source_id: Option<&str>,
    state: &mut BatchAddState,
) -> Result<Vec<EntityId>, String> {
    let mut names: Vec<String> = obj
        .get("entities")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let resolved =
        resolve_or_create_entities(wiki, &names, source_id).map_err(|e| e.to_string())?;
    let mut entity_ids_vec = resolved.ids;
    let item_session_id = obj
        .get("session_id")
        .and_then(|v| v.as_str())
        .or(default_session_id);
    let session_entity_id = resolve_session_entity(wiki, item_session_id, source_id)?;
    attach_entity_id(&mut entity_ids_vec, session_entity_id);
    if let Some(session_name) = item_session_id.map(str::trim).filter(|s| !s.is_empty())
        && !names.iter().any(|name| name == session_name)
    {
        names.push(session_name.to_string());
    }
    for name in resolved.created {
        if !state.auto_created_total.contains(&name) {
            state.auto_created_total.push(name);
        }
    }
    for alt in resolved.alternatives {
        if !state
            .alternatives_total
            .iter()
            .any(|a| a.requested == alt.requested)
        {
            state.alternatives_total.push(alt);
        }
    }
    state.per_item_entity_names.push(names);
    Ok(entity_ids_vec)
}

fn parse_batch_fact_item(
    i: usize,
    item: &Value,
    wiki: &AideMemo,
    default_session_id: Option<&str>,
    default_source_id: Option<&str>,
    default_actor_id: Option<&str>,
    state: &mut BatchAddState,
) -> Result<(), String> {
    let obj = item
        .as_object()
        .ok_or_else(|| format!("items[{i}] must be an object"))?;
    let content = obj
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("items[{i}].content is required"))?
        .to_string();
    let source_id = source_id_from_value(obj.get("source_id"))
        .or_else(|| default_source_id.map(str::to_string));
    let actor_id =
        source_id_from_value(obj.get("actor_id")).or_else(|| default_actor_id.map(str::to_string));
    let entity_ids_vec =
        resolve_batch_item_entities(obj, wiki, default_session_id, source_id.as_deref(), state)?;
    let tags = obj
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    let fact_type_arg = obj.get("fact_type");
    let fact_type_provided = fact_type_arg.is_some_and(|v| !v.is_null());
    let fact_type =
        parse_fact_type_arg(fact_type_arg).map_err(|e| format!("items[{i}].fact_type: {e}"))?;
    let fact_type_meta = resolve_write_fact_type(&content, fact_type, fact_type_provided);
    state.per_item_fact_type_meta.push(fact_type_meta);
    state.inputs.push(FactInput {
        content,
        fact_type: Some(fact_type_meta.fact_type),
        entity_ids: (!entity_ids_vec.is_empty()).then_some(entity_ids_vec),
        tags,
        source_id,
        actor_id,
        ..Default::default()
    });
    Ok(())
}

pub(super) fn tool_fact_add_many(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let items = args
        .get("items")
        .and_then(|v| v.as_array())
        .ok_or("items array required")?;
    if items.is_empty() {
        return Ok(text_result("No items to add."));
    }
    let mut state = BatchAddState {
        inputs: Vec::with_capacity(items.len()),
        per_item_entity_names: Vec::with_capacity(items.len()),
        per_item_fact_type_meta: Vec::with_capacity(items.len()),
        auto_created_total: Vec::new(),
        alternatives_total: Vec::new(),
    };
    let default_session_id = arg_str(args, "session_id");
    let default_source_id = mcp_source_id(args);
    let default_actor_id = mcp_actor_id(args);
    for (i, item) in items.iter().enumerate() {
        parse_batch_fact_item(
            i,
            item,
            wiki,
            default_session_id,
            default_source_id.as_deref(),
            default_actor_id.as_deref(),
            &mut state,
        )?;
    }
    let ids = wiki
        .fact_add_many(std::mem::take(&mut state.inputs))
        .map_err(|e| e.to_string())?;
    let facts_array: Vec<Value> = ids
        .iter()
        .zip(state.per_item_entity_names.iter())
        .zip(state.per_item_fact_type_meta.iter())
        .map(|((id, names), meta)| {
            json!({
                "id": id.to_string(),
                "entity_names": names,
                "fact_type": meta.fact_type.to_string(),
                "fact_type_source": meta.source,
                "fact_type_hint": fact_type_hint_payload(meta.hint, false),
            })
        })
        .collect();
    let shadow_samples: Vec<FactTypeShadowSample> = ids
        .iter()
        .enumerate()
        .filter_map(|(idx, id)| {
            let meta = state.per_item_fact_type_meta.get(idx).copied()?;
            let record = wiki.fact_get(id).ok()?;
            make_shadow_sample(
                id,
                record.content,
                meta,
                state
                    .per_item_entity_names
                    .get(idx)
                    .cloned()
                    .unwrap_or_default(),
                record.source_id,
                "mcp_fact_add_many",
            )
        })
        .collect();
    let shadow_corpus = append_shadow_samples_from_env(&shadow_samples);
    json_result(&json!({
        "count": ids.len(),
        "facts": facts_array,
        "auto_created_entities": state.auto_created_total,
        "entity_name_alternatives": alternatives_payload(&state.alternatives_total),
        "shadow_corpus": shadow_corpus,
    }))
}

pub(crate) fn execute_fact_supersede(
    wiki: &AideMemo,
    old: &FactId,
    new: &FactId,
    source_id: Option<&str>,
    dry_run: bool,
) -> Result<(FactRecord, FactRecord), AideMemoError> {
    let old_record = wiki.fact_get_scoped(old, source_id)?;
    let new_record = wiki.fact_get_scoped(new, source_id)?;
    if !dry_run {
        wiki.fact_supersede(old, new)?;
    }
    Ok((old_record, new_record))
}

pub(super) fn tool_fact_supersede(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let old_id = arg_str(args, "old_id").ok_or("old_id required")?;
    let new_id = arg_str(args, "new_id").ok_or("new_id required")?;
    let dry_run = arg_bool(args, "dry_run", false);
    let old = parse_fact_id(old_id)?;
    let new = parse_fact_id(new_id)?;
    let source_id = mcp_source_id(args);
    let (old_record, new_record) =
        execute_fact_supersede(wiki, &old, &new, source_id.as_deref(), dry_run)
            .map_err(|e| e.to_string())?;
    json_result(&json!({
        "dry_run": dry_run,
        "old_id": old_id,
        "new_id": new_id,
        "old_content": old_record.content,
        "new_content": new_record.content,
        "applied": !dry_run,
    }))
}

pub(crate) fn execute_fact_archive(
    wiki: &AideMemo,
    targets: &[FactId],
    source_id: Option<&str>,
    validate_all: bool,
    dry_run: bool,
) -> Result<(Vec<FactId>, usize), AideMemoError> {
    if validate_all || source_id.is_some() {
        for id in targets {
            wiki.fact_get_scoped(id, source_id)?;
        }
    }
    if dry_run {
        let hot: Vec<FactId> = wiki
            .fact_get_many(targets)?
            .into_iter()
            .map(|f| f.id)
            .collect();
        let n = hot.len();
        return Ok((hot, n));
    }
    let moved = wiki.archive_facts(targets)?;
    Ok((Vec::new(), moved))
}

pub(super) fn tool_fact_archive(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let raw_ids = args
        .get("ids")
        .and_then(|v| v.as_array())
        .ok_or("ids array required")?;
    let mut targets = Vec::with_capacity(raw_ids.len());
    for v in raw_ids {
        let s = v.as_str().ok_or("each id must be a string")?;
        targets.push(parse_fact_id(s)?);
    }
    let dry_run = arg_bool(args, "dry_run", false);
    if targets.is_empty() {
        return json_result(&json!({"moved": 0, "candidates": 0, "dry_run": dry_run}));
    }
    let (_, moved) = execute_fact_archive(
        wiki,
        &targets,
        mcp_source_id(args).as_deref(),
        false,
        dry_run,
    )
    .map_err(|e| e.to_string())?;
    json_result(&json!({
        "moved": moved,
        "candidates": targets.len(),
        "dry_run": dry_run,
    }))
}

fn compute_edited_content(args: &Value, mut new_content: String) -> Result<String, String> {
    let append = arg_str(args, "append");
    let prepend = arg_str(args, "prepend");
    let find = arg_str(args, "find");
    let replace = arg_str(args, "replace");
    let content = arg_str(args, "content");

    let ops = usize::from(append.is_some())
        + usize::from(prepend.is_some())
        + usize::from(find.is_some() || replace.is_some())
        + usize::from(content.is_some());
    if ops == 0 {
        return Err("no edit op (use append / prepend / find+replace / content)".into());
    }
    if ops > 1 {
        return Err("specify exactly one edit op".into());
    }
    if find.is_some() != replace.is_some() {
        return Err("find and replace must be used together".into());
    }

    if let Some(extra) = append {
        if !new_content.is_empty() && !new_content.ends_with('\n') {
            new_content.push('\n');
        }
        new_content.push_str(extra);
    } else if let Some(extra) = prepend {
        let sep = if extra.ends_with('\n') { "" } else { "\n" };
        new_content = format!("{extra}{sep}{new_content}");
    } else if let (Some(f), Some(r)) = (find, replace) {
        if !new_content.contains(f) {
            return Err(format!("find substring not present: {f:?}"));
        }
        new_content = new_content.replace(f, r);
    } else if let Some(full) = content {
        new_content = full.to_string();
    }
    Ok(new_content)
}

pub(super) fn tool_fact_edit(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let id = arg_str(args, "id").ok_or("id required")?;
    let fact_id = parse_fact_id(id)?;
    let dry_run = arg_bool(args, "dry_run", false);

    let current = wiki
        .fact_get_scoped(&fact_id, mcp_source_id(args).as_deref())
        .map_err(|e| e.to_string())?;
    let original = current.content.clone();
    let new_content = compute_edited_content(args, current.content)?;

    if !dry_run {
        wiki.fact_update(
            &fact_id,
            aidememo_core::FactUpdate {
                content: Some(new_content.clone()),
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())?;
    }

    json_result(&json!({
        "dry_run": dry_run,
        "id": id,
        "before": original,
        "after": new_content,
        "applied": !dry_run,
    }))
}
