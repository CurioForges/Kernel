use super::*;
use crate::core::protocol::{ContractStatus as Status, DeliveryPolicy};
use crate::services::ledger::KernelLedger;
use serde_json::json;

fn sent(ledger: &KernelLedger) -> DeliveryRecord {
    let (logical, ids, _) = ledger.allocate_submission("sender#1", 1, 1);
    let (record, created) = ledger.record_initial_target_state(
        &ids[0],
        &logical,
        1,
        "sender",
        "worker.run",
        "Durable",
        Status::Sent,
        None,
    );
    assert!(created);
    record
}

fn hold_periodic_flush(ledger: &KernelLedger) {
    ledger.persistence.queue.pending.lock().deadline =
        Some(Instant::now() + Duration::from_secs(60));
}

#[test]
fn live_queries_see_pending_progress_and_shutdown_drains_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("receipts.db");
    let ledger = KernelLedger::open_with_db(Some(&path)).unwrap();
    let record = sent(&ledger);
    hold_periodic_flush(&ledger);
    for stage in [Status::Received, Status::Started] {
        ledger.advance_status(
            "worker",
            &record.message_id,
            "worker.run",
            stage,
            Some(json!(stage)),
        );
        let receipts = ledger.receipts_for_logical(&record.logical_id);
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].status, stage);
        assert_eq!(receipts[0].data, Some(json!(stage)));
        assert_eq!(
            ledger.receipts_for_message(&record.message_id)[0].status,
            stage
        );
        assert_eq!(
            ledger
                .receipts_for_replay(&record.logical_id, &record.message_id)
                .unwrap()[0]
                .0
                .status,
            stage
        );
    }
    assert_eq!(
        ledger
            .get_persisted_record(&record.message_id)
            .unwrap()
            .status,
        Status::Sent
    );
    drop(ledger);
    let db = Connection::open(path).unwrap();
    let (status, data): (String, String) = db
        .query_row(
            "SELECT status,data FROM messages WHERE message_id=?1",
            [&record.message_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, status_str(Status::Started));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&data).unwrap(),
        json!(Status::Started)
    );
}

#[test]
fn failed_periodic_projection_keeps_progress_and_retries_with_no_new_receipt() {
    let ledger = KernelLedger::new();
    let record = sent(&ledger);
    let db = ledger.db_conn.as_ref().unwrap();
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = attempts.clone();
    db.lock()
        .create_scalar_function(
            "projection_attempted",
            0,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            move |_| {
                counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(0)
            },
        )
        .unwrap();
    db.lock()
        .execute_batch(
            "CREATE TRIGGER fail_progress BEFORE UPDATE ON messages
         BEGIN SELECT projection_attempted(); SELECT RAISE(ROLLBACK, 'projection fixture'); END;",
        )
        .unwrap();
    ledger.advance_status(
        "worker",
        &record.message_id,
        "worker.run",
        Status::Started,
        None,
    );
    wait_until(|| attempts.load(std::sync::atomic::Ordering::Relaxed) > 0);
    assert_eq!(
        ledger.receipts_for_message(&record.message_id)[0].status,
        Status::Started
    );
    assert_eq!(
        ledger
            .get_persisted_record(&record.message_id)
            .unwrap()
            .status,
        Status::Sent
    );
    db.lock()
        .execute_batch("DROP TRIGGER fail_progress")
        .unwrap();
    wait_until(|| {
        ledger
            .get_persisted_record(&record.message_id)
            .unwrap()
            .status
            == Status::Started
    });
    ledger.advance_status(
        "worker",
        &record.message_id,
        "worker.run",
        Status::Completed,
        Some(json!({"ok": true})),
    );
    assert_eq!(ledger.persisted_count(), 1);
    assert_eq!(
        ledger
            .get_persisted_record(&record.message_id)
            .unwrap()
            .status,
        Status::Completed
    );
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !condition() {
        assert!(Instant::now() < deadline, "waiting for the receipt writer");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn grouped_statement_failure_is_isolated_but_commit_failure_rejects_the_group() {
    let ledger = KernelLedger::new();
    let mut failed_record = sent(&ledger);
    assert_eq!(failed_record.policy, DeliveryPolicy::Durable);
    failed_record.status = Status::TargetInvalid;
    let mut good_record = failed_record.clone();
    good_record.message_id = "other-rejection".into();
    let db = ledger.db_conn.as_ref().unwrap();
    db.lock()
        .execute_batch(&format!(
            "CREATE TRIGGER bad_receipt BEFORE INSERT ON audit WHEN NEW.message_id = '{}'
         BEGIN SELECT RAISE(ABORT, 'invalid receipt'); END;",
            failed_record.message_id,
        ))
        .unwrap();
    let requests = [
        Request {
            write: Write::Rejected(failed_record.clone()),
            reply: mpsc::channel().0,
        },
        Request {
            write: Write::Rejected(good_record.clone()),
            reply: mpsc::channel().0,
        },
    ];
    let results = commit_group(db, None, &requests).unwrap();
    assert!(results[0].is_err());
    assert!(results[1].is_ok());
    assert_eq!(
        ledger
            .get_persisted_record(&failed_record.message_id)
            .unwrap()
            .status,
        Status::Sent
    );
    assert_eq!(
        ledger
            .get_persisted_record(&good_record.message_id)
            .unwrap()
            .status,
        Status::TargetInvalid
    );
    db.lock().execute_batch(
        "DROP TRIGGER bad_receipt;
         PRAGMA foreign_keys=ON;
         CREATE TABLE parent (id INTEGER PRIMARY KEY);
         CREATE TABLE deferred_failure (parent INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_commit AFTER INSERT ON audit
         BEGIN INSERT INTO deferred_failure VALUES (1); END;",
    ).unwrap();
    assert!(commit_group(db, None, &requests).is_err());
    assert_eq!(ledger.persisted_count(), 2);
}
