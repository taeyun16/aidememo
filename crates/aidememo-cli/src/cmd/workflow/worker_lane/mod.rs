//! Pure-Rust external coding-worker lane for AideMemo handoffs.
//!
//! Replaces the Python `aidememo-worker-lane` runner so `aidememo handoff run`
//! works with zero Python runtime dependency while preserving the Scenario S
//! protocol and optional `AIDEMEMO_WORKER_LANE_BIN` delegation.

mod remote;
mod run;

pub(crate) use remote::capture_git_patch;

use crate::cmd::{expand_home, output_detail};
use crate::rex_tty::{clean_opt, env_nonempty, scrub_command};
use aidememo_core::{AideMemoError, Config, InstallationConfig};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

#[derive(Debug, Clone, Default)]
pub struct WorkerLaneRequest {
    pub store_path: PathBuf,
    pub config: Config,
    pub installation: String,
    pub handoff_id: Option<String>,
    pub next: bool,
    pub workspace: Option<PathBuf>,
    pub kanban_task: Option<String>,
    pub timeout_seconds: Option<u64>,
    pub heartbeat_interval_seconds: Option<u64>,
    pub via: Option<String>,
    pub rex_host: Option<String>,
    pub rex_split: Option<String>,
    pub rex_session: Option<String>,
    pub rex_tab: Option<String>,
    pub primary_url: Option<String>,
    pub token_file: Option<PathBuf>,
    pub apply_patch: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkerLaneResult {
    pub ok: bool,
    pub status: String,
    pub handoff_id: String,
    pub actor_id: String,
    pub agent: String,
    pub session_id: Option<String>,
    pub source_id: Option<String>,
    pub kanban_task: Option<String>,
    pub command: Vec<String>,
    pub exit_code: i32,
    pub timed_out: bool,
    pub elapsed_ms: f64,
    pub result: String,
    pub result_fact_id: Option<String>,
    pub error_fact_id: Option<String>,
    pub assignment_status: Option<String>,
    pub error: Option<String>,
    pub structured_result: Option<serde_json::Value>,
    pub done_when_met: Option<bool>,
    pub heartbeat_count: u64,
    pub heartbeat_errors: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rex_window_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rex_block_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rex_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rex_session: Option<String>,
}

impl WorkerLaneResult {
    pub(super) fn base(
        handoff_id: String,
        actor_id: String,
        agent: String,
        session_id: Option<String>,
        source_id: Option<String>,
        kanban_task: Option<String>,
        command: Vec<String>,
    ) -> Self {
        Self {
            ok: false,
            status: "failed".into(),
            handoff_id,
            actor_id,
            agent,
            session_id,
            source_id,
            kanban_task,
            command,
            exit_code: 0,
            timed_out: false,
            elapsed_ms: 0.0,
            result: String::new(),
            result_fact_id: None,
            error_fact_id: None,
            assignment_status: None,
            error: None,
            structured_result: None,
            done_when_met: None,
            heartbeat_count: 0,
            heartbeat_errors: None,
            rex_window_id: None,
            rex_block_id: None,
            rex_host: None,
            rex_session: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WorkerLaneOutcome {
    pub exit_code: i32,
    pub output: String,
}

#[derive(Debug, Clone)]
pub(super) struct ResolvedWorkerConfig {
    pub(super) actor_id: String,
    pub(super) agent: String,
    pub(super) workspace: PathBuf,
    pub(super) binary: String,
    pub(super) config_home: Option<PathBuf>,
    pub(super) source_id: Option<String>,
    pub(super) model: Option<String>,
    pub(super) env_policy: String,
    pub(super) pass_env: Vec<String>,
    pub(super) timeout_seconds: u64,
    pub(super) heartbeat_interval_seconds: u64,
    pub(super) rex_host: Option<String>,
    pub(super) rex_session: Option<String>,
    pub(super) rex_tab: Option<String>,
    pub(super) rex_block: Option<String>,
    pub(super) rex_mode: Option<String>,
    pub(super) remote_target: bool,
    pub(super) primary_url: Option<String>,
    pub(super) token_file: Option<PathBuf>,
    pub(super) apply_patch: bool,
}

pub fn run_worker_lane(req: WorkerLaneRequest) -> Result<WorkerLaneOutcome, AideMemoError> {
    if req.next && req.handoff_id.is_some() {
        return Err(AideMemoError::InvalidInput(
            "pass HANDOFF_ID or --next, not both".into(),
        ));
    }
    if let Some(external_bin) = env_nonempty("AIDEMEMO_WORKER_LANE_BIN") {
        return delegate_external_worker_lane(&req, &external_bin);
    }
    let profile = resolve_profile(&req)?;
    let via = clean_opt(req.via.as_deref()).map(|v| v.to_ascii_lowercase());
    let should_spawn_rex = match via.as_deref() {
        Some("direct") => false,
        Some("rex" | "window" | "split") => true,
        Some(other) => {
            return Err(AideMemoError::InvalidInput(format!(
                "unsupported --via mode {other:?}; expected direct or rex"
            )));
        }
        None => matches!(profile.rex_mode.as_deref(), Some("window" | "split")),
    };
    if should_spawn_rex {
        return spawn_in_rex(&req, &profile, via.as_deref());
    }
    run::run_direct(req, profile)
}

fn resolve_profile(req: &WorkerLaneRequest) -> Result<InstallationConfig, AideMemoError> {
    req.config
        .installations
        .get(req.installation.trim())
        .cloned()
        .ok_or_else(|| {
            AideMemoError::InvalidInput(format!(
                "installation {:?} not found; add it with `aidememo installation add`",
                req.installation
            ))
        })
}

fn delegate_external_worker_lane(
    req: &WorkerLaneRequest,
    runner: &str,
) -> Result<WorkerLaneOutcome, AideMemoError> {
    let profile = resolve_profile(req)?;
    let mut command = build_external_worker_command(req, &profile, runner)?;
    let output = command.output().map_err(|source| {
        AideMemoError::Internal(format!(
            "could not start {runner:?}: {source}; check AIDEMEMO_WORKER_LANE_BIN"
        ))
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() && stdout.is_empty() {
        return Err(AideMemoError::Internal(format!(
            "external handoff worker failed (status {}): {stderr}",
            output.status
        )));
    }
    if stdout.is_empty() {
        return Err(AideMemoError::Internal(
            "external handoff worker returned no result".into(),
        ));
    }
    Ok(WorkerLaneOutcome {
        exit_code: if output.status.success() {
            0
        } else {
            clamp_failure_exit(output.status.code().unwrap_or(1))
        },
        output: stdout,
    })
}

fn build_external_worker_command(
    req: &WorkerLaneRequest,
    profile: &InstallationConfig,
    runner: &str,
) -> Result<Command, AideMemoError> {
    let agent = profile.agent.trim().to_string();
    if agent.eq_ignore_ascii_case("manual") {
        return Err(AideMemoError::InvalidInput(format!(
            "agent {:?} uses the manual adapter; read/accept/heartbeat/return it through CLI, MCP, or the Python SDK",
            req.installation
        )));
    }
    let workspace =
        resolve_workspace_dir(req.workspace.as_deref(), profile.workspace.as_deref(), true)?;
    let env_policy = clean_opt(Some(&profile.env_policy)).unwrap_or_else(|| "core".into());
    let mut command = Command::new(runner);
    scrub_command(&mut command);
    if let Ok(current_exe) = std::env::current_exe() {
        command.env("AIDEMEMO_BIN", current_exe);
    }
    match req.handoff_id.as_deref() {
        Some(hid) if !req.next => {
            command.arg(hid);
        }
        _ => {
            command.arg("--next");
        }
    }
    command
        .args([
            "--actor-id",
            req.installation.trim(),
            "--agent",
            agent.as_str(),
        ])
        .arg("--workspace")
        .arg(&workspace)
        .arg("--store")
        .arg(&req.store_path)
        .args([
            "--backend",
            req.config.store.backend.as_str(),
            "--env-policy",
            env_policy.as_str(),
        ]);
    for (flag, val) in [
        ("--binary", clean_opt(profile.binary.as_deref())),
        ("--config-home", clean_opt(profile.config_home.as_deref())),
        ("--source-id", clean_opt(profile.source_id.as_deref())),
        ("--model", clean_opt(profile.model.as_deref())),
        ("--kanban-task", clean_opt(req.kanban_task.as_deref())),
        ("--timeout", req.timeout_seconds.map(|v| v.to_string())),
        (
            "--heartbeat-interval",
            req.heartbeat_interval_seconds.map(|v| v.to_string()),
        ),
    ] {
        if let Some(v) = val {
            command.args([flag, v.as_str()]);
        }
    }
    for name in dedupe_pass_env(&profile.pass_env) {
        command.args(["--pass-env", name.as_str()]);
    }
    Ok(command)
}

fn spawn_in_rex(
    req: &WorkerLaneRequest,
    profile: &InstallationConfig,
    via_override: Option<&str>,
) -> Result<WorkerLaneOutcome, AideMemoError> {
    let started = Instant::now();
    let mut resolved = resolve_worker_config(req, profile, false)?;
    let rex_bin = env_nonempty("AIDEMEMO_REX_BIN").unwrap_or_else(|| "rex".into());
    let current_exe = std::env::current_exe().map_err(|s| {
        AideMemoError::Internal(format!("resolve current aidememo executable: {s}"))
    })?;
    let mut primary_url_override = resolved.primary_url.clone();
    let mut token_file_override = resolved.token_file.clone();
    if resolved.remote_target
        && primary_url_override.is_none()
        && let Some(host_str) = resolved.rex_host.as_deref()
    {
        let offload = crate::cmd::rex::prepare_remote_offload_endpoint(
            &req.store_path,
            &req.config,
            host_str,
        )?;
        primary_url_override = Some(offload.primary_url);
        token_file_override = Some(PathBuf::from(offload.remote_token_file));
        let _ = offload.tunnel_started;
    }
    resolved.primary_url = primary_url_override;
    resolved.token_file = token_file_override;
    let mode = match via_override {
        Some("window") => "window",
        Some("split") => "split",
        _ => match resolved.rex_mode.as_deref() {
            Some("split") => "split",
            _ if resolved.rex_block.is_some() && req.rex_split.is_some() => "split",
            _ => "window",
        },
    };
    let args = build_rex_worker_command(req, &resolved, &current_exe, mode)?;
    let mut command = Command::new(&rex_bin);
    scrub_command(&mut command);
    command.args(&args);
    let output = command
        .output()
        .map_err(|s| AideMemoError::Internal(format!("failed to start {rex_bin:?}: {s}")))?;
    if !output.status.success() {
        return Err(AideMemoError::Internal(format!(
            "rex launch failed ({}): {}",
            output.status,
            output_detail(&output)
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let (rex_window_id, rex_block_id) = parse_rex_spawn_ids(&stdout)?;
    let mut full_command = vec![rex_bin];
    full_command.extend(args);
    let mut payload = WorkerLaneResult::base(
        req.handoff_id.clone().unwrap_or_default(),
        resolved.actor_id,
        resolved.agent,
        None,
        resolved.source_id,
        clean_opt(req.kanban_task.as_deref()),
        full_command,
    );
    payload.elapsed_ms = round_ms(started.elapsed().as_secs_f64() * 1000.0);
    payload.ok = true;
    payload.status = "spawned_in_rex".into();
    payload.result = format!(
        "Spawned worker in Rex (host={}, session={}, window={}, block={})",
        resolved.rex_host.as_deref().unwrap_or("local"),
        resolved.rex_session.as_deref().unwrap_or("-"),
        rex_window_id.as_deref().unwrap_or("-"),
        rex_block_id.as_deref().unwrap_or("-")
    );
    payload.rex_window_id = rex_window_id;
    payload.rex_block_id = rex_block_id;
    payload.rex_host = resolved.rex_host;
    payload.rex_session = resolved.rex_session;
    Ok(WorkerLaneOutcome {
        exit_code: 0,
        output: serialize_result(&payload)?,
    })
}

fn build_rex_worker_command(
    req: &WorkerLaneRequest,
    resolved: &ResolvedWorkerConfig,
    current_exe: &Path,
    mode: &str,
) -> Result<Vec<String>, AideMemoError> {
    let mut args = Vec::new();
    if let Some(host) = resolved.rex_host.as_deref() {
        args.extend(["-S".into(), host.to_string()]);
    }
    if mode == "split" {
        let block = crate::cmd::rex::resolve_rex_target_block(
            resolved.rex_host.as_deref(),
            resolved.rex_session.as_deref(),
            resolved.rex_tab.as_deref(),
            resolved
                .rex_block
                .as_deref()
                .or(env_nonempty("REX_BLOCK").as_deref()),
        )
        .map_err(|_| {
            AideMemoError::InvalidInput(
                "rex split mode requires --rex-block, --rex-tab, installation rex_block, or REX_BLOCK".into(),
            )
        })?;
        let dir = clean_opt(req.rex_split.as_deref()).unwrap_or_else(|| "right".into());
        args.extend([
            "split".into(),
            "-b".into(),
            block,
            format!("--split={dir}"),
            "--focus=false".into(),
            "--json".into(),
            "--".into(),
        ]);
    } else {
        args.extend(["window".into(), "new".into()]);
        if let Some(sess) = resolved.rex_session.as_deref() {
            args.extend(["-s".into(), sess.to_string()]);
        }
        args.extend(["--focus=false".into(), "--json".into(), "--".into()]);
    }
    let worker_bin = if resolved.remote_target {
        env_nonempty("AIDEMEMO_REMOTE_BIN").unwrap_or_else(|| "aidememo".into())
    } else {
        current_exe.display().to_string()
    };
    args.push(worker_bin);
    if !resolved.remote_target {
        args.extend([
            "--store".into(),
            req.store_path.display().to_string(),
            "--backend".into(),
            req.config.store.backend.clone(),
        ]);
    }
    args.extend([
        "--json".into(),
        "handoff".into(),
        "run".into(),
        "--via".into(),
        "direct".into(),
    ]);
    if let Some(url) = resolved.primary_url.as_deref() {
        args.extend(["--primary-url".into(), url.to_string()]);
    }
    if let Some(tf) = resolved.token_file.as_ref() {
        args.extend(["--token-file".into(), tf.display().to_string()]);
    }
    if resolved.apply_patch || resolved.remote_target {
        args.push("--apply-patch".into());
    }
    if req.next || req.handoff_id.is_none() {
        args.push("--next".into());
    }
    args.push(req.installation.clone());
    if let Some(hid) = req.handoff_id.as_deref() {
        args.push(hid.to_string());
    }
    args.extend([
        "--workspace".into(),
        resolved.workspace.display().to_string(),
    ]);
    if let Some(task) = clean_opt(req.kanban_task.as_deref()) {
        args.extend(["--kanban-task".into(), task]);
    }
    if let Some(timeout) = req.timeout_seconds {
        args.extend(["--timeout".into(), timeout.to_string()]);
    }
    if let Some(hb) = req.heartbeat_interval_seconds {
        args.extend(["--heartbeat-interval".into(), hb.to_string()]);
    }
    Ok(args)
}

fn parse_rex_spawn_ids(stdout: &str) -> Result<(Option<String>, Option<String>), AideMemoError> {
    let parsed: serde_json::Value = serde_json::from_str(stdout).map_err(|source| {
        AideMemoError::Internal(format!("parse rex JSON output ({stdout:?}): {source}"))
    })?;
    Ok((
        parsed
            .get("window_id")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        parsed
            .get("block_ids")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .map(str::to_string),
    ))
}

pub(super) fn resolve_worker_config(
    req: &WorkerLaneRequest,
    profile: &InstallationConfig,
    verify_binary: bool,
) -> Result<ResolvedWorkerConfig, AideMemoError> {
    let actor_id = require_nonempty("actor_id", &req.installation)?;
    let agent = validate_worker_agent(&req.installation, &profile.agent)?;
    let timeout_seconds = req.timeout_seconds.unwrap_or(1800);
    if timeout_seconds == 0 {
        return Err(AideMemoError::InvalidInput(
            "timeout_seconds must be positive".into(),
        ));
    }
    let heartbeat_interval_seconds = req.heartbeat_interval_seconds.unwrap_or(3600);
    if heartbeat_interval_seconds == 0 {
        return Err(AideMemoError::InvalidInput(
            "heartbeat_interval_seconds must be positive".into(),
        ));
    }
    let raw_host =
        clean_opt(req.rex_host.as_deref()).or_else(|| clean_opt(profile.rex_host.as_deref()));
    let rex_host = if !verify_binary
        && raw_host
            .as_deref()
            .is_some_and(|h| h.eq_ignore_ascii_case("auto"))
    {
        let sel = crate::cmd::rex::select_best_rex_host(true)?;
        if sel.is_local { None } else { Some(sel.host) }
    } else {
        raw_host.filter(|h| !h.eq_ignore_ascii_case("local"))
    };
    let remote_target = !verify_binary && rex_host.is_some();
    let workspace = resolve_workspace_dir(
        req.workspace.as_deref(),
        profile.workspace.as_deref(),
        !remote_target,
    )?;
    let config_home = if remote_target {
        clean_opt(profile.config_home.as_deref()).map(|s| expand_home(&s))
    } else {
        resolve_optional_dir("config_home", profile.config_home.as_deref())?
    };
    let binary_candidate = clean_opt(profile.binary.as_deref());
    let binary = if verify_binary {
        let candidate = binary_candidate.as_deref().unwrap_or(&agent);
        resolve_binary_path(candidate)
            .map(|p| p.display().to_string())
            .map_err(|_| {
                AideMemoError::InvalidInput(format!("{agent} binary not found: {candidate}"))
            })?
    } else {
        binary_candidate.unwrap_or_else(|| agent.clone())
    };
    let env_policy = clean_opt(Some(&profile.env_policy))
        .unwrap_or_else(|| "core".into())
        .to_ascii_lowercase();
    if !matches!(env_policy.as_str(), "core" | "all") {
        return Err(AideMemoError::InvalidInput(
            "env_policy must be core or all".into(),
        ));
    }
    Ok(ResolvedWorkerConfig {
        actor_id,
        agent,
        workspace,
        binary,
        config_home,
        source_id: clean_opt(profile.source_id.as_deref()),
        model: clean_opt(profile.model.as_deref()),
        env_policy,
        pass_env: dedupe_pass_env(&profile.pass_env),
        timeout_seconds,
        heartbeat_interval_seconds,
        rex_host,
        rex_session: clean_opt(req.rex_session.as_deref())
            .or_else(|| clean_opt(profile.rex_session.as_deref())),
        rex_tab: clean_opt(req.rex_tab.as_deref())
            .or_else(|| clean_opt(profile.rex_tab.as_deref())),
        rex_block: clean_opt(profile.rex_block.as_deref()),
        rex_mode: clean_opt(profile.rex_mode.as_deref()),
        remote_target,
        primary_url: clean_opt(req.primary_url.as_deref()),
        token_file: req.token_file.clone(),
        apply_patch: req.apply_patch,
    })
}

fn validate_worker_agent(installation: &str, raw_agent: &str) -> Result<String, AideMemoError> {
    let agent = raw_agent.trim().to_ascii_lowercase();
    if agent == "manual" {
        return Err(AideMemoError::InvalidInput(format!(
            "agent {installation:?} uses the manual adapter; read/accept/heartbeat/return it through CLI, MCP, or the Python SDK"
        )));
    }
    if !matches!(
        agent.as_str(),
        "codex" | "claude" | "gemini" | "opencode" | "pi"
    ) {
        return Err(AideMemoError::InvalidInput(format!(
            "unsupported worker agent {agent:?}; supported native worker adapters are codex, claude, gemini, opencode, and pi"
        )));
    }
    Ok(agent)
}

fn resolve_workspace_dir(
    override_path: Option<&Path>,
    profile_path: Option<&str>,
    verify_exists: bool,
) -> Result<PathBuf, AideMemoError> {
    let raw = match override_path {
        Some(p) => p.to_path_buf(),
        None => match clean_opt(profile_path) {
            Some(s) => expand_home(&s),
            None => std::env::current_dir().map_err(|s| {
                AideMemoError::Internal(format!("resolve current worker workspace: {s}"))
            })?,
        },
    };
    if !verify_exists {
        return Ok(std::fs::canonicalize(&raw).unwrap_or(raw));
    }
    let resolved = std::fs::canonicalize(&raw).unwrap_or(raw);
    if !resolved.exists() {
        return Err(AideMemoError::InvalidInput(format!(
            "workspace does not exist: {}",
            resolved.display()
        )));
    }
    if !resolved.is_dir() {
        return Err(AideMemoError::InvalidInput(format!(
            "workspace is not a directory: {}",
            resolved.display()
        )));
    }
    Ok(resolved)
}

fn resolve_optional_dir(
    label: &str,
    profile_path: Option<&str>,
) -> Result<Option<PathBuf>, AideMemoError> {
    let Some(raw) = clean_opt(profile_path).map(|s| expand_home(&s)) else {
        return Ok(None);
    };
    let resolved = std::fs::canonicalize(&raw).unwrap_or(raw);
    if !resolved.is_dir() {
        return Err(AideMemoError::InvalidInput(format!(
            "{label} is not a directory: {}",
            resolved.display()
        )));
    }
    Ok(Some(resolved))
}

pub(super) fn resolve_binary_path(candidate: &str) -> Result<PathBuf, AideMemoError> {
    let expanded = expand_home(candidate);
    if candidate.contains('/') || candidate.contains('\\') || candidate.starts_with("~/") {
        return if expanded.is_file() {
            Ok(std::fs::canonicalize(&expanded).unwrap_or(expanded))
        } else {
            Err(AideMemoError::InvalidInput(format!(
                "binary not found: {candidate}"
            )))
        };
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let full = dir.join(candidate);
            if full.is_file() && is_executable_file(&full) {
                return Ok(full);
            }
        }
    }
    if expanded.is_file() {
        return Ok(std::fs::canonicalize(&expanded).unwrap_or(expanded));
    }
    Err(AideMemoError::InvalidInput(format!(
        "binary not found: {candidate}"
    )))
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

fn dedupe_pass_env(entries: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in entries {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub(super) fn require_nonempty(label: &str, value: &str) -> Result<String, AideMemoError> {
    clean_opt(Some(value))
        .ok_or_else(|| AideMemoError::InvalidInput(format!("{label} must not be empty")))
}

pub(super) fn clamp_failure_exit(code: i32) -> i32 {
    if (1..=125).contains(&code) { code } else { 1 }
}
pub(super) fn round_ms(ms: f64) -> f64 {
    (ms * 100.0).round() / 100.0
}

pub(super) fn serialize_result(result: &WorkerLaneResult) -> Result<String, AideMemoError> {
    serde_json::to_string(result).map_err(|source| AideMemoError::Serialize {
        context: "worker lane result".into(),
        source,
    })
}
