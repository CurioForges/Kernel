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

#[test]
fn verified_parent_edges_survive_parent_terminal_and_page_past_the_row_limit() {
    use atelier_kernel::{DomainToKernelFrame, LogQuery, OutboundMessage};
    use serde_json::Value;
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let worker = kernel.attach_domain("parent_worker");
    let caller = kernel.attach_domain("parent_caller");
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[fixture::handler("hold", &["Run"])]));
    let parent = caller.send_one(
        vec!["parent_worker.hold".into()],
        "Run",
        json!({}),
        json!({}),
    );
    worker.drain_frames();
    for state in [ContractStatus::Received, ContractStatus::Started] {
        worker.report_receipt(&parent, "parent_worker.hold", state, None);
    }
    let control = |event: &str, fields: Value| {
        let mut context = fields;
        context["event"] = json!(event);
        context["message_id"] = json!(parent);
        kernel.router().handle_frame_for_instance(
            worker.domain_id(),
            worker.instance_id(),
            serde_json::from_value(json!({"frame_type":"log","record":{},"context":context})).unwrap(),
        );
    };
    control("handler_enter", json!({}));
    control("period_start", json!({"period_instance":1,"name":"same"}));
    let send = |domain: &atelier_kernel::DomainPipeClient, seq, targets, period| {
        kernel
            .router()
            .handle_frame_for_instance(
                domain.domain_id(),
                domain.instance_id(),
                DomainToKernelFrame::Send(OutboundMessage {
                    context: json!({"message_id":parent,"period_instance":period}),
                    session: None,
                    accepts_stream: false,
                    seq,
                    targets,
                    message_type: "Run".into(),
                    delivery: None,
                    params: json!({}),
                    data: json!({}),
                }),
            )
            .unwrap()
    };
    let foreign = send(&caller, caller.next_seq(), vec!["missing.hold".into()], 1);
    let count = 2104;
    let submit_started = Instant::now();
    let mut children = Vec::new();
    for index in 0..count {
        let seq = worker.next_seq();
        let addresses = vec![format!("missing{index}.hold")];
        let child = send(&worker, seq, addresses.clone(), 1);
        if index == 0 {
            assert_eq!(send(&worker, seq, addresses, 1), child);
        }
        children.extend(child);
        worker.drain_frames();
    }
    let child = send(
        &worker,
        worker.next_seq(),
        vec!["parent_worker.hold".into()],
        1,
    )
    .pop()
    .unwrap();
    children.push(child.clone());
    worker.drain_frames();
    worker.report_receipt(
        &parent,
        "parent_worker.hold",
        ContractStatus::Completed,
        Some(json!({})),
    );
    control(
        "period_finish",
        json!({"period_instance":1,"status":"completed"}),
    );
    control("handler_exit", json!({"status":"completed"}));
    worker.report_receipt(
        &child,
        "parent_worker.hold",
        ContractStatus::Completed,
        Some(json!({})),
    );
    let late = send(&worker, worker.next_seq(), vec!["missing.hold".into()], 1);
    caller.drain_frames();
    let submission_time = submit_started.elapsed();

    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let page = kernel
            .logger()
            .query_logs_page(&LogQuery {
                message_id: Some(&late[0]),
                ..Default::default()
            })
            .unwrap();
        if !page.logs.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "Logger backlog did not import");
        std::thread::sleep(Duration::from_millis(10));
    }
    let query = |params| {
        let id = caller.send_one(vec!["kernel.logger".into()], "QueryLogs", params, json!({}));
        crate::receipt_fixture::through_terminal(&caller, Some(&id))
            .into_iter()
            .find_map(|f| match f {
                KernelToDomainFrame::Receipt(r)
                    if r.message_id == id && r.status == ContractStatus::Completed =>
                {
                    r.data
                }
                _ => None,
            })
            .unwrap()
    };
    let traversal_started = Instant::now();
    let mut cursor = Value::Null;
    let mut ids = Vec::new();
    loop {
        let result = query(
            json!({"message_id":parent,"relation":"children","limit":117,"relation_cursor":cursor}),
        );
        let nodes = result["nodes"].as_array().unwrap();
        for node in nodes {
            assert_eq!(node["source_message_id"], parent);
            assert_eq!(node["source_period_instance"], 1);
            assert_eq!(node["attribution"], "verified");
            ids.push(node["message_id"].as_str().unwrap().to_owned());
        }
        if result["has_more"] == false {
            break;
        }
        cursor = result["next_relation_cursor"].clone();
    }
    assert_eq!(ids, children);
    eprintln!(
        "causal children={} submit={submission_time:?} page_traversal={:?}",
        ids.len(),
        traversal_started.elapsed()
    );
    for id in foreign.into_iter().chain(late) {
        let detail = query(json!({"message_id":id}));
        assert!(detail["logs"].as_array().unwrap().iter().any(|log| {
            log["causal"]["event"] == "submission" && log["causal"]["attribution"] == "unverified"
        }));
    }
    let period = query(json!({"message_id":parent,"period_instance":1}));
    assert!(
        period["logs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|log| log["causal"]["event"] == "period_finish")
    );
}

#[test]
fn relation_displays_a_recorded_ingress_rejection_as_a_known_node() {
    use atelier_kernel::LogQuery;
    use serde_json::Value;

    let kernel = AtelierKernel::new_in_memory().unwrap();
    let client = kernel.attach_domain("rejection_test");
    let targets = vec!["unregistered.run".into()];
    let stale_seq = client.next_seq();
    let accepted = client.send_one(targets.clone(), "Durable", json!({}), json!({}));
    crate::receipt_fixture::through_terminal(&client, Some(&accepted));
    let stale = client.send_one_with_seq(stale_seq, targets, "Durable", json!({}), json!({}));
    let rejected = crate::receipt_fixture::through_terminal(&client, Some(&stale))
        .into_iter()
        .find_map(|frame| match frame {
            KernelToDomainFrame::Receipt(receipt) => Some(receipt),
            _ => None,
        })
        .unwrap();
    assert_eq!(rejected.status, ContractStatus::ContractInvalid);
    let deadline = Instant::now() + Duration::from_secs(5);
    while kernel
        .logger()
        .query_logs_page(&LogQuery {
            message_id: Some(&rejected.message_id),
            ..LogQuery::default()
        })
        .unwrap()
        .logs
        .is_empty()
    {
        assert!(Instant::now() < deadline, "rejection was not imported");
        std::thread::sleep(Duration::from_millis(10));
    }
    let query = |id: &str, relation: &str| -> Value {
        let query_id = client.send_one(
            vec!["kernel.logger".into()],
            "QueryLogs",
            json!({"message_id":id,"relation":relation}),
            json!({}),
        );
        crate::receipt_fixture::through_terminal(&client, Some(&query_id))
            .into_iter()
            .find_map(|frame| match frame {
                KernelToDomainFrame::Receipt(receipt)
                    if receipt.message_id == query_id
                        && receipt.status == ContractStatus::Completed =>
                {
                    receipt.data
                }
                _ => None,
            })
            .unwrap()
    };
    let known = query(&rejected.message_id, "subtree");
    assert_eq!(known["anchor_missing"], false);
    assert_eq!(known["evidence_incomplete"], false);
    let node = &known["nodes"][0];
    assert_eq!(node["message_id"], rejected.message_id);
    assert_eq!(node["event"], "submission_rejected");
    assert_eq!(node["status"], "contract_invalid");
    assert_eq!(node["cause"], "stale_submission");
    assert!(node["source_message_id"].is_null() && node["lifecycle"].is_null());

    for relation in ["parent", "ancestors", "children"] {
        let related = query(&rejected.message_id, relation);
        assert_eq!(related["anchor_missing"], false);
        assert_eq!(related["nodes"], json!([]));
    }
    let missing = query("not-observed", "subtree");
    assert_eq!(missing["anchor_missing"], true);
    assert_eq!(missing["nodes"][0]["missing"], true);
    assert_eq!(missing["nodes"][0]["evidence_incomplete"], true);
}
