//! Core regression suite locking in historical storage, sync, backup,
//! FTS5/JSONB/SQL-analytics, archive, and semantic invariants.

use std::path::Path;

use aidememo_core::backup::{create_local_backup, restore_local_backup};
use aidememo_core::sync::{SYNC_SCHEMA, SyncCursor, SyncExportOpts, cursor_from_jsonl};
#[cfg(feature = "semantic")]
use aidememo_core::types::FactUpdate;
use aidememo_core::types::{
    EntityInput, EntityType, FactId, FactInput, FactListOpts, FactRecord, FactType, ListOpts,
    RelationInput, RelationType, SearchOpts, TraverseDirection, join_source_scopes,
    primary_write_source_id, source_scope_matches,
};
use aidememo_core::{AideMemo, Config};
use tempfile::tempdir;

fn open_wiki(path: &Path) -> AideMemo {
    let mut cfg = Config::default();
    cfg.store.backend = "sqlite".to_string();
    AideMemo::open(path, cfg).expect("open sqlite wiki")
}

fn add_entity(wiki: &AideMemo, name: &str) -> aidememo_core::EntityId {
    wiki.entity_add(EntityInput {
        name: name.to_string(),
        entity_type: Some(EntityType::Technology),
        ..Default::default()
    })
    .expect("entity_add")
}

fn add_fact(
    wiki: &AideMemo,
    content: &str,
    entity_ids: Vec<aidememo_core::EntityId>,
    source_id: Option<&str>,
) -> FactId {
    wiki.fact_add(FactInput {
        content: content.to_string(),
        fact_type: Some(FactType::Note),
        entity_ids: if entity_ids.is_empty() {
            None
        } else {
            Some(entity_ids)
        },
        source_id: source_id.map(str::to_string),
        source_confidence: Some(0.9),
        ..Default::default()
    })
    .expect("fact_add")
}

#[test]
fn recent_facts_order_by_observation_before_limiting_within_source() {
    let dir = tempdir().unwrap();
    let wiki = open_wiki(&dir.path().join("recent.sqlite"));
    for (time, source) in [(10, "app"), (30, "app"), (40, "other"), (20, "app")] {
        wiki.fact_add(FactInput {
            content: format!("observed {time}"),
            observed_at: Some(time),
            source_id: Some(source.to_string()),
            ..Default::default()
        })
        .unwrap();
    }
    let opts = FactListOpts {
        source_id: Some("app".into()),
        limit: Some(1),
        ..Default::default()
    };
    assert_eq!(
        wiki.recent_facts(opts.clone()).unwrap()[0].observed_at,
        Some(30)
    );
    assert_eq!(
        wiki.recent_facts(FactListOpts {
            offset: 1,
            ..opts.clone()
        })
        .unwrap()[0]
            .observed_at,
        Some(20)
    );
    assert_eq!(wiki.fact_list(opts).unwrap()[0].observed_at, Some(10));
}

#[test]
fn source_scoped_sha256_dedup_merges_entities_within_same_source() {
    let dir = tempdir().expect("tempdir");
    let wiki = open_wiki(&dir.path().join("dedup.sqlite"));

    let ent_a = add_entity(&wiki, "ServiceA");
    let ent_b = add_entity(&wiki, "ServiceB");

    let content = "Redis sentinel failover threshold is 5000ms";
    let id1 = add_fact(&wiki, content, vec![ent_a], Some("tenant-alpha"));
    let id2 = add_fact(&wiki, content, vec![ent_b], Some("tenant-alpha"));
    assert_eq!(id1, id2, "same content in same source must deduplicate");

    let merged = wiki.fact_get(&id1).expect("fact_get merged");
    assert!(merged.entity_ids.contains(&ent_a));
    assert!(merged.entity_ids.contains(&ent_b));

    let id_other_source = add_fact(&wiki, content, vec![ent_b], Some("tenant-beta"));
    assert_ne!(
        id1, id_other_source,
        "identical content across distinct sources must stay isolated"
    );

    let alpha_facts = wiki
        .fact_list(FactListOpts {
            source_id: Some("tenant-alpha".to_string()),
            ..Default::default()
        })
        .expect("fact_list alpha");
    assert_eq!(alpha_facts.len(), 1);
}

#[test]
fn incremental_sync_cursor_relation_generation_and_fail_closed_envelope() {
    let dir = tempdir().expect("tempdir");
    let upstream = open_wiki(&dir.path().join("upstream.sqlite"));
    let downstream = open_wiki(&dir.path().join("downstream.sqlite"));

    let alpha = add_entity(&upstream, "Alpha");
    let beta = add_entity(&upstream, "Beta");
    let f1 = add_fact(&upstream, "Alpha connects to Beta", vec![alpha], None);
    let f2 = add_fact(&upstream, "Beta stores snapshots", vec![beta], None);
    upstream
        .relation_add(RelationInput {
            source: "Alpha".to_string(),
            target: "Beta".to_string(),
            scope_source_id: None,
            relation_type: RelationType::new("depends_on"),
            weight: Some(1.0),
            evidence: None,
        })
        .expect("relation_add");

    // Paginate with limit = 1 to exercise cursor tie-breaking and relation generation.
    let mut cursor = SyncCursor::default();
    loop {
        let mut buf = Vec::new();
        let emitted = upstream
            .sync_export(
                SyncExportOpts {
                    since: cursor.clone(),
                    limit: 1,
                    include_relations: true,
                },
                &mut buf,
            )
            .expect("sync_export page");
        let jsonl = String::from_utf8(buf).expect("utf8");
        let stats = downstream.sync_import(&jsonl).expect("sync_import page");
        assert_eq!(stats.errors, 0);
        cursor = stats.new_cursor;
        if emitted == 0 {
            break;
        }
    }

    assert_eq!(
        downstream.fact_get(&f1).expect("f1").content,
        "Alpha connects to Beta"
    );
    assert_eq!(
        downstream.fact_get(&f2).expect("f2").content,
        "Beta stores snapshots"
    );
    assert_eq!(
        downstream
            .relations_get("Alpha", TraverseDirection::Forward)
            .expect("rels")
            .len(),
        1
    );

    // Update a fact in-place and insert an older-timestamp historical relation via upsert.
    upstream.fact_pin(&f1, true).expect("pin f1");
    let mut historical_rel = upstream
        .relations_get("Alpha", TraverseDirection::Forward)
        .expect("rel template")[0]
        .clone();
    historical_rel.relation_type = RelationType::new("historically_linked");
    historical_rel.created_at = 1;
    let inserted = upstream
        .relation_upsert_record(historical_rel)
        .expect("historical relation upsert");
    assert!(inserted);

    let mut delta_buf = Vec::new();
    let delta_emitted = upstream
        .sync_export(
            SyncExportOpts {
                since: cursor,
                limit: 0,
                include_relations: true,
            },
            &mut delta_buf,
        )
        .expect("sync_export delta");
    assert!(delta_emitted >= 2);
    let delta_jsonl = String::from_utf8(delta_buf).expect("utf8 delta");
    let delta_stats = downstream
        .sync_import(&delta_jsonl)
        .expect("sync_import delta");
    assert_eq!(delta_stats.errors, 0);
    assert!(downstream.fact_get(&f1).expect("f1 pinned").pinned);
    assert_eq!(
        downstream
            .relations_get("Alpha", TraverseDirection::Forward)
            .expect("rels after historical")
            .len(),
        2
    );

    // Corrupt envelopes must fail closed before applying any record.
    let before_count = downstream.stats().expect("stats").fact_count;
    let bad_schema = format!(
        "{{\"kind\":\"header\",\"schema\":{},\"upstream_clock_ms\":1}}\n\
         {{\"kind\":\"entity\",\"data\":{{}}}}\n\
         {{\"kind\":\"cursor\"}}\n",
        SYNC_SCHEMA + 1
    );
    assert!(downstream.sync_import(&bad_schema).is_err());

    let missing_cursor = format!(
        "{{\"kind\":\"header\",\"schema\":{SYNC_SCHEMA},\"upstream_clock_ms\":1}}\n\
         {{\"kind\":\"fact\",\"data\":{{}}}}\n"
    );
    assert!(downstream.sync_import(&missing_cursor).is_err());
    assert!(cursor_from_jsonl("not-json").is_err());
    assert_eq!(downstream.stats().expect("stats").fact_count, before_count);
}

#[test]
fn wal_busy_backup_restore_refusal_and_rollback_integrity() {
    let dir = tempdir().expect("tempdir");
    let source_path = dir.path().join("source.sqlite");
    let target_path = dir.path().join("target.sqlite");
    let backups_dir = dir.path().join("backups");

    {
        let src = open_wiki(&source_path);
        let eid = add_entity(&src, "BackupNode");
        add_fact(&src, "snapshot baseline fact", vec![eid], None);
    }
    let backup = create_local_backup(&source_path, "sqlite", &backups_dir).expect("create backup");
    let backup_dir = Path::new(&backup.destination);

    {
        let tgt = open_wiki(&target_path);
        let eid = add_entity(&tgt, "LiveNode");
        add_fact(&tgt, "live uncommitted target fact", vec![eid], None);
    }

    // Hold an exclusive SQLite write transaction on target_path so WAL checkpoint is busy.
    let busy_conn = rusqlite::Connection::open(&target_path).expect("open busy conn");
    busy_conn
        .execute_batch("BEGIN IMMEDIATE; INSERT INTO meta (key, value) VALUES ('lock', X'01');")
        .expect("hold write lock");

    let busy_err = restore_local_backup(backup_dir, &target_path, "sqlite", true)
        .expect_err("restore must refuse busy WAL store");
    assert!(
        busy_err.to_string().contains("busy"),
        "unexpected busy error: {busy_err}"
    );
    drop(busy_conn);

    // Corrupt backup payload must fail validation before touching target_path.
    let corrupt_dir = dir.path().join("corrupt-backup");
    std::fs::create_dir_all(&corrupt_dir).expect("mkdir corrupt");
    std::fs::copy(
        backup_dir.join("manifest.json"),
        corrupt_dir.join("manifest.json"),
    )
    .expect("copy manifest");
    std::fs::write(corrupt_dir.join("wiki.sqlite"), b"corrupted bytes").expect("write corrupt db");
    assert!(restore_local_backup(&corrupt_dir, &target_path, "sqlite", true).is_err());

    // Target store's live data must still be intact.
    let tgt = open_wiki(&target_path);
    let facts = tgt
        .fact_list(FactListOpts::default())
        .expect("target facts");
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].content, "live uncommitted target fact");

    // Clean force restore succeeds once lock is released.
    let report = restore_local_backup(backup_dir, &target_path, "sqlite", true)
        .expect("clean restore succeeds");
    assert!(report.previous_store.is_some());
    let restored = open_wiki(&target_path);
    let restored_facts = restored
        .fact_list(FactListOpts::default())
        .expect("restored facts");
    assert_eq!(restored_facts.len(), 1);
    assert_eq!(restored_facts[0].content, "snapshot baseline fact");
}

#[test]
fn persistent_fts5_jsonb_backward_compat_and_readonly_sql_analytics() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("fts.sqlite");
    let wiki = open_wiki(&db_path);

    let redis = add_entity(&wiki, "Redis");
    let auth = add_entity(&wiki, "AuthService");
    let f_en = add_fact(
        &wiki,
        "Redis uses in-memory LRU eviction for cache keys",
        vec![redis],
        None,
    );
    let f_ko = add_fact(
        &wiki,
        "레디스 클러스터 장애 조치 전략 문서",
        vec![redis],
        None,
    );
    let f_ko_short = add_fact(&wiki, "한글검색엔진 동작 검증", vec![], None);
    let f_sym = add_fact(
        &wiki,
        "check_user_token_expiry validates JWT claims",
        vec![auth],
        None,
    );

    let search = |q: &str| {
        wiki.search(
            q,
            SearchOpts {
                limit: Some(10),
                bm25_only: true,
                ..Default::default()
            },
        )
        .expect("search")
    };

    assert!(search("LRU eviction").iter().any(|r| r.fact_id == f_en));
    assert!(search("장애 조치").iter().any(|r| r.fact_id == f_ko));
    assert!(search("클러스터").iter().any(|r| r.fact_id == f_ko));
    assert!(search("검색").iter().any(|r| r.fact_id == f_ko_short));
    assert!(
        search("check_user_token_expiry")
            .iter()
            .any(|r| r.fact_id == f_sym)
    );

    // Verify record_json is stored as JSONB blob, then inject a legacy plain-UTF8 JSON row.
    let storage_type = wiki
        .query_sql("SELECT typeof(record_json) FROM facts LIMIT 1", 10)
        .expect("typeof query");
    assert_eq!(storage_type.rows[0][0], serde_json::json!("blob"));

    let legacy_fact = FactRecord::new(
        "legacy_text_json_fact_token".to_string(),
        FactType::Note,
        vec![],
    );
    let legacy_id = legacy_fact.id;
    let legacy_json = serde_json::to_string(&legacy_fact).expect("legacy json");
    drop(wiki);

    {
        let conn = rusqlite::Connection::open(&db_path).expect("open raw sqlite");
        conn.execute(
            "INSERT INTO facts (
                id, content_hash, content, fact_type, source_confidence, source_id,
                created_at, updated_at, observed_at, superseded_at, pinned, record_json
             )
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, NULL, NULL, 0, ?8)",
            rusqlite::params![
                legacy_id.to_string(),
                "legacy-hash-01",
                legacy_fact.content,
                "note",
                0.8_f32,
                legacy_fact.created_at as i64,
                legacy_fact.updated_at as i64,
                legacy_json.as_bytes()
            ],
        )
        .expect("insert legacy text json fact");
    }

    let wiki = open_wiki(&db_path);
    assert_eq!(
        wiki.fact_get(&legacy_id)
            .expect("read legacy text json")
            .content,
        "legacy_text_json_fact_token"
    );
    let rebuilt = wiki.analytics_rebuild().expect("analytics_rebuild");
    assert_eq!(rebuilt.engine, "sqlite");
    assert_eq!(rebuilt.fact_count, 5);
    assert!(
        wiki.search("legacy_text_json_fact_token", SearchOpts::default())
            .expect("search rebuilt legacy")
            .iter()
            .any(|r| r.fact_id == legacy_id)
    );

    // Read-only SQL analytics + truncation + write rejection.
    let sql_res = wiki
        .query_sql("SELECT id, content FROM facts ORDER BY id ASC", 2)
        .expect("query_sql truncated");
    assert_eq!(sql_res.columns, vec!["id", "content"]);
    assert_eq!(sql_res.row_count, 2);
    assert!(sql_res.truncated);

    assert!(wiki.query_sql("   ", 10).is_err());
    assert!(wiki.query_sql("DELETE FROM facts", 10).is_err());
    assert!(
        wiki.query_sql("INSERT INTO meta (key, value) VALUES ('bad', X'00')", 10)
            .is_err()
    );
    assert_eq!(wiki.analytics_stats().expect("stats").fact_count, 5);
}

#[test]
fn archive_cold_tier_preserves_id_and_merges_on_include_archive() {
    let dir = tempdir().expect("tempdir");
    let wiki = open_wiki(&dir.path().join("archive.sqlite"));
    let topic = add_entity(&wiki, "ArchiveTopic");

    let mut ids = Vec::new();
    for i in 0..4 {
        ids.push(add_fact(
            &wiki,
            &format!("archive_mem_item_{i} cache eviction"),
            vec![topic],
            None,
        ));
    }

    let moved = wiki.archive_facts(&ids[..2]).expect("archive_facts");
    assert_eq!(moved, 2);
    assert_eq!(
        wiki.fact_list(FactListOpts::default())
            .expect("hot list")
            .len(),
        2
    );

    // Archived FactIds remain addressable via hot wiki.fact_get.
    for archived_id in &ids[..2] {
        assert_eq!(
            wiki.fact_get(archived_id).expect("cold fact_get").id,
            *archived_id
        );
    }

    let hot_hits = wiki
        .search(
            "cache eviction",
            SearchOpts {
                limit: Some(10),
                include_archive: false,
                ..Default::default()
            },
        )
        .expect("hot search");
    assert_eq!(hot_hits.len(), 2);

    let merged_hits = wiki
        .search(
            "cache eviction",
            SearchOpts {
                limit: Some(10),
                include_archive: true,
                ..Default::default()
            },
        )
        .expect("merged search");
    assert_eq!(merged_hits.len(), 4);
    for archived_id in &ids[..2] {
        assert!(merged_hits.iter().any(|h| h.fact_id == *archived_id));
    }
}

#[cfg(feature = "semantic")]
#[test]
fn auto_hybrid_cjk_and_hnsw_rebuild_contract() {
    let dir = tempdir().expect("tempdir");
    let store_path = dir.path().join("semantic.sqlite");
    let mut cfg = Config::default();
    cfg.store.backend = "sqlite".to_string();
    cfg.model.provider = "missing-offline-provider".to_string();
    cfg.search.semantic_index = "hnsw".to_string();
    cfg.search.auto_hybrid_cjk = true;
    cfg.search.auto_hybrid_min_top_score = 0.05;

    let wiki = AideMemo::open(&store_path, cfg).expect("open semantic wiki");
    let eid = add_entity(&wiki, "CacheCluster");
    let f_old = add_fact(&wiki, "레디스 캐시 클러스터 구성 v1", vec![eid], None);
    let f_new = add_fact(&wiki, "레디스 캐시 클러스터 구성 v2", vec![eid], None);

    // Missing HNSW sidecar keeps adaptive_search on fast FTS5 path without loading missing provider.
    let hits = wiki
        .adaptive_search(
            "레디스 캐시",
            SearchOpts {
                limit: Some(5),
                ..Default::default()
            },
        )
        .expect("adaptive_search offline fallback");
    assert_eq!(hits.len(), 2);

    // Supersede updates `fact_count_superseded` (used to detect stale HNSW sidecars).
    assert_eq!(wiki.fact_count_superseded().expect("superseded 0"), 0);
    wiki.fact_supersede(&f_old, &f_new).expect("supersede");
    assert_eq!(wiki.fact_count_superseded().expect("superseded 1"), 1);

    // Offline HnswIndex build/save/load/provider-match/search contract.
    let sidecar_path = store_path.with_extension("hnsw.bin");
    let idx = aidememo_core::vector_index::HnswIndex::build(
        "test-model",
        3,
        vec![(f_old, vec![0.0, 1.0, 0.0]), (f_new, vec![1.0, 0.0, 0.0])],
    );
    idx.save_to(&sidecar_path).expect("save hnsw sidecar");
    let loaded = aidememo_core::vector_index::HnswIndex::load_from(&sidecar_path)
        .expect("load hnsw sidecar")
        .expect("sidecar present");
    assert!(loaded.matches_provider("test-model", 3));
    assert!(!loaded.matches_provider("other-model", 3));
    assert_eq!(loaded.search(&[1.0, 0.0, 0.0], 1), vec![f_new]);
    assert_eq!(loaded.extract_vectors().len(), 2);

    // Also verify FactUpdate preserves normal metadata when called directly.
    wiki.fact_update(
        &f_new,
        FactUpdate {
            pinned: Some(true),
            ..Default::default()
        },
    )
    .expect("pin f_new");
    assert!(wiki.fact_get(&f_new).expect("f_new").pinned);
}

#[test]
fn linked_multi_source_tabs_isolate_by_default_and_share_when_joined() {
    let dir = tempdir().expect("tempdir");
    let wiki = open_wiki(&dir.path().join("linked_tabs.sqlite"));

    let ent_a = add_entity(&wiki, "TabAlphaEntity");
    let ent_b = add_entity(&wiki, "TabBetaEntity");
    let ent_c = add_entity(&wiki, "TabGammaEntity");

    let tab_a = "rex-tab:win-a";
    let tab_b = "rex-tab:win-b";
    let tab_c = "rex-tab:win-c";

    let fact_a = add_fact(
        &wiki,
        "shared_rex_signal from window alpha",
        vec![ent_a],
        Some(tab_a),
    );
    let fact_b = add_fact(
        &wiki,
        "shared_rex_signal from window beta",
        vec![ent_b],
        Some(tab_b),
    );
    let fact_c = add_fact(
        &wiki,
        "shared_rex_signal from window gamma",
        vec![ent_c],
        Some(tab_c),
    );

    wiki.fact_pin(&fact_a, true).expect("pin fact_a");
    wiki.fact_pin(&fact_b, true).expect("pin fact_b");
    wiki.fact_pin(&fact_c, true).expect("pin fact_c");

    wiki.relation_add(RelationInput {
        source: "TabAlphaEntity".to_string(),
        target: "TabBetaEntity".to_string(),
        scope_source_id: Some(tab_a.to_string()),
        relation_type: RelationType::new("links_to"),
        weight: Some(1.0),
        evidence: None,
    })
    .expect("rel a");
    wiki.relation_add(RelationInput {
        source: "TabAlphaEntity".to_string(),
        target: "TabBetaEntity".to_string(),
        scope_source_id: Some(tab_b.to_string()),
        relation_type: RelationType::new("mirrors"),
        weight: Some(1.0),
        evidence: None,
    })
    .expect("rel b");
    wiki.relation_add(RelationInput {
        source: "TabAlphaEntity".to_string(),
        target: "TabGammaEntity".to_string(),
        scope_source_id: Some(tab_c.to_string()),
        relation_type: RelationType::new("isolated_to"),
        weight: Some(1.0),
        evidence: None,
    })
    .expect("rel c");

    // Single-tab queries see ONLY win-a.
    let single_facts = wiki
        .fact_list(FactListOpts {
            source_id: Some(tab_a.to_string()),
            ..Default::default()
        })
        .expect("single fact_list");
    assert_eq!(single_facts.len(), 1);
    assert_eq!(single_facts[0].id, fact_a);
    assert_eq!(
        wiki.fact_get_scoped(&fact_a, Some(tab_a))
            .expect("scoped get a")
            .id,
        fact_a
    );
    assert!(wiki.fact_get_scoped(&fact_b, Some(tab_a)).is_err());
    assert!(wiki.fact_get_scoped(&fact_c, Some(tab_a)).is_err());

    let single_pinned = wiki
        .pinned_facts_scoped(10, Some(tab_a))
        .expect("single pinned");
    assert_eq!(single_pinned.len(), 1);
    assert_eq!(single_pinned[0].id, fact_a);

    let single_entities = wiki
        .entity_list_scoped(ListOpts::default(), Some(tab_a))
        .expect("single entities");
    assert_eq!(single_entities.len(), 1);
    assert_eq!(single_entities[0].name, "TabAlphaEntity");

    let single_rels = wiki
        .relations_get_scoped("TabAlphaEntity", TraverseDirection::Forward, Some(tab_a))
        .expect("single rels");
    assert_eq!(single_rels.len(), 1);
    assert_eq!(single_rels[0].relation_type.0, "links_to");

    // Joined scope `win-a|win-b` sees win-a + win-b while excluding win-c.
    let joined = join_source_scopes(Some(tab_a), [tab_b, " ", tab_a]).expect("joined scope");
    assert_eq!(joined, "rex-tab:win-a|rex-tab:win-b");
    assert!(source_scope_matches(Some(tab_a), Some(&joined)));
    assert!(source_scope_matches(Some(tab_b), Some(&joined)));
    assert!(!source_scope_matches(Some(tab_c), Some(&joined)));

    let joined_facts = wiki
        .fact_list(FactListOpts {
            source_id: Some(joined.clone()),
            ..Default::default()
        })
        .expect("joined fact_list");
    let joined_ids: Vec<FactId> = joined_facts.iter().map(|f| f.id).collect();
    assert_eq!(joined_ids.len(), 2);
    assert!(joined_ids.contains(&fact_a));
    assert!(joined_ids.contains(&fact_b));
    assert!(!joined_ids.contains(&fact_c));

    assert_eq!(
        wiki.fact_get_scoped(&fact_a, Some(&joined))
            .expect("joined get a")
            .id,
        fact_a
    );
    assert_eq!(
        wiki.fact_get_scoped(&fact_b, Some(&joined))
            .expect("joined get b")
            .id,
        fact_b
    );
    assert!(wiki.fact_get_scoped(&fact_c, Some(&joined)).is_err());

    let joined_pinned = wiki
        .pinned_facts_scoped(10, Some(&joined))
        .expect("joined pinned");
    assert_eq!(joined_pinned.len(), 2);
    assert!(joined_pinned.iter().any(|f| f.id == fact_a));
    assert!(joined_pinned.iter().any(|f| f.id == fact_b));
    assert!(!joined_pinned.iter().any(|f| f.id == fact_c));

    let joined_entities = wiki
        .entity_list_scoped(ListOpts::default(), Some(&joined))
        .expect("joined entities");
    let entity_names: Vec<&str> = joined_entities.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(entity_names.len(), 2);
    assert!(entity_names.contains(&"TabAlphaEntity"));
    assert!(entity_names.contains(&"TabBetaEntity"));
    assert!(!entity_names.contains(&"TabGammaEntity"));

    let joined_rels = wiki
        .relations_get_scoped("TabAlphaEntity", TraverseDirection::Forward, Some(&joined))
        .expect("joined rels");
    let rel_types: Vec<&str> = joined_rels
        .iter()
        .map(|r| r.relation_type.0.as_str())
        .collect();
    assert_eq!(rel_types.len(), 2);
    assert!(rel_types.contains(&"links_to"));
    assert!(rel_types.contains(&"mirrors"));
    assert!(!rel_types.contains(&"isolated_to"));

    let bm25_hits = wiki
        .search(
            "shared_rex_signal",
            SearchOpts {
                limit: Some(10),
                source_id: Some(joined.clone()),
                bm25_only: true,
                ..Default::default()
            },
        )
        .expect("bm25 search joined");
    assert_eq!(bm25_hits.len(), 2);
    assert!(bm25_hits.iter().any(|r| r.fact_id == fact_a));
    assert!(bm25_hits.iter().any(|r| r.fact_id == fact_b));
    assert!(!bm25_hits.iter().any(|r| r.fact_id == fact_c));

    #[cfg(feature = "semantic")]
    {
        let hybrid_hits = wiki
            .hybrid_search(
                "shared_rex_signal",
                SearchOpts {
                    limit: Some(10),
                    source_id: Some(joined.clone()),
                    bm25_only: true,
                    ..Default::default()
                },
            )
            .expect("hybrid_search bm25_only joined");
        assert_eq!(hybrid_hits.len(), 2);
        assert!(hybrid_hits.iter().any(|r| r.fact_id == fact_a));
        assert!(hybrid_hits.iter().any(|r| r.fact_id == fact_b));
        assert!(!hybrid_hits.iter().any(|r| r.fact_id == fact_c));
    }

    // Write-side composite scope normalizes to primary (first) segment.
    assert_eq!(
        primary_write_source_id(Some(" | rex-tab:win-a | rex-tab:win-b ")),
        Some(tab_a.to_string())
    );
    let composite_written = wiki
        .add_fact(FactInput {
            content: "composite write binds to primary tab".to_string(),
            fact_type: Some(FactType::Note),
            entity_ids: Some(vec![ent_a]),
            source_id: Some(joined.clone()),
            ..Default::default()
        })
        .expect("add_fact composite source_id");
    let stored = wiki
        .fact_get(&composite_written)
        .expect("get composite written fact");
    assert_eq!(stored.source_id, Some(tab_a.to_string()));

    // RexConfig role validation and setters.
    let mut cfg = Config::default();
    assert_eq!(cfg.rex.role, "local");
    assert!(cfg.rex.tab_isolation);

    cfg.set("rex.role", " PRIMARY ").expect("set primary");
    assert_eq!(cfg.get("rex.role").as_deref(), Some("primary"));
    cfg.set("rex.role", "Client").expect("set client");
    assert_eq!(cfg.get("rex.role").as_deref(), Some("client"));
    cfg.set("rex.role", "local").expect("set local");
    assert_eq!(cfg.get("rex.role").as_deref(), Some("local"));
    assert!(cfg.set("rex.role", "invalid-role").is_err());

    cfg.set("rex.tab_isolation", " false ")
        .expect("set tab_isolation");
    assert_eq!(cfg.get("rex.tab_isolation").as_deref(), Some("false"));
    cfg.set("rex.host_id", " mac-mini ").expect("set host_id");
    assert_eq!(cfg.get("rex.host_id").as_deref(), Some("mac-mini"));
    cfg.set("rex.primary_url", " http://127.0.0.1:7310 ")
        .expect("set primary_url");
    assert_eq!(
        cfg.get("rex.primary_url").as_deref(),
        Some("http://127.0.0.1:7310")
    );
    cfg.set("rex.primary_rex_host", " mini-host ")
        .expect("set primary_rex_host");
    assert_eq!(
        cfg.get("rex.primary_rex_host").as_deref(),
        Some("mini-host")
    );
}

#[test]
fn fts_bm25_ignores_english_stopwords_preventing_cross_topic_leakage() {
    let dir = tempdir().expect("tempdir");
    let wiki = open_wiki(&dir.path().join("stopwords.sqlite"));

    let redis = add_entity(&wiki, "Redis");
    let billing = add_entity(&wiki, "Billing");
    let redis_fact = add_fact(
        &wiki,
        "Decision: Redis timeout fixes must go through the Worker job wrapper.",
        vec![redis],
        Some("team-a"),
    );
    let billing_fact = add_fact(
        &wiki,
        "Decision: Billing webhook retries use idempotency keys at the event processor.",
        vec![billing],
        Some("team-a"),
    );

    let hits = wiki
        .search(
            "Stop duplicate billing webhook processing at the processor",
            SearchOpts {
                limit: Some(10),
                bm25_only: true,
                source_id: Some("team-a".to_string()),
                ..Default::default()
            },
        )
        .expect("bm25 search");
    assert!(hits.iter().any(|r| r.fact_id == billing_fact));
    assert!(
        !hits.iter().any(|r| r.fact_id == redis_fact),
        "stopword `the`/`at` must not pull unrelated Redis fact into billing query: {hits:?}"
    );
}

#[test]
fn korean_technical_terms_and_attached_particles_reach_scoped_english_facts() {
    let dir = tempdir().expect("tempdir");
    let wiki = open_wiki(&dir.path().join("ko.sqlite"));
    let english = add_fact(
        &wiki,
        "PostgreSQL database backup and restore",
        vec![],
        Some("a"),
    );
    let native = add_fact(&wiki, "백업은 매일 실행", vec![], Some("a"));
    add_fact(&wiki, "PostgreSQL backup", vec![], Some("b"));
    let find = |q: &str| {
        wiki.search(
            q,
            SearchOpts {
                bm25_only: true,
                source_id: Some("a".to_owned()),
                ..Default::default()
            },
        )
        .expect("search")
        .into_iter()
        .map(|r| r.fact_id)
        .collect::<Vec<_>>()
    };
    assert_eq!(find("PostgreSQL에서는"), [english]);
    assert_eq!(find("데이터베이스를 복구하는 방법"), [english]);
    let both = find("백업은");
    assert_eq!(both.len(), 2);
    assert!(both.contains(&native) && both.contains(&english));
    assert!(find("백업관리자는").is_empty());
    assert_eq!(find("backup"), [english]);
}

#[test]
fn concurrent_local_change_prevents_conditional_replacement() {
    let root = tempdir().unwrap();
    let path = root.path().join("race.sqlite");
    let writer = open_wiki(&path);
    let other = open_wiki(&path);
    let old = writer
        .fact_get(&add_fact(&writer, "old", vec![], Some("a")))
        .unwrap();
    let new = writer
        .fact_get(&add_fact(&writer, "new", vec![], Some("a")))
        .unwrap();
    let foreign = writer
        .fact_get(&add_fact(&writer, "foreign", vec![], Some("b")))
        .unwrap();
    assert!(!writer.supersede_if_unchanged(&old, &foreign).unwrap());
    other.fact_pin(&old.id, true).unwrap();
    assert!(!writer.supersede_if_unchanged(&old, &new).unwrap());
    assert!(writer.fact_get(&old.id).unwrap().superseded_at.is_none());
}
