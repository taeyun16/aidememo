//! Branch log push / merge for cloud-deployed agents.
//!
//! Backups provide a baseline snapshot. Branch logs provide each agent's
//! append-only delta (or full-state fallback) after that baseline. Merge applies
//! those logs through the existing idempotent sync import path.

#[cfg(feature = "s3")]
use super::{
    S3Location, encode_zstd, get_s3_object, list_s3_manifest_keys, put_s3_object, s3_client,
};
use super::{
    SyncExportOpts, SyncImportStats, cursor_from_jsonl, decode_compressed_bytes, read_json_file,
    sha256_bytes_hex, write_json_file,
};
use crate::backup::{BackupManifest, BackupSyncCursor};
use crate::{
    AideMemo, AideMemoError, Config, EntityId, EntityRecord, FactId, FactListOpts, FactRecord,
    ListOpts, Result,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use ulid::Ulid;

const BRANCHES_DIR: &str = "branches";
const SEGMENTS_DIR: &str = "segments";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BranchSegmentManifest {
    pub schema: u32,
    pub branch_id: String,
    pub segment_id: String,
    pub created_at_ms: u64,
    pub base_backup_id: Option<String>,
    pub export_mode: BranchExportMode,
    pub base_cursor: Option<BackupSyncCursor>,
    pub end_cursor: Option<BackupSyncCursor>,
    pub records: usize,
    pub object: String,
    pub compression: String,
    pub stored_bytes: u64,
    pub stored_sha256: String,
    pub payload_bytes: u64,
    pub payload_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BranchExportMode {
    Full,
    SinceBase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchPushReport {
    pub branch_id: String,
    pub segment_id: String,
    pub destination: String,
    pub manifest_uri: String,
    pub segment_uri: String,
    pub records_exported: usize,
    pub export_mode: BranchExportMode,
    pub base_backup_id: Option<String>,
    pub end_cursor: Option<BackupSyncCursor>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BranchMergeReport {
    pub source: String,
    pub branch: Option<String>,
    pub segments_merged: usize,
    pub entities_inserted: usize,
    pub entities_skipped: usize,
    pub facts_inserted: usize,
    pub facts_skipped: usize,
    pub relations_inserted: usize,
    pub relations_skipped: usize,
    pub errors: usize,
}

pub fn push_local_branch(
    store_path: &Path,
    config: Config,
    branch_id: &str,
    base: Option<&BackupManifest>,
    destination_dir: &Path,
) -> Result<BranchPushReport> {
    let wiki = AideMemo::open(store_path, config)?;
    push_local_branch_for_wiki(&wiki, branch_id, base, destination_dir)
}

pub fn push_local_branch_for_wiki(
    wiki: &AideMemo,
    branch_id: &str,
    base: Option<&BackupManifest>,
    destination_dir: &Path,
) -> Result<BranchPushReport> {
    let branch_id = validate_branch_id(branch_id)?;
    let export = export_branch_segment(wiki, &branch_id, base)?;
    let branch_dir = destination_dir
        .join(BRANCHES_DIR)
        .join(&branch_id)
        .join(SEGMENTS_DIR);
    std::fs::create_dir_all(&branch_dir).map_err(|source| AideMemoError::StoreOpen {
        path: branch_dir.clone(),
        source: Box::new(source),
    })?;

    let segment_path = branch_dir.join(&export.manifest.object);
    std::fs::write(&segment_path, &export.stored).map_err(|source| AideMemoError::StoreWrite {
        table: "branch_segment",
        key: segment_path.display().to_string(),
        source: Box::new(source),
    })?;
    let manifest_path = branch_dir.join(manifest_file_name(&export.manifest.segment_id));
    write_manifest(&manifest_path, &export.manifest)?;

    Ok(BranchPushReport {
        branch_id,
        segment_id: export.manifest.segment_id.clone(),
        destination: destination_dir.display().to_string(),
        manifest_uri: manifest_path.display().to_string(),
        segment_uri: segment_path.display().to_string(),
        records_exported: export.manifest.records,
        export_mode: export.manifest.export_mode,
        base_backup_id: export.manifest.base_backup_id,
        end_cursor: export.manifest.end_cursor,
    })
}

pub fn merge_local_branches(
    store_path: &Path,
    config: Config,
    source_dir: &Path,
    branch: Option<&str>,
) -> Result<BranchMergeReport> {
    let wiki = AideMemo::open(store_path, config)?;
    merge_local_branches_for_wiki(&wiki, source_dir, branch)
}

pub fn merge_local_branches_for_wiki(
    wiki: &AideMemo,
    source_dir: &Path,
    branch: Option<&str>,
) -> Result<BranchMergeReport> {
    let before = MergeRecordSnapshot::capture(wiki)?;
    let branch = branch.map(validate_branch_id).transpose()?;
    let mut manifest_paths = local_manifest_paths(source_dir, branch.as_deref())?;
    manifest_paths.sort();

    let mut report = BranchMergeReport {
        source: source_dir.display().to_string(),
        branch,
        ..Default::default()
    };
    for path in manifest_paths {
        let manifest = read_manifest(&path)?;
        let segment_path = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(&manifest.object);
        let stored = std::fs::read(&segment_path).map_err(|source| AideMemoError::StoreRead {
            table: "branch_segment",
            key: segment_path.display().to_string(),
            source: Box::new(source),
        })?;
        import_branch_segment(wiki, &manifest, &stored, &mut report)?;
    }
    make_merged_records_sync_visible(wiki, &before)?;
    Ok(report)
}

#[cfg(feature = "s3")]
pub async fn push_s3_branch(
    store_path: &Path,
    config: Config,
    branch_id: &str,
    base: Option<&BackupManifest>,
    destination: &str,
) -> Result<BranchPushReport> {
    let branch_id = validate_branch_id(branch_id)?;
    let export = export_branch_segment_compressed(store_path, config, &branch_id, base)?;
    let location = S3Location::parse(destination, "branch")?;
    let branch_prefix = location
        .join(BRANCHES_DIR)
        .join(&branch_id)
        .join(SEGMENTS_DIR);
    let segment_key = branch_prefix.object_key(&export.manifest.object);
    let manifest_key = branch_prefix.object_key(&manifest_file_name(&export.manifest.segment_id));
    let manifest_bytes =
        serde_json::to_vec_pretty(&export.manifest).map_err(|source| AideMemoError::Serialize {
            context: "branch segment manifest".to_string(),
            source,
        })?;
    let client = s3_client().await;
    put_s3_object(&client, &location.bucket, &segment_key, export.stored).await?;
    put_s3_object(&client, &location.bucket, &manifest_key, manifest_bytes).await?;

    Ok(BranchPushReport {
        branch_id,
        segment_id: export.manifest.segment_id.clone(),
        destination: destination.to_string(),
        manifest_uri: format!("s3://{}/{}", location.bucket, manifest_key),
        segment_uri: format!("s3://{}/{}", location.bucket, segment_key),
        records_exported: export.manifest.records,
        export_mode: export.manifest.export_mode,
        base_backup_id: export.manifest.base_backup_id,
        end_cursor: export.manifest.end_cursor,
    })
}

#[cfg(feature = "s3")]
pub async fn merge_s3_branches(
    store_path: &Path,
    config: Config,
    source: &str,
    branch: Option<&str>,
) -> Result<BranchMergeReport> {
    let branch = branch.map(validate_branch_id).transpose()?;
    let location = S3Location::parse(source, "branch")?;
    let prefix = if let Some(branch_id) = branch.as_deref() {
        location
            .join(BRANCHES_DIR)
            .join(branch_id)
            .join(SEGMENTS_DIR)
            .prefix
    } else {
        location.join(BRANCHES_DIR).prefix
    };
    let client = s3_client().await;
    let mut manifest_keys = list_s3_manifest_keys(&client, &location.bucket, &prefix).await?;
    manifest_keys.sort();

    let wiki = AideMemo::open(store_path, config)?;
    let before = MergeRecordSnapshot::capture(&wiki)?;
    let mut report = BranchMergeReport {
        source: source.to_string(),
        branch,
        ..Default::default()
    };
    for manifest_key in manifest_keys {
        let manifest_bytes = get_s3_object(&client, &location.bucket, &manifest_key).await?;
        let manifest: BranchSegmentManifest =
            serde_json::from_slice(&manifest_bytes).map_err(|source| {
                AideMemoError::Deserialize {
                    context: "branch segment manifest".to_string(),
                    source,
                }
            })?;
        let segment_key = match manifest_key.rsplit_once('/') {
            Some((parent, _)) => format!("{parent}/{}", manifest.object),
            None => manifest.object.clone(),
        };
        let stored = get_s3_object(&client, &location.bucket, &segment_key).await?;
        import_branch_segment(&wiki, &manifest, &stored, &mut report)?;
    }
    make_merged_records_sync_visible(&wiki, &before)?;
    Ok(report)
}

fn import_branch_segment(
    wiki: &AideMemo,
    manifest: &BranchSegmentManifest,
    stored: &[u8],
    report: &mut BranchMergeReport,
) -> Result<()> {
    let payload = validate_and_decode(manifest, stored)?;
    let jsonl = std::str::from_utf8(&payload)
        .map_err(|source| AideMemoError::Internal(format!("branch segment UTF-8: {source}")))?;
    let stats = wiki.sync_import(jsonl)?;
    report.apply_stats(stats);
    report.segments_merged += 1;
    Ok(())
}

struct MergeRecordSnapshot {
    entities: HashMap<EntityId, EntityRecord>,
    facts: HashMap<FactId, FactRecord>,
}

impl MergeRecordSnapshot {
    fn capture(wiki: &AideMemo) -> Result<Self> {
        let entity_summaries = wiki.entity_list(ListOpts {
            limit: Some(usize::MAX),
            ..Default::default()
        })?;
        let mut entities = HashMap::with_capacity(entity_summaries.len());
        for summary in entity_summaries {
            let record = wiki.entity_get_by_id(summary.id)?;
            entities.insert(record.id, record);
        }

        let facts = wiki
            .fact_list(FactListOpts {
                limit: None,
                ..Default::default()
            })?
            .into_iter()
            .map(|record| (record.id, record))
            .collect();

        Ok(Self { entities, facts })
    }

    fn max_updated_at(&self) -> Option<u64> {
        self.entities
            .values()
            .map(|record| record.updated_at)
            .chain(self.facts.values().map(|record| record.updated_at))
            .max()
    }
}

/// Make records brought in by a branch merge observable to downstreams whose
/// insert and update cursors already passed the branch's historical IDs and
/// timestamps. All segments are imported before this runs so coordinator-local
/// timestamps cannot interfere with LWW ordering between segments.
fn make_merged_records_sync_visible(wiki: &AideMemo, before: &MergeRecordSnapshot) -> Result<()> {
    let after = MergeRecordSnapshot::capture(wiki)?;
    let mut changed_entities = Vec::new();
    for record in after.entities.values() {
        if record_differs(
            before.entities.get(&record.id),
            record,
            "branch merge entity",
        )? {
            changed_entities.push(record.clone());
        }
    }
    let mut changed_facts = Vec::new();
    for record in after.facts.values() {
        if record_differs(before.facts.get(&record.id), record, "branch merge fact")? {
            changed_facts.push(record.clone());
        }
    }

    if changed_entities.is_empty() && changed_facts.is_empty() {
        return Ok(());
    }

    let greatest_record_updated_at = before
        .max_updated_at()
        .into_iter()
        .chain(after.max_updated_at())
        .max()
        .unwrap_or_default();
    let next_record_timestamp = greatest_record_updated_at.checked_add(1).ok_or_else(|| {
        AideMemoError::Internal(
            "branch merge cannot advance the sync visibility timestamp past u64::MAX".to_string(),
        )
    })?;
    let visibility_updated_at = next_record_timestamp.max(crate::time::current_epoch_ms());

    for record in &mut changed_entities {
        record.updated_at = visibility_updated_at;
    }
    for record in &mut changed_facts {
        record.updated_at = visibility_updated_at;
    }
    wiki.upsert_merged_visibility(changed_entities, changed_facts)
}

fn record_differs<T: Serialize>(before: Option<&T>, after: &T, context: &str) -> Result<bool> {
    let Some(before) = before else {
        return Ok(true);
    };
    let before = serde_json::to_vec(before).map_err(|source| AideMemoError::Serialize {
        context: context.to_string(),
        source,
    })?;
    let after = serde_json::to_vec(after).map_err(|source| AideMemoError::Serialize {
        context: context.to_string(),
        source,
    })?;
    Ok(before != after)
}

struct BranchExport {
    manifest: BranchSegmentManifest,
    stored: Vec<u8>,
}

fn export_branch_segment(
    wiki: &AideMemo,
    branch_id: &str,
    base: Option<&BackupManifest>,
) -> Result<BranchExport> {
    export_branch_segment_with_compression(wiki, branch_id, base, false)
}

#[cfg(feature = "s3")]
fn export_branch_segment_compressed(
    store_path: &Path,
    config: Config,
    branch_id: &str,
    base: Option<&BackupManifest>,
) -> Result<BranchExport> {
    let wiki = AideMemo::open(store_path, config)?;
    export_branch_segment_with_compression(&wiki, branch_id, base, true)
}

fn export_branch_segment_with_compression(
    wiki: &AideMemo,
    branch_id: &str,
    base: Option<&BackupManifest>,
    compress: bool,
) -> Result<BranchExport> {
    let base_cursor = base.and_then(|manifest| manifest.sync_cursor.clone());
    let since = base_cursor
        .as_ref()
        .map(BackupSyncCursor::to_sync)
        .transpose()?
        .unwrap_or_default();
    let export_mode = if base_cursor.is_some() {
        BranchExportMode::SinceBase
    } else {
        BranchExportMode::Full
    };
    let mut payload = Vec::new();
    let records = wiki.sync_export(
        SyncExportOpts {
            since,
            include_relations: true,
            ..Default::default()
        },
        &mut payload,
    )?;
    let jsonl = std::str::from_utf8(&payload)
        .map_err(|source| AideMemoError::Internal(format!("branch segment UTF-8: {source}")))?;
    let end_cursor = Some(BackupSyncCursor::from_sync(cursor_from_jsonl(jsonl)?));
    let payload_bytes = payload.len() as u64;
    let payload_sha256 = sha256_bytes_hex(&payload);

    let (object, compression, stored) = if compress {
        #[cfg(feature = "s3")]
        {
            let stored = encode_zstd(&payload, "branch segment")?;
            (
                format!("{}.jsonl.zst", Ulid::new()),
                "zstd".to_string(),
                stored,
            )
        }
        #[cfg(not(feature = "s3"))]
        {
            return Err(AideMemoError::InvalidInput(
                "compressed branch segments require the `s3` feature".to_string(),
            ));
        }
    } else {
        (
            format!("{}.jsonl", Ulid::new()),
            "none".to_string(),
            payload,
        )
    };
    let segment_id = object
        .split('.')
        .next()
        .unwrap_or(object.as_str())
        .to_string();
    let stored_sha256 = sha256_bytes_hex(&stored);
    let manifest = BranchSegmentManifest {
        schema: 1,
        branch_id: branch_id.to_string(),
        segment_id,
        created_at_ms: crate::time::current_epoch_ms(),
        base_backup_id: base.map(|manifest| manifest.backup_id.clone()),
        export_mode,
        base_cursor,
        end_cursor,
        records,
        object,
        compression,
        stored_bytes: stored.len() as u64,
        stored_sha256,
        payload_bytes,
        payload_sha256,
    };
    Ok(BranchExport { manifest, stored })
}

fn local_manifest_paths(source_dir: &Path, branch: Option<&str>) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    if let Some(branch) = branch {
        collect_manifest_paths(
            &source_dir
                .join(BRANCHES_DIR)
                .join(branch)
                .join(SEGMENTS_DIR),
            &mut paths,
        )?;
    } else {
        let branches = source_dir.join(BRANCHES_DIR);
        if !branches.exists() {
            return Ok(paths);
        }
        for entry in std::fs::read_dir(&branches).map_err(|source| AideMemoError::StoreRead {
            table: "branch",
            key: branches.display().to_string(),
            source: Box::new(source),
        })? {
            let entry = entry.map_err(|source| AideMemoError::StoreRead {
                table: "branch",
                key: branches.display().to_string(),
                source: Box::new(source),
            })?;
            let path = entry.path().join(SEGMENTS_DIR);
            collect_manifest_paths(&path, &mut paths)?;
        }
    }
    Ok(paths)
}

fn collect_manifest_paths(dir: &Path, paths: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir).map_err(|source| AideMemoError::StoreRead {
        table: "branch_segment",
        key: dir.display().to_string(),
        source: Box::new(source),
    })? {
        let entry = entry.map_err(|source| AideMemoError::StoreRead {
            table: "branch_segment",
            key: dir.display().to_string(),
            source: Box::new(source),
        })?;
        let path = entry.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".manifest.json"))
        {
            paths.push(path);
        }
    }
    Ok(())
}

fn validate_and_decode(manifest: &BranchSegmentManifest, stored: &[u8]) -> Result<Vec<u8>> {
    if manifest.schema != 1 {
        return Err(AideMemoError::InvalidInput(format!(
            "unsupported branch segment schema {}",
            manifest.schema
        )));
    }
    if manifest.stored_bytes != stored.len() as u64 {
        return Err(AideMemoError::InvalidInput(
            "branch segment stored size mismatch".to_string(),
        ));
    }
    if manifest.stored_sha256 != sha256_bytes_hex(stored) {
        return Err(AideMemoError::InvalidInput(
            "branch segment stored checksum mismatch".to_string(),
        ));
    }
    let payload = decode_compressed_bytes(&manifest.compression, stored, "branch segment")?;
    if manifest.payload_bytes != payload.len() as u64 {
        return Err(AideMemoError::InvalidInput(
            "branch segment payload size mismatch".to_string(),
        ));
    }
    if manifest.payload_sha256 != sha256_bytes_hex(&payload) {
        return Err(AideMemoError::InvalidInput(
            "branch segment payload checksum mismatch".to_string(),
        ));
    }
    Ok(payload)
}

fn write_manifest(path: &Path, manifest: &BranchSegmentManifest) -> Result<()> {
    write_json_file(
        path,
        manifest,
        "branch_segment_manifest",
        "branch segment manifest",
    )
}

fn read_manifest(path: &Path) -> Result<BranchSegmentManifest> {
    read_json_file(path, "branch_segment_manifest", "branch segment manifest")
}

fn manifest_file_name(segment_id: &str) -> String {
    format!("{segment_id}.manifest.json")
}

fn validate_branch_id(branch_id: &str) -> Result<String> {
    let trimmed = branch_id.trim();
    if trimmed.is_empty() {
        return Err(AideMemoError::InvalidInput(
            "branch id must not be empty".to_string(),
        ));
    }
    if !trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(AideMemoError::InvalidInput(
            "branch id may only contain ASCII letters, digits, '.', '-', or '_'".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

impl BranchMergeReport {
    fn apply_stats(&mut self, stats: SyncImportStats) {
        self.entities_inserted += stats.entities_inserted;
        self.entities_skipped += stats.entities_skipped;
        self.facts_inserted += stats.facts_inserted;
        self.facts_skipped += stats.facts_skipped;
        self.relations_inserted += stats.relations_inserted;
        self.relations_skipped += stats.relations_skipped;
        self.errors += stats.errors;
    }
}
