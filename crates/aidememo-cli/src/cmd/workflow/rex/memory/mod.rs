//! One local Rex observer per store. Agent-specific handoffs stay on the live path.
use super::{bootstrap, topology};
use crate::rex_tty::{env_nonempty, normalize_store_path};
use aidememo_core::{AideMemoError, Config};
use bpaf::*;
use serde_json::Value;
use std::path::Path;

#[cfg(unix)]
mod capture;
#[cfg(unix)]
mod connections;
#[cfg(unix)]
mod review;
#[cfg(unix)]
mod watcher;

#[derive(Debug, Clone, Bpaf)]
pub enum MemorySub {
    /// Start a background observer for this store
    #[bpaf(command("start"))]
    Start,
    /// Run the observer in the foreground
    #[bpaf(command("run"))]
    Run,
    /// Show pane and cache counts without memory contents
    #[bpaf(command("status"))]
    Status,
    /// Inspect direct agent processes and after-turn guidance on this host
    #[bpaf(command("connections"))]
    Connections {
        /// Enable or mute desktop notices for this observer
        #[bpaf(long("alerts"), argument("on|off"))]
        alerts: Option<String>,
    },
    /// Count current facts, references and pending suggestions in this write scope
    #[bpaf(command("audit"))]
    Audit,
    /// Stop only this store's observer
    #[bpaf(command("stop"))]
    Stop,
    /// Read the current pane's context, with live fallback
    #[bpaf(command("context"))]
    Context,
    /// Queue labeled lines from a local Stop hook on stdin for review
    #[bpaf(command("capture"))]
    Capture,
    /// Opt in to reviewed Stop suggestions for a Codex or Claude profile
    #[bpaf(command("hook"))]
    Hook {
        #[bpaf(long("agent"), argument("AGENT"))]
        agent: String,
        #[bpaf(long("remove"), switch)]
        remove: bool,
        #[bpaf(long("print"), switch)]
        print: bool,
    },
    /// Queue an explicit summary for review, reading stdin when omitted
    #[bpaf(command("suggest"))]
    Suggest {
        #[bpaf(long("type"), argument("TYPE"))]
        fact_type: Option<String>,
        #[bpaf(positional("SUMMARY"))]
        summary: Option<String>,
    },
    /// List suggestions for the current write scope
    #[bpaf(command("pending"))]
    Pending,
    /// Commit a reviewed suggestion in its original scope
    #[bpaf(command("approve"))]
    Approve {
        /// Evidence for this fact, such as a relative document path or git revision
        #[bpaf(long("source"), argument("REF"))]
        reference: Option<String>,
        /// Exclude this new fact from Rex project sharing
        #[bpaf(long("local-only"), switch)]
        local_only: bool,
        #[bpaf(positional("ID"))]
        id: String,
    },
    /// Drop a suggestion without writing a fact
    #[bpaf(command("discard"))]
    Discard {
        #[bpaf(positional("ID"))]
        id: String,
    },
}

fn error(e: impl std::fmt::Display) -> AideMemoError {
    crate::cmd::internal_err("Rex memory", e)
}

#[cfg(unix)]
fn directory() -> anyhow::Result<std::path::PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let path = topology::rex_home_dir()?.join(".aidememo/rex-memory");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)?;
    let meta = path.symlink_metadata()?;
    anyhow::ensure!(
        meta.is_dir()
            && meta.mode() & 0o077 == 0
            && meta.uid() == topology::rex_home_dir()?.metadata()?.uid(),
        "expected private directory (0700) at {}",
        path.display()
    );
    Ok(path)
}

pub(crate) fn start(store: &Path) -> Result<Value, AideMemoError> {
    #[cfg(unix)]
    return watcher::start(&normalize_store_path(store)).map_err(error);
    #[cfg(not(unix))]
    Err(error("the observer requires Unix"))
}

pub(super) fn cached(
    store: &Path,
    scope: &topology::ResolvedRexScope,
    agent: Option<&str>,
) -> Option<Vec<bootstrap::RecentFactSummary>> {
    #[cfg(unix)]
    if env_nonempty("REX_BLOCK").is_some() && env_nonempty("REX_HOST").is_none() {
        return watcher::lookup(store, scope, agent);
    }
    None
}

pub(super) fn run(
    sub: MemorySub,
    store: &Path,
    config: &Config,
    json: bool,
) -> Result<String, AideMemoError> {
    if matches!(sub, MemorySub::Context) {
        return bootstrap::run_session_start(store, config, None, json);
    }
    #[cfg(not(unix))]
    return Err(error("Rex memory management requires Unix"));
    #[cfg(unix)]
    {
        let store = normalize_store_path(store);
        let data = match sub {
            MemorySub::Hook {
                agent,
                remove,
                print,
            } => capture::hook(&agent, &store, remove, print).map_err(error)?,
            MemorySub::Connections { alerts } => {
                connections::report(&store, alerts).map_err(error)?
            }
            MemorySub::Start => start(&store)?,
            MemorySub::Status | MemorySub::Stop => {
                watcher::control(&store, matches!(sub, MemorySub::Stop)).map_err(error)?
            }
            MemorySub::Run => {
                watcher::run(&store).map_err(error)?;
                return Ok(String::new());
            }
            _ => review::run(sub, &store, config).map_err(error)?,
        };
        if !json && let Some(running) = data["running"].as_bool() {
            if !running {
                return Ok("Rex memory watcher stopped".into());
            }
            return Ok(format!(
                "Rex memory watcher PID {}  connected={}  panes={}  cache hits={}  with facts={}  empty={}  misses={}  reconnects={}\nStore: {}",
                data["pid"],
                data["connected"],
                data["panes"],
                data["hits"],
                data["nonempty_hits"],
                data["empty_hits"],
                data["misses"],
                data["reconnects"],
                store.display()
            ));
        }
        crate::to_pretty_json(&data, "rex memory")
    }
}
