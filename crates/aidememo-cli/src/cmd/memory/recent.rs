//! `aidememo recent` — discover what changed lately.
//!
//! Sugar on top of `aidememo fact list --last <duration>` with friendlier defaults.

use aidememo_core::{AideMemo, AideMemoError, Config, FactListOpts};
use bpaf::*;
use std::path::Path;

use crate::cmd::Command;
use crate::output;

#[derive(Debug, Clone, Bpaf)]
pub struct RecentSub {
    /// Max facts to return (default 20)
    #[bpaf(long("limit"), short('n'), argument("N"))]
    pub limit: Option<usize>,
    /// Filter by fact type (decision, pattern, …)
    #[bpaf(long("type"), short('t'), argument("TYPE"))]
    pub fact_type: Option<String>,
    /// Window from now: 30d, 12h, 4w (default 7d)
    #[bpaf(long("last"), argument("DURATION"))]
    pub last: Option<String>,
    /// Output as JSON
    #[bpaf(long("json"), short('j'), switch)]
    pub json: bool,
}

pub fn recent_command() -> impl Parser<Command> {
    recent_sub()
        .map(Command::Recent)
        .to_options()
        .command("recent")
        .help("Show recently added/updated facts")
}

pub fn run_recent(
    store_path: &Path,
    config: Config,
    sub: RecentSub,
    global_json: bool,
    source_id: Option<String>,
) -> Result<String, AideMemoError> {
    // Default to last 7 days if user didn't specify.
    let last = sub.last.unwrap_or_else(|| "7d".to_string());

    // Daemon discovery — same pattern as `aidememo search`/`aidememo query`.
    // The aidememo_recent MCP tool returns {"facts": [...]} JSON; we print
    // it verbatim. Local `--type` filter falls through to the
    // in-process path below because the tool doesn't expose it
    // (the tool is the daemon's surface, not a 1:1 of the CLI).
    let current_only = crate::cmd::project::current_only(&config, source_id.as_deref());
    if sub.fact_type.is_none()
        && let Some(via) =
            crate::cmd::daemon::registered_endpoint(store_path, &config.store.backend)
    {
        tracing::debug!(via = %via, "auto-discovered daemon for recent");
        return run_recent_via_daemon(
            &via,
            sub.limit.unwrap_or(20),
            &last,
            source_id.as_deref(),
            current_only,
        );
    }

    let wiki = AideMemo::open(store_path, config)?;
    let since = crate::resolve_since(None, Some(&last))?;

    let opts = FactListOpts {
        fact_type: crate::parse_fact_type(sub.fact_type),
        entity_id: None,
        min_confidence: None,
        source_id,
        limit: Some(sub.limit.unwrap_or(20)),
        offset: 0,
        since,
        until: None,
        current_only,
        as_of: None,
    };
    let facts = wiki.recent_facts(opts)?;

    let format = if sub.json || global_json {
        output::Format::Json
    } else {
        output::Format::Table
    };
    output::format_fact_list(&facts, &wiki, format)
}

fn run_recent_via_daemon(
    base_url: &str,
    limit: usize,
    last: &str,
    source_id: Option<&str>,
    current_only: bool,
) -> Result<String, AideMemoError> {
    crate::call_daemon_tool(
        base_url,
        "aidememo_recent",
        serde_json::json!({ "limit": limit, "last": last, "source_id": source_id, "current_only": current_only }),
    )
}
