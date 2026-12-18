//! Handlers for `aidememo handoff ...` subcommands.

use aidememo_core::{AideMemo, AideMemoError, Config};
use std::path::Path;
use std::process::exit;

use super::runtime::{clean_value, env_value, resolve_cli_source_id, to_json, with_wiki};
use crate::cmd::mcp_tools::workflow::{
    AgentHandoffRequest, execute_agent_handoff, handoff_assignment_packet,
};
use crate::cmd::{self, HandoffSub};
use crate::parse_duration_to_ms;

pub(super) fn handle_handoff(
    store_path: &Path,
    config: Config,
    sub: HandoffSub,
    json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        HandoffSub::Send { .. } => send_handoff(store_path, config, sub, json),
        HandoffSub::Run {
            next,
            installation,
            workspace,
            kanban_task,
            timeout_seconds,
            heartbeat_interval_seconds,
            via,
            rex_split,
            rex_host,
            rex_session,
            rex_tab,
            primary_url,
            token_file,
            apply_patch,
            installation_alias,
            handoff_id,
        } => {
            let (installation, handoff_id) = resolve_run_target(
                installation.as_deref(),
                installation_alias.as_deref(),
                handoff_id.as_deref(),
            )?;
            run_handoff_worker(cmd::worker_lane::WorkerLaneRequest {
                store_path: store_path.to_path_buf(),
                config,
                installation,
                handoff_id,
                next,
                workspace,
                kanban_task,
                timeout_seconds,
                heartbeat_interval_seconds,
                via,
                rex_host,
                rex_split,
                rex_session,
                rex_tab,
                primary_url,
                token_file,
                apply_patch,
            })
        }
        sub => {
            if let Some(output) = try_remote_handoff_action(&config, &sub, json) {
                return output;
            }
            with_wiki(store_path, config, |wiki| {
                dispatch_handoff_store(&wiki, sub, json)
            })
        }
    }
}

fn try_remote_handoff_action(
    config: &Config,
    sub: &HandoffSub,
    json: bool,
) -> Option<Result<String, AideMemoError>> {
    let is_write = matches!(
        sub,
        HandoffSub::Heartbeat { .. }
            | HandoffSub::Accept { .. }
            | HandoffSub::Complete { .. }
            | HandoffSub::Return { .. }
    );
    let primary_url = if is_write {
        match cmd::rex::cluster::session_primary(config, false) {
            Ok(url) => url?,
            Err(err) => return Some(Err(err)),
        }
    } else {
        cmd::rex::active_primary_endpoint(config)?
    };
    let explicit_source = |s: &Option<String>| {
        clean_value(s.as_deref())
            .or_else(|| env_value("AIDEMEMO_SOURCE_ID"))
            .filter(|v| !(v == "*" || v.eq_ignore_ascii_case("global")))
    };
    let args = match sub {
        HandoffSub::Inbox {
            actor_id,
            source_id,
            include_completed,
            limit,
        } => {
            let actor = match require_actor(actor_id.as_deref(), "reading the inbox") {
                Ok(a) => a,
                Err(e) => return Some(Err(e)),
            };
            let mut val = serde_json::json!({
                "action": "list",
                "actor_id": actor,
                "include_completed": *include_completed,
                "limit": limit.unwrap_or(20),
            });
            if let Some(src) = explicit_source(source_id) {
                val["source_id"] = serde_json::Value::String(src);
            }
            val
        }
        HandoffSub::Outbox {
            actor_id,
            source_id,
            include_completed,
            pending_only,
            limit,
        } => {
            let actor = match require_actor(actor_id.as_deref(), "reading the outbox") {
                Ok(a) => a,
                Err(e) => return Some(Err(e)),
            };
            let mut val = serde_json::json!({
                "action": "outbox",
                "actor_id": actor,
                "include_completed": *include_completed || !*pending_only,
                "limit": limit.unwrap_or(20),
            });
            if let Some(src) = explicit_source(source_id) {
                val["source_id"] = serde_json::Value::String(src);
            }
            val
        }
        HandoffSub::Board {
            actor_id,
            source_id,
            stale_after,
            include_completed,
            limit,
        } => {
            let mut val = serde_json::json!({
                "action": "board",
                "stale_after": stale_after,
                "include_completed": *include_completed,
                "limit": limit.unwrap_or(50),
            });
            if let Some(a) = cmd::handoff::actor_id(actor_id.as_deref()) {
                val["actor_id"] = serde_json::Value::String(a);
            }
            if let Some(src) = explicit_source(source_id) {
                val["source_id"] = serde_json::Value::String(src);
            }
            val
        }
        HandoffSub::Show { handoff_id } => {
            serde_json::json!({ "action": "show", "handoff_id": handoff_id })
        }
        HandoffSub::Heartbeat {
            actor_id,
            handoff_id,
        } => {
            let actor = match require_actor(actor_id.as_deref(), "sending a heartbeat") {
                Ok(a) => a,
                Err(e) => return Some(Err(e)),
            };
            serde_json::json!({ "action": "heartbeat", "handoff_id": handoff_id, "actor_id": actor })
        }
        HandoffSub::Status {
            actor_id,
            handoff_id,
        } => {
            let actor = match require_actor(actor_id.as_deref(), "reading handoff status") {
                Ok(a) => a,
                Err(e) => return Some(Err(e)),
            };
            serde_json::json!({ "action": "status", "handoff_id": handoff_id, "actor_id": actor })
        }
        HandoffSub::Accept {
            actor_id,
            handoff_id,
        } => {
            let actor = match require_actor(actor_id.as_deref(), "accepting a handoff") {
                Ok(a) => a,
                Err(e) => return Some(Err(e)),
            };
            serde_json::json!({ "action": "accept", "handoff_id": handoff_id, "actor_id": actor })
        }
        HandoffSub::Complete {
            actor_id,
            handoff_id,
        } => {
            let actor = match require_actor(actor_id.as_deref(), "completing a handoff") {
                Ok(a) => a,
                Err(e) => return Some(Err(e)),
            };
            serde_json::json!({ "action": "complete", "handoff_id": handoff_id, "actor_id": actor })
        }
        HandoffSub::Return {
            actor_id,
            outcome,
            result_fact_id,
            handoff_id,
        } => {
            let actor = match require_actor(actor_id.as_deref(), "returning a handoff") {
                Ok(a) => a,
                Err(e) => return Some(Err(e)),
            };
            serde_json::json!({
                "action": "return",
                "handoff_id": handoff_id,
                "actor_id": actor,
                "outcome": outcome,
                "result_fact_id": result_fact_id,
            })
        }
        HandoffSub::Send { .. } | HandoffSub::Run { .. } => return None,
    };
    let _ = json;
    match crate::call_primary_tool(&primary_url, "aidememo_handoff_inbox", args) {
        Ok(out) => Some(Ok(out)),
        Err(err) => {
            if is_write || matches!(err, AideMemoError::InvalidInput(_)) {
                return Some(Err(err));
            }
            tracing::warn!(primary = %primary_url, error = %err, "Primary handoff proxy failed; falling back to local store");
            None
        }
    }
}

fn dispatch_handoff_store(
    wiki: &AideMemo,
    sub: HandoffSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let resolve_list_source = |explicit: Option<String>| -> Option<String> {
        if let Some(val) = clean_value(explicit.as_deref()) {
            return (!(val == "*" || val.eq_ignore_ascii_case("global"))).then_some(val);
        }
        env_value("AIDEMEMO_SOURCE_ID")
            .filter(|val| !(val == "*" || val.eq_ignore_ascii_case("global")))
    };
    match sub {
        HandoffSub::Inbox {
            actor_id,
            source_id,
            include_completed,
            limit,
        } => handoff_list(
            wiki,
            actor_id,
            resolve_list_source(source_id),
            include_completed,
            limit,
            false,
            json,
        ),
        HandoffSub::Outbox {
            actor_id,
            source_id,
            include_completed,
            pending_only,
            limit,
        } => handoff_list(
            wiki,
            actor_id,
            resolve_list_source(source_id),
            include_completed || !pending_only,
            limit,
            true,
            json,
        ),
        HandoffSub::Board {
            actor_id,
            source_id,
            stale_after,
            include_completed,
            limit,
        } => handoff_board(
            wiki,
            actor_id,
            resolve_list_source(source_id),
            &stale_after,
            include_completed,
            limit,
            json,
        ),
        HandoffSub::Show { .. }
        | HandoffSub::Heartbeat { .. }
        | HandoffSub::Status { .. }
        | HandoffSub::Accept { .. }
        | HandoffSub::Complete { .. }
        | HandoffSub::Return { .. } => dispatch_handoff_id_action(wiki, sub, json),
        HandoffSub::Send { .. } | HandoffSub::Run { .. } => {
            unreachable!("send/run handled before opening the store")
        }
    }
}

fn dispatch_handoff_id_action(
    wiki: &AideMemo,
    sub: HandoffSub,
    json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        HandoffSub::Show { handoff_id } => {
            let record = cmd::handoff::get(wiki, &handoff_id)?;
            if json {
                return to_json(&record, "handoff show (json)");
            }
            Ok(format_handoff_summary(&record))
        }
        HandoffSub::Heartbeat {
            actor_id,
            handoff_id,
        } => {
            let actor_id = require_actor(actor_id.as_deref(), "sending a heartbeat")?;
            let record = cmd::handoff::heartbeat(wiki, &handoff_id, &actor_id)?;
            if json {
                return to_json(&record, "handoff heartbeat (json)");
            }
            Ok(format!(
                "Heartbeat {} count={} at={}",
                record.handoff_id,
                record.heartbeat_count,
                record.last_heartbeat_at.unwrap_or_default()
            ))
        }
        HandoffSub::Status {
            actor_id,
            handoff_id,
        } => {
            let actor_id = require_actor(actor_id.as_deref(), "reading handoff status")?;
            let record = cmd::handoff::status(wiki, &handoff_id, &actor_id)?;
            if json {
                return to_json(&record, "handoff status (json)");
            }
            Ok(format_handoff_summary(&record))
        }
        HandoffSub::Accept {
            actor_id,
            handoff_id,
        } => handoff_accept(wiki, actor_id, &handoff_id, json),
        HandoffSub::Complete {
            actor_id,
            handoff_id,
        } => {
            let actor_id = require_actor(actor_id.as_deref(), "completing a handoff")?;
            let record = cmd::handoff::transition(
                wiki,
                &handoff_id,
                &actor_id,
                cmd::handoff::HandoffTransition::Complete,
            )?;
            if json {
                return to_json(&record, "handoff complete (json)");
            }
            Ok(format!(
                "Completed handoff {} for session {} as {}",
                record.handoff_id, record.session_id, actor_id
            ))
        }
        HandoffSub::Return {
            actor_id,
            outcome,
            result_fact_id,
            handoff_id,
        } => handoff_return(wiki, actor_id, &outcome, &result_fact_id, &handoff_id, json),
        _ => unreachable!(),
    }
}

fn handoff_accept(
    wiki: &AideMemo,
    actor_id: Option<String>,
    handoff_id: &str,
    json: bool,
) -> Result<String, AideMemoError> {
    let actor_id = require_actor(actor_id.as_deref(), "accepting a handoff")?;
    let record = cmd::handoff::transition(
        wiki,
        handoff_id,
        &actor_id,
        cmd::handoff::HandoffTransition::Accept,
    )?;
    let (payload, body, resume) = handoff_assignment_packet(wiki, &record)?;
    if json {
        return to_json(&payload, "handoff accept (json)");
    }
    Ok(format!(
        "# Accepted assignment `{}`\n\n{}\nResume: {}",
        record.handoff_id, body, resume
    ))
}

fn handoff_return(
    wiki: &AideMemo,
    actor_id: Option<String>,
    outcome: &str,
    result_fact_id: &str,
    handoff_id: &str,
    json: bool,
) -> Result<String, AideMemoError> {
    let actor_id = require_actor(actor_id.as_deref(), "returning a handoff")?;
    let r = cmd::handoff::return_result(wiki, handoff_id, &actor_id, result_fact_id, outcome)?;
    if json {
        return to_json(&r, "handoff return (json)");
    }
    Ok(format!(
        "Returned handoff {} outcome={} status={} result={}",
        r.handoff_id,
        r.outcome.as_deref().unwrap_or("-"),
        r.status.as_str(),
        r.result_fact_id.as_deref().unwrap_or("-")
    ))
}

fn require_actor(explicit: Option<&str>, action: &str) -> Result<String, AideMemoError> {
    cmd::handoff::actor_id(explicit).ok_or_else(|| {
        AideMemoError::InvalidInput(format!(
            "pass --actor-id or set AIDEMEMO_ACTOR_ID before {action}"
        ))
    })
}

fn handoff_list(
    wiki: &AideMemo,
    actor_id: Option<String>,
    source_id: Option<String>,
    include_completed: bool,
    limit: Option<usize>,
    is_outbox: bool,
    json: bool,
) -> Result<String, AideMemoError> {
    let ctx = if is_outbox {
        "reading the outbox"
    } else {
        "reading the inbox"
    };
    let actor_id = require_actor(actor_id.as_deref(), ctx)?;
    let limit = limit.unwrap_or(20);
    let records = if is_outbox {
        cmd::handoff::outbox(
            wiki,
            &actor_id,
            source_id.as_deref(),
            include_completed,
            limit,
        )?
    } else {
        cmd::handoff::inbox(
            wiki,
            &actor_id,
            source_id.as_deref(),
            include_completed,
            limit,
        )?
    };
    if json {
        let label = if is_outbox {
            "handoff outbox (json)"
        } else {
            "handoff inbox (json)"
        };
        return to_json(
            &serde_json::json!({"actor_id": actor_id, "source_id": source_id, "assignments": records}),
            label,
        );
    }
    if records.is_empty() {
        return Ok(if is_outbox {
            format!("(no sent handoff assignments for {actor_id})")
        } else {
            format!("(no handoff assignments for {actor_id})")
        });
    }
    let mut out = if is_outbox {
        format!(
            "{} sent handoff assignment(s) for {}:\n",
            records.len(),
            actor_id
        )
    } else {
        format!(
            "{} handoff assignment(s) for {}:\n",
            records.len(),
            actor_id
        )
    };
    for r in records {
        if is_outbox {
            out.push_str(&format!(
                "  {} [{}] session={} to={} outcome={} result={}\n",
                r.handoff_id,
                r.status.as_str(),
                r.session_id,
                r.to_actor,
                r.outcome.as_deref().unwrap_or("-"),
                r.result_fact_id.as_deref().unwrap_or("-")
            ));
        } else {
            out.push_str(&format!(
                "  {} [{}] session={} from={} focus={}\n",
                r.handoff_id,
                r.status.as_str(),
                r.session_id,
                r.from_actor,
                r.focus.as_deref().unwrap_or("-")
            ));
        }
    }
    Ok(out.trim_end().to_string())
}

fn handoff_board(
    wiki: &AideMemo,
    actor_id: Option<String>,
    source_id: Option<String>,
    stale_after: &str,
    include_completed: bool,
    limit: Option<usize>,
    json: bool,
) -> Result<String, AideMemoError> {
    let report = cmd::handoff::board(
        wiki,
        actor_id.as_deref(),
        source_id.as_deref(),
        None,
        parse_duration_to_ms(stale_after)?,
        include_completed,
        limit.unwrap_or(50),
    )?;
    if json {
        return to_json(&report, "handoff board (json)");
    }
    if report.assignments.is_empty() {
        return Ok("(no handoff assignments)".into());
    }
    let mut out = format!(
        "Handoff board: ready={} in_progress={} attention={} returned={}\n",
        report.lanes.ready, report.lanes.in_progress, report.lanes.attention, report.lanes.returned
    );
    for item in report.assignments {
        out.push_str(&format!(
            "  {} [{}] {} -> {} next={} owner={}\n",
            item.assignment.handoff_id,
            item.lane,
            item.assignment.from_actor,
            item.assignment.to_actor,
            item.next_action,
            item.lifecycle_owner
        ));
    }
    Ok(out.trim_end().to_string())
}

fn format_handoff_summary(r: &cmd::handoff::HandoffAssignment) -> String {
    format!(
        "Handoff {} [{}] {} -> {} session={} outcome={} result={}",
        r.handoff_id,
        r.status.as_str(),
        r.from_actor,
        r.to_actor,
        r.session_id,
        r.outcome.as_deref().unwrap_or("-"),
        r.result_fact_id.as_deref().unwrap_or("-")
    )
}

fn resolve_run_target(
    installation: Option<&str>,
    installation_alias: Option<&str>,
    handoff_id: Option<&str>,
) -> Result<(String, Option<String>), AideMemoError> {
    match (installation, installation_alias, handoff_id) {
        (Some(inst), None, id) => Ok((inst.to_string(), id.map(str::to_string))),
        // Preserve `--installation ALIAS HANDOFF_ID`: first positional parses as alias slot.
        (Some(inst), Some(legacy_id), None) => Ok((inst.to_string(), Some(legacy_id.to_string()))),
        (None, Some(inst), id) => Ok((inst.to_string(), id.map(str::to_string))),
        (None, None, _) => Err(AideMemoError::InvalidInput(
            "pass an agent alias, e.g. `aidememo handoff run codex-two`".into(),
        )),
        (Some(_), Some(_), Some(_)) => Err(AideMemoError::InvalidInput(
            "do not combine --installation with the positional agent alias".into(),
        )),
    }
}

struct SendDispatchArgs<'a> {
    primary_url: &'a str,
    idempotency_key: Option<&'a str>,
    installation: &'a str,
    to_agent: &'a str,
    from_actor: &'a str,
    session: Option<&'a str>,
    source_id: Option<&'a str>,
    focus: Option<&'a str>,
    done_when: Option<&'a str>,
    upstream_system: Option<&'a str>,
    upstream_task_id: Option<&'a str>,
    upstream_board_id: Option<&'a str>,
    auto_session: bool,
    rex_host: Option<&'a str>,
    rex_session: Option<&'a str>,
    rex_tab: Option<&'a str>,
    workspace_hint: Option<&'a str>,
    git_base_commit: Option<&'a str>,
    git_patch: Option<&'a str>,
}

fn dispatch_send_via_primary(
    args: &SendDispatchArgs<'_>,
) -> Result<cmd::handoff::HandoffAssignment, AideMemoError> {
    let primary_url = args.primary_url;
    let mut mcp_args = serde_json::json!({
        "dispatch": true,
        "from_actor": args.from_actor,
        "to_actor": args.installation.trim(),
        "to_agent": args.to_agent,
        "with_patch": false,
    });
    if args.auto_session {
        mcp_args["auto_session"] = serde_json::Value::Bool(true);
    }
    for (key, val) in [
        ("idempotency_key", args.idempotency_key),
        ("session", args.session),
        ("source_id", args.source_id),
        ("focus", args.focus),
        ("done_when", args.done_when),
        ("upstream_system", args.upstream_system),
        ("upstream_task_id", args.upstream_task_id),
        ("upstream_board_id", args.upstream_board_id),
        ("rex_host", args.rex_host),
        ("rex_session", args.rex_session),
        ("rex_tab", args.rex_tab),
        ("workspace", args.workspace_hint),
        ("git_base_commit", args.git_base_commit),
        ("git_patch", args.git_patch),
    ] {
        if let Some(v) = val {
            mcp_args[key] = serde_json::Value::String(v.to_string());
        }
    }
    let raw = crate::call_primary_tool(primary_url, "aidememo_handoff", mcp_args)?;
    let parsed: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(err) => {
            return Err(AideMemoError::Internal(format!(
                "remote primary handoff send returned unparseable payload (not re-executed locally): {err}"
            )));
        }
    };
    let replayed = parsed["replayed"] == true;
    let Some(hid) = parsed
        .get("handoff_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    else {
        return Err(AideMemoError::Internal(format!(
            "remote primary handoff send response missing handoff_id (not re-executed locally): {parsed}"
        )));
    };
    match crate::call_primary_tool(
        primary_url,
        "aidememo_handoff_inbox",
        serde_json::json!({ "action": "show", "handoff_id": hid }),
    ) {
        Ok(show_raw) => {
            if let Ok(show_val) = serde_json::from_str::<serde_json::Value>(&show_raw)
                && let Ok(mut assignment) = serde_json::from_value::<cmd::handoff::HandoffAssignment>(
                    show_val.get("assignment").cloned().unwrap_or_default(),
                )
                && assignment.handoff_id == hid
            {
                assignment.replayed = replayed;
                return Ok(assignment);
            }
            tracing::warn!(
                primary = %primary_url,
                handoff_id = hid,
                "Primary handoff show parse failed after confirmed send; preserving remote handoff_id"
            );
        }
        Err(err) => {
            tracing::warn!(
                primary = %primary_url,
                handoff_id = hid,
                error = %err,
                "Primary handoff show failed after confirmed send; preserving remote handoff_id"
            );
        }
    }
    let status = match parsed.get("status").and_then(|v| v.as_str()) {
        Some("accepted") => cmd::handoff::HandoffStatus::Accepted,
        Some("completed") => cmd::handoff::HandoffStatus::Completed,
        _ => cmd::handoff::HandoffStatus::Pending,
    };
    let opt_str = |key: &str, fallback: Option<&str>| -> Option<String> {
        parsed
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| fallback.map(str::to_string))
    };
    Ok(cmd::handoff::HandoffAssignment {
        handoff_id: hid.to_string(),
        request: None,
        replayed,
        session_id: opt_str("session_id", args.session).unwrap_or_default(),
        source_id: opt_str("source_id", args.source_id),
        from_actor: opt_str("from_actor", Some(args.from_actor)).unwrap_or_default(),
        to_actor: opt_str("to_actor", Some(args.installation.trim())).unwrap_or_default(),
        from_agent: opt_str("from_agent", None),
        from_profile: opt_str("from_profile", None),
        to_agent: opt_str("to_agent", Some(args.to_agent)),
        to_profile: opt_str("to_profile", None),
        focus: opt_str("focus", args.focus),
        done_when: opt_str("done_when", args.done_when),
        status,
        revision: 0,
        claim_id: None,
        attempt_count: 0,
        created_at: aidememo_core::time::current_epoch_ms(),
        accepted_at: None,
        completed_at: None,
        result_fact_id: None,
        outcome: None,
        returned_at: None,
        last_heartbeat_at: None,
        heartbeat_count: 0,
        upstream_system: opt_str("upstream_system", args.upstream_system),
        upstream_task_id: opt_str("upstream_task_id", args.upstream_task_id),
        upstream_board_id: opt_str("upstream_board_id", args.upstream_board_id),
        target_host: opt_str("target_host", args.rex_host),
        target_rex_session: opt_str("target_rex_session", args.rex_session),
        target_rex_tab: opt_str("target_rex_tab", args.rex_tab),
        workspace_hint: opt_str("workspace_hint", args.workspace_hint),
        git_base_commit: opt_str("git_base_commit", args.git_base_commit),
        git_patch: args.git_patch.map(str::to_string),
    })
}

fn resolve_send_host(raw: Option<&str>) -> Result<Option<String>, AideMemoError> {
    match raw {
        Some(h) if h.eq_ignore_ascii_case("auto") => {
            let sel = cmd::rex::select_best_rex_host(true)?;
            Ok((!sel.is_local).then_some(sel.host))
        }
        Some(h) if h.eq_ignore_ascii_case("local") => Ok(None),
        other => Ok(other.map(str::to_string)),
    }
}

fn send_handoff(
    store_path: &Path,
    config: Config,
    sub: HandoffSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let HandoffSub::Send {
        from_actor,
        source_id,
        focus,
        done_when,
        kanban_task,
        kanban_board,
        upstream_system,
        upstream_task_id,
        upstream_board_id,
        allow_unregistered,
        auto_session,
        idempotency_key,
        require_primary,
        rex_wake,
        rex_block,
        rex_host,
        rex_session,
        rex_tab,
        rex_spawn,
        workspace,
        with_patch,
        installation,
        session,
    } = sub
    else {
        unreachable!()
    };
    let profile = match config.installations.get(&installation).cloned() {
        Some(p) => Some(p),
        None if allow_unregistered => {
            if clean_value(rex_spawn.as_deref()).is_some() {
                return Err(AideMemoError::InvalidInput(
                    "--rex-spawn requires a registered agent installation; omit --rex-spawn when using --allow-unregistered".into(),
                ));
            }
            None
        }
        None => {
            return Err(AideMemoError::InvalidInput(format!(
                "agent {:?} is not connected; add it with `aidememo agent add {} --type codex`",
                installation, installation
            )));
        }
    };
    let to_agent = profile
        .as_ref()
        .map(|p| p.agent.clone())
        .unwrap_or_else(|| "manual".to_string());
    let from_actor = cmd::handoff::actor_id(from_actor.as_deref()).ok_or_else(|| {
        AideMemoError::InvalidInput(
            "set AIDEMEMO_ACTOR_ID or pass --from with the sending account alias".into(),
        )
    })?;
    let rex_fallback = cmd::rex::resolve_rex_session_fallback(store_path);
    let session_override = session.or_else(|| {
        env_value("AIDEMEMO_SESSION_ID")
            .or_else(|| rex_fallback.as_ref().map(|b| b.aidememo_session_id.clone()))
    });
    let explicit_or_env =
        clean_value(source_id.as_deref()).or_else(|| env_value("AIDEMEMO_SOURCE_ID"));
    let resolved_source_id = if explicit_or_env
        .as_deref()
        .is_some_and(|v| v == "*" || v.eq_ignore_ascii_case("global"))
    {
        None
    } else {
        explicit_or_env
            .or_else(|| profile.as_ref().and_then(|p| p.source_id.clone()))
            .or_else(|| resolve_cli_source_id(None, true, store_path, &config))
            .or_else(|| rex_fallback.and_then(|b| b.source_id))
    };

    let raw_host = clean_value(rex_host.as_deref())
        .or_else(|| profile.as_ref().and_then(|p| p.rex_host.clone()));
    let resolved_host = resolve_send_host(raw_host.as_deref())?;
    let resolved_rex_session = clean_value(rex_session.as_deref())
        .or_else(|| profile.as_ref().and_then(|p| p.rex_session.clone()));
    let resolved_rex_tab = clean_value(rex_tab.as_deref())
        .or_else(|| profile.as_ref().and_then(|p| p.rex_tab.clone()));
    let workspace_hint = workspace
        .as_ref()
        .map(|p| p.display().to_string())
        .or_else(|| profile.as_ref().and_then(|p| p.workspace.clone()));
    let (git_base_commit, git_patch) = if with_patch {
        let patch_ws = workspace
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| ".".into()));
        let (base, patch) = cmd::worker_lane::capture_git_patch(&patch_ws)?;
        (Some(base), patch)
    } else {
        (None, None)
    };
    let (up_system, up_task, up_board) = cmd::handoff::resolve_upstream(
        upstream_system.as_deref(),
        upstream_task_id.as_deref(),
        upstream_board_id.as_deref(),
        kanban_task.as_deref(),
        kanban_board.as_deref(),
    );
    let primary = cmd::rex::cluster::session_primary(&config, require_primary)?;
    let remote_assignment = primary.as_deref().map(|primary_url| {
        dispatch_send_via_primary(&SendDispatchArgs {
            primary_url,
            idempotency_key: idempotency_key.as_deref(),
            installation: &installation,
            to_agent: &to_agent,
            from_actor: &from_actor,
            session: session_override.as_deref(),
            source_id: resolved_source_id.as_deref(),
            focus: focus.as_deref(),
            done_when: done_when.as_deref(),
            upstream_system: up_system.as_deref(),
            upstream_task_id: up_task.as_deref(),
            upstream_board_id: up_board.as_deref(),
            auto_session,
            rex_host: resolved_host.as_deref(),
            rex_session: resolved_rex_session.as_deref(),
            rex_tab: resolved_rex_tab.as_deref(),
            workspace_hint: workspace_hint.as_deref(),
            git_base_commit: git_base_commit.as_deref(),
            git_patch: git_patch.as_deref(),
        })
    });

    let assignment = match remote_assignment {
        Some(Ok(remote)) => remote,
        Some(Err(err)) => {
            if !matches!(err, AideMemoError::InvalidInput(_)) {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({"ok":false, "status":"unknown", "idempotency_key":idempotency_key})
                    );
                }
                return Err(AideMemoError::Internal(format!(
                    "Primary handoff outcome unknown. Check outbox before retrying: {err}"
                )));
            }
            return Err(err);
        }
        None => {
            let wiki = AideMemo::open(store_path, config.clone())?;
            let outcome = execute_agent_handoff(
                &wiki,
                AgentHandoffRequest {
                    idempotency_key,
                    session: session_override,
                    limit: 40,
                    include_superseded: false,
                    source_id: resolved_source_id,
                    from_actor: Some(from_actor),
                    to_actor: Some(installation.trim().to_string()),
                    from_agent: None,
                    from_profile: None,
                    to_agent: Some(to_agent),
                    to_profile: None,
                    focus,
                    done_when,
                    upstream_system: up_system,
                    upstream_task_id: up_task,
                    upstream_board_id: up_board,
                    dispatch: true,
                    auto_session,
                    target_host: resolved_host.clone(),
                    target_rex_session: resolved_rex_session.clone(),
                    target_rex_tab: resolved_rex_tab.clone(),
                    workspace_hint: workspace_hint.clone(),
                    git_base_commit,
                    git_patch,
                    missing_from_actor_msg: "set AIDEMEMO_ACTOR_ID or pass --from with the sending account alias",
                    missing_to_actor_msg: "target agent alias required",
                },
            )?;
            outcome
                .assignment
                .expect("dispatch=true always produces assignment")
        }
    };
    let is_registered = profile.is_some();
    let wake_report = maybe_wake_rex(
        rex_wake && !assignment.replayed,
        rex_block.as_deref(),
        profile.as_ref().and_then(|p| p.rex_block.as_deref()),
        resolved_host.as_deref(),
        resolved_rex_session.as_deref(),
        resolved_rex_tab.as_deref(),
        &assignment,
    )?;
    if !assignment.replayed
        && let Some(spawn_mode) = clean_value(rex_spawn.as_deref())
    {
        cmd::worker_lane::run_worker_lane(cmd::worker_lane::WorkerLaneRequest {
            store_path: store_path.to_path_buf(),
            config,
            installation: installation.clone(),
            handoff_id: Some(assignment.handoff_id.clone()),
            next: false,
            workspace: workspace_hint.map(std::path::PathBuf::from),
            kanban_task: assignment.hermes_task(),
            via: Some(spawn_mode),
            rex_host: resolved_host,
            rex_session: resolved_rex_session,
            rex_tab: resolved_rex_tab,
            apply_patch: with_patch,
            ..Default::default()
        })?;
    }
    render_send_handoff(
        &assignment,
        wake_report.as_ref(),
        &installation,
        is_registered,
        json,
    )
}

fn maybe_wake_rex(
    rex_wake: bool,
    rex_block: Option<&str>,
    profile_block: Option<&str>,
    target_host: Option<&str>,
    target_session: Option<&str>,
    target_tab: Option<&str>,
    assignment: &cmd::handoff::HandoffAssignment,
) -> Result<Option<cmd::rex::WakeReport>, AideMemoError> {
    if !rex_wake {
        return Ok(None);
    }
    let explicit_block = clean_value(rex_block).or_else(|| profile_block.map(str::to_string));
    let target_block = cmd::rex::resolve_rex_target_block(
        target_host,
        target_session,
        target_tab,
        explicit_block.as_deref(),
    )
    .map_err(|_| {
        AideMemoError::InvalidInput(
            "--rex-wake requires --rex-block, --rex-tab, --rex-session, or rex_block on the target agent".into(),
        )
    })?;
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
    Ok(Some(cmd::rex::wake_handoff(
        &target_block,
        target_host,
        &msg,
    )?))
}

fn render_send_handoff(
    a: &cmd::handoff::HandoffAssignment,
    wake: Option<&cmd::rex::WakeReport>,
    installation: &str,
    registered: bool,
    json: bool,
) -> Result<String, AideMemoError> {
    if json {
        let mut value = serde_json::to_value(a).map_err(|source| AideMemoError::Serialize {
            context: "handoff send (json)".into(),
            source,
        })?;
        if let Some(wake) = wake
            && let Some(obj) = value.as_object_mut()
        {
            obj.insert(
                "rex_wake".into(),
                serde_json::to_value(wake).unwrap_or(serde_json::Value::Null),
            );
        }
        return to_json(&value, "handoff send (json)");
    }
    let next_cmd = if registered {
        format!("Run: aidememo handoff run {installation}")
    } else {
        format!(
            "Accept: AIDEMEMO_ACTOR_ID={} aidememo handoff accept {}",
            a.to_actor, a.handoff_id
        )
    };
    let mut out = format!(
        "Sent handoff {} to {} [{}]\nSession: {}\n{}\nShow: aidememo handoff show {}",
        a.handoff_id,
        a.to_actor,
        a.status.as_str(),
        a.session_id,
        next_cmd,
        a.handoff_id,
    );
    if let Some(w) = wake {
        out.push_str(&format!("\nWake: {} ({})", w.block_id, w.message));
    }
    Ok(out)
}

fn run_handoff_worker(
    request: cmd::worker_lane::WorkerLaneRequest,
) -> Result<String, AideMemoError> {
    let outcome = cmd::worker_lane::run_worker_lane(request)?;
    if outcome.exit_code != 0 {
        if !outcome.output.is_empty() {
            println!("{}", outcome.output);
        }
        exit(outcome.exit_code);
    }
    Ok(outcome.output)
}
