//! `aidememo pending review` — TUI to audit and promote dry-run captures.
//!
//! The Hermes plugin's auto-recorder appends detected facts to a
//! JSONL log when `dry_run: true` is on (see
//! `plugins/hermes/src/hermes_aidememo/pending.py`). That covers Hermes
//! sessions; for everyone else (Codex / Cursor / Claude Code), the
//! same JSONL format works as a "things I've collected and want to
//! review later" inbox.
//!
//! This module reads the log, presents an interactive checklist,
//! and lets the operator select entries to commit (write to aidememo as
//! real facts) or discard (drop without writing). Anything not
//! touched stays in the log for next time.
//!
//! Layered intentionally so the I/O + state can be unit-tested
//! without rendering: `read_jsonl`, `write_jsonl`, `commit_selected`,
//! and `AppState::toggle/select_all/etc.` are pure. The terminal
//! loop in `run_tui` is the only piece that needs a real TTY.

use bpaf::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use crate::cmd::{Command, internal_err};
use aidememo_core::{AideMemo, AideMemoError, Config, FactInput};

// ---------------------------------------------------------------------------
// Subcommand wiring
// ---------------------------------------------------------------------------

fn pending_from_opt() -> impl Parser<Option<PathBuf>> {
    long("from")
        .help(
            "Path to the JSONL pending log. Defaults to \
             $HERMES_STATE_DIR/aidememo-pending.jsonl, then \
             ~/.hermes/state/aidememo-pending.jsonl.",
        )
        .argument::<PathBuf>("PATH")
        .optional()
}

#[derive(Debug, Clone, Bpaf)]
pub enum PendingSub {
    /// Open an interactive TUI to commit / discard pending detections
    #[bpaf(command("review"))]
    Review {
        #[bpaf(external(pending_from_opt))]
        from: Option<PathBuf>,
    },
    /// List pending detections with stable 1-based indices
    #[bpaf(command("list"))]
    List {
        #[bpaf(external(pending_from_opt))]
        from: Option<PathBuf>,
        /// Maximum entries to print
        #[bpaf(long("limit"), short('l'), argument("N"))]
        limit: Option<usize>,
    },
    /// Commit selected pending detections without opening the TUI
    #[bpaf(command("approve"))]
    Approve {
        #[bpaf(external(pending_from_opt))]
        from: Option<PathBuf>,
        /// Approve every pending entry
        #[bpaf(long("all"), switch)]
        all: bool,
        /// Comma-separated 1-based indices/ranges to approve, e.g. 1,3-5
        #[bpaf(long("indices"), short('i'), argument("LIST"))]
        indices: Option<String>,
    },
    /// Discard selected pending detections without opening the TUI
    #[bpaf(command("reject"))]
    Reject {
        #[bpaf(external(pending_from_opt))]
        from: Option<PathBuf>,
        /// Reject every pending entry
        #[bpaf(long("all"), switch)]
        all: bool,
        /// Comma-separated 1-based indices/ranges to reject, e.g. 1,3-5
        #[bpaf(long("indices"), short('i'), argument("LIST"))]
        indices: Option<String>,
    },
    /// Summarize pending detections by type and confidence
    #[bpaf(command("stats"))]
    Stats {
        #[bpaf(external(pending_from_opt))]
        from: Option<PathBuf>,
    },
}

pub fn pending_command() -> impl Parser<Command> {
    pending_sub()
        .map(Command::Pending)
        .to_options()
        .command("pending")
        .help("Manage the dry-run pending detections log")
}

// ---------------------------------------------------------------------------
// JSONL data model — kept in lockstep with hermes_aidememo.pending
// ---------------------------------------------------------------------------

/// One row from the pending log. Matches the Python plugin's shape
/// field-for-field so the two paths can read each other's logs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingEntry {
    /// Milliseconds since epoch when the entry was captured.
    pub ts_ms: u64,
    pub content: String,
    pub fact_type: String,
    pub confidence: f32,
    /// The original line of conversation that triggered the match —
    /// useful in the TUI's detail pane for spot-checking precision.
    pub source_line: String,
}

/// Resolve the default pending log path, honoring `HERMES_STATE_DIR`
/// just like the Python helper. We don't *create* the file or its
/// parent here — readers should treat "absent" as "no entries".
pub fn default_log_path() -> PathBuf {
    if let Ok(env) = std::env::var("HERMES_STATE_DIR") {
        return PathBuf::from(env).join("aidememo-pending.jsonl");
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".hermes/state/aidememo-pending.jsonl")
}

pub fn read_jsonl(path: &Path) -> Result<Vec<PendingEntry>, AideMemoError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file = std::fs::File::open(path)
        .map_err(|e| internal_err(&format!("open {}", path.display()), e))?;
    let mut out = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|e| internal_err(&format!("read {}", path.display()), e))?;
        let trimmed = line.trim();
        if !trimmed.is_empty()
            && let Ok(entry) = serde_json::from_str::<PendingEntry>(trimmed)
        {
            out.push(entry);
        }
    }
    Ok(out)
}

pub fn write_jsonl(path: &Path, entries: &[PendingEntry]) -> Result<(), AideMemoError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| internal_err(&format!("create {}", parent.display()), e))?;
    }
    let tmp = path.with_extension("jsonl.tmp");
    {
        let mut file = std::fs::File::create(&tmp)
            .map_err(|e| internal_err(&format!("write {}", tmp.display()), e))?;
        for entry in entries {
            let line =
                serde_json::to_string(entry).map_err(|e| internal_err("serialize entry", e))?;
            writeln!(file, "{line}")
                .map_err(|e| internal_err(&format!("write {}", tmp.display()), e))?;
        }
        file.flush()
            .map_err(|e| internal_err(&format!("flush {}", tmp.display()), e))?;
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| internal_err(&format!("rename {}", path.display()), e))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Promote selected entries into aidememo facts
// ---------------------------------------------------------------------------

/// Outcome of a `aidememo pending review` run, returned to the user once
/// the TUI exits so they can see what changed.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ReviewSummary {
    pub attempted: usize,
    pub committed: usize,
    pub discarded: usize,
    pub failed: usize,
    pub remaining: usize,
}

/// Commit and/or discard selected entries in the order they appear
/// in `entries`. Returns the new entry list (kept) and a summary.
/// On commit failure, the offending entry is *kept* so the user can
/// retry — same precedent the Python module sets.
pub fn apply_review(
    entries: &[PendingEntry],
    commit: &HashSet<usize>,
    discard: &HashSet<usize>,
    wiki: &AideMemo,
) -> (Vec<PendingEntry>, ReviewSummary) {
    let mut summary = ReviewSummary::default();
    let mut kept: Vec<PendingEntry> = Vec::with_capacity(entries.len());

    for (idx, entry) in entries.iter().enumerate() {
        if commit.contains(&idx) {
            summary.attempted += 1;
            match commit_entry(wiki, entry) {
                Ok(_) => summary.committed += 1,
                Err(_) => {
                    // Failed commit — keep so the user can retry.
                    summary.failed += 1;
                    kept.push(entry.clone());
                }
            }
        } else if discard.contains(&idx) {
            summary.discarded += 1;
        } else {
            kept.push(entry.clone());
        }
    }
    summary.remaining = kept.len();
    (kept, summary)
}

fn commit_entry(wiki: &AideMemo, entry: &PendingEntry) -> Result<(), AideMemoError> {
    let fact_type = parse_fact_type(&entry.fact_type);
    wiki.add_fact(FactInput {
        content: entry.content.clone(),
        fact_type,
        entity_ids: None,
        tags: Some(vec![
            "auto-recorded".to_string(),
            "aidememo-pending-review".to_string(),
        ]),
        source: None,
        source_id: None,
        actor_id: None,
        source_confidence: Some(entry.confidence),
        observed_at: Some(entry.ts_ms),
    })?;
    Ok(())
}

fn parse_fact_type(s: &str) -> Option<aidememo_core::FactType> {
    let parsed = aidememo_core::FactType::parse(s);
    if matches!(parsed, aidememo_core::FactType::Unknown) && s.to_lowercase() != "unknown" {
        None
    } else {
        Some(parsed)
    }
}

// ---------------------------------------------------------------------------
// TUI state — pure, render-free
// ---------------------------------------------------------------------------

/// In-memory state of the TUI. Everything except `quit` is observable
/// from a unit test, so the state machine is verifiable end-to-end
/// without spinning up a terminal.
#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    pub entries: Vec<PendingEntry>,
    /// Indices marked for commit. Mutually exclusive with `discard`.
    pub commit: HashSet<usize>,
    /// Indices marked for discard.
    pub discard: HashSet<usize>,
    /// Currently focused row.
    pub cursor: usize,
    pub log_path: PathBuf,
    /// One-line message shown at the bottom — set by recent actions.
    pub status: String,
    pub quit: bool,
    /// True when the user pressed `c` to commit/apply. The runner
    /// reads this on quit to decide whether to call `apply_review`.
    pub apply_on_quit: bool,
}

impl AppState {
    pub fn new(entries: Vec<PendingEntry>, log_path: PathBuf) -> Self {
        Self {
            entries,
            commit: HashSet::new(),
            discard: HashSet::new(),
            cursor: 0,
            log_path,
            status: String::new(),
            quit: false,
            apply_on_quit: false,
        }
    }

    pub fn cursor_down(&mut self) {
        if self.cursor + 1 < self.entries.len() {
            self.cursor += 1;
        }
    }

    pub fn cursor_up(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
        }
    }

    /// Cycle the current row through three states: unmarked → commit
    /// → discard → unmarked. Mirrors how mutt and similar mailers
    /// handle bulk-action selection.
    pub fn cycle_current(&mut self) {
        let i = self.cursor;
        if i >= self.entries.len() {
            return;
        }
        if self.commit.contains(&i) {
            self.commit.remove(&i);
            self.discard.insert(i);
        } else if self.discard.contains(&i) {
            self.discard.remove(&i);
        } else {
            self.commit.insert(i);
        }
    }

    pub fn select_all_commit(&mut self) {
        self.commit = (0..self.entries.len()).collect();
        self.discard.clear();
    }

    pub fn clear_selections(&mut self) {
        self.commit.clear();
        self.discard.clear();
    }

    pub fn pending_action(&self, idx: usize) -> &'static str {
        if self.commit.contains(&idx) {
            "commit"
        } else if self.discard.contains(&idx) {
            "discard"
        } else {
            "—"
        }
    }
}

// ---------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct IndexedPendingEntry {
    index: usize,
    ts_ms: u64,
    content: String,
    fact_type: String,
    confidence: f32,
    source_line: String,
}

#[derive(Debug, Serialize)]
struct PendingListReport {
    log_path: String,
    count: usize,
    shown: usize,
    entries: Vec<IndexedPendingEntry>,
}

#[derive(Debug, Serialize)]
struct PendingApplyReport {
    log_path: String,
    selected: usize,
    summary: ReviewSummary,
}

#[derive(Debug, Serialize)]
struct PendingStatsReport {
    log_path: String,
    total: usize,
    by_type: std::collections::BTreeMap<String, usize>,
    confidence_min: Option<f32>,
    confidence_max: Option<f32>,
    confidence_avg: Option<f32>,
    confidence_buckets: std::collections::BTreeMap<String, usize>,
}

pub fn run_pending(
    sub: PendingSub,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        PendingSub::Review { from } => run_pending_review(from, store_path, config, json),
        PendingSub::List { from, limit } => run_pending_list(from, limit, json),
        PendingSub::Approve { from, all, indices } => {
            run_pending_apply(from, all, indices, true, store_path, config, json)
        }
        PendingSub::Reject { from, all, indices } => {
            run_pending_apply(from, all, indices, false, store_path, config, json)
        }
        PendingSub::Stats { from } => run_pending_stats(from, json),
    }
}

fn run_pending_list(
    from: Option<PathBuf>,
    limit: Option<usize>,
    json: bool,
) -> Result<String, AideMemoError> {
    let log_path = from.unwrap_or_else(default_log_path);
    let entries = read_jsonl(&log_path)?;
    let shown = limit.unwrap_or(entries.len()).min(entries.len());

    let indexed: Vec<IndexedPendingEntry> = entries
        .iter()
        .take(shown)
        .enumerate()
        .map(|(idx, e)| IndexedPendingEntry {
            index: idx + 1,
            ts_ms: e.ts_ms,
            content: e.content.clone(),
            fact_type: e.fact_type.clone(),
            confidence: e.confidence,
            source_line: e.source_line.clone(),
        })
        .collect();

    let report = PendingListReport {
        log_path: log_path.display().to_string(),
        count: entries.len(),
        shown,
        entries: indexed,
    };
    if json {
        return crate::to_pretty_json(&report, "pending list");
    }

    if entries.is_empty() {
        return Ok(format!(
            "No pending detections in {}.\n",
            log_path.display()
        ));
    }

    let mut out = format!(
        "Pending detections in {}: {} total, showing {}\n",
        log_path.display(),
        entries.len(),
        shown
    );
    for e in &report.entries {
        out.push_str(&format!(
            "{:>4}. [{:<10} {:.2}] {}\n",
            e.index, e.fact_type, e.confidence, e.content
        ));
    }
    Ok(out)
}

fn run_pending_stats(from: Option<PathBuf>, json: bool) -> Result<String, AideMemoError> {
    let log_path = from.unwrap_or_else(default_log_path);
    let entries = read_jsonl(&log_path)?;
    let mut by_type = std::collections::BTreeMap::new();
    let mut buckets = std::collections::BTreeMap::from([
        ("0.0-0.5".to_string(), 0usize),
        ("0.5-0.7".to_string(), 0usize),
        ("0.7-0.9".to_string(), 0usize),
        ("0.9-1.0".to_string(), 0usize),
    ]);
    let mut min: Option<f32> = None;
    let mut max: Option<f32> = None;
    let mut sum = 0.0_f32;

    for entry in &entries {
        *by_type.entry(entry.fact_type.clone()).or_insert(0) += 1;
        min = Some(min.map_or(entry.confidence, |v| v.min(entry.confidence)));
        max = Some(max.map_or(entry.confidence, |v| v.max(entry.confidence)));
        sum += entry.confidence;
        let bucket = if entry.confidence < 0.5 {
            "0.0-0.5"
        } else if entry.confidence < 0.7 {
            "0.5-0.7"
        } else if entry.confidence < 0.9 {
            "0.7-0.9"
        } else {
            "0.9-1.0"
        };
        if let Some(n) = buckets.get_mut(bucket) {
            *n += 1;
        }
    }

    let report = PendingStatsReport {
        log_path: log_path.display().to_string(),
        total: entries.len(),
        by_type,
        confidence_min: min,
        confidence_max: max,
        confidence_avg: if entries.is_empty() {
            None
        } else {
            Some(sum / entries.len() as f32)
        },
        confidence_buckets: buckets,
    };

    if json {
        return crate::to_pretty_json(&report, "pending stats");
    }

    let mut out = format!(
        "Pending stats for {}: {} total\n",
        log_path.display(),
        report.total
    );
    if let Some(avg) = report.confidence_avg {
        out.push_str(&format!(
            "confidence: min {:.2}, avg {:.2}, max {:.2}\n",
            report.confidence_min.unwrap_or(0.0),
            avg,
            report.confidence_max.unwrap_or(0.0)
        ));
    }
    out.push_str("by type:\n");
    for (kind, count) in &report.by_type {
        out.push_str(&format!("  {kind}: {count}\n"));
    }
    out.push_str("confidence buckets:\n");
    for (bucket, count) in &report.confidence_buckets {
        out.push_str(&format!("  {bucket}: {count}\n"));
    }
    Ok(out)
}

fn run_pending_apply(
    from: Option<PathBuf>,
    all: bool,
    indices: Option<String>,
    approve: bool,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    let log_path = from.unwrap_or_else(default_log_path);
    let entries = read_jsonl(&log_path)?;
    let selected = select_indices(entries.len(), all, indices.as_deref())?;
    if selected.is_empty() {
        return Ok(format!(
            "No matching pending detections in {}.\n",
            log_path.display()
        ));
    }
    let (commit, discard) = if approve {
        (selected, HashSet::new())
    } else {
        (HashSet::new(), selected)
    };
    commit_review_selections(
        &log_path,
        &entries,
        &commit,
        &discard,
        ReviewOutputOpts {
            store_path,
            config,
            json,
            context: "pending apply",
            show_selected: true,
        },
    )
}

struct ReviewOutputOpts<'a> {
    store_path: &'a Path,
    config: Config,
    json: bool,
    context: &'static str,
    show_selected: bool,
}

fn commit_review_selections(
    log_path: &Path,
    entries: &[PendingEntry],
    commit: &HashSet<usize>,
    discard: &HashSet<usize>,
    opts: ReviewOutputOpts<'_>,
) -> Result<String, AideMemoError> {
    let wiki = AideMemo::open(opts.store_path, opts.config)?;
    let (kept, summary) = apply_review(entries, commit, discard, &wiki);
    write_jsonl(log_path, &kept)?;

    let report = PendingApplyReport {
        log_path: log_path.display().to_string(),
        selected: commit.len() + discard.len(),
        summary,
    };
    if opts.json {
        return crate::to_pretty_json(&report, opts.context);
    }
    let prefix = if opts.show_selected {
        format!("Selected {}. ", report.selected)
    } else {
        String::new()
    };
    Ok(format!(
        "{prefix}Committed {} fact(s), discarded {}, failed {}, kept {}.\nLog: {}\n",
        report.summary.committed,
        report.summary.discarded,
        report.summary.failed,
        report.summary.remaining,
        log_path.display()
    ))
}

fn run_pending_review(
    from: Option<PathBuf>,
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    let log_path = from.unwrap_or_else(default_log_path);
    let entries = read_jsonl(&log_path)?;

    if entries.is_empty() {
        return Ok(format!(
            "No pending detections in {}.\nRun a Hermes session with `dry_run: true` to populate the log.\n",
            log_path.display()
        ));
    }

    let state = AppState::new(entries, log_path.clone());
    let final_state = tui::run(state)?;

    if !final_state.apply_on_quit {
        return Ok(format!(
            "Exited without changes. {} entry(ies) still in {}.\n",
            final_state.entries.len(),
            log_path.display()
        ));
    }

    if final_state.commit.is_empty() && final_state.discard.is_empty() {
        return Ok(format!(
            "Nothing selected. {} entry(ies) still in {}.\n",
            final_state.entries.len(),
            log_path.display()
        ));
    }

    commit_review_selections(
        &log_path,
        &final_state.entries,
        &final_state.commit,
        &final_state.discard,
        ReviewOutputOpts {
            store_path,
            config,
            json,
            context: "pending review",
            show_selected: false,
        },
    )
}

fn select_indices(
    len: usize,
    all: bool,
    indices: Option<&str>,
) -> Result<HashSet<usize>, AideMemoError> {
    if all && indices.is_some() {
        return Err(AideMemoError::InvalidInput(
            "pass either --all or --indices, not both".to_string(),
        ));
    }
    if all {
        return Ok((0..len).collect());
    }
    let Some(raw) = indices else {
        return Err(AideMemoError::InvalidInput(
            "pass --all or --indices LIST".to_string(),
        ));
    };

    let mut out = HashSet::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((start, end)) = part.split_once('-') {
            let start = parse_one_based_index(start.trim(), len)?;
            let end = parse_one_based_index(end.trim(), len)?;
            if start > end {
                return Err(AideMemoError::InvalidInput(format!(
                    "invalid descending range: {part}"
                )));
            }
            for idx in start..=end {
                out.insert(idx);
            }
        } else {
            out.insert(parse_one_based_index(part, len)?);
        }
    }
    Ok(out)
}

fn parse_one_based_index(raw: &str, len: usize) -> Result<usize, AideMemoError> {
    let n = raw
        .parse::<usize>()
        .map_err(|e| AideMemoError::InvalidInput(format!("invalid pending index {raw:?}: {e}")))?;
    if n == 0 || n > len {
        return Err(AideMemoError::InvalidInput(format!(
            "pending index {n} out of range 1..={len}"
        )));
    }
    Ok(n - 1)
}

// The actual rendering / input loop is isolated so unit tests of the
// state machine never need to touch a terminal.
mod tui;

// ---------------------------------------------------------------------------
// Tests — pure logic only; rendering is exercised manually.
// ---------------------------------------------------------------------------
