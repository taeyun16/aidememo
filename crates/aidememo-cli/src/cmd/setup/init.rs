//! `aidememo init` — initialize a new aidememo.
//!
//! Creates the store, runs the first ingest, and prints a quick-start example.

use bpaf::*;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::cmd::targets::{SkillSpec, find_target};
use crate::cmd::{Command, McpInstallSub, SkillSub};
use aidememo_core::{AideMemo, AideMemoError, Config, IngestStats};

#[derive(Debug, Clone, Bpaf)]
pub struct InitSub {
    /// Skip the initial ingest (create store only)
    #[bpaf(long("no-ingest"), short('n'), switch)]
    pub no_ingest: bool,
    /// Also install aidememo into an agent target after init
    #[bpaf(long("agent"), argument("TARGET"))]
    pub agent: Option<String>,
    /// Overwrite existing agent skill/MCP config during --agent setup
    #[bpaf(long("agent-force"), switch)]
    pub agent_force: bool,
    /// Set AIDEMEMO_SOURCE_ID during --agent MCP setup
    #[bpaf(long("source-id"), argument("SOURCE_ID"))]
    pub source_id: Option<String>,
    /// Set AIDEMEMO_ACTOR_ID during --agent MCP setup
    #[bpaf(long("actor-id"), argument("ACTOR_ID"))]
    pub actor_id: Option<String>,
    /// Path to the wiki root directory
    #[bpaf(positional("WIKI_ROOT"))]
    pub wiki_root: PathBuf,
}

pub fn init_command() -> impl Parser<Command> {
    init_sub()
        .map(Command::Init)
        .to_options()
        .command("init")
        .help("Initialize an AideMemo store and optionally ingest the wiki")
}

/// Run `aidememo init` — create config/store and optionally ingest.
pub fn run_init(
    sub: InitSub,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    let InitSub {
        wiki_root,
        no_ingest,
        agent,
        agent_force,
        source_id,
        actor_id,
    } = sub;
    let started = Instant::now();
    let wiki_root = wiki_root
        .canonicalize()
        .unwrap_or_else(|_| wiki_root.clone());

    // 1. Ensure the wiki root exists
    if !wiki_root.is_dir() {
        return Err(AideMemoError::InvalidInput(format!(
            "Wiki root '{}' is not a directory",
            wiki_root.display()
        )));
    }

    let mut steps = Vec::new();

    // 2. Ensure the store directory exists
    let step_t0 = Instant::now();
    if let Some(parent) = store_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AideMemoError::Internal(format!("failed to create store dir: {}", e)))?;
    }
    steps.push(InitStep {
        name: "store_dir".to_string(),
        status: "ok".to_string(),
        detail: store_path.display().to_string(),
        elapsed_ms: step_t0.elapsed().as_millis() as u64,
    });

    // 3. Open (or create) the store
    let step_t0 = Instant::now();
    let wiki = AideMemo::open(store_path, config.clone())?;
    steps.push(InitStep {
        name: "store_open".to_string(),
        status: "ok".to_string(),
        detail: store_path.display().to_string(),
        elapsed_ms: step_t0.elapsed().as_millis() as u64,
    });

    // 4. Ingest if not skipped
    let stats = if no_ingest {
        steps.push(InitStep {
            name: "ingest".to_string(),
            status: "skipped".to_string(),
            detail: "--no-ingest".to_string(),
            elapsed_ms: 0,
        });
        None
    } else {
        let step_t0 = Instant::now();
        let s = wiki.ingest(&wiki_root, false)?;
        steps.push(InitStep {
            name: "ingest".to_string(),
            status: "ok".to_string(),
            detail: format!(
                "{} files, +{} entities, +{} facts, +{} relations",
                s.files_scanned, s.entities_added, s.facts_added, s.relations_added
            ),
            elapsed_ms: step_t0.elapsed().as_millis() as u64,
        });
        Some(s)
    };

    if let Some(target) = agent.as_deref() {
        steps.extend(run_agent_setup(
            target,
            agent_force,
            source_id.as_deref(),
            actor_id.as_deref(),
            config.store.backend.as_str(),
            store_path,
        ));
    }

    let report = InitReport {
        store_path: store_path.display().to_string(),
        wiki_root: wiki_root.display().to_string(),
        no_ingest,
        agent,
        source_id,
        actor_id,
        ingest: stats.clone(),
        steps,
        elapsed_ms: started.elapsed().as_millis() as u64,
    };

    if json {
        return crate::to_pretty_json(&report, "init");
    }

    // 5. Print summary
    let mut out = format!("AideMemo initialized at {}\n", store_path.display());
    out.push_str(&format!("Wiki root: {}\n\n", wiki_root.display()));

    if let Some(stats) = stats {
        out.push_str(&format_summary(&stats));
        out.push_str("\nQuick start:\n");
        out.push_str("  aidememo entity list\n");
        out.push_str("  aidememo traverse <entity> --depth 2\n");
        out.push_str("  aidememo search <query>\n");
    } else {
        out.push_str("Store created (ingest skipped).\n");
        out.push_str("Run `aidememo ingest <wiki-root>` when ready.\n");
    }
    if report.agent.is_some() {
        out.push_str("\nAgent setup:\n");
        for step in &report.steps {
            if step.name.starts_with("agent_") {
                out.push_str(&format!(
                    "  {}: {} ({} ms) — {}\n",
                    step.name, step.status, step.elapsed_ms, step.detail
                ));
            }
        }
    }

    Ok(out)
}

#[derive(Debug, serde::Serialize)]
struct InitStep {
    name: String,
    status: String,
    detail: String,
    elapsed_ms: u64,
}

#[derive(Debug, serde::Serialize)]
struct InitReport {
    store_path: String,
    wiki_root: String,
    no_ingest: bool,
    agent: Option<String>,
    source_id: Option<String>,
    actor_id: Option<String>,
    ingest: Option<IngestStats>,
    steps: Vec<InitStep>,
    elapsed_ms: u64,
}

fn run_agent_setup(
    target: &str,
    force: bool,
    source_id: Option<&str>,
    actor_id: Option<&str>,
    storage_backend: &str,
    store_path: &Path,
) -> Vec<InitStep> {
    let mut steps = Vec::new();

    let skill_supported =
        find_target(target).is_some_and(|spec| !matches!(spec.skill, SkillSpec::None));
    if skill_supported {
        let t0 = Instant::now();
        let result = crate::cmd::skill::run_skill(
            SkillSub::Install {
                target: target.to_string(),
                dest: None,
                force,
                list_targets: false,
            },
            false,
        );
        steps.push(step_from_result("agent_skill_install", result, t0));
    } else {
        steps.push(InitStep {
            name: "agent_skill_install".to_string(),
            status: "skipped".to_string(),
            detail: format!("{target} has no bundled skill install target"),
            elapsed_ms: 0,
        });
    }

    if target == "pi" {
        steps.push(InitStep {
            name: "agent_mcp_install".to_string(),
            status: "skipped".to_string(),
            detail: "pi does not support MCP; skill install is the integration path".to_string(),
            elapsed_ms: 0,
        });
    } else {
        let t0 = Instant::now();
        let result = crate::cmd::mcp_install::run_mcp_install(
            McpInstallSub {
                target: target.to_string(),
                force,
                print: false,
                list_targets: false,
                no_verify: true,
                source_id: source_id.map(str::to_string),
                actor_ids: actor_id.map(str::to_string).into_iter().collect(),
                codex_homes: Vec::new(),
            },
            false,
            storage_backend,
            store_path,
        );
        steps.push(step_from_result("agent_mcp_install", result, t0));
    }

    steps
}

fn step_from_result(
    name: &str,
    result: Result<String, AideMemoError>,
    started: Instant,
) -> InitStep {
    match result {
        Ok(detail) => InitStep {
            name: name.to_string(),
            status: "ok".to_string(),
            detail: first_line(&detail),
            elapsed_ms: started.elapsed().as_millis() as u64,
        },
        Err(e) => InitStep {
            name: name.to_string(),
            status: "error".to_string(),
            detail: e.to_string(),
            elapsed_ms: started.elapsed().as_millis() as u64,
        },
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").to_string()
}

fn format_summary(stats: &IngestStats) -> String {
    let mut lines = vec![];
    if stats.entities_added > 0 || stats.relations_added > 0 || stats.facts_added > 0 {
        lines.push(format!(
            "Ingested {} files: +{} entities, +{} relations, +{} facts",
            stats.files_scanned, stats.entities_added, stats.relations_added, stats.facts_added
        ));
    } else if stats.files_scanned == 0 {
        lines.push("No .md files found in wiki root.".to_string());
    }
    if stats.entities_updated > 0 {
        lines.push(format!(
            "  ({} entities refreshed from frontmatter)",
            stats.entities_updated
        ));
    }
    if !stats.errors.is_empty() {
        lines.push(format!("  {} parse errors (see logs)", stats.errors.len()));
        for e in stats.errors.iter().take(3) {
            lines.push(format!("    - {}", e));
        }
    }
    lines.join("\n")
}
