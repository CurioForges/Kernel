use atelier_kernel::{
    AtelierKernel, ContractStatus, DeliveryPolicy, DomainToKernelFrame, KERNEL_STORAGE_TARGET,
    KernelToDomainFrame, MSG_STORAGE_INSERT, OutboundMessage,
};
use rusqlite::{Connection, params};
use serde_json::json;
use std::{path::Path, sync::Barrier, time::Duration};

// PASSIVE is the SQLite observation used only by this isolated regression.
// An oversized WAL file alone does not indicate stuck checkpointing.
fn assert_checkpoint_drained(db: &Connection) {
    let (busy, frames, backfilled): (i64, i64, i64) = db
        .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    assert!(frames > 0, "fixture must have committed WAL frames");
    assert_eq!(busy, 0);
    assert_eq!(
        backfilled, frames,
        "idle WAL retained uncheckpointed frames: {backfilled}/{frames}"
    );
}

fn open(db: &Path) -> Connection {
    let conn = Connection::open(db).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn
}

// Issue #66: Windows SQLite VFS must not treat a canonical extended local
// drive path as UNC, which puts concurrent connections on a shared lock handle.
// Two normal readers hold overlapping snapshots of a single local DB. Each
// closes its transaction but keeps its own connection open until the checkpoint.
#[test]
fn extended_local_wal_releases_overlapping_snapshots() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("wal.db");
    std::fs::File::create(&path).unwrap();
    let path = path.canonicalize().unwrap();
    #[cfg(windows)]
    assert!(matches!(
        path.components().next(),
        Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::VerbatimDisk(_))
    ));
    let writer = open(&path);
    writer
        .execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE entries (id INTEGER PRIMARY KEY);",
        )
        .unwrap();
    let readers = [open(&path), open(&path)];
    let cycle = Barrier::new(3);
    let read_ready = Barrier::new(2);
    let rounds = 50;
    std::thread::scope(|scope| {
        let handles: Vec<_> = readers
            .into_iter()
            .map(|mut conn| {
                let cycle = &cycle;
                let read_ready = &read_ready;
                scope.spawn(move || {
                    let mut errors = Vec::new();
                    for expected in 1..=rounds {
                        cycle.wait();
                        let transaction = conn.transaction();
                        match transaction {
                            Ok(tx) => {
                                let actual =
                                    tx.query_row("SELECT count(*) FROM entries", [], |row| {
                                        row.get::<_, i64>(0)
                                    });
                                read_ready.wait();
                                if let Err(err) = tx.commit() {
                                    errors.push(err.to_string());
                                }
                                if actual.ok() != Some(expected) {
                                    errors.push(format!("unexpected snapshot in round {expected}"));
                                }
                            }
                            Err(err) => {
                                errors.push(err.to_string());
                                read_ready.wait();
                            }
                        }
                        cycle.wait();
                    }
                    // The connection must remain open at checkpoint time, so
                    // closing it cannot hide leaked VFS shared locks.
                    cycle.wait();
                    errors
                })
            })
            .collect();
        let mut write_errors = Vec::new();
        for id in 1..=rounds {
            if let Err(err) = writer.execute("INSERT INTO entries VALUES (?1)", params![id]) {
                write_errors.push(err.to_string());
            }
            cycle.wait();
            cycle.wait();
        }
        let checkpoint: rusqlite::Result<(i64, i64, i64)> =
            writer.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            });
        // Unblock and join before assertions so failure cannot strand a worker.
        cycle.wait();
        for handle in handles {
            assert!(handle.join().unwrap().is_empty(), "reader operation failed");
        }
        assert!(write_errors.is_empty(), "{write_errors:?}");
        let (busy, frames, backfilled) = checkpoint.unwrap();
        assert!(frames > 0, "fixture must have committed WAL frames");
        assert_eq!(busy, 0);
        assert_eq!(backfilled, frames, "overlapping snapshots left WAL pinned");
    });
    assert_eq!(
        writer
            .query_row("SELECT count(*) FROM entries", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        rounds
    );
    assert_eq!(
        writer
            .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
}

fn kernel_storage_checkpoint(path: &Path) {
    let kernel = AtelierKernel::open_with_db(path).unwrap();
    kernel.logger().set_console_enabled(false);
    let domain = kernel.attach_domain("wal_probe");
    domain.drain_frames();

    // Built-in StorageInsert defaults to Volatile. This regression explicitly
    // requests the supported Durable policy so there is actual persisted
    // terminal history for the concurrent Ledger reader to check.
    let insert = |params, data| {
        kernel
            .router()
            .handle_frame_for_instance(
                domain.domain_id(),
                domain.instance_id(),
                DomainToKernelFrame::Send(OutboundMessage {
                    context: serde_json::Value::Null,
                    session: None,
                    accepts_stream: false,
                    seq: domain.next_seq(),
                    targets: vec![KERNEL_STORAGE_TARGET.into()],
                    message_type: MSG_STORAGE_INSERT.into(),
                    delivery: Some(DeliveryPolicy::Durable),
                    params,
                    data,
                }),
            )
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    };
    let initial = insert(json!({"record_id":"baseline"}), json!({"value":-1}));
    assert!(crate::receipt_fixture::through_terminal(&domain, Some(&initial)).iter().any(|frame| matches!(
        frame, KernelToDomainFrame::Receipt(r)
        if r.message_id == initial && r.status == ContractStatus::Completed
    )));
    let ledger = kernel.ledger();
    let start = Barrier::new(2);
    let finish = Barrier::new(2);
    let rounds = 50;
    let (ids, receipts_ok, read_ok) = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut ok = true;
            for _ in 0..rounds {
                start.wait();
                // The other main-database connection reads existing committed
                // history while the normal storage path executes.
                ok &= ledger
                    .get_persisted_record(&initial)
                    .is_some_and(|r| r.status == ContractStatus::Completed);
                finish.wait();
            }
            ok
        });
        let mut ids = Vec::new();
        let mut ok = true;
        for i in 0..rounds {
            start.wait();
            let id = insert(
                json!({"record_id":format!("row-{i}"),"category":"wal"}),
                json!({"value":i}),
            );
            ok &= crate::receipt_fixture::through_terminal(&domain, Some(&id)).iter().any(|frame| {
                matches!(
                    frame, KernelToDomainFrame::Receipt(r)
                    if r.message_id == id && r.status == ContractStatus::Completed
                )
            });
            ids.push(id);
            finish.wait();
        }
        (ids, ok, reader.join().unwrap())
    });
    assert!(receipts_ok, "Durable storage receipts did not complete");
    assert!(read_ok, "existing durable ledger reads differed");
    for id in ids.iter().chain(std::iter::once(&initial)) {
        assert_eq!(
            ledger.get_persisted_record(id).unwrap().status,
            ContractStatus::Completed
        );
    }
    // Establish log import completion before sampling the idle checkpoint.
    kernel
        .logger()
        .info("test", "wal_checkpoint", "final diagnostic marker");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let logs = kernel
            .logger()
            .query_logs(10, None, Some("test"), Some("wal_checkpoint"), None, None)
            .unwrap();
        if logs.iter().any(|l| l.message == "final diagnostic marker") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "log import did not drain"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let db = open(path);
    let rows: i64 = db
        .query_row("SELECT count(*) FROM store_wal_probe", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, rounds + 1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM kernel_outbox", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    // Storage, Ledger and Logger still exist. An owner-path alias must not
    // open another kernel while this host owns the database.
    assert!(AtelierKernel::open_with_db(path.canonicalize().unwrap()).is_err());
    assert_checkpoint_drained(&db);
    drop(db);
    drop(domain);
    drop(kernel);
    let reopened = AtelierKernel::open_with_db(path.canonicalize().unwrap()).unwrap();
    assert_eq!(
        reopened
            .ledger()
            .get_persisted_record(&initial)
            .unwrap()
            .status,
        ContractStatus::Completed
    );
}

#[test]
fn kernel_storage_and_ledger_wal_checkpoint_while_running() {
    let temp = tempfile::tempdir().unwrap();
    kernel_storage_checkpoint(&temp.path().join("kernel.db"));
}

#[cfg(windows)]
#[test]
fn kernel_storage_checkpoint_preserves_windows_long_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let long = root
        .join("a".repeat(80))
        .join("b".repeat(80))
        .join("c".repeat(80));
    std::fs::create_dir_all(&long).unwrap();
    let path = long.join("kernel.db");
    assert!(path.as_os_str().to_string_lossy().len() > 260);
    kernel_storage_checkpoint(&path);
}
