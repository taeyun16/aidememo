//! SQLite storage backend.
//!
//! Single embedded SQLite 3.51 store supporting JSONB record persistence,
//! persistent FTS5 (`unicode61` + `trigram` + short-query fallback), and
//! read-only SQL analytics.

pub(crate) mod korean;
pub mod migrate;
mod ops;
mod relations;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use ulid::Ulid;

use crate::config::Config;
use crate::error::{AideMemoError, Result};
use crate::types::{
    EntityId, EntityInput, EntityRecord, EntitySort, EntitySummary, EntityType, EntityUpdate,
    FactId, FactInput, FactListOpts, FactRecord, FactType, FactUpdate, ListOpts, StoreStats,
    normalize_source_id,
};
use ops::{
    SCHEMA_INDEXES_SQL, SCHEMA_TABLES_SQL, count_entity_facts, count_table, delete_fact_fts,
    map_deser, meta_get_u64, meta_set_bytes, query_json_records, replace_entity_tags,
    resync_entity_facts_fts, row_json_bytes, run_schema_migrations, sha256_hex, sqlite_lock_retry,
    sqlite_read, sqlite_write, sync_fact_fts, to_json_bytes,
};

/// SQLite-backed store.
pub struct SqliteStore {
    conn: Mutex<Connection>,
    config: Arc<Config>,
    path: PathBuf,
}

/// Current fact counts for one exact source. No fact bodies or identities.
#[derive(Debug, serde::Serialize)]
pub struct SourceCoverage {
    pub current: i64,
    pub pinned: i64,
    pub with_actor: i64,
    pub with_source: i64,
    pub replaced: i64,
}

impl SqliteStore {
    fn open_read_only(path: &Path) -> Result<Connection> {
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(
            |source| AideMemoError::StoreOpen {
                path: path.to_path_buf(),
                source: Box::new(source),
            },
        )
    }

    /// Match screened content against the exact source, including superseded facts.
    /// Each result corresponds to the same position in the input iterator.
    ///
    /// # Errors
    /// Returns an error if the store cannot be opened or queried.
    pub fn known_contents<'a>(
        path: &Path,
        source_id: &str,
        contents: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<bool>> {
        let conn = Self::open_read_only(path)?;
        contents
            .into_iter()
            .map(|content| {
                Self::fact_id_by_hash(&conn, Some(source_id), &sha256_hex(content))
                    .map(|id| id.is_some())
            })
            .collect()
    }

    /// Count (helpful, unhelpful) search ratings on current facts in an exact source.
    /// One rating per search session and fact. A read alone never counts as a rating.
    ///
    /// # Errors
    /// Returns an error if the store cannot be opened or queried.
    pub fn source_ratings(path: &Path, source_id: &str) -> Result<(i64, i64)> {
        let conn = Self::open_read_only(path)?;
        conn.query_row(
            "SELECT count(*) FILTER (WHERE r.helpful = 1), count(*) FILTER (WHERE r.helpful = 0)
             FROM facts f JOIN search_feedback r ON r.fact_id = f.id
             WHERE f.source_id = ?1 AND f.superseded_at IS NULL",
            [source_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|e| sqlite_read("search_feedback", "source ratings", e))
    }

    /// Inspect one existing source without running migrations or loading a model.
    ///
    /// # Errors
    /// Returns an error if the store cannot be opened or queried.
    pub fn source_coverage(path: &Path, source_id: &str) -> Result<SourceCoverage> {
        let conn = Self::open_read_only(path)?;
        conn.query_row(
            "SELECT count(*) FILTER (WHERE superseded_at IS NULL),
                    count(*) FILTER (WHERE superseded_at IS NULL AND pinned = 1),
                    count(*) FILTER (WHERE superseded_at IS NULL AND trim(record_json ->> 'actor_id') != ''),
                    count(*) FILTER (WHERE superseded_at IS NULL AND trim(record_json ->> 'source') != ''),
                    count(*) FILTER (WHERE superseded_at IS NOT NULL)
             FROM facts WHERE source_id = ?1",
            [source_id],
            |row| Ok(SourceCoverage {
                current: row.get(0)?, pinned: row.get(1)?, with_actor: row.get(2)?,
                with_source: row.get(3)?, replaced: row.get(4)?,
            }),
        ).map_err(|e| sqlite_read("facts", "source coverage", e))
    }

    /// Open or create a SQLite store.
    ///
    /// # Errors
    /// Returns an error if the database file cannot be opened or schema migration fails.
    pub fn open(path: &Path, mut config: Config) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| AideMemoError::StoreOpen {
                path: path.to_path_buf(),
                source: Box::new(source),
            })?;
        }
        config.store.path = path.to_string_lossy().into_owned();

        let conn = Connection::open(path).map_err(|source| AideMemoError::StoreOpen {
            path: path.to_path_buf(),
            source: Box::new(source),
        })?;
        let sqlite_timeout_ms = config.store.lock_retry_ms.min(1_000);
        conn.busy_timeout(Duration::from_millis(sqlite_timeout_ms))
            .map_err(|source| sqlite_write("pragma", "busy_timeout", source))?;
        let store = Self {
            conn: Mutex::new(conn),
            config: Arc::new(config),
            path: path.to_path_buf(),
        };
        let lock_retry_ms = store.config.store.lock_retry_ms;
        sqlite_lock_retry(lock_retry_ms, || store.init_schema())?;
        Ok(store)
    }

    /// Compute the cold-tier archive path for this store.
    pub(crate) fn cold_store_path(&self) -> PathBuf {
        crate::archive::cold_path_for_backend(&self.path, &self.config.store.backend)
    }

    fn init_schema(&self) -> Result<()> {
        let synchronous = match self.config.store.durability.as_str() {
            "eventual" => "NORMAL",
            _ => "FULL",
        };
        let mut conn = self.conn.lock();
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|source| sqlite_write("pragma", "journal_mode", source))?;
        conn.pragma_update(None, "synchronous", synchronous)
            .map_err(|source| sqlite_write("pragma", "synchronous", source))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|source| sqlite_write("pragma", "foreign_keys", source))?;

        conn.execute_batch(SCHEMA_TABLES_SQL)
            .map_err(|source| sqlite_write("schema", "<batch>", source))?;
        run_schema_migrations(&mut conn)?;
        conn.execute_batch(SCHEMA_INDEXES_SQL)
            .map_err(|source| sqlite_write("schema", "<indexes>", source))?;
        Ok(())
    }

    pub(super) fn with_conn_retry<T>(
        &self,
        mut op: impl FnMut(&Connection) -> Result<T>,
    ) -> Result<T> {
        let lock_retry_ms = self.config.store.lock_retry_ms;
        sqlite_lock_retry(lock_retry_ms, || {
            let conn = self.conn.lock();
            op(&conn)
        })
    }

    pub(crate) fn data_version(&self) -> Result<i64> {
        self.with_conn_retry(|conn| {
            conn.query_row("PRAGMA data_version", [], |row| row.get(0))
                .map_err(|e| sqlite_read("pragma", "data_version", e))
        })
    }

    fn lookup_entity_id_by_name(conn: &Connection, name: &str) -> Result<Option<String>> {
        conn.query_row(
            "SELECT entity_id FROM entity_names WHERE name_lower = ?1",
            params![name.to_lowercase()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|source| sqlite_read("entity_names", name, source))
    }

    pub(super) fn with_immediate_tx<T>(
        &self,
        table: &'static str,
        mut op: impl FnMut(&Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let lock_retry_ms = self.config.store.lock_retry_ms;
        sqlite_lock_retry(lock_retry_ms, || {
            let mut conn = self.conn.lock();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|source| sqlite_write(table, "begin", source))?;
            let result = op(&tx)?;
            tx.commit()
                .map_err(|source| sqlite_write(table, "commit", source))?;
            Ok(result)
        })
    }

    fn insert_entity_record(conn: &Connection, record: &EntityRecord) -> Result<()> {
        let bytes = to_json_bytes(record, &format!("entity {:?}", record.id))?;
        conn.execute(
            "INSERT INTO entities (id, name, name_lower, entity_type, updated_at, record_json)
             VALUES (?1, ?2, ?3, ?4, ?5, jsonb(?6))",
            params![
                record.id.to_string(),
                record.name,
                record.name_lower,
                record.entity_type.to_string(),
                record.updated_at as i64,
                bytes
            ],
        )
        .map_err(|source| sqlite_write("entities", &record.id.to_string(), source))?;
        Self::replace_entity_names(conn, record)?;
        replace_entity_tags(conn, record)
    }

    fn update_entity_record(conn: &Connection, record: &EntityRecord) -> Result<()> {
        let bytes = to_json_bytes(record, &format!("entity update {:?}", record.id))?;
        conn.execute(
            "UPDATE entities
             SET name = ?2,
                 name_lower = ?3,
                 entity_type = ?4,
                 updated_at = ?5,
                 record_json = jsonb(?6)
             WHERE id = ?1",
            params![
                record.id.to_string(),
                record.name,
                record.name_lower,
                record.entity_type.to_string(),
                record.updated_at as i64,
                bytes
            ],
        )
        .map_err(|source| sqlite_write("entities", &record.id.to_string(), source))?;
        conn.execute(
            "DELETE FROM entity_names WHERE entity_id = ?1",
            params![record.id.to_string()],
        )
        .map_err(|source| sqlite_write("entity_names", &record.id.to_string(), source))?;
        Self::replace_entity_names(conn, record)?;
        replace_entity_tags(conn, record)
    }

    fn replace_entity_names(conn: &Connection, record: &EntityRecord) -> Result<()> {
        for name in
            std::iter::once(record.name.as_str()).chain(record.aliases.iter().map(String::as_str))
        {
            conn.execute(
                "INSERT INTO entity_names (name_lower, entity_id) VALUES (?1, ?2)",
                params![name.to_lowercase(), record.id.to_string()],
            )
            .map_err(|source| sqlite_write("entity_names", name, source))?;
        }
        Ok(())
    }

    fn get_entity_record(conn: &Connection, id: EntityId) -> Result<EntityRecord> {
        let bytes: Vec<u8> = conn
            .query_row(
                "SELECT json(record_json) FROM entities WHERE id = ?1",
                params![id.to_string()],
                row_json_bytes,
            )
            .optional()
            .map_err(|source| sqlite_read("entities", &id.to_string(), source))?
            .ok_or_else(|| AideMemoError::EntityIdNotFound(id.to_string()))?;
        map_deser(&bytes, &format!("entity {:?}", id))
    }

    fn insert_fact_record(
        conn: &Connection,
        record: &FactRecord,
        content_hash: &str,
    ) -> Result<()> {
        let bytes = to_json_bytes(record, &format!("fact {:?}", record.id))?;
        conn.execute(
            "INSERT INTO facts (
                id, content_hash, content, fact_type, source_confidence, source_id,
                created_at, updated_at, observed_at, superseded_at, pinned, record_json
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, jsonb(?12))",
            params![
                record.id.to_string(),
                content_hash,
                record.content,
                record.fact_type.to_string(),
                record.source_confidence,
                record.source_id,
                record.created_at as i64,
                record.updated_at as i64,
                record.observed_at.map(|v| v as i64),
                record.superseded_at.map(|v| v as i64),
                i32::from(record.pinned),
                bytes
            ],
        )
        .map_err(|source| sqlite_write("facts", &record.id.to_string(), source))?;
        sync_fact_fts(conn, record)?;
        Self::insert_fact_entities(conn, record)
    }

    fn insert_fact_entities(conn: &Connection, record: &FactRecord) -> Result<()> {
        for entity_id in &record.entity_ids {
            conn.execute(
                "INSERT OR IGNORE INTO fact_entities (entity_id, fact_id) VALUES (?1, ?2)",
                params![entity_id.to_string(), record.id.to_string()],
            )
            .map_err(|source| sqlite_write("fact_entities", &record.id.to_string(), source))?;
        }
        Ok(())
    }

    pub(super) fn update_fact_record(conn: &Connection, record: &FactRecord) -> Result<()> {
        let bytes = to_json_bytes(record, &format!("fact update {:?}", record.id))?;
        conn.execute(
            "UPDATE facts
             SET content = ?2,
                 fact_type = ?3,
                 source_confidence = ?4,
                 source_id = ?5,
                 updated_at = ?6,
                 observed_at = ?7,
                 superseded_at = ?8,
                 pinned = ?9,
                 record_json = jsonb(?10),
                 content_hash = ?11
             WHERE id = ?1",
            params![
                record.id.to_string(),
                record.content,
                record.fact_type.to_string(),
                record.source_confidence,
                record.source_id,
                record.updated_at as i64,
                record.observed_at.map(|v| v as i64),
                record.superseded_at.map(|v| v as i64),
                i32::from(record.pinned),
                bytes,
                sha256_hex(&record.content)
            ],
        )
        .map_err(|source| sqlite_write("facts", &record.id.to_string(), source))?;
        sync_fact_fts(conn, record)
    }

    fn replace_fact_entities(conn: &Connection, record: &FactRecord) -> Result<()> {
        conn.execute(
            "DELETE FROM fact_entities WHERE fact_id = ?1",
            params![record.id.to_string()],
        )
        .map_err(|source| sqlite_write("fact_entities", &record.id.to_string(), source))?;
        Self::insert_fact_entities(conn, record)
    }

    pub(super) fn get_fact_record(conn: &Connection, id: &FactId) -> Result<FactRecord> {
        let bytes: Vec<u8> = conn
            .query_row(
                "SELECT json(record_json) FROM facts WHERE id = ?1",
                params![id.to_string()],
                row_json_bytes,
            )
            .optional()
            .map_err(|source| sqlite_read("facts", &id.to_string(), source))?
            .ok_or_else(|| AideMemoError::FactNotFound(id.to_string()))?;
        map_deser(&bytes, &format!("fact {:?}", id))
    }

    fn fact_matches_list_opts(record: &FactRecord, opts: &FactListOpts) -> bool {
        if let Some(ref fact_type) = opts.fact_type
            && &record.fact_type != fact_type
        {
            return false;
        }
        if let Some(min_confidence) = opts.min_confidence
            && record.source_confidence < min_confidence
        {
            return false;
        }
        if let Some(entity_id) = opts.entity_id
            && !record.entity_ids.contains(&entity_id)
        {
            return false;
        }
        if !crate::types::source_scope_matches(
            record.source_id.as_deref(),
            opts.source_id.as_deref(),
        ) {
            return false;
        }
        if opts.since.is_some() || opts.until.is_some() {
            let ts = record.observed_at.unwrap_or(record.created_at);
            if opts.since.is_some_and(|since| ts < since)
                || opts.until.is_some_and(|until| ts > until)
            {
                return false;
            }
        }
        if opts.current_only && record.superseded_at.is_some() {
            return false;
        }
        if let Some(as_of) = opts.as_of {
            if record.created_at > as_of {
                return false;
            }
            if record
                .superseded_at
                .is_some_and(|superseded_at| superseded_at <= as_of)
            {
                return false;
            }
        }
        true
    }

    fn fact_id_by_hash(
        conn: &Connection,
        source_id: Option<&str>,
        content_hash: &str,
    ) -> Result<Option<FactId>> {
        let normalized = normalize_source_id(source_id);
        let source_key = normalized.as_deref().unwrap_or("");
        let raw: Option<String> = conn
            .query_row(
                "SELECT id FROM facts
                 WHERE COALESCE(source_id, '') = ?1 AND content_hash = ?2",
                params![source_key, content_hash],
                |row| row.get(0),
            )
            .optional()
            .map_err(|source| {
                sqlite_read("facts", &format!("{source_key}:{content_hash}"), source)
            })?;
        Ok(raw.and_then(|id| Ulid::from_string(&id).ok()).map(FactId))
    }

    fn merge_fact_entities(conn: &Connection, id: FactId, entity_ids: Vec<EntityId>) -> Result<()> {
        if entity_ids.is_empty() {
            return Ok(());
        }
        let mut record = Self::get_fact_record(conn, &id)?;
        let mut changed = false;
        for entity_id in entity_ids {
            conn.execute(
                "INSERT OR IGNORE INTO fact_entities (entity_id, fact_id) VALUES (?1, ?2)",
                params![entity_id.to_string(), id.to_string()],
            )
            .map_err(|source| sqlite_write("fact_entities", &id.to_string(), source))?;
            if !record.entity_ids.contains(&entity_id) {
                record.entity_ids.push(entity_id);
                changed = true;
            }
        }
        if changed {
            Self::update_fact_record(conn, &record)?;
        }
        Ok(())
    }

    // === Public Inherent Store Surface ===

    /// Return basic store counts and size metadata.
    ///
    /// # Errors
    /// Returns an error if SQLite count queries fail.
    pub fn stats(&self) -> Result<StoreStats> {
        let conn = self.conn.lock();
        let entity_count = count_table(&conn, "entities")?;
        let fact_count = count_table(&conn, "facts")?;
        let relation_count = count_table(&conn, "relations")?;
        let total_size_bytes = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        let last_ingest_at = meta_get_u64(&conn, "last_ingest_at")?;
        Ok(StoreStats {
            entity_count,
            fact_count,
            relation_count,
            total_size_bytes,
            last_ingest_at,
        })
    }

    /// Mark the store as freshly ingested.
    ///
    /// # Errors
    /// Returns an error if the metadata write fails.
    pub fn set_last_ingest_at(&self) -> Result<()> {
        let now = crate::time::current_epoch_ms();
        self.with_conn_retry(|conn| {
            meta_set_bytes(conn, "last_ingest_at", &now.to_string().into_bytes())
        })
    }

    /// Insert one entity and return its id.
    ///
    /// # Errors
    /// Returns an error if the entity already exists or serialization fails.
    pub fn entity_add(&mut self, input: EntityInput) -> Result<EntityId> {
        self.with_immediate_tx("entities", |tx| {
            let mut record = EntityRecord::new(
                input.name.clone(),
                input.entity_type.clone().unwrap_or(EntityType::Unknown),
            );
            if let Some(ref aliases) = input.aliases {
                record.aliases = aliases.clone();
            }
            if let Some(ref tags) = input.tags {
                record.tags = tags.clone();
            }
            if let Some(ref source_page) = input.source_page {
                record.source_page = Some(source_page.clone());
            }
            Self::insert_entity_record(tx, &record)?;
            Ok(record.id)
        })
    }

    /// Fetch an entity by name or alias.
    ///
    /// # Errors
    /// Returns an error if the entity is not found or deserialization fails.
    pub fn entity_get(&self, name: &str) -> Result<EntityRecord> {
        let id = self.resolve_entity(name)?;
        self.entity_get_by_id(id)
    }

    /// Fetch an entity only when attached to at least one fact in `source_id`.
    ///
    /// # Errors
    /// Returns `EntityNotFound` when missing or invisible in `source_id`.
    pub fn entity_get_scoped(&self, name: &str, source_id: Option<&str>) -> Result<EntityRecord> {
        let record = match self.entity_get(name) {
            Ok(record) => record,
            Err(AideMemoError::EntityNotFound { .. }) if source_id.is_some() => {
                return Err(AideMemoError::EntityNotFound {
                    name: name.to_string(),
                    suggestions: Vec::new(),
                });
            }
            Err(error) => return Err(error),
        };
        if source_id.is_none() {
            return Ok(record);
        }
        if self.count_entity_facts_scoped(&record.id, source_id)? == 0 {
            return Err(AideMemoError::EntityNotFound {
                name: name.to_string(),
                suggestions: Vec::new(),
            });
        }
        Ok(redact_unscoped_entity_metadata(record))
    }

    /// Resolve an entity name or alias to an id.
    ///
    /// # Errors
    /// Returns `EntityNotFound` with fuzzy suggestions if unresolved.
    pub fn resolve_entity(&self, name: &str) -> Result<EntityId> {
        let raw = {
            let conn = self.conn.lock();
            Self::lookup_entity_id_by_name(&conn, name)?
        };
        raw.and_then(|id| Ulid::from_string(&id).ok())
            .map(EntityId)
            .ok_or_else(|| {
                let suggestions = self.suggest_similar_entities(name).unwrap_or_default();
                AideMemoError::entity_not_found(name.to_string(), suggestions)
            })
    }

    /// Fetch an entity by id.
    ///
    /// # Errors
    /// Returns an error if the entity id does not exist.
    pub fn entity_get_by_id(&self, id: EntityId) -> Result<EntityRecord> {
        let conn = self.conn.lock();
        Self::get_entity_record(&conn, id)
    }

    /// Fetch an entity by id only when visible in `source_id`.
    ///
    /// # Errors
    /// Returns `EntityIdNotFound` when missing or invisible in `source_id`.
    pub fn entity_get_by_id_scoped(
        &self,
        id: EntityId,
        source_id: Option<&str>,
    ) -> Result<EntityRecord> {
        let record = self.entity_get_by_id(id)?;
        if source_id.is_none() {
            return Ok(record);
        }
        if self.count_entity_facts_scoped(&record.id, source_id)? == 0 {
            return Err(AideMemoError::EntityIdNotFound(id.to_string()));
        }
        Ok(redact_unscoped_entity_metadata(record))
    }

    /// Update one entity.
    ///
    /// # Errors
    /// Returns an error on missing entity, conflict, or write failure.
    pub fn entity_update(&mut self, name: &str, input: EntityUpdate) -> Result<()> {
        let name = name.to_string();
        self.with_immediate_tx("entities", |tx| {
            let raw_id = Self::lookup_entity_id_by_name(tx, &name)?;
            let id = raw_id
                .and_then(|value| Ulid::from_string(&value).ok())
                .map(EntityId)
                .ok_or_else(|| AideMemoError::entity_not_found(name.clone(), Vec::new()))?;
            let mut record = Self::get_entity_record(tx, id)?;
            if input
                .expected_updated_at
                .is_some_and(|expected| expected != record.updated_at)
            {
                return Err(AideMemoError::TransactionConflict);
            }
            let old_name = record.name.clone();
            record.update(input.clone());
            Self::update_entity_record(tx, &record)?;
            if old_name != record.name {
                resync_entity_facts_fts(tx, &record.id)?;
            }
            Ok(())
        })
    }

    /// List entities with filters.
    ///
    /// # Errors
    /// Returns an error if reading or deserializing entities fails.
    pub fn entity_list(&self, opts: ListOpts) -> Result<Vec<EntitySummary>> {
        let conn = self.conn.lock();
        let records = match opts.entity_type.as_ref().map(ToString::to_string) {
            Some(entity_type) => query_json_records::<EntityRecord>(
                &conn,
                "entities",
                "SELECT json(record_json) FROM entities WHERE entity_type = ?1 ORDER BY id ASC",
                params![entity_type],
            )?,
            None => query_json_records::<EntityRecord>(
                &conn,
                "entities",
                "SELECT json(record_json) FROM entities ORDER BY id ASC",
                [],
            )?,
        };
        let mut out = Vec::new();
        for record in records {
            let fact_count = count_entity_facts(&conn, &record.id)?;
            if opts.min_facts.is_some_and(|min| fact_count < min) {
                continue;
            }
            out.push((
                EntitySummary {
                    id: record.id,
                    name: record.name,
                    entity_type: record.entity_type,
                    fact_count,
                    tags: record.tags,
                },
                record.updated_at,
            ));
        }
        match opts.sort_by {
            EntitySort::Name => out.sort_by(|a, b| a.0.name.cmp(&b.0.name)),
            EntitySort::UpdatedAt => {
                out.sort_by_key(|(_, updated_at)| std::cmp::Reverse(*updated_at));
            }
            EntitySort::FactCount => out.sort_by_key(|(e, _)| std::cmp::Reverse(e.fact_count)),
        }
        Ok(out
            .into_iter()
            .map(|(entity, _)| entity)
            .skip(opts.offset)
            .take(opts.limit.unwrap_or(usize::MAX))
            .collect())
    }

    /// Load full entity records of one type.
    ///
    /// # Errors
    /// Returns an error if querying or deserializing entities fails.
    pub fn entity_records_by_type(&self, entity_type: &EntityType) -> Result<Vec<EntityRecord>> {
        let conn = self.conn.lock();
        query_json_records(
            &conn,
            "entities",
            "SELECT json(record_json) FROM entities
             WHERE entity_type = ?1
             ORDER BY updated_at DESC, id DESC",
            params![entity_type.to_string()],
        )
    }

    /// Load full entity records matching one type and every required tag.
    ///
    /// # Errors
    /// Returns an error if querying or deserializing entities fails.
    pub fn entity_records_by_type_and_tags(
        &self,
        entity_type: &EntityType,
        required_tags: &[String],
    ) -> Result<Vec<EntityRecord>> {
        if required_tags.is_empty() {
            return self.entity_records_by_type(entity_type);
        }
        let conn = self.conn.lock();
        let mut sql = "SELECT json(e.record_json) FROM entities e".to_string();
        for index in 0..required_tags.len() {
            let parameter = index + 2;
            sql.push_str(&format!(
                " JOIN entity_tags t{index}
                  ON t{index}.entity_id = e.id AND t{index}.tag = ?{parameter}"
            ));
        }
        sql.push_str(" WHERE e.entity_type = ?1 ORDER BY e.updated_at DESC, e.id DESC");
        let mut values = Vec::with_capacity(required_tags.len() + 1);
        values.push(entity_type.to_string());
        values.extend(required_tags.iter().cloned());
        query_json_records(
            &conn,
            "entities",
            &sql,
            rusqlite::params_from_iter(values.iter()),
        )
    }

    /// Delete one entity.
    ///
    /// # Errors
    /// Returns an error if the entity does not exist or deletion fails.
    pub fn entity_delete(&mut self, name: &str) -> Result<()> {
        let name = name.to_string();
        self.with_immediate_tx("entities", |tx| {
            let raw_id = Self::lookup_entity_id_by_name(tx, &name)?;
            let id_str =
                raw_id.ok_or_else(|| AideMemoError::entity_not_found(name.clone(), Vec::new()))?;
            let attached_facts = query_json_records::<FactRecord>(
                tx,
                "facts",
                "SELECT json(f.record_json)
                 FROM fact_entities fe
                 JOIN facts f ON f.id = fe.fact_id
                 WHERE fe.entity_id = ?1",
                params![id_str],
            )?;
            tx.execute(
                "DELETE FROM entity_names WHERE entity_id = ?1",
                params![id_str],
            )
            .map_err(|source| sqlite_write("entity_names", &id_str, source))?;
            tx.execute(
                "DELETE FROM relations WHERE source_id = ?1 OR target_id = ?1",
                params![id_str],
            )
            .map_err(|source| sqlite_write("relations", &id_str, source))?;
            tx.execute(
                "DELETE FROM fact_entities WHERE entity_id = ?1",
                params![id_str],
            )
            .map_err(|source| sqlite_write("fact_entities", &id_str, source))?;
            tx.execute("DELETE FROM entities WHERE id = ?1", params![id_str])
                .map_err(|source| sqlite_write("entities", &id_str, source))?;
            for fact in &attached_facts {
                sync_fact_fts(tx, fact)?;
            }
            Ok(())
        })
    }

    /// Insert or update a raw entity record while preserving its id.
    ///
    /// # Errors
    /// Returns an error if reading or writing fails.
    pub fn entity_upsert_record(&mut self, record: EntityRecord) -> Result<bool> {
        self.with_immediate_tx("entities", |tx| {
            let local = Self::get_entity_record(tx, record.id).ok();
            let old_name = local.as_ref().map(|r| r.name.clone());
            if let Some(ref local_rec) = local {
                if local_rec.updated_at >= record.updated_at {
                    return Ok(false);
                }
            } else {
                let existing_id = Self::lookup_entity_id_by_name(tx, &record.name)?;
                if existing_id.is_some_and(|id| id != record.id.to_string()) {
                    return Ok(false);
                }
            }
            if local.is_some() {
                Self::update_entity_record(tx, &record)?;
                if old_name.as_deref() != Some(record.name.as_str()) {
                    resync_entity_facts_fts(tx, &record.id)?;
                }
            } else {
                Self::insert_entity_record(tx, &record)?;
            }
            Ok(true)
        })
    }

    /// Suggest similar entity names for typo recovery.
    ///
    /// # Errors
    /// Returns an error if reading entities fails.
    pub fn suggest_similar_entities(&self, name: &str) -> Result<Vec<String>> {
        let name_lower = name.to_lowercase();
        let conn = self.conn.lock();
        let records = query_json_records::<EntityRecord>(
            &conn,
            "entities",
            "SELECT json(record_json) FROM entities",
            [],
        )?;
        let mut suggestions = Vec::new();
        for record in records {
            let mut similarity = trigram::similarity(&name_lower, &record.name_lower);
            for alias in &record.aliases {
                similarity =
                    similarity.max(trigram::similarity(&name_lower, &alias.to_lowercase()));
            }
            if similarity > 0.5 {
                suggestions.push((record.name, similarity));
            }
        }
        suggestions.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        Ok(suggestions
            .into_iter()
            .take(5)
            .map(|(name, _)| name)
            .collect())
    }

    /// Count facts attached to one entity.
    ///
    /// # Errors
    /// Returns an error if the count query fails.
    pub fn count_entity_facts(&self, entity_id: &EntityId) -> Result<u32> {
        let conn = self.conn.lock();
        count_entity_facts(&conn, entity_id)
    }

    /// Count facts attached to one entity in an optional source namespace.
    ///
    /// # Errors
    /// Returns an error if querying facts fails.
    pub fn count_entity_facts_scoped(
        &self,
        entity_id: &EntityId,
        source_id: Option<&str>,
    ) -> Result<u32> {
        let Some(source_id) = source_id else {
            return self.count_entity_facts(entity_id);
        };
        let facts = self.fact_list(FactListOpts {
            entity_id: Some(*entity_id),
            source_id: Some(source_id.to_string()),
            limit: None,
            ..Default::default()
        })?;
        Ok(u32::try_from(facts.len()).unwrap_or(u32::MAX))
    }

    /// Insert one fact.
    ///
    /// # Errors
    /// Returns an error if insertion fails.
    pub fn fact_add(&mut self, input: FactInput) -> Result<FactId> {
        let mut ids = self.fact_add_many(vec![input])?;
        ids.pop()
            .ok_or_else(|| AideMemoError::Internal("sqlite fact_add returned no id".to_string()))
    }

    /// Insert many facts in one transaction.
    ///
    /// # Errors
    /// Returns an error if any insert fails.
    pub fn fact_add_many(&mut self, inputs: Vec<FactInput>) -> Result<Vec<FactId>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        self.with_immediate_tx("facts", |tx| {
            let mut ids = Vec::with_capacity(inputs.len());
            for input in &inputs {
                let content_hash = sha256_hex(&input.content);
                let source_id = normalize_source_id(input.source_id.as_deref());
                if let Some(existing_id) =
                    Self::fact_id_by_hash(tx, source_id.as_deref(), &content_hash)?
                {
                    if let Some(ref entity_ids) = input.entity_ids {
                        Self::merge_fact_entities(tx, existing_id, entity_ids.clone())?;
                    }
                    ids.push(existing_id);
                    continue;
                }
                let record = build_fact_record(input, source_id);
                Self::insert_fact_record(tx, &record, &content_hash)?;
                ids.push(record.id);
            }
            Ok(ids)
        })
    }

    /// Fetch one fact by id.
    ///
    /// # Errors
    /// Returns `FactNotFound` when absent.
    pub fn fact_get(&self, id: &FactId) -> Result<FactRecord> {
        let conn = self.conn.lock();
        Self::get_fact_record(&conn, id)
    }

    /// Fetch many facts, preserving input order and skipping missing ids.
    ///
    /// # Errors
    /// Returns an error if the store lock or query fails.
    pub fn fact_get_many(&self, ids: &[FactId]) -> Result<Vec<FactRecord>> {
        let conn = self.conn.lock();
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Ok(record) = Self::get_fact_record(&conn, id) {
                out.push(record);
            }
        }
        Ok(out)
    }

    /// Return the subset of `ids` that currently exists in this store.
    ///
    /// # Errors
    /// Returns an error if checking fails.
    pub fn existing_fact_ids(&self, ids: &[FactId]) -> Result<Vec<FactId>> {
        let conn = self.conn.lock();
        let mut existing = Vec::with_capacity(ids.len());
        for id in ids {
            if Self::get_fact_record(&conn, id).is_ok() {
                existing.push(*id);
            }
        }
        Ok(existing)
    }

    /// Check source visibility without loading or deserializing the facts.
    /// Stored source IDs are normalized on write. Blank filters are unscoped.
    #[cfg(feature = "semantic")]
    pub(crate) fn has_facts_in_scope(&self, scope: Option<&str>) -> Result<bool> {
        let conn = self.conn.lock();
        let read_error = |source| sqlite_read("facts", "<scope>", source);
        let mut sources = scope
            .unwrap_or_default()
            .split(crate::types::LINKED_SOURCE_DELIM)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .peekable();
        if sources.peek().is_none() {
            return conn
                .query_row("SELECT EXISTS(SELECT 1 FROM facts)", [], |row| row.get(0))
                .map_err(read_error);
        }
        let mut stmt = conn
            .prepare("SELECT EXISTS(SELECT 1 FROM facts WHERE source_id = ?1)")
            .map_err(read_error)?;
        for source in sources {
            if stmt
                .query_row([source], |row| row.get::<_, bool>(0))
                .map_err(read_error)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// List facts with filters.
    ///
    /// # Errors
    /// Returns an error if querying or deserializing facts fails.
    pub fn fact_list(&self, opts: FactListOpts) -> Result<Vec<FactRecord>> {
        let conn = self.conn.lock();
        let raw_records = match opts.entity_id {
            Some(entity_id) => query_json_records::<FactRecord>(
                &conn,
                "facts",
                "SELECT json(f.record_json)
                 FROM fact_entities fe
                 JOIN facts f ON f.id = fe.fact_id
                 WHERE fe.entity_id = ?1
                 ORDER BY f.id ASC",
                params![entity_id.to_string()],
            )?,
            None => query_json_records::<FactRecord>(
                &conn,
                "facts",
                "SELECT json(record_json) FROM facts ORDER BY id ASC",
                [],
            )?,
        };
        Ok(raw_records
            .into_iter()
            .filter(|record| Self::fact_matches_list_opts(record, &opts))
            .skip(opts.offset)
            .take(opts.limit.unwrap_or(usize::MAX))
            .collect())
    }

    /// Update fact metadata/content.
    ///
    /// # Errors
    /// Returns an error on missing fact, dedup collision, or write failure.
    pub fn fact_update(&mut self, id: &FactId, input: FactUpdate) -> Result<()> {
        let id = *id;
        self.with_immediate_tx("facts", |tx| {
            let mut record = Self::get_fact_record(tx, &id)?;
            record.update(input.clone());
            record.source_id = normalize_source_id(record.source_id.as_deref());
            let content_hash = sha256_hex(&record.content);
            if let Some(existing_id) =
                Self::fact_id_by_hash(tx, record.source_id.as_deref(), &content_hash)?
                && existing_id != id
            {
                return Err(AideMemoError::InvalidInput(format!(
                    "fact content already exists in source namespace as {existing_id}"
                )));
            }
            Self::update_fact_record(tx, &record)
        })
    }

    pub(crate) fn supersede_if_unchanged(
        &self,
        previous: &FactRecord,
        replacement: &FactRecord,
    ) -> Result<bool> {
        if previous.id == replacement.id
            || previous.source_id != replacement.source_id
            || previous.superseded_at.is_some()
            || replacement.superseded_at.is_some()
            || previous.pinned
        {
            return Ok(false);
        }
        self.with_immediate_tx("facts", |tx| {
            let mut old = Self::get_fact_record(tx, &previous.id)?;
            if &old != previous || &Self::get_fact_record(tx, &replacement.id)? != replacement {
                return Ok(false);
            }
            old.update(FactUpdate {
                superseded_at: Some(crate::time::current_epoch_ms()),
                superseded_by: Some(replacement.id),
                ..Default::default()
            });
            Self::update_fact_record(tx, &old)?;
            Ok(true)
        })
    }

    /// Delete one fact.
    ///
    /// # Errors
    /// Returns `FactNotFound` when absent.
    pub fn fact_delete(&mut self, id: &FactId) -> Result<()> {
        let raw_id = id.to_string();
        let removed = self.with_immediate_tx("facts", |tx| {
            delete_fact_fts(tx, &raw_id)?;
            tx.execute(
                "DELETE FROM fact_entities WHERE fact_id = ?1",
                params![raw_id],
            )
            .map_err(|source| sqlite_write("fact_entities", &raw_id, source))?;
            tx.execute("DELETE FROM facts WHERE id = ?1", params![raw_id])
                .map_err(|source| sqlite_write("facts", &raw_id, source))
        })?;
        if removed == 0 {
            return Err(AideMemoError::FactNotFound(raw_id));
        }
        Ok(())
    }

    /// Insert or update a raw fact record while preserving its id.
    ///
    /// # Errors
    /// Returns an error if reading or writing fails.
    pub fn fact_upsert_record(&mut self, mut record: FactRecord) -> Result<bool> {
        record.source_id = normalize_source_id(record.source_id.as_deref());
        let content_hash = sha256_hex(&record.content);
        self.with_immediate_tx("facts", |tx| {
            if let Ok(local) = Self::get_fact_record(tx, &record.id)
                && local.updated_at >= record.updated_at
            {
                return Ok(false);
            }
            if let Some(existing_id) =
                Self::fact_id_by_hash(tx, record.source_id.as_deref(), &content_hash)?
                && existing_id != record.id
            {
                return Ok(false);
            }
            if Self::get_fact_record(tx, &record.id).is_ok() {
                Self::update_fact_record(tx, &record)?;
                Self::replace_fact_entities(tx, &record)?;
            } else {
                Self::insert_fact_record(tx, &record, &content_hash)?;
            }
            Ok(true)
        })
    }

    /// Move facts from this hot store to a cold-tier `SqliteStore`.
    ///
    /// # Errors
    /// Returns an error if cold-tier verification or hot deletion fails.
    pub fn fact_archive_to(&mut self, cold: &mut Self, ids: &[FactId]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut to_move = Vec::with_capacity(ids.len());
        for id in ids {
            if let Ok(fact) = self.fact_get(id) {
                to_move.push(fact);
            }
        }
        if to_move.is_empty() {
            return Ok(0);
        }
        for fact in &to_move {
            let _ = cold.fact_upsert_record(fact.clone())?;
            let archived = cold.fact_get(&fact.id)?;
            if archived.content != fact.content
                || archived.entity_ids != fact.entity_ids
                || archived.fact_type != fact.fact_type
            {
                return Err(AideMemoError::InvalidInput(format!(
                    "cold-tier archive verification failed for fact {}",
                    fact.id
                )));
            }
        }
        let mut moved = 0usize;
        for fact in &to_move {
            if self.fact_delete(&fact.id).is_ok() {
                moved += 1;
            }
        }
        Ok(moved)
    }

    /// Return currently pinned facts.
    ///
    /// # Errors
    /// Returns an error if querying facts fails.
    pub fn pinned_facts(&self, limit: usize) -> Result<Vec<FactRecord>> {
        self.pinned_facts_scoped(limit, None)
    }

    /// Return currently pinned facts in an optional source namespace.
    ///
    /// # Errors
    /// Returns an error if querying facts fails.
    pub fn pinned_facts_scoped(
        &self,
        limit: usize,
        source_id: Option<&str>,
    ) -> Result<Vec<FactRecord>> {
        let mut facts = self.fact_list(FactListOpts {
            source_id: source_id.map(str::to_string),
            current_only: true,
            limit: None,
            ..Default::default()
        })?;
        facts.retain(|fact| fact.pinned);
        facts.sort_by_key(|fact| std::cmp::Reverse(fact.last_accessed_at));
        facts.truncate(limit);
        Ok(facts)
    }
}

fn build_fact_record(input: &FactInput, source_id: Option<String>) -> FactRecord {
    let mut record = FactRecord::new(
        input.content.clone(),
        input.fact_type.unwrap_or(FactType::Unknown),
        input.entity_ids.clone().unwrap_or_default(),
    );
    if let Some(ref tags) = input.tags {
        record.tags = tags.clone();
    }
    if let Some(ref source) = input.source {
        record.source = Some(source.clone());
    }
    record.source_id = source_id;
    if let Some(ref actor_id) = input.actor_id {
        record.actor_id = Some(actor_id.clone());
    }
    if let Some(confidence) = input.source_confidence {
        record.source_confidence = confidence;
    }
    if let Some(observed_at) = input.observed_at {
        record.observed_at = Some(observed_at);
    }
    record
}

fn redact_unscoped_entity_metadata(mut record: EntityRecord) -> EntityRecord {
    record.aliases.clear();
    record.tags.clear();
    record.source_page = None;
    record.summary = None;
    record.summary_updated_at = None;
    record.created_at = 0;
    record.updated_at = 0;
    record
}
