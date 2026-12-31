//! SQLite schema migrations, FTS5 indexing/search, and read-only analytics helpers.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};
use ulid::Ulid;

use crate::error::{AideMemoError, Result};
use crate::types::{
    AnalyticsStats, EntityId, EntityRecord, FactId, FactRecord, RelationRecord, SqlQueryResult,
    normalize_source_id,
};

const FACT_DEDUP_SCOPE_VERSION_KEY: &str = "fact_dedup_scope_version";
const FACT_DEDUP_SCOPE_VERSION: &[u8] = b"2";
const RELATION_SCOPE_VERSION_KEY: &str = "relation_scope_version";
const RELATION_SCOPE_VERSION: &[u8] = b"1";
const ENTITY_TAG_INDEX_VERSION_KEY: &str = "entity_tag_index_version";
const ENTITY_TAG_INDEX_VERSION: &[u8] = b"1";
pub(crate) const FTS5_V2_VERSION_KEY: &str = "fts5_v2_version";
pub(crate) const FTS5_V2_VERSION: &[u8] = b"2";

pub(crate) const SCHEMA_TABLES_SQL: &str = r#"
    CREATE TABLE IF NOT EXISTS meta (
        key TEXT PRIMARY KEY,
        value BLOB NOT NULL
    );
    CREATE TABLE IF NOT EXISTS entities (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        name_lower TEXT NOT NULL UNIQUE,
        entity_type TEXT NOT NULL,
        updated_at INTEGER NOT NULL,
        record_json BLOB NOT NULL
    );
    CREATE TABLE IF NOT EXISTS entity_names (
        name_lower TEXT PRIMARY KEY,
        entity_id TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS entity_tags (
        entity_id TEXT NOT NULL,
        tag TEXT NOT NULL,
        PRIMARY KEY (entity_id, tag),
        FOREIGN KEY (entity_id) REFERENCES entities(id) ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS facts (
        id TEXT PRIMARY KEY,
        content_hash TEXT NOT NULL,
        content TEXT NOT NULL,
        fact_type TEXT NOT NULL,
        source_confidence REAL NOT NULL,
        source_id TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        observed_at INTEGER,
        superseded_at INTEGER,
        pinned INTEGER NOT NULL DEFAULT 0,
        record_json BLOB NOT NULL
    );
    CREATE TABLE IF NOT EXISTS fact_entities (
        entity_id TEXT NOT NULL,
        fact_id TEXT NOT NULL,
        PRIMARY KEY (entity_id, fact_id)
    );
    CREATE TABLE IF NOT EXISTS relations (
        source_id TEXT NOT NULL,
        relation_type TEXT NOT NULL,
        target_id TEXT NOT NULL,
        scope_source_id TEXT NOT NULL DEFAULT '',
        created_at INTEGER NOT NULL,
        record_json BLOB NOT NULL,
        PRIMARY KEY (source_id, relation_type, target_id, scope_source_id)
    );
    CREATE TABLE IF NOT EXISTS search_sessions (
        id TEXT PRIMARY KEY,
        record_json BLOB NOT NULL
    );
    CREATE TABLE IF NOT EXISTS search_feedback (
        key TEXT PRIMARY KEY,
        session_id TEXT NOT NULL,
        fact_id TEXT NOT NULL,
        helpful INTEGER NOT NULL,
        timestamp INTEGER NOT NULL,
        record_json BLOB NOT NULL
    );
    CREATE VIRTUAL TABLE IF NOT EXISTS facts_fts
        USING fts5(fact_id UNINDEXED, content);
    CREATE VIRTUAL TABLE IF NOT EXISTS facts_trigram
        USING fts5(fact_id UNINDEXED, content, tokenize = 'trigram');
"#;

pub(crate) const SCHEMA_INDEXES_SQL: &str = r#"
    CREATE INDEX IF NOT EXISTS idx_fact_entities_fact ON fact_entities(fact_id);
    CREATE INDEX IF NOT EXISTS idx_entities_type_updated ON entities(entity_type, updated_at DESC);
    CREATE INDEX IF NOT EXISTS idx_entity_tags_tag_entity ON entity_tags(tag, entity_id);
    CREATE INDEX IF NOT EXISTS idx_relations_target ON relations(target_id);
    CREATE INDEX IF NOT EXISTS idx_search_feedback_session ON search_feedback(session_id);
    CREATE INDEX IF NOT EXISTS idx_search_feedback_fact ON search_feedback(fact_id);
    CREATE INDEX IF NOT EXISTS idx_facts_type ON facts(fact_type);
    CREATE INDEX IF NOT EXISTS idx_facts_source_id ON facts(source_id);
    CREATE INDEX IF NOT EXISTS idx_facts_created_at ON facts(created_at);
    CREATE UNIQUE INDEX IF NOT EXISTS idx_facts_source_content_hash
        ON facts(COALESCE(source_id, ''), content_hash);
"#;

const REBUILD_RELATIONS_SQL: &str = r#"
    DROP INDEX IF EXISTS idx_relations_target;
    ALTER TABLE relations RENAME TO relations_unscoped;
    CREATE TABLE relations (
        source_id TEXT NOT NULL,
        relation_type TEXT NOT NULL,
        target_id TEXT NOT NULL,
        scope_source_id TEXT NOT NULL DEFAULT '',
        created_at INTEGER NOT NULL,
        record_json BLOB NOT NULL,
        PRIMARY KEY (source_id, relation_type, target_id, scope_source_id)
    );
    INSERT INTO relations (
        source_id, relation_type, target_id, scope_source_id, created_at, record_json
    )
    SELECT source_id, relation_type, target_id, '', created_at, record_json
    FROM relations_unscoped;
    DROP TABLE relations_unscoped;
"#;

const REBUILD_FACTS_SQL: &str = r#"
    DROP INDEX IF EXISTS idx_facts_source_content_hash;
    ALTER TABLE facts RENAME TO facts_global_dedup;
    CREATE TABLE facts (
        id TEXT PRIMARY KEY,
        content_hash TEXT NOT NULL,
        content TEXT NOT NULL,
        fact_type TEXT NOT NULL,
        source_confidence REAL NOT NULL,
        source_id TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        observed_at INTEGER,
        superseded_at INTEGER,
        pinned INTEGER NOT NULL DEFAULT 0,
        record_json BLOB NOT NULL
    );
    INSERT INTO facts (
        id, content_hash, content, fact_type, source_confidence,
        source_id, created_at, updated_at, observed_at,
        superseded_at, pinned, record_json
    )
    SELECT
        id, content_hash, content, fact_type, source_confidence,
        source_id, created_at, updated_at, observed_at,
        superseded_at, pinned, record_json
    FROM facts_global_dedup;
    DROP TABLE facts_global_dedup;
"#;

pub(crate) fn run_schema_migrations(conn: &mut Connection) -> Result<()> {
    migrate_fact_dedup_scope(conn)?;
    migrate_relation_scope(conn)?;
    migrate_entity_tag_index(conn)?;
    migrate_fts5_v2(conn)
}

fn migrate_entity_tag_index(conn: &mut Connection) -> Result<()> {
    if meta_matches(conn, ENTITY_TAG_INDEX_VERSION_KEY, ENTITY_TAG_INDEX_VERSION)? {
        return Ok(());
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|source| sqlite_write("schema", "entity tag migration begin", source))?;
    let records = query_json_records::<EntityRecord>(
        &tx,
        "entities",
        "SELECT json(record_json) FROM entities ORDER BY id ASC",
        [],
    )?;
    tx.execute("DELETE FROM entity_tags", [])
        .map_err(|source| sqlite_write("entity_tags", "<migration clear>", source))?;
    for record in &records {
        replace_entity_tags(&tx, record)?;
    }
    meta_set_bytes(&tx, ENTITY_TAG_INDEX_VERSION_KEY, ENTITY_TAG_INDEX_VERSION)?;
    tx.commit()
        .map_err(|source| sqlite_write("schema", "entity tag migration commit", source))?;
    Ok(())
}

fn migrate_relation_scope(conn: &mut Connection) -> Result<()> {
    let table_sql = table_create_sql(conn, "relations")?;
    let has_scope = table_sql.contains("scope_source_id");
    if has_scope && meta_matches(conn, RELATION_SCOPE_VERSION_KEY, RELATION_SCOPE_VERSION)? {
        return Ok(());
    }

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|source| sqlite_write("schema", "relation scope migration begin", source))?;
    if !has_scope {
        tx.execute_batch(REBUILD_RELATIONS_SQL)
            .map_err(|source| sqlite_write("schema", "rebuild relations", source))?;
    }
    let records = query_json_records::<RelationRecord>(
        &tx,
        "relations",
        "SELECT json(record_json) FROM relations ORDER BY created_at ASC",
        [],
    )?;
    tx.execute("DELETE FROM relations", [])
        .map_err(|source| sqlite_write("relations", "<migration clear>", source))?;
    for mut record in records {
        record.scope_source_id = normalize_source_id(record.scope_source_id.as_deref());
        insert_relation_record(&tx, &record)?;
    }
    meta_set_bytes(&tx, RELATION_SCOPE_VERSION_KEY, RELATION_SCOPE_VERSION)?;
    tx.commit()
        .map_err(|source| sqlite_write("schema", "relation scope migration commit", source))?;
    Ok(())
}

fn migrate_fact_dedup_scope(conn: &mut Connection) -> Result<()> {
    let table_sql = table_create_sql(conn, "facts")?;
    let has_global_unique = table_sql
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase()
        .contains("CONTENT_HASH TEXT NOT NULL UNIQUE");
    if !has_global_unique
        && meta_matches(conn, FACT_DEDUP_SCOPE_VERSION_KEY, FACT_DEDUP_SCOPE_VERSION)?
    {
        return Ok(());
    }

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|source| sqlite_write("schema", "fact dedup migration begin", source))?;
    if has_global_unique {
        tx.execute_batch(REBUILD_FACTS_SQL)
            .map_err(|source| sqlite_write("schema", "rebuild facts", source))?;
    }
    let records = query_json_records::<FactRecord>(
        &tx,
        "facts",
        "SELECT json(record_json) FROM facts ORDER BY id ASC",
        [],
    )?;
    for mut record in records {
        record.source_id = normalize_source_id(record.source_id.as_deref());
        let record_json = to_json_bytes(&record, "fact dedup migration")?;
        tx.execute(
            "UPDATE facts
             SET source_id = ?2, content_hash = ?3, record_json = jsonb(?4)
             WHERE id = ?1",
            params![
                record.id.to_string(),
                record.source_id,
                sha256_hex(&record.content),
                record_json
            ],
        )
        .map_err(|source| sqlite_write("facts", &record.id.to_string(), source))?;
    }
    meta_set_bytes(&tx, FACT_DEDUP_SCOPE_VERSION_KEY, FACT_DEDUP_SCOPE_VERSION)?;
    tx.commit()
        .map_err(|source| sqlite_write("schema", "fact dedup migration commit", source))?;
    Ok(())
}

fn migrate_fts5_v2(conn: &mut Connection) -> Result<()> {
    if meta_matches(conn, FTS5_V2_VERSION_KEY, FTS5_V2_VERSION)? {
        return Ok(());
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|source| sqlite_write("schema", "fts5 v2 migration begin", source))?;
    rebuild_fts_in_tx(&tx)?;
    meta_set_bytes(&tx, FTS5_V2_VERSION_KEY, FTS5_V2_VERSION)?;
    tx.commit()
        .map_err(|source| sqlite_write("schema", "fts5 v2 migration commit", source))?;
    Ok(())
}

pub(crate) fn rebuild_fts_in_tx(tx: &Connection) -> Result<()> {
    tx.execute("DELETE FROM facts_fts", [])
        .map_err(|source| sqlite_write("facts_fts", "<rebuild clear>", source))?;
    tx.execute("DELETE FROM facts_trigram", [])
        .map_err(|source| sqlite_write("facts_trigram", "<rebuild clear>", source))?;

    let entity_names = load_entity_name_map(tx)?;
    let facts = query_json_records::<FactRecord>(
        tx,
        "facts",
        "SELECT json(record_json) FROM facts ORDER BY id ASC",
        [],
    )?;
    for fact in &facts {
        let doc = format_fact_fts_text(fact, |eid| entity_names.get(eid).map(String::as_str));
        insert_fts_rows(tx, &fact.id.to_string(), &doc)?;
    }
    Ok(())
}

pub(crate) fn sync_fact_fts(conn: &Connection, record: &FactRecord) -> Result<()> {
    let id = record.id.to_string();
    delete_fact_fts(conn, &id)?;
    let mut names = HashMap::with_capacity(record.entity_ids.len());
    for eid in &record.entity_ids {
        if let Some(name) = conn
            .query_row(
                "SELECT name FROM entities WHERE id = ?1",
                params![eid.to_string()],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|source| sqlite_read("entities", &eid.to_string(), source))?
        {
            names.insert(*eid, name);
        }
    }
    let doc = format_fact_fts_text(record, |eid| names.get(eid).map(String::as_str));
    insert_fts_rows(conn, &id, &doc)
}

pub(crate) fn resync_entity_facts_fts(conn: &Connection, entity_id: &EntityId) -> Result<()> {
    let facts = query_json_records::<FactRecord>(
        conn,
        "facts",
        "SELECT json(f.record_json)
         FROM fact_entities fe
         JOIN facts f ON f.id = fe.fact_id
         WHERE fe.entity_id = ?1",
        params![entity_id.to_string()],
    )?;
    for fact in &facts {
        sync_fact_fts(conn, fact)?;
    }
    Ok(())
}

pub(crate) fn delete_fact_fts(conn: &Connection, fact_id: &str) -> Result<()> {
    conn.execute("DELETE FROM facts_fts WHERE fact_id = ?1", params![fact_id])
        .map_err(|source| sqlite_write("facts_fts", fact_id, source))?;
    conn.execute(
        "DELETE FROM facts_trigram WHERE fact_id = ?1",
        params![fact_id],
    )
    .map_err(|source| sqlite_write("facts_trigram", fact_id, source))?;
    Ok(())
}

pub(crate) fn fts_search_conn(
    conn: &Connection,
    query: &str,
    limit: usize,
) -> Result<Vec<(FactId, f32)>> {
    let trimmed = query.trim();
    if limit == 0 || trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut results = Vec::new();
    let mut seen = HashSet::new();
    let raw_terms: Vec<&str> = trimmed
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let filtered_terms: Vec<&str> = raw_terms
        .iter()
        .copied()
        .filter(|t| !is_fts_stopword(t))
        .collect();
    let mut terms = if filtered_terms.is_empty() {
        raw_terms
    } else {
        filtered_terms
    };

    super::korean::expand(&mut terms);
    if !terms.is_empty() {
        let fts_query = terms
            .iter()
            .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" OR ");
        query_fts_table(
            conn,
            "facts_fts",
            &fts_query,
            limit,
            &mut seen,
            &mut results,
        )?;
    }

    if trimmed.chars().count() >= 3 && results.len() < limit {
        let trigram_query = format!("\"{}\"", trimmed.replace('"', "\"\""));
        query_fts_table(
            conn,
            "facts_trigram",
            &trigram_query,
            limit,
            &mut seen,
            &mut results,
        )?;
    }

    if results.is_empty() && (trimmed.chars().count() < 3 || terms.is_empty()) {
        let mut stmt = conn
            .prepare(
                "SELECT id FROM facts
                 WHERE instr(lower(content), lower(?1)) > 0
                 LIMIT ?2",
            )
            .map_err(|source| sqlite_read("facts", trimmed, source))?;
        let rows = stmt
            .query_map(params![trimmed, limit as i64], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|source| sqlite_read("facts", trimmed, source))?;
        for row in rows {
            let raw_id = row.map_err(|source| sqlite_read("facts", trimmed, source))?;
            if let Ok(ulid) = Ulid::from_string(&raw_id) {
                let fact_id = FactId(ulid);
                if seen.insert(fact_id) {
                    results.push((fact_id, 1.0));
                }
            }
        }
    }

    Ok(results)
}

fn is_fts_stopword(term: &str) -> bool {
    if !term.is_ascii() {
        return false;
    }
    matches!(
        term.to_ascii_lowercase().as_str(),
        "a" | "an"
            | "and"
            | "are"
            | "as"
            | "at"
            | "be"
            | "been"
            | "but"
            | "by"
            | "did"
            | "do"
            | "does"
            | "for"
            | "from"
            | "had"
            | "has"
            | "have"
            | "if"
            | "in"
            | "into"
            | "is"
            | "it"
            | "its"
            | "no"
            | "not"
            | "of"
            | "on"
            | "or"
            | "so"
            | "some"
            | "such"
            | "than"
            | "that"
            | "the"
            | "their"
            | "them"
            | "then"
            | "there"
            | "these"
            | "they"
            | "this"
            | "those"
            | "through"
            | "to"
            | "too"
            | "up"
            | "was"
            | "we"
            | "were"
            | "what"
            | "when"
            | "where"
            | "which"
            | "while"
            | "who"
            | "with"
            | "would"
            | "you"
            | "your"
    )
}

fn query_fts_table(
    conn: &Connection,
    table: &'static str,
    fts_query: &str,
    limit: usize,
    seen: &mut HashSet<FactId>,
    out: &mut Vec<(FactId, f32)>,
) -> Result<()> {
    let sql = format!(
        "SELECT fact_id, bm25({table}) FROM {table}
         WHERE {table} MATCH ?1
         ORDER BY bm25({table}) ASC
         LIMIT ?2"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|source| sqlite_read(table, fts_query, source))?;
    let rows = stmt
        .query_map(params![fts_query, limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
        })
        .map_err(|source| sqlite_read(table, fts_query, source))?;
    for row in rows {
        let (raw_id, raw_bm25) = row.map_err(|source| sqlite_read(table, fts_query, source))?;
        if let Ok(ulid) = Ulid::from_string(&raw_id) {
            let fact_id = FactId(ulid);
            if seen.insert(fact_id) {
                out.push((fact_id, (-raw_bm25 as f32).max(0.01)));
                if out.len() >= limit {
                    break;
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn query_sql_at(path: &Path, sql: &str, max_rows: usize) -> Result<SqlQueryResult> {
    if sql.trim().is_empty() {
        return Err(AideMemoError::InvalidInput(
            "SQL query must not be empty".to_string(),
        ));
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|source| AideMemoError::StoreOpen {
        path: path.to_path_buf(),
        source: Box::new(source),
    })?;
    conn.busy_timeout(Duration::from_millis(5000))
        .map_err(|source| sqlite_read("analytics", "busy_timeout", source))?;
    conn.pragma_update(None, "query_only", "ON")
        .map_err(|source| sqlite_read("analytics", "query_only", source))?;

    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| AideMemoError::InvalidInput(format!("SQL query error: {e}")))?;
    let columns: Vec<String> = stmt.column_names().map(str::to_string).collect();
    let limit = max_rows.max(1);
    let mut rows_iter = stmt
        .query([])
        .map_err(|e| AideMemoError::InvalidInput(format!("SQL query error: {e}")))?;
    let mut collected = Vec::new();
    let mut truncated = false;
    while let Some(row) = rows_iter
        .next()
        .map_err(|e| AideMemoError::InvalidInput(format!("SQL query error: {e}")))?
    {
        if collected.len() >= limit {
            truncated = true;
            break;
        }
        let mut vals = Vec::with_capacity(columns.len());
        for idx in 0..columns.len() {
            let v = row
                .get_ref(idx)
                .map_err(|e| AideMemoError::InvalidInput(format!("SQL column error: {e}")))?;
            vals.push(sqlite_value_to_json(v));
        }
        collected.push(vals);
    }
    let row_count = collected.len();
    Ok(SqlQueryResult {
        columns,
        rows: collected,
        row_count,
        truncated,
    })
}

pub(crate) fn analytics_stats_conn(conn: &Connection, path: &Path) -> Result<AnalyticsStats> {
    let entity_count = count_table(conn, "entities")? as usize;
    let fact_count = count_table(conn, "facts")? as usize;
    let current_fact_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM facts WHERE superseded_at IS NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|source| sqlite_read("facts", "<current_count>", source))?;
    let relation_count = count_table(conn, "relations")? as usize;
    let total_size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    Ok(AnalyticsStats {
        engine: "sqlite".to_string(),
        entity_count,
        fact_count,
        current_fact_count: current_fact_count as usize,
        relation_count,
        total_size_bytes,
    })
}

pub(crate) fn replace_entity_tags(conn: &Connection, record: &EntityRecord) -> Result<()> {
    let entity_id = record.id.to_string();
    conn.execute(
        "DELETE FROM entity_tags WHERE entity_id = ?1",
        params![entity_id],
    )
    .map_err(|source| sqlite_write("entity_tags", &entity_id, source))?;
    for tag in &record.tags {
        conn.execute(
            "INSERT OR IGNORE INTO entity_tags (entity_id, tag) VALUES (?1, ?2)",
            params![entity_id, tag],
        )
        .map_err(|source| sqlite_write("entity_tags", tag, source))?;
    }
    Ok(())
}

pub(crate) fn insert_relation_record(conn: &Connection, record: &RelationRecord) -> Result<()> {
    let bytes = to_json_bytes(record, "relation")?;
    conn.execute(
        "INSERT OR REPLACE INTO relations (
            source_id, relation_type, target_id, scope_source_id,
            created_at, record_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, jsonb(?6))",
        params![
            record.source_id.to_string(),
            record.relation_type.to_string(),
            record.target_id.to_string(),
            record.scope_source_id.as_deref().unwrap_or(""),
            record.created_at as i64,
            bytes
        ],
    )
    .map_err(|source| sqlite_write("relations", &relation_key(record), source))?;
    Ok(())
}

fn format_fact_fts_text<'a>(
    fact: &FactRecord,
    entity_lookup: impl Fn(&EntityId) -> Option<&'a str>,
) -> String {
    let mut text = fact.content.clone();
    for entity_id in &fact.entity_ids {
        if let Some(name) = entity_lookup(entity_id) {
            text.push(' ');
            text.push_str(name);
        }
    }
    for tag in &fact.tags {
        text.push(' ');
        text.push_str(tag);
    }
    text
}

fn load_entity_name_map(conn: &Connection) -> Result<HashMap<EntityId, String>> {
    let mut stmt = conn
        .prepare("SELECT id, name FROM entities")
        .map_err(|source| sqlite_read("entities", "<fts name map>", source))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|source| sqlite_read("entities", "<fts name map iter>", source))?;
    let mut map = HashMap::new();
    for row in rows {
        let (raw_id, name) =
            row.map_err(|source| sqlite_read("entities", "<fts name row>", source))?;
        if let Ok(ulid) = Ulid::from_string(&raw_id) {
            map.insert(EntityId(ulid), name);
        }
    }
    Ok(map)
}

fn insert_fts_rows(conn: &Connection, fact_id: &str, doc: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO facts_fts (fact_id, content) VALUES (?1, ?2)",
        params![fact_id, doc],
    )
    .map_err(|source| sqlite_write("facts_fts", fact_id, source))?;
    conn.execute(
        "INSERT INTO facts_trigram (fact_id, content) VALUES (?1, ?2)",
        params![fact_id, doc],
    )
    .map_err(|source| sqlite_write("facts_trigram", fact_id, source))?;
    Ok(())
}

fn sqlite_value_to_json(val: ValueRef<'_>) -> serde_json::Value {
    match val {
        ValueRef::Null => serde_json::Value::Null,
        ValueRef::Integer(i) => serde_json::Value::from(i),
        ValueRef::Real(f) => serde_json::Number::from_f64(f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        ValueRef::Text(bytes) => {
            serde_json::Value::String(String::from_utf8_lossy(bytes).into_owned())
        }
        ValueRef::Blob(bytes) => serde_json::Value::String(format!("<blob:{} bytes>", bytes.len())),
    }
}

pub(crate) fn row_json_bytes(row: &rusqlite::Row<'_>) -> rusqlite::Result<Vec<u8>> {
    match row.get_ref(0)? {
        ValueRef::Text(s) => Ok(s.to_vec()),
        ValueRef::Blob(b) => Ok(b.to_vec()),
        other => Err(rusqlite::Error::InvalidColumnType(
            0,
            "record_json".to_string(),
            other.data_type(),
        )),
    }
}

pub(crate) fn query_json_records<T: serde::de::DeserializeOwned>(
    conn: &Connection,
    table: &'static str,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<T>> {
    let mut stmt = conn
        .prepare(sql)
        .map_err(|source| sqlite_read(table, "<prepare>", source))?;
    let rows = stmt
        .query_map(params, row_json_bytes)
        .map_err(|source| sqlite_read(table, "<iter>", source))?;
    let mut out = Vec::new();
    for row in rows {
        let bytes = row.map_err(|source| sqlite_read(table, "<row>", source))?;
        out.push(map_deser(&bytes, table)?);
    }
    Ok(out)
}

pub(crate) fn to_json_bytes<T: serde::Serialize>(value: &T, context: &str) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|source| AideMemoError::Serialize {
        context: context.to_string(),
        source,
    })
}

pub(crate) fn map_deser<T: serde::de::DeserializeOwned>(bytes: &[u8], context: &str) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|source| AideMemoError::Deserialize {
        context: context.to_string(),
        source,
    })
}

fn table_create_sql(conn: &Connection, table: &'static str) -> Result<String> {
    conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![table],
        |row| row.get(0),
    )
    .map_err(|source| sqlite_read("schema", table, source))
}

fn meta_matches(conn: &Connection, key: &str, expected: &[u8]) -> Result<bool> {
    Ok(meta_get_bytes(conn, key)?.as_deref() == Some(expected))
}

pub(crate) fn meta_get_bytes(conn: &Connection, key: &str) -> Result<Option<Vec<u8>>> {
    conn.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .optional()
    .map_err(|source| sqlite_read("meta", key, source))
}

pub(crate) fn meta_set_bytes(conn: &Connection, key: &str, value: &[u8]) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .map_err(|source| sqlite_write("meta", key, source))?;
    Ok(())
}

pub(crate) fn meta_get_u64(conn: &Connection, key: &str) -> Result<Option<u64>> {
    let Some(bytes) = meta_get_bytes(conn, key)? else {
        return Ok(None);
    };
    let raw = String::from_utf8(bytes).map_err(|source| AideMemoError::StoreRead {
        table: "meta",
        key: key.to_string(),
        source: Box::new(source),
    })?;
    Ok(raw.parse::<u64>().ok())
}

pub(crate) fn count_table(conn: &Connection, table: &'static str) -> Result<u64> {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    let count: i64 = conn
        .query_row(&sql, [], |row| row.get(0))
        .map_err(|source| sqlite_read(table, "<count>", source))?;
    Ok(count as u64)
}

pub(crate) fn count_entity_facts(conn: &Connection, entity_id: &EntityId) -> Result<u32> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM fact_entities WHERE entity_id = ?1",
            params![entity_id.to_string()],
            |row| row.get(0),
        )
        .map_err(|source| sqlite_read("fact_entities", &entity_id.to_string(), source))?;
    Ok(count as u32)
}

pub(crate) fn relation_key(record: &RelationRecord) -> String {
    format!(
        "{}\0{}\0{}\0{}",
        record.source_id,
        record.scope_source_id.as_deref().unwrap_or(""),
        record.relation_type,
        record.target_id
    )
}

pub(crate) fn sha256_hex(s: &str) -> String {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(s.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(crate) fn sqlite_read(
    table: &'static str,
    key: &str,
    source: rusqlite::Error,
) -> AideMemoError {
    AideMemoError::StoreRead {
        table,
        key: key.to_string(),
        source: Box::new(source),
    }
}

pub(crate) fn sqlite_write(
    table: &'static str,
    key: &str,
    source: rusqlite::Error,
) -> AideMemoError {
    AideMemoError::StoreWrite {
        table,
        key: key.to_string(),
        source: Box::new(source),
    }
}

pub(crate) fn sqlite_lock_retry<T>(
    lock_retry_ms: u64,
    mut op: impl FnMut() -> Result<T>,
) -> Result<T> {
    if lock_retry_ms == 0 {
        return op();
    }
    let budget = Duration::from_millis(lock_retry_ms);
    let started = Instant::now();
    let mut attempt = 0_u64;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(err) if is_sqlite_lock_contention(&err) && started.elapsed() < budget => {
                attempt = attempt.saturating_add(1);
                let remaining = budget.saturating_sub(started.elapsed());
                let jitter_ms = 20
                    + crate::time::current_epoch_ms().wrapping_add(attempt.saturating_mul(73))
                        % 131;
                let sleep_for = remaining.min(Duration::from_millis(jitter_ms));
                if !sleep_for.is_zero() {
                    std::thread::sleep(sleep_for);
                }
            }
            Err(err) => return Err(err),
        }
    }
}

fn is_sqlite_lock_contention(err: &AideMemoError) -> bool {
    let source = match err {
        AideMemoError::StoreRead { source, .. }
        | AideMemoError::StoreWrite { source, .. }
        | AideMemoError::StoreOpen { source, .. }
        | AideMemoError::TransactionBegin { source } => source,
        _ => return false,
    };
    let Some(sqlite) = source.downcast_ref::<rusqlite::Error>() else {
        return false;
    };
    matches!(
        sqlite.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}
