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
    assert!(crate::receipt_fixture::through_terminal(&client, Some(&id)).into_iter().any(|frame| matches!(frame,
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

#[path = "../handler_fixture.rs"]
mod fixture;

use atelier_kernel::{DomainPipeClient, DomainToKernelFrame, OutboundMessage};
use serde_json::Value;

fn frame(
    host: &AtelierKernel,
    worker: &DomainPipeClient,
    id: &str,
    mut context: Value,
    record: Value,
) {
    context["message_id"] = json!(id);
    host.router().handle_frame_for_instance(
        worker.domain_id(),
        worker.instance_id(),
        serde_json::from_value(json!({"frame_type":"log","record":record,"context":context}))
            .unwrap(),
    );
}

fn start(
    host: &AtelierKernel,
    source: &DomainPipeClient,
    worker: &DomainPipeClient,
    context: Value,
) -> String {
    let target = format!("{}.run", worker.domain_id());
    let id = host
        .router()
        .handle_frame_for_instance(
            source.domain_id(),
            source.instance_id(),
            DomainToKernelFrame::Send(OutboundMessage {
                context,
                session: None,
                accepts_stream: false,
                seq: source.next_seq(),
                targets: vec![target.clone()],
                message_type: "Run".into(),
                delivery: None,
                params: json!({}),
                data: json!({}),
            }),
        )
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        worker
            .drain_frames()
            .iter()
            .any(|f| matches!(f,KernelToDomainFrame::Deliver(m) if m.message_id==id))
    );
    for state in [ContractStatus::Received, ContractStatus::Started] {
        worker.report_receipt(&id, &target, state, None);
    }
    frame(
        host,
        worker,
        &id,
        json!({"event":"handler_enter"}),
        json!({}),
    );
    id
}

fn finish(host: &AtelierKernel, worker: &DomainPipeClient, id: &str) {
    worker.report_receipt(
        id,
        &format!("{}.run", worker.domain_id()),
        ContractStatus::Completed,
        Some(json!({})),
    );
    frame(
        host,
        worker,
        id,
        json!({"event":"handler_exit","status":"completed"}),
        json!({}),
    );
}

fn query(caller: &DomainPipeClient, params: Value) -> Value {
    let id = caller.send_one(vec!["kernel.logger".into()], "QueryLogs", params, json!({}));
    let receipt = crate::receipt_fixture::terminal(caller, Some(&id));
    assert_eq!(receipt.status, ContractStatus::Completed, "{receipt:?}");
    receipt.data.unwrap()
}

#[test]
fn silent_chains_parent_retirement_and_late_ancestor_groups() {
    let host = AtelierKernel::new_in_memory().unwrap();
    host.logger().set_console_enabled(false);
    let caller = host.attach_domain("caller");
    let [a, b, c, d] = ["first", "second", "third", "last"].map(|name| {
        let worker = host.attach_domain(name);
        crate::receipt_fixture::registered(
            &worker,
            &worker.register_handlers(&[fixture::handler("run", &["Run"])]),
        );
        worker
    });
    let live = host.logger().subscribe();
    let chain = || {
        let first = start(&host, &caller, &a, json!({"root":true}));
        let second = start(&host, &a, &b, json!({"message_id":first}));
        let third = start(&host, &b, &c, json!({"message_id":second}));
        let last = start(&host, &c, &d, json!({"message_id":third}));
        [first, second, third, last]
    };
    let silent = chain();
    for (worker, id) in [&a, &b, &c, &d].into_iter().zip(&silent) {
        finish(&host, worker, id);
    }
    let receipts = crate::receipt_fixture::through_terminal(&caller, Some(&silent[0]));
    let stages: Vec<_> = receipts
        .into_iter()
        .filter_map(|f| match f {
            KernelToDomainFrame::Receipt(r) if r.message_id == silent[0] => Some(r.status),
            _ => None,
        })
        .collect();
    assert_eq!(
        stages,
        [
            ContractStatus::Sent,
            ContractStatus::Received,
            ContractStatus::Started,
            ContractStatus::Completed
        ]
    );
    assert!(live.try_iter().all(|r| r.causal.is_none()));
    let [first, second, third, last] = chain();
    let output = |worker, id, text| {
        frame(
            &host,
            worker,
            id,
            json!({}),
            json!({"level":"warn","message":text,"component":"test","phase":"start"}),
        )
    };
    output(&a, &first, "root");
    finish(&host, &a, &first);
    finish(&host, &c, &third);
    let original = "  原文 🧵\nline two  ";
    output(&d, &last, original);
    output(&d, &last, original);
    output(&b, &second, "late");
    finish(&host, &b, &second);
    output(&d, &last, "after");
    finish(&host, &d, &last);
    let deadline = Instant::now() + Duration::from_secs(10);
    let page = loop {
        let page = query(&caller, json!({"message_id":last}));
        if page["total"] == 3 {
            break page;
        }
        assert!(Instant::now() < deadline, "{page}");
        std::thread::sleep(Duration::from_millis(10));
    };
    for id in silent.iter().chain([&third]) {
        assert_eq!(query(&caller, json!({"message_id":id}))["total"], 0);
    }
    let root = query(&caller, json!({"message_id":first}));
    let late = query(&caller, json!({"message_id":second}));
    assert_eq!(root["total"], 1);
    assert_eq!(late["total"], 1);
    let root_group = &root["logs"][0]["causal"]["group_id"];
    let late_group = &late["logs"][0]["causal"]["group_id"];
    assert!(root_group.is_string());
    assert!(late_group.is_string());
    let logs = page["logs"].as_array().unwrap();
    for row in &logs[1..] {
        assert_eq!(row["message"], original);
        assert_eq!(row["component"], "test");
        assert_eq!(row["phase"], "start");
        assert_eq!(row["level"], "WARN");
        assert_eq!(row["causal"]["source_message_id"], third);
        assert_eq!(row["causal"]["parent_period_id"], first);
        assert_eq!(&row["causal"]["parent_group_id"], root_group);
    }
    assert_eq!(logs[0]["causal"]["parent_period_id"], second);
    assert_eq!(logs[0]["causal"]["source_message_id"], third);
    assert_eq!(&logs[0]["causal"]["parent_group_id"], late_group);
    assert_eq!(logs[1]["causal"]["group_id"], logs[2]["causal"]["group_id"]);
    assert_ne!(logs[0]["causal"]["group_id"], logs[1]["causal"]["group_id"]);
    let live_child: Vec<_> = live
        .try_iter()
        .filter_map(|record| record.causal)
        .filter(|fact| fact["message_id"] == last)
        .collect();
    let historical_child: Vec<_> = logs.iter().rev().map(|row| row["causal"].clone()).collect();
    assert_eq!(live_child, historical_child);
}

#[test]
fn rejection_keeps_its_receipt_without_creating_a_log() {
    let host = AtelierKernel::new_in_memory().unwrap();
    let client = host.attach_domain("rejection_test");
    let targets = vec!["unregistered.run".into()];
    let seq = client.next_seq();
    let accepted = client.send_one(targets.clone(), "Durable", json!({}), json!({}));
    crate::receipt_fixture::through_terminal(&client, Some(&accepted));
    let stale = client.send_one_with_seq(seq, targets, "Durable", json!({}), json!({}));
    let rejected = crate::receipt_fixture::terminal(&client, Some(&stale));
    assert_eq!(rejected.status, ContractStatus::ContractInvalid);
    assert_eq!(
        query(&client, json!({"message_id":stale}))["logs"],
        json!([])
    );
}
