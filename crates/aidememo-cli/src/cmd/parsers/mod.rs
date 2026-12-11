//! bpaf parser builders and shared combinators for CLI subcommands.

use bpaf::*;

use crate::cmd::{
    Command, adapt, analytics, auth, bench, completions, daemon, doctor, edit, feedback, graph,
    init, installation, mcp_install, mcp_serve, mcp_stdio, model, pending, project, recent, rex,
    skill, watch,
};

pub(super) mod fact;
pub(super) mod handoff;
pub(super) mod misc;
pub(super) mod session;

pub(super) fn singleton_list(
    parser: impl Parser<Option<String>>,
) -> impl Parser<Option<Vec<String>>> {
    parser.map(|value| value.map(|value| vec![value]))
}

pub(super) fn source_id_opt() -> impl Parser<Option<String>> {
    long("source-id")
        .help("Optional source namespace / tenant / upstream id")
        .argument::<String>("SOURCE_ID")
        .optional()
}

pub(super) fn actor_id_opt() -> impl Parser<Option<String>> {
    long("actor-id")
        .help("Account/installation alias; falls back to AIDEMEMO_ACTOR_ID")
        .argument::<String>("ACTOR_ID")
        .optional()
}

pub(super) fn json_flag() -> impl Parser<bool> {
    long("json").help("Emit JSON output").switch()
}

pub(super) fn json_short_flag() -> impl Parser<bool> {
    long("json").short('j').help("Output as JSON").switch()
}

pub(super) fn dry_run_flag() -> impl Parser<bool> {
    long("dry-run")
        .help("Evaluate without mutating the store")
        .switch()
}

pub(super) fn limit_opt() -> impl Parser<Option<usize>> {
    long("limit")
        .short('l')
        .help("Maximum number of results")
        .argument::<usize>("LIMIT")
        .optional()
}

pub(super) fn entities_opt() -> impl Parser<Option<Vec<String>>> {
    singleton_list(
        long("entities")
            .short('e')
            .help("Entity names (comma-separated)")
            .argument::<String>("ENTITIES")
            .optional(),
    )
}

pub(super) fn tags_opt() -> impl Parser<Option<Vec<String>>> {
    singleton_list(
        long("tags")
            .short('g')
            .help("Tags (comma-separated)")
            .argument::<String>("TAGS")
            .optional(),
    )
}

pub(super) fn aliases_opt() -> impl Parser<Option<Vec<String>>> {
    singleton_list(
        long("aliases")
            .short('a')
            .help("Aliases (comma-separated)")
            .argument::<String>("ALIASES")
            .optional(),
    )
}

pub(super) fn since_opt() -> impl Parser<Option<String>> {
    long("since")
        .help("Lower-bound date (YYYY-MM-DD or RFC3339)")
        .argument::<String>("DATE")
        .optional()
}

pub(super) fn until_opt() -> impl Parser<Option<String>> {
    long("until")
        .help("Upper-bound date (YYYY-MM-DD or RFC3339)")
        .argument::<String>("DATE")
        .optional()
}

pub(super) fn last_opt() -> impl Parser<Option<String>> {
    long("last")
        .help("Relative window from now: e.g. 30d, 12h, 4w")
        .argument::<String>("DURATION")
        .optional()
}

pub(super) fn as_of_opt() -> impl Parser<Option<String>> {
    long("as-of")
        .help("Restrict to facts current at this date (YYYY-MM-DD or RFC3339)")
        .argument::<String>("DATE")
        .optional()
}

pub(super) fn subcmd<T: 'static>(
    parser: impl Parser<T> + 'static,
    wrap: fn(T) -> Command,
    name: &'static str,
    help: &'static str,
) -> impl Parser<Command> {
    parser.map(wrap).to_options().command(name).help(help)
}

fn short_subcmd<T: 'static>(
    parser: impl Parser<T> + 'static,
    wrap: fn(T) -> Command,
    name: &'static str,
    short: char,
    help: &'static str,
) -> impl Parser<Command> {
    parser
        .map(wrap)
        .to_options()
        .command(name)
        .short(short)
        .help(help)
}

pub(super) fn command_parser() -> impl Parser<Command> {
    let entity_cmd = short_subcmd(
        misc::entity_sub(),
        Command::Entity,
        "entity",
        'e',
        "Entity management commands",
    );
    let fact_cmd = fact::fact_command();
    let traverse_cmd = short_subcmd(
        misc::traverse_sub(),
        Command::Traverse,
        "traverse",
        't',
        "Traverse the entity graph",
    );
    let path_cmd = short_subcmd(
        misc::path_sub(),
        Command::Path,
        "path",
        'p',
        "Find a path between two entities",
    );
    let search_cmd = short_subcmd(
        misc::search_sub(),
        Command::Search,
        "search",
        's',
        "Search facts (use --all-projects for cross-project)",
    );
    let query_cmd = short_subcmd(
        misc::query_sub(),
        Command::Query,
        "query",
        'q',
        "Unified context fetch (naive/local/hybrid/global modes)",
    );
    let lint_cmd = subcmd(
        misc::lint_sub(),
        Command::Lint,
        "lint",
        "Check graph health",
    );
    let doctor_cmd = doctor::doctor_command();
    let recent_cmd = recent::recent_command();
    let edit_cmd = edit::edit_command();
    let graph_cmd = graph::graph_command();
    let project_cmd = project::project_command();
    let bench_cmd = bench::bench_command();
    let skill_cmd = skill::skill_command();
    let backup_cmd = subcmd(
        misc::backup_sub(),
        Command::Backup,
        "backup",
        "Create or restore SQLite snapshot backups. S3 targets require the `s3` feature.",
    );
    let branch_cmd = subcmd(
        misc::branch_sub(),
        Command::Branch,
        "branch",
        "Push or merge append-only memory branch logs. S3 targets require the `s3` feature.",
    );
    let export_cmd = subcmd(
        misc::export_sub(),
        Command::Export,
        "export",
        "Export data to JSONL",
    );
    let import_cmd = subcmd(
        misc::import_sub(),
        Command::Import,
        "import",
        "Import data from JSONL",
    );
    let stats_cmd = subcmd(
        pure(misc::StatsSub),
        Command::Stats,
        "stats",
        "Show store statistics",
    );
    let ingest_cmd = subcmd(
        misc::ingest_sub(),
        Command::Ingest,
        "ingest",
        "Ingest wiki files",
    );
    let sync_cmd = subcmd(
        misc::sync_sub(),
        Command::Sync,
        "sync",
        "Sync the local store (ingest <DIR>, pull <URL>, status [URL])",
    );
    let config_cmd = misc::config_command();
    let model_cmd = model::model_command();
    let feedback_cmd = feedback::feedback_command();
    let adapt_cmd = adapt::adapt_command();
    let init_cmd = init::init_command();
    let installation_cmd = installation::installation_command();
    let agent_cmd = installation::agent_command();
    let watch_cmd = watch::watch_command();
    let mcp_serve_cmd = mcp_serve::mcp_serve_command();
    let mcp_cmd = mcp_stdio::mcp_command();
    let mcp_install_cmd = mcp_install::mcp_install_command();
    let completions_cmd = completions::completions_command();
    let pending_cmd = pending::pending_command();
    let vector_rebuild_cmd = subcmd(
        misc::vector_rebuild_sub(),
        Command::VectorRebuild,
        "vector-rebuild",
        "Rebuild the HNSW vector index from scratch",
    );
    let daemon_cmd = daemon::daemon_command();
    let extract_cmd = subcmd(
        misc::extract_sub(),
        Command::Extract,
        "extract",
        "Conversation / text → candidate facts (preview by default, --apply to persist)",
    );
    let session_cmd = session::session_command();
    let handoff_cmd = handoff::handoff_command();
    let workflow_cmd = subcmd(
        misc::workflow_sub(),
        Command::Workflow,
        "workflow",
        "Workflow-trigger helpers for issue/PR/automation driven agents",
    );
    let profile_cmd = subcmd(
        misc::profile_sub(),
        Command::Profile,
        "profile",
        "Read-only profile artifacts derived from typed facts",
    );
    let auto_relate_cmd = subcmd(
        misc::auto_relate_sub(),
        Command::AutoRelate,
        "auto-relate",
        "Discover entity-to-entity `related` edges from semantic similarity between facts",
    );
    let overview_cmd = subcmd(
        misc::overview_sub(),
        Command::Overview,
        "overview",
        "First-impression snapshot of the wiki",
    );
    let consolidate_cmd = subcmd(
        misc::consolidate_sub(),
        Command::Consolidate,
        "consolidate",
        "Periodic memory-lifecycle pass: semantic dedup + per-type TTL + GAC",
    );
    let analytics_cmd = subcmd(
        analytics::analytics_command(),
        Command::Analytics,
        "analytics",
        "Run SQLite analytics queries and reports",
    );
    let auth_cmd = auth::auth_command();
    let rex_cmd = subcmd(
        rex::rex_sub_parser(),
        Command::Rex,
        "rex",
        "Manage Rex terminal bindings, live wakeup, and Lua integration",
    );
    construct!([
        entity_cmd,
        fact_cmd,
        traverse_cmd,
        path_cmd,
        search_cmd,
        query_cmd,
        lint_cmd,
        doctor_cmd,
        recent_cmd,
        edit_cmd,
        graph_cmd,
        project_cmd,
        bench_cmd,
        skill_cmd,
        backup_cmd,
        branch_cmd,
        export_cmd,
        import_cmd,
        stats_cmd,
        ingest_cmd,
        sync_cmd,
        config_cmd,
        model_cmd,
        feedback_cmd,
        adapt_cmd,
        init_cmd,
        installation_cmd,
        agent_cmd,
        watch_cmd,
        mcp_serve_cmd,
        mcp_cmd,
        mcp_install_cmd,
        completions_cmd,
        pending_cmd,
        vector_rebuild_cmd,
        daemon_cmd,
        extract_cmd,
        session_cmd,
        handoff_cmd,
        workflow_cmd,
        profile_cmd,
        auto_relate_cmd,
        overview_cmd,
        consolidate_cmd,
        analytics_cmd,
        auth_cmd,
        rex_cmd,
    ])
}
