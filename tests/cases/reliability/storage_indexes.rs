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
    domain.storage_update(json!({"record_id":"live"}), json!({"zz_reject":3}));
    completed(domain.drain_frames());
    drop(db);
    drop(domain);
    drop(kernel);
    assert_built(&config, 3);
}
