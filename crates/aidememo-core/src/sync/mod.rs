//! Pull-only delta sync between two aidememo stores (Phase 2).
//!
//! Wire format is JSONL — one record per line, line-prefixed with a
//! `kind` discriminator so the receiver can dispatch without a full
//! envelope schema. Each line is one of:
//!
//! ```jsonl
//! {"kind":"header","schema":2,"upstream_clock_ms":1741540123456}
//! {"kind":"entity","data":<EntityRecord>}
//! {"kind":"fact","data":<FactRecord>}
//! {"kind":"relation","data":<RelationRecord>}
//! {"kind":"cursor","entity":"01J...","fact":"01J...","entity_updated_at":1741540123000,"entity_updated_id":"01J...","relation_generation":"ab12...","relation_scan_key":null}
//! ```
//!
//! The trailing `cursor` line tells the puller "no more records past
//! this point in this batch — start your next pull from these ULIDs".
//! Both the entity and fact cursors are emitted independently because
//! their ULID streams advance at very different rates.
//!
//! Sync is one-way (upstream → downstream). The shared `aidememo mcp-serve`
//! is the canonical writer; downstream agents pull periodically into a
//! local read cache. Multi-master writes with conflict resolution are
//! Phase 3 — not in this module. Relations replicate as append/upsert records;
//! deletions are not represented on this wire and therefore do not propagate.

pub mod backup;
pub mod branch;

use crate::AideMemo;
use crate::error::{AideMemoError, Result};
use crate::types::{EntityId, EntityRecord, FactId, FactListOpts, FactRecord, ListOpts};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;
use ulid::Ulid;

/// Wire schema version. Receivers should reject blobs with a higher
/// schema than they understand to keep operators from silently
/// importing newer formats with missing fields.
pub const SYNC_SCHEMA: u32 = 2;

/// Cursor pair — where a downstream agent left off on its last pull
/// from a given upstream. Two dimensions per record kind:
///
/// * **ULID cursor** (`entity` / `fact`) — high-water for new
///   inserts. ULID is time-sortable, so "anything strictly above
///   this ULID is new".
/// * **update cursor** (`entity_updated_at` + `entity_updated_id`, and the
///   corresponding fact pair) — stable high-water for in-place mutations on
///   already-pulled records.
///   `supersede`, `pin`, `entity_describe`, etc. bump `updated_at`
///   without changing the ULID, so we need a second cursor to
///   notice them.
///
/// Phase 2 stored only the ULID pair. Every later field uses
/// `#[serde(default)]` so existing `<store>.sync.json` cursor files keep
/// loading and safely replay the newly tracked record class once.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCursor {
    /// Last entity ULID the downstream successfully applied.
    pub entity: Option<EntityId>,
    /// Last fact ULID the downstream successfully applied.
    pub fact: Option<FactId>,
    /// Highest `updated_at` (epoch ms) the downstream has seen for
    /// any entity. Drives the "in-place updates" pass.
    #[serde(default)]
    pub entity_updated_at: Option<u64>,
    /// Entity-ID tie-breaker for records sharing `entity_updated_at`.
    /// A missing ID is a legacy timestamp-only cursor and deliberately
    /// replays every record at the boundary timestamp once.
    #[serde(default)]
    pub entity_updated_id: Option<EntityId>,
    /// Highest `updated_at` (epoch ms) the downstream has seen for
    /// any fact. Drives the "in-place updates" pass.
    #[serde(default)]
    pub fact_updated_at: Option<u64>,
    /// Fact-ID tie-breaker for records sharing `fact_updated_at`.
    #[serde(default)]
    pub fact_updated_id: Option<FactId>,
    /// Creation-time high-water for relations. Relations have no ULID, so
    /// pagination uses `(created_at, relation_key)` as a stable cursor.
    /// Missing on pre-relation-cursor files, which intentionally triggers one
    /// idempotent full relation pass on the next pull.
    #[serde(default)]
    pub relation_created_at: Option<u64>,
    /// Deterministic tie-breaker for relations created in the same
    /// millisecond. The value is URL-safe so CLI pull can send it directly as
    /// a query parameter.
    #[serde(default)]
    pub relation_key: Option<String>,
    /// Digest of the complete, stably sorted relation snapshot. A changed
    /// generation restarts an idempotent full relation scan, which catches
    /// late historical inserts and in-place relation content changes.
    #[serde(default)]
    pub relation_generation: Option<String>,
    /// Stable pagination key inside `relation_generation`. `None` together
    /// with a matching generation means that snapshot is fully consumed.
    #[serde(default)]
    pub relation_scan_key: Option<String>,
}

/// Options for `AideMemo::sync_export`.
#[derive(Debug, Clone, Default)]
pub struct SyncExportOpts {
    /// Cursor from the downstream's previous pull. None = full export.
    pub since: SyncCursor,
    /// Maximum number of records (entities + facts + relations) to
    /// emit in this batch. The downstream can drive multiple pulls
    /// in a loop until it sees fewer than `limit` records returned.
    /// 0 = unbounded.
    pub limit: usize,
    /// Include relations in the export. Relations have no ULID, so current
    /// clients use snapshot generation + scan-key pagination; legacy clients
    /// retain `(created_at, relation_key)` fallback semantics.
    pub include_relations: bool,
}

/// Stats for `AideMemo::sync_import`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncImportStats {
    pub entities_inserted: usize,
    pub entities_skipped: usize,
    pub facts_inserted: usize,
    pub facts_skipped: usize,
    pub relations_inserted: usize,
    pub relations_skipped: usize,
    pub errors: usize,
    /// Cursor advance to record locally after this batch — copy of
    /// the trailing `cursor` line emitted by the upstream.
    pub new_cursor: SyncCursor,
}

/// Extract the trailing cursor from a sync JSONL blob.
///
/// Branch logs and backup manifests use this to remember the high-water mark
/// produced by `sync_export` without applying the export to another store.
pub fn cursor_from_jsonl(jsonl: &str) -> Result<SyncCursor> {
    Ok(preflight_sync_jsonl(jsonl)?.cursor)
}

impl AideMemo {
    /// Emit a JSONL delta in two passes:
    ///   1. **Inserts** — entities / facts whose ULID is strictly
    ///      above `since.entity` / `since.fact`.
    ///   2. **Updates** — entities / facts whose ULID is *at or below*
    ///      that cursor (i.e. already pulled before) but whose
    ///      `(updated_at, id)` is strictly above the corresponding update
    ///      cursor. Catches `supersede`, `pin`, `entity_describe`, and other
    ///      in-place mutations without dropping same-millisecond ties.
    ///
    /// Both passes share the same `limit` budget and the same output
    /// stream. Insert-pass records do not advance update watermarks; after the
    /// ULID streams drain, those records replay once through the update pass.
    pub fn sync_export(&self, opts: SyncExportOpts, writer: &mut dyn Write) -> Result<usize> {
        let header = serde_json::json!({
            "kind": "header",
            "schema": SYNC_SCHEMA,
            "upstream_clock_ms": crate::time::current_epoch_ms(),
        });
        writeln!(writer, "{header}").map_err(io_serialize)?;

        let limit = if opts.limit == 0 {
            usize::MAX
        } else {
            opts.limit
        };
        let mut cursor = opts.since.clone();
        let mut emitted = self.export_entities(&opts.since, limit, &mut cursor, writer)?;
        if emitted < limit {
            emitted += self.export_facts(&opts.since, limit - emitted, &mut cursor, writer)?;
        }
        if opts.include_relations && emitted < limit {
            emitted += export_relations(
                self.store.read().relations_list_all()?,
                &opts.since,
                limit - emitted,
                &mut cursor,
                writer,
            )?;
        }

        let cursor_line = serde_json::json!({
            "kind": "cursor",
            "entity": cursor.entity.map(|e| e.0.to_string()),
            "fact": cursor.fact.map(|f| f.0.to_string()),
            "entity_updated_at": cursor.entity_updated_at,
            "entity_updated_id": cursor.entity_updated_id.map(|e| e.0.to_string()),
            "fact_updated_at": cursor.fact_updated_at,
            "fact_updated_id": cursor.fact_updated_id.map(|f| f.0.to_string()),
            "relation_created_at": cursor.relation_created_at,
            "relation_key": cursor.relation_key,
            "relation_generation": cursor.relation_generation,
            "relation_scan_key": cursor.relation_scan_key,
        });
        writeln!(writer, "{cursor_line}").map_err(io_serialize)?;
        Ok(emitted)
    }

    fn export_entities(
        &self,
        since: &SyncCursor,
        budget: usize,
        cursor: &mut SyncCursor,
        writer: &mut dyn Write,
    ) -> Result<usize> {
        let store = self.store.read();
        let summaries = store.entity_list(ListOpts {
            limit: Some(usize::MAX),
            ..Default::default()
        })?;
        let mut new_entities = Vec::new();
        let mut updates = Vec::new();
        for s in &summaries {
            let Ok(rec) = store.entity_get_by_id(s.id) else {
                continue;
            };
            if since.entity.is_none_or(|cut| rec.id.0 > cut.0) {
                new_entities.push(rec);
            } else if update_is_after_cursor(
                rec.updated_at,
                rec.id.0,
                since.entity_updated_at,
                since.entity_updated_id.map(|id| id.0),
            ) {
                updates.push(rec);
            }
        }
        new_entities.sort_by_key(|e| e.id.0);
        let mut emitted = write_sync_batch("entity", &new_entities, budget, writer, |e| {
            cursor.entity = Some(e.id);
        })?;
        if emitted < budget && since.entity.is_some() {
            updates.sort_by_key(|e| (e.updated_at, e.id.0));
            emitted += write_sync_batch("entity", &updates, budget - emitted, writer, |e| {
                cursor.entity_updated_at = Some(e.updated_at);
                cursor.entity_updated_id = Some(e.id);
            })?;
        }
        Ok(emitted)
    }

    fn export_facts(
        &self,
        since: &SyncCursor,
        budget: usize,
        cursor: &mut SyncCursor,
        writer: &mut dyn Write,
    ) -> Result<usize> {
        let all_facts = self.store.read().fact_list(FactListOpts {
            limit: None,
            ..Default::default()
        })?;
        let mut new_facts = Vec::new();
        let mut updates = Vec::new();
        for f in &all_facts {
            if since.fact.is_none_or(|cut| f.id.0 > cut.0) {
                new_facts.push(f.clone());
            } else if update_is_after_cursor(
                f.updated_at,
                f.id.0,
                since.fact_updated_at,
                since.fact_updated_id.map(|id| id.0),
            ) {
                updates.push(f.clone());
            }
        }
        new_facts.sort_by_key(|f| f.id.0);
        let mut emitted = write_sync_batch("fact", &new_facts, budget, writer, |f| {
            cursor.fact = Some(f.id);
        })?;
        if emitted < budget && since.fact.is_some() {
            updates.sort_by_key(|f| (f.updated_at, f.id.0));
            emitted += write_sync_batch("fact", &updates, budget - emitted, writer, |f| {
                cursor.fact_updated_at = Some(f.updated_at);
                cursor.fact_updated_id = Some(f.id);
            })?;
        }
        Ok(emitted)
    }

    /// Apply a JSONL delta produced by `sync_export`. Idempotent — a
    /// re-applied blob skips records the local store already has and
    /// returns them in the `*_skipped` counters.
    ///
    /// The complete envelope is parsed and validated before the first store
    /// write. A malformed record, missing/late header, unsupported schema, or
    /// invalid/non-trailing cursor therefore applies zero records.
    pub fn sync_import(&self, jsonl: &str) -> Result<SyncImportStats> {
        let envelope = preflight_sync_jsonl(jsonl)?;
        let mut stats = SyncImportStats::default();
        let store = &self.store;

        for record in envelope.records {
            match record {
                SyncWireRecord::Entity(rec) => match store.write().entity_upsert_record(rec) {
                    Ok(true) => stats.entities_inserted += 1,
                    Ok(false) => stats.entities_skipped += 1,
                    Err(_) => stats.errors += 1,
                },
                SyncWireRecord::Fact(rec) => match store.write().fact_upsert_record(rec) {
                    Ok(true) => stats.facts_inserted += 1,
                    Ok(false) => stats.facts_skipped += 1,
                    Err(_) => stats.errors += 1,
                },
                SyncWireRecord::Relation(rec) => match store.write().relation_upsert_record(rec) {
                    Ok(true) => stats.relations_inserted += 1,
                    Ok(false) => stats.relations_skipped += 1,
                    Err(_) => stats.errors += 1,
                },
            }
        }

        // Applying individual records is intentionally idempotent, so a
        // partially successful import can be retried. Never expose the
        // upstream cursor when any record failed; doing so would make the
        // failed record unreachable on the next pull.
        if stats.errors == 0 {
            stats.new_cursor = envelope.cursor;
        }

        Ok(stats)
    }
}

enum SyncWireRecord {
    Entity(EntityRecord),
    Fact(FactRecord),
    Relation(crate::types::RelationRecord),
}

struct SyncEnvelope {
    records: Vec<SyncWireRecord>,
    cursor: SyncCursor,
}

fn preflight_sync_jsonl(jsonl: &str) -> Result<SyncEnvelope> {
    let lines: Vec<&str> = jsonl
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() < 2 {
        return Err(AideMemoError::InvalidInput(
            "sync envelope requires a header first and one trailing cursor".to_string(),
        ));
    }

    let mut records = Vec::with_capacity(lines.len().saturating_sub(2));
    let mut cursor = None;
    let last = lines.len() - 1;
    for (index, line) in lines.into_iter().enumerate() {
        let value: serde_json::Value =
            serde_json::from_str(line).map_err(|source| AideMemoError::Deserialize {
                context: format!("sync envelope line {}", index + 1),
                source,
            })?;
        let kind = value
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                AideMemoError::InvalidInput(format!(
                    "sync envelope line {} has no string kind",
                    index + 1
                ))
            })?;

        if index == 0 {
            if kind != "header" {
                return Err(AideMemoError::InvalidInput(
                    "sync envelope first record must be a header".to_string(),
                ));
            }
            let schema = value
                .get("schema")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    AideMemoError::InvalidInput(
                        "sync header schema must be a positive integer".to_string(),
                    )
                })?;
            if schema == 0 || schema > u64::from(SYNC_SCHEMA) {
                return Err(AideMemoError::InvalidInput(format!(
                    "sync schema {schema} is not supported (maximum {SYNC_SCHEMA})"
                )));
            }
            continue;
        }

        if index == last {
            if kind != "cursor" {
                return Err(AideMemoError::InvalidInput(
                    "sync envelope must end with exactly one cursor".to_string(),
                ));
            }
            cursor = Some(parse_cursor_value(&value)?);
            continue;
        }

        let data = value.get("data").cloned().ok_or_else(|| {
            AideMemoError::InvalidInput(format!(
                "sync {kind} record on line {} is missing data",
                index + 1
            ))
        })?;
        records.push(parse_sync_data_record(kind, data, index + 1)?);
    }

    Ok(SyncEnvelope {
        records,
        cursor: cursor.ok_or_else(|| {
            AideMemoError::InvalidInput("sync envelope missing trailing cursor".to_string())
        })?,
    })
}

fn parse_sync_data_record(
    kind: &str,
    data: serde_json::Value,
    line_no: usize,
) -> Result<SyncWireRecord> {
    let deser_err = |label: &str, source| AideMemoError::Deserialize {
        context: format!("sync {label} record on line {line_no}"),
        source,
    };
    match kind {
        "entity" => Ok(SyncWireRecord::Entity(
            serde_json::from_value(data).map_err(|e| deser_err("entity", e))?,
        )),
        "fact" => Ok(SyncWireRecord::Fact(
            serde_json::from_value(data).map_err(|e| deser_err("fact", e))?,
        )),
        "relation" => Ok(SyncWireRecord::Relation(
            serde_json::from_value(data).map_err(|e| deser_err("relation", e))?,
        )),
        "header" => Err(AideMemoError::InvalidInput(
            "sync envelope may contain only one leading header".to_string(),
        )),
        "cursor" => Err(AideMemoError::InvalidInput(
            "sync cursor must be the trailing record".to_string(),
        )),
        other => Err(AideMemoError::InvalidInput(format!(
            "unknown sync record kind `{other}`"
        ))),
    }
}

fn write_sync_batch<T: Serialize>(
    kind: &str,
    items: &[T],
    budget: usize,
    writer: &mut dyn Write,
    mut on_emit: impl FnMut(&T),
) -> Result<usize> {
    let mut emitted = 0;
    for item in items.iter().take(budget) {
        let line = serde_json::json!({"kind": kind, "data": item});
        writeln!(writer, "{line}").map_err(io_serialize)?;
        on_emit(item);
        emitted += 1;
    }
    Ok(emitted)
}

fn export_relations(
    relations: Vec<crate::types::RelationRecord>,
    since: &SyncCursor,
    budget: usize,
    cursor: &mut SyncCursor,
    writer: &mut dyn Write,
) -> Result<usize> {
    let snapshot = relation_snapshot(relations)?;
    let is_snapshot = since.relation_generation.is_some()
        || since.relation_scan_key.is_some()
        || (since.relation_created_at.is_none() && since.relation_key.is_none());

    let pending: Vec<&RelationSnapshotEntry> = if is_snapshot {
        if since.relation_generation.as_deref() == Some(&snapshot.generation) {
            match since.relation_scan_key.as_deref() {
                Some(scan_key) => snapshot
                    .entries
                    .iter()
                    .filter(|entry| entry.scan_key.as_str() > scan_key)
                    .collect(),
                None => Vec::new(),
            }
        } else {
            snapshot.entries.iter().collect()
        }
    } else {
        snapshot
            .entries
            .iter()
            .filter(|entry| {
                relation_is_after_cursor(
                    entry.relation.created_at,
                    &entry.identity_key,
                    since.relation_created_at,
                    since.relation_key.as_deref(),
                )
            })
            .collect()
    };

    let page_len = pending.len().min(budget);
    for entry in pending.iter().take(page_len) {
        let line = serde_json::json!({"kind": "relation", "data": &entry.relation});
        writeln!(writer, "{line}").map_err(io_serialize)?;
        cursor.relation_created_at = Some(entry.relation.created_at);
        cursor.relation_key = Some(entry.identity_key.clone());
    }

    if page_len == pending.len() {
        cursor.relation_generation = Some(snapshot.generation);
        cursor.relation_scan_key = None;
    } else if is_snapshot && page_len > 0 {
        cursor.relation_generation = Some(snapshot.generation);
        cursor.relation_scan_key = pending
            .get(page_len - 1)
            .map(|entry| entry.scan_key.clone());
    }
    Ok(page_len)
}

fn parse_cursor_value(value: &serde_json::Value) -> Result<SyncCursor> {
    let parse_ulid = |key: &str| -> Result<Option<Ulid>> {
        parse_optional_string(value, key)?
            .map(|raw| {
                Ulid::from_string(&raw).map_err(|source| {
                    AideMemoError::InvalidInput(format!(
                        "invalid sync cursor {key} ULID `{raw}`: {source}"
                    ))
                })
            })
            .transpose()
    };
    Ok(SyncCursor {
        entity: parse_ulid("entity")?.map(EntityId),
        fact: parse_ulid("fact")?.map(FactId),
        entity_updated_at: parse_optional_u64(value, "entity_updated_at")?,
        entity_updated_id: parse_ulid("entity_updated_id")?.map(EntityId),
        fact_updated_at: parse_optional_u64(value, "fact_updated_at")?,
        fact_updated_id: parse_ulid("fact_updated_id")?.map(FactId),
        relation_created_at: parse_optional_u64(value, "relation_created_at")?,
        relation_key: parse_optional_string(value, "relation_key")?,
        relation_generation: parse_optional_string(value, "relation_generation")?,
        relation_scan_key: parse_optional_string(value, "relation_scan_key")?,
    })
}

fn parse_optional_u64(value: &serde_json::Value, key: &str) -> Result<Option<u64>> {
    match value.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(raw) => raw.as_u64().map(Some).ok_or_else(|| {
            AideMemoError::InvalidInput(format!(
                "sync cursor {key} must be an unsigned integer or null"
            ))
        }),
    }
}

fn parse_optional_string(value: &serde_json::Value, key: &str) -> Result<Option<String>> {
    match value.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(raw) => raw
            .as_str()
            .map(|text| Some(text.to_string()))
            .ok_or_else(|| {
                AideMemoError::InvalidInput(format!("sync cursor {key} must be a string or null"))
            }),
    }
}

fn update_is_after_cursor(
    updated_at: u64,
    id: Ulid,
    cursor_updated_at: Option<u64>,
    cursor_id: Option<Ulid>,
) -> bool {
    match cursor_updated_at {
        None => true,
        Some(cursor_updated_at) if updated_at > cursor_updated_at => true,
        Some(cursor_updated_at) if updated_at < cursor_updated_at => false,
        Some(_) => cursor_id.is_none_or(|cursor_id| id > cursor_id),
    }
}

struct RelationSnapshotEntry {
    scan_key: String,
    identity_key: String,
    relation: crate::types::RelationRecord,
}

struct RelationSnapshot {
    generation: String,
    entries: Vec<RelationSnapshotEntry>,
}

fn relation_snapshot(relations: Vec<crate::types::RelationRecord>) -> Result<RelationSnapshot> {
    use sha2::{Digest, Sha256};

    let mut entries = Vec::with_capacity(relations.len());
    for relation in relations {
        let identity_key = relation_cursor_key(&relation);
        // Fixed-width decimal timestamp keeps lexical and numeric order equal.
        let scan_key = format!("{:020}-{identity_key}", relation.created_at);
        entries.push(RelationSnapshotEntry {
            scan_key,
            identity_key,
            relation,
        });
    }
    entries.sort_by(|left, right| left.scan_key.cmp(&right.scan_key));

    let mut hasher = Sha256::new();
    for entry in &entries {
        // Serialize the full record, not only identity. Weight/evidence and
        // scope changes must invalidate an in-progress/completed generation.
        let record =
            serde_json::to_vec(&entry.relation).map_err(|source| AideMemoError::Serialize {
                context: "relation sync generation".to_string(),
                source,
            })?;
        hasher.update((record.len() as u64).to_be_bytes());
        hasher.update(record);
    }

    Ok(RelationSnapshot {
        generation: hex_digest(hasher.finalize()),
        entries,
    })
}

fn relation_cursor_key(relation: &crate::types::RelationRecord) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(relation.source_id.to_string());
    hasher.update([0]);
    hasher.update(relation.scope_source_id.as_deref().unwrap_or("").as_bytes());
    hasher.update([0]);
    hasher.update(relation.relation_type.0.as_bytes());
    hasher.update([0]);
    hasher.update(relation.target_id.to_string());
    hex_digest(hasher.finalize())
}

fn hex_digest(digest: impl AsRef<[u8]>) -> String {
    let digest = digest.as_ref();
    let mut key = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut key, "{byte:02x}");
    }
    key
}

fn relation_is_after_cursor(
    created_at: u64,
    key: &str,
    cursor_created_at: Option<u64>,
    cursor_key: Option<&str>,
) -> bool {
    match (cursor_created_at, cursor_key) {
        (Some(cursor_created_at), Some(cursor_key)) => {
            (created_at, key) > (cursor_created_at, cursor_key)
        }
        // A partial/legacy cursor cannot safely disambiguate equal
        // timestamps. Replay that timestamp; relation upsert is idempotent.
        (Some(cursor_created_at), None) => created_at >= cursor_created_at,
        _ => true,
    }
}

fn io_serialize(e: std::io::Error) -> AideMemoError {
    AideMemoError::Serialize {
        context: "sync".to_string(),
        source: serde_json::Error::io(e),
    }
}

pub(super) fn sha256_bytes_hex(bytes: &[u8]) -> String {
    hex_digest(Sha256::digest(bytes))
}

pub(super) fn read_json_file<T: serde::de::DeserializeOwned>(
    path: &Path,
    table: &'static str,
    context: &str,
) -> Result<T> {
    let bytes = std::fs::read(path).map_err(|source| AideMemoError::StoreRead {
        table,
        key: path.display().to_string(),
        source: Box::new(source),
    })?;
    serde_json::from_slice(&bytes).map_err(|source| AideMemoError::Deserialize {
        context: context.to_string(),
        source,
    })
}

pub(super) fn write_json_file<T: Serialize>(
    path: &Path,
    value: &T,
    table: &'static str,
    context: &str,
) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|source| AideMemoError::Serialize {
        context: context.to_string(),
        source,
    })?;
    std::fs::write(path, bytes).map_err(|source| AideMemoError::StoreWrite {
        table,
        key: path.display().to_string(),
        source: Box::new(source),
    })
}

pub(super) fn decode_compressed_bytes(
    compression: &str,
    stored: &[u8],
    kind: &str,
) -> Result<Vec<u8>> {
    match compression {
        "none" => Ok(stored.to_vec()),
        #[cfg(feature = "s3")]
        "zstd" => zstd::stream::decode_all(stored).map_err(|source| {
            AideMemoError::Internal(format!("{kind} decompression failed: {source}"))
        }),
        #[cfg(not(feature = "s3"))]
        "zstd" => Err(AideMemoError::InvalidInput(format!(
            "zstd {kind} requires a build with the `s3` feature"
        ))),
        other => Err(AideMemoError::InvalidInput(format!(
            "unsupported {kind} compression `{other}`"
        ))),
    }
}

#[cfg(feature = "s3")]
pub(super) fn encode_zstd(bytes: &[u8], kind: &str) -> Result<Vec<u8>> {
    zstd::stream::encode_all(bytes, 0)
        .map_err(|source| AideMemoError::Internal(format!("{kind} compression failed: {source}")))
}

#[cfg(feature = "s3")]
#[derive(Debug, Clone)]
pub(super) struct S3Location {
    pub(super) bucket: String,
    pub(super) prefix: String,
}

#[cfg(feature = "s3")]
impl S3Location {
    pub(super) fn parse(uri: &str, label: &str) -> Result<Self> {
        let Some(rest) = uri.strip_prefix("s3://") else {
            return Err(AideMemoError::InvalidInput(format!(
                "expected s3:// URI, got {uri}"
            )));
        };
        let mut parts = rest.splitn(2, '/');
        let bucket = parts.next().unwrap_or_default().trim();
        if bucket.is_empty() {
            return Err(AideMemoError::InvalidInput(format!(
                "S3 {label} URI must include a bucket"
            )));
        }
        let prefix = parts
            .next()
            .unwrap_or_default()
            .trim_matches('/')
            .to_string();
        Ok(Self {
            bucket: bucket.to_string(),
            prefix,
        })
    }

    pub(super) fn join(&self, child: &str) -> Self {
        let child = child.trim_matches('/');
        let prefix = if self.prefix.is_empty() {
            child.to_string()
        } else {
            format!("{}/{}", self.prefix, child)
        };
        Self {
            bucket: self.bucket.clone(),
            prefix,
        }
    }

    pub(super) fn object_key(&self, name: &str) -> String {
        if self.prefix.is_empty() {
            name.to_string()
        } else {
            format!("{}/{}", self.prefix, name.trim_start_matches('/'))
        }
    }

    pub(super) fn to_uri(&self) -> String {
        if self.prefix.is_empty() {
            format!("s3://{}", self.bucket)
        } else {
            format!("s3://{}/{}", self.bucket, self.prefix)
        }
    }
}

#[cfg(feature = "s3")]
pub(super) async fn s3_client() -> aws_sdk_s3::Client {
    let config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
    aws_sdk_s3::Client::new(&config)
}

#[cfg(feature = "s3")]
pub(super) async fn put_s3_object(
    client: &aws_sdk_s3::Client,
    bucket: &str,
    key: &str,
    bytes: Vec<u8>,
) -> Result<()> {
    use aws_sdk_s3::primitives::ByteStream;
    client
        .put_object()
        .bucket(bucket)
        .key(key)
        .body(ByteStream::from(bytes))
        .send()
        .await
        .map_err(|source| {
            AideMemoError::Internal(format!("S3 put s3://{bucket}/{key} failed: {source}"))
        })?;
    Ok(())
}

#[cfg(feature = "s3")]
pub(super) async fn get_s3_object(
    client: &aws_sdk_s3::Client,
    bucket: &str,
    key: &str,
) -> Result<Vec<u8>> {
    let output = client
        .get_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .map_err(|source| {
            AideMemoError::Internal(format!("S3 get s3://{bucket}/{key} failed: {source}"))
        })?;
    let bytes = output.body.collect().await.map_err(|source| {
        AideMemoError::Internal(format!("S3 read s3://{bucket}/{key} failed: {source}"))
    })?;
    Ok(bytes.into_bytes().to_vec())
}

#[cfg(feature = "s3")]
pub(super) async fn list_s3_manifest_keys(
    client: &aws_sdk_s3::Client,
    bucket: &str,
    prefix: &str,
) -> Result<Vec<String>> {
    let mut keys = Vec::new();
    let mut continuation = None;
    loop {
        let mut req = client.list_objects_v2().bucket(bucket).prefix(prefix);
        if let Some(token) = continuation {
            req = req.continuation_token(token);
        }
        let out = req.send().await.map_err(|source| {
            AideMemoError::Internal(format!("S3 list s3://{bucket}/{prefix} failed: {source}"))
        })?;
        for object in out.contents() {
            if let Some(key) = object.key()
                && key.ends_with(".manifest.json")
            {
                keys.push(key.to_string());
            }
        }
        continuation = out.next_continuation_token().map(str::to_string);
        if continuation.is_none() {
            break;
        }
    }
    Ok(keys)
}
