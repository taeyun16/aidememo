//! Parser definitions for `aidememo fact ...` subcommands.

use bpaf::*;

use super::{
    actor_id_opt, as_of_opt, dry_run_flag, entities_opt, last_opt, limit_opt, since_opt,
    source_id_opt, tags_opt, until_opt,
};
use crate::cmd::Command;

#[derive(Debug, Clone, Bpaf)]
pub enum FactSub {
    /// Add a new fact
    #[bpaf(command("add"))]
    Add {
        /// Fact type (decision, pattern, convention, claim, note, preference, lesson, error). Omit to infer from strong cues.
        #[bpaf(long("type"), short('t'), argument("TYPE"))]
        fact_type: Option<String>,
        #[bpaf(external(entities_opt))]
        entities: Option<Vec<String>>,
        #[bpaf(external(tags_opt))]
        tags: Option<Vec<String>>,
        /// Source page path
        #[bpaf(long("source"), short('s'), argument("SOURCE"))]
        source: Option<String>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(external(actor_id_opt))]
        actor_id: Option<String>,
        /// Source confidence (0.0-1.0)
        #[bpaf(long("confidence"), short('c'), argument("CONFIDENCE"))]
        confidence: Option<f32>,
        /// When the fact was actually observed/decided (YYYY-MM-DD or RFC3339)
        #[bpaf(long("observed-at"), argument("DATE"))]
        observed_at: Option<String>,
        #[bpaf(positional("CONTENT"))]
        content: String,
    },
    /// Get a fact by ID
    #[bpaf(command("get"))]
    Get {
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("ID"))]
        id: String,
    },
    /// List facts
    #[bpaf(command("list"))]
    List {
        /// Filter by fact type
        #[bpaf(long("type"), short('t'), argument("TYPE"))]
        fact_type: Option<String>,
        /// Filter by entity name
        #[bpaf(long("entity"), short('e'), argument("ENTITY"))]
        entity: Option<String>,
        /// Minimum source confidence
        #[bpaf(long("min-confidence"), argument("CONFIDENCE"))]
        min_confidence: Option<f32>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(external(since_opt))]
        since: Option<String>,
        #[bpaf(external(until_opt))]
        until: Option<String>,
        #[bpaf(external(last_opt))]
        last: Option<String>,
        #[bpaf(external(as_of_opt))]
        as_of: Option<String>,
        #[bpaf(external(limit_opt))]
        limit: Option<usize>,
    },
    /// Delete a fact
    #[bpaf(command("delete"))]
    Delete {
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("ID"))]
        id: String,
    },
    /// Record fact feedback
    #[bpaf(command("feedback"))]
    Feedback {
        /// Mark as helpful
        #[bpaf(long("helpful"), short('h'), switch)]
        helpful: bool,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("ID"))]
        id: String,
    },
    /// Add a fact to the always-loaded tier (aidememo fact pinned, aidememo_pinned_context)
    #[bpaf(command("pin"))]
    Pin {
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("ID"))]
        id: String,
    },
    /// Remove a fact from the always-loaded tier
    #[bpaf(command("unpin"))]
    Unpin {
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("ID"))]
        id: String,
    },
    /// List pinned facts (the always-loaded tier), most-recently-accessed first
    #[bpaf(command("pinned"))]
    Pinned {
        #[bpaf(external(limit_opt))]
        limit: Option<usize>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
    },
    /// Mark OLD_ID as superseded by NEW_ID (validity window)
    #[bpaf(command("supersede"))]
    Supersede {
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("OLD_ID"))]
        old_id: String,
        #[bpaf(positional("NEW_ID"))]
        new_id: String,
    },
    /// Move facts to the cold-tier archive (`<store>.cold.sqlite`)
    #[bpaf(command("archive"))]
    Archive {
        /// Explicit fact ids (comma-separated)
        #[bpaf(long("ids"), argument("IDS"))]
        ids: Option<String>,
        /// Archive facts older than DURATION (e.g. 30d, 4w, 1y)
        #[bpaf(long("older-than"), argument("DURATION"))]
        older_than: Option<String>,
        /// Optional fact_type filter when --older-than is used
        #[bpaf(long("type"), short('t'), argument("TYPE"))]
        fact_type: Option<String>,
        #[bpaf(external(dry_run_flag))]
        dry_run: bool,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
    },
}

pub(super) fn fact_command() -> impl Parser<Command> {
    fact_sub()
        .map(Command::Fact)
        .to_options()
        .command("fact")
        .short('f')
        .help("Fact management commands")
}
