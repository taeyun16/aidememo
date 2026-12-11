//! Handlers for `aidememo sync ...` subcommands and sync cursor persistence.

use aidememo_core::{AideMemo, AideMemoError, Config};
use std::path::Path;

use crate::cmd::mcp_serve::{StoredCursor, SyncCursorFile, sync_cursor_path, try_load_sync_cursor};
use crate::cmd::{self, IngestSub, SyncSub};

pub(super) fn handle_sync(
    path: &Path,
    config: Config,
    sub: SyncSub,
    global_json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        SyncSub::Ingest { wiki_root } => super::sync_admin::handle_ingest(
            path,
            config,
            IngestSub {
                wiki_root,
                incremental: true,
            },
        ),
        SyncSub::Pull { .. } => handle_sync_pull(path, config, sub, global_json),
        SyncSub::Push { .. } => handle_sync_push(path, config, sub, global_json),
        SyncSub::Status { url, json } => handle_sync_status(path, url, json || global_json),
    }
}

fn resolve_sync_token(
    token: Option<String>,
    token_file: Option<&Path>,
    key: &str,
) -> Option<String> {
    token
        .or_else(|| token_file.and_then(|p| cmd::auth::read_token_file(p).ok()))
        .or_else(|| {
            std::env::var("AIDEMEMO_MCP_AUTH_TOKEN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| cmd::auth::load_token_for(key))
}

fn handle_sync_pull(
    store_path: &Path,
    config: Config,
    sub: SyncSub,
    global_json: bool,
) -> Result<String, AideMemoError> {
    let SyncSub::Pull {
        url,
        token,
        token_file,
        limit,
        watch,
        json,
    } = sub
    else {
        unreachable!()
    };
    let json = json || global_json;
    let key = url.trim_end_matches('/').to_string();
    let resolved_token = resolve_sync_token(token, token_file.as_deref(), &key);
    let batch_limit = limit.unwrap_or(5000);

    if let Some(interval_sec) = watch {
        if interval_sec == 0 {
            return Err(AideMemoError::InvalidInput(
                "--watch SEC must be positive".into(),
            ));
        }
        loop {
            match drain_pull(
                store_path,
                &config,
                &key,
                resolved_token.as_deref(),
                batch_limit,
            ) {
                Ok(summary) => println!(
                    "{}",
                    render_transfer_summary_string("pulled from", &summary, json)
                ),
                Err(e) if json => println!(
                    "{}",
                    serde_json::json!({"url": key, "error": e.to_string()})
                ),
                Err(e) => eprintln!("error pulling {key}: {e}"),
            }
            std::thread::sleep(std::time::Duration::from_secs(interval_sec));
        }
    }
    let summary = drain_pull(
        store_path,
        &config,
        &key,
        resolved_token.as_deref(),
        batch_limit,
    )?;
    Ok(render_transfer_summary_string(
        "pulled from",
        &summary,
        json,
    ))
}

fn handle_sync_push(
    store_path: &Path,
    config: Config,
    sub: SyncSub,
    global_json: bool,
) -> Result<String, AideMemoError> {
    let SyncSub::Push {
        url,
        token,
        token_file,
        limit,
        json,
    } = sub
    else {
        unreachable!()
    };
    let json = json || global_json;
    let key = url.trim_end_matches('/').to_string();
    let resolved_token = resolve_sync_token(token, token_file.as_deref(), &key);
    let batch_limit = limit.unwrap_or(5000);
    let summary = drain_push(
        store_path,
        &config,
        &key,
        resolved_token.as_deref(),
        batch_limit,
    )?;
    Ok(render_transfer_summary_string("pushed to", &summary, json))
}

pub(super) fn handle_rex_sync(
    store_path: &Path,
    config: Config,
    json: bool,
) -> Result<String, AideMemoError> {
    let role = config.rex.role.trim();
    if !role.eq_ignore_ascii_case("client") {
        return Err(AideMemoError::InvalidInput(format!(
            "rex sync requires rex.role = \"client\" (current role is {role:?})"
        )));
    }
    let primary_url = config
        .rex
        .primary_url
        .trim()
        .trim_end_matches('/')
        .to_string();
    if primary_url.is_empty() {
        return Err(AideMemoError::InvalidInput(
            "rex sync requires rex.primary_url to be configured (run `aidememo rex join --url <URL>` first)".into(),
        ));
    }
    let token = resolve_sync_token(None, None, &primary_url);
    let push = drain_push(store_path, &config, &primary_url, token.as_deref(), 5000)?;
    let pull = drain_pull(store_path, &config, &primary_url, token.as_deref(), 5000)?;
    if json {
        return super::runtime::to_json(
            &serde_json::json!({
                "url": primary_url,
                "push": push,
                "pull": pull,
            }),
            "rex sync (json)",
        );
    }
    Ok(format!(
        "rex sync with {primary_url}: pushed +{} entities/+{} facts/+{} relations; pulled +{} entities/+{} facts/+{} relations",
        push.entities_inserted,
        push.facts_inserted,
        push.relations_inserted,
        pull.entities_inserted,
        pull.facts_inserted,
        pull.relations_inserted,
    ))
}

#[derive(Debug, Default, Clone, serde::Serialize)]
struct PullSummary {
    url: String,
    iterations: usize,
    entities_inserted: usize,
    entities_skipped: usize,
    facts_inserted: usize,
    facts_skipped: usize,
    relations_inserted: usize,
    relations_skipped: usize,
    errors: usize,
    cursor_entity: Option<String>,
    cursor_fact: Option<String>,
    cursor_entity_updated_at: Option<u64>,
    cursor_entity_updated_id: Option<String>,
    cursor_fact_updated_at: Option<u64>,
    cursor_fact_updated_id: Option<String>,
    cursor_relation_created_at: Option<u64>,
    cursor_relation_key: Option<String>,
    cursor_relation_generation: Option<String>,
    cursor_relation_scan_key: Option<String>,
    elapsed_ms: u128,
}

fn drain_pull(
    store_path: &Path,
    config: &Config,
    key: &str,
    token: Option<&str>,
    batch_limit: usize,
) -> Result<PullSummary, AideMemoError> {
    let started = std::time::Instant::now();
    let cursor_path = sync_cursor_path(store_path);
    let _cursor_lock = acquire_sync_cursor_lock(&cursor_path)?;
    let mut summary = PullSummary {
        url: key.to_string(),
        ..Default::default()
    };
    for _ in 0..1024 {
        let count = pull_one_cycle(
            store_path,
            config,
            &cursor_path,
            key,
            token,
            batch_limit,
            &mut summary,
        )?;
        if count == 0 || count < batch_limit {
            break;
        }
    }
    summary.elapsed_ms = started.elapsed().as_millis();
    Ok(summary)
}

fn pull_one_cycle(
    store_path: &Path,
    config: &Config,
    cursor_path: &Path,
    key: &str,
    token: Option<&str>,
    batch_limit: usize,
    summary: &mut PullSummary,
) -> Result<usize, AideMemoError> {
    let prev = try_load_sync_cursor(cursor_path)?
        .remotes
        .get(key)
        .cloned()
        .unwrap_or_default();
    let body = pull_one_batch(key, token, &prev, batch_limit)?;
    let wiki = AideMemo::open(store_path, config.clone())?;
    let stats = wiki.sync_import(&body)?;
    drop(wiki);
    let summary_count = record_cycle_stats(cursor_path, key, &prev, stats, summary)?;
    Ok(summary_count)
}

fn drain_push(
    store_path: &Path,
    config: &Config,
    key: &str,
    token: Option<&str>,
    batch_limit: usize,
) -> Result<PullSummary, AideMemoError> {
    let started = std::time::Instant::now();
    let cursor_path = sync_cursor_path(store_path);
    let _cursor_lock = acquire_sync_cursor_lock(&cursor_path)?;
    let mut summary = PullSummary {
        url: key.to_string(),
        ..Default::default()
    };
    for _ in 0..1024 {
        let count = push_one_cycle(
            store_path,
            config,
            &cursor_path,
            key,
            token,
            batch_limit,
            &mut summary,
        )?;
        if count == 0 || count < batch_limit {
            break;
        }
    }
    summary.elapsed_ms = started.elapsed().as_millis();
    Ok(summary)
}

fn push_one_cycle(
    store_path: &Path,
    config: &Config,
    cursor_path: &Path,
    key: &str,
    token: Option<&str>,
    batch_limit: usize,
    summary: &mut PullSummary,
) -> Result<usize, AideMemoError> {
    let cursor_key = format!("push:{key}");
    let prev = try_load_sync_cursor(cursor_path)?
        .remotes
        .get(&cursor_key)
        .cloned()
        .unwrap_or_default();
    let since = stored_cursor_to_sync_cursor(&prev)?;
    let wiki = AideMemo::open(store_path, config.clone())?;
    let mut buf = Vec::new();
    wiki.sync_export(
        aidememo_core::sync::SyncExportOpts {
            since,
            limit: batch_limit,
            include_relations: true,
        },
        &mut buf,
    )?;
    drop(wiki);
    let body = String::from_utf8(buf)
        .map_err(|e| AideMemoError::Internal(format!("sync export utf8: {e}")))?;
    let stats = push_one_batch(key, token, &body)?;
    record_cycle_stats(cursor_path, &cursor_key, &prev, stats, summary)
}

fn record_cycle_stats(
    cursor_path: &Path,
    cursor_key: &str,
    prev: &StoredCursor,
    stats: aidememo_core::sync::SyncImportStats,
    summary: &mut PullSummary,
) -> Result<usize, AideMemoError> {
    if stats.errors > 0 {
        return Err(AideMemoError::InvalidInput(format!(
            "sync import had {} record error(s); cursor was not advanced and the batch is safe to retry",
            stats.errors
        )));
    }

    let cycle_records = stats.entities_inserted
        + stats.entities_skipped
        + stats.facts_inserted
        + stats.facts_skipped
        + stats.relations_inserted
        + stats.relations_skipped;
    let entry = next_cursor_entry(prev, &stats.new_cursor);
    let mut cursor_file_now = try_load_sync_cursor(cursor_path)?;
    cursor_file_now
        .remotes
        .insert(cursor_key.to_string(), entry.clone());
    save_sync_cursor(cursor_path, &cursor_file_now)?;
    accumulate_pull_summary(summary, &stats, entry);
    Ok(cycle_records)
}

fn stored_cursor_to_sync_cursor(
    prev: &StoredCursor,
) -> Result<aidememo_core::sync::SyncCursor, AideMemoError> {
    let parse_ulid = |raw: Option<&str>, field: &str| {
        raw.map(|v| {
            aidememo_core::ulid::Ulid::from_string(v).map_err(|e| {
                AideMemoError::InvalidInput(format!("invalid {field} cursor ULID `{v}`: {e}"))
            })
        })
        .transpose()
    };
    Ok(aidememo_core::sync::SyncCursor {
        entity: parse_ulid(prev.entity.as_deref(), "entity")?.map(aidememo_core::EntityId),
        fact: parse_ulid(prev.fact.as_deref(), "fact")?.map(aidememo_core::FactId),
        entity_updated_at: prev.entity_updated_at,
        entity_updated_id: parse_ulid(prev.entity_updated_id.as_deref(), "entity_updated_id")?
            .map(aidememo_core::EntityId),
        fact_updated_at: prev.fact_updated_at,
        fact_updated_id: parse_ulid(prev.fact_updated_id.as_deref(), "fact_updated_id")?
            .map(aidememo_core::FactId),
        relation_created_at: prev.relation_created_at,
        relation_key: prev.relation_key.clone(),
        relation_generation: prev.relation_generation.clone(),
        relation_scan_key: prev.relation_scan_key.clone(),
    })
}

fn push_one_batch(
    key: &str,
    token: Option<&str>,
    body: &str,
) -> Result<aidememo_core::sync::SyncImportStats, AideMemoError> {
    let endpoint = format!("{key}/sync/push");
    tracing::debug!(target: "aidememo::sync", "POST {endpoint}");
    let mut req = ureq::post(&endpoint)
        .timeout(std::time::Duration::from_secs(30))
        .set("Content-Type", "application/x-ndjson");
    if let Some(t) = token.filter(|t| !t.is_empty()) {
        req = req.set("Authorization", &format!("Bearer {t}"));
    }
    let resp = req
        .send_string(body)
        .map_err(|e| AideMemoError::Internal(format!("sync push HTTP failed: {e}")))?;
    if resp.status() != 200 {
        return Err(AideMemoError::Internal(format!(
            "sync push returned HTTP {}: {}",
            resp.status(),
            resp.into_string().unwrap_or_default()
        )));
    }
    resp.into_json()
        .map_err(|e| AideMemoError::Internal(format!("sync push response parse: {e}")))
}

fn next_cursor_entry(prev: &StoredCursor, next: &aidememo_core::sync::SyncCursor) -> StoredCursor {
    let merge_pair = |next_ts: Option<u64>,
                      next_id: Option<String>,
                      prev_ts: Option<u64>,
                      prev_id: Option<String>| match next_ts {
        Some(ts) => (Some(ts), next_id),
        None => (prev_ts, prev_id),
    };
    let (entity_updated_at, entity_updated_id) = merge_pair(
        next.entity_updated_at,
        next.entity_updated_id.map(|id| id.0.to_string()),
        prev.entity_updated_at,
        prev.entity_updated_id.clone(),
    );
    let (fact_updated_at, fact_updated_id) = merge_pair(
        next.fact_updated_at,
        next.fact_updated_id.map(|id| id.0.to_string()),
        prev.fact_updated_at,
        prev.fact_updated_id.clone(),
    );
    let legacy_changed = next.relation_created_at != prev.relation_created_at
        || next.relation_key.as_deref() != prev.relation_key.as_deref();
    let (relation_generation, relation_scan_key) =
        if let Some(generation) = next.relation_generation.clone() {
            (Some(generation), next.relation_scan_key.clone())
        } else if legacy_changed {
            (None, None)
        } else {
            (
                prev.relation_generation.clone(),
                prev.relation_scan_key.clone(),
            )
        };
    StoredCursor {
        entity: next
            .entity
            .map(|e| e.0.to_string())
            .or_else(|| prev.entity.clone()),
        fact: next
            .fact
            .map(|f| f.0.to_string())
            .or_else(|| prev.fact.clone()),
        entity_updated_at,
        entity_updated_id,
        fact_updated_at,
        fact_updated_id,
        relation_created_at: next.relation_created_at.or(prev.relation_created_at),
        relation_key: next
            .relation_key
            .clone()
            .or_else(|| prev.relation_key.clone()),
        relation_generation,
        relation_scan_key,
        last_pulled_at: aidememo_core::time::current_epoch_ms(),
    }
}

fn accumulate_pull_summary(
    s: &mut PullSummary,
    st: &aidememo_core::sync::SyncImportStats,
    e: StoredCursor,
) {
    s.iterations += 1;
    s.entities_inserted += st.entities_inserted;
    s.entities_skipped += st.entities_skipped;
    s.facts_inserted += st.facts_inserted;
    s.facts_skipped += st.facts_skipped;
    s.relations_inserted += st.relations_inserted;
    s.relations_skipped += st.relations_skipped;
    s.errors += st.errors;
    s.cursor_entity = e.entity;
    s.cursor_fact = e.fact;
    s.cursor_entity_updated_at = e.entity_updated_at;
    s.cursor_entity_updated_id = e.entity_updated_id;
    s.cursor_fact_updated_at = e.fact_updated_at;
    s.cursor_fact_updated_id = e.fact_updated_id;
    s.cursor_relation_created_at = e.relation_created_at;
    s.cursor_relation_key = e.relation_key;
    s.cursor_relation_generation = e.relation_generation;
    s.cursor_relation_scan_key = e.relation_scan_key;
}

fn pull_one_batch(
    key: &str,
    token: Option<&str>,
    prev: &StoredCursor,
    batch_limit: usize,
) -> Result<String, AideMemoError> {
    use std::io::Read;
    let endpoint = build_sync_pull_endpoint(key, prev, batch_limit);
    tracing::debug!(target: "aidememo::sync", "GET {endpoint}");
    let mut req = ureq::get(&endpoint);
    if let Some(t) = token.filter(|t| !t.is_empty()) {
        req = req.set("Authorization", &format!("Bearer {t}"));
    }
    let resp = req
        .call()
        .map_err(|e| AideMemoError::Internal(format!("sync pull HTTP failed: {e}")))?;
    if resp.status() != 200 {
        return Err(AideMemoError::Internal(format!(
            "sync pull returned HTTP {}: {}",
            resp.status(),
            resp.into_string().unwrap_or_default()
        )));
    }
    let mut body = String::new();
    resp.into_reader()
        .read_to_string(&mut body)
        .map_err(|e| AideMemoError::Internal(format!("sync pull body read: {e}")))?;
    Ok(body)
}

fn build_sync_pull_endpoint(key: &str, prev: &StoredCursor, batch_limit: usize) -> String {
    let mut endpoint = format!("{key}/sync/since?limit={batch_limit}");
    let pairs: [(&str, Option<String>); 10] = [
        ("entity", prev.entity.clone()),
        ("fact", prev.fact.clone()),
        (
            "entity_updated_at",
            prev.entity_updated_at.map(|v| v.to_string()),
        ),
        ("entity_updated_id", prev.entity_updated_id.clone()),
        (
            "fact_updated_at",
            prev.fact_updated_at.map(|v| v.to_string()),
        ),
        ("fact_updated_id", prev.fact_updated_id.clone()),
        (
            "relation_created_at",
            prev.relation_created_at.map(|v| v.to_string()),
        ),
        ("relation_key", prev.relation_key.clone()),
        ("relation_generation", prev.relation_generation.clone()),
        ("relation_scan_key", prev.relation_scan_key.clone()),
    ];
    for (param, value) in pairs {
        if let Some(val) = value {
            endpoint.push_str(&format!("&{param}={val}"));
        }
    }
    endpoint
}

fn render_transfer_summary_string(verb: &str, s: &PullSummary, json: bool) -> String {
    if json {
        return serde_json::to_string_pretty(s).unwrap_or_else(|_| "{}".to_string());
    }
    format!(
        "{verb} {} in {} iter, {} ms: +{} entities, +{} facts, +{} relations ({} skipped, {} errors); cursor → entity={:?} fact={:?}",
        s.url,
        s.iterations,
        s.elapsed_ms,
        s.entities_inserted,
        s.facts_inserted,
        s.relations_inserted,
        s.entities_skipped + s.facts_skipped + s.relations_skipped,
        s.errors,
        s.cursor_entity,
        s.cursor_fact,
    )
}

fn handle_sync_status(
    store_path: &Path,
    url: Option<String>,
    json: bool,
) -> Result<String, AideMemoError> {
    let cursor_path = sync_cursor_path(store_path);
    let cursor = try_load_sync_cursor(&cursor_path)?;
    let now = aidememo_core::time::current_epoch_ms();
    let filter = url.as_deref().map(|u| u.trim_end_matches('/'));
    if json {
        let entries: Vec<_> = cursor
            .remotes
            .iter()
            .filter(|(k, _)| filter.is_none_or(|f| k.as_str() == f))
            .map(|(k, e)| {
                let mut val = serde_json::to_value(e).unwrap_or_default();
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("url".into(), serde_json::json!(k));
                    obj.insert(
                        "age_ms".into(),
                        serde_json::json!(now.saturating_sub(e.last_pulled_at)),
                    );
                }
                val
            })
            .collect();
        return Ok(serde_json::json!({
            "store": store_path.display().to_string(),
            "cursor_file": cursor_path.display().to_string(),
            "remotes": entries,
        })
        .to_string());
    }
    if cursor.remotes.is_empty() {
        return Ok(format!(
            "no remotes recorded (cursor file: {})",
            cursor_path.display()
        ));
    }
    let mut out = format!("sync status — {}\n", cursor_path.display());
    for (k, e) in cursor
        .remotes
        .iter()
        .filter(|(k, _)| filter.is_none_or(|f| k.as_str() == f))
    {
        out.push_str(&format!(
            "  {k}\n    last_pulled_at: {} ({} sec ago)\n    cursor: entity={:?} fact={:?}\n    updated: entity=({:?}, {:?}) fact=({:?}, {:?})\n    relation: legacy=({:?}, {:?}) snapshot=({:?}, {:?})\n",
            e.last_pulled_at, now.saturating_sub(e.last_pulled_at) / 1000,
            e.entity, e.fact, e.entity_updated_at, e.entity_updated_id,
            e.fact_updated_at, e.fact_updated_id, e.relation_created_at, e.relation_key,
            e.relation_generation, e.relation_scan_key,
        ));
    }
    Ok(out)
}

fn acquire_sync_cursor_lock(cursor_path: &Path) -> Result<std::fs::File, AideMemoError> {
    let name = cursor_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "wiki.sync.json".into());
    let lock_path = cursor_path.with_file_name(format!("{name}.lock"));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|source| {
            AideMemoError::Internal(format!(
                "open sync cursor lock {}: {source}",
                lock_path.display()
            ))
        })?;
    file.lock().map_err(|source| {
        AideMemoError::Internal(format!(
            "lock sync cursor {}: {source}",
            lock_path.display()
        ))
    })?;
    Ok(file)
}

fn save_sync_cursor(path: &Path, cursor: &SyncCursorFile) -> Result<(), AideMemoError> {
    let bytes = serde_json::to_vec_pretty(cursor).map_err(|source| AideMemoError::Serialize {
        context: "sync cursor".into(),
        source,
    })?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "wiki.sync.json".into());
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", aidememo_core::ulid::Ulid::new()));
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .map_err(|e| {
            AideMemoError::Internal(format!(
                "create sync cursor tempfile {}: {e}",
                tmp.display()
            ))
        })?;
    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write as _;
        file.write_all(&bytes)?;
        file.write_all(b"\n")?;
        file.sync_all()
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(AideMemoError::Internal(format!(
            "write sync cursor tempfile {}: {e}",
            tmp.display()
        )));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(AideMemoError::Internal(format!(
            "persist sync cursor {}: {e}",
            path.display()
        )));
    }
    Ok(())
}
