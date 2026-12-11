//! `aidememo watch` — watch wiki files and automatically re-ingest on changes.

use bpaf::*;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use crate::cmd::Command;
use aidememo_core::{AideMemo, AideMemoError, Config, SearchOpts};

#[derive(Debug, Clone, Bpaf)]
pub struct WatchSub {
    /// Polling interval in seconds (default: 5)
    #[bpaf(long("interval"), short('i'), argument("SECS"))]
    pub interval: Option<u64>,
    /// Live-search topic — prints fresh top hits after each re-ingest
    #[bpaf(long("search"), argument("QUERY"))]
    pub search: Option<String>,
    /// Path to the wiki root directory
    #[bpaf(positional("WIKI_ROOT"))]
    pub wiki_root: PathBuf,
}

pub fn watch_command() -> impl Parser<Command> {
    watch_sub()
        .map(Command::Watch)
        .to_options()
        .command("watch")
        .help("Watch wiki files and re-ingest (with optional --search)")
}

fn watch_status(state: &str, kind: Option<&str>, title: Option<&str>, msg: Option<&str>) {
    crate::rex_tty::emit_status(state, None, kind, None, title, msg);
}

/// Run `aidememo watch` — monitor the wiki root and re-ingest on file changes.
pub fn run_watch(
    wiki_root: PathBuf,
    store_path: &Path,
    config: Config,
    interval_secs: Option<u64>,
    search_query: Option<String>,
) -> Result<String, AideMemoError> {
    let wiki_root = wiki_root
        .canonicalize()
        .unwrap_or_else(|_| wiki_root.clone());
    if !wiki_root.is_dir() {
        return Err(AideMemoError::InvalidInput(format!(
            "Wiki root '{}' is not a directory",
            wiki_root.display()
        )));
    }
    let interval = Duration::from_secs(interval_secs.unwrap_or(5));
    let wiki = AideMemo::open(store_path, config)?;
    let abs_store = crate::rex_tty::normalize_store_path(store_path);
    let cwd = std::env::current_dir().ok();
    let resume_argv = build_watch_resume_argv(
        &abs_store,
        &wiki_root,
        interval_secs,
        search_query.as_deref(),
    );
    crate::rex_tty::emit_resume_current(&resume_argv, cwd.as_deref());

    println!("Initial ingest...");
    watch_status(
        "working",
        Some("ingest"),
        Some("Watching wiki"),
        Some(&format!("Initial ingest: {}", wiki_root.display())),
    );
    let stats = wiki.ingest(&wiki_root, false).map_err(|e| {
        let msg = e.to_string();
        watch_status(
            "error",
            Some("ingest"),
            Some("Watch ingest failed"),
            Some(&msg),
        );
        AideMemoError::IngestFailed(msg)
    })?;
    let stats_line = format_watch_stats(&stats);
    println!("{stats_line}");
    println!(
        "Watching {} for changes (Ctrl+C to stop)...",
        wiki_root.display()
    );
    watch_status(
        "idle",
        Some("watch"),
        Some("Watching wiki"),
        Some(&format!("Idle ({stats_line})")),
    );

    let (tx, rx) = mpsc::channel();
    let mut watcher: RecommendedWatcher =
        notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
            if let Ok(event) = res {
                let _ = tx.send(event);
            }
        })
        .map_err(|e| AideMemoError::Internal(format!("failed to create watcher: {}", e)))?;
    watcher
        .watch(&wiki_root, RecursiveMode::Recursive)
        .map_err(|e| AideMemoError::Internal(format!("failed to watch directory: {}", e)))?;

    let mut last_ingest_failed = false;
    loop {
        match rx.recv_timeout(interval) {
            Ok(event) => handle_watch_event(
                &wiki,
                &wiki_root,
                &event,
                search_query.as_deref(),
                &mut last_ingest_failed,
            ),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                handle_watch_timeout(&wiki, &wiki_root, &mut last_ingest_failed)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                crate::rex_tty::emit_resume_clear();
                watch_status("clear", None, None, None);
                break;
            }
        }
    }
    Ok(String::new())
}

fn handle_watch_event(
    wiki: &AideMemo,
    wiki_root: &Path,
    event: &Event,
    search_query: Option<&str>,
    last_ingest_failed: &mut bool,
) {
    if !event
        .paths
        .iter()
        .any(|p| p.extension().is_some_and(|e| e == "md"))
    {
        return;
    }
    let action = match event.kind {
        EventKind::Create(_) => "created",
        EventKind::Modify(_) => "modified",
        EventKind::Remove(_) => "removed",
        _ => return,
    };
    eprintln!(
        "[aidememo watch] file {action}: {}",
        event.paths[0].display()
    );
    watch_status(
        "working",
        Some("ingest"),
        Some("Re-ingesting"),
        Some(&format!("File {action}: {}", event.paths[0].display())),
    );
    run_watch_ingest(wiki, wiki_root, search_query, last_ingest_failed, false);
}

fn handle_watch_timeout(wiki: &AideMemo, wiki_root: &Path, last_ingest_failed: &mut bool) {
    run_watch_ingest(wiki, wiki_root, None, last_ingest_failed, true);
}

fn run_watch_ingest(
    wiki: &AideMemo,
    wiki_root: &Path,
    search_query: Option<&str>,
    last_ingest_failed: &mut bool,
    periodic: bool,
) {
    match wiki.ingest(wiki_root, true) {
        Ok(stats) if periodic && stats.files_scanned == 0 => {
            if *last_ingest_failed {
                *last_ingest_failed = false;
                watch_status("idle", Some("watch"), Some("Watching wiki"), Some("Idle"));
            }
        }
        Ok(stats) => {
            *last_ingest_failed = false;
            let summary = format_watch_stats(&stats);
            let kind = if periodic {
                "periodic check"
            } else {
                "re-ingested"
            };
            println!("[aidememo watch] {kind}: {summary}");
            if let Some(q) = search_query {
                print_search_snapshot(wiki, q);
            }
            watch_status(
                "idle",
                Some("watch"),
                Some("Watching wiki"),
                Some(&format!("Idle ({summary})")),
            );
        }
        Err(e) => {
            *last_ingest_failed = true;
            let prefix = if periodic {
                "periodic ingest"
            } else {
                "ingest"
            };
            eprintln!("[aidememo watch] {prefix} error: {e}");
            watch_status(
                "error",
                Some("ingest"),
                Some("Watch ingest error"),
                Some(&e.to_string()),
            );
        }
    }
}

fn build_watch_resume_argv(
    abs_store: &Path,
    abs_wiki_root: &Path,
    interval_secs: Option<u64>,
    search_query: Option<&str>,
) -> Vec<String> {
    let mut argv = vec![
        "aidememo".to_string(),
        "--store".to_string(),
        abs_store.display().to_string(),
        "watch".to_string(),
        abs_wiki_root.display().to_string(),
    ];
    if let Some(secs) = interval_secs {
        argv.extend(["--interval".to_string(), secs.to_string()]);
    }
    if let Some(query) = search_query {
        argv.extend(["--search".to_string(), query.to_string()]);
    }
    argv
}

fn format_watch_stats(stats: &aidememo_core::IngestStats) -> String {
    format!(
        "+{} entities, +{} relations, +{} facts ({} files scanned)",
        stats.entities_added, stats.relations_added, stats.facts_added, stats.files_scanned
    )
}

fn print_search_snapshot(wiki: &AideMemo, query: &str) {
    let opts = SearchOpts {
        limit: Some(5),
        current_only: true,
        ..Default::default()
    };
    match wiki.hybrid_search(query, opts) {
        Ok(results) if !results.is_empty() => {
            println!("[aidememo watch] search '{query}' (top 5):");
            for r in &results {
                let snippet: String = r.content.chars().take(70).collect();
                println!("  {}. {}  (score={:.3})", r.rank, snippet, r.score);
            }
        }
        Ok(_) => println!("[aidememo watch] search '{query}': no current matches"),
        Err(e) => eprintln!("[aidememo watch] search error: {e}"),
    }
}
