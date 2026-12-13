use aidememo_core::{
    AideMemo, AideMemoError, EntityInput, EntitySort, EntitySummary, EntityType, FactInput,
    FactListOpts, FactRecord, FactType, LintIssue, ListOpts, WorkflowStartOpts,
};
use serde_json::{Value, json};

use super::{
    ToolCallResult, arg_bool, arg_str, arg_trimmed_str, arg_u64, arg_usize,
    context::collect_personalisation, json_result, mcp_actor_id, mcp_source_id, now_epoch_ms,
    ops::lint_summary_by_code,
};
use crate::cmd::{artifacts, handoff};

pub(crate) struct SessionStartData {
    pub(crate) pinned: Vec<FactRecord>,
    pub(crate) recent: Vec<FactRecord>,
    pub(crate) top_entities: Vec<EntitySummary>,
    pub(crate) stats: Value,
    pub(crate) issues: Option<Vec<LintIssue>>,
    pub(crate) entity_count: u64,
    pub(crate) fact_count: u64,
    pub(crate) relation_count: Option<u64>,
}

pub(crate) fn collect_session_start_data(
    wiki: &AideMemo,
    pinned_limit: usize,
    recent_limit: usize,
    recent_days: u64,
    top_entities_limit: usize,
    source_id: Option<&str>,
) -> Result<SessionStartData, AideMemoError> {
    let pinned = wiki.pinned_facts_scoped(pinned_limit, source_id)?;
    let since = Some(now_epoch_ms().saturating_sub(recent_days * 24 * 60 * 60 * 1000));
    let recent = wiki.fact_list(FactListOpts {
        source_id: source_id.map(str::to_string),
        limit: Some(recent_limit),
        since,
        current_only: true,
        ..Default::default()
    })?;
    let top_entities = wiki.entity_list_scoped(
        ListOpts {
            sort_by: EntitySort::FactCount,
            limit: Some(top_entities_limit),
            ..Default::default()
        },
        source_id,
    )?;

    if let Some(sid) = source_id {
        let entity_count = wiki
            .entity_list_scoped(ListOpts::default(), Some(sid))?
            .len() as u64;
        let fact_count = wiki
            .fact_list(FactListOpts {
                source_id: Some(sid.to_string()),
                ..Default::default()
            })?
            .len() as u64;
        let stats = json!({
            "entity_count": entity_count,
            "fact_count": fact_count,
            "relation_count": Value::Null,
            "source_id": sid,
        });
        return Ok(SessionStartData {
            pinned,
            recent,
            top_entities,
            stats,
            issues: None,
            entity_count,
            fact_count,
            relation_count: None,
        });
    }

    let issues = wiki.lint()?;
    let raw_stats = wiki.stats()?;
    Ok(SessionStartData {
        pinned,
        recent,
        top_entities,
        entity_count: raw_stats.entity_count,
        fact_count: raw_stats.fact_count,
        relation_count: Some(raw_stats.relation_count),
        stats: json!(raw_stats),
        issues: Some(issues),
    })
}

pub(super) fn tool_session_start(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let source_id = mcp_source_id(args);
    let data = collect_session_start_data(
        wiki,
        arg_usize(args, "pinned_limit", 20),
        arg_usize(args, "recent_limit", 10),
        arg_u64(args, "recent_days", 7),
        arg_usize(args, "top_entities_limit", 10),
        source_id.as_deref(),
    )
    .map_err(|e| e.to_string())?;

    let pinned_json: Vec<Value> = data
        .pinned
        .iter()
        .map(|f| json!({ "id": f.id.to_string(), "content": f.content, "fact_type": f.fact_type.to_string() }))
        .collect();
    let recent_json: Vec<Value> = data
        .recent
        .iter()
        .map(|f| {
            json!({
                "id": f.id.to_string(),
                "content": f.content,
                "fact_type": f.fact_type.to_string(),
                "created_at": f.created_at,
            })
        })
        .collect();
    let top_entities_json: Vec<Value> = data
        .top_entities
        .iter()
        .map(|e| json!({ "name": e.name, "type": e.entity_type.to_string(), "fact_count": e.fact_count }))
        .collect();
    let open_issues = match &data.issues {
        Some(issues) => json!({ "total": issues.len(), "by_code": lint_summary_by_code(issues) }),
        None => json!({
            "total": Value::Null,
            "by_code": [],
            "unavailable": "lint is global and is not exposed to a source-scoped identity",
        }),
    };
    let personalisation = collect_personalisation(wiki, 50, source_id.as_deref());

    json_result(&json!({
        "stats": data.stats,
        "pinned": pinned_json,
        "personalisation": personalisation,
        "recent": recent_json,
        "top_entities": top_entities_json,
        "open_issues": open_issues,
    }))
}

pub(super) fn tool_workflow_start(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let title = arg_str(args, "title")
        .filter(|s| !s.trim().is_empty())
        .ok_or("title required")?;
    let payload = wiki
        .workflow_start(
            title,
            WorkflowStartOpts {
                body: arg_trimmed_str(args, "body").map(str::to_string),
                source: arg_str(args, "source")
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                source_id: mcp_source_id(args),
                actor_id: mcp_actor_id(args),
                parent_session_id: arg_trimmed_str(args, "parent_session_id").map(str::to_string),
                limit: arg_usize(args, "limit", 8),
                depth: arg_u64(args, "depth", 2) as u32,
                recent_limit: arg_usize(args, "recent_limit", 5),
                bm25_only: arg_bool(args, "bm25_only", false),
            },
        )
        .map_err(|e| e.to_string())?;
    let payload_val = serde_json::to_value(&payload).map_err(|e| e.to_string())?;
    json_result(&payload_val)
}

pub(super) fn tool_session_canvas(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let session = arg_trimmed_str(args, "session").or_else(|| arg_trimmed_str(args, "session_id"));
    let limit = arg_usize(args, "limit", 80);
    let include_superseded = arg_bool(args, "include_superseded", false);
    let source_id = mcp_source_id(args);

    let artifact = artifacts::session_canvas_scoped(
        wiki,
        session,
        limit,
        include_superseded,
        source_id.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    json_result(&json!({
        "artifact": "session_canvas",
        "session_id": artifact.session_id,
        "topic": artifact.topic,
        "fact_count": artifact.fact_count,
        "bytes": artifact.body.len(),
        "content": artifact.body,
    }))
}

#[derive(serde::Serialize)]
pub(crate) struct AgentHandoffRequest {
    #[serde(skip)]
    pub(crate) idempotency_key: Option<String>,
    pub(crate) session: Option<String>,
    pub(crate) limit: usize,
    pub(crate) include_superseded: bool,
    pub(crate) source_id: Option<String>,
    pub(crate) from_actor: Option<String>,
    pub(crate) to_actor: Option<String>,
    pub(crate) from_agent: Option<String>,
    pub(crate) from_profile: Option<String>,
    pub(crate) to_agent: Option<String>,
    pub(crate) to_profile: Option<String>,
    pub(crate) focus: Option<String>,
    pub(crate) done_when: Option<String>,
    pub(crate) upstream_system: Option<String>,
    pub(crate) upstream_task_id: Option<String>,
    pub(crate) upstream_board_id: Option<String>,
    pub(crate) dispatch: bool,
    pub(crate) auto_session: bool,
    pub(crate) target_host: Option<String>,
    pub(crate) target_rex_session: Option<String>,
    pub(crate) target_rex_tab: Option<String>,
    pub(crate) workspace_hint: Option<String>,
    pub(crate) git_base_commit: Option<String>,
    pub(crate) git_patch: Option<String>,
    #[serde(skip)]
    pub(crate) missing_from_actor_msg: &'static str,
    #[serde(skip)]
    pub(crate) missing_to_actor_msg: &'static str,
}

pub(crate) struct AgentHandoffOutcome {
    pub(crate) artifact: artifacts::AgentHandoffArtifact,
    pub(crate) assignment: Option<handoff::HandoffAssignment>,
    pub(crate) resume_command: String,
    pub(crate) req: AgentHandoffRequest,
}

impl AgentHandoffOutcome {
    pub(crate) fn metadata_json(&self, include_artifact_details: bool) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("artifact".into(), json!("agent_handoff"));
        obj.insert(
            "handoff_id".into(),
            json!(self.assignment.as_ref().map(|r| r.handoff_id.clone())),
        );
        obj.insert(
            "status".into(),
            json!(self.assignment.as_ref().map(|r| r.status.as_str())),
        );
        obj.insert("dispatched".into(), json!(self.assignment.is_some()));
        obj.insert(
            "replayed".into(),
            json!(self.assignment.as_ref().is_some_and(|r| r.replayed)),
        );
        obj.insert("session_id".into(), json!(self.artifact.session_id));
        obj.insert("topic".into(), json!(self.artifact.topic));
        obj.insert("source_id".into(), json!(self.req.source_id));
        obj.insert("target_host".into(), json!(self.req.target_host));
        obj.insert(
            "target_rex_session".into(),
            json!(self.req.target_rex_session),
        );
        obj.insert("target_rex_tab".into(), json!(self.req.target_rex_tab));
        obj.insert("workspace_hint".into(), json!(self.req.workspace_hint));
        obj.insert("git_base_commit".into(), json!(self.req.git_base_commit));
        obj.insert("has_git_patch".into(), json!(self.req.git_patch.is_some()));
        obj.insert("from_actor".into(), json!(self.req.from_actor));
        obj.insert("from_agent".into(), json!(self.req.from_agent));
        obj.insert("from_profile".into(), json!(self.req.from_profile));
        obj.insert("to_agent".into(), json!(self.req.to_agent));
        obj.insert("to_profile".into(), json!(self.req.to_profile));
        obj.insert("to_actor".into(), json!(self.req.to_actor));
        obj.insert("focus".into(), json!(self.req.focus));
        obj.insert("done_when".into(), json!(self.req.done_when));
        obj.insert(
            "upstream_system".into(),
            json!(
                self.assignment
                    .as_ref()
                    .and_then(|a| a.upstream_system.as_ref())
                    .or(self.req.upstream_system.as_ref())
            ),
        );
        obj.insert(
            "upstream_task_id".into(),
            json!(
                self.assignment
                    .as_ref()
                    .and_then(|a| a.upstream_task_id.as_ref())
                    .or(self.req.upstream_task_id.as_ref())
            ),
        );
        obj.insert(
            "upstream_board_id".into(),
            json!(
                self.assignment
                    .as_ref()
                    .and_then(|a| a.upstream_board_id.as_ref())
                    .or(self.req.upstream_board_id.as_ref())
            ),
        );
        obj.insert("fact_count".into(), json!(self.artifact.fact_count));
        obj.insert(
            "resume".into(),
            json!({
                "command": self.resume_command,
                "env": {
                    "AIDEMEMO_SESSION_ID": self.artifact.session_id,
                    "AIDEMEMO_SOURCE_ID": self.req.source_id,
                }
            }),
        );
        if include_artifact_details {
            obj.insert("bytes".into(), json!(self.artifact.body.len()));
            obj.insert("content".into(), json!(self.artifact.body));
        }
        Value::Object(obj)
    }
}

pub(crate) fn execute_agent_handoff(
    wiki: &AideMemo,
    mut req: AgentHandoffRequest,
) -> Result<AgentHandoffOutcome, AideMemoError> {
    let actors = if req.dispatch {
        let from = req
            .from_actor
            .clone()
            .ok_or_else(|| AideMemoError::InvalidInput(req.missing_from_actor_msg.into()))?;
        let to = req
            .to_actor
            .clone()
            .ok_or_else(|| AideMemoError::InvalidInput(req.missing_to_actor_msg.into()))?;
        handoff::validate_actor("from_actor", &from)?;
        handoff::validate_actor("to_actor", &to)?;
        Some((from, to))
    } else {
        None
    };
    let request = if let Some(key) = &req.idempotency_key {
        if !req.dispatch
            || key.trim().is_empty()
            || key.len() > 128
            || key.chars().any(char::is_control)
        {
            return Err(AideMemoError::InvalidInput(
                "idempotency_key requires dispatch and 1-128 bytes without control characters"
                    .into(),
            ));
        }
        Some(handoff::RequestFingerprint::new(
            (&req.source_id, &req.from_actor, key.trim()),
            &req,
        )?)
    } else {
        None
    };
    let _lock = request
        .as_ref()
        .map(|_| handoff::lock_dispatch(wiki))
        .transpose()?;
    let existing = request
        .as_ref()
        .map(|r| r.lookup(wiki))
        .transpose()?
        .flatten();
    if let Some(record) = &existing {
        req.session = Some(record.session_id.clone());
    }
    if req.session.as_deref().is_none_or(|s| s.trim().is_empty()) && req.auto_session {
        if req
            .source_id
            .as_deref()
            .is_some_and(|s| s.contains(aidememo_core::types::LINKED_SOURCE_DELIM))
        {
            return Err(AideMemoError::InvalidInput(
                "auto_session requires a single write source".into(),
            ));
        }
        let session_name = format!("session-{}", aidememo_core::ulid::Ulid::new());
        let topic = req
            .focus
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                req.to_actor
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|actor| format!("Handoff to {actor}"))
            })
            .unwrap_or_else(|| "Handoff session".to_string());
        let session_entity_id = wiki.entity_add(EntityInput {
            name: session_name.clone(),
            entity_type: Some(EntityType::parse("session")),
            source_page: Some(topic.clone()),
            ..Default::default()
        })?;
        if let Some(sid) = req.source_id.as_deref() {
            wiki.fact_add(FactInput {
                content: format!("Session {session_name} started: {topic}"),
                fact_type: Some(FactType::Question),
                entity_ids: Some(vec![session_entity_id]),
                tags: Some(vec!["session-start".to_string()]),
                source_id: Some(sid.to_string()),
                actor_id: req.from_actor.clone(),
                ..Default::default()
            })?;
        }
        req.session = Some(session_name);
    }
    let artifact = artifacts::agent_handoff(
        wiki,
        req.session.as_deref(),
        req.limit,
        req.include_superseded,
        artifacts::AgentHandoffRoute {
            from_actor: req.from_actor.as_deref(),
            from_agent: req.from_agent.as_deref(),
            from_profile: req.from_profile.as_deref(),
            to_actor: req.to_actor.as_deref(),
            to_agent: req.to_agent.as_deref(),
            to_profile: req.to_profile.as_deref(),
            focus: req.focus.as_deref(),
            done_when: req.done_when.as_deref(),
            source_id: req.source_id.as_deref(),
        },
    )?;
    let assignment = if existing.is_some() {
        existing
    } else if let Some((from_actor, to_actor)) = actors {
        Some(handoff::dispatch(
            wiki,
            handoff::NewHandoffAssignment {
                request,
                session_id: artifact.session_id.clone(),
                source_id: req.source_id.clone(),
                from_actor,
                to_actor,
                from_agent: req.from_agent.clone(),
                from_profile: req.from_profile.clone(),
                to_agent: req.to_agent.clone(),
                to_profile: req.to_profile.clone(),
                focus: req.focus.clone(),
                done_when: req.done_when.clone(),
                upstream_system: req.upstream_system.clone(),
                upstream_task_id: req.upstream_task_id.clone(),
                upstream_board_id: req.upstream_board_id.clone(),
                target_host: req.target_host.clone(),
                target_rex_session: req.target_rex_session.clone(),
                target_rex_tab: req.target_rex_tab.clone(),
                workspace_hint: req.workspace_hint.clone(),
                git_base_commit: req.git_base_commit.clone(),
                git_patch: req.git_patch.clone(),
            },
        )?)
    } else {
        None
    };
    let resume_command =
        artifacts::session_resume_command(&artifact.session_id, req.source_id.as_deref());
    Ok(AgentHandoffOutcome {
        artifact,
        assignment,
        resume_command,
        req,
    })
}

struct HandoffRoutingArgs {
    target_host: Option<String>,
    host_selection: Option<crate::cmd::rex::HostSelection>,
    target_rex_session: Option<String>,
    target_rex_tab: Option<String>,
    explicit_rex_block: Option<String>,
    workspace_hint: Option<String>,
    with_patch: bool,
    git_base_commit: Option<String>,
    git_patch: Option<String>,
}

fn resolve_handoff_routing(args: &Value) -> Result<HandoffRoutingArgs, String> {
    let mut host_selection: Option<crate::cmd::rex::HostSelection> = None;
    let raw_host = arg_trimmed_str(args, "rex_host").map(str::to_string);
    let target_host = match raw_host.as_deref() {
        Some(h) if h.eq_ignore_ascii_case("auto") => {
            let sel = crate::cmd::rex::select_best_rex_host(true).map_err(|e| e.to_string())?;
            let host = if sel.is_local {
                Some("local".to_string())
            } else {
                Some(sel.host.clone())
            };
            host_selection = Some(sel);
            host
        }
        _ => raw_host,
    };
    let workspace_hint = arg_trimmed_str(args, "workspace").map(str::to_string);
    let with_patch = arg_bool(args, "with_patch", false);
    let explicit_patch = arg_str(args, "git_patch").map(str::to_string);
    let explicit_base = arg_trimmed_str(args, "git_base_commit").map(str::to_string);
    let (git_base_commit, git_patch) = if explicit_patch.is_some() || explicit_base.is_some() {
        (explicit_base, explicit_patch)
    } else if with_patch {
        let ws = workspace_hint
            .as_deref()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| ".".into()));
        let (base, patch) =
            crate::cmd::worker_lane::capture_git_patch(&ws).map_err(|e| e.to_string())?;
        (Some(base), patch)
    } else {
        (None, None)
    };
    Ok(HandoffRoutingArgs {
        target_host,
        host_selection,
        target_rex_session: arg_trimmed_str(args, "rex_session").map(str::to_string),
        target_rex_tab: arg_trimmed_str(args, "rex_tab").map(str::to_string),
        explicit_rex_block: arg_trimmed_str(args, "rex_block").map(str::to_string),
        workspace_hint,
        with_patch,
        git_base_commit,
        git_patch,
    })
}

fn run_handoff_rex_post_actions(
    args: &Value,
    wiki: &AideMemo,
    assignment: &handoff::HandoffAssignment,
    routing: &HandoffRoutingArgs,
    meta: &mut Value,
) -> Result<(), String> {
    let cfg = wiki.config_snapshot();
    let profile = cfg.installations.get(&assignment.to_actor);
    let eff_host = routing
        .target_host
        .clone()
        .or_else(|| profile.and_then(|p| p.rex_host.clone()));
    let eff_session = routing
        .target_rex_session
        .clone()
        .or_else(|| profile.and_then(|p| p.rex_session.clone()));
    let eff_tab = routing
        .target_rex_tab
        .clone()
        .or_else(|| profile.and_then(|p| p.rex_tab.clone()));
    let eff_block = routing
        .explicit_rex_block
        .clone()
        .or_else(|| profile.and_then(|p| p.rex_block.clone()));
    let host_arg = eff_host
        .as_deref()
        .filter(|h| !h.eq_ignore_ascii_case("local"));

    if arg_bool(args, "rex_wake", false) {
        let block_id = crate::cmd::rex::resolve_rex_target_block(
            host_arg,
            eff_session.as_deref(),
            eff_tab.as_deref(),
            eff_block.as_deref(),
        )
        .map_err(|e| e.to_string())?;
        let focus_text = assignment
            .focus
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or("accept and execute the assigned handoff");
        let msg = format!(
            "Accept AideMemo handoff {} (session {}): {focus_text}",
            assignment.handoff_id, assignment.session_id
        );
        let wake_rep =
            crate::cmd::rex::wake_handoff(&block_id, host_arg, &msg).map_err(|e| e.to_string())?;
        if let Some(obj) = meta.as_object_mut() {
            obj.insert(
                "rex_wake".into(),
                serde_json::to_value(wake_rep).unwrap_or(Value::Null),
            );
        }
    }
    if let Some(spawn_mode) = arg_trimmed_str(args, "rex_spawn") {
        let spawn_outcome =
            crate::cmd::worker_lane::run_worker_lane(crate::cmd::worker_lane::WorkerLaneRequest {
                store_path: wiki.store_path().to_path_buf(),
                config: cfg,
                installation: assignment.to_actor.clone(),
                handoff_id: Some(assignment.handoff_id.clone()),
                next: false,
                workspace: routing
                    .workspace_hint
                    .as_deref()
                    .map(std::path::PathBuf::from),
                kanban_task: assignment.hermes_task(),
                via: Some(spawn_mode.to_string()),
                rex_host: eff_host,
                rex_session: eff_session,
                rex_tab: eff_tab,
                apply_patch: routing.with_patch,
                ..Default::default()
            })
            .map_err(|e| e.to_string())?;
        if let Some(obj) = meta.as_object_mut() {
            let parsed: Value = serde_json::from_str(&spawn_outcome.output)
                .unwrap_or(Value::String(spawn_outcome.output));
            obj.insert("rex_spawn".into(), parsed);
        }
    }
    Ok(())
}

pub(super) fn tool_agent_handoff(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let (from_agent, from_profile) = artifacts::resolve_agent_endpoint(
        "from",
        arg_trimmed_str(args, "from").or_else(|| arg_trimmed_str(args, "from_route")),
        arg_trimmed_str(args, "from_agent"),
        arg_trimmed_str(args, "from_profile"),
    )
    .map_err(|e| e.to_string())?;
    let (to_agent, to_profile) = artifacts::resolve_agent_endpoint(
        "to",
        arg_trimmed_str(args, "to").or_else(|| arg_trimmed_str(args, "to_route")),
        arg_trimmed_str(args, "to_agent"),
        arg_trimmed_str(args, "to_profile"),
    )
    .map_err(|e| e.to_string())?;
    // The stdio adapter injects its caller's session. Never borrow an HTTP server's shell.
    let session = arg_trimmed_str(args, "session").or_else(|| arg_trimmed_str(args, "session_id"));
    let auto_session = arg_bool(args, "auto_session", false);
    if session.is_none() && !auto_session {
        return Err("handoff requires session or auto_session".into());
    }
    let routing = resolve_handoff_routing(args)?;
    let (upstream_system, upstream_task_id, upstream_board_id) = handoff::resolve_upstream(
        arg_trimmed_str(args, "upstream_system"),
        arg_trimmed_str(args, "upstream_task_id"),
        arg_trimmed_str(args, "upstream_board_id"),
        arg_trimmed_str(args, "kanban_task"),
        arg_trimmed_str(args, "kanban_board"),
    );
    let req = AgentHandoffRequest {
        idempotency_key: args
            .get("idempotency_key")
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .ok_or("idempotency_key must be a string")
            })
            .transpose()?,
        session: session.map(str::to_string),
        limit: arg_usize(args, "limit", 40),
        include_superseded: arg_bool(args, "include_superseded", false),
        source_id: mcp_source_id(args),
        from_actor: handoff::actor_id(arg_trimmed_str(args, "from_actor")),
        to_actor: arg_trimmed_str(args, "to_actor").map(str::to_string),
        from_agent,
        from_profile,
        to_agent,
        to_profile,
        focus: arg_trimmed_str(args, "focus").map(str::to_string),
        done_when: arg_trimmed_str(args, "done_when").map(str::to_string),
        upstream_system,
        upstream_task_id,
        upstream_board_id,
        dispatch: arg_bool(args, "dispatch", false),
        auto_session,
        target_host: routing.target_host.clone(),
        target_rex_session: routing.target_rex_session.clone(),
        target_rex_tab: routing.target_rex_tab.clone(),
        workspace_hint: routing.workspace_hint.clone(),
        git_base_commit: routing.git_base_commit.clone(),
        git_patch: routing.git_patch.clone(),
        missing_from_actor_msg: "dispatch requires from_actor or AIDEMEMO_ACTOR_ID",
        missing_to_actor_msg: "dispatch requires to_actor",
    };

    let outcome = execute_agent_handoff(wiki, req).map_err(|e| e.to_string())?;
    let mut meta = outcome.metadata_json(true);
    if let Some(ref sel) = routing.host_selection
        && let Some(obj) = meta.as_object_mut()
    {
        obj.insert(
            "selected_host".into(),
            serde_json::to_value(sel).unwrap_or(Value::Null),
        );
    }
    if let Some(ref assignment) = outcome.assignment
        && !assignment.replayed
    {
        run_handoff_rex_post_actions(args, wiki, assignment, &routing, &mut meta)?;
    }
    json_result(&meta)
}

fn require_actor(actor_id: Option<&str>) -> Result<&str, String> {
    actor_id.ok_or_else(|| "actor_id required (or set AIDEMEMO_ACTOR_ID)".to_string())
}

fn handoff_inbox_list_or_outbox(
    args: &Value,
    wiki: &AideMemo,
    actor_id: Option<&str>,
    is_outbox: bool,
) -> Result<Value, String> {
    let actor_id = require_actor(actor_id)?;
    let source_id = mcp_source_id(args);
    let include_completed = arg_bool(args, "include_completed", is_outbox);
    let limit = arg_usize(args, "limit", 20);
    let assignments = if is_outbox {
        handoff::outbox(
            wiki,
            actor_id,
            source_id.as_deref(),
            include_completed,
            limit,
        )
    } else {
        handoff::inbox(
            wiki,
            actor_id,
            source_id.as_deref(),
            include_completed,
            limit,
        )
    }
    .map_err(|e| e.to_string())?;
    Ok(json!({ "actor_id": actor_id, "source_id": source_id, "assignments": assignments }))
}

fn handoff_inbox_board(
    args: &Value,
    wiki: &AideMemo,
    actor_id: Option<&str>,
) -> Result<Value, String> {
    let source_id = mcp_source_id(args);
    let stale_after = arg_str(args, "stale_after").unwrap_or("1h");
    let stale_after_ms = crate::parse_duration_to_ms(stale_after).map_err(|e| e.to_string())?;
    let mut board = handoff::board(
        wiki,
        actor_id,
        source_id.as_deref(),
        arg_trimmed_str(args, "upstream_system"),
        stale_after_ms,
        arg_bool(args, "include_completed", false),
        arg_usize(args, "limit", 50),
    )
    .map_err(|e| e.to_string())?;
    if arg_bool(args, "compact", false) {
        for item in &mut board.assignments {
            item.assignment.request = None;
            item.assignment.git_patch = None;
            item.assignment.git_base_commit = None;
            item.assignment.workspace_hint = None;
        }
    }
    serde_json::to_value(board).map_err(|e| e.to_string())
}

fn handoff_inbox_id_action(
    action: &str,
    args: &Value,
    wiki: &AideMemo,
    actor_id: Option<&str>,
) -> Result<Value, String> {
    let handoff_id = arg_str(args, "handoff_id")
        .ok_or_else(|| format!("handoff_id required for action={action}"))?;
    match action {
        "show" => {
            Ok(json!({"assignment": handoff::get(wiki, handoff_id).map_err(|e| e.to_string())?}))
        }
        "heartbeat" => Ok(
            json!({"assignment": handoff::heartbeat(wiki, handoff_id, require_actor(actor_id)?).map_err(|e| e.to_string())?}),
        ),
        "status" => Ok(
            json!({"assignment": handoff::status(wiki, handoff_id, require_actor(actor_id)?).map_err(|e| e.to_string())?}),
        ),
        "accept" => {
            let record = handoff::accept(
                wiki,
                handoff_id,
                require_actor(actor_id)?,
                arg_str(args, "claim_id"),
            )
            .map_err(|e| e.to_string())?;
            Ok(handoff_assignment_packet(wiki, &record)
                .map_err(|e| e.to_string())?
                .0)
        }
        "complete" => {
            let record = handoff::transition(
                wiki,
                handoff_id,
                require_actor(actor_id)?,
                handoff::HandoffTransition::Complete,
            )
            .map_err(|e| e.to_string())?;
            Ok(json!({"assignment": record}))
        }
        "return" => {
            let actor_id = require_actor(actor_id)?;
            let result_fact_id = arg_str(args, "result_fact_id")
                .ok_or("result_fact_id required for action=return")?;
            let outcome = arg_str(args, "outcome").ok_or("outcome required for action=return")?;
            let record =
                handoff::return_result(wiki, handoff_id, actor_id, result_fact_id, outcome)
                    .map_err(|e| e.to_string())?;
            Ok(json!({"assignment": record}))
        }
        _ => unreachable!(),
    }
}

pub(super) fn tool_handoff_inbox(args: &Value, wiki: &AideMemo) -> Result<ToolCallResult, String> {
    let actor_id = handoff::actor_id(arg_str(args, "actor_id"));
    let action = arg_str(args, "action").unwrap_or("list");
    let payload = match action {
        "list" => handoff_inbox_list_or_outbox(args, wiki, actor_id.as_deref(), false)?,
        "outbox" => handoff_inbox_list_or_outbox(args, wiki, actor_id.as_deref(), true)?,
        "board" => handoff_inbox_board(args, wiki, actor_id.as_deref())?,
        "topology" => crate::cmd::rex::collect_topology_json(
            wiki.store_path(),
            &wiki.config_snapshot(),
            arg_trimmed_str(args, "rex_host"),
            arg_trimmed_str(args, "rex_session"),
        )
        .map_err(|e| e.to_string())?,
        "hosts" => crate::cmd::rex::collect_hosts_probe_json(
            &wiki.config_snapshot(),
            arg_bool(args, "probe", true),
        ),
        "show" | "heartbeat" | "status" | "accept" | "complete" | "return" => {
            handoff_inbox_id_action(action, args, wiki, actor_id.as_deref())?
        }
        other => {
            return Err(format!(
                "unknown handoff inbox action {other:?}; expected list, outbox, show, heartbeat, board, status, accept, return, complete, topology, or hosts"
            ));
        }
    };
    let payload_val = serde_json::to_value(&payload).map_err(|e| e.to_string())?;
    json_result(&payload_val)
}

pub(crate) fn handoff_assignment_packet(
    wiki: &AideMemo,
    record: &handoff::HandoffAssignment,
) -> Result<(Value, String, String), AideMemoError> {
    let artifact = artifacts::agent_handoff(
        wiki,
        Some(&record.session_id),
        40,
        false,
        artifacts::AgentHandoffRoute {
            from_actor: Some(&record.from_actor),
            from_agent: record.from_agent.as_deref(),
            from_profile: record.from_profile.as_deref(),
            to_actor: Some(&record.to_actor),
            to_agent: record.to_agent.as_deref(),
            to_profile: record.to_profile.as_deref(),
            focus: record.focus.as_deref(),
            done_when: record.done_when.as_deref(),
            source_id: record.source_id.as_deref(),
        },
    )?;
    let resume = artifacts::session_resume_command(&record.session_id, record.source_id.as_deref());
    let body = artifact.body;
    let payload = json!({
        "assignment": record,
        "resume": {
            "command": resume,
            "env": {
                "AIDEMEMO_SESSION_ID": record.session_id,
                "AIDEMEMO_SOURCE_ID": record.source_id,
                "AIDEMEMO_ACTOR_ID": record.to_actor,
            }
        },
        "content": body,
    });
    Ok((payload, body, resume))
}
