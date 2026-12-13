//! CLI command definitions using bpaf.

use bpaf::*;
use std::path::PathBuf;

pub mod artifacts;
pub mod auth;
pub mod mcp;
pub mod memory;
pub mod ops;
mod parsers;
pub mod setup;
pub(crate) mod targets;
pub mod workflow;

pub use mcp::{mcp_install, mcp_serve, mcp_stdio, mcp_tools};
pub use memory::{analytics, edit, feedback, graph, project, recent};
pub use ops::{bench, daemon, memprobe, model, sharing, watch};
pub use parsers::fact::FactSub;
pub use parsers::handoff::HandoffSub;
pub use parsers::misc::{
    AutoRelateSub, BackupSub, BranchSub, ConfigSub, ConsolidateSub, EntitySub, ExportSub,
    ExtractSub, ImportSub, IngestSub, LintSub, OverviewSub, PathSub, ProfileSub, QuerySub,
    SearchSub, StatsSub, SyncSub, TraverseSub, VectorRebuildSub, WorkflowSub,
};
pub use parsers::session::{SessionHandoffArgs, SessionSub};
pub use setup::{adapt, completions, doctor, init, installation, skill};
pub use workflow::{handoff, pending, rex, worker_lane};

pub use adapt::AdaptSub;
pub use analytics::AnalyticsCommand;
pub use bench::BenchSub;
pub use completions::CompletionsSub;
pub use doctor::DoctorSub;
pub use edit::EditSub;
pub use feedback::FeedbackSub;
pub use graph::GraphSub;
pub use init::InitSub;
pub use installation::InstallationSub;
pub use mcp_install::McpInstallSub;
pub use mcp_serve::McpSub;
pub use mcp_stdio::McpStdioSub;
pub use model::ModelSub;
pub use pending::PendingSub;
pub use project::ProjectSub;
pub use recent::RecentSub;
pub use skill::SkillSub;
pub use watch::WatchSub;

#[derive(Debug, Clone)]
pub struct Args {
    pub store_path: Option<PathBuf>,
    pub store_backend: Option<String>,
    pub project: Option<String>,
    pub json: bool,
    pub command: Command,
}

#[derive(Debug, Clone)]
pub enum Command {
    Entity(EntitySub),
    Fact(FactSub),
    Traverse(TraverseSub),
    Path(PathSub),
    Search(SearchSub),
    Query(QuerySub),
    Lint(LintSub),
    Doctor(DoctorSub),
    Recent(RecentSub),
    Edit(EditSub),
    Graph(GraphSub),
    Project(ProjectSub),
    Bench(BenchSub),
    Skill(SkillSub),
    Backup(BackupSub),
    Branch(BranchSub),
    Export(ExportSub),
    Import(ImportSub),
    Stats(StatsSub),
    Ingest(IngestSub),
    Sync(SyncSub),
    Config(ConfigSub),
    Model(ModelSub),
    Feedback(FeedbackSub),
    Adapt(AdaptSub),
    Init(InitSub),
    Installation(InstallationSub),
    Watch(WatchSub),
    McpServe(McpSub),
    Mcp(McpStdioSub),
    McpInstall(McpInstallSub),
    Completions(CompletionsSub),
    Pending(PendingSub),
    VectorRebuild(VectorRebuildSub),
    Daemon(daemon::DaemonSub),
    Extract(ExtractSub),
    Session(SessionSub),
    Handoff(Box<HandoffSub>),
    Workflow(WorkflowSub),
    Profile(ProfileSub),
    AutoRelate(AutoRelateSub),
    Overview(OverviewSub),
    Consolidate(ConsolidateSub),
    Analytics(analytics::AnalyticsCommand),
    Auth(auth::AuthSub),
    Rex(rex::RexSub),
}

pub fn build_cli() -> OptionParser<Args> {
    let store_path = long("store")
        .short('s')
        .help("Path to the AideMemo store file (overrides --project and config)")
        .argument::<PathBuf>("PATH")
        .optional();

    let project = long("project")
        .short('P')
        .help("Use a registered project (see `aidememo project list`)")
        .argument::<String>("NAME")
        .optional();

    let store_backend = long("backend")
        .help("Storage backend override for this invocation: sqlite or libsqlite")
        .argument::<String>("NAME")
        .optional();

    let json = long("json")
        .short('j')
        .help("Output JSON for read commands (entity, fact, search, traverse, path, stats, lint)")
        .switch();

    let command = parsers::command_parser();

    construct!(Args {
        store_path,
        store_backend,
        project,
        json,
        command,
    })
    .to_options()
    .descr("AideMemo: Structured index engine for LLM wikis")
    .version(env!("CARGO_PKG_VERSION"))
}

pub(crate) fn internal_err(ctx: &str, err: impl std::fmt::Display) -> aidememo_core::AideMemoError {
    aidememo_core::AideMemoError::Internal(format!("{ctx}: {err}"))
}

pub(crate) fn expand_home(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    if raw == "~"
        && let Some(home) = dirs::home_dir()
    {
        return home;
    }
    PathBuf::from(raw)
}

pub(crate) fn output_detail(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !stderr.is_empty() {
        stderr
    } else {
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }
}

pub(crate) fn single_line_preview(text: &str, max_chars: usize, ellipsis: &str) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for ch in normalized.chars().take(max_chars) {
        out.push(ch);
    }
    if normalized.chars().count() > max_chars {
        out.push_str(ellipsis);
    }
    out
}
