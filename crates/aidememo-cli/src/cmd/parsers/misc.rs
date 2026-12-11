//! Parser definitions for entity, search, graph, lifecycle, and admin commands.

use bpaf::*;
use std::path::PathBuf;

use super::{
    actor_id_opt, aliases_opt, as_of_opt, dry_run_flag, json_flag, json_short_flag, last_opt,
    limit_opt, since_opt, source_id_opt, tags_opt, until_opt,
};
use crate::cmd::Command;

#[derive(Debug, Clone, Bpaf)]
pub struct ExtractSub {
    /// Persist every surviving candidate via fact_add (otherwise preview only)
    #[bpaf(long("apply"), switch)]
    pub apply: bool,
    /// Drop candidates below this score (0.0-1.0, default 0.5)
    #[bpaf(long("min-confidence"), argument("F"))]
    pub min_confidence: Option<f32>,
    /// Cap on candidates returned (default 20)
    #[bpaf(long("max-candidates"), argument("N"))]
    pub max_candidates: Option<usize>,
    /// Use the configured LLM extractor (extract.provider) instead of the heuristic
    #[bpaf(long("llm"), switch)]
    pub llm: bool,
    /// Read text from stdin instead of the TEXT positional
    #[bpaf(long("from-stdin"), switch)]
    pub from_stdin: bool,
    #[bpaf(positional("TEXT"))]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Bpaf)]
pub enum BackupSub {
    /// Create a SQLite snapshot backup and manifest
    #[bpaf(command("create"))]
    Create {
        #[bpaf(external(json_flag))]
        json: bool,
        /// Local backup directory or S3 prefix (s3://bucket/prefix)
        #[bpaf(positional("DESTINATION"))]
        destination: String,
    },
    /// Restore a SQLite snapshot backup into the selected --store path
    #[bpaf(command("restore"))]
    Restore {
        /// Replace an existing target store during restore
        #[bpaf(long("force"), short('f'), switch)]
        force: bool,
        #[bpaf(external(json_flag))]
        json: bool,
        /// Local backup directory or S3 prefix (s3://bucket/prefix)
        #[bpaf(positional("SOURCE"))]
        source: String,
    },
}

#[derive(Debug, Clone, Bpaf)]
pub enum BranchSub {
    /// Export this store's branch segment to a shared branch-log location
    #[bpaf(command("push"))]
    Push {
        /// Branch id for this agent or worker (ASCII letters, digits, '.', '-', '_')
        #[bpaf(long("branch"), short('b'), argument("ID"))]
        branch: String,
        /// Baseline backup directory or S3 prefix
        #[bpaf(long("base"), argument("BACKUP"))]
        base: Option<String>,
        #[bpaf(external(json_flag))]
        json: bool,
        /// Local branch-log directory or S3 prefix (s3://bucket/prefix)
        #[bpaf(positional("DESTINATION"))]
        destination: String,
    },
    /// Verify and import branch segments from a shared branch-log location
    #[bpaf(command("merge"))]
    Merge {
        /// Merge only this branch id. Omit to merge every branch under SOURCE.
        #[bpaf(long("branch"), short('b'), argument("ID"))]
        branch: Option<String>,
        #[bpaf(external(json_flag))]
        json: bool,
        /// Local branch-log directory or S3 prefix (s3://bucket/prefix)
        #[bpaf(positional("SOURCE"))]
        source: String,
    },
}

#[derive(Debug, Clone, Bpaf)]
pub enum ProfileSub {
    /// Generate a read-only project_profile.md artifact from current typed facts
    #[bpaf(command("export"))]
    Export {
        /// Write the generated project_profile.md artifact to PATH instead of stdout
        #[bpaf(long("output"), short('o'), argument("PATH"))]
        output: Option<PathBuf>,
        #[bpaf(external(limit_opt))]
        limit: Option<usize>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        /// Include session/question facts that are normally excluded from project profiles
        #[bpaf(long("include-sessions"), switch)]
        include_sessions: bool,
    },
}

#[derive(Debug, Clone, Bpaf)]
pub enum WorkflowSub {
    /// Start a ticket/issue-driven workflow and emit an agent context pack
    #[bpaf(command("start"))]
    Start {
        /// Ticket / issue body text
        #[bpaf(long("body"), argument("TEXT"))]
        body: Option<String>,
        /// Read ticket / issue body from a file
        #[bpaf(long("body-file"), argument("PATH"))]
        body_file: Option<PathBuf>,
        /// Read ticket / issue body from stdin
        #[bpaf(long("from-stdin"), switch)]
        from_stdin: bool,
        /// Upstream workflow source, e.g. github:org/repo#123 or linear:ENG-42
        #[bpaf(long("source"), argument("SOURCE"))]
        source: Option<String>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(external(actor_id_opt))]
        actor_id: Option<String>,
        /// Prior tracked session to link with a continued_from edge
        #[bpaf(long("parent-session"), argument("SESSION_ID"))]
        parent_session_id: Option<String>,
        #[bpaf(external(limit_opt))]
        limit: Option<usize>,
        /// Graph traversal depth for the context pack
        #[bpaf(long("depth"), short('d'), argument("N"))]
        depth: Option<u32>,
        /// Max recent facts in the context pack
        #[bpaf(long("recent-limit"), argument("N"))]
        recent_limit: Option<usize>,
        /// Skip embedding-model load and use deterministic BM25-only retrieval
        #[bpaf(long("bm25-only"), switch)]
        bm25_only: bool,
        /// Hard cap for human text output
        #[bpaf(long("max-chars"), argument("N"))]
        max_chars: Option<usize>,
        #[bpaf(positional("TITLE"))]
        title: String,
    },
}

#[derive(Debug, Clone, Bpaf)]
pub enum EntitySub {
    /// Add a new entity
    #[bpaf(command("add"))]
    Add {
        /// Entity type (technology, concept, person, team)
        #[bpaf(long("type"), short('t'), argument("TYPE"))]
        entity_type: Option<String>,
        #[bpaf(external(tags_opt))]
        tags: Option<Vec<String>>,
        #[bpaf(external(aliases_opt))]
        aliases: Option<Vec<String>>,
        /// Source page path
        #[bpaf(long("source"), short('s'), argument("SOURCE"))]
        source_page: Option<String>,
        #[bpaf(positional("NAME"))]
        name: String,
    },
    /// Get an entity by name
    #[bpaf(command("get"))]
    Get {
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("NAME"))]
        name: String,
    },
    /// List entities
    #[bpaf(command("list"))]
    List {
        /// Sort by: name, fact-count, updated-at
        #[bpaf(long("sort"), argument("SORT"))]
        sort: Option<String>,
        /// Filter by entity type
        #[bpaf(long("type"), short('t'), argument("TYPE"))]
        entity_type: Option<String>,
        /// Minimum number of facts
        #[bpaf(long("min-facts"), argument("N"))]
        min_facts: Option<u32>,
        #[bpaf(external(limit_opt))]
        limit: Option<usize>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
    },
    /// Rename an entity
    #[bpaf(command("rename"))]
    Rename {
        #[bpaf(positional("OLD_NAME"))]
        old_name: String,
        #[bpaf(positional("NEW_NAME"))]
        new_name: String,
    },
    /// Manage entity aliases
    #[bpaf(command("alias"))]
    Alias {
        #[bpaf(positional("NAME"))]
        name: String,
        #[bpaf(positional("ALIAS"))]
        alias: String,
    },
    /// Delete an entity
    #[bpaf(command("delete"))]
    Delete {
        #[bpaf(positional("NAME"))]
        name: String,
    },
    /// Set the entity's compiled-truth summary (use --from-stdin or pass CONTENT)
    #[bpaf(command("describe"))]
    Describe {
        /// Read summary from stdin instead of CONTENT
        #[bpaf(long("from-stdin"), switch)]
        from_stdin: bool,
        /// Clear the existing summary
        #[bpaf(long("clear"), switch)]
        clear: bool,
        #[bpaf(positional("NAME"))]
        name: String,
        #[bpaf(positional("CONTENT"))]
        content: Option<String>,
    },
    /// Show entity page: summary + recent facts (the compiled view)
    #[bpaf(command("show"))]
    Show {
        /// Number of recent facts to include (default 5)
        #[bpaf(long("recent"), short('n'), argument("N"))]
        recent: Option<usize>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("NAME"))]
        name: String,
    },
}

#[derive(Debug, Clone, Bpaf)]
pub struct TraverseSub {
    /// Maximum traversal depth
    #[bpaf(long("depth"), short('d'), argument("DEPTH"))]
    pub depth: Option<u32>,
    #[bpaf(external(source_id_opt))]
    pub source_id: Option<String>,
    #[bpaf(positional("ENTITY"))]
    pub entity: String,
}

#[derive(Debug, Clone, Bpaf)]
pub struct PathSub {
    #[bpaf(external(source_id_opt))]
    pub source_id: Option<String>,
    #[bpaf(positional("FROM"))]
    pub from: String,
    #[bpaf(positional("TO"))]
    pub to: String,
}

#[derive(Debug, Clone, Bpaf)]
pub struct SearchSub {
    #[bpaf(external(json_short_flag))]
    pub json: bool,
    /// Search across every registered project (`aidememo project list`); merges + re-ranks
    #[bpaf(long("all-projects"), switch)]
    pub all_projects: bool,
    /// Force hybrid BM25 + semantic search (loads the embedding model)
    #[bpaf(long("hybrid"), switch)]
    pub hybrid: bool,
    /// Probe BM25 first, then use semantic search only when BM25 is weak or CJK
    #[bpaf(long("auto"), switch)]
    pub auto: bool,
    /// Force pure BM25 for this invocation, overriding search.auto_hybrid and --auto
    #[bpaf(long("bm25-only"), switch)]
    pub bm25_only: bool,
    /// Dispatch via a running `aidememo mcp-serve` daemon at this URL
    #[bpaf(long("via"), argument("URL"))]
    pub via: Option<String>,
    /// Start traversal from entity
    #[bpaf(long("traverse-from"), argument("ENTITY"))]
    pub traverse_from: Option<String>,
    /// Traversal depth for search scope
    #[bpaf(long("depth"), short('d'), argument("DEPTH"))]
    pub traverse_depth: Option<u32>,
    /// Minimum source confidence
    #[bpaf(long("min-confidence"), argument("CONFIDENCE"))]
    pub min_confidence: Option<f32>,
    #[bpaf(external(source_id_opt))]
    pub source_id: Option<String>,
    #[bpaf(external(since_opt))]
    pub since: Option<String>,
    #[bpaf(external(until_opt))]
    pub until: Option<String>,
    #[bpaf(external(last_opt))]
    pub last: Option<String>,
    #[bpaf(external(as_of_opt))]
    pub as_of: Option<String>,
    #[bpaf(external(limit_opt))]
    pub limit: Option<usize>,
    /// Also search the cold-tier archive (`<store>.cold.sqlite`)
    #[bpaf(long("include-archive"), switch)]
    pub include_archive: bool,
    #[bpaf(positional("QUERY"))]
    pub query: String,
}

#[derive(Debug, Clone, Bpaf)]
pub struct LintSub {
    #[bpaf(external(json_short_flag))]
    pub json: bool,
}

#[derive(Debug, Clone, Bpaf)]
pub struct QuerySub {
    #[bpaf(external(limit_opt))]
    pub limit: Option<usize>,
    /// Traverse depth when topic is an entity (default 2)
    #[bpaf(long("depth"), short('d'), argument("DEPTH"))]
    pub depth: Option<u32>,
    /// Recent facts to include (default 10)
    #[bpaf(long("recent-limit"), argument("N"))]
    pub recent_limit: Option<usize>,
    #[bpaf(external(last_opt))]
    pub last: Option<String>,
    /// Retrieval strategy: naive | local | hybrid (default) | global
    #[bpaf(long("mode"), short('m'), argument("MODE"))]
    pub mode: Option<String>,
    #[bpaf(external(source_id_opt))]
    pub source_id: Option<String>,
    /// Skip semantic embedding lookup for deterministic demos/hooks
    #[bpaf(long("bm25-only"), switch)]
    pub bm25_only: bool,
    #[bpaf(positional("TOPIC"))]
    pub topic: String,
}

#[derive(Debug, Clone, Bpaf)]
pub struct ExportSub {
    /// Export scope: all, entities, relations, facts
    #[bpaf(long("scope"), argument("SCOPE"))]
    pub scope: Option<String>,
    /// Output file path
    #[bpaf(long("output"), short('o'), argument("PATH"))]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Clone, Bpaf)]
pub struct ImportSub {
    #[bpaf(positional("PATH"))]
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct StatsSub;

#[derive(Debug, Clone, Bpaf)]
pub struct VectorRebuildSub {
    #[bpaf(external(json_flag))]
    pub json: bool,
    /// Skip facts with `superseded_at` set
    #[bpaf(long("current-only"), switch)]
    pub current_only: bool,
}

#[derive(Debug, Clone, Bpaf)]
pub struct AutoRelateSub {
    /// Minimum hybrid-search score to count two facts as similar (default 0.0 = off)
    #[bpaf(long("threshold"), argument("FLOAT"))]
    pub threshold: Option<f32>,
    /// Top-K similar facts to inspect per source fact (default 3)
    #[bpaf(long("top-k"), argument("N"))]
    pub top_k: Option<usize>,
    #[bpaf(external(dry_run_flag))]
    pub dry_run: bool,
    #[bpaf(external(json_flag))]
    pub json: bool,
}

#[derive(Debug, Clone, Bpaf)]
pub struct OverviewSub {
    /// Top-N entities per bucket and globally (default 10)
    #[bpaf(long("top-n"), short('n'), argument("N"))]
    pub top_n: Option<usize>,
    /// Window in days for the recent-fact-count field (default 7)
    #[bpaf(long("recent-days"), argument("DAYS"))]
    pub recent_days: Option<u64>,
    #[bpaf(external(json_flag))]
    pub json: bool,
}

#[derive(Debug, Clone, Bpaf)]
pub struct ConsolidateSub {
    /// Pairwise cosine threshold above which the older fact is superseded (default 0.85)
    #[bpaf(long("semantic-threshold"), argument("FLOAT"))]
    pub semantic_threshold: Option<f32>,
    /// Per-type TTL in days, format TYPE=DAYS (e.g. --ttl note=30)
    #[bpaf(long("ttl"), argument("TYPE=DAYS"))]
    pub ttl: Vec<String>,
    #[bpaf(external(dry_run_flag))]
    pub dry_run: bool,
    #[bpaf(external(json_flag))]
    pub json: bool,
    /// Run GAC (Geometry-Aware Consolidation) cluster-aware consolidation
    #[bpaf(long("gac"), switch)]
    pub gac: bool,
    /// θ for GAC (retrieval half-angle). Defaults to 0.85.
    #[bpaf(long("gac-theta"), argument("FLOAT"))]
    pub gac_theta: Option<f32>,
    /// Spread-cluster residual budget (0 = medoid only)
    #[bpaf(long("gac-spread-budget"), argument("N"))]
    pub gac_spread_budget: Option<usize>,
    /// Move non-representative cluster members to cold tier instead of superseding
    #[bpaf(long("gac-cold-tier"), switch)]
    pub gac_cold_tier: bool,
    /// Comma-separated fact types to skip GAC clustering
    #[bpaf(long("gac-protect"), argument("CSV"))]
    pub gac_protect: Option<String>,
}

#[derive(Debug, Clone, Bpaf)]
pub struct IngestSub {
    /// Incremental re-ingest
    #[bpaf(long("incremental"), short('i'), switch)]
    pub incremental: bool,
    #[bpaf(positional("WIKI_ROOT"))]
    pub wiki_root: PathBuf,
}

#[derive(Debug, Clone, Bpaf)]
pub enum SyncSub {
    /// Incremental markdown ingest (original `aidememo sync <DIR>` behavior)
    #[bpaf(command("ingest"))]
    Ingest {
        #[bpaf(positional("WIKI_ROOT"))]
        wiki_root: PathBuf,
    },
    /// Pull a delta from a remote `aidememo mcp-serve`
    #[bpaf(command("pull"))]
    Pull {
        /// Bearer token for the upstream
        #[bpaf(long("token"), argument("TOKEN"))]
        token: Option<String>,
        /// Path to a file holding the bearer token
        #[bpaf(long("token-file"), argument("PATH"))]
        token_file: Option<PathBuf>,
        /// Max records per pull batch (default 5000)
        #[bpaf(long("limit"), argument("N"))]
        limit: Option<usize>,
        /// Long-running mode — keep polling every N seconds
        #[bpaf(long("watch"), argument("SEC"))]
        watch: Option<u64>,
        #[bpaf(external(json_flag))]
        json: bool,
        /// Base URL of the upstream `aidememo mcp-serve`
        #[bpaf(positional("URL"))]
        url: String,
    },
    /// Push a local delta to a remote `aidememo mcp-serve`
    #[bpaf(command("push"))]
    Push {
        /// Bearer token for the upstream
        #[bpaf(long("token"), argument("TOKEN"))]
        token: Option<String>,
        /// Path to a file holding the bearer token
        #[bpaf(long("token-file"), argument("PATH"))]
        token_file: Option<PathBuf>,
        /// Max records per push batch (default 5000)
        #[bpaf(long("limit"), argument("N"))]
        limit: Option<usize>,
        #[bpaf(external(json_flag))]
        json: bool,
        /// Base URL of the upstream `aidememo mcp-serve`
        #[bpaf(positional("URL"))]
        url: String,
    },
    /// Show per-remote sync cursor + last-pull metadata
    #[bpaf(command("status"))]
    Status {
        #[bpaf(external(json_flag))]
        json: bool,
        /// Show only this remote (omit to list all remotes)
        #[bpaf(positional("URL"))]
        url: Option<String>,
    },
}

#[derive(Debug, Clone, Bpaf)]
pub enum ConfigSub {
    /// List all config
    #[bpaf(command("list"))]
    List,
    /// Get a config value
    #[bpaf(command("get"))]
    Get {
        #[bpaf(positional("KEY"))]
        key: String,
    },
    /// Set a config value
    #[bpaf(command("set"))]
    Set {
        #[bpaf(positional("KEY"))]
        key: String,
        #[bpaf(positional("VALUE"))]
        value: String,
    },
}

pub(super) fn config_command() -> impl Parser<Command> {
    super::subcmd(
        config_sub(),
        Command::Config,
        "config",
        "Configuration management",
    )
}
