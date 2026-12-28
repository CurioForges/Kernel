use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::{
    AtelierKernel, ContractStatus, DeleteOutcome, DomainPipeClient, GetOutcome, KernelLedger,
    KernelToDomainFrame,
};

use super::{Outcome, PAYLOAD, Probe, Probes, Scratch, cleanup, expect};

pub(super) fn run(p: &Probes, db_dir: &Path, root: &Path) {
    let mut db_scratch = None;
    let mut object_scratch = None;
    p.check("service_fixture", db_dir, || {
        db_scratch = Some(Scratch::new(db_dir)?);
        object_scratch = Some(Scratch::new(root)?);
        Ok(())
    });
    if let (Some(db), Some(objects)) = (&db_scratch, &object_scratch) {
        let path = db.0.join("services.db");
        let mut kernel = None;
        p.check("service_open", &path, || {
            let fixture =
                AtelierKernel::open_file_components(&path, Some(objects.0.clone()), false)?;
            fixture.logger().set_console_enabled(false);
            kernel = Some(fixture);
            Ok(())
        });
        if let Some(kernel) = kernel {
            let client = kernel.attach_domain("preflight");
            let source = kernel.attach_domain("preflight_source");
            p.check("E12", &path, || storage(&client));
            p.check("E10", &path, || durable(&kernel, &source, &client, false));
            p.check("E11", &path, || durable(&kernel, &source, &client, true));
            p.check("E13", root, || objects_roundtrip(&kernel, &objects.0));
            p.check("E14", &path, || logs(&kernel));
            drop(source);
            drop(client);
            // Host shutdown can wait on SQLite or logging. Keep it inside the
            // supervised cleanup and drop it even if the observer timed out.
            if p.0
                .send(super::Event::Begin(
                    "E20",
                    path.clone(),
                    std::time::Instant::now(),
                ))
                .is_ok()
            {
                drop(kernel);
                let _ = p.0.send(super::Event::End(Outcome::PASS));
            } else {
                drop(kernel);
            }
        } else {
            p.unavailable(
                &["E10", "E11", "E12", "E13", "E14"],
                &path,
                "service_fixture_unavailable",
            );
        }
    } else {
        p.unavailable(
            &["E10", "E11", "E12", "E13", "E14"],
            db_dir,
            "scratch_directory_unavailable",
        );
    }
    for scratch in [db_scratch, object_scratch].into_iter().flatten() {
        cleanup(p, scratch);
    }
}

fn completed(client: &DomainPipeClient, id: &str) -> Result<Value, Outcome> {
    let deadline = std::time::Instant::now() + super::CHECK_LIMIT;
    while let Ok(frame) = client.recv_frame_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
        if let KernelToDomainFrame::Receipt(receipt) = frame
            && receipt.message_id == id && receipt.status.is_terminal()
        {
            if receipt.status == ContractStatus::Completed {
                return Ok(receipt.data.unwrap_or(Value::Null));
            }
            break;
        }
    }
    Err(Outcome::warning("expected_completed_receipt_missing"))
}

fn storage(client: &DomainPipeClient) -> Probe {
    let id = client.register_handlers(&[json!({
        "name": "echo", "purpose": "Verify startup services", "version": 1,
        "messages": [{
            "message_type": "Probe", "params_schema": {"type": "object"},
            "data_schema": true, "result_schema": true,
            "example": {"params": {}, "data": {}, "result": {}}
        }]
    })]);
    completed(client, &id)?;
    let id = client.storage_insert(
        json!({"record_id": "probe", "category": "test"}),
        json!({"value": 1}),
    );
    completed(client, &id)?;
    let id = client.storage_update(
        json!({"record_id": "probe", "patch": true}),
        json!({"value": 2}),
    );
    completed(client, &id)?;
    let id = client.storage_query(json!({"record_id": "probe"}));
    let result = completed(client, &id)?;
    expect(
        result["items"][0]["data"]["value"] == 2,
        "storage_update_not_visible",
    )?;
    let id = client.storage_delete(json!({"record_id": "probe"}));
    completed(client, &id)?;
    let id = client.storage_query(json!({"record_id": "probe"}));
    expect(
        completed(client, &id)?["count"] == 0,
        "storage_delete_not_visible",
    )
}

fn outbox_rows(kernel: &AtelierKernel, id: &str) -> rusqlite::Result<i64> {
    kernel.ledger().db_conn.as_ref().unwrap().lock().query_row(
        "SELECT count(*) FROM kernel_outbox WHERE delivery_id=?1",
        [id],
        |row| row.get(0),
    )
}

fn durable(
    kernel: &AtelierKernel,
    source: &DomainPipeClient,
    target: &DomainPipeClient,
    check_outbox: bool,
) -> Probe {
    use ContractStatus::{Completed, Received, Sent, Started};
    let address = "preflight.echo";
    let id = source.send_one(
        vec![address.into()],
        "Probe",
        json!({}),
        json!({"value": 1}),
    );
    if check_outbox {
        expect(outbox_rows(kernel, &id)? == 1, "durable_outbox_row_missing")?;
    }
    expect(target.drain_frames().into_iter().any(|frame| {
        matches!(frame, KernelToDomainFrame::Deliver(message) if message.message_id == id && message.data["value"] == 1)
    }), "durable_delivery_missing")?;
    if check_outbox {
        expect(
            outbox_rows(kernel, &id)? == 1,
            "outbox_removed_before_terminal",
        )?;
    }
    for status in [Received, Started, Completed, Completed] {
        target.report_receipt(
            &id,
            address,
            status,
            (status == Completed).then(|| json!({"ok": true})),
        );
    }
    let statuses: Vec<_> = source
        .drain_frames()
        .into_iter()
        .filter_map(|frame| match frame {
            KernelToDomainFrame::Receipt(receipt) if receipt.message_id == id => {
                Some(receipt.status)
            }
            _ => None,
        })
        .collect();
    expect(
        statuses == [Sent, Received, Started, Completed],
        "durable_receipt_sequence_mismatch",
    )?;
    if check_outbox {
        expect(
            outbox_rows(kernel, &id)? == 0,
            "outbox_terminal_cleanup_missing",
        )?;
    }
    // A separate read connection observes the persisted result while the original
    // owner remains alive. Opening a second KernelLedger would run recovery.
    let conn = rusqlite::Connection::open_with_flags(
        kernel
            .ledger()
            .database_path()
            .ok_or(Outcome::warning("fixture_db_path_missing"))?,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM audit WHERE message_id=?1",
        [&id],
        |row| row.get(0),
    )?;
    expect(
        count == 1
            && kernel
                .ledger()
                .get_persisted_record(&id)
                .is_some_and(|record| {
                    record.status == Completed && record.data == Some(json!({"ok": true}))
                }),
        "persisted_terminal_mismatch",
    )
}

fn objects_roundtrip(kernel: &AtelierKernel, root: &Path) -> Probe {
    let staging = root.join(".staging").join("preflight");
    fs::create_dir_all(&staging)?;
    let file = staging.join("probe.txt");
    fs::write(&file, PAYLOAD)?;
    let staged = file.canonicalize()?;
    let object = kernel
        .object_hub()
        .lock()
        .put("preflight", "/probe.txt", &staged.to_string_lossy())
        .map_err(|_| Outcome::warning("object_put_failed"))?;
    expect(!file.try_exists()?, "staging_file_remained")?;
    let ledger: &KernelLedger = kernel.ledger();
    let db_path = ledger
        .database_path()
        .ok_or(Outcome::warning("fixture_db_path_missing"))?;
    let db = std::sync::Arc::new(parking_lot::Mutex::new(rusqlite::Connection::open(
        db_path,
    )?));
    let mut reopened =
        crate::ObjectHub::with_db_and_owner(root.to_owned(), db.clone(), ledger.database_owner())?;
    expect(
        reopened.get("preflight", "/probe.txt") == GetOutcome::Found(object.clone()),
        "object_metadata_mismatch",
    )?;
    expect(
        fs::read(&object.physical_path)? == PAYLOAD,
        "object_content_mismatch",
    )?;
    expect(
        kernel.object_hub().lock().delete("preflight", "/probe.txt") == DeleteOutcome::Deleted,
        "object_delete_failed",
    )?;
    let reread =
        crate::ObjectHub::with_db_and_owner(root.to_owned(), db.clone(), ledger.database_owner())?;
    expect(
        reread.list("preflight").is_empty() && !Path::new(&object.physical_path).try_exists()?,
        "object_delete_not_persisted",
    )
}

fn logs(kernel: &AtelierKernel) -> Probe {
    kernel
        .logger()
        .info("preflight", "fixture", "verify persistent log");
    kernel.logger().flush(Duration::from_millis(500))?;
    let logs =
        kernel
            .logger()
            .query_logs(1, None, Some("preflight"), Some("fixture"), None, None)?;
    expect(
        logs.first()
            .is_some_and(|record| record.message == "verify persistent log"),
        "persisted_log_missing",
    )
}
