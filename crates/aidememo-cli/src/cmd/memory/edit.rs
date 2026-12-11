//! `aidememo edit fact <ID>` — incremental fact content edits.
//!
//! ```text
//! Operations:
//!   --append <text>             append `\n<text>` to fact.content
//!   --prepend <text>            prepend `<text>\n`
//!   --find <s> --replace <s>    in-place find/replace (errors if not found)
//!   --content <s>               full replace
//! ```
//!
//! Exactly one operation must be selected.

use aidememo_core::{AideMemo, AideMemoError, Config, FactId, FactUpdate};
use bpaf::*;
use std::path::Path;

use crate::cmd::Command;

#[derive(Debug, Clone, Bpaf)]
pub enum EditSub {
    /// Edit a fact's content
    #[bpaf(command("fact"))]
    Fact {
        /// Append a line to the fact content
        #[bpaf(long("append"), argument("TEXT"))]
        append: Option<String>,
        /// Prepend a line to the fact content
        #[bpaf(long("prepend"), argument("TEXT"))]
        prepend: Option<String>,
        /// Substring to find (use with --replace)
        #[bpaf(long("find"), argument("FIND"))]
        find: Option<String>,
        /// Replacement text (use with --find)
        #[bpaf(long("replace"), argument("REPL"))]
        replace: Option<String>,
        /// Replace fact content entirely
        #[bpaf(long("content"), argument("TEXT"))]
        content: Option<String>,
        #[bpaf(positional("FACT_ID"))]
        id: String,
    },
}

pub fn edit_command() -> impl Parser<Command> {
    edit_sub()
        .map(Command::Edit)
        .to_options()
        .command("edit")
        .help("Incremental edits to facts")
}

pub fn run_edit(
    store_path: &Path,
    config: Config,
    sub: EditSub,
    global_json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        EditSub::Fact {
            id,
            append,
            prepend,
            find,
            replace,
            content,
        } => {
            let fact_id = FactId(
                aidememo_core::ulid::Ulid::from_string(&id)
                    .map_err(|_| AideMemoError::InvalidInput(format!("Invalid fact ID: {id}")))?,
            );

            // Daemon discovery — aidememo_fact_edit MCP tool takes the same
            // append/prepend/find+replace/content shape, so the args
            // forward 1:1.
            if let Some(via) =
                crate::cmd::daemon::registered_endpoint(store_path, &config.store.backend)
            {
                tracing::debug!(via = %via, "auto-discovered daemon for fact edit");
                let mut args = serde_json::json!({"id": id});
                for (key, val) in [
                    ("append", append.as_deref()),
                    ("prepend", prepend.as_deref()),
                    ("find", find.as_deref()),
                    ("replace", replace.as_deref()),
                    ("content", content.as_deref()),
                ] {
                    if let Some(s) = val {
                        args[key] = serde_json::json!(s);
                    }
                }
                return crate::call_daemon_tool(&via, "aidememo_fact_edit", args);
            }

            let wiki = AideMemo::open(store_path, config)?;
            let current = wiki.fact_get(&fact_id)?;
            let original = current.content.clone();

            let mut new_content = current.content;
            let mut ops_applied = 0;

            if let Some(extra) = append {
                let sep = if new_content.is_empty() || new_content.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                new_content.push_str(sep);
                new_content.push_str(&extra);
                ops_applied += 1;
            }
            if let Some(extra) = prepend {
                let sep = if extra.ends_with('\n') { "" } else { "\n" };
                new_content = format!("{extra}{sep}{new_content}");
                ops_applied += 1;
            }
            match (find, replace) {
                (Some(f), Some(r)) => {
                    if !new_content.contains(&f) {
                        return Err(AideMemoError::InvalidInput(format!(
                            "--find substring not present in fact {id}: {f:?}"
                        )));
                    }
                    new_content = new_content.replace(&f, &r);
                    ops_applied += 1;
                }
                (Some(_), None) | (None, Some(_)) => {
                    return Err(AideMemoError::InvalidInput(
                        "--find and --replace must be used together".into(),
                    ));
                }
                (None, None) => {}
            }
            if let Some(full) = content {
                new_content = full;
                ops_applied += 1;
            }

            if ops_applied == 0 {
                return Err(AideMemoError::InvalidInput(
                    "no edit operation given (use --append / --prepend / --find+--replace / --content)"
                        .into(),
                ));
            }
            if ops_applied > 1 {
                return Err(AideMemoError::InvalidInput(
                    "specify exactly one edit operation".into(),
                ));
            }

            wiki.fact_update(
                &fact_id,
                FactUpdate {
                    content: Some(new_content.clone()),
                    fact_type: None,
                    tags: None,
                    source: None,
                    source_id: None,
                    actor_id: None,
                    observed_at: None,
                    superseded_at: None,
                    superseded_by: None,
                    pinned: None,
                },
            )?;

            if global_json {
                return crate::to_pretty_json(
                    &serde_json::json!({
                        "fact_id": id,
                        "before": original,
                        "after": new_content,
                    }),
                    "edit",
                );
            }
            Ok(format!(
                "Updated fact {id}\n  before: {original}\n  after:  {new_content}"
            ))
        }
    }
}
