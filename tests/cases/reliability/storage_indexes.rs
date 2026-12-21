use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use atelier_kernel::{AtelierKernel, ContractStatus, KernelToDomainFrame, MessageReceipt};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

fn fixture() -> (PathBuf, PathBuf) {
    let folder =
        std::env::temp_dir().join(format!("atelier-storage-index-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&folder).unwrap();
    let config = folder.join("kernel_boot.json");
    std::fs::write(&config, r#"{"db_path":"kernel.db","domains":[]}"#).unwrap();
    (folder.join("kernel.db"), config)
}

fn rebuild(config: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
        .arg("--config")
        .arg(config)
        .arg("--rebuild-storage-indexes")
        .output()
        .unwrap()
}

fn assert_built(config: &Path, count: usize) {
    let result = rebuild(config);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        stdout.contains(&format!("Built {count} missing indexes.")),
        "{stdout}"
    );
}

fn terminal(frames: Vec<KernelToDomainFrame>) -> MessageReceipt {
    frames
        .into_iter()
        .find_map(|frame| match frame {
            KernelToDomainFrame::Receipt(receipt) if receipt.status.is_terminal() => Some(receipt),
            _ => None,
        })
        .expect("one terminal storage receipt")
}

fn completed(frames: Vec<KernelToDomainFrame>) -> Value {
    let receipt = terminal(frames);
    assert_eq!(receipt.status, ContractStatus::Completed, "{receipt:?}");
    receipt.data.unwrap()
}

fn create_legacy_table(db: &Connection, table: &str, data: &str, params_json: &str) {
    db.execute_batch(&format!(
        "CREATE TABLE {table} (
            record_id TEXT PRIMARY KEY, message_id TEXT NOT NULL, category TEXT NOT NULL,
            message_type TEXT NOT NULL, params TEXT NOT NULL, data TEXT NOT NULL,
            created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
        );"
    ))
    .unwrap();
    db.execute(
        &format!("INSERT INTO {table} VALUES ('old', 'm', 'archive', 'StorageInsert', ?, ?, 0, 0)"),
        params![params_json, data],
    )
    .unwrap();
}

fn native_indexes(db: &Connection, table: &str) -> Vec<String> {
    db.prepare("SELECT name FROM sqlite_schema WHERE type='index' AND tbl_name=? AND name GLOB 'idx_storage_json_*' ORDER BY name").unwrap()
        .query_map([table], |row| row.get::<_, String>(0)).unwrap()
        .collect::<Result<Vec<_>, _>>().unwrap()
}

#[test]
fn kernel_storage_wal_checkpoint_preserves_a_pinned_reader_and_committed_rows() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("kernel.db");
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let domain = kernel.attach_domain("wal_owner");
    let write = |id, revision| {
        domain.storage_insert(
            json!({"record_id":id,"category":"checkpoint"}),
            json!({"revision":revision}),
        );
        completed(domain.drain_frames());
    };
    let records = |db: &Connection| {
        db.prepare("SELECT record_id, data FROM store_wal_owner ORDER BY record_id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap()
            .map(|row| {
                let (id, data) = row.unwrap();
                (id, serde_json::from_str::<Value>(&data).unwrap())
            })
            .collect::<Vec<_>>()
    };
    let checkpoint = Connection::open(&path).unwrap();
    let mode: String = checkpoint
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    checkpoint.busy_timeout(std::time::Duration::ZERO).unwrap();
    let truncate = || -> (i64, i64, i64) {
        checkpoint
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap()
    };

    write("first", 1);
    // Keep the initial row in the WAL so the read transaction pins real frames.
    let mut pinned =
        Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let transaction = pinned.transaction().unwrap();
    let before = vec![("first".to_string(), json!({"revision":1}))];
    assert_eq!(records(&transaction), before);
    write("second", 2);
    assert_eq!(records(&transaction), before);
    let expected = vec![
        ("first".to_string(), json!({"revision":1})),
        ("second".to_string(), json!({"revision":2})),
    ];
    assert_eq!(records(&checkpoint), expected);
    let (busy, frames, flushed) = truncate();
    assert_eq!(busy, 1, "checkpoint unexpectedly drained a pinned snapshot");
    assert!(frames > flushed && flushed >= 0, "{frames} vs {flushed}");
    assert_eq!(records(&transaction), before);

    transaction.commit().unwrap();
    assert_eq!(truncate(), (0, 0, 0));
    assert_eq!(
        std::fs::metadata(path.with_file_name("kernel.db-wal"))
            .unwrap()
            .len(),
        0
    );
    drop(pinned);
    drop(checkpoint);
    drop(domain);
    drop(kernel);
    let reopened =
        Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(records(&reopened), expected);
}

#[test]
fn storage_index_maintenance_resumes_after_failed_backfill_and_repairs_dropped_index() {
    let (path, config) = fixture();
    let db = Connection::open(&path).unwrap();
    create_legacy_table(
        &db,
        "store_archived",
        r#"{"old.only":"yes","'key\"":null}"#,
        r#"{"p":"value"}"#,
    );
    create_legacy_table(&db, "store_corrupt", "{", "{}");
    drop(db);

    let error = rebuild(&config);
    assert!(!error.status.success());
    let stderr = String::from_utf8_lossy(&error.stderr);
    assert!(stderr.contains("corrupt JSON in store_corrupt"), "{stderr}");
    let db = Connection::open(&path).unwrap();
    let archived = native_indexes(&db, "store_archived");
    assert_eq!(archived.len(), 3);
    assert!(native_indexes(&db, "store_corrupt").is_empty());
    let other_services: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE name IN ('messages','audit','hub_logs','objects')",
        [],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(other_services, 0);
    assert!(!db.query_row("SELECT EXISTS(SELECT 1 FROM kernel_storage_index_backfilled WHERE table_name='store_corrupt')", [], |row| row.get::<_, bool>(0)).unwrap());
    db.execute("UPDATE store_corrupt SET data=?", [r#"{"repaired":true}"#])
        .unwrap();
    drop(db);
    assert_built(&config, 1);
    assert_built(&config, 0);

    let db = Connection::open(&path).unwrap();
    db.execute_batch(&format!("DROP INDEX {}", archived[0]))
        .unwrap();
    assert_eq!(native_indexes(&db, "store_archived").len(), 2);
    drop(db);
    assert_built(&config, 1);
    let db = Connection::open(&path).unwrap();
    assert_eq!(native_indexes(&db, "store_archived"), archived);
}

#[test]
fn storage_index_discovery_tracks_normal_writes_and_maintenance_respects_owner() {
    let (path, config) = fixture();
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let domain = kernel.attach_domain("index_owner");
    domain.storage_insert(
        json!({"record_id":"live","category":"work","params_only":true}),
        json!({"first":1}),
    );
    completed(domain.drain_frames());
    domain.storage_update(json!({"record_id":"live"}), json!({"patch_only":2}));
    assert_eq!(
        completed(domain.drain_frames())["data"],
        json!({"first":1,"patch_only":2})
    );
    domain.storage_update(
        json!({"record_id":"live","patch":false}),
        json!({"replace_only":3}),
    );
    completed(domain.drain_frames());
    domain.storage_insert(
        json!({"record_id":"live","category":"work","upsert":true,"upsert_param":true}),
        json!({"upsert_data":4}),
    );
    assert_eq!(completed(domain.drain_frames())["upserted"], true);
    domain.storage_update(json!({"record_id":"missing"}), json!({"ignored":1}));
    assert_eq!(completed(domain.drain_frames())["updated_count"], 0);

    let db = Connection::open(&path).unwrap();
    assert!(native_indexes(&db, "store_index_owner").is_empty());
    let keys = db.prepare("SELECT field_column || '.' || field_key FROM kernel_storage_index_fields WHERE table_name='store_index_owner' ORDER BY field_column, field_key").unwrap()
        .query_map([], |row| row.get::<_, String>(0)).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(
        keys,
        [
            "data.first",
            "data.patch_only",
            "data.replace_only",
            "data.upsert_data",
            "params.category",
            "params.params_only",
            "params.record_id",
            "params.upsert",
            "params.upsert_param"
        ]
    );
    let blocked = rebuild(&config);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("exclusive kernel database owner"));
    drop(db);
    drop(domain);
    drop(kernel);
    assert_built(&config, keys.len());
    assert_built(&config, 0);

    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let domain = kernel.attach_domain("index_owner");
    domain.storage_insert(json!({"record_id":"later"}), json!({"next_release":1}));
    completed(domain.drain_frames());
    domain.storage_delete(json!({"record_id":"live"}));
    assert_eq!(completed(domain.drain_frames())["deleted_count"], 1);
    drop(domain);
    drop(kernel);
    assert_built(&config, 1);
    let db = Connection::open(&path).unwrap();
    assert_eq!(
        native_indexes(&db, "store_index_owner").len(),
        keys.len() + 1
    );
    let category_stats: String = db
        .query_row(
            "SELECT stat FROM sqlite_stat1 WHERE idx='idx_store_index_owner_category'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!category_stats.is_empty());
}

#[test]
fn storage_index_discovery_and_record_changes_roll_back_together() {
    let (path, config) = fixture();
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let domain = kernel.attach_domain("index_owner");
    domain.storage_insert(json!({"record_id":"live"}), json!({"original":1}));
    completed(domain.drain_frames());
    let db = Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER reject_field BEFORE INSERT ON kernel_storage_index_fields
        WHEN NEW.field_key = 'zz_reject' BEGIN SELECT RAISE(ABORT, 'test persistence failure'); END").unwrap();

    for record_id in ["new", "live"] {
        domain.storage_insert(
            json!({"record_id":record_id,"upsert":true}),
            json!({"aa_first":2,"zz_reject":3}),
        );
        assert_eq!(
            terminal(domain.drain_frames()).status,
            ContractStatus::ExecutionFailed
        );
    }
    domain.storage_update(json!({"record_id":"live"}), json!({"zz_reject":3}));
    assert_eq!(
        terminal(domain.drain_frames()).status,
        ContractStatus::ExecutionFailed
    );
    domain.storage_query(json!({}));
    let payload = completed(domain.drain_frames());
    assert_eq!(payload["count"], 1);
    assert_eq!(payload["items"][0]["data"], json!({"original":1}));
    assert!(!db.query_row("SELECT EXISTS(SELECT 1 FROM kernel_storage_index_fields WHERE field_key IN ('aa_first','zz_reject','upsert'))", [], |row| row.get::<_, bool>(0)).unwrap());

    db.execute_batch("DROP TRIGGER reject_field").unwrap();
    // The row and index steps succeed, but this deferred constraint rejects COMMIT.
    db.execute_batch(
        "CREATE TABLE fixture_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE fixture_child(parent INTEGER REFERENCES fixture_parent(id)
             DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_commit AFTER UPDATE ON store_index_owner
             BEGIN INSERT INTO fixture_child VALUES (1); END;",
    )
    .unwrap();
    domain.storage_update(json!({"record_id":"live"}), json!({"zz_reject":3}));
    let failed = terminal(domain.drain_frames());
    assert_eq!(failed.status, ContractStatus::ExecutionFailed);
    assert!(
        failed.data.unwrap()["reason"]
            .as_str()
            .unwrap()
            .contains("FOREIGN KEY constraint failed")
    );
    let committed: (String, bool, bool) = db
        .query_row(
            "SELECT data, EXISTS(SELECT 1 FROM kernel_storage_index_fields WHERE field_key='zz_reject'),
                    EXISTS(SELECT 1 FROM fixture_child)
             FROM store_index_owner WHERE record_id='live'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(committed, (r#"{"original":1}"#.to_owned(), false, false));
    db.execute_batch("DROP TRIGGER reject_commit").unwrap();
    domain.storage_update(json!({"record_id":"live"}), json!({"zz_reject":3}));
    completed(domain.drain_frames());
    drop(db);
    drop(domain);
    drop(kernel);
    assert_built(&config, 3);
}

fn assert_aggregates(
    reader: &atelier_kernel::DomainPipeClient,
    mut selectors: Value,
    domain: &str,
    count: usize,
) {
    for (mode, expected) in [
        ("count", json!({"domain": domain, "count": count})),
        ("exists", json!({"domain": domain, "exists": count != 0})),
    ] {
        selectors["aggregate"] = json!(mode);
        let id = reader.storage_query(selectors.clone());
        let receipts: Vec<_> = reader
            .drain_frames()
            .into_iter()
            .filter_map(|frame| match frame {
                KernelToDomainFrame::Receipt(r) => Some(r),
                _ => None,
            })
            .collect();
        assert!(
            receipts.iter().all(
                |r| r.message_id == id && r.policy == atelier_kernel::DeliveryPolicy::Ephemeral
            )
        );
        assert_eq!(
            receipts.iter().map(|r| r.status).collect::<Vec<_>>(),
            [
                ContractStatus::Sent,
                ContractStatus::Received,
                ContractStatus::Started,
                ContractStatus::Completed
            ],
            "{selectors}: {receipts:?}"
        );
        assert_eq!(receipts[3].data.as_ref(), Some(&expected), "{selectors}");
    }
}

#[test]
fn storage_aggregates_exceed_page_rows_and_bytes_in_one_query() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let owner = kernel.attach_domain("history");
    let reader = kernel.attach_domain("reader");
    assert_aggregates(&owner, json!({}), "history", 0);
    let payload = "x".repeat(1100);
    for n in 1..=2001 {
        insert(
            &owner,
            &format!("r{n:04}"),
            "jobs",
            json!({"payload":payload,"n":n}),
        );
    }
    let page = query(&owner, &json!({"page":true,"limit":2000}));
    assert_eq!(page["has_more"], true);
    assert!(ids(&page).len() < 2000);
    assert_eq!(ids(&query(&owner, &json!({}))).len(), 500);
    assert_aggregates(&reader, json!({}), "reader", 0);
    assert_aggregates(
        &reader,
        json!({"domain":"history","category":"jobs","filter":{"tag":"in_params"}}),
        "history",
        2001,
    );
    assert_aggregates(
        &reader,
        json!({"target_domain":"history","filter":{"n":2001}}),
        "history",
        1,
    );
    let selectors =
        json!({"record_id":"r2001","category":"jobs","filter":{"n":2001,"tag":"in_params"}});
    assert_aggregates(&owner, selectors.clone(), "history", 1);
    for n in [0, 2001] {
        owner.storage_update(json!({"record_id":"r2001"}), json!({"n":n}));
        completed(owner.drain_frames());
        assert_aggregates(&owner, selectors.clone(), "history", usize::from(n == 2001));
    }
    owner.storage_delete(json!({"record_id":"r2001"}));
    completed(owner.drain_frames());
    assert_aggregates(&owner, selectors, "history", 0);
    assert_aggregates(&owner, json!({}), "history", 2000);
}

#[test]
fn storage_aggregates_reject_invalid_modes_and_incompatible_selectors() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let reader = kernel.attach_domain("reader");
    for invalid in [
        json!({"aggregate":"sum"}),
        json!({"aggregate":null}),
        json!({"aggregate":true}),
        json!({"aggregate":"count","page":false}),
        json!({"aggregate":"exists","limit":1}),
        json!({"aggregate":"count","order_by":{"column":"created_at"}}),
        json!({"aggregate":"exists","cursor":null}),
        json!({"aggregate":"count","filter":[]}),
        json!({"aggregate":"exists","domain":"bad.name"}),
    ] {
        reader.storage_query(invalid.clone());
        let error = terminal(reader.drain_frames());
        assert_eq!(error.status, ContractStatus::ContractInvalid, "{invalid}");
        assert_eq!(error.data.unwrap()["error"], "invalid_storage_query");
    }
}

fn query_ids(db: &Path, queries: &[Value]) -> Vec<Vec<String>> {
    let kernel = AtelierKernel::open_with_db(db).unwrap();
    let reader = kernel.attach_domain("reader");
    queries
        .iter()
        .map(|query| {
            reader.storage_query(query.clone());
            let list = completed(reader.drain_frames());
            let matches = ids(&list);
            if query.get("limit").is_none() {
                assert_aggregates(
                    &reader,
                    query.clone(),
                    query["domain"].as_str().unwrap(),
                    matches.len(),
                );
            }
            matches.into_iter().map(str::to_owned).collect()
        })
        .collect()
}

#[test]
fn storage_index_candidates_prefer_the_selective_key_in_a_multi_key_filter() {
    let (path, config) = fixture();
    let db = Connection::open(&path).unwrap();
    create_legacy_table(
        &db,
        "store_filters",
        r#"{"status":"ready","trace":"old"}"#,
        "{}",
    );
    db.execute_batch(
        r#"
        WITH RECURSIVE rows(n) AS (VALUES(1) UNION ALL SELECT n + 1 FROM rows WHERE n < 40)
        INSERT INTO store_filters SELECT 'rec_' || n, 'm_' || n, 'work', 'StorageInsert',
            '{}', json_object('status','ready','trace','trace_' || n), n, n FROM rows;
    "#,
    )
    .unwrap();
    drop(db);
    assert_built(&config, 2);

    // A broad candidate would decode the first row before applying the selective JSON key.
    let db = Connection::open(&path).unwrap();
    db.execute_batch("UPDATE store_filters SET params='{' WHERE record_id='old'")
        .unwrap();
    drop(db);
    let query = json!({"domain":"filters","filter":{"status":"ready","trace":"trace_8"}});
    assert_eq!(query_ids(&path, &[query]), [vec!["rec_8"]]);
}

#[test]
fn storage_index_candidates_match_unindexed_queries_and_use_both_partial_indexes() {
    let (path, config) = fixture();
    let literal = "a.['\"\\中文\u{0}";
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let domain = kernel.attach_domain("filters");
        for (id, data, extra) in [
            (
                "a",
                json!({"status":"ready","flag":true,"tag":"x"}),
                json!({"status":"ready","group":"g"}),
            ),
            (
                "b",
                json!({"status":"ready","flag":1,"tag":"x"}),
                json!({"group":"h"}),
            ),
            (
                "c",
                json!({"status":"waiting","flag":1.0,"group":"g"}),
                json!({"status":"ready","tag":"x"}),
            ),
            (
                "d",
                json!({"flag":null,"big":9223372036854775808_u64,"a":{"b":7}}),
                json!({}),
            ),
            (
                "e",
                json!({"big":9223372036854775809_u64,"shape":{"a":1},"a.b":7}),
                json!({}),
            ),
            (
                "f",
                json!({"shape":[1,2], (literal):"text\u{0}tail", "": "empty"}),
                json!({}),
            ),
            ("g", json!({"flag":false}), json!({"legacy":null})),
        ] {
            let mut params = extra;
            params["record_id"] = json!(id);
            params["category"] = json!(if id == "c" { "archive" } else { "work" });
            domain.storage_insert(params, data);
            completed(domain.drain_frames());
        }
    }
    let db = Connection::open(&path).unwrap();
    db.execute_batch("UPDATE store_filters SET created_at=0")
        .unwrap();
    drop(db);

    let queries = [
        json!({"domain":"filters","filter":{"status":"ready"}}),
        json!({"domain":"filters","filter":{"status":"ready","group":"g","tag":"x"}}),
        json!({"domain":"filters","category":"work","filter":{"status":"ready","group":"h"},"limit":1}),
        json!({"domain":"filters","filter":{"status":"ready"},"limit":0}),
        json!({"domain":"filters","filter":{"flag":true}}),
        json!({"domain":"filters","filter":{"flag":false}}),
        json!({"domain":"filters","filter":{"flag":1}}),
        json!({"domain":"filters","filter":{"flag":1.0}}),
        json!({"domain":"filters","filter":{"flag":null}}),
        json!({"domain":"filters","filter":{"legacy":null}}),
        json!({"domain":"filters","filter":{"missing":null}}),
        json!({"domain":"filters","filter":{"big":9223372036854775809_u64}}),
        json!({"domain":"filters","filter":{"shape":{"a":1}}}),
        json!({"domain":"filters","filter":{"shape":[1,2]}}),
        json!({"domain":"filters","filter":{"a.b":7}}),
        json!({"domain":"filters","filter":{(literal):"text\u{0}tail"}}),
        json!({"domain":"filters","filter":{"":"empty"}}),
    ];
    let baseline = query_ids(&path, &queries);
    assert_eq!(
        baseline,
        [
            vec!["a", "b", "c"],
            vec!["a", "c"],
            vec!["b"],
            vec!["a"],
            vec!["a"],
            vec!["g"],
            vec!["b"],
            vec!["c"],
            vec!["d"],
            vec!["g"],
            vec![],
            vec!["e"],
            vec!["e"],
            vec!["f"],
            vec!["e"],
            vec!["f"],
            vec!["f"],
        ]
    );
    let outcome = rebuild(&config);
    assert!(
        outcome.status.success(),
        "{}",
        String::from_utf8_lossy(&outcome.stderr)
    );
    assert_eq!(query_ids(&path, &queries), baseline);

    let db = Connection::open(&path).unwrap();
    let plan = db.prepare(r#"
        EXPLAIN QUERY PLAN SELECT record_id FROM store_filters
        WHERE (json_type(data, '$."status"') IS NOT NULL AND json_extract(data, '$."status"') IS ?1)
           OR (json_type(params, '$."status"') IS NOT NULL AND json_extract(params, '$."status"') IS ?1)
        ORDER BY created_at, record_id
    "#).unwrap().query_map(["ready"], |row| row.get::<_, String>(3)).unwrap()
        .collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(
        plan.iter()
            .filter(|line| line.contains("SEARCH store_filters USING INDEX idx_storage_json_"))
            .count(),
        2,
        "{plan:?}"
    );
}

#[test]
fn storage_index_candidates_fall_back_when_a_column_is_pending_or_an_index_is_missing() {
    let (path, config) = fixture();
    let db = Connection::open(&path).unwrap();
    create_legacy_table(&db, "store_filters", r#"{"status":"ready"}"#, "{}");
    drop(db);
    assert_built(&config, 1);

    let query = json!({"domain":"filters","filter":{"status":"ready"}});
    assert_eq!(
        query_ids(&path, std::slice::from_ref(&query)),
        [vec!["old"]]
    );
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let domain = kernel.attach_domain("filters");
        domain.storage_insert(json!({"record_id":"new","status":"ready"}), json!({}));
        completed(domain.drain_frames());
    }
    assert_eq!(
        query_ids(&path, std::slice::from_ref(&query)),
        [vec!["old", "new"]]
    );
    assert_built(&config, 2);
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let domain = kernel.attach_domain("filters");
        domain.storage_update(json!({"record_id":"old"}), json!({"status":"waiting"}));
        completed(domain.drain_frames());
        domain.storage_query(query.clone());
        let receipt = completed(domain.drain_frames());
        assert_eq!(receipt["count"], 1);
        assert_eq!(receipt["items"][0]["record_id"], "new");
        domain.storage_delete(json!({"record_id":"new"}));
        completed(domain.drain_frames());
        domain.storage_query(query.clone());
        assert_eq!(completed(domain.drain_frames())["count"], 0);
        domain.storage_insert(json!({"record_id":"second","status":"ready"}), json!({}));
        completed(domain.drain_frames());
    }
    let db = Connection::open(&path).unwrap();
    let params_status: String = db.query_row(
        "SELECT name FROM sqlite_schema WHERE type='index' AND tbl_name='store_filters' AND sql LIKE '%json_extract(params,%status%'
         AND name LIKE 'idx_storage_json_%'", [], |row| row.get(0),
    ).unwrap();
    db.execute_batch(&format!("DROP INDEX {params_status}"))
        .unwrap();
    drop(db);
    assert_eq!(
        query_ids(&path, std::slice::from_ref(&query)),
        [vec!["second"]]
    );
    assert_built(&config, 1);
    assert_eq!(query_ids(&path, &[query]), [vec!["second"]]);
}

fn insert(domain: &atelier_kernel::DomainPipeClient, id: &str, category: &str, value: Value) {
    domain.storage_insert(json!({"record_id": id, "category": category, "tag": "in_params"}), value);
    completed(domain.drain_frames());
}

fn query(
    domain: &atelier_kernel::DomainPipeClient,
    params: &Value,
) -> Value {
    domain.storage_query(params.clone());
    completed(domain.drain_frames())
}

fn ids(page: &Value) -> Vec<&str> {
    let items = page["items"].as_array().unwrap();
    assert_eq!(page["count"], items.len());
    items.iter().map(|record| record["record_id"].as_str().unwrap()).collect()
}

fn all_ids(domain: &atelier_kernel::DomainPipeClient, mut params: Value) -> Vec<String> {
    let mut result = Vec::new();
    loop {
        let page = query(domain, &params);
        result.extend(ids(&page).into_iter().map(str::to_owned));
        if page["has_more"] == false {
            assert_eq!(page["next_cursor"], Value::Null);
            return result;
        }
        assert!(page["next_cursor"].is_string() && page["count"].as_u64().unwrap() > 0);
        params["cursor"] = page["next_cursor"].clone();
    }
}

#[test]
fn storage_pages_keep_exact_json_matches_and_ties_before_and_after_maintenance() {
    let (path, config) = fixture();
    let key = "a.\u{0}['\"\\中文'] ; DROP TABLE store_pages --";
    let order = json!({"column":"data","key":key,"type":"integer","direction":"desc"});
    let options = json!({"page":true,"limit":2,"domain":"pages","category":"work","order_by":order,"filter":{"flag":1}});
    let string_options = json!({"page":true,"limit":1,"domain":"pages",
        "order_by":{"column":"data","key":key,"type":"string"}});
    let params_options = json!({"page":true,"limit":3,"domain":"pages","category":"work",
        "order_by":{"column":"params","key":"tag","type":"string","direction":"desc"}});
    let expected = ["max", "tie_f", "tie_e", "tie_c", "tie_b", "tie_a", "min"];
    let mut continuation = options.clone();
    let first;
    let second;
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let writer = kernel.attach_domain("pages");
        for (id, rank, flag) in [
            ("max", json!(i64::MAX), json!(1)),
            ("min", json!(i64::MIN), json!(1)),
            ("tie_a", json!(-2), json!(1)),
            ("tie_b", json!(-2), json!(1)),
            ("tie_c", json!(-2), json!(1)),
            ("tie_d", json!(-2), json!(true)),
            ("tie_e", json!(-2), json!(1)),
            ("tie_f", json!(-2), json!(1)),
            ("float", json!(1.0), json!(1)),
            ("boolean", json!(true), json!(1)),
            ("null", Value::Null, json!(1)),
            ("big", json!(9223372036854775808_u64), json!(1)),
            ("empty_str", json!(""), json!(1)),
            ("nul_a", json!("A\u{0}a"), json!(1)),
            ("nul_b", json!("A\u{0}b"), json!(1)),
            ("lower_a", json!("a"), json!(1)),
        ] {
            insert(&writer, id, "work", json!({(key):rank,"flag":flag}));
        }
        insert(&writer, "missing", "work", json!({"flag":1}));
        writer.storage_insert(json!({"record_id":"params_match","category":"work","flag":1}), json!({(key):"中文"}));
        completed(writer.drain_frames());
        let reader = kernel.attach_domain("reader");
        let mut legacy = query(&reader, &json!({"domain":"pages","record_id":"max","limit":0}));
        assert_eq!(ids(&legacy), ["max"]);
        assert!(legacy.as_object_mut().unwrap().remove("has_more").is_none());
        reader.storage_delete(json!({"domain":"pages","record_id":"max"}));
        assert_eq!(terminal(reader.drain_frames()).status, ContractStatus::ExecutionFailed);

        first = query(&reader, &options);
        continuation["cursor"] = first["next_cursor"].clone();
        second = query(&reader, &continuation);
        assert_eq!(ids(&second), ["tie_e", "tie_c"]);
        assert_eq!(all_ids(&reader, options.clone()), expected);
        assert_eq!(all_ids(&reader, string_options.clone()), ["empty_str","nul_a","nul_b","lower_a","params_match"]);
        assert_eq!(all_ids(&reader, params_options.clone()).len(), 17);
        let fallback = json!({"page":true,"limit":1, "domain":"pages","category":"work","filter":{"flag":1}});
        assert_eq!(all_ids(&reader, fallback).len(), 17);
    }
    assert!(rebuild(&config).status.success());
    assert_built(&config, 0);
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let reader = kernel.attach_domain("reader");
        assert_eq!(query(&reader, &options), first);
        assert_eq!(query(&reader, &continuation), second);
        assert_eq!(all_ids(&reader, options.clone()), expected);
        let mut asc = options.clone();
        asc["order_by"]["direction"] = json!("asc");
        assert_eq!(all_ids(&reader, asc), expected.into_iter().rev().collect::<Vec<_>>());
        assert_eq!(all_ids(&reader, string_options), ["empty_str","nul_a","nul_b","lower_a","params_match"]);
        assert_eq!(all_ids(&reader, params_options).len(), 17);
        let empty = query(&reader, &json!({"page":true,"record_id":"absent","domain":"pages"}));
        assert_eq!(empty, json!({"domain":"pages","count":0,"items":[],"has_more":false,"next_cursor":null}));
        let fallback = json!({"page":true,"limit":1, "domain":"pages","category":"work","filter":{"flag":1}});
        // The same equality candidates must work without the ordering index.
        let db = Connection::open(&path).unwrap();
        let dropped: String = db.query_row(
            "SELECT name FROM sqlite_schema WHERE name GLOB 'idx_storage_order_*' AND sql LIKE '%(category, created_at,%'",
            [], |row| row.get(0),
        ).unwrap();
        db.execute_batch(&format!("DROP INDEX {dropped}")).unwrap();
        assert_eq!(all_ids(&reader, fallback).len(), 17);
        let new_key = json!({"page":true,"domain":"pages", "order_by":{"column":"data","key":"new","type":"integer"}});
        assert!(ids(&query(&reader, &new_key)).is_empty());
        let writer = kernel.attach_domain("pages");
        insert(&writer, "newly-typed", "work", json!({"new":1}));
        assert_eq!(ids(&query(&reader,&new_key)), ["newly-typed"]);
    }
    assert_built(&config, 3);
    assert_built(&config, 0);
}

#[test]
fn storage_order_registry_tracks_only_discovered_fields_and_sort_shapes() {
    let (path, config) = fixture();
    let mut options = json!({"page":true,"order_by":{"column":"data","key":"new","type":"integer"}});
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let writer = kernel.attach_domain("pages");
        assert!(ids(&query(&writer, &options)).is_empty());
        for key in 0..64 {
            let mut nonexistent = options.clone();
            nonexistent["order_by"]["key"] = json!(format!("absent_{key}"));
            assert!(ids(&query(&writer, &nonexistent)).is_empty());
        }
        let db = Connection::open(&path).unwrap();
        let count_orders = || db.query_row(
            "SELECT count(*) FROM kernel_storage_index_fields WHERE table_name='store_pages' AND field_column='page_order'",
            [], |row| row.get::<_, i64>(0),
        ).unwrap();
        assert_eq!(count_orders(), 0);
        let pending_orders: i64 = db.query_row(
            "SELECT count(*) FROM kernel_storage_index_fields WHERE table_name='store_pages:pending_order'",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(pending_orders, 64, "undiscovered keys have a fixed per-table budget");

        writer.storage_insert(json!({"record_id":"params","category":"work","new":7}), json!({}));
        completed(writer.drain_frames());
        assert!(ids(&query(&writer, &options)).is_empty());
        assert_eq!(count_orders(), 0, "params discovery must not register data ordering");

        insert(&writer, "data", "work", json!({"new":1}));
    }
    // The first request is sufficient: discovery on write makes it buildable.
    assert_built(&config, 6);
    assert_built(&config, 0);
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let writer = kernel.attach_domain("pages");
        let db = Connection::open(&path).unwrap();
        assert_eq!(ids(&query(&writer, &options)), ["data"]);
        options["order_by"]["direction"] = json!("desc");
        assert_eq!(ids(&query(&writer, &options)), ["data"]);
        options["category"] = json!("work");
        assert_eq!(ids(&query(&writer, &options)), ["data"]);
        options["category"] = json!("other");
        assert!(ids(&query(&writer, &options)).is_empty());
        let order_count: i64 = db.query_row(
            "SELECT count(*) FROM kernel_storage_index_fields WHERE table_name='store_pages' AND field_column='page_order'",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(order_count, 2);

        // A registration from an older implementation may predate field discovery.
        db.execute(
            "INSERT INTO kernel_storage_index_fields
             SELECT 'store_pages', field_key, field_column FROM kernel_storage_index_fields
             WHERE table_name = 'store_pages:pending_order' AND field_key LIKE '%absent_0%'",
            [],
        ).unwrap();
    }
    assert_built(&config, 1);
    assert_built(&config, 0);
    let db = Connection::open(&path).unwrap();
    let order_indexes: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE name GLOB 'idx_storage_order_*'",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(order_indexes, 2, "maintenance must skip the historical absent-field registration");
}

#[test]
fn storage_order_index_loss_warns_once_and_offline_rebuild_restores_it() {
    let (path, config) = fixture();
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let writer = kernel.attach_domain("pages");
        insert(&writer, "a", "work", json!({"rank":1}));
        insert(&writer, "b", "work", json!({"rank":2}));
        assert_eq!(all_ids(&writer, diagnostic_page()), ["b", "a"]);
    }
    assert_built(&config, 5);
    let db = Connection::open(&path).unwrap();
    let index: String = db.query_row(
        "SELECT name FROM sqlite_schema WHERE name GLOB 'idx_storage_order_*'",
        [], |row| row.get(0),
    ).unwrap();
    db.execute_batch(&format!("DROP INDEX {index}")).unwrap();
    drop(db);

    let run = || {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "storage_indexes::storage_missing_order_diagnostic_child", "--ignored", "--nocapture"])
            .env("ATELIER_TEST_MISSING_ORDER_DB", &path)
            .output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    let warning = format!("StorageQuery on store_pages is missing ordering index {index}");
    let stderr = run();
    assert_eq!(stderr.matches(&warning).count(), 1, "{stderr}");
    assert!(stderr.contains("--rebuild-storage-indexes"));
    assert_built(&config, 1);
    assert_built(&config, 0);
    assert!(!run().contains(&warning));
}

fn diagnostic_page() -> Value {
    json!({"page":true,"domain":"pages","limit":1,
        "order_by":{"column":"data","key":"rank","type":"integer","direction":"desc"}})
}

#[test]
#[ignore = "child process of storage_order_index_loss_warns_once_and_offline_rebuild_restores_it"]
fn storage_missing_order_diagnostic_child() {
    let path = std::env::var_os("ATELIER_TEST_MISSING_ORDER_DB").unwrap();
    let kernel = AtelierKernel::open_with_db(path).unwrap();
    let reader = kernel.attach_domain("reader");
    for _ in 0..3 {
        assert_eq!(all_ids(&reader, diagnostic_page()), ["b", "a"]);
    }
}

#[test]
fn storage_cursor_is_scoped_and_continues_after_restart_and_record_changes() {
    let (path, _) = fixture();
    let mut options = json!({"page":true,"limit":2,"category":"work","filter":{"keep":true,"tag":"in_params"},
        "order_by":{"column":"data","key":"rank","type":"integer","direction":"desc"}});
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let domain = kernel.attach_domain("pages");
        for (id, rank) in [("a", 5), ("b", 4), ("c", 3), ("d", 2), ("e", 1)] {
            insert(&domain, id, "work", json!({"rank":rank,"keep":true}));
        }
        let first = query(&domain, &options);
        assert_eq!(ids(&first), ["a", "b"]);
        options["cursor"] = first["next_cursor"].clone();
        insert(&domain, "new_head", "work", json!({"rank":6,"keep":true}));
        domain.storage_delete(json!({"record_id":"c"}));
        completed(domain.drain_frames());
        domain.storage_update(json!({"record_id":"a"}), json!({"rank":0}));
        completed(domain.drain_frames());
        domain.storage_update(json!({"record_id":"d"}), json!({"keep":false}));
        completed(domain.drain_frames());
    }
    options["limit"] = json!(10);
    options["filter"] = json!({"tag":"in_params","keep":true});
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let domain = kernel.attach_domain("pages");
    let last = query(&domain, &options);
    assert_eq!(ids(&last), ["e", "a"]);
    assert_eq!(last["has_more"], false);

    let mut token = options["cursor"].as_str().unwrap().to_owned();
    token.replace_range(..1, if token.starts_with('A') { "B" } else { "A" });
    for (key, value) in [
        ("cursor", json!(token)),
        ("domain", json!("other")),
        ("record_id", json!("a")),
        ("category", json!("other")),
        ("filter", json!({"keep":false})),
        ("order_by", json!({"column":"updated_at"})),
        ("limit", json!(0)),
        ("limit", json!(2001)),
        ("limit", json!(1.0)),
        ("page", json!(false)),
        ("cursor", json!("x".repeat(2 * 1024 * 1024 + 1))),
    ] {
        let mut invalid = options.clone();
        invalid[key] = value;
        domain.storage_query(invalid);
        let error = terminal(domain.drain_frames());
        assert_eq!(error.status, ContractStatus::ContractInvalid, "{key}: {error:?}");
        assert_eq!(error.data.unwrap()["error"], "invalid_storage_query");
    }
    let other = AtelierKernel::new_in_memory().unwrap();
    let other_domain = other.attach_domain("pages");
    other_domain.storage_query(options);
    assert_eq!(terminal(other_domain.drain_frames()).status, ContractStatus::ContractInvalid);
}

#[test]
fn storage_page_continuation_and_new_queries_can_run_with_writes() {
    let (path, _) = fixture();
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let writer = kernel.attach_domain("pages");
    let reader = kernel.attach_domain("reader");
    for n in 0..24 {
        insert(&writer, &format!("old{n:02}"), "work", json!({"rank": n}));
    }
    let mut options = json!({"domain":"pages","page":true,"limit":4,
        "order_by":{"column":"data","key":"rank","type":"integer","direction":"desc"}});
    let first = query(&reader, &options);
    assert_eq!(ids(&first), ["old23", "old22", "old21", "old20"]);
    let head = options.clone();
    options["cursor"] = first["next_cursor"].clone();
    let other_reader = kernel.attach_domain("other_reader");
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for n in 24..48 {
                insert(&writer, &format!("new{n:02}"), "work", json!({"rank": n}));
            }
        });
        scope.spawn(|| {
            for _ in 0..5 {
                let page = query(&other_reader, &head);
                assert_eq!(ids(&page).len(), 4);
                let items = page["items"].as_array().unwrap();
                assert!(items.windows(2).all(|pair|
                    pair[0]["data"]["rank"].as_i64().unwrap() > pair[1]["data"]["rank"].as_i64().unwrap()));
            }
        });
        assert_eq!(all_ids(&reader, options),
            (0..20).rev().map(|n| format!("old{n:02}")).collect::<Vec<_>>());
    });
    assert_eq!(ids(&query(&reader, &head)), ["new47", "new46", "new45", "new44"]);
}

#[test]
fn storage_page_budget_keeps_the_unreturned_record_at_the_next_boundary() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let domain = kernel.attach_domain("pages");
    for (id, rank, bytes) in [("a",1,1_100_000),("b",2,1_100_000),("c",3,2_200_000)] {
        insert(&domain, id, "work", json!({"rank":rank,"text":"x".repeat(bytes)}));
    }
    assert_aggregates(&domain, json!({"record_id":"c"}), "pages", 1);
    let mut options = json!({"page":true,"limit":20,"order_by":{"column":"data","key":"rank","type":"integer"}});
    for id in ["a","b"] {
        let page = query(&domain, &options);
        assert_eq!(ids(&page), [id]);
        assert!(serde_json::to_vec(&page).unwrap().len() <= 2 * 1024 * 1024);
        assert_eq!(page["has_more"], true);
        options["cursor"] = page["next_cursor"].clone();
    }
    domain.storage_query(options);
    let failed = terminal(domain.drain_frames());
    assert_eq!(failed.status, ContractStatus::ExecutionFailed);
    assert_eq!(failed.data.unwrap()["error"], "resource_exhausted");
}


fn selection_plan(db: &Connection, query: &str, bindings: &[&dyn rusqlite::ToSql]) -> Vec<String> {
    db.prepare(&format!("EXPLAIN QUERY PLAN {query}"))
        .unwrap()
        .query_map(bindings, |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn percentile(samples: &mut [f64], percent: usize) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[(samples.len() * percent).div_ceil(100) - 1]
}

#[test]
fn storage_page_scope_keeps_order_and_cursor_with_extra_index_hits() {
    check_page_scope(1_000, 0, false);
}

#[test]
fn storage_page_scope_supports_existing_without_rowid_table() {
    check_page_scope(1_000, 0, true);
}

#[test]
#[ignore = "release comparison of category, cursor and duplicate index hits"]
fn storage_page_scope_with_extra_index_hits() {
    for without_rowid in [false, true] {
        println!("without_rowid={without_rowid}");
        check_page_scope(100_000, 9, without_rowid);
    }
}

fn check_page_scope(rows: i64, samples_per_case: usize, without_rowid: bool) {
    let (path, config) = fixture();
    if without_rowid {
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE store_bench (
                    record_id TEXT PRIMARY KEY, message_id TEXT NOT NULL, category TEXT NOT NULL,
                    message_type TEXT NOT NULL, params TEXT NOT NULL, data TEXT NOT NULL,
                    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
                ) WITHOUT ROWID;",
            )
            .unwrap();
    }
    let base = json!({"page":true,"limit":20,"category":"work","filter":{"state":1},
        "order_by":{"column":"data","key":"rank","type":"integer","direction":"desc"}});
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        query(&kernel.attach_domain("bench"), &base);
    }
    let db = Connection::open(&path).unwrap();
    db.execute(
        "WITH RECURSIVE rows(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM rows WHERE i<?)
         INSERT INTO store_bench SELECT printf('%06d',i),'m','work','StorageInsert','{}',
         json_object('rank',i/8,'state',i<=500),i,i FROM rows;",
        [rows],
    )
    .unwrap();
    let mut continuation = base.clone();
    let (reference, second) = {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let client = kernel.attach_domain("bench");
        let first = query(&client, &base);
        continuation["cursor"] = first["next_cursor"].clone();
        (first, query(&client, &continuation))
    };
    for (label, change) in [
        ("base", ""),
        (
            "category",
            "INSERT INTO store_bench VALUES('100001','m','other','StorageInsert','{}',
             json_object('rank',12500,'state',1),100001,100001)",
        ),
        (
            "cursor",
            "UPDATE store_bench SET category='work' WHERE record_id='100001'",
        ),
        (
            "duplicate",
            "DELETE FROM store_bench WHERE record_id='100001';
             UPDATE store_bench SET params=json_object('state',1) WHERE record_id='000001'",
        ),
        (
            "dual",
            "UPDATE store_bench SET params=json_object('state',1) WHERE created_at<=480",
        ),
        (
            "raw1000",
            "INSERT INTO store_bench SELECT 'y'||record_id,'m','other','StorageInsert',
             '{}',data,created_at,updated_at FROM store_bench WHERE created_at<=20",
        ),
        (
            "raw1001_category",
            "UPDATE store_bench SET params=json_object('state',1) WHERE record_id='seed'",
        ),
        (
            "raw1001_duplicate",
            "UPDATE store_bench SET params=json_object('state',0) WHERE record_id='seed';
             UPDATE store_bench SET params=json_object('state',1) WHERE record_id='y000001'",
        ),
        (
            "raw1001_cursor",
            "UPDATE store_bench SET params='{}' WHERE record_id='y000001';
             INSERT INTO store_bench VALUES('100001','m','work','StorageInsert','{}',
             json_object('rank',12500,'state',1),100001,100001)",
        ),
        (
            "dense_other_category",
            "DELETE FROM store_bench WHERE record_id LIKE 'y%' OR record_id='100001';
             INSERT INTO store_bench SELECT 'x'||record_id,'m','other','StorageInsert',
             json_object('state',1),data,created_at,updated_at FROM store_bench WHERE created_at>500",
        ),
    ] {
        if label == "duplicate" {
            // Discover the second column through a normal write after backfill.
            let kernel = AtelierKernel::open_with_db(&path).unwrap();
            let writer = kernel.attach_domain("bench");
            writer.storage_insert(
                json!({"record_id":"seed","category":"other","state":0}),
                json!({}),
            );
            assert_eq!(
                terminal(writer.drain_frames()).status,
                ContractStatus::Completed
            );
        }
        db.execute_batch(change).unwrap();
        assert!(rebuild(&config).status.success());
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let client = kernel.attach_domain("bench");
        let mut options = base.clone();
        let after_anchor = matches!(label, "cursor" | "raw1001_cursor");
        if after_anchor {
            options["limit"] = json!(1);
            let anchor = query(&client, &options);
            assert_eq!(ids(&anchor), ["100001"]);
            options["cursor"] = anchor["next_cursor"].clone();
            options["limit"] = json!(20);
        }
        let page = query(&client, &options);
        assert_eq!(ids(&page)[0], "000500");
        assert_eq!(page, reference);
        if label == "base" || label == "category" {
            assert_eq!(query(&client, &continuation), second);
        }
        if samples_per_case == 0 {
            assert_aggregates(
                &client,
                json!({"category":"work","filter":{"state":1}}),
                "bench",
                if after_anchor { 501 } else { 500 },
            );
            let expected: Vec<_> = (1..=500).rev().map(|i| format!("{i:06}")).collect();
            assert_eq!(all_ids(&client, options), expected, "{label}");
            continue;
        }
        let mut samples = Vec::new();
        for _ in 0..samples_per_case {
            let start = std::time::Instant::now();
            let result = query(&client, &options);
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(result, page);
        }
        println!("scope {label} p50_ms={:.3}", percentile(&mut samples, 50));
    }
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
#[ignore = "release-mode comparison of ordered and equality index paths"]
fn storage_page_index_paths() {
    use std::time::Instant;

    let (path, config) = fixture();
    let base = json!({"page":true,"limit":20,"category":"work",
        "order_by":{"column":"data","key":"rank","type":"integer","direction":"desc"}});
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        query(&kernel.attach_domain("bench"), &base);
    }
    let db = Connection::open(&path).unwrap();
    // All values share one field index and therefore the same sqlite_stat1 average.
    db.execute_batch(
        "WITH RECURSIVE rows(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM rows WHERE i<100000)
         INSERT INTO store_bench SELECT printf('%06d',i),'m','work','StorageInsert','{}',
         json_object('rank',i/8,'state',CASE WHEN i%1000=0 THEN 1 WHEN i%10<>0 THEN 2
             WHEN i%50=10 THEN 4 WHEN i%200=20 THEN 5 ELSE 3 END),
         i,i FROM rows;",
    )
    .unwrap();
    assert!(rebuild(&config).status.success());
    let index = |pattern: &str| -> String {
        db.query_row(
            "SELECT name FROM sqlite_schema WHERE type='index' AND sql LIKE ?",
            [pattern],
            |row| row.get(0),
        )
        .unwrap()
    };
    let order = index("CREATE INDEX idx_storage_order_%");
    let equality = index("CREATE INDEX idx_storage_json_%json_extract(data,%state%");
    let rank = index("CREATE INDEX idx_storage_json_%json_extract(data,%rank%");
    let stat: String = db
        .query_row(
            "SELECT stat FROM sqlite_stat1 WHERE idx=?",
            [&equality],
            |row| row.get(0),
        )
        .unwrap();
    println!("state sqlite_stat1={stat}");
    let mut reference = Vec::new();
    // Keep the same rows, timestamps and cursor signing key across all three runs.
    for path_kind in ["ordered", "equality", "both"] {
        if path_kind != "ordered" {
            assert!(rebuild(&config).status.success());
        }
        match path_kind {
            "ordered" => db.execute_batch(&format!("DROP INDEX {equality}")).unwrap(),
            // The single-field rank index can also provide a partial sort.
            "equality" => db
                .execute_batch(&format!("DROP INDEX {order}; DROP INDEX {rank}"))
                .unwrap(),
            _ => {}
        }
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let client = kernel.attach_domain("bench");
        let mut pages = Vec::new();
        for state in [1, 5, 4, 2, 0] {
            let mut options = base.clone();
            options["filter"] = json!({"state":state});
            let matches = |i: i64| match state {
                1 => i % 1000 == 0,
                2 => i % 10 != 0,
                4 => i % 50 == 10,
                5 => i % 200 == 20,
                _ => false,
            };
            let expected: Vec<_> = (1..=100_000).rev().filter(|&i| matches(i)).collect();
            // Replay the first-page SELECT through the lookahead row.
            {
                let (hint, condition) = if path_kind == "ordered" {
                    (format!("INDEXED BY {order}"), "")
                } else {
                    (
                        format!("INDEXED BY {equality}"),
                        r#"AND json_type(data,'$."state"') IS NOT NULL
                        AND json_extract(data,'$."state"') IS ?2"#,
                    )
                };
                let sql = format!(
                    r#"SELECT record_id,message_id,category,message_type,params,data,
                    created_at,updated_at,json_extract(data,'$."rank"')
                    FROM store_bench {hint} WHERE category=?1
                    AND json_type(data,'$."rank"')='integer'
                    AND typeof(json_extract(data,'$."rank"'))='integer' {condition}
                    ORDER BY json_extract(data,'$."rank"') DESC,record_id DESC"#
                );
                let mut bindings: Vec<&dyn rusqlite::ToSql> = vec![&"work"];
                if path_kind != "ordered" {
                    bindings.push(&state);
                }
                let plan = selection_plan(&db, &sql, &bindings);
                let index = if path_kind == "ordered" {
                    &order
                } else {
                    &equality
                };
                assert!(plan.iter().any(|step| step.contains(index)), "{plan:?}");
                let mut stmt = db.prepare(&sql).unwrap();
                let mut rows = stmt.query(bindings.as_slice()).unwrap();
                let mut examined = 0;
                let mut found = 0;
                while let Some(row) = rows.next().unwrap() {
                    examined += 1;
                    if matches(row.get(6).unwrap()) {
                        found += 1;
                        if found == 21 {
                            break;
                        }
                    }
                }
                drop(rows);
                println!(
                    "{path_kind} state={state} plan={plan:?} rows_to_rust={examined} vm_steps={}",
                    stmt.get_status(rusqlite::StatementStatus::VmStep)
                );
            }
            for offset in [0, 20] {
                let page = query(&client, &options);
                let actual: Vec<i64> = ids(&page).iter().map(|id| id.parse().unwrap()).collect();
                assert_eq!(actual, expected[offset..(offset + 20).min(expected.len())]);
                assert_eq!(page["has_more"], expected.len() > offset + 20);
                let mut times = Vec::new();
                for _ in 0..9 {
                    let start = Instant::now();
                    let result = query(&client, &options);
                    times.push(start.elapsed().as_secs_f64() * 1000.0);
                    assert_eq!(result, page);
                }
                let p50 = percentile(&mut times, 50);
                println!(
                    "{path_kind} state={state} offset={offset} matches={} bytes={} p50_ms={p50:.3}",
                    expected.len(),
                    serde_json::to_vec(&page).unwrap().len()
                );
                options["cursor"] = page["next_cursor"].clone();
                pages.push(page);
                if options["cursor"].is_null() {
                    break;
                }
            }
        }
        if path_kind == "ordered" {
            reference = pages;
        } else {
            assert_eq!(pages, reference, "{path_kind} page or cursor drift");
        }
    }
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
#[ignore = "manual StorageQuery benchmark; run this test in release mode"]
fn storage_page_benchmark() {
    use std::time::Instant;
    for n in [100, 1_000, 10_000, 100_000] {
        let (path, config) = fixture();
        let index_expr = r#"json_extract(data, '$."rank"')"#;
        let predicate = format!(r#"json_type(data, '$."rank"') = 'integer' AND typeof({index_expr}) = 'integer'"#);
        let base = json!({"category":"work","page":true,"limit":20,
            "order_by":{"column":"data","key":"rank","type":"integer","direction":"desc"}});
        let live_bytes = |db: &Connection| -> i64 {
            db.query_row("SELECT (page_count-freelist_count)*page_size FROM pragma_page_count, pragma_freelist_count, pragma_page_size", [], |row| row.get(0)).unwrap()
        };
        {
            let kernel = AtelierKernel::open_with_db(&path).unwrap();
            let client = kernel.attach_domain("bench");
            query(&client, &base);
        }
        let db = Connection::open(&path).unwrap();
        db.execute(
            "WITH RECURSIVE rows(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM rows WHERE i < ?1)
             INSERT INTO store_bench SELECT printf('%06d',i),'m','work','StorageInsert','{}',
             json_object('rank', i/8, 'dense', i%10<>0, 'sparse', i%50=0),i,i FROM rows",
            [n],
        ).unwrap();
        let before = live_bytes(&db);
        let start = Instant::now();
        let output = rebuild(&config);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let maintenance_ms = start.elapsed().as_secs_f64() * 1000.0;
        let index: String = db.query_row(
            "SELECT name FROM sqlite_schema WHERE name GLOB 'idx_storage_order_*'",
            [], |row| row.get(0),
        ).unwrap();
        let index_bytes: i64 = live_bytes(&db) - before;
        let index_order = format!("{index_expr} DESC, record_id DESC");
        let indexed_sql = |condition: &str, order: &str| {
            format!("SELECT record_id, data FROM store_bench INDEXED BY {index}
                     WHERE category=? AND {predicate} {condition}
                     ORDER BY {order}")
        };
        let first = selection_plan(&db, &indexed_sql("", &index_order), &[&"work"]);
        let tied = selection_plan(&db, &indexed_sql(&format!("AND {index_expr}=? AND record_id<?"), "record_id DESC"),
            &[&"work", &1_i64, &"000013"]);
        let rest = selection_plan(&db, &indexed_sql(&format!("AND {index_expr}<?"), &index_order), &[&"work", &1_i64]);
        assert!(tied[0].contains("record_id<?") && rest[0].contains("<expr><?"), "{tied:?} {rest:?}");
        for plan in [&first, &tied, &rest] {
            assert!(plan.iter().all(|line| !line.contains("TEMP B-TREE") && line.contains(&index)), "{plan:?}");
        }
        if n == 100_000 {
            println!("EXPLAIN first: {first:?}; tied: {tied:?}; rest: {rest:?}");
        }
        println!("{n} rows: index build {maintenance_ms:.2} ms, database index/metadata growth {index_bytes} bytes");
        {
            let kernel = AtelierKernel::open_with_db(&path).unwrap();
            let client = kernel.attach_domain("bench");
            for (field, matches) in [
                ("dense", (|i: i64| i % 10 != 0) as fn(i64) -> bool),
                ("sparse", (|i: i64| i % 50 == 0) as fn(i64) -> bool),
            ] {
                let mut options = base.clone();
                options["filter"] = json!({(field):1});
                let legacy_opts = json!({"category":"work","filter":{(field):1},"limit":n});
                let mut legacy_ms = Vec::new();
                let mut expected = Vec::new();
                let mut legacy_bytes = 0;
                for _ in 0..7 {
                    let start = Instant::now();
                    let legacy = query(&client,&legacy_opts);
                    legacy_bytes = serde_json::to_vec(&legacy).unwrap().len();
                    let mut records = legacy["items"].as_array().unwrap().iter().collect::<Vec<_>>();
                    records.sort_by_key(|row| {
                        std::cmp::Reverse((row["data"]["rank"].as_i64().unwrap(), row["record_id"].as_str().unwrap()))
                    });
                    expected = records.iter().map(|row| row["record_id"].as_str().unwrap().parse::<i64>().unwrap()).collect();
                    legacy_ms.push(start.elapsed().as_secs_f64() * 1000.0);
                }
                assert_eq!(expected, (1..=n).rev().filter(|i| matches(*i)).collect::<Vec<_>>());
                let legacy50 = percentile(&mut legacy_ms,50);
                let legacy95 = percentile(&mut legacy_ms,95);
                println!("legacy,{n},{field},{legacy50:.3},{legacy95:.3},{legacy_bytes},{}",expected.len());

                let deep_offset = if expected.len() < 50 { expected.len()/2 } else {
                    (expected.len()*9/10).min(expected.len()-50)
                };
                let mut deep_opts = options.clone();
                let mut advanced = 0;
                while advanced < deep_offset {
                    deep_opts["limit"] = json!((deep_offset-advanced).min(2000));
                    let page = query(&client,&deep_opts);
                    advanced += page["count"].as_u64().unwrap() as usize;
                    deep_opts["cursor"] = page["next_cursor"].clone();
                    assert!(deep_opts["cursor"].is_string());
                }
                for (label, mut parameters, offset) in [("first", options, 0), ("deep",deep_opts,deep_offset)] {
                    for size in [20, 50] {
                        parameters["limit"] = json!(size);
                        let mut samples = Vec::new();
                        let mut bytes = 0;
                        let end = (offset + size).min(expected.len());
                        for _ in 0..20 {
                            let start = Instant::now();
                            let page = query(&client, &parameters);
                            bytes = serde_json::to_vec(&page).unwrap().len();
                            samples.push(start.elapsed().as_secs_f64() * 1000.0);
                            assert_eq!(ids(&page).into_iter().map(|id| id.parse().unwrap()).collect::<Vec<i64>>(), expected[offset..end]);
                            assert_eq!(page["has_more"], end < expected.len());
                        }
                        let first_candidate = if offset == 0 { n } else { expected[offset-1] - 1 };
                        let last_candidate = *expected.get(end).unwrap_or(&1);
                        // This span is the ordered-path reference, not a count of SQLite visits.
                        let ordered_span = (first_candidate - last_candidate + 1).max(0);
                        let precise = end - offset + usize::from(end < expected.len());
                        let p50 = percentile(&mut samples,50);
                        let p95 = percentile(&mut samples,95);
                        println!(
                            "page,{n},{field},{label},{size},{offset},{p50:.3},{p95:.3},{bytes},{ordered_span},{precise}"
                        );
                    }
                }
            }
        }
        drop(db);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
#[test]
#[ignore = "manual release-mode stress probe on an isolated multi-domain kernel"]
fn storage_unindexed_concurrency_probe() {
    use std::sync::{Barrier, mpsc};
    use std::time::{Duration, Instant};

    let (path, _) = fixture();
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let writer = kernel.attach_domain("stress");
    let long_reader = kernel.attach_domain("long_reader");
    let fast_reader = kernel.attach_domain("fast_reader");
    let unrelated = kernel.attach_domain("unrelated");
    insert(&writer, "point", "control", json!({"rank":-1}));
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "WITH RECURSIVE rows(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM rows WHERE i < 500000)
         INSERT INTO store_stress SELECT 'stress' || i,'seed','stress','StorageInsert','{}',
         json_object('rank', i, 'hit', CASE WHEN i <= 2 THEN 'rare' ELSE 'no' END,
                     'details', 'fixed payload for exact-filter decoding'),i,i FROM rows;"
    ).unwrap();
    let sql = r#"SELECT record_id, data FROM store_stress WHERE category = ?
        AND json_type(data, '$."rank"') = 'integer'
        AND typeof(json_extract(data, '$."rank"')) = 'integer'
        ORDER BY json_extract(data, '$."rank"') DESC, record_id DESC"#;
    let plan = selection_plan(&db, sql, &[&"stress"]);
    assert!(plan.iter().any(|line| line.contains("TEMP B-TREE")), "{plan:?}");
    drop(db);
    println!("500000 candidates per long request, no ordering/filter index: {plan:?}");

    let fast_query = json!({"page":true,"limit":1,"domain":"stress","record_id":"point"});
    let runtime = |client: &atelier_kernel::DomainPipeClient| {
        client.send_one(vec!["kernel.runtime".into()], "QueryRuntime", json!({}), json!({}))
    };
    let elapsed_ms = |start: Instant| start.elapsed().as_secs_f64() * 1000.0;
    let sample = |hit: &str, expected_count: usize, ordinal: usize| {
        let (begun, ready) = mpsc::channel();
        let barrier = Barrier::new(5);
        std::thread::scope(|scope| {
            let long = scope.spawn(|| {
                let start = Instant::now();
                begun.send(()).unwrap();
                let id = long_reader.storage_query(json!({
                    "page":true,"limit":20,"domain":"stress","category":"stress","filter":{"hit":hit},
                    "order_by":{"column":"data","key":"rank","type":"integer","direction":"desc"},
                }));
                (id, elapsed_ms(start))
            });
            ready.recv().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !long_reader.drain_frames().iter().any(|frame| matches!(frame,
                KernelToDomainFrame::Receipt(receipt) if receipt.status == ContractStatus::Started))
            {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            // Start the probes after the slow query has entered its SQLite work.
            std::thread::sleep(Duration::from_millis(35));
            assert!(!long.is_finished());
            let fast = scope.spawn(|| {
                barrier.wait();
                let start = Instant::now();
                assert_eq!(ids(&query(&fast_reader, &fast_query)), ["point"]);
                elapsed_ms(start)
            });
            let write = scope.spawn(|| {
                barrier.wait();
                let start = Instant::now();
                insert(&writer, &format!("write_{hit}_{ordinal}"), "control", json!({"rank": 0}));
                elapsed_ms(start)
            });
            let separate = scope.spawn(|| {
                barrier.wait();
                let start = Instant::now();
                runtime(&unrelated);
                let ms = elapsed_ms(start);
                completed(unrelated.drain_frames());
                ms
            });
            let same = scope.spawn(|| {
                barrier.wait();
                let start = Instant::now();
                (runtime(&long_reader), elapsed_ms(start))
            });
            barrier.wait();
            let (long_id, long_ms) = long.join().unwrap();
            let (same_id, same_ms) = same.join().unwrap();
            let mut terminals = long_reader.drain_frames().into_iter().filter_map(|frame| match frame {
                KernelToDomainFrame::Receipt(receipt) if receipt.status.is_terminal() => Some(receipt),
                _ => None,
            });
            let page = terminals.find(|r| r.message_id == long_id).unwrap();
            assert_eq!(page.status, ContractStatus::Completed);
            let page = page.data.unwrap();
            assert_eq!(ids(&page).len(), expected_count);
            assert_eq!(page["has_more"], false);
            assert_eq!(terminals.find(|r| r.message_id == same_id).unwrap().status, ContractStatus::Completed);
            [long_ms, fast.join().unwrap(), write.join().unwrap(), separate.join().unwrap(), same_ms]
        })
    };
    let fast_base = (0..7).map(|_| {
        let start = Instant::now();
        query(&fast_reader, &fast_query);
        elapsed_ms(start)
    }).collect::<Vec<_>>();
    println!("uncontended point page: {:?}", fast_base);
    for (hit, count) in [("rare", 2), ("none", 0)] {
        let samples = (0..7).map(|i| sample(hit, count, i)).collect::<Vec<_>>();
        for (i, operation) in ["scan", "other_domain_page", "same_table_write", "other_domain_runtime", "same_domain_runtime"].iter().enumerate() {
            let mut times = samples.iter().map(|sample| sample[i]).collect::<Vec<_>>();
            let p50 = percentile(&mut times, 50);
            let p95 = percentile(&mut times, 95);
            println!("{hit},{operation},{p50:.3},{p95:.3}");
        }
    }
}
