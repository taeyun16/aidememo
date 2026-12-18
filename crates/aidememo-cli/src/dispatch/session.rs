//! Handlers for `aidememo session ...`, `workflow`, and `profile` subcommands.

use aidememo_core::{
    AideMemoError, Config, EntityInput, EntitySort, EntityType, FactInput, FactListOpts,
    FactRecord, ListOpts, WorkflowStartOpts,
};
use std::path::{Path, PathBuf};

use super::runtime::{
    clean_value, default_actor_id, env_value, read_stdin_string, resolve_cli_source_id, to_json,
    with_wiki,
};
use crate::cmd::mcp_tools::workflow::{
    AgentHandoffRequest, SessionStartData, collect_session_start_data, execute_agent_handoff,
};
use crate::cmd::{self, ProfileSub, SessionHandoffArgs, SessionSub, WorkflowSub};

pub(super) fn handle_session(
    store_path: &Path,
    config: Config,
    sub: SessionSub,
    json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        SessionSub::Start { .. } => session_start(store_path, config, sub, json),
        SessionSub::New { source_id, topic } => {
            session_new(store_path, config, source_id, topic, json)
        }
        SessionSub::Current { source_id } => session_current(store_path, config, source_id, json),
        SessionSub::Resume { source_id, session } => {
            session_resume(store_path, config, source_id, session, json)
        }
        SessionSub::List { limit, source_id } => {
            session_list(store_path, config, limit.unwrap_or(20), source_id, json)
        }
        SessionSub::Canvas { .. } => session_canvas(store_path, config, sub, json),
        SessionSub::Handoff(args) => session_handoff(store_path, config, *args, json),
    }
}

fn session_start(
    store_path: &Path,
    config: Config,
    sub: SessionSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let SessionSub::Start {
        pinned_limit,
        recent_limit,
        recent_days,
        top_entities_limit,
        source_id,
    } = sub
    else {
        unreachable!()
    };
    let (pinned_limit, recent_limit, recent_days, top_entities_limit) = (
        pinned_limit.unwrap_or(20),
        recent_limit.unwrap_or(10),
        recent_days.unwrap_or(7),
        top_entities_limit.unwrap_or(10),
    );
    let source_id = resolve_cli_source_id(source_id.as_deref(), false, store_path, &config);
    with_wiki(store_path, config, |wiki| {
        let data = collect_session_start_data(
            &wiki,
            pinned_limit,
            recent_limit,
            recent_days,
            top_entities_limit,
            source_id.as_deref(),
        )?;
        if json {
            let open_issues = match &data.issues {
                Some(issues) => serde_json::json!({ "total": issues.len(), "issues": issues }),
                None => serde_json::json!({
                    "total": null,
                    "issues": [],
                    "unavailable": "lint is global store metadata",
                }),
            };
            return to_json(
                &serde_json::json!({
                    "stats": data.stats,
                    "pinned": data.pinned,
                    "recent": data.recent,
                    "top_entities": data.top_entities,
                    "open_issues": open_issues,
                }),
                "session start (json)",
            );
        }
        Ok(render_session_start_text(
            &data,
            pinned_limit,
            recent_limit,
            recent_days,
        ))
    })
}

fn render_session_start_text(
    data: &SessionStartData,
    pinned_limit: usize,
    recent_limit: usize,
    recent_days: u64,
) -> String {
    let mut out = format!(
        "stats: {} entities, {} facts",
        data.entity_count, data.fact_count
    );
    match data.relation_count {
        Some(count) => out.push_str(&format!(", {count} relations")),
        None => out.push_str(", relations unavailable in source scope"),
    }
    let push_facts = |out: &mut String, header: String, items: &[FactRecord]| {
        out.push_str(&header);
        for f in items.iter().take(5) {
            out.push_str(&format!(
                "\n  [{}] {}",
                f.id,
                f.content.chars().take(80).collect::<String>()
            ));
        }
    };
    push_facts(
        &mut out,
        format!("\npinned ({}/{}):", data.pinned.len(), pinned_limit),
        &data.pinned,
    );
    push_facts(
        &mut out,
        format!(
            "\nrecent (last {recent_days}d, {}/{}):",
            data.recent.len(),
            recent_limit
        ),
        &data.recent,
    );
    out.push_str(&format!("\ntop entities ({}):", data.top_entities.len()));
    for e in &data.top_entities {
        out.push_str(&format!(
            "\n  - {} ({}) [{} facts]",
            e.name, e.entity_type, e.fact_count
        ));
    }
    match &data.issues {
        Some(issues) => out.push_str(&format!("\nopen issues: {}", issues.len())),
        None => out.push_str("\nopen issues: unavailable in source scope"),
    }
    out
}

fn session_new(
    store_path: &Path,
    config: Config,
    source_id: Option<String>,
    topic: String,
    json: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(source_id.as_deref(), true, store_path, &config);
    with_wiki(store_path, config, |wiki| {
        let session_name = format!("session-{}", aidememo_core::ulid::Ulid::new());
        let session_entity_id = wiki.entity_add(EntityInput {
            name: session_name.clone(),
            entity_type: Some(EntityType::parse("session")),
            source_page: Some(topic.clone()),
            ..Default::default()
        })?;
        if let Some(sid) = source_id.clone() {
            wiki.fact_add(FactInput {
                content: format!("Session {session_name} started: {topic}"),
                fact_type: Some(aidememo_core::FactType::Question),
                entity_ids: Some(vec![session_entity_id]),
                tags: Some(vec!["session-start".to_string()]),
                source_id: Some(sid),
                ..Default::default()
            })?;
        }
        cmd::rex::bind_current_rex_session_best_effort(
            store_path,
            &session_name,
            source_id.as_deref(),
            None,
        );
        let exports = cmd::artifacts::session_resume_exports(&session_name, source_id.as_deref());
        if json {
            return to_json(
                &serde_json::json!({
                    "session_id": session_name, "topic": topic, "source_id": source_id, "export": exports,
                }),
                "session new (json)",
            );
        }
        let topic_comment = topic.replace(['\r', '\n'], " ");
        Ok(format!(
            "# aidememo session: {topic_comment}\n# id: {session_name}\n{exports}"
        ))
    })
}

fn session_current(
    store_path: &Path,
    config: Config,
    source_id: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(source_id.as_deref(), false, store_path, &config);
    with_wiki(store_path, config, |wiki| {
        let sid = env_value("AIDEMEMO_SESSION_ID").or_else(|| {
            cmd::rex::resolve_rex_session_fallback(store_path).map(|b| b.aidememo_session_id)
        });
        let Some(sid) = sid else {
            return Ok(if json {
                "null".to_string()
            } else {
                "(no current session — set AIDEMEMO_SESSION_ID or run `aidememo session new`)"
                    .into()
            });
        };
        let entity = wiki.entity_get_scoped(&sid, source_id.as_deref())?;
        let fact_count = wiki
            .fact_list(FactListOpts {
                entity_id: Some(entity.id),
                source_id: source_id.clone(),
                current_only: true,
                ..Default::default()
            })?
            .len();
        if json {
            return to_json(
                &serde_json::json!({
                    "session_id": entity.name,
                    "topic": entity.source_page,
                    "fact_count": fact_count,
                    "created_at": entity.created_at,
                }),
                "session current (json)",
            );
        }
        Ok(format!(
            "session: {}\ntopic:   {}\nfacts:   {fact_count}",
            entity.name,
            entity.source_page.as_deref().unwrap_or("-")
        ))
    })
}

fn session_resume(
    store_path: &Path,
    config: Config,
    source_id: Option<String>,
    session: String,
    json: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(source_id.as_deref(), false, store_path, &config);
    #[derive(serde::Deserialize)]
    struct ResumeEntity {
        name: String,
        #[serde(rename = "type")]
        kind: String,
        source_page: Option<String>,
    }
    let entity = if let Some(url) = cmd::rex::cluster::session_primary(&config, false)? {
        let mut args = serde_json::json!({"name": session.trim()});
        if let Some(source) = &source_id {
            args["source_id"] = serde_json::json!(source);
        }
        let raw = crate::call_primary_tool(&url, "aidememo_entity_get", args)?;
        serde_json::from_str::<ResumeEntity>(&raw).map_err(|source| AideMemoError::Deserialize {
            context: "Primary session resume".into(),
            source,
        })?
    } else {
        let wiki = aidememo_core::AideMemo::open(store_path, config)?;
        let record = wiki.entity_get_scoped(session.trim(), source_id.as_deref())?;
        ResumeEntity {
            name: record.name,
            kind: record.entity_type.to_string(),
            source_page: record.source_page,
        }
    };
    if entity.kind != "session" {
        return Err(AideMemoError::InvalidInput(format!(
            "{} is a {} entity, not a session",
            entity.name, entity.kind
        )));
    }
    cmd::rex::bind_current_rex_session_best_effort(
        store_path,
        &entity.name,
        source_id.as_deref(),
        None,
    );
    let exports = cmd::artifacts::session_resume_exports(&entity.name, source_id.as_deref());
    if json {
        return to_json(
            &serde_json::json!({
                "session_id": entity.name, "topic": entity.source_page, "source_id": source_id,
                "env": { "AIDEMEMO_SESSION_ID": entity.name, "AIDEMEMO_SOURCE_ID": source_id },
                "export": exports,
            }),
            "session resume (json)",
        );
    }
    let topic = entity
        .source_page
        .as_deref()
        .unwrap_or("-")
        .replace(['\r', '\n'], " ");
    let name = entity.name.replace(['\r', '\n'], " ");
    Ok(format!(
        "# aidememo resume: {topic}\n# id: {name}\n{exports}"
    ))
}

fn session_list(
    store_path: &Path,
    config: Config,
    limit: usize,
    source_id: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(source_id.as_deref(), false, store_path, &config);
    with_wiki(store_path, config, |wiki| {
        let sessions = wiki.entity_list_scoped(
            ListOpts {
                entity_type: Some(EntityType::parse("session")),
                sort_by: EntitySort::UpdatedAt,
                limit: Some(limit),
                ..Default::default()
            },
            source_id.as_deref(),
        )?;
        if json {
            return to_json(&sessions, "session list (json)");
        }
        if sessions.is_empty() {
            return Ok("(no tracked sessions yet — run `aidememo session new <topic>`)".into());
        }
        let mut out = format!("{} session(s):\n", sessions.len());
        for s in &sessions {
            out.push_str(&format!("  {} ({} facts)\n", s.name, s.fact_count));
        }
        Ok(out)
    })
}

fn session_canvas(
    store_path: &Path,
    config: Config,
    sub: SessionSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let SessionSub::Canvas {
        output,
        limit,
        include_superseded,
        source_id,
        session,
    } = sub
    else {
        unreachable!()
    };
    let source_id = resolve_cli_source_id(source_id.as_deref(), false, store_path, &config);
    with_wiki(store_path, config, |wiki| {
        let resolved_session = session.or_else(|| {
            cmd::rex::resolve_rex_session_fallback(store_path).map(|b| b.aidememo_session_id)
        });
        let artifact = cmd::artifacts::session_canvas_scoped(
            &wiki,
            resolved_session.as_deref(),
            limit.unwrap_or(80),
            include_superseded,
            source_id.as_deref(),
        )?;
        cmd::artifacts::write_artifact_or_stdout(
            output.as_deref(),
            artifact.body,
            json,
            serde_json::json!({
                "artifact": "session_canvas",
                "session_id": artifact.session_id,
                "topic": artifact.topic,
                "fact_count": artifact.fact_count,
            }),
        )
    })
}

fn session_handoff(
    store_path: &Path,
    config: Config,
    args: SessionHandoffArgs,
    json: bool,
) -> Result<String, AideMemoError> {
    let source_id = resolve_cli_source_id(args.source_id.as_deref(), true, store_path, &config);
    // Preview is a local export. An explicit dispatch uses the same ledger
    // as handoff send and must never fall through to a local write.
    let primary = if args.dispatch {
        cmd::rex::cluster::session_primary(&config, false)?
    } else {
        None
    };
    let (from_agent, from_profile) = cmd::artifacts::resolve_agent_endpoint(
        "from",
        args.from_route.as_deref(),
        args.from_agent.as_deref(),
        args.from_profile.as_deref(),
    )?;
    let (to_agent, to_profile) = cmd::artifacts::resolve_agent_endpoint(
        "to",
        args.to_route.as_deref(),
        args.to_agent.as_deref(),
        args.to_profile.as_deref(),
    )?;
    let req = AgentHandoffRequest {
        idempotency_key: None,
        session: args.session.or_else(|| env_value("AIDEMEMO_SESSION_ID")),
        limit: args.limit.unwrap_or(40),
        include_superseded: args.include_superseded,
        source_id,
        from_actor: cmd::handoff::actor_id(args.from_actor.as_deref()),
        to_actor: clean_value(args.to_actor.as_deref()),
        from_agent,
        from_profile,
        to_agent,
        to_profile,
        focus: args.focus,
        done_when: args.done_when,
        upstream_system: env_value("HERMES_KANBAN_TASK").map(|_| "hermes_kanban".to_string()),
        upstream_task_id: env_value("HERMES_KANBAN_TASK"),
        upstream_board_id: env_value("HERMES_KANBAN_BOARD"),
        dispatch: args.dispatch,
        auto_session: false,
        target_host: None,
        target_rex_session: None,
        target_rex_tab: None,
        workspace_hint: None,
        git_base_commit: None,
        git_patch: None,
        missing_from_actor_msg: "--dispatch requires --from-actor or AIDEMEMO_ACTOR_ID",
        missing_to_actor_msg: "--dispatch requires --to-actor",
    };
    let (body, meta) = if let Some(url) = primary {
        if req.from_actor.is_none() {
            return Err(AideMemoError::InvalidInput(
                req.missing_from_actor_msg.into(),
            ));
        }
        let mut params = serde_json::to_value(&req)
            .map_err(|err| cmd::internal_err("serialize session handoff", err))?;
        if let Some(fields) = params.as_object_mut() {
            fields.retain(|_, value| !value.is_null());
        }
        let raw = crate::call_primary_tool(&url, "aidememo_handoff", params)?;
        let mut meta: serde_json::Value = serde_json::from_str(&raw)
            .map_err(|err| cmd::internal_err("Primary session handoff response", err))?;
        let Some(serde_json::Value::String(body)) = meta
            .as_object_mut()
            .and_then(|fields| fields.remove("content"))
            .filter(|_| meta["handoff_id"].as_str().is_some_and(|id| !id.is_empty()))
        else {
            return Err(AideMemoError::Internal(
                "Incomplete Primary handoff response. Check the outbox before retrying.".into(),
            ));
        };
        (body, meta)
    } else {
        let wiki = aidememo_core::AideMemo::open(store_path, config)?;
        let outcome = execute_agent_handoff(&wiki, req)?;
        let meta = outcome.metadata_json(false);
        (outcome.artifact.body, meta)
    };
    let mut suffix = String::new();
    if !json {
        if args.output.is_some()
            && let Some(command) = meta["resume"]["command"].as_str()
        {
            suffix.push_str(&format!("\nResume: {command}"));
        }
        if let (Some(from), Some(to), Some(id)) = (
            meta["from_actor"].as_str(),
            meta["to_actor"].as_str(),
            meta["handoff_id"].as_str(),
        ) {
            suffix.push_str(&format!("\nAssignment: {from} -> {to} [{id}]"));
        }
    }
    let mut rendered =
        cmd::artifacts::write_artifact_or_stdout(args.output.as_deref(), body, json, meta)?;
    rendered.push_str(&suffix);
    Ok(rendered)
}

pub(super) fn handle_profile(
    store_path: &Path,
    config: Config,
    sub: ProfileSub,
    json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        ProfileSub::Export {
            output,
            limit,
            source_id,
            include_sessions,
        } => {
            let source_id = resolve_cli_source_id(source_id.as_deref(), false, store_path, &config);
            with_wiki(store_path, config, |wiki| {
                let artifact = cmd::artifacts::project_profile(
                    &wiki,
                    limit.unwrap_or(80),
                    source_id,
                    include_sessions,
                )?;
                cmd::artifacts::write_artifact_or_stdout(
                    output.as_deref(),
                    artifact.body,
                    json,
                    serde_json::json!({
                        "artifact": "project_profile",
                        "fact_count": artifact.fact_count,
                        "entity_count": artifact.entity_count,
                    }),
                )
            })
        }
    }
}

pub(super) fn handle_workflow(
    store_path: &Path,
    config: Config,
    sub: WorkflowSub,
    json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        WorkflowSub::Start {
            body,
            body_file,
            from_stdin,
            source,
            source_id,
            actor_id,
            parent_session_id,
            limit,
            depth,
            recent_limit,
            bm25_only,
            max_chars,
            title,
        } => {
            let body = read_workflow_body(body, body_file, from_stdin)?;
            let source_id = resolve_cli_source_id(source_id.as_deref(), true, store_path, &config);
            with_wiki(store_path, config, |wiki| {
                let raw = wiki.workflow_start(
                    &title,
                    WorkflowStartOpts {
                        body,
                        source,
                        source_id,
                        actor_id: actor_id.or_else(default_actor_id),
                        parent_session_id,
                        limit: limit.unwrap_or(8),
                        depth: depth.unwrap_or(2),
                        recent_limit: recent_limit.unwrap_or(5),
                        bm25_only,
                    },
                )?;
                let pack =
                    serde_json::to_value(raw).map_err(|source| AideMemoError::Serialize {
                        context: "workflow start pack".into(),
                        source,
                    })?;
                if json {
                    return to_json(&pack, "workflow start (json)");
                }
                Ok(render_workflow_start_text(&pack, max_chars.unwrap_or(6000)))
            })
        }
    }
}

fn read_workflow_body(
    body: Option<String>,
    body_file: Option<PathBuf>,
    from_stdin: bool,
) -> Result<Option<String>, AideMemoError> {
    if usize::from(body.is_some()) + usize::from(body_file.is_some()) + usize::from(from_stdin) > 1
    {
        return Err(AideMemoError::InvalidInput(
            "pass only one of --body, --body-file, or --from-stdin".into(),
        ));
    }
    if body.is_some() {
        return Ok(body);
    }
    if let Some(path) = body_file {
        return std::fs::read_to_string(&path)
            .map(Some)
            .map_err(|e| AideMemoError::Internal(format!("read {}: {e}", path.display())));
    }
    if from_stdin {
        return Ok(Some(read_stdin_string()?));
    }
    Ok(None)
}

fn render_workflow_start_text(pack: &serde_json::Value, max_chars: usize) -> String {
    fn push_hits(out: &mut String, title: &str, hits: &[serde_json::Value]) {
        out.push_str(&format!("\n## {title} ({})\n", hits.len()));
        for hit in hits.iter().take(5) {
            let id = hit
                .get("fact_id")
                .or_else(|| hit.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let content = hit.get("content").and_then(|v| v.as_str()).unwrap_or("");
            out.push_str(&format!("- [{id}] {content}\n"));
        }
    }
    let str_field = |k: &str| pack.get(k).and_then(|v| v.as_str()).unwrap_or("");
    let mut out = format!(
        "# workflow start · {}\n\nsession: `{}`\nresume environment:\n```sh\n{}\n```\n",
        str_field("title"),
        str_field("session_id"),
        str_field("export")
    );
    for (key, label) in [
        ("source", "source"),
        ("source_id", "source_id"),
        ("ticket_fact_id", "ticket_fact"),
    ] {
        if let Some(val) = pack.get(key).and_then(|v| v.as_str()) {
            out.push_str(&format!("{label}: `{val}`\n"));
        }
    }
    if let Some(arr) = pack
        .get("context")
        .and_then(|v| v.get("search"))
        .and_then(|v| v.as_array())
    {
        push_hits(&mut out, "context hits", arr);
    }
    for (key, label) in [
        ("relevant_decisions", "relevant decisions"),
        ("prior_lessons", "prior lessons"),
        ("prior_errors", "prior errors"),
    ] {
        if let Some(arr) = pack.get(key).and_then(|v| v.as_array()) {
            push_hits(&mut out, label, arr);
        }
    }
    if out.len() > max_chars {
        out.truncate(max_chars.saturating_sub(20));
        out.push_str("\n... [truncated]\n");
    }
    out
}
