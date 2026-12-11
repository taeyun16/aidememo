//! Handlers for backup, branch, export/import, stats, ingest, consolidate,
//! vector-rebuild, config, model, and analytics commands.

use aidememo_core::{AideMemo, AideMemoError, Config, ExportScope, FactType};
use std::path::Path;

use super::runtime::{fmt, read_stdin_string, to_json, with_wiki, with_wiki_mut};
use crate::cmd::{
    self, BackupSub, BranchSub, ConfigSub, ConsolidateSub, ExportSub, ImportSub, IngestSub,
    ModelSub, StatsSub, VectorRebuildSub,
};
use crate::output;

fn emit_job_status(state: &str, kind: &str, progress: Option<u8>, title: &str, msg: &str) {
    crate::rex_tty::emit_status(state, None, Some(kind), progress, Some(title), Some(msg));
}

fn with_job_status(
    kind: &str,
    title: &str,
    start_msg: &str,
    fail_title: &str,
    f: impl FnOnce() -> Result<(String, String), AideMemoError>,
) -> Result<String, AideMemoError> {
    emit_job_status("working", kind, None, title, start_msg);
    match f() {
        Ok((rendered, summary)) => {
            emit_job_status("done", kind, Some(100), title, &summary);
            Ok(rendered)
        }
        Err(e) => {
            emit_job_status("error", kind, None, fail_title, &e.to_string());
            Err(e)
        }
    }
}

#[cfg(feature = "s3")]
fn block_on_s3<T>(
    fut: impl std::future::Future<Output = Result<T, AideMemoError>>,
) -> Result<T, AideMemoError> {
    tokio::runtime::Runtime::new()
        .map_err(|source| AideMemoError::Internal(format!("create Tokio runtime: {source}")))?
        .block_on(fut)
}

macro_rules! s3_or_local {
    ($uri:expr, $feature_label:expr, $s3_fut:expr, $local_expr:expr) => {
        if aidememo_core::backup::is_s3_uri($uri) {
            #[cfg(feature = "s3")]
            {
                block_on_s3($s3_fut)?
            }
            #[cfg(not(feature = "s3"))]
            {
                return Err(AideMemoError::InvalidInput(format!(
                    "{} requires a CLI build with `--features s3`",
                    $feature_label
                )));
            }
        } else {
            $local_expr?
        }
    };
}

pub(super) fn handle_backup(
    path: &Path,
    config: Config,
    sub: BackupSub,
    global_json: bool,
) -> Result<String, AideMemoError> {
    let backend = &config.store.backend;
    match sub {
        BackupSub::Create { json, destination } => {
            let r = s3_or_local!(
                &destination,
                "S3 backup",
                aidememo_core::backup::create_s3_backup(path, backend, &destination),
                aidememo_core::backup::create_local_backup(path, backend, Path::new(&destination))
            );
            if json || global_json {
                return to_json(&r, "backup create report");
            }
            Ok(format!(
                "backup created: {}\nmanifest: {}\ndatabase: {}\ncold database: {}\nsha256: {}",
                r.destination,
                r.manifest_uri,
                r.database_uri,
                r.cold_database_uri.as_deref().unwrap_or("none"),
                r.manifest.database.sqlite_sha256
            ))
        }
        BackupSub::Restore {
            force,
            json,
            source,
        } => {
            let r = s3_or_local!(
                &source,
                "S3 restore",
                aidememo_core::backup::restore_s3_backup(&source, path, backend, force),
                aidememo_core::backup::restore_local_backup(
                    Path::new(&source),
                    path,
                    backend,
                    force
                )
            );
            if json || global_json {
                return to_json(&r, "backup restore report");
            }
            Ok(format!(
                "backup restored: {}\nsource: {}\nrestored cold: {}\nprevious: {}\nprevious cold: {}\nremoved sidecars: {}",
                r.restored_store,
                r.source,
                r.restored_cold_store.as_deref().unwrap_or("none"),
                r.previous_store.as_deref().unwrap_or("none"),
                r.previous_cold_store.as_deref().unwrap_or("none"),
                r.removed_sidecars.len()
            ))
        }
    }
}

pub(super) fn handle_branch(
    path: &Path,
    config: Config,
    sub: BranchSub,
    global_json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        BranchSub::Push {
            branch,
            base,
            json,
            destination,
        } => {
            let base_manifest = base
                .as_deref()
                .map(|src| {
                    Ok::<_, AideMemoError>(s3_or_local!(
                        src,
                        "S3 branch base",
                        aidememo_core::backup::read_s3_backup_manifest(src),
                        aidememo_core::backup::read_local_backup_manifest(Path::new(src))
                    ))
                })
                .transpose()?;
            let r = s3_or_local!(
                &destination,
                "S3 branch push",
                aidememo_core::branch::push_s3_branch(
                    path,
                    config.clone(),
                    &branch,
                    base_manifest.as_ref(),
                    &destination
                ),
                aidememo_core::branch::push_local_branch(
                    path,
                    config,
                    &branch,
                    base_manifest.as_ref(),
                    Path::new(&destination)
                )
            );
            if json || global_json {
                return to_json(&r, "branch push report");
            }
            Ok(format!(
                "branch pushed: {}\nsegment: {}\nmanifest: {}\nrecords: {}\nmode: {:?}",
                r.branch_id, r.segment_uri, r.manifest_uri, r.records_exported, r.export_mode
            ))
        }
        BranchSub::Merge {
            branch,
            json,
            source,
        } => {
            let r = s3_or_local!(
                &source,
                "S3 branch merge",
                aidememo_core::branch::merge_s3_branches(
                    path,
                    config.clone(),
                    &source,
                    branch.as_deref()
                ),
                aidememo_core::branch::merge_local_branches(
                    path,
                    config,
                    Path::new(&source),
                    branch.as_deref()
                )
            );
            if json || global_json {
                return to_json(&r, "branch merge report");
            }
            Ok(format!(
                "branch merge complete: {}\nsegments: {}\n+{} entities, +{} facts, +{} relations\nskipped: {} entities, {} facts, {} relations\nerrors: {}",
                r.source,
                r.segments_merged,
                r.entities_inserted,
                r.facts_inserted,
                r.relations_inserted,
                r.entities_skipped,
                r.facts_skipped,
                r.relations_skipped,
                r.errors
            ))
        }
    }
}

pub(super) fn handle_export(
    path: &Path,
    config: Config,
    sub: ExportSub,
) -> Result<String, AideMemoError> {
    with_wiki(path, config, |wiki| {
        let scope = match sub.scope.as_deref() {
            Some("entities") => ExportScope::Entities,
            Some("relations") => ExportScope::Relations,
            Some("facts") => ExportScope::Facts,
            _ => ExportScope::All,
        };
        let mut output = Vec::new();
        let stats = wiki.export_jsonl(&mut output, scope)?;
        let content =
            String::from_utf8(output).map_err(|e| AideMemoError::Internal(e.to_string()))?;
        if let Some(out_path) = sub.output {
            std::fs::write(&out_path, &content)
                .map_err(|e| AideMemoError::Internal(format!("Failed to write file: {e}")))?;
            return Ok(format!(
                "Exported to {}: {} entities, {} relations, {} facts",
                out_path.display(),
                stats.entities_exported,
                stats.relations_exported,
                stats.facts_exported
            ));
        }
        Ok(content)
    })
}

pub(super) fn handle_import(
    path: &Path,
    config: Config,
    sub: ImportSub,
) -> Result<String, AideMemoError> {
    with_wiki_mut(path, config, |wiki| {
        let content = match sub.path.as_ref() {
            Some(p) => std::fs::read_to_string(p)
                .map_err(|e| AideMemoError::Internal(format!("Failed to read file: {e}")))?,
            None => read_stdin_string()?,
        };
        let stats = wiki.import_jsonl(&mut std::io::Cursor::new(content))?;
        Ok(format!(
            "Imported: {} entities, {} relations, {} facts ({} errors)",
            stats.entities_imported, stats.relations_imported, stats.facts_imported, stats.errors
        ))
    })
}

pub(super) fn handle_stats(
    path: &Path,
    config: Config,
    _sub: StatsSub,
    json: bool,
) -> Result<String, AideMemoError> {
    with_wiki(path, config, |wiki| {
        output::format_stats(&wiki.stats()?, fmt(json))
    })
}

pub(super) fn handle_vector_rebuild(
    path: &Path,
    config: Config,
    sub: VectorRebuildSub,
) -> Result<String, AideMemoError> {
    with_job_status(
        "index",
        "AideMemo vector rebuild",
        "Rebuilding HNSW vector index",
        "AideMemo vector rebuild failed",
        || {
            let wiki = AideMemo::open(path, config)?;
            let started = std::time::Instant::now();
            let stats =
                wiki.vector_index_rebuild_with_opts(aidememo_core::types::VectorRebuildOpts {
                    current_only: sub.current_only,
                })?;
            let elapsed_ms = started.elapsed().as_millis();
            let summary = format!("Indexed {} facts in {elapsed_ms} ms", stats.facts_indexed);
            if sub.json {
                let rendered = to_json(
                    &serde_json::json!({
                        "facts_indexed": stats.facts_indexed,
                        "superseded_skipped": stats.superseded_skipped,
                        "current_only": sub.current_only,
                        "elapsed_ms": elapsed_ms,
                    }),
                    "vector-rebuild",
                )?;
                return Ok((rendered, summary));
            }
            let rendered = if stats.facts_indexed == 0 {
                format!("No facts to index — sidecar removed (took {elapsed_ms} ms).")
            } else if sub.current_only {
                format!(
                    "Rebuilt HNSW index over {} current facts ({} superseded skipped) in {elapsed_ms} ms.",
                    stats.facts_indexed, stats.superseded_skipped
                )
            } else {
                format!(
                    "Rebuilt HNSW index over {} facts in {elapsed_ms} ms.",
                    stats.facts_indexed
                )
            };
            Ok((rendered, summary))
        },
    )
}

pub(super) fn handle_consolidate(
    path: &Path,
    config: Config,
    sub: ConsolidateSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let label = if sub.gac {
        "Running GAC memory consolidation"
    } else {
        "Running semantic memory consolidation"
    };
    with_job_status(
        "consolidate",
        "AideMemo consolidate",
        label,
        "AideMemo consolidate failed",
        || {
            let rendered = with_wiki(path, config, |wiki| {
                if sub.gac {
                    run_consolidate_gac(&wiki, &sub, json)
                } else {
                    run_consolidate_semantic(&wiki, &sub, json)
                }
            })?;
            Ok((rendered, "Consolidation complete".to_string()))
        },
    )
}

fn run_consolidate_gac(
    wiki: &AideMemo,
    sub: &ConsolidateSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let started = std::time::Instant::now();
    let protected_types: Vec<FactType> = sub
        .gac_protect
        .as_deref()
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(FactType::parse)
                .collect()
        })
        .unwrap_or_default();
    let opts = aidememo_core::types::GacOpts {
        theta: sub.gac_theta.unwrap_or(0.85),
        dry_run: sub.dry_run,
        spread_residual_budget: sub.gac_spread_budget.unwrap_or(0),
        use_cold_tier: sub.gac_cold_tier,
        protected_types,
    };
    let s = wiki.consolidate_gac(opts.clone())?;
    let elapsed_ms = started.elapsed().as_millis();
    if json || sub.json {
        return to_json(
            &serde_json::json!({
                "strategy": "gac",
                "theta": s.theta,
                "dry_run": sub.dry_run,
                "use_cold_tier": opts.use_cold_tier,
                "spread_residual_budget": opts.spread_residual_budget,
                "facts_processed": s.facts_processed,
                "n_clusters": s.n_clusters,
                "n_singletons": s.n_singletons,
                "n_multi_clusters": s.n_multi_clusters,
                "tight_clusters": s.tight_clusters,
                "spread_clusters": s.spread_clusters,
                "tight_facts": s.tight_facts,
                "spread_facts": s.spread_facts,
                "max_cluster_size": s.max_cluster_size,
                "max_dbar": s.max_dbar,
                "tight_collapsed": s.tight_collapsed,
                "spread_archived": s.spread_archived,
                "archived_to_cold": s.archived_to_cold,
                "protected_skipped": s.protected_skipped,
                "elapsed_ms": elapsed_ms,
            }),
            "consolidate-gac",
        );
    }
    let mode = if sub.dry_run {
        "dry-run"
    } else if opts.use_cold_tier {
        "applied (cold-tier)"
    } else {
        "applied (supersede)"
    };
    let protect = if s.protected_skipped > 0 {
        format!(", protected_skipped {}", s.protected_skipped)
    } else {
        String::new()
    };
    Ok(format!(
        "GAC {mode} (θ={:.2}, θ'={:.2}, budget={}) — {} facts, {} clusters ({} singletons + {} multi), {} tight ({} facts) / {} spread ({} facts), max cluster size {}, max d̄={:.3}, collapsed {} tight + {} spread, archived_to_cold {}{protect}, in {elapsed_ms} ms.",
        s.theta,
        1.0 - s.theta,
        opts.spread_residual_budget,
        s.facts_processed,
        s.n_clusters,
        s.n_singletons,
        s.n_multi_clusters,
        s.tight_clusters,
        s.tight_facts,
        s.spread_clusters,
        s.spread_facts,
        s.max_cluster_size,
        s.max_dbar,
        s.tight_collapsed,
        s.spread_archived,
        s.archived_to_cold,
    ))
}

fn run_consolidate_semantic(
    wiki: &AideMemo,
    sub: &ConsolidateSub,
    json: bool,
) -> Result<String, AideMemoError> {
    let started = std::time::Instant::now();
    let mut opts = aidememo_core::ConsolidateOpts {
        dry_run: sub.dry_run,
        ..Default::default()
    };
    if let Some(t) = sub.semantic_threshold {
        opts.semantic_threshold = t;
    }
    for spec in &sub.ttl {
        let (t, d) = spec.split_once('=').ok_or_else(|| {
            AideMemoError::InvalidInput(format!("--ttl expects TYPE=DAYS, got '{spec}'"))
        })?;
        let days: u64 = d
            .parse()
            .map_err(|e| AideMemoError::InvalidInput(format!("--ttl '{spec}' DAYS: {e}")))?;
        opts.ttl_days_by_type.insert(t.to_lowercase(), days);
    }
    let stats = wiki.consolidate_semantic(opts.clone())?;
    let elapsed_ms = started.elapsed().as_millis();
    if json || sub.json {
        return to_json(
            &serde_json::json!({
                "facts_processed": stats.facts_processed,
                "pairs_found": stats.pairs_found,
                "supersedes_applied": stats.supersedes_applied,
                "expired_applied": stats.expired_applied,
                "max_cosine": stats.max_cosine,
                "threshold": opts.semantic_threshold,
                "ttl_days_by_type": opts.ttl_days_by_type,
                "dry_run": sub.dry_run,
                "elapsed_ms": elapsed_ms,
            }),
            "consolidate",
        );
    }
    let verb = if sub.dry_run {
        "would apply"
    } else {
        "applied"
    };
    let ttl_summary = if opts.ttl_days_by_type.is_empty() {
        String::new()
    } else {
        let parts: Vec<_> = opts
            .ttl_days_by_type
            .iter()
            .map(|(k, v)| format!("{k}={v}d"))
            .collect();
        format!(
            ", {} expired ({}) {verb}",
            stats.expired_applied,
            parts.join(",")
        )
    };
    Ok(format!(
        "consolidate{} — {} facts processed, {} pair(s) ≥ {:.2} cosine, {} supersede(s) {verb}{ttl_summary} (max cosine seen: {:.3}) in {elapsed_ms} ms.",
        if sub.dry_run { " (dry-run)" } else { "" },
        stats.facts_processed,
        stats.pairs_found,
        opts.semantic_threshold,
        stats.supersedes_applied,
        stats.max_cosine,
    ))
}

pub(super) fn handle_ingest(
    path: &Path,
    config: Config,
    sub: IngestSub,
) -> Result<String, AideMemoError> {
    let wiki = AideMemo::open(path, config)?;
    let stats = wiki.ingest(&sub.wiki_root, sub.incremental)?;
    let mut lines = vec![format!(
        "Ingest complete: {} files scanned, +{} entities, +{} relations, +{} facts",
        stats.files_scanned, stats.entities_added, stats.relations_added, stats.facts_added
    )];
    if stats.entities_updated > 0 {
        lines.push(format!(
            "  ({} entities refreshed from frontmatter)",
            stats.entities_updated
        ));
    }
    if !stats.errors.is_empty() {
        lines.push(format!("  {} errors (see logs)", stats.errors.len()));
        lines.extend(stats.errors.iter().take(5).map(|e| format!("    - {e}")));
    }
    Ok(lines.join("\n"))
}

pub(super) fn handle_config(config: Config, sub: ConfigSub) -> Result<String, AideMemoError> {
    match sub {
        ConfigSub::List => to_json(&config, "config"),
        ConfigSub::Get { key } => config
            .get(&key)
            .ok_or(AideMemoError::ConfigKeyNotFound(key)),
        ConfigSub::Set { key, value } => {
            let mut config = config;
            config.set(&key, &value)?;
            config.save()?;
            Ok(format!("Set {key} = {value}"))
        }
    }
}

pub(super) fn handle_model(config: Config, sub: ModelSub) -> Result<String, AideMemoError> {
    cmd::model::run_model(config, sub)
}

pub(super) fn handle_analytics(
    path: &Path,
    config: Config,
    sub: cmd::AnalyticsCommand,
    json: bool,
) -> Result<String, AideMemoError> {
    with_wiki(path, config, |wiki| {
        cmd::analytics::run_analytics(sub, &wiki, json)
    })
}
