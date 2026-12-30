//! Command dispatch facade for the AideMemo CLI.

use aidememo_core::{AideMemoError, Config};
use std::path::{Path, PathBuf};

use crate::cmd::{self, Args, Command};

mod fact;
mod handoff;
mod runtime;
mod session;
mod sync;
mod sync_admin;
mod wiki;

pub fn run(args: Args) -> Result<(), AideMemoError> {
    let (config, store_path) = load_and_resolve_store(&args)?;
    let store_backend = config.store.backend.clone();

    match dispatch_command(args.command, &store_path, config, args.json) {
        Ok(output) => {
            println!("{}", output);
            Ok(())
        }
        Err(e) => {
            maybe_print_daemon_lock_hint(&e, &store_path, &store_backend);
            Err(e)
        }
    }
}

fn load_and_resolve_store(args: &Args) -> Result<(Config, PathBuf), AideMemoError> {
    let mut config =
        Config::load().map_err(|e| AideMemoError::InvalidInput(format!("loading config: {e}")))?;

    if let Some(backend) = args
        .store_backend
        .as_deref()
        .map(str::trim)
        .filter(|backend| !backend.is_empty())
        && let Err(e) = config.set("store.backend", backend)
    {
        return Err(AideMemoError::InvalidInput(format!(
            "setting backend override: {e}"
        )));
    }

    let store_path = if let Some(path) = args.store_path.clone() {
        path
    } else if let Some(project) = &args.project {
        config.project_path(project).ok_or_else(|| {
            AideMemoError::InvalidInput(format!(
                "project '{}' not registered. Run `aidememo project list`.",
                project
            ))
        })?
    } else {
        config.default_store_path()
    };

    Ok((config, store_path))
}

fn dispatch_command(
    command: Command,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    match command {
        Command::Entity(_)
        | Command::Fact(_)
        | Command::Traverse(_)
        | Command::Path(_)
        | Command::Search(_)
        | Command::Query(_)
        | Command::Lint(_)
        | Command::Recent(_)
        | Command::Edit(_)
        | Command::Graph(_)
        | Command::Overview(_)
        | Command::Extract(_)
        | Command::AutoRelate(_)
        | Command::Consolidate(_) => dispatch_knowledge(command, store_path, config, json),
        Command::Session(_)
        | Command::Handoff(_)
        | Command::Workflow(_)
        | Command::Profile(_)
        | Command::Pending(_)
        | Command::Rex(_) => dispatch_workflow(command, store_path, config, json),
        Command::Backup(_)
        | Command::Branch(_)
        | Command::Export(_)
        | Command::Import(_)
        | Command::Stats(_)
        | Command::Ingest(_)
        | Command::Sync(_)
        | Command::VectorRebuild(_)
        | Command::Config(_)
        | Command::Model(_) => dispatch_store_admin(command, store_path, config, json),
        Command::Doctor(_)
        | Command::Project(_)
        | Command::Bench(_)
        | Command::Skill(_)
        | Command::Feedback(_)
        | Command::Adapt(_)
        | Command::Init(_)
        | Command::Installation(_)
        | Command::Completions(_) => dispatch_setup(command, store_path, config, json),
        _ => dispatch_ops(command, store_path, config, json),
    }
}

fn dispatch_knowledge(
    command: Command,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    match command {
        Command::Entity(sub) => wiki::handle_entity(store_path, config, sub, json),
        Command::Fact(sub) => fact::handle_fact(store_path, config, sub, json),
        Command::Traverse(sub) => wiki::handle_traverse(store_path, config, sub, json),
        Command::Path(sub) => wiki::handle_path(store_path, config, sub, json),
        Command::Search(sub) => wiki::handle_search(store_path, config, sub, json),
        Command::Query(sub) => wiki::handle_query(store_path, config, sub, json),
        Command::Lint(sub) => wiki::handle_lint(store_path, config, sub, json),
        Command::Recent(sub) => {
            let source = runtime::resolve_cli_source_id(None, false, store_path, &config);
            cmd::recent::run_recent(store_path, config, sub, json, source)
        }
        Command::Edit(sub) => cmd::edit::run_edit(store_path, config, sub, json),
        Command::Graph(mut sub) => {
            sub.source_id = runtime::resolve_cli_source_id(
                sub.source_id.as_deref(),
                false,
                store_path,
                &config,
            );
            cmd::graph::run_graph(store_path, config, sub)
        }
        Command::Overview(sub) => wiki::handle_overview(store_path, config, sub, json),
        Command::Extract(sub) => wiki::handle_extract(store_path, config, sub, json),
        Command::AutoRelate(sub) => wiki::handle_auto_relate(store_path, config, sub),
        Command::Consolidate(sub) => sync_admin::handle_consolidate(store_path, config, sub, json),
        _ => unreachable!(),
    }
}

fn dispatch_workflow(
    command: Command,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    match command {
        Command::Session(sub) => session::handle_session(store_path, config, sub, json),
        Command::Handoff(sub) => handoff::handle_handoff(store_path, config, *sub, json),
        Command::Workflow(sub) => session::handle_workflow(store_path, config, sub, json),
        Command::Profile(sub) => session::handle_profile(store_path, config, sub, json),
        Command::Pending(sub) => cmd::pending::run_pending(sub, store_path, config, json),
        Command::Rex(cmd::rex::RexSub::Sync) => sync::handle_rex_sync(store_path, config, json),
        Command::Rex(cmd::rex::RexSub::Setup {
            memory,
            force,
            print,
            no_agents,
            all_agents,
            keep_store,
        }) => cmd::setup::rex_bootstrap::run_rex_setup(
            store_path,
            config,
            cmd::setup::rex_bootstrap::RexSetupArgs {
                memory,
                lua_module: include_str!("../../assets/rex/aidememo.lua"),
                lua_events: include_str!("../../assets/rex/aidememo-events.lua"),
                force,
                print,
                no_agents,
                all_agents,
                keep_store,
                json,
            },
        ),
        Command::Rex(sub) => cmd::rex::run_rex(sub, store_path, config, json),
        _ => unreachable!(),
    }
}

fn dispatch_store_admin(
    command: Command,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    match command {
        Command::Backup(sub) => sync_admin::handle_backup(store_path, config, sub, json),
        Command::Branch(sub) => sync_admin::handle_branch(store_path, config, sub, json),
        Command::Export(sub) => sync_admin::handle_export(store_path, config, sub),
        Command::Import(sub) => sync_admin::handle_import(store_path, config, sub),
        Command::Stats(sub) => sync_admin::handle_stats(store_path, config, sub, json),
        Command::Ingest(sub) => sync_admin::handle_ingest(store_path, config, sub),
        Command::Sync(sub) => sync::handle_sync(store_path, config, sub, json),
        Command::VectorRebuild(sub) => sync_admin::handle_vector_rebuild(store_path, config, sub),
        Command::Config(sub) => sync_admin::handle_config(config, sub),
        Command::Model(sub) => sync_admin::handle_model(config, sub),
        _ => unreachable!(),
    }
}

fn dispatch_setup(
    command: Command,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    match command {
        Command::Doctor(sub) => cmd::doctor::run_doctor(store_path, config, sub, json),
        Command::Project(sub) => cmd::project::run_project(config, sub),
        Command::Bench(sub) => cmd::bench::run_bench(store_path, config, sub, json),
        Command::Skill(sub) => cmd::skill::run_skill(sub, json),
        Command::Feedback(sub) => cmd::feedback::run_feedback(store_path, config, sub),
        Command::Adapt(sub) => cmd::adapt::run_adapt(store_path, config, sub),
        Command::Init(sub) => cmd::init::run_init(sub, store_path, config, json),
        Command::Installation(sub) => cmd::installation::run_installation(config, sub, json),
        Command::Completions(sub) => cmd::completions::run_completions(sub),
        _ => unreachable!(),
    }
}

fn dispatch_ops(
    command: Command,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    match command {
        Command::Watch(sub) => {
            cmd::watch::run_watch(sub.wiki_root, store_path, config, sub.interval, sub.search)
        }
        Command::McpServe(sub) => {
            let path = sub.wiki_root.unwrap_or_else(|| store_path.to_path_buf());
            cmd::mcp_serve::run_mcp_serve(
                sub.port,
                sub.bind,
                sub.auth_token,
                sub.auth_token_file,
                sub.auth_bindings_file,
                path,
                config,
            )
        }
        Command::Mcp(sub) => {
            let path = sub.wiki_root.unwrap_or_else(|| store_path.to_path_buf());
            if let Some(action) = sub.shared {
                #[cfg(unix)]
                return cmd::mcp::shared::manage(&path, config, &action)
                    .map_err(|e| AideMemoError::Internal(format!("shared MCP: {e:#}")));
                #[cfg(not(unix))]
                return Err(AideMemoError::Internal(format!(
                    "shared MCP ({action}) requires Unix"
                )));
            }
            cmd::mcp_stdio::run_mcp(path, config)
        }
        Command::McpInstall(sub) => {
            cmd::mcp_install::run_mcp_install(sub, json, &config.store.backend, store_path)
        }
        Command::Daemon(sub) => {
            cmd::daemon::run_daemon(sub, store_path.to_path_buf(), config.store.backend)
        }
        Command::Analytics(sub) => sync_admin::handle_analytics(store_path, config, sub, json),
        Command::Auth(sub) => cmd::auth::run_auth(sub),
        _ => unreachable!(),
    }
}

fn maybe_print_daemon_lock_hint(e: &AideMemoError, store_path: &Path, store_backend: &str) {
    let msg = e.to_string();
    if !(msg.contains("Database already open") || msg.contains("Cannot acquire lock")) {
        return;
    }
    use cmd::daemon::RegistryState;
    match cmd::daemon::registry_state(store_path, store_backend) {
        RegistryState::Healthy(reg) => {
            eprintln!(
                "Hint: an AideMemo daemon is running on port {} and is holding this \
                 store's lock. The CLI auto-dispatches read commands + \
                 fact-add through it; commands not yet daemon-aware will \
                 collide. Stop the daemon (`aidememo daemon stop`) if you need \
                 local access, or use the daemon-aware command.",
                reg.port
            );
        }
        RegistryState::StaleRegistry => {
            eprintln!(
                "Hint: ~/.aidememo/daemon.json exists but the daemon isn't \
                 responding. Run `aidememo daemon status` to inspect, or \
                 `aidememo daemon stop` to clear the stale registry."
            );
        }
        RegistryState::None => {}
    }
}
