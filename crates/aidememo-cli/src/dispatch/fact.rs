//! Handlers for `aidememo fact ...` subcommands.

use aidememo_core::{AideMemo, AideMemoError, Config, EntityId, FactListOpts, FactType};
use std::path::Path;

use super::runtime::{
    default_actor_id, env_value, fmt, parse_csv_list, parse_fact_id_str, resolve_cli_source_id,
    resolve_until, set_opt_strs, split_csv_flags, to_json, try_daemon_tool, with_wiki,
    with_wiki_mut,
};
use crate::cmd::mcp_tools::fact_write::{
    FactAddRequest, execute_fact_add, execute_fact_archive, execute_fact_supersede,
};
use crate::cmd::mcp_tools::memory::execute_fact_pin;
use crate::cmd::{self, FactSub};
use crate::{output, parse_duration_to_ms, parse_fact_type, parse_iso_to_epoch_ms, resolve_since};

pub(super) fn handle_fact(
    path: &Path,
    config: Config,
    sub: FactSub,
    json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        FactSub::Add { .. } => fact_add(path, config, sub, json),
        FactSub::Get { source_id, id } => fact_get(path, config, source_id, id, json),
        FactSub::List { .. } => fact_list(path, config, sub, json),
        FactSub::Delete { source_id, id } => {
            let source_id = resolve_cli_source_id(source_id.as_deref(), true, path, &config);
            with_wiki_mut(path, config, |wiki| {
                let fact_id = parse_fact_id_str(&id)?;
                wiki.fact_get_scoped(&fact_id, source_id.as_deref())?;
                wiki.fact_delete(&fact_id)?;
                Ok(format!("Deleted fact {id}"))
            })
        }
        FactSub::Feedback {
            helpful,
            source_id,
            id,
        } => {
            let source_id = resolve_cli_source_id(source_id.as_deref(), true, path, &config);
            with_wiki_mut(path, config, |wiki| {
                let fact_id = parse_fact_id_str(&id)?;
                wiki.fact_get_scoped(&fact_id, source_id.as_deref())?;
                wiki.fact_feedback(&fact_id, helpful)?;
                Ok(format!(
                    "Recorded {} feedback for fact {id}",
                    if helpful { "helpful" } else { "not helpful" }
                ))
            })
        }
        FactSub::Supersede {
            source_id,
            old_id,
            new_id,
        } => fact_supersede(path, config, source_id, old_id, new_id),
        FactSub::Pin { source_id, id } => fact_pin(path, config, source_id, id, true),
        FactSub::Unpin { source_id, id } => fact_pin(path, config, source_id, id, false),
        FactSub::Archive {
            ids,
            older_than,
            fact_type,
            dry_run,
            source_id,
        } => fact_archive(path, config, ids, older_than, fact_type, dry_run, source_id),
        FactSub::Pinned { limit, source_id } => fact_pinned(path, config, limit, source_id, json),
    }
}

fn fact_add(
    path: &Path,
    config: Config,
    sub: FactSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let FactSub::Add {
        fact_type,
        entities,
        tags,
        source,
        source_id,
        actor_id,
        confidence,
        observed_at,
        content,
    } = sub
    else {
        unreachable!()
    };
    let observed_at_ms = observed_at
        .as_deref()
        .map(parse_iso_to_epoch_ms)
        .transpose()?;
    let entity_names = split_csv_flags(entities.as_ref());
    let tag_list = split_csv_flags(tags.as_ref());
    let resolved_actor = actor_id.or_else(default_actor_id);
    let source_id = resolve_cli_source_id(source_id.as_deref(), true, path, &config);

    let session = env_value("AIDEMEMO_SESSION_ID")
        .or_else(|| cmd::rex::resolve_rex_session_fallback(path).map(|b| b.aidememo_session_id));
    let mut rpc = serde_json::json!({ "content": content });
    if !entity_names.is_empty() {
        rpc["entities"] = serde_json::json!(entity_names);
    }
    if !tag_list.is_empty() {
        rpc["tags"] = serde_json::json!(tag_list);
    }
    set_opt_strs(
        &mut rpc,
        &[
            ("fact_type", fact_type.as_deref()),
            ("session_id", session.as_deref()),
            ("source_id", source_id.as_deref()),
            ("actor_id", resolved_actor.as_deref()),
        ],
    );
    if let Some(res) = try_daemon_tool(path, &config, "aidememo_fact_add", rpc) {
        let raw = res?;
        let payload: serde_json::Value = serde_json::from_str(&raw).map_err(|e| {
            AideMemoError::Internal(format!("aidememo_fact_add response parse: {e}"))
        })?;
        return if json {
            Ok(payload.to_string())
        } else {
            format_fact_add_payload(&payload, false, &raw)
        };
    }

    with_wiki_mut(path, config, |wiki| {
        let extra_entity_id =
            resolve_active_session_id(wiki, session.as_deref(), source_id.as_deref());
        let explicit_fact_type_present = fact_type.is_some();
        let outcome = execute_fact_add(
            wiki,
            FactAddRequest {
                content,
                entity_names,
                extra_entity_id,
                tags: parse_csv_list(tags),
                source,
                source_id,
                actor_id: resolved_actor,
                source_confidence: confidence,
                observed_at: observed_at_ms,
                explicit_fact_type: parse_fact_type(fact_type),
                explicit_fact_type_present,
                dedup_check: true,
                cli_hint_style: true,
            },
        )?;
        if json {
            return to_json(&outcome.to_json_value(false, None), "fact add (json)");
        }
        format_fact_add_payload(&outcome.to_json_value(false, None), true, "")
    })
}

fn resolve_active_session_id(
    wiki: &AideMemo,
    session: Option<&str>,
    scoped_source_id: Option<&str>,
) -> Option<EntityId> {
    let sid = session?;
    match wiki.resolve_entity(sid) {
        Ok(sess_id)
            if wiki
                .entity_get_by_id_scoped(sess_id, scoped_source_id)
                .is_ok() =>
        {
            Some(sess_id)
        }
        Ok(_) | Err(_) => {
            tracing::warn!(
                "AIDEMEMO_SESSION_ID={sid} isn't visible in the selected source; skipping session auto-attach"
            );
            None
        }
    }
}

fn format_fact_add_payload(
    payload: &serde_json::Value,
    local_indented: bool,
    raw: &str,
) -> Result<String, AideMemoError> {
    let id = payload.get("id").and_then(|v| v.as_str()).ok_or_else(|| {
        AideMemoError::Internal(format!("aidememo_fact_add response missing id: {raw}"))
    })?;
    let auto_created: Vec<&str> = payload
        .get("auto_created_entities")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();

    let (indent, inferred_lbl, hint_lbl, sim_lbl, note_lbl) = if local_indented {
        (
            "  ",
            "inferred fact_type",
            "fact_type hint",
            "similar existing fact",
            "note",
        )
    } else {
        (
            "",
            "Inferred fact_type",
            "Fact type hint",
            "Similar existing fact",
            "Note",
        )
    };
    let mut msg = format!("Added fact with ID {id}");
    if let (Some(source), Some(fact_type)) = (
        payload.get("fact_type_source").and_then(|v| v.as_str()),
        payload.get("fact_type").and_then(|v| v.as_str()),
    ) && source == "inferred"
    {
        msg.push_str(&format!("\n{indent}{inferred_lbl}: {fact_type}"));
    }
    if let Some(s) = payload
        .get("fact_type_hint")
        .and_then(|v| v.get("suggested_fact_type"))
        .and_then(|v| v.as_str())
    {
        msg.push_str(&format!(
            "\n{indent}{hint_lbl}: content looks like {s}; pass --type {s} to activate type-aware ranking"
        ));
    }
    if !auto_created.is_empty() {
        let created_lbl = if !local_indented {
            "Auto-created entities"
        } else if auto_created.len() == 1 {
            "auto-created entity"
        } else {
            "auto-created entities"
        };
        msg.push_str(&format!(
            "\n{indent}{created_lbl}: {}",
            auto_created.join(", ")
        ));
    }
    if let Some(sim) = payload.get("existing_similar").and_then(|v| v.as_object())
        && let (Some(fid), Some(content)) = (
            sim.get("fact_id").and_then(|v| v.as_str()),
            sim.get("content").and_then(|v| v.as_str()),
        )
    {
        msg.push_str(&format!(
            "\n{indent}{sim_lbl}: [{fid}] {}",
            content.chars().take(80).collect::<String>()
        ));
    }
    if let Some(alts) = payload
        .get("entity_name_alternatives")
        .and_then(|v| v.as_array())
    {
        append_entity_alternatives(&mut msg, alts, indent, note_lbl);
    }
    Ok(msg)
}

fn append_entity_alternatives(
    msg: &mut String,
    alts: &[serde_json::Value],
    indent: &str,
    note_lbl: &str,
) {
    for alt in alts {
        if let (Some(req), Some(suggestions)) = (
            alt.get("requested").and_then(|v| v.as_str()),
            alt.get("suggestions").and_then(|v| v.as_array()),
        ) {
            let preview: Vec<&str> = suggestions
                .iter()
                .filter_map(|s| s.as_str())
                .take(3)
                .collect();
            msg.push_str(&format!(
                "\n{indent}{note_lbl}: '{req}' looks similar to existing entit{}: {}",
                if preview.len() == 1 { "y" } else { "ies" },
                preview.join(", "),
            ));
        }
    }
}

fn fact_get(
    path: &Path,
    config: Config,
    source_id: Option<String>,
    id: String,
    json: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(source_id.as_deref(), false, path, &config);
    let mut rpc = serde_json::json!({ "id": id });
    set_opt_strs(&mut rpc, &[("source_id", source_id.as_deref())]);
    if let Some(res) = try_daemon_tool(path, &config, "aidememo_fact_get", rpc) {
        return res;
    }
    with_wiki(path, config, |wiki| {
        let fact = wiki.fact_get_scoped(&parse_fact_id_str(&id)?, source_id.as_deref())?;
        output::format_fact(&fact, &wiki, fmt(json))
    })
}

fn fact_list(
    path: &Path,
    config: Config,
    sub: FactSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let FactSub::List {
        fact_type,
        entity,
        min_confidence,
        source_id,
        since,
        until,
        last,
        as_of,
        limit,
    } = sub
    else {
        unreachable!()
    };
    let since_ms = resolve_since(since.as_deref(), last.as_deref())?;
    let until_ms = resolve_until(until.as_deref())?;
    let as_of_ms = as_of.as_deref().map(parse_iso_to_epoch_ms).transpose()?;
    let source_id = resolve_cli_source_id(source_id.as_deref(), false, path, &config);
    let current_only =
        as_of_ms.is_none() && crate::cmd::project::current_only(&config, source_id.as_deref());
    let simple = fact_type.is_none()
        && min_confidence.is_none()
        && since_ms.is_none()
        && until_ms.is_none()
        && as_of_ms.is_none();
    if simple {
        let mut rpc = serde_json::json!({ "limit": limit.unwrap_or(20) });
        set_opt_strs(
            &mut rpc,
            &[
                ("entity", entity.as_deref()),
                ("source_id", source_id.as_deref()),
            ],
        );
        if let Some(res) = try_daemon_tool(path, &config, "aidememo_fact_list", rpc) {
            return res;
        }
    }
    with_wiki(path, config, |wiki| {
        let entity_id = entity
            .map(|name| {
                wiki.entity_get_scoped(&name, source_id.as_deref())
                    .map(|e| e.id)
            })
            .transpose()?;
        let facts = wiki.fact_list(FactListOpts {
            fact_type: parse_fact_type(fact_type),
            entity_id,
            min_confidence,
            source_id,
            limit,
            offset: 0,
            since: since_ms,
            until: until_ms,
            current_only,
            as_of: as_of_ms,
        })?;
        output::format_fact_list(&facts, &wiki, fmt(json))
    })
}

fn fact_supersede(
    path: &Path,
    config: Config,
    source_id: Option<String>,
    old_id: String,
    new_id: String,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(source_id.as_deref(), true, path, &config);
    let mut rpc = serde_json::json!({ "old_id": old_id, "new_id": new_id });
    set_opt_strs(&mut rpc, &[("source_id", source_id.as_deref())]);
    if let Some(res) = try_daemon_tool(path, &config, "aidememo_fact_supersede", rpc) {
        let _ = res?;
        return Ok(format!("Superseded {old_id} by {new_id}"));
    }
    with_wiki_mut(path, config, |wiki| {
        let (old, new) = (parse_fact_id_str(&old_id)?, parse_fact_id_str(&new_id)?);
        execute_fact_supersede(wiki, &old, &new, source_id.as_deref(), false)?;
        Ok(format!("Superseded {old_id} by {new_id}"))
    })
}

fn fact_pin(
    path: &Path,
    config: Config,
    source_id: Option<String>,
    id: String,
    pinned: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(source_id.as_deref(), true, path, &config);
    with_wiki(path, config, |wiki| {
        let fact_id = parse_fact_id_str(&id)?;
        execute_fact_pin(&wiki, &fact_id, source_id.as_deref(), pinned)?;
        Ok(format!(
            "{} fact {id}",
            if pinned { "Pinned" } else { "Unpinned" }
        ))
    })
}

fn fact_archive(
    path: &Path,
    config: Config,
    ids: Option<String>,
    older_than: Option<String>,
    fact_type: Option<String>,
    dry_run: bool,
    source_id: Option<String>,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(source_id.as_deref(), true, path, &config);
    with_wiki_mut(path, config, |wiki| {
        let mut targets = Vec::new();
        if let Some(spec) = ids.as_deref() {
            for s in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                targets.push(parse_fact_id_str(s)?);
            }
        }
        if let Some(dur) = older_than.as_deref() {
            let cutoff_ms =
                aidememo_core::time::current_epoch_ms().saturating_sub(parse_duration_to_ms(dur)?);
            let opts = FactListOpts {
                fact_type: fact_type.as_deref().map(FactType::parse),
                source_id: source_id.clone(),
                ..Default::default()
            };
            for f in wiki.fact_list(opts)? {
                if f.observed_at.unwrap_or(f.created_at) <= cutoff_ms {
                    targets.push(f.id);
                }
            }
        }
        if targets.is_empty() {
            return Ok("No facts matched (give --ids or --older-than).".into());
        }
        let (hot_targets, moved) =
            execute_fact_archive(wiki, &targets, source_id.as_deref(), true, dry_run)?;
        if dry_run {
            if hot_targets.is_empty() {
                return Ok("No hot facts matched (they may already be archived).".into());
            }
            let mut out = format!("would archive {} fact(s):", hot_targets.len());
            for id in hot_targets.iter().take(50) {
                out.push_str(&format!("\n  {id}"));
            }
            if hot_targets.len() > 50 {
                out.push_str(&format!("\n  ... and {} more", hot_targets.len() - 50));
            }
            return Ok(out);
        }
        Ok(format!(
            "archived {moved} fact(s) to cold tier ({} candidate(s) considered)",
            targets.len()
        ))
    })
}

fn fact_pinned(
    path: &Path,
    config: Config,
    limit: Option<usize>,
    source_id: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(source_id.as_deref(), false, path, &config);
    with_wiki(path, config, |wiki| {
        let pinned = wiki.pinned_facts_scoped(limit.unwrap_or(20), source_id.as_deref())?;
        if json {
            return to_json(&pinned, "fact pinned (json)");
        }
        if pinned.is_empty() {
            return Ok("No pinned facts.".to_string());
        }
        let mut out = format!("Pinned facts (top {}):", pinned.len());
        for f in &pinned {
            out.push_str(&format!(
                "\n  [{}] {} ({})",
                f.id,
                f.content.chars().take(80).collect::<String>(),
                f.fact_type,
            ));
        }
        Ok(out)
    })
}
