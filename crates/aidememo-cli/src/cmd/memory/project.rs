//! `aidememo project` — manage named multi-store projects.
//!
//! ```text
//!   aidememo project list                — show registered projects + the default
//!   aidememo project show [<name>]       — details (defaults to the default project)
//!   aidememo project create <name> --path <PATH>
//!                                  — register a new project
//!   aidememo project use <name>          — set the default project
//!   aidememo project remove <name>       — unregister (does NOT delete files)
//! ```
//!
//! Projects live in `~/.aidememo/config.toml` under `[projects.<name>]`.

use aidememo_core::{AideMemoError, Config, ProjectConfig};
use bpaf::*;
use std::path::PathBuf;

use crate::cmd::Command;

#[derive(Debug, Clone, Bpaf)]
pub enum ProjectSub {
    /// List registered projects + the default
    #[bpaf(command("list"))]
    List,
    /// Show project details (default: current default project)
    #[bpaf(command("show"))]
    Show {
        #[bpaf(positional("NAME"))]
        name: Option<String>,
    },
    /// Register a new project
    #[bpaf(command("create"))]
    Create {
        /// Path to the AideMemo store file
        #[bpaf(long("path"), argument("PATH"))]
        path: PathBuf,
        /// Share the project name as a memory source under this directory.
        #[bpaf(long("workspace"), argument("DIR"))]
        workspace: Option<PathBuf>,
        /// Additional working directory sharing the workspace source (repeatable)
        #[bpaf(long("worktree"), argument("DIR"), many)]
        worktrees: Vec<PathBuf>,
        #[bpaf(positional("NAME"))]
        name: String,
    },
    /// Set the default project
    #[bpaf(command("use"))]
    Use {
        #[bpaf(positional("NAME"))]
        name: String,
    },
    /// Unregister a project (does not delete files)
    #[bpaf(command("remove"))]
    Remove {
        #[bpaf(positional("NAME"))]
        name: String,
    },
}

pub(crate) fn valid_source(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && !name.contains(['|', '*'])
        && !name.eq_ignore_ascii_case("global")
}

/// Only local user config can opt in. A checkout cannot redirect its own writes.
pub(crate) fn workspace_source(config: &Config, store: &std::path::Path) -> Option<String> {
    if config.projects.is_empty() {
        return None;
    }
    let cwd = std::env::current_dir().ok()?.canonicalize().ok()?;
    workspace_source_at(config, store, &cwd)
}

pub(crate) fn workspace_source_at(
    config: &Config,
    store: &std::path::Path,
    cwd: &std::path::Path,
) -> Option<String> {
    let store = crate::rex_tty::normalize_store_path(store);
    config
        .projects
        .iter()
        .filter_map(|(name, project)| {
            let primary = project.workspace.as_ref()?;
            let depth = std::iter::once(primary)
                .chain(&project.worktrees)
                .filter(|root| root.is_absolute() && cwd.starts_with(root))
                .map(|root| root.components().count())
                .max()?;
            if !valid_source(name)
                || crate::rex_tty::normalize_store_path(&config.project_path(name)?) != store
            {
                return None;
            }
            Some((depth, name))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, name)| name.clone())
}

/// Match MCP current-only reads for opt-in project sources.
pub(crate) fn current_only(config: &Config, source: Option<&str>) -> bool {
    source
        .and_then(|name| config.projects.get(name))
        .is_some_and(|p| p.workspace.is_some())
}

pub fn project_command() -> impl Parser<Command> {
    project_sub()
        .map(Command::Project)
        .to_options()
        .command("project")
        .help("Multi-project management")
}

pub fn run_project(mut config: Config, sub: ProjectSub) -> Result<String, AideMemoError> {
    match sub {
        ProjectSub::List => {
            if config.projects.is_empty() {
                return Ok(format!(
                    "No projects registered.\n\nDefault store: {}\nRegister with `aidememo project create <name> --path <PATH>`.",
                    config.default_store_path().display()
                ));
            }
            let mut out = String::from("Projects:\n");
            for (name, p) in &config.projects {
                let marker = if Some(name) == config.default_project.as_ref() {
                    " *"
                } else {
                    "  "
                };
                out.push_str(&format!("{marker}{name:<20} {}\n", p.path));
            }
            if let Some(d) = &config.default_project {
                out.push_str(&format!("\n* default: {d}\n"));
            } else {
                out.push_str(&format!(
                    "\nNo default set; falling back to store.path = {}\n",
                    config.store.path
                ));
            }
            Ok(out)
        }
        ProjectSub::Show { name } => {
            let target = match name {
                Some(n) => n,
                None => config.default_project.clone().ok_or_else(|| {
                    AideMemoError::InvalidInput("no default project set".to_string())
                })?,
            };
            let p = config.projects.get(&target).ok_or_else(|| {
                AideMemoError::InvalidInput(format!("project '{target}' not registered"))
            })?;
            Ok(format!(
                "Project: {target}\n  path: {}\n  resolved: {}{}{}",
                p.path,
                config.project_path(&target).unwrap_or_default().display(),
                p.workspace
                    .as_ref()
                    .map(|w| format!("\n  workspace: {}", w.display()))
                    .unwrap_or_default(),
                p.worktrees
                    .iter()
                    .map(|root| format!("\n  worktree: {}", root.display()))
                    .collect::<Vec<_>>()
                    .join("")
            ))
        }
        ProjectSub::Create {
            name,
            path,
            workspace,
            worktrees,
        } => {
            if config.projects.contains_key(&name) {
                return Err(AideMemoError::InvalidInput(format!(
                    "project '{name}' already exists; use `aidememo project remove {name}` first"
                )));
            }
            let workspace = workspace
                .map(|root| {
                    if !valid_source(&name) || !root.is_dir() {
                        return Err(AideMemoError::InvalidInput(
                            "expected a single source name and an existing workspace directory"
                                .into(),
                        ));
                    }
                    root.canonicalize()
                        .map_err(|e| AideMemoError::InvalidInput(e.to_string()))
                })
                .transpose()?;
            let scoped = workspace.is_some();
            let mut additional = std::collections::BTreeSet::new();
            for root in worktrees {
                if !scoped || !root.is_dir() {
                    return Err(AideMemoError::InvalidInput(
                        "--worktree requires --workspace and an existing directory".into(),
                    ));
                }
                let root = root
                    .canonicalize()
                    .map_err(|e| AideMemoError::InvalidInput(e.to_string()))?;
                if Some(&root) != workspace.as_ref() {
                    additional.insert(root);
                }
            }
            let path = if scoped {
                crate::rex_tty::normalize_store_path(&path)
            } else {
                path
            };
            config.projects.insert(
                name.clone(),
                ProjectConfig {
                    path: path.display().to_string(),
                    workspace,
                    worktrees: additional.into_iter().collect(),
                },
            );
            // A workspace registration must not change the store in unrelated directories.
            if !scoped && config.default_project.is_none() {
                config.default_project = Some(name.clone());
            }
            config.save()?;
            Ok(format!("Created project '{name}' → {}", path.display()))
        }
        ProjectSub::Use { name } => {
            if !config.projects.contains_key(&name) {
                return Err(AideMemoError::InvalidInput(format!(
                    "project '{name}' not registered; use `aidememo project create` first"
                )));
            }
            config.default_project = Some(name.clone());
            config.save()?;
            Ok(format!("Default project is now '{name}'"))
        }
        ProjectSub::Remove { name } => {
            if config.projects.remove(&name).is_none() {
                return Err(AideMemoError::InvalidInput(format!(
                    "project '{name}' not registered"
                )));
            }
            if config.default_project.as_deref() == Some(&name) {
                config.default_project = None;
            }
            config.save()?;
            Ok(format!("Removed project '{name}' (files left in place)"))
        }
    }
}
