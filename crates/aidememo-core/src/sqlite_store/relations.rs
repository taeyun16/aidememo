//! Feedback, adaptation, relations, FTS5 search, and read-only SQL analytics
//! operations on [`SqliteStore`].

use rusqlite::{OptionalExtension, params};

use super::SqliteStore;
use super::ops::{
    FTS5_V2_VERSION, FTS5_V2_VERSION_KEY, analytics_stats_conn, count_table, fts_search_conn,
    insert_relation_record, meta_set_bytes, query_json_records, query_sql_at, rebuild_fts_in_tx,
    relation_key, row_json_bytes, sqlite_read, sqlite_write, to_json_bytes,
};
use crate::error::{AideMemoError, Result};
use crate::types::{
    AnalyticsStats, EntityId, FactId, RelationInput, RelationRecord, SearchFeedback, SearchSession,
    SqlQueryResult, TraverseDirection, normalize_source_id,
};

impl SqliteStore {
    #[cfg(feature = "semantic-adapt")]
    fn feedback_pairs(&self) -> Result<Vec<(String, bool)>> {
        let conn = self.conn.lock();
        let entries = query_json_records::<SearchFeedback>(
            &conn,
            "search_feedback",
            "SELECT json(record_json) FROM search_feedback ORDER BY key ASC",
            [],
        )?;
        Ok(entries
            .into_iter()
            .map(|fb| (fb.fact_id.to_string(), fb.helpful))
            .collect())
    }

    /// Record direct feedback on a fact.
    ///
    /// # Errors
    /// Returns an error if the fact is missing or the update fails.
    pub fn fact_feedback(&mut self, id: &FactId, helpful: bool) -> Result<()> {
        let id = *id;
        self.with_immediate_tx("facts", |tx| {
            let mut record = Self::get_fact_record(tx, &id)?;
            if helpful {
                record.relevance_score = (record.relevance_score + 0.10).min(1.0);
            } else {
                record.relevance_score = (record.relevance_score - 0.15).max(0.0);
            }
            record.updated_at =
                crate::time::current_epoch_ms().max(record.updated_at.saturating_add(1));
            Self::update_fact_record(tx, &record)
        })
    }

    /// Record a search session.
    ///
    /// # Errors
    /// Returns an error if serialization or write fails.
    pub fn search_session_add(&mut self, session: &SearchSession) -> Result<()> {
        let bytes = to_json_bytes(session, "search_session")?;
        self.with_conn_retry(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO search_sessions (id, record_json)
                 VALUES (?1, jsonb(?2))",
                params![session.id, bytes],
            )
            .map_err(|source| sqlite_write("search_sessions", &session.id, source))?;
            Ok(())
        })
    }

    /// Record feedback against a search session result.
    ///
    /// # Errors
    /// Returns an error if serialization or write fails.
    pub fn search_feedback_add(&mut self, feedback: &SearchFeedback) -> Result<()> {
        let key = format!("{}:{}", feedback.session_id, feedback.fact_id);
        let bytes = to_json_bytes(feedback, "search_feedback")?;
        self.with_conn_retry(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO search_feedback (
                        key, session_id, fact_id, helpful, timestamp, record_json
                     )
                     VALUES (?1, ?2, ?3, ?4, ?5, jsonb(?6))",
                params![
                    key,
                    feedback.session_id,
                    feedback.fact_id.to_string(),
                    i32::from(feedback.helpful),
                    feedback.timestamp as i64,
                    bytes
                ],
            )
            .map_err(|source| sqlite_write("search_feedback", &key, source))?;
            Ok(())
        })
    }

    /// Count search feedback entries.
    ///
    /// # Errors
    /// Returns an error if the count query fails.
    pub fn search_feedback_count(&self) -> Result<usize> {
        let conn = self.conn.lock();
        count_table(&conn, "search_feedback").map(|n| n as usize)
    }

    /// Train the search adapter from feedback.
    ///
    /// # Errors
    /// Returns an error if loading feedback or saving adapter state fails.
    #[cfg(feature = "semantic-adapt")]
    pub fn adapt_train(&mut self) -> Result<crate::types::AdaptResult> {
        let pairs = self.feedback_pairs()?;
        let mut adapter = crate::adapt::DomainAdapter::new();
        let result = adapter.train(&pairs);
        let bytes = adapter.to_bytes()?;
        self.with_conn_retry(|conn| meta_set_bytes(conn, "adapter_state", &bytes))?;
        Ok(result)
    }

    /// Return adapter status.
    ///
    /// # Errors
    /// Returns an error if loading feedback count or adapter fails.
    #[cfg(feature = "semantic-adapt")]
    pub fn adapt_status(&self) -> Result<crate::types::AdaptStatus> {
        let feedback_count = self.search_feedback_count()?;
        let adapter = self.load_adapter()?;
        Ok(adapter.status(feedback_count))
    }

    /// Evaluate the current adapter.
    ///
    /// # Errors
    /// Returns an error if loading feedback or adapter fails.
    #[cfg(feature = "semantic-adapt")]
    pub fn adapt_eval(&self) -> Result<crate::types::AdaptEvalReport> {
        let pairs = self.feedback_pairs()?;
        let adapter = self.load_adapter()?;
        Ok(adapter.evaluate(&pairs, 10))
    }

    /// Load persisted adapter state.
    ///
    /// # Errors
    /// Returns an error if reading or deserializing adapter state fails.
    #[cfg(feature = "semantic-adapt")]
    pub fn load_adapter(&self) -> Result<crate::adapt::DomainAdapter> {
        let conn = self.conn.lock();
        match super::ops::meta_get_bytes(&conn, "adapter_state")? {
            Some(bytes) => crate::adapt::DomainAdapter::from_bytes(&bytes),
            None => Ok(crate::adapt::DomainAdapter::new()),
        }
    }

    /// Insert or replace one relation.
    ///
    /// # Errors
    /// Returns an error if either endpoint entity is missing or write fails.
    pub fn relation_add(&mut self, input: RelationInput) -> Result<()> {
        let source_id = self.resolve_entity(&input.source)?;
        let target_id = self.resolve_entity(&input.target)?;
        let record = RelationRecord {
            source_id,
            target_id,
            scope_source_id: normalize_source_id(input.scope_source_id.as_deref()),
            relation_type: input.relation_type,
            weight: input.weight.unwrap_or(1.0),
            evidence: input.evidence.unwrap_or_default(),
            created_at: crate::time::current_epoch_ms(),
        };
        self.with_conn_retry(|conn| insert_relation_record(conn, &record))
    }

    /// Insert a raw relation record.
    ///
    /// # Errors
    /// Returns an error if serialization or write fails.
    pub fn relation_upsert_record(&mut self, mut record: RelationRecord) -> Result<bool> {
        record.scope_source_id = normalize_source_id(record.scope_source_id.as_deref());
        let record_bytes = to_json_bytes(&record, "relation sync upsert")?;
        self.with_immediate_tx("relations", |tx| {
            let exists: Option<Vec<u8>> = tx
                .query_row(
                    "SELECT json(record_json) FROM relations
                     WHERE source_id = ?1 AND relation_type = ?2 AND target_id = ?3
                       AND scope_source_id = ?4",
                    params![
                        record.source_id.to_string(),
                        record.relation_type.to_string(),
                        record.target_id.to_string(),
                        record.scope_source_id.as_deref().unwrap_or("")
                    ],
                    row_json_bytes,
                )
                .optional()
                .map_err(|source| sqlite_read("relations", &relation_key(&record), source))?;
            if let Some(existing_bytes) = exists
                && let Ok(existing) = serde_json::from_slice::<RelationRecord>(&existing_bytes)
                && serde_json::to_vec(&existing).ok().as_deref() == Some(record_bytes.as_slice())
            {
                return Ok(false);
            }
            insert_relation_record(tx, &record)?;
            Ok(true)
        })
    }

    /// Remove one relation.
    ///
    /// # Errors
    /// Returns `RelationNotFound` when the unscoped relation is absent.
    pub fn relation_remove(&mut self, source: &str, target: &str, rel_type: &str) -> Result<()> {
        let source_id = self.resolve_entity(source)?;
        let target_id = self.resolve_entity(target)?;
        self.with_conn_retry(|conn| {
            let removed = conn
                .execute(
                    "DELETE FROM relations
                     WHERE source_id = ?1 AND relation_type = ?2 AND target_id = ?3
                       AND scope_source_id = ''",
                    params![source_id.to_string(), rel_type, target_id.to_string()],
                )
                .map_err(|source| sqlite_write("relations", rel_type, source))?;
            if removed == 0 {
                return Err(AideMemoError::RelationNotFound {
                    source_name: source.to_string(),
                    rel_type: rel_type.to_string(),
                    target: target.to_string(),
                });
            }
            Ok(())
        })
    }

    /// Get relations for an entity name.
    ///
    /// # Errors
    /// Returns an error if the entity cannot be resolved or reading fails.
    pub fn relations_get(
        &self,
        entity_name: &str,
        direction: TraverseDirection,
    ) -> Result<Vec<RelationRecord>> {
        let entity_id = self.resolve_entity(entity_name)?;
        let sql = match direction {
            TraverseDirection::Forward => {
                "SELECT json(record_json) FROM relations WHERE source_id = ?1 ORDER BY created_at ASC"
            }
            TraverseDirection::Reverse => {
                "SELECT json(record_json) FROM relations WHERE target_id = ?1 ORDER BY created_at ASC"
            }
            TraverseDirection::Both => {
                "SELECT json(record_json) FROM relations
                 WHERE source_id = ?1 OR target_id = ?1
                 ORDER BY created_at ASC"
            }
        };
        let conn = self.conn.lock();
        query_json_records(&conn, "relations", sql, params![entity_id.to_string()])
    }

    /// Get relations for an entity name in an optional source namespace.
    ///
    /// # Errors
    /// Returns an error if resolving the entity or querying relations fails.
    pub fn relations_get_scoped(
        &self,
        entity_name: &str,
        direction: TraverseDirection,
        scope_source_id: Option<&str>,
    ) -> Result<Vec<RelationRecord>> {
        let relations = self.relations_get(entity_name, direction)?;
        Ok(filter_relations_by_scope(relations, scope_source_id))
    }

    /// Get relations for an entity id.
    ///
    /// # Errors
    /// Returns an error if the entity id is missing or querying fails.
    pub fn relations_get_by_id(
        &self,
        entity_id: &EntityId,
        direction: TraverseDirection,
    ) -> Result<Vec<RelationRecord>> {
        let entity = self.entity_get_by_id(*entity_id)?;
        self.relations_get(&entity.name, direction)
    }

    /// Get relations for an entity id in an optional source namespace.
    ///
    /// # Errors
    /// Returns an error if the entity id is missing or querying fails.
    pub fn relations_get_by_id_scoped(
        &self,
        entity_id: &EntityId,
        direction: TraverseDirection,
        scope_source_id: Option<&str>,
    ) -> Result<Vec<RelationRecord>> {
        let relations = self.relations_get_by_id(entity_id, direction)?;
        Ok(filter_relations_by_scope(relations, scope_source_id))
    }

    /// Return every forward relation once.
    ///
    /// # Errors
    /// Returns an error if querying or deserializing relations fails.
    pub fn relations_list_all(&self) -> Result<Vec<RelationRecord>> {
        let conn = self.conn.lock();
        query_json_records(
            &conn,
            "relations",
            "SELECT json(record_json) FROM relations ORDER BY created_at ASC",
            [],
        )
    }

    /// Full-text search over `facts_fts` (unicode61), `facts_trigram` (3+ chars),
    /// and substring fallback for 1-2 char / punctuation queries.
    ///
    /// # Errors
    /// Returns an error if FTS5 or fallback queries fail.
    pub fn fts_search(&self, query: &str, limit: usize) -> Result<Vec<(FactId, f32)>> {
        let conn = self.conn.lock();
        fts_search_conn(&conn, query, limit)
    }

    /// Rebuild `facts_fts` and `facts_trigram` from canonical `facts`.
    ///
    /// # Errors
    /// Returns an error if rebuilding FTS5 tables fails.
    pub fn fts_rebuild(&self) -> Result<()> {
        self.with_immediate_tx("facts_fts", |tx| {
            rebuild_fts_in_tx(tx)?;
            meta_set_bytes(tx, FTS5_V2_VERSION_KEY, FTS5_V2_VERSION)
        })
    }

    /// Execute a read-only SQL query against the SQLite store.
    ///
    /// # Errors
    /// Returns `InvalidInput` on blank SQL, syntax errors, or write attempts.
    pub fn query_sql(&self, sql: &str, max_rows: usize) -> Result<SqlQueryResult> {
        query_sql_at(&self.path, sql, max_rows)
    }

    /// Return native SQLite analytics statistics.
    ///
    /// # Errors
    /// Returns an error if SQLite count queries fail.
    pub fn analytics_stats(&self) -> Result<AnalyticsStats> {
        let conn = self.conn.lock();
        analytics_stats_conn(&conn, &self.path)
    }
}

fn filter_relations_by_scope(
    relations: Vec<RelationRecord>,
    scope_source_id: Option<&str>,
) -> Vec<RelationRecord> {
    relations
        .into_iter()
        .filter(|relation| {
            crate::types::source_scope_matches(relation.scope_source_id.as_deref(), scope_source_id)
        })
        .collect()
}
