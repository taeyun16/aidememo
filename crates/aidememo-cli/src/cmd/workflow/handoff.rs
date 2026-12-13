//! Lightweight cross-agent assignment ledger.
//!
//! This is deliberately not a message queue: records point at an existing
//! tracked session and carry routing/acknowledgement metadata only. There are
//! no topics, offsets, consumer groups, delivery retries, or payload copies.

use aidememo_core::time::current_epoch_ms;
use aidememo_core::types::{EntityInput, EntityType, EntityUpdate};
use aidememo_core::{AideMemo, AideMemoError, Result};
use serde::{Deserialize, Serialize};

const HANDOFF_ENTITY_TYPE: &str = "handoff";
const HANDOFF_ENTITY_TAG: &str = "aidememo:handoff";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HandoffStatus {
    Pending,
    Accepted,
    Completed,
}

impl HandoffStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Completed => "completed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffAssignment {
    pub handoff_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<RequestFingerprint>,
    /// Set only on a send receipt, never on a persisted transition.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replayed: bool,
    pub session_id: String,
    pub source_id: Option<String>,
    pub from_actor: String,
    pub to_actor: String,
    pub from_agent: Option<String>,
    pub from_profile: Option<String>,
    pub to_agent: Option<String>,
    pub to_profile: Option<String>,
    pub focus: Option<String>,
    pub done_when: Option<String>,
    pub status: HandoffStatus,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub claim_id: Option<String>,
    #[serde(default)]
    pub attempt_count: u64,
    pub created_at: u64,
    pub accepted_at: Option<u64>,
    pub completed_at: Option<u64>,
    #[serde(default)]
    pub result_fact_id: Option<String>,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub returned_at: Option<u64>,
    #[serde(default)]
    pub last_heartbeat_at: Option<u64>,
    #[serde(default)]
    pub heartbeat_count: u64,
    #[serde(default)]
    pub upstream_system: Option<String>,
    #[serde(default)]
    pub upstream_task_id: Option<String>,
    #[serde(default)]
    pub upstream_board_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_rex_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_rex_tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_base_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_patch: Option<String>,
}

impl HandoffAssignment {
    pub fn hermes_task(&self) -> Option<String> {
        (self.upstream_system.as_deref() == Some("hermes_kanban"))
            .then(|| self.upstream_task_id.clone())
            .flatten()
    }
}

#[derive(Debug, Clone, Default)]
pub struct NewHandoffAssignment {
    pub request: Option<RequestFingerprint>,
    pub session_id: String,
    pub source_id: Option<String>,
    pub from_actor: String,
    pub to_actor: String,
    pub from_agent: Option<String>,
    pub from_profile: Option<String>,
    pub to_agent: Option<String>,
    pub to_profile: Option<String>,
    pub focus: Option<String>,
    pub done_when: Option<String>,
    pub upstream_system: Option<String>,
    pub upstream_task_id: Option<String>,
    pub upstream_board_id: Option<String>,
    pub target_host: Option<String>,
    pub target_rex_session: Option<String>,
    pub target_rex_tab: Option<String>,
    pub workspace_hint: Option<String>,
    pub git_base_commit: Option<String>,
    pub git_patch: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HandoffBoard {
    pub generated_at: u64,
    pub stale_after_ms: u64,
    pub lifecycle_owner: &'static str,
    pub lanes: HandoffBoardCounts,
    pub assignments: Vec<HandoffBoardItem>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HandoffBoardCounts {
    pub ready: usize,
    pub in_progress: usize,
    pub attention: usize,
    pub returned: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct HandoffBoardItem {
    pub assignment: HandoffAssignment,
    pub lane: &'static str,
    pub stale: bool,
    pub age_ms: u64,
    pub last_activity_at: u64,
    pub next_action: &'static str,
    pub lifecycle_owner: String,
}

#[derive(Debug, Clone, Copy)]
pub enum HandoffTransition {
    Accept,
    Complete,
}

pub fn resolve_upstream(
    system: Option<&str>,
    task: Option<&str>,
    board: Option<&str>,
    kanban_task: Option<&str>,
    kanban_board: Option<&str>,
) -> (Option<String>, Option<String>, Option<String>) {
    use crate::rex_tty::{clean_opt, env_nonempty};
    let system = clean_opt(system);
    let task = clean_opt(task);
    let board = clean_opt(board);
    if system.as_deref().is_some_and(|s| s != "hermes_kanban") {
        return (system, task, board);
    }
    let legacy_task = clean_opt(kanban_task).or_else(|| env_nonempty("HERMES_KANBAN_TASK"));
    let system = system
        .or_else(|| (task.is_none() && legacy_task.is_some()).then(|| "hermes_kanban".into()));
    (
        system,
        task.or(legacy_task),
        board
            .or_else(|| clean_opt(kanban_board))
            .or_else(|| env_nonempty("HERMES_KANBAN_BOARD")),
    )
}

pub fn actor_id(explicit: Option<&str>) -> Option<String> {
    explicit
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("AIDEMEMO_ACTOR_ID")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestFingerprint {
    key_hash: String,
    payload_hash: String,
}

impl RequestFingerprint {
    pub fn new(scope: impl Serialize, payload: impl Serialize) -> Result<Self> {
        fn digest(value: impl Serialize) -> Result<String> {
            use sha2::{Digest, Sha256};
            use std::fmt::Write;
            let bytes = serde_json::to_vec(&value).map_err(|source| AideMemoError::Serialize {
                context: "handoff request".into(),
                source,
            })?;
            let mut hex = String::with_capacity(64);
            for byte in Sha256::digest(bytes) {
                let _ = write!(hex, "{byte:02x}");
            }
            Ok(hex)
        }
        Ok(Self {
            key_hash: digest(scope)?,
            payload_hash: digest(payload)?,
        })
    }

    fn tag(&self) -> String {
        format!("handoff-request:{}", self.key_hash)
    }

    pub fn lookup(&self, wiki: &AideMemo) -> Result<Option<HandoffAssignment>> {
        let entities = wiki.entity_records_by_type_and_tags(
            &EntityType::parse(HANDOFF_ENTITY_TYPE),
            &[HANDOFF_ENTITY_TAG.to_string(), self.tag()],
        )?;
        let Some(entity) = entities.first() else {
            return Ok(None);
        };
        let mut record = parse_record(&entity.name, entity.source_page.as_deref())?;
        if entities.len() != 1 || record.request.as_ref() != Some(self) {
            return Err(AideMemoError::InvalidInput(
                "idempotency_key already used for a different handoff".into(),
            ));
        }
        record.replayed = true;
        Ok(Some(record))
    }
}

/// Serialize lookup, automatic session creation and dispatch across CLI and MCP processes.
/// The receipt is part of the assignment itself and survives restarts and CAS updates.
pub fn lock_dispatch(wiki: &AideMemo) -> Result<std::fs::File> {
    let path = crate::rex_tty::normalize_store_path(wiki.store_path())
        .with_added_extension("handoff.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| crate::cmd::internal_err("open handoff lock", e))?;
    file.lock()
        .map_err(|e| crate::cmd::internal_err("lock handoff dispatch", e))?;
    Ok(file)
}

pub fn dispatch(wiki: &AideMemo, input: NewHandoffAssignment) -> Result<HandoffAssignment> {
    validate_actor("from_actor", &input.from_actor)?;
    validate_actor("to_actor", &input.to_actor)?;
    let session = wiki.entity_get(input.session_id.trim())?;
    if session.entity_type.to_string() != "session" {
        return Err(AideMemoError::InvalidInput(format!(
            "{} is a {} entity, not a session",
            session.name, session.entity_type
        )));
    }

    let handoff_id = format!("handoff-{}", aidememo_core::ulid::Ulid::new());
    let record = HandoffAssignment {
        handoff_id: handoff_id.clone(),
        request: input.request,
        replayed: false,
        session_id: session.name,
        source_id: input.source_id,
        from_actor: input.from_actor,
        to_actor: input.to_actor,
        from_agent: input.from_agent,
        from_profile: input.from_profile,
        to_agent: input.to_agent,
        to_profile: input.to_profile,
        focus: input.focus,
        done_when: input.done_when,
        status: HandoffStatus::Pending,
        revision: 0,
        claim_id: None,
        attempt_count: 0,
        created_at: current_epoch_ms(),
        accepted_at: None,
        completed_at: None,
        result_fact_id: None,
        outcome: None,
        returned_at: None,
        last_heartbeat_at: None,
        heartbeat_count: 0,
        upstream_system: input.upstream_system,
        upstream_task_id: input.upstream_task_id,
        upstream_board_id: input.upstream_board_id,
        target_host: input.target_host,
        target_rex_session: input.target_rex_session,
        target_rex_tab: input.target_rex_tab,
        workspace_hint: input.workspace_hint,
        git_base_commit: input.git_base_commit,
        git_patch: input.git_patch,
    };
    let source_page = serialize_record(&record)?;
    wiki.entity_add(EntityInput {
        name: handoff_id,
        entity_type: Some(EntityType::parse(HANDOFF_ENTITY_TYPE)),
        tags: Some(record_tags(&record)),
        source_page: Some(source_page),
        ..Default::default()
    })?;
    Ok(record)
}

pub fn inbox(
    wiki: &AideMemo,
    actor: &str,
    source_id: Option<&str>,
    include_completed: bool,
    limit: usize,
) -> Result<Vec<HandoffAssignment>> {
    assignments_for_actor(wiki, actor, source_id, include_completed, limit, false)
}

pub fn outbox(
    wiki: &AideMemo,
    actor: &str,
    source_id: Option<&str>,
    include_completed: bool,
    limit: usize,
) -> Result<Vec<HandoffAssignment>> {
    assignments_for_actor(wiki, actor, source_id, include_completed, limit, true)
}

fn assignments_for_actor(
    wiki: &AideMemo,
    actor: &str,
    source_id: Option<&str>,
    include_completed: bool,
    limit: usize,
    sent: bool,
) -> Result<Vec<HandoffAssignment>> {
    validate_actor("actor_id", actor)?;
    let route = if sent { "from_actor" } else { "to_actor" };
    let mut required_tags = vec![HANDOFF_ENTITY_TAG.to_string(), format!("{route}:{actor}")];
    if let Some(source_id) = source_id
        && !source_id.contains(aidememo_core::types::LINKED_SOURCE_DELIM)
    {
        required_tags.push(format!("source_id:{source_id}"));
    }
    let entities = wiki
        .entity_records_by_type_and_tags(&EntityType::parse(HANDOFF_ENTITY_TYPE), &required_tags)?;
    let mut records = filter_handoff_records(entities, source_id, include_completed, |r| {
        (if sent { &r.from_actor } else { &r.to_actor }) == actor
    })?;
    records.sort_by_key(|record| std::cmp::Reverse(record.created_at));
    records.truncate(limit);
    Ok(records)
}

fn filter_handoff_records(
    entities: Vec<aidememo_core::EntityRecord>,
    source_id: Option<&str>,
    include_completed: bool,
    extra_pred: impl Fn(&HandoffAssignment) -> bool,
) -> Result<Vec<HandoffAssignment>> {
    let mut records = Vec::new();
    for entity in entities {
        if !entity.tags.iter().any(|tag| tag == HANDOFF_ENTITY_TAG) {
            continue;
        }
        let record = parse_record(&entity.name, entity.source_page.as_deref())?;
        if !extra_pred(&record)
            || !aidememo_core::types::source_scope_matches(record.source_id.as_deref(), source_id)
            || (!include_completed && record.status == HandoffStatus::Completed)
        {
            continue;
        }
        records.push(record);
    }
    Ok(records)
}

pub fn status(wiki: &AideMemo, handoff_id: &str, actor: &str) -> Result<HandoffAssignment> {
    validate_actor("actor_id", actor)?;
    let record = get(wiki, handoff_id)?;
    if record.from_actor != actor && record.to_actor != actor {
        return Err(AideMemoError::InvalidInput(format!(
            "handoff {} is not routed through actor {}",
            record.handoff_id, actor
        )));
    }
    Ok(record)
}

pub fn return_result(
    wiki: &AideMemo,
    handoff_id: &str,
    actor: &str,
    result_fact_id: &str,
    outcome: &str,
) -> Result<HandoffAssignment> {
    return_result_claimed(wiki, handoff_id, actor, result_fact_id, outcome, None)
}

pub fn return_result_claimed(
    wiki: &AideMemo,
    handoff_id: &str,
    actor: &str,
    result_fact_id: &str,
    outcome: &str,
    expected_claim_id: Option<&str>,
) -> Result<HandoffAssignment> {
    validate_actor("actor_id", actor)?;
    let outcome = outcome.trim().to_ascii_lowercase();
    if !matches!(outcome.as_str(), "succeeded" | "failed") {
        return Err(AideMemoError::InvalidInput(
            "outcome must be succeeded or failed".into(),
        ));
    }

    let (mut record, expected_updated_at) = get_assigned_versioned(wiki, handoff_id, actor)?;
    if record.status == HandoffStatus::Pending {
        return Err(AideMemoError::InvalidInput(format!(
            "accept handoff {} before returning a result",
            record.handoff_id
        )));
    }
    let expected_claim = expected_claim_id
        .map(str::trim)
        .filter(|claim| !claim.is_empty());
    if record.status == HandoffStatus::Completed {
        let claim_matches =
            expected_claim.is_none_or(|claim| record.claim_id.as_deref() == Some(claim));
        if claim_matches
            && record.result_fact_id.as_deref() == Some(result_fact_id.trim())
            && record.outcome.as_deref() == Some(outcome.as_str())
        {
            return Ok(record);
        }
        return Err(AideMemoError::InvalidInput(format!(
            "handoff {} is already completed with a different result",
            record.handoff_id
        )));
    }
    if let Some(claim) = expected_claim
        && record.claim_id.as_deref() != Some(claim)
    {
        return Err(AideMemoError::InvalidInput(format!(
            "handoff {} claim {claim} is no longer active",
            record.handoff_id
        )));
    }

    let fact_id = result_fact_id
        .trim()
        .parse::<aidememo_core::ulid::Ulid>()
        .map(aidememo_core::FactId)
        .map_err(|_| AideMemoError::InvalidInput("result_fact_id must be a valid ULID".into()))?;
    let fact = wiki.fact_get(&fact_id)?;
    let session = wiki.entity_get(&record.session_id)?;
    if !fact.entity_ids.contains(&session.id) {
        return Err(AideMemoError::InvalidInput(format!(
            "result fact {fact_id} must be attached to handoff session {}",
            record.session_id
        )));
    }
    if fact.source_id.as_deref() != record.source_id.as_deref() {
        return Err(AideMemoError::InvalidInput(format!(
            "result fact {fact_id} must use the handoff source_id"
        )));
    }
    if fact.actor_id.as_deref() != Some(actor) {
        return Err(AideMemoError::InvalidInput(format!(
            "result fact {fact_id} must be written by receiving actor {actor}"
        )));
    }

    let now = current_epoch_ms();
    record.result_fact_id = Some(result_fact_id.trim().to_string());
    record.outcome = Some(outcome.clone());
    record.returned_at = Some(now);
    if outcome == "succeeded" {
        record.status = HandoffStatus::Completed;
        record.completed_at = Some(now);
    }
    record.revision = record.revision.saturating_add(1);
    persist_record(wiki, &record, expected_updated_at)?;
    Ok(record)
}

pub fn get(wiki: &AideMemo, handoff_id: &str) -> Result<HandoffAssignment> {
    get_versioned(wiki, handoff_id).map(|(record, _)| record)
}

fn get_assigned_versioned(
    wiki: &AideMemo,
    handoff_id: &str,
    actor: &str,
) -> Result<(HandoffAssignment, u64)> {
    let (record, expected_updated_at) = get_versioned(wiki, handoff_id)?;
    if record.to_actor != actor {
        return Err(AideMemoError::InvalidInput(format!(
            "handoff {} is assigned to {}, not {}",
            record.handoff_id, record.to_actor, actor
        )));
    }
    Ok((record, expected_updated_at))
}

fn get_versioned(wiki: &AideMemo, handoff_id: &str) -> Result<(HandoffAssignment, u64)> {
    let entity = wiki.entity_get(handoff_id.trim())?;
    if entity.entity_type.to_string() != HANDOFF_ENTITY_TYPE {
        return Err(AideMemoError::InvalidInput(format!(
            "{} is a {} entity, not a handoff",
            entity.name, entity.entity_type
        )));
    }
    let record = parse_record(&entity.name, entity.source_page.as_deref())?;
    Ok((record, entity.updated_at))
}

pub fn heartbeat(wiki: &AideMemo, handoff_id: &str, actor: &str) -> Result<HandoffAssignment> {
    heartbeat_claimed(wiki, handoff_id, actor, None)
}

pub fn heartbeat_claimed(
    wiki: &AideMemo,
    handoff_id: &str,
    actor: &str,
    expected_claim_id: Option<&str>,
) -> Result<HandoffAssignment> {
    validate_actor("actor_id", actor)?;
    let (mut record, expected_updated_at) = get_assigned_versioned(wiki, handoff_id, actor)?;
    if record.status != HandoffStatus::Accepted {
        return Err(AideMemoError::InvalidInput(format!(
            "handoff {} must be accepted before sending a heartbeat",
            record.handoff_id
        )));
    }
    if record.outcome.is_some() {
        return Err(AideMemoError::InvalidInput(format!(
            "handoff {} already recorded an outcome; re-accept before heartbeating",
            record.handoff_id
        )));
    }
    if let Some(claim) = expected_claim_id
        .map(str::trim)
        .filter(|claim| !claim.is_empty())
        && record.claim_id.as_deref() != Some(claim)
    {
        return Err(AideMemoError::InvalidInput(format!(
            "handoff {} claim {claim} is no longer active",
            record.handoff_id
        )));
    }
    record.last_heartbeat_at = Some(current_epoch_ms());
    record.heartbeat_count = record.heartbeat_count.saturating_add(1);
    record.revision = record.revision.saturating_add(1);
    persist_record(wiki, &record, expected_updated_at)?;
    Ok(record)
}

pub fn board(
    wiki: &AideMemo,
    actor: Option<&str>,
    source_id: Option<&str>,
    upstream_system: Option<&str>,
    stale_after_ms: u64,
    include_completed: bool,
    limit: usize,
) -> Result<HandoffBoard> {
    if stale_after_ms == 0 {
        return Err(AideMemoError::InvalidInput(
            "stale_after must be greater than zero".into(),
        ));
    }
    if let Some(actor) = actor {
        validate_actor("actor_id", actor)?;
    }
    let generated_at = current_epoch_ms();
    let mut base_tags = vec![HANDOFF_ENTITY_TAG.to_string()];
    if let Some(source_id) = source_id
        && !source_id.contains(aidememo_core::types::LINKED_SOURCE_DELIM)
    {
        base_tags.push(format!("source_id:{source_id}"));
    }
    let handoff_type = EntityType::parse(HANDOFF_ENTITY_TYPE);
    let entities = if let Some(actor) = actor {
        let mut to_tags = base_tags.clone();
        to_tags.push(format!("to_actor:{actor}"));
        let mut from_tags = base_tags;
        from_tags.push(format!("from_actor:{actor}"));
        let mut routed = wiki.entity_records_by_type_and_tags(&handoff_type, &to_tags)?;
        routed.extend(wiki.entity_records_by_type_and_tags(&handoff_type, &from_tags)?);
        routed.sort_by(|a, b| a.name.cmp(&b.name));
        routed.dedup_by(|a, b| a.name == b.name);
        routed
    } else {
        wiki.entity_records_by_type_and_tags(&handoff_type, &base_tags)?
    };
    let mut assignments: Vec<HandoffBoardItem> =
        filter_handoff_records(entities, source_id, include_completed, |record| {
            upstream_system.is_none_or(|system| record.upstream_system.as_deref() == Some(system))
                && actor.is_none_or(|value| record.from_actor == value || record.to_actor == value)
        })?
        .into_iter()
        .map(|record| board_item(record, generated_at, stale_after_ms))
        .collect();
    assignments.sort_by_key(|item| std::cmp::Reverse(item.last_activity_at));
    assignments.truncate(limit);
    let mut lanes = HandoffBoardCounts::default();
    for item in &assignments {
        match item.lane {
            "ready" => lanes.ready += 1,
            "in_progress" => lanes.in_progress += 1,
            "attention" => lanes.attention += 1,
            "returned" => lanes.returned += 1,
            _ => {}
        }
    }
    Ok(HandoffBoard {
        generated_at,
        stale_after_ms,
        lifecycle_owner: "upstream_orchestrator",
        lanes,
        assignments,
    })
}

fn board_item(
    record: HandoffAssignment,
    generated_at: u64,
    stale_after_ms: u64,
) -> HandoffBoardItem {
    let last_activity_at = record
        .returned_at
        .or(record.last_heartbeat_at)
        .or(record.accepted_at)
        .unwrap_or(record.created_at);
    let age_ms = generated_at.saturating_sub(last_activity_at);
    let stale = record.status != HandoffStatus::Completed && age_ms >= stale_after_ms;
    let (lane, next_action) = match record.status {
        HandoffStatus::Pending if stale => ("attention", "inspect_or_run"),
        HandoffStatus::Pending => ("ready", "accept_or_run"),
        HandoffStatus::Accepted if record.outcome.as_deref() == Some("failed") => {
            ("attention", "orchestrator_retry_or_close")
        }
        HandoffStatus::Accepted if stale => ("attention", "check_worker_liveness"),
        HandoffStatus::Accepted => ("in_progress", "wait_for_result"),
        HandoffStatus::Completed => ("returned", "validate_result"),
    };
    let lifecycle_owner = record
        .upstream_system
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("caller")
        .to_string();
    HandoffBoardItem {
        assignment: record,
        lane,
        stale,
        age_ms,
        last_activity_at,
        next_action,
        lifecycle_owner,
    }
}

pub fn transition(
    wiki: &AideMemo,
    handoff_id: &str,
    actor: &str,
    transition: HandoffTransition,
) -> Result<HandoffAssignment> {
    if matches!(transition, HandoffTransition::Accept) {
        return accept(wiki, handoff_id, actor, None);
    }
    validate_actor("actor_id", actor)?;
    let (mut record, expected_updated_at) = get_assigned_versioned(wiki, handoff_id, actor)?;
    let now = current_epoch_ms();
    match record.status {
        HandoffStatus::Accepted => {
            record.status = HandoffStatus::Completed;
            record.completed_at = Some(now);
        }
        HandoffStatus::Completed => return Ok(record),
        HandoffStatus::Pending => {
            return Err(AideMemoError::InvalidInput(format!(
                "accept handoff {} before completing it",
                record.handoff_id
            )));
        }
    }

    record.revision = record.revision.saturating_add(1);
    persist_record(wiki, &record, expected_updated_at)?;
    Ok(record)
}

pub fn accept(
    wiki: &AideMemo,
    handoff_id: &str,
    actor: &str,
    claim_id: Option<&str>,
) -> Result<HandoffAssignment> {
    validate_actor("actor_id", actor)?;
    let claim_id = claim_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if let Some(claim_id) = claim_id.as_deref() {
        validate_actor("claim_id", claim_id)?;
    }
    let (mut record, expected_updated_at) = get_assigned_versioned(wiki, handoff_id, actor)?;
    match record.status {
        HandoffStatus::Pending => {
            record.status = HandoffStatus::Accepted;
            record.accepted_at = Some(current_epoch_ms());
            record.claim_id = claim_id;
            record.attempt_count = record.attempt_count.saturating_add(1);
        }
        HandoffStatus::Accepted if record.claim_id == claim_id => return Ok(record),
        HandoffStatus::Accepted
            if record.outcome.as_deref() == Some("failed") && claim_id.is_some() =>
        {
            record.claim_id = claim_id;
            record.attempt_count = record.attempt_count.saturating_add(1);
            record.accepted_at = Some(current_epoch_ms());
            record.result_fact_id = None;
            record.outcome = None;
            record.returned_at = None;
        }
        HandoffStatus::Accepted => {
            return Err(AideMemoError::InvalidInput(format!(
                "handoff {} is already claimed by another worker",
                record.handoff_id
            )));
        }
        HandoffStatus::Completed => {
            return Err(AideMemoError::InvalidInput(format!(
                "handoff {} is already completed",
                record.handoff_id
            )));
        }
    }
    record.revision = record.revision.saturating_add(1);
    persist_record(wiki, &record, expected_updated_at)?;
    Ok(record)
}

fn persist_record(
    wiki: &AideMemo,
    record: &HandoffAssignment,
    expected_updated_at: u64,
) -> Result<()> {
    wiki.entity_update(
        &record.handoff_id,
        EntityUpdate {
            tags: Some(record_tags(record)),
            source_page: Some(serialize_record(record)?),
            expected_updated_at: Some(expected_updated_at),
            ..Default::default()
        },
    )?;
    Ok(())
}

fn record_tags(record: &HandoffAssignment) -> Vec<String> {
    let mut tags = vec![
        HANDOFF_ENTITY_TAG.to_string(),
        format!("status:{}", record.status.as_str()),
        format!("to_actor:{}", record.to_actor),
        format!("from_actor:{}", record.from_actor),
    ];
    if let Some(request) = &record.request {
        tags.push(request.tag());
    }
    if let Some(source_id) = record.source_id.as_deref() {
        tags.push(format!("source_id:{source_id}"));
    }
    if let Some(outcome) = record.outcome.as_deref() {
        tags.push(format!("outcome:{outcome}"));
    }
    tags
}

fn serialize_record(record: &HandoffAssignment) -> Result<String> {
    serde_json::to_string(record).map_err(|source| AideMemoError::Serialize {
        context: format!("handoff {}", record.handoff_id),
        source,
    })
}

fn parse_record(name: &str, source_page: Option<&str>) -> Result<HandoffAssignment> {
    let raw = source_page.ok_or_else(|| {
        AideMemoError::InvalidInput(format!("handoff {name} has no assignment metadata"))
    })?;
    serde_json::from_str(raw).map_err(|source| AideMemoError::Deserialize {
        context: format!("handoff {name}"),
        source,
    })
}

pub(crate) fn validate_actor(label: &str, actor: &str) -> Result<()> {
    let actor = actor.trim();
    if actor.is_empty() {
        return Err(AideMemoError::InvalidInput(format!(
            "{label} must not be empty"
        )));
    }
    if actor.chars().any(char::is_control) {
        return Err(AideMemoError::InvalidInput(format!(
            "{label} must not contain control characters"
        )));
    }
    Ok(())
}
