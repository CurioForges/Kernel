use atelier_kernel::{AtelierKernel, ContractStatus, KernelToDomainFrame, StorageError};
use rusqlite::Connection;
use serde_json::json;
use std::time::{Duration, Instant};

fn sidecar(path: &std::path::Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".log-spool.sqlite");
    name.into()
}

#[test]
fn sidecar_structure_rejection_precedes_ledger_initialization() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kernel.db");
    let spool = sidecar(&path);
    let db = Connection::open(&spool).unwrap();
    db.execute_batch(
        "CREATE TABLE pending_logs(seq INTEGER PRIMARY KEY, wrong TEXT);
                      INSERT INTO pending_logs VALUES(1,'keep this row');",
    )
    .unwrap();
    assert!(matches!(
        AtelierKernel::open_with_db(&path),
        Err(StorageError::SchemaDrift { .. })
    ));
    assert_eq!(
        db.query_row("SELECT wrong FROM pending_logs", [], |row| row
            .get::<_, String>(0))
            .unwrap(),
        "keep this row"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='log_spool_metadata'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    let main = Connection::open(path).unwrap();
    assert_eq!(
        main.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='messages'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn verified_log_sidecar_startup_io_failure_leaves_business_available() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kernel.db");
    drop(AtelierKernel::open_with_db(&path).unwrap());
    let spool = Connection::open(sidecar(&path)).unwrap();
    spool.execute_batch("BEGIN IMMEDIATE;").unwrap();
    let host = AtelierKernel::open_with_db(&path)
        .expect("compatible spool contention must not prevent startup");
    assert!(host.logger().persistence_error().is_some());
    let client = host.attach_domain("log_fault_client");
    let id = client.send_one(
        vec!["kernel.storage".into()],
        "StorageInsert",
        json!({"record_id":"real_commit","category":"probe"}),
        json!({"value":18}),
    );
    assert!(client.drain_frames().into_iter().any(|frame| matches!(frame,
        KernelToDomainFrame::Receipt(receipt) if receipt.message_id == id && receipt.status == ContractStatus::Completed
    )));
    spool.execute_batch("ROLLBACK;").unwrap();
    host.logger()
        .info("TEST", "logger", "recovered after sidecar contention");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if host
            .logger()
            .query_logs(100, None, None, None, None, None)
            .is_ok_and(|logs| {
                logs.iter()
                    .any(|record| record.message == "recovered after sidecar contention")
            })
        {
            break;
        }
        assert!(Instant::now() < deadline, "Logger did not recover");
        std::thread::sleep(Duration::from_millis(20));
    }
}
