//! `aidememo doctor` — friendly graph health check.
//!
//! Wraps `aidememo lint` plus a few extra invariant checks (broken refs, schema
//! mismatches) into a developer-friendly report. Also surfaces *agent
//! integration* status so operators can see at a glance which agents
//! have aidememo installed as a skill and registered as an MCP server,
//! mirroring what `aidememo skill install --list-targets` and
//! `aidememo mcp-install --list-targets` would have written.

use aidememo_core::{AideMemo, AideMemoError, Config, FactListOpts, FactRecord, FactType};
use bpaf::*;
use std::path::{Path, PathBuf};

use crate::cmd::mcp_install::verify_registered;
use crate::cmd::sharing::{
    RECOMMENDED_LOCK_RETRY_MS, SERVERLESS_RECOMMENDED_WRITERS, SharingReport,
    collect_sharing_status,
};
use crate::cmd::targets::{McpSpec, doctor_targets, probe_json_mcp};
use crate::cmd::{Command, single_line_preview};

#[derive(Debug, Clone, Bpaf)]
pub struct DoctorSub {
    /// Output as JSON
    #[bpaf(long("json"), short('j'), switch)]
    pub json: bool,
    /// Print the install commands that would close every gap in the agent integration matrix
    #[bpaf(long("fix"), switch)]
    pub fix: bool,
    /// With --fix, emit only the install commands (one per line, no decoration)
    #[bpaf(long("shell"), switch)]
    pub shell: bool,
}

pub fn doctor_command() -> impl Parser<Command> {
    doctor_sub()
        .map(Command::Doctor)
        .to_options()
        .command("doctor")
        .help("Check wiki health (orphans, broken refs, stale facts)")
}

#[derive(serde::Serialize)]
struct DoctorPayload<'a> {
    ok: bool,
    store: String,
    stats: aidememo_core::StoreStats,
    issue_count: usize,
    issues: Vec<aidememo_core::LintIssue>,
    agents: Vec<AgentStatus>,
    rex: RexDoctorStatus,
    memory: MemoryReport,
    adaptation: AdaptationReport,
    sharing: SharingReport,
    workflow: WorkflowReport,
    fixes: Vec<FixSuggestion>,
    #[serde(skip)]
    superseded: u64,
    #[serde(skip)]
    store_path: &'a Path,
}

pub fn run_doctor(
    store_path: &Path,
    config: Config,
    sub: DoctorSub,
    global_json: bool,
) -> Result<String, AideMemoError> {
    let memory = collect_memory(store_path, &config);
    let sharing = collect_sharing_status(
        store_path,
        &config.store.backend,
        config.store.lock_retry_ms,
    );
    let wiki = AideMemo::open(store_path, config.clone())?;
    let issues = wiki.lint()?;
    let stats = wiki.stats()?;
    let superseded = wiki.fact_count_superseded()? as u64;
    let memory = memory.with_counts(stats.fact_count, superseded);
    let adaptation = collect_adaptation(&wiki, &config);
    let agents = collect_agent_integration(store_path);
    let rex = collect_rex_status(store_path, &config);
    let workflow = collect_workflow_status(&wiki, &agents)?;
    let mut fixes = collect_fix_suggestions(&agents, &config.store.backend, store_path);
    fixes.extend(rex_advisories(&rex));
    fixes.extend(memory.advisories());
    fixes.extend(adaptation.advisories());
    fixes.extend(sharing_advisories(&sharing));

    // `--fix --shell` omits trailing newline because `main.rs` prints via `println!`.
    if sub.fix && sub.shell {
        return Ok(fixes
            .iter()
            .map(|f| f.command.as_str())
            .collect::<Vec<_>>()
            .join("\n"));
    }

    let report = DoctorPayload {
        ok: issues.is_empty(),
        store: store_path.display().to_string(),
        stats,
        issue_count: issues.len(),
        issues,
        agents,
        rex,
        memory,
        adaptation,
        sharing,
        workflow,
        fixes,
        superseded,
        store_path,
    };

    if sub.json || global_json {
        return crate::to_pretty_json(&report, "doctor");
    }

    Ok(format_doctor_text(&report, sub.fix))
}

fn format_doctor_text(report: &DoctorPayload<'_>, show_fixes: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "📋 aidememo doctor — {}\n",
        report.store_path.display()
    ));
    let supers_suffix = if report.superseded > 0 {
        format!(" ({} superseded)", report.superseded)
    } else {
        String::new()
    };
    out.push_str(&format!(
        "  entities: {}   facts: {}{}   relations: {}\n\n",
        report.stats.entity_count,
        report.stats.fact_count,
        supers_suffix,
        report.stats.relation_count
    ));

    out.push_str(&format_memory(&report.memory));
    out.push_str(&format_adaptation(&report.adaptation));
    out.push_str(&format_sharing(&report.sharing));
    out.push_str(&format_workflow(&report.workflow));
    out.push_str(&format_agent_integration(&report.agents));
    if report.rex.in_rex_pane
        || report.rex.init_lua_configured
        || report.rex.role != "local"
        || report.rex.rex_hosts_count > 1
    {
        out.push_str(&format_rex(&report.rex));
    }

    if show_fixes {
        out.push_str(&format_fix_suggestions(&report.fixes));
    } else if !report.fixes.is_empty() {
        out.push_str(&format!(
            "Tip: {} doctor fix suggestion(s) available. Run `aidememo doctor --fix` for the commands.\n\n",
            report.fixes.len()
        ));
    }

    if report.issues.is_empty() {
        out.push_str("✓ Graph is healthy — no issues found.\n");
    } else {
        format_issues(&mut out, &report.issues);
    }
    out
}

fn format_issues(out: &mut String, issues: &[aidememo_core::LintIssue]) {
    let mut by_severity: std::collections::BTreeMap<String, Vec<&aidememo_core::LintIssue>> =
        std::collections::BTreeMap::new();
    for issue in issues {
        by_severity
            .entry(issue.severity.to_string())
            .or_default()
            .push(issue);
    }

    out.push_str(&format!("✗ Found {} issue(s):\n", issues.len()));
    for (severity, items) in &by_severity {
        out.push_str(&format!("\n  {} ({})\n", severity, items.len()));
        for issue in items.iter().take(20) {
            out.push_str(&format!("    [{}] {}\n", issue.code, issue.message));
        }
        if items.len() > 20 {
            out.push_str(&format!("    … {} more\n", items.len() - 20));
        }
    }

    out.push_str("\nTip: `aidememo lint --json` for the full issue list, or fix them with `aidememo entity delete` / `aidememo fact delete`.\n");
}

// ---------------------------------------------------------------------------
// Agent integration probe
// ---------------------------------------------------------------------------

/// Per-agent integration status. Skill check looks for the bundled
/// `SKILL.md` in the agent's standard skills directory; MCP check
/// either parses the agent's own config file (codex / cursor) or
/// shells out to `<bin> mcp list` and word-boundary-matches `aidememo`.
#[derive(Debug, serde::Serialize)]
pub(crate) struct AgentStatus {
    target: &'static str,
    /// Where SKILL.md is expected to land. `None` for agents that
    /// don't consume agentskills.io files (codex / cursor).
    skill_path: Option<String>,
    /// Whether SKILL.md was found at `skill_path`. `None` mirrors
    /// `skill_path = None`.
    skill_installed: Option<bool>,
    /// Where the MCP entry would live (file path or `<bin> mcp list`).
    mcp_detail: String,
    /// `Some(true)` when aidememo is registered, `Some(false)` when not,
    /// `None` when the check couldn't run (binary not on PATH, etc).
    mcp_registered: Option<bool>,
    /// Store path pinned in the installed MCP command, when inspectable.
    mcp_store_path: Option<String>,
    /// Whether the installed MCP store matches the store checked by doctor.
    mcp_store_matches: Option<bool>,
}

fn collect_agent_integration(expected_store: &Path) -> Vec<AgentStatus> {
    let expected_store = absolute_path(expected_store);
    doctor_targets()
        .map(|spec| {
            let (skill_path, skill_installed) = spec.probe_skill();
            let (mcp_registered, mcp_store_path) = match spec.mcp {
                McpSpec::Cli { .. } => (verify_registered(spec.id, "aidememo"), None),
                McpSpec::Toml { .. } => inspect_codex_config(spec),
                McpSpec::Json { servers_key, .. } => {
                    let registered = spec
                        .mcp_config_path(None)
                        .ok()
                        .and_then(|path| probe_json_mcp(&path, servers_key));
                    (registered, None)
                }
                McpSpec::None { .. } => (None, None),
            };
            let mcp_store_matches = if matches!(mcp_registered, Some(true)) && spec.id == "codex" {
                Some(
                    mcp_store_path
                        .as_deref()
                        .map(Path::new)
                        .map(absolute_path)
                        .is_some_and(|path| path == expected_store),
                )
            } else {
                None
            };
            AgentStatus {
                target: spec.id,
                skill_path,
                skill_installed,
                mcp_detail: spec.doctor_mcp_detail(),
                mcp_registered,
                mcp_store_path: mcp_store_path.map(|path| path.display().to_string()),
                mcp_store_matches,
            }
        })
        .collect()
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn inspect_codex_config(
    spec: &crate::cmd::targets::AgentTarget,
) -> (Option<bool>, Option<PathBuf>) {
    let Ok(path) = spec.mcp_config_path(None) else {
        return (None, None);
    };
    if !path.exists() {
        return (Some(false), None);
    }
    let Some(body) = std::fs::read_to_string(&path).ok() else {
        return (None, None);
    };
    let Some(parsed) = body.parse::<toml::Value>().ok() else {
        return (None, None);
    };
    let Some(entry) = parsed
        .as_table()
        .and_then(|t| t.get("mcp_servers"))
        .and_then(|s| s.as_table())
        .and_then(|s| s.get("aidememo"))
    else {
        return (Some(false), None);
    };
    let args = entry
        .get("args")
        .and_then(toml::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(toml::Value::as_str)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let store_path = args
        .windows(2)
        .find(|pair| pair[0] == "--store")
        .map(|pair| PathBuf::from(pair[1]));
    (Some(true), store_path)
}

/// One actionable fix the user can run to close a gap in the agent
/// integration matrix. The shell command is a copy-pasteable string —
/// emitting structured fields too lets `aidememo doctor --json` callers
/// drive their own UI without re-deriving the command from the kind.
#[derive(Debug, serde::Serialize)]
pub(crate) struct FixSuggestion {
    target: &'static str,
    /// `"skill"` or `"mcp"` — narrows what the user is being asked
    /// to install.
    kind: &'static str,
    command: String,
    /// One-line rationale. Stays in JSON so consumers can show it
    /// next to the command without re-deriving from `kind`.
    reason: String,
}

fn collect_fix_suggestions(
    agents: &[AgentStatus],
    storage_backend: &str,
    store_path: &Path,
) -> Vec<FixSuggestion> {
    let mut out = Vec::new();
    for a in agents {
        // Skill gap: target supports skills (skill_path is Some) but
        // SKILL.md isn't there yet.
        if matches!(a.skill_installed, Some(false)) {
            out.push(FixSuggestion {
                target: a.target,
                kind: "skill",
                command: format!("aidememo skill install --target {}", a.target),
                reason: format!(
                    "no SKILL.md at {}",
                    a.skill_path.as_deref().unwrap_or("<unknown>")
                ),
            });
        }
        // MCP gap: registration confirmed missing. We *don't* suggest
        // a fix when the check returned None — that usually means the
        // agent's CLI isn't installed, in which case `aidememo mcp-install`
        // would just fail. Surfacing that as a fix would be misleading.
        if matches!(a.mcp_registered, Some(false)) {
            out.push(FixSuggestion {
                target: a.target,
                kind: "mcp",
                command: format!(
                    "aidememo --backend {} mcp-install --target {}",
                    shell_arg(storage_backend),
                    a.target
                ),
                reason: format!("aidememo not registered ({})", a.mcp_detail),
            });
        } else if a.target == "codex" && matches!(a.mcp_store_matches, Some(false)) {
            out.push(FixSuggestion {
                target: a.target,
                kind: "mcp",
                command: format!(
                    "aidememo --backend {} --store {} mcp-install --target codex --force",
                    shell_arg(storage_backend),
                    shell_arg(&absolute_path(store_path).display().to_string())
                ),
                reason: format!(
                    "Codex MCP store is {}, expected {}",
                    a.mcp_store_path.as_deref().unwrap_or("not pinned"),
                    absolute_path(store_path).display()
                ),
            });
        }
    }
    out
}

fn format_fix_suggestions(fixes: &[FixSuggestion]) -> String {
    if fixes.is_empty() {
        return "✓ No doctor fix suggestions.\n\n".to_string();
    }
    let mut out = format!("Suggested fixes ({}):\n", fixes.len());
    for f in fixes {
        out.push_str(&format!(
            "  $ {:<40}  # {}: {}\n",
            f.command, f.target, f.reason
        ));
    }
    out.push_str("  (none of these run automatically — copy what you want)\n\n");
    out
}

// ---------------------------------------------------------------------------
// Workflow readiness
// ---------------------------------------------------------------------------

const WORKFLOW_RECENT_DAYS: u64 = 30;

#[derive(Debug, serde::Serialize)]
pub(crate) struct WorkflowReport {
    pub ready: bool,
    pub mcp_ready: bool,
    pub recent_window_days: u64,
    pub recent_ticket_count: usize,
    pub recent_tickets: Vec<WorkflowTicketSummary>,
    pub hints: Vec<WorkflowHint>,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct WorkflowTicketSummary {
    pub id: String,
    pub source: Option<String>,
    pub source_id: Option<String>,
    pub timestamp_ms: u64,
    pub preview: String,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct WorkflowHint {
    pub code: &'static str,
    pub severity: &'static str,
    pub message: String,
    pub action: String,
}

fn collect_workflow_status(
    wiki: &AideMemo,
    agents: &[AgentStatus],
) -> Result<WorkflowReport, AideMemoError> {
    let now = aidememo_core::time::current_epoch_ms();
    let since = now.saturating_sub(WORKFLOW_RECENT_DAYS * 24 * 60 * 60 * 1_000);
    let mut tickets: Vec<FactRecord> = wiki
        .fact_list(FactListOpts {
            fact_type: Some(FactType::Question),
            since: Some(since),
            current_only: true,
            ..Default::default()
        })?
        .into_iter()
        .filter(is_workflow_ticket)
        .collect();

    tickets.sort_by_key(|f| std::cmp::Reverse(f.observed_at.unwrap_or(f.created_at)));
    let recent_ticket_count = tickets.len();
    let recent_tickets = tickets
        .iter()
        .take(5)
        .map(summarize_workflow_ticket)
        .collect();
    let suggested_source_id = tickets.iter().find_map(|f| {
        f.source_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    let storage_backend = wiki.store_backend();

    let mcp_ready = agents
        .iter()
        .any(|a| matches!(a.mcp_registered, Some(true)));
    let skill_ready = agents
        .iter()
        .any(|a| matches!(a.skill_installed, Some(true)));

    let mut hints = Vec::new();
    if !mcp_ready {
        hints.push(WorkflowHint {
            code: "workflow_no_mcp_agent",
            severity: "error",
            message: "no checked agent has aidememo registered as an MCP server".to_string(),
            action: mcp_install_action(suggested_source_id, storage_backend),
        });
    }
    if !skill_ready {
        hints.push(WorkflowHint {
            code: "workflow_no_skill_prompt",
            severity: "warn",
            message: "no checked agent has the AideMemo workflow skill/prompt installed"
                .to_string(),
            action: "aidememo skill install --target claude".to_string(),
        });
    }
    if recent_ticket_count == 0 {
        hints.push(WorkflowHint {
            code: "workflow_no_recent_tickets",
            severity: "info",
            message: format!(
                "no workflow-start ticket facts found in the last {WORKFLOW_RECENT_DAYS} days"
            ),
            action: "aidememo workflow start \"Fix sparse ticket\" --source github:org/repo#123"
                .to_string(),
        });
    }

    Ok(WorkflowReport {
        ready: mcp_ready,
        mcp_ready,
        recent_window_days: WORKFLOW_RECENT_DAYS,
        recent_ticket_count,
        recent_tickets,
        hints,
    })
}

fn is_workflow_ticket(fact: &FactRecord) -> bool {
    fact.tags.iter().any(|t| t == "workflow-start") && fact.tags.iter().any(|t| t == "ticket")
}

fn summarize_workflow_ticket(fact: &FactRecord) -> WorkflowTicketSummary {
    WorkflowTicketSummary {
        id: fact.id.to_string(),
        source: fact.source.clone(),
        source_id: fact.source_id.clone(),
        timestamp_ms: fact.observed_at.unwrap_or(fact.created_at),
        preview: single_line_preview(&fact.content, 96, "…"),
    }
}

fn mcp_install_action(source_id: Option<&str>, storage_backend: &str) -> String {
    match source_id {
        Some(source_id) => format!(
            "aidememo --backend {} mcp-install --target codex --source-id {}",
            shell_arg(storage_backend),
            shell_arg(source_id)
        ),
        None => format!(
            "aidememo --backend {} mcp-install --target codex",
            shell_arg(storage_backend)
        ),
    }
}

fn shell_arg(value: &str) -> String {
    if value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '/' | ':'))
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn push_hints<'a>(
    out: &mut String,
    ok_msg: &str,
    hints: impl Iterator<Item = (&'a str, &'a str, &'a str, &'a str)>,
) {
    let items: Vec<_> = hints.collect();
    if items.is_empty() {
        out.push_str(&format!("  ✓ {ok_msg}\n\n"));
        return;
    }
    out.push_str("  hints\n");
    for (code, severity, message, action) in items {
        out.push_str(&format!(
            "    [{code}] {severity} — {message}\n      action: {action}\n"
        ));
    }
    out.push('\n');
}

fn format_workflow(workflow: &WorkflowReport) -> String {
    let mut out = format!(
        "Workflow readiness:\n  ready: {}   mcp: {}   recent tickets ({}d): {}\n",
        if workflow.ready { "yes" } else { "no" },
        if workflow.mcp_ready { "yes" } else { "no" },
        workflow.recent_window_days,
        workflow.recent_ticket_count
    );
    for ticket in &workflow.recent_tickets {
        out.push_str(&format!(
            "    {}  source={}  source_id={}  {}\n",
            ticket.id,
            ticket.source.as_deref().unwrap_or("-"),
            ticket.source_id.as_deref().unwrap_or("-"),
            ticket.preview
        ));
    }
    push_hints(
        &mut out,
        "workflow setup looks ready",
        workflow
            .hints
            .iter()
            .map(|h| (h.code, h.severity, h.message.as_str(), h.action.as_str())),
    );
    out
}

// ---------------------------------------------------------------------------
// Shared-store ergonomics advisories
// ---------------------------------------------------------------------------

fn sharing_advisories(report: &SharingReport) -> Vec<FixSuggestion> {
    let mut out = Vec::new();
    if report.lock_retry_ms == 0 && report.daemon.state != "healthy" {
        out.push(FixSuggestion {
            target: "store",
            kind: "sharing",
            command: format!("aidememo config set store.lock_retry_ms {RECOMMENDED_LOCK_RETRY_MS}"),
            reason: format!(
                "smooth serverless sharing up to {SERVERLESS_RECOMMENDED_WRITERS} concurrent writers"
            ),
        });
    }
    out
}

fn format_sharing(sharing: &SharingReport) -> String {
    let mut out = String::from("Shared-store ergonomics:\n");
    out.push_str(&format!(
        "  mode: {}   lock_retry_ms: {}   serverless writers: <= {}\n",
        sharing.recommended_mode, sharing.lock_retry_ms, sharing.serverless_recommended_writers
    ));
    match (
        sharing.daemon.state,
        sharing.daemon.port,
        sharing.daemon.pid,
    ) {
        ("healthy", Some(port), Some(pid)) => {
            let backend = sharing.daemon.backend.as_deref().unwrap_or("unknown");
            out.push_str(&format!(
                "  daemon: healthy (pid={pid}, port={port}, backend={backend})\n"
            ));
        }
        ("stale_registry", _, _) => out.push_str("  daemon: stale registry\n"),
        _ => out.push_str("  daemon: not running\n"),
    }
    push_hints(
        &mut out,
        "sharing setup looks ready",
        sharing
            .hints
            .iter()
            .map(|h| (h.code, h.severity, h.message.as_str(), h.action.as_str())),
    );
    out
}

// ---------------------------------------------------------------------------
// Feedback + adaptation
// ---------------------------------------------------------------------------

#[derive(Debug, serde::Serialize)]
pub(crate) struct AdaptationReport {
    pub use_adapter: bool,
    pub feedback_count: usize,
    pub has_adapter: bool,
    pub generation: u32,
    pub ready: bool,
    pub error: Option<String>,
}

fn collect_adaptation(wiki: &AideMemo, config: &Config) -> AdaptationReport {
    match wiki.adapt_status() {
        Ok(status) => AdaptationReport {
            use_adapter: config.search.use_adapter,
            feedback_count: status.feedback_count,
            has_adapter: status.has_adapter,
            generation: status.generation,
            ready: status.ready,
            error: None,
        },
        Err(e) => AdaptationReport {
            use_adapter: config.search.use_adapter,
            feedback_count: 0,
            has_adapter: false,
            generation: 0,
            ready: false,
            error: Some(e.to_string()),
        },
    }
}

impl AdaptationReport {
    fn advisories(&self) -> Vec<FixSuggestion> {
        let mut out = Vec::new();
        if self.error.is_none() && self.feedback_count > 0 && !self.has_adapter {
            out.push(FixSuggestion {
                target: "aidememo",
                kind: "adapt",
                command: "aidememo adapt train".to_string(),
                reason: format!(
                    "{} feedback item(s) recorded but no trained domain adapter exists",
                    self.feedback_count
                ),
            });
        }
        if self.error.is_none() && self.has_adapter && !self.use_adapter {
            out.push(FixSuggestion {
                target: "aidememo",
                kind: "adapt",
                command: "aidememo config set search.use_adapter true".to_string(),
                reason: "domain adapter exists but search.use_adapter is disabled".to_string(),
            });
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Memory + disk footprint
// ---------------------------------------------------------------------------

/// Snapshot of the wiki's on-disk artifacts and an estimate of how
/// much RAM a fully-loaded AideMemo uses. Numbers come from
/// `std::fs::metadata` for disk and a count × per-entry-size table
/// for RAM (see `MEMORY_PER_FACT_*` and `model_load_bytes`). Estimates,
/// not measurements — we don't read RSS to keep the doctor portable.
#[derive(Debug, serde::Serialize)]
pub(crate) struct MemoryReport {
    pub disk: Vec<MemoryEntry>,
    pub ram_estimate: Vec<MemoryEntry>,
    pub ram_total_bytes: u64,
    /// Mirrors the model name from config so the JSON consumer can
    /// surface "you're loading X" without re-reading the config.
    pub model_name: String,
    /// `Some(true)` when `search.semantic_index = "hnsw"` and the
    /// sidecar is present, `Some(false)` when configured but missing,
    /// `None` when the user opted out of HNSW.
    pub hnsw_sidecar_present: Option<bool>,
    /// Facts with `superseded_at` set. Filled in by `with_counts`.
    /// Drives the "stale HNSW after consolidate" advisory: when this
    /// is > 0 and the sidecar is present, the operator likely
    /// forgot to re-run `aidememo vector-rebuild --current-only`.
    pub superseded_facts: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct MemoryEntry {
    pub name: String,
    pub bytes: u64,
    /// Free-form one-line annotation (path on disk, "N facts × X B",
    /// model id, etc).
    pub detail: String,
}

/// Per-fact RAM cost of the BM25 inverted index, retained from the original
/// v0.1 budget of roughly 5 MB for 10,000 facts.
const MEMORY_PER_FACT_BM25: u64 = 500;

/// Per-fact cost of a quantized fact embedding sitting in
/// `fact_embed_cache`: 256 i8 dims + serde overhead.
const MEMORY_PER_FACT_EMBED_CACHE: u64 = 272;

/// Per-fact cost of the in-memory HNSW (graph node + the f32 vector it points
/// at), using the original v0.1 budget of roughly 1 KB/fact at 256 dimensions.
const MEMORY_PER_FACT_HNSW: u64 = 1024;

impl MemoryReport {
    /// `collect_memory` runs *before* `AideMemo::open` so it doesn't
    /// have a fact_count yet — its `ram_estimate` is seeded with just
    /// the model load row. `with_counts` then prepends the
    /// per-fact-scaled rows (bm25, embed cache, hnsw runtime) so the
    /// final order in the report is bm25 → embed → hnsw → model load.
    fn with_counts(mut self, fact_count: u64, superseded_count: u64) -> Self {
        self.superseded_facts = superseded_count;
        let entry = |name: &str, bytes, detail| MemoryEntry {
            name: name.into(),
            bytes,
            detail,
        };
        let bm25 = entry(
            "bm25 index",
            fact_count * MEMORY_PER_FACT_BM25,
            format!("{fact_count} facts × ~{MEMORY_PER_FACT_BM25} B"),
        );
        let embed = entry(
            "fact embed cache",
            fact_count * MEMORY_PER_FACT_EMBED_CACHE,
            format!("{fact_count} facts × ~{MEMORY_PER_FACT_EMBED_CACHE} B (i8)"),
        );
        let (hnsw_bytes, hnsw_detail) = match self.hnsw_sidecar_present {
            Some(true) => (
                fact_count * MEMORY_PER_FACT_HNSW,
                format!("{fact_count} facts × ~{MEMORY_PER_FACT_HNSW} B"),
            ),
            Some(false) => (
                0,
                "configured but sidecar missing — run `aidememo vector-rebuild`".into(),
            ),
            None => (0, "n/a (semantic_index != hnsw)".into()),
        };
        let hnsw = entry("hnsw runtime", hnsw_bytes, hnsw_detail);
        let model = self
            .ram_estimate
            .pop()
            .unwrap_or_else(|| entry("model load", 0, "unknown".into()));
        self.ram_estimate = vec![bm25, embed, hnsw, model];
        self.ram_total_bytes = self.ram_estimate.iter().map(|e| e.bytes).sum();
        self
    }

    /// Surface advisories for the fix-suggestions block when the
    /// memory picture suggests an obvious tweak (`aidememo vector-rebuild`
    /// for a missing sidecar).
    fn advisories(&self) -> Vec<FixSuggestion> {
        let mut out = Vec::new();
        if self.hnsw_sidecar_present == Some(false) {
            out.push(FixSuggestion {
                target: "aidememo",
                kind: "memory",
                command: "aidememo vector-rebuild".to_string(),
                reason: "search.semantic_index = hnsw but sidecar is missing".to_string(),
            });
        }
        if self.hnsw_sidecar_present == Some(true) && self.superseded_facts > 0 {
            out.push(FixSuggestion {
                target: "aidememo",
                kind: "memory",
                command: "aidememo vector-rebuild --current-only".to_string(),
                reason: format!(
                    "{} superseded fact(s) still in the HNSW sidecar — \
                     `consolidate` left them indexed",
                    self.superseded_facts
                ),
            });
        }
        out
    }
}

fn collect_memory(store_path: &Path, config: &Config) -> MemoryReport {
    let mut disk: Vec<MemoryEntry> = Vec::new();
    if let Ok(meta) = std::fs::metadata(store_path) {
        disk.push(MemoryEntry {
            name: "store".into(),
            bytes: meta.len(),
            detail: store_path.display().to_string(),
        });
    }
    let hnsw_path = store_path.with_extension("hnsw.bin");
    let hnsw_present = hnsw_path.exists();
    if hnsw_present && let Ok(meta) = std::fs::metadata(&hnsw_path) {
        disk.push(MemoryEntry {
            name: "hnsw sidecar".into(),
            bytes: meta.len(),
            detail: hnsw_path.display().to_string(),
        });
    }

    let model_bytes = model_load_bytes(&config.model.name);
    let model_detail = match model_bytes {
        Some(_) => config.model.name.clone(),
        None => format!("{} (unknown size)", config.model.name),
    };

    let hnsw_sidecar_present = if config.search.semantic_index == "hnsw" {
        Some(hnsw_present)
    } else {
        None
    };

    // Stash just the model entry in `ram_estimate` so `with_counts`
    // can read it back; counts-dependent rows get added then.
    let ram_estimate = vec![MemoryEntry {
        name: "model load".into(),
        bytes: model_bytes.unwrap_or(0),
        detail: model_detail,
    }];

    MemoryReport {
        disk,
        ram_estimate,
        ram_total_bytes: 0, // recomputed in `with_counts`
        model_name: config.model.name.clone(),
        hnsw_sidecar_present,
        superseded_facts: 0, // populated in `with_counts`
    }
}

/// Best-effort RAM footprint for a Model2Vec model by name, mapping
/// the well-known potion lineup. Returns `None` for unrecognized
/// model names so doctor can print "unknown" instead of guessing.
fn model_load_bytes(name: &str) -> Option<u64> {
    let lower = name.to_lowercase();
    let mb = match () {
        _ if lower.contains("multilingual-32m") => 32,
        _ if lower.contains("multilingual-128m") || lower.contains("base-128m") => 128,
        _ if lower.contains("base-32m") => 32,
        _ if lower.contains("base-8m") => 8,
        _ if lower.contains("base-4m") || lower.contains("base-2m") => 4,
        _ => return None,
    };
    Some(mb * 1024 * 1024)
}

fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}

fn format_memory(memory: &MemoryReport) -> String {
    let mut out = String::from("Memory:\n");

    if !memory.disk.is_empty() {
        out.push_str("  disk\n");
        for entry in &memory.disk {
            out.push_str(&format!(
                "    {:<18}  {:>9}   ({})\n",
                entry.name,
                format_bytes(entry.bytes),
                entry.detail
            ));
        }
    }

    if !memory.ram_estimate.is_empty() {
        out.push_str("  ram (estimate)\n");
        for entry in &memory.ram_estimate {
            out.push_str(&format!(
                "    {:<18}  ~{:>8}   ({})\n",
                entry.name,
                format_bytes(entry.bytes),
                entry.detail
            ));
        }
        out.push_str(&format!(
            "    {:<18}  ~{:>8}\n",
            "total",
            format_bytes(memory.ram_total_bytes)
        ));
    }
    out.push('\n');
    out
}

fn format_adaptation(adaptation: &AdaptationReport) -> String {
    let mut out = String::from("Feedback adaptation:\n");
    if let Some(error) = &adaptation.error {
        out.push_str(&format!("  unavailable: {error}\n\n"));
        return out;
    }
    let status = if adaptation.ready {
        "ready"
    } else if adaptation.has_adapter {
        "trained"
    } else {
        "not trained"
    };
    out.push_str(&format!(
        "  feedback: {}   adapter: {}   generation: {}   search.use_adapter: {}\n\n",
        adaptation.feedback_count, status, adaptation.generation, adaptation.use_adapter
    ));
    out
}

fn format_agent_integration(agents: &[AgentStatus]) -> String {
    let mut out = String::from("Agent integration:\n");
    for a in agents {
        let skill_marker = match a.skill_installed {
            Some(true) => "✓".to_string(),
            Some(false) => "—".to_string(),
            None => " ".to_string(),
        };
        let mcp_marker = match a.mcp_registered {
            Some(true) => "✓".to_string(),
            Some(false) => "—".to_string(),
            None => "?".to_string(), // CLI not reachable
        };
        let skill_label = a.skill_path.as_deref().unwrap_or("(no skill format)");
        out.push_str(&format!(
            "  {:<9}  skill {} {:<40}  mcp {} {}\n",
            a.target, skill_marker, skill_label, mcp_marker, a.mcp_detail
        ));
        if matches!(a.mcp_store_matches, Some(false)) {
            out.push_str(&format!(
                "             store mismatch: configured {}, current store differs\n",
                a.mcp_store_path.as_deref().unwrap_or("<not pinned>")
            ));
        }
    }
    out.push_str(
        "    legend:  ✓ installed   — not installed   ? cli unavailable / could not check\n\n",
    );
    out
}

// ---------------------------------------------------------------------------
// Rex terminal integration probe
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RexDoctorStatus {
    pub in_rex_pane: bool,
    pub rex_block: Option<String>,
    pub init_lua_path: String,
    pub init_lua_configured: bool,
    pub rex_sessions_bound: usize,
    pub role: String,
    pub tab_isolation: bool,
    pub host_id: String,
    pub primary_url: String,
    pub primary_rex_host: String,
    pub rex_session_id: Option<String>,
    pub rex_session_label: Option<String>,
    pub window_id: Option<String>,
    pub linked_sources: Vec<String>,
    pub session_moves: usize,
    pub rex_hosts_count: usize,
}

pub(crate) fn collect_rex_status(store_path: &Path, config: &Config) -> RexDoctorStatus {
    let rex_block = std::env::var("REX_BLOCK")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let init_lua_path = resolve_rex_init_lua_path();
    let session_paths = dirs::home_dir()
        .map(|home| {
            vec![
                home.join(".aidememo/rex-sessions.json"),
                home.join(".aidememo/rex_sessions.json"),
            ]
        })
        .unwrap_or_default();
    let scope = crate::cmd::rex::resolve_rex_scope(store_path, config);
    let rex_hosts_count = if rex_block.is_some()
        || config.rex.role != "local"
        || std::env::var_os("AIDEMEMO_REX_BIN").is_some()
    {
        crate::cmd::rex::count_rex_hosts()
    } else {
        0
    };
    collect_rex_status_from(
        rex_block,
        &init_lua_path,
        &session_paths,
        config,
        scope,
        rex_hosts_count,
    )
}

fn resolve_rex_init_lua_path() -> PathBuf {
    if let Some(path) = std::env::var_os("REX_CONFIG").filter(|v| !v.is_empty()) {
        return PathBuf::from(path);
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("rex/init.lua");
    }
    dirs::home_dir()
        .map(|home| home.join(".config/rex/init.lua"))
        .unwrap_or_else(|| PathBuf::from("~/.config/rex/init.lua"))
}

fn collect_rex_status_from(
    rex_block: Option<String>,
    init_lua_path: &Path,
    rex_sessions_paths: &[PathBuf],
    config: &Config,
    scope: crate::cmd::rex::ResolvedRexScope,
    rex_hosts_count: usize,
) -> RexDoctorStatus {
    let init_lua_configured = std::fs::read_to_string(init_lua_path)
        .ok()
        .is_some_and(|content| content.contains("aidememo"));
    RexDoctorStatus {
        in_rex_pane: rex_block.is_some(),
        rex_block,
        init_lua_path: init_lua_path.display().to_string(),
        init_lua_configured,
        rex_sessions_bound: count_rex_sessions(rex_sessions_paths),
        role: config.rex.role.clone(),
        tab_isolation: config.rex.tab_isolation,
        host_id: config.rex.host_id.clone(),
        primary_url: config.rex.primary_url.clone(),
        primary_rex_host: config.rex.primary_rex_host.clone(),
        rex_session_id: scope.rex_session_id,
        rex_session_label: scope.rex_session_label,
        window_id: scope.window_id,
        linked_sources: scope.linked_sources,
        session_moves: scope.session_moves,
        rex_hosts_count,
    }
}

fn rex_advisories(rex: &RexDoctorStatus) -> Vec<FixSuggestion> {
    let mut out = Vec::new();
    if rex.rex_hosts_count >= 2 && rex.role == "local" {
        out.push(FixSuggestion {
            target: "rex",
            kind: "cluster",
            command: "aidememo rex promote".to_string(),
            reason: format!(
                "{} Rex hosts detected while rex.role is \"local\" — promote Primary or `aidememo rex join` on clients",
                rex.rex_hosts_count
            ),
        });
    }
    out
}

fn count_rex_sessions(paths: &[PathBuf]) -> usize {
    for path in paths {
        let Ok(body) = std::fs::read_to_string(path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) else {
            continue;
        };
        return match value {
            serde_json::Value::Array(items) => items.len(),
            serde_json::Value::Object(map) => {
                if let Some(sessions) = map.get("sessions") {
                    match sessions {
                        serde_json::Value::Array(items) => items.len(),
                        serde_json::Value::Object(inner) => inner.len(),
                        _ => 0,
                    }
                } else {
                    map.len()
                }
            }
            _ => 0,
        };
    }
    0
}

fn format_rex(rex: &RexDoctorStatus) -> String {
    let mut out = String::from("Rex terminal:\n");
    match &rex.rex_block {
        Some(block) => out.push_str(&format!("  pane: active (REX_BLOCK={block})\n")),
        None => out.push_str("  pane: outside Rex pane\n"),
    }
    let lua_marker = if rex.init_lua_configured {
        "✓"
    } else {
        "—"
    };
    out.push_str(&format!(
        "  init.lua: {} {}\n",
        lua_marker, rex.init_lua_path
    ));
    out.push_str(&format!(
        "  role: {}   tab_isolation: {}   hosts: {}   bound sessions: {}\n",
        rex.role, rex.tab_isolation, rex.rex_hosts_count, rex.rex_sessions_bound
    ));
    if !rex.host_id.is_empty() || !rex.primary_url.is_empty() || !rex.primary_rex_host.is_empty() {
        out.push_str(&format!(
            "  cluster: host_id={}   primary_url={}   primary_rex_host={}\n",
            if rex.host_id.is_empty() {
                "-"
            } else {
                &rex.host_id
            },
            if rex.primary_url.is_empty() {
                "-"
            } else {
                &rex.primary_url
            },
            if rex.primary_rex_host.is_empty() {
                "-"
            } else {
                &rex.primary_rex_host
            }
        ));
    }
    if rex.window_id.is_some() || rex.rex_session_id.is_some() || !rex.linked_sources.is_empty() {
        out.push_str(&format!(
            "  tab: session={} ({})   window={}   moves={}   linked=[{}]\n",
            rex.rex_session_id.as_deref().unwrap_or("-"),
            rex.rex_session_label.as_deref().unwrap_or("-"),
            rex.window_id.as_deref().unwrap_or("-"),
            rex.session_moves,
            rex.linked_sources.join(",")
        ));
    }
    out.push('\n');
    out
}
