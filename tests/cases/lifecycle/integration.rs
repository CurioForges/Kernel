use std::time::Duration;

use atelier_kernel::{
    AtelierKernel, ContractStatus, DomainProcessSpec, DomainStatus, KERNEL_LOGGER_TARGET,
    KERNEL_NOTIFY_TARGET, KERNEL_TELEMETRY_TARGET, KernelToDomainFrame,
    MSG_QUERY_LOGS, MSG_QUERY_PROGRESS,
    MSG_STORAGE_DELETE, MSG_STORAGE_QUERY, check_constitution,
};
use serde_json::json;

fn python_cmd() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

const PY_IPC_PREAMBLE: &str = concat!(include_str!("../../../tests/ffi/raw_frames.py"), r#"
import json, os, socket, sys, time

def fixture_handler(name, *types):
    return dict(name=name, purpose="Test process transport", version=1, messages=[
        dict(message_type=kind, params_schema=dict(type="object"), data_schema=True, result_schema=True,
             example=dict(params=dict(), data=dict(), result=dict()))
        for kind in types
    ])


def _ipc_endpoint(name, mode):
    path = os.environ[name]
    if sys.platform == "win32":
        return open(path, mode + "b")
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.connect(path)
    return sock.makefile(mode + "b")


ipc_in = _ipc_endpoint("ATELIER_IPC_IN", "r")
ipc_out = _ipc_endpoint("ATELIER_IPC_OUT", "w")
"#);

/// 跨平台连接两条端点后保持不关闭（Windows 文件 API / Unix domain socket connect）。
const PY_IPC_HOLD: &str = r#"import os, socket, sys
if sys.platform == "win32":
    r = open(os.environ["ATELIER_IPC_IN"], "rb", buffering=0)
    w = open(os.environ["ATELIER_IPC_OUT"], "wb", buffering=0)
else:
    def _o(n, m):
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.connect(os.environ[n])
        return s.makefile(m, buffering=0)
    r = _o("ATELIER_IPC_IN", "rb")
    w = _o("ATELIER_IPC_OUT", "wb")
"#;

#[test]
fn obsolete_log_structure_is_rejected_without_migration() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tmp")
        .join(format!("origin-migration-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("logs.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE hub_logs (id INTEGER PRIMARY KEY AUTOINCREMENT, ts REAL NOT NULL, level TEXT NOT NULL, layer TEXT DEFAULT '', component TEXT DEFAULT '', message TEXT NOT NULL, phase TEXT DEFAULT ''); INSERT INTO hub_logs(ts,level,layer,component,message) VALUES(1,'INFO','ENGINES','worker','legacy');").unwrap();
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    let contents = || db.query_row(
        "SELECT sql, (SELECT message FROM hub_logs WHERE id=1)
         FROM sqlite_schema WHERE name='hub_logs'", [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ).unwrap();
    let before = contents();
    for _ in 0..2 {
        assert!(matches!(AtelierKernel::open_with_db(&path), Err(atelier_kernel::StorageError::SchemaDrift { .. })));
        assert_eq!(contents(), before);
        assert_eq!(db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='messages'", [], |row| row.get::<_, i64>(0),
        ).unwrap(), 0);
    }
}

#[test]
fn slow_native_handler_does_not_hold_the_callers_ingress_or_block_fanout() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let caller = kernel.attach_domain("caller");
    let worker = kernel.attach_domain("worker");
    let target = "kernel.storage";
    let kind = "StorageObjectList";
    let registration = worker.register_handlers(&[crate::handler_fixture::handler("work", &[kind])]);
    let wait_receipt = |client: &atelier_kernel::DomainPipeClient, id: &str, status| {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let frame = client.recv_frame_timeout(deadline.saturating_duration_since(std::time::Instant::now())).unwrap();
            if matches!(frame, KernelToDomainFrame::Receipt(r) if r.message_id == id && r.status == status) {
                break;
            }
        }
    };
    wait_receipt(&worker, &registration, ContractStatus::Completed);

    std::thread::scope(|scope| {
        let guard = kernel.object_hub().lock();
        let (result, ids) = std::sync::mpsc::channel();
        let source = &caller;
        scope.spawn(move || {
            result.send(source.send(vec![target.into(), "worker.work".into()], kind, json!({}), json!({}))).unwrap();
        });
        let ids = ids.recv_timeout(Duration::from_secs(5)).expect("fan-out waited for native business execution");
        wait_receipt(&caller, &ids[0], ContractStatus::Started);
        assert_eq!(kernel.ledger().get_record(&ids[0], target).unwrap().status, ContractStatus::Started);
        let KernelToDomainFrame::Deliver(first) = worker.recv_frame_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected the ordinary fan-out delivery");
        };
        assert_eq!(first.message_id, ids[1]);

        let (result, other) = std::sync::mpsc::channel();
        scope.spawn(move || {
            result.send(source.send_one(vec!["worker.work".into()], kind, json!({}), json!({}))).unwrap();
        });
        let other = other.recv_timeout(Duration::from_secs(5)).expect("the source's next message was blocked");
        let KernelToDomainFrame::Deliver(delivered) = worker.recv_frame_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected the ordinary delivery");
        };
        assert_eq!(delivered.message_id, other);
        worker.report_receipt(&other, "worker.work", ContractStatus::Received, None);
        worker.report_receipt(&other, "worker.work", ContractStatus::Started, None);
        worker.report_receipt(&other, "worker.work", ContractStatus::Completed, Some(json!({})));
        wait_receipt(&caller, &other, ContractStatus::Completed);
        drop(guard);
        wait_receipt(&caller, &ids[0], ContractStatus::Completed);
    });
}

#[test]
fn hosted_kernel_serves_all_nine_facilities_and_rejects_domain_management() {
    use atelier_kernel::core::protocol::*;
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let generation = kernel.router().domain_instance_id("kernel").unwrap();
    let caller = kernel.attach_domain("native_fixture");
    assert!(generation < caller.instance_id());
    let registration = caller.register_handlers(&[crate::handler_fixture::handler("work", &["Work"])]);
    crate::receipt_fixture::registered(&caller, &registration);

    let call = |target: &str, kind: &str, params, expected| {
        let id = caller.send_one(vec![target.into()], kind, params, json!({}));
        let frames = crate::receipt_fixture::through_terminal(&caller, Some(&id));
        let receipts: Vec<_> = frames.iter().filter_map(|frame| match frame {
            KernelToDomainFrame::Receipt(r) if r.message_id == id => Some(r),
            _ => None,
        }).collect();
        assert_eq!(receipts.iter().map(|receipt| receipt.status).collect::<Vec<_>>(),
            [ContractStatus::Sent, ContractStatus::Received, ContractStatus::Started, expected], "{target} {kind}: {receipts:?}");
        assert!(receipts.iter().all(|receipt| receipt.target == target));
        receipts.last().unwrap().data.clone().unwrap()
    };
    let done = ContractStatus::Completed;
    let builtin = json!({"scope":"builtin", "view":"directory"});
    assert_eq!(call(KERNEL_REGISTRY_TARGET, MSG_QUERY_HANDLERS, builtin.clone(), done),
        atelier_kernel::handler_discovery::query_builtin_handlers(&builtin).unwrap());
    assert_eq!(call(KERNEL_STORAGE_TARGET, MSG_STORAGE_QUERY, json!({}), done)["count"], 0);
    assert_eq!(call(KERNEL_LOGGER_TARGET, MSG_QUERY_PROGRESS, json!({}), done)["count"], 0);
    assert_eq!(call(KERNEL_TELEMETRY_TARGET, "FixtureMetric", json!({}), done)["telemetry_type"], "FixtureMetric");
    assert_eq!(call(KERNEL_NOTIFY_TARGET, "FixtureNotice", json!({}), done)["notification_type"], "FixtureNotice");
    let runtime = call(KERNEL_RUNTIME_TARGET, MSG_QUERY_RUNTIME, json!({"domain":"kernel"}), done);
    assert_eq!(runtime["domain"]["routes"].as_array().unwrap().len(), 9);
    assert_eq!(runtime["domain"]["instance_id"], generation);
    let events = call(KERNEL_EVENTS_TARGET, MSG_SUBSCRIBE_DOMAIN_EVENTS, json!({}), done);
    assert_eq!(events["status"], "subscribed");
    assert_eq!(call(KERNEL_EVENTS_TARGET, MSG_UNSUBSCRIBE_DOMAIN_EVENTS, json!({}), done)["status"], "unsubscribed");
    assert!(call(KERNEL_OBSERVER_TARGET, MSG_QUERY_OBSERVER, json!({}), done)["events"].is_array());

    for kind in [MSG_START_DOMAIN, MSG_STOP_DOMAIN, MSG_RESTART_DOMAIN, MSG_UPDATE_DOMAIN] {
        let denied = call(KERNEL_SUPERVISOR_TARGET, kind, json!({"domain":"kernel"}), ContractStatus::ExecutionFailed);
        assert_eq!(denied["error"], "kernel_domain_managed_by_host");
    }
    assert_eq!(kernel.attach_domain("kernel").instance_id(), 0);
    assert!(!kernel.supervisor().detach_process_domain("kernel"));
    assert_eq!(kernel.router().domain_instance_id("kernel"), Some(generation));
    assert_eq!(kernel.router().domain_status("kernel"), Some(DomainStatus::Active));
}

#[test]
fn host_shutdown_drains_admitted_native_work_after_closing_admission() {
    use atelier_kernel::core::protocol::*;
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let caller = kernel.attach_domain("shutdown_fixture");
    let router = kernel.router().clone();
    let hub = kernel.object_hub().clone();
    let lock = hub.lock();
    let ids = router.handle_frame_for_instance(caller.domain_id(), caller.instance_id(), DomainToKernelFrame::Send(OutboundMessage {
        context: json!({"root":true}), session: None, accepts_stream: false, seq: caller.next_seq(),
        targets: vec![KERNEL_STORAGE_TARGET.into()], message_type: MSG_STORAGE_OBJECT_LIST.into(),
        delivery: Some(DeliveryPolicy::Durable), params: json!({}), data: json!({}),
    })).unwrap();
    loop {
        if matches!(caller.recv_frame_timeout(Duration::from_secs(5)).unwrap(), KernelToDomainFrame::Receipt(r)
            if r.message_id == ids[0] && r.status == ContractStatus::Started) {
            break;
        }
    }
    let host = std::thread::spawn(move || drop(kernel));
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let admission_closed = loop {
        if caller.send_one(vec![KERNEL_RUNTIME_TARGET.into()], MSG_QUERY_RUNTIME, json!({}), json!({})).is_empty() {
            break true;
        }
        if std::time::Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    drop(lock);
    assert!(admission_closed);
    assert_eq!(crate::receipt_fixture::terminal(&caller, Some(&ids[0])).status, ContractStatus::Completed);
    host.join().unwrap();
    assert_eq!(router.domain_status("kernel"), Some(DomainStatus::Stopped));
    assert!(router.ledger().get_persisted_record(&ids[0]).is_none(), "the infrastructure chooses its own volatile policy");
}

#[test]
fn registry_mutations_preserve_caller_order_while_runtime_queries_continue() {
    use atelier_kernel::core::protocol::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let caller = kernel.attach_domain("ordered_registry");
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let register = caller.register_handlers(&[crate::handler_fixture::handler("work", &["Work"])]);
    loop {
        if matches!(caller.recv_frame_timeout(Duration::from_secs(5)).unwrap(), KernelToDomainFrame::Receipt(r)
            if r.message_id == register && r.status == ContractStatus::Started) {
            break;
        }
    }
    let remove = caller.send_one(vec![KERNEL_REGISTRY_TARGET.into()], MSG_UNREGISTER_HANDLERS, json!({}), json!({}));
    let query = caller.send_one(vec![KERNEL_RUNTIME_TARGET.into()], MSG_QUERY_RUNTIME, json!({}), json!({}));
    let frames = crate::receipt_fixture::through_terminal(&caller, Some(&query));
    db.execute_batch("ROLLBACK").unwrap();
    assert!(frames.iter().any(|f| matches!(f, KernelToDomainFrame::Receipt(r) if r.message_id == query && r.status == ContractStatus::Completed)));
    assert!(!frames.iter().any(|f| matches!(f, KernelToDomainFrame::Receipt(r) if r.message_id == remove && r.status == ContractStatus::Started)));
    let registered = crate::receipt_fixture::terminal(&caller, Some(&register));
    let removed = crate::receipt_fixture::terminal(&caller, Some(&remove));
    assert_eq!(registered.status, ContractStatus::Completed);
    assert_eq!(removed.status, ContractStatus::Completed);
    assert_eq!(removed.data.unwrap()["unregistered_routes"], json!(["ordered_registry.work"]));
    assert!(kernel.router().active_routes().is_empty());
}

#[test]
fn blocked_storage_writer_leaves_existing_reads_and_same_source_routes_available() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("writers.db");
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let caller = kernel.attach_domain("writer");
    let reader = kernel.attach_domain("reader");
    let worker = kernel.attach_domain("worker");
    let registration = worker.register_handlers(&[crate::handler_fixture::handler(
        "work",
        &["Volatile"],
    )]);
    crate::receipt_fixture::registered(&worker, &registration);
    let seed = caller.storage_insert(json!({"record_id":"seed","permanent":true}), json!({"v":1}));
    assert_eq!(crate::receipt_fixture::terminal(&caller, Some(&seed)).status, ContractStatus::Completed);

    let external = rusqlite::Connection::open(crate::receipt_fixture::business_path(&path)).unwrap();
    external.execute_batch("BEGIN IMMEDIATE").unwrap();
    let blocked = caller.storage_insert(json!({"record_id":"blocked"}), json!({"v":2}));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let frame = caller.recv_frame_timeout(deadline.saturating_duration_since(std::time::Instant::now())).unwrap();
        if matches!(frame, KernelToDomainFrame::Receipt(r) if r.message_id == blocked && r.status == ContractStatus::Started) {
            break;
        }
    }

    let ordinary = caller.send_with_policy(vec!["worker.work".into()], "Volatile", json!({}), json!({}), atelier_client::MessagePolicy::Volatile).remove(0);
    let KernelToDomainFrame::Deliver(delivery) = worker.recv_frame_timeout(Duration::from_secs(5)).unwrap() else {
        panic!("expected the same caller's ordinary message while its write was waiting");
    };
    assert_eq!(delivery.message_id, ordinary);
    worker.report_receipt(&ordinary, "worker.work", ContractStatus::Received, None);
    worker.report_receipt(&ordinary, "worker.work", ContractStatus::Started, None);
    worker.report_receipt(&ordinary, "worker.work", ContractStatus::Completed, Some(json!({})));
    let ordinary_frames = crate::receipt_fixture::through_terminal(&caller, Some(&ordinary));
    assert!(ordinary_frames.iter().all(|frame| !matches!(frame, KernelToDomainFrame::Receipt(r)
        if r.message_id == blocked && r.status.is_terminal())));
    assert!(matches!(ordinary_frames.last(), Some(KernelToDomainFrame::Receipt(r)) if r.status == ContractStatus::Completed));

    let query = reader.storage_query(json!({"target_domain":"writer"}));
    let result = crate::receipt_fixture::terminal(&reader, Some(&query));
    external.execute_batch("ROLLBACK").unwrap();
    assert_eq!(result.status, ContractStatus::Completed);
    assert_eq!(result.data.unwrap()["count"], 1);
    assert_eq!(crate::receipt_fixture::terminal(&caller, Some(&blocked)).status, ContractStatus::Completed);
}

/// 1. Tests domain handler registration, `<domain>.<handler>` routing, and `TargetInvalid` pre-send interception.
#[test]
fn test_registration_routing_and_target_invalid_interception() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let sender = kernel.attach_domain("gateway");
    let worker = kernel.attach_domain("billing");

    // Before registration, `billing` is in `Spawning` state -> sending to `billing.charge` must return `TargetInvalid` without sending.
    let pre_msg_id = sender.send_one(
        vec!["billing.charge".to_string()],
        "ChargeOrder",
        json!({}),
        json!({"amount": 100}),
    );
    assert!(pre_msg_id.starts_with("msg_"));
    assert!(
        worker.drain_frames().is_empty(),
        "Kernel must NOT deliver messages to unregistered/spawning targets"
    );

    let sender_frames = sender.drain_frames();
    assert_eq!(sender_frames.len(), 1);
    match &sender_frames[0] {
        KernelToDomainFrame::Receipt(r) => {
            assert_eq!(r.message_id, pre_msg_id);
            assert_eq!(r.target, "billing.charge");
            assert_eq!(r.status, ContractStatus::TargetInvalid);
        }
        other => panic!("Expected TargetInvalid receipt, got {other:?}"),
    }

    // Now `billing` registers handlers `["charge", "refund"]`
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("charge", &["ProcessPayment"]), crate::handler_fixture::handler("refund", &["ProcessPayment"])]));
    assert_eq!(
        kernel.router().domain_status("billing"),
        Some(DomainStatus::Active)
    );

    // Send a multi-target message: one valid (`billing.charge`) and one non-existent (`billing.non_existent`)
    let multi_msg_ids = sender.send(
        vec![
            "billing.charge".to_string(),
            "billing.non_existent".to_string(),
        ],
        "ProcessPayment",
        json!({"currency": "CNY"}),
        json!({"order_id": "O-100"}),
    );

    // Worker should receive exactly 1 delivery (`billing.charge`)
    let worker_frames = worker.drain_frames();
    assert_eq!(worker_frames.len(), 1);
    match &worker_frames[0] {
        KernelToDomainFrame::Deliver(msg) => {
            assert_eq!(msg.message_id, multi_msg_ids[0]);
            assert_ne!(multi_msg_ids[0], multi_msg_ids[1]);
            assert_ne!(msg.logical_id, msg.message_id);
            assert_eq!(msg.source_domain, "gateway");
            assert_eq!(msg.target, "billing.charge");
        }
        other => panic!("Expected Deliver frame, got {other:?}"),
    }

    // Sender should receive `Sent` for `billing.charge` and `TargetInvalid` for `billing.non_existent`
    let receipts: Vec<_> = sender
        .drain_frames()
        .into_iter()
        .map(|f| match f {
            KernelToDomainFrame::Receipt(r) => (r.target, r.status),
            other => panic!("Expected Receipt, got {other:?}"),
        })
        .collect();

    assert!(receipts.contains(&("billing.charge".to_string(), ContractStatus::Sent)));
    assert!(receipts.contains(&(
        "billing.non_existent".to_string(),
        ContractStatus::TargetInvalid
    )));
}

/// 2. Tests the 4-stage lifecycle receipts (`Sent -> Received -> Started -> Completed`),
///    kernel-generated `message_id`, three-level idempotency, and physical pipe identity guards.
#[test]
fn test_four_stage_receipts_and_kernel_idempotency() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let order = kernel.attach_domain("order");
    let inventory = kernel.attach_domain("inventory");
    let rogue = kernel.attach_domain("rogue");

    crate::receipt_fixture::registered(&inventory, &inventory.register_handlers(&[crate::handler_fixture::handler("reserve", &["ReserveStock"])]));
    crate::receipt_fixture::registered(&rogue, &rogue.register_handlers(&[crate::handler_fixture::handler("noop", &["Probe"])]));
    let _ = inventory.drain_frames();
    let _ = rogue.drain_frames();

    // Order sends a message with explicit `seq = 42`
    let msg_id_1 = order.send_one_with_seq(
        42,
        vec!["inventory.reserve".to_string()],
        "ReserveStock",
        json!({"warehouse": "W1"}),
        json!({"sku": "SKU-9", "qty": 2}),
    );

    // Level 1 Idempotency: Resending with the same `(domain="order", seq=42)` must NOT re-deliver to `inventory`
    // and must return the exact same `message_id`!
    let msg_id_2 = order.send_one_with_seq(
        42,
        vec!["inventory.reserve".to_string()],
        "ReserveStock",
        json!({"warehouse": "W1"}),
        json!({"sku": "SKU-9", "qty": 2}),
    );
    assert_eq!(msg_id_1, msg_id_2);

    // Inventory only received 1 delivery frame despite duplicate submission
    let inv_deliveries = inventory.drain_frames();
    assert_eq!(inv_deliveries.len(), 1);
    let _ = order.drain_frames(); // clear initial Sent receipts

    // Security check: `rogue` domain tries to forge a `Completed` receipt for `inventory.reserve`
    rogue.report_receipt(
        &msg_id_1,
        "inventory.reserve",
        ContractStatus::Completed,
        Some(json!({"forged": true})),
    );
    assert!(
        order.drain_frames().is_empty(),
        "Kernel must reject forged receipts from a pipe that does not own the target domain"
    );

    // Inventory reports `Received` twice -> Kernel Level 3 Idempotency must only forward once
    inventory.report_receipt(
        &msg_id_1,
        "inventory.reserve",
        ContractStatus::Received,
        None,
    );
    inventory.report_receipt(
        &msg_id_1,
        "inventory.reserve",
        ContractStatus::Received,
        None,
    );

    // Inventory reports `Started`
    inventory.report_receipt(
        &msg_id_1,
        "inventory.reserve",
        ContractStatus::Started,
        None,
    );

    // Inventory reports `Completed` with output data, plus a late `Started` and duplicate `Completed`
    inventory.report_receipt(
        &msg_id_1,
        "inventory.reserve",
        ContractStatus::Completed,
        Some(json!({"reserved_id": "RES-777"})),
    );
    inventory.report_receipt(
        &msg_id_1,
        "inventory.reserve",
        ContractStatus::Started,
        None,
    );
    inventory.report_receipt(
        &msg_id_1,
        "inventory.reserve",
        ContractStatus::Completed,
        Some(json!({"reserved_id": "OVERWRITE-ATTEMPT"})),
    );

    let stages: Vec<(ContractStatus, Option<serde_json::Value>)> = order
        .drain_frames()
        .into_iter()
        .map(|f| match f {
            KernelToDomainFrame::Receipt(r) => (r.status, r.data),
            other => panic!("Expected Receipt, got {other:?}"),
        })
        .collect();

    assert_eq!(
        stages,
        vec![
            (ContractStatus::Received, None),
            (ContractStatus::Started, None),
            (
                ContractStatus::Completed,
                Some(json!({"reserved_id": "RES-777"}))
            ),
        ]
    );
}

/// 3. Tests "Storage as Messaging" (`StorageInsert`, `StorageQuery`, `StorageUpdate`, `StorageDelete`),
///    two-layer schema evolution invariance, and cross-domain storage isolation.
#[test]
fn test_storage_as_messaging_and_domain_isolation() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let user_domain = kernel.attach_domain("user");
    let other_domain = kernel.attach_domain("analytics");

    // 1. Insert v1 data structure into `user` domain storage via message
    user_domain.storage_insert(
        json!({"record_id": "u_1001", "category": "profile"}),
        json!({"name": "Lin", "role": "architect"}),
    );

    let insert_receipts: Vec<_> = crate::receipt_fixture::through_terminal(&user_domain, None)
        .into_iter()
        .filter_map(|f| match f {
            KernelToDomainFrame::Receipt(r) => Some(r.status),
            _ => None,
        })
        .collect();
    // Every storage message goes through all 4 stages: Sent -> Received -> Started -> Completed
    assert_eq!(
        insert_receipts,
        vec![
            ContractStatus::Sent,
            ContractStatus::Received,
            ContractStatus::Started,
            ContractStatus::Completed,
        ]
    );

    // 2. Evolve inner `data` packet structure (add nested preferences and array) without changing kernel schema
    user_domain.storage_update(
        json!({"record_id": "u_1001", "patch": true}),
        json!({
            "role": "chief_architect",
            "preferences": {"theme": "dark", "shortcuts": ["ctrl+k"]},
            "version": 2
        }),
    );
    let _ = crate::receipt_fixture::through_terminal(&user_domain, None);

    // 3. Query from `user` domain using JSON filter
    user_domain.storage_query(json!({
        "category": "profile",
        "filter": {"role": "chief_architect"}
    }));

    let query_frames = crate::receipt_fixture::through_terminal(&user_domain, None);
    let completed = query_frames
        .into_iter()
        .find_map(|f| match f {
            KernelToDomainFrame::Receipt(r)
                if r.message_type == MSG_STORAGE_QUERY && r.status == ContractStatus::Completed =>
            {
                r.data
            }
            _ => None,
        })
        .expect("Expected Completed receipt for StorageQuery");

    assert_eq!(completed["count"], 1);
    assert_eq!(completed["items"][0]["data"]["name"], "Lin");
    assert_eq!(
        completed["items"][0]["data"]["preferences"]["theme"],
        "dark"
    );

    // 4. Default query without specifying `domain` queries `analytics`'s own isolated table (`store_analytics`)
    other_domain.storage_query(json!({
        "record_id": "u_1001"
    }));
    let own_query_completed = crate::receipt_fixture::through_terminal(&other_domain, None)
        .into_iter()
        .find_map(|f| match f {
            KernelToDomainFrame::Receipt(r) if r.status == ContractStatus::Completed => r.data,
            _ => None,
        })
        .unwrap();
    assert_eq!(own_query_completed["domain"], "analytics");
    assert_eq!(own_query_completed["count"], 0);

    // 5. Cross-domain READ is allowed: `analytics` domain queries `user` domain's storage (`"domain": "user"`)
    other_domain.storage_query(json!({
        "domain": "user",
        "record_id": "u_1001"
    }));
    let cross_read_completed = crate::receipt_fixture::through_terminal(&other_domain, None)
        .into_iter()
        .find_map(|f| match f {
            KernelToDomainFrame::Receipt(r) if r.status == ContractStatus::Completed => r.data,
            _ => None,
        })
        .expect("Cross-domain StorageQuery should succeed");
    assert_eq!(cross_read_completed["domain"], "user");
    assert_eq!(cross_read_completed["count"], 1);
    assert_eq!(cross_read_completed["items"][0]["data"]["name"], "Lin");

    // 6. Cross-domain WRITE is strictly forbidden: `analytics` cannot Insert, Update, or Delete in `user` storage
    other_domain.storage_update(
        json!({"domain": "user", "record_id": "u_1001", "patch": true}),
        json!({"role": "hacked"}),
    );
    let cross_update_failed = crate::receipt_fixture::through_terminal(&other_domain, None)
        .into_iter()
        .find_map(|f| match f {
            KernelToDomainFrame::Receipt(r) if r.status == ContractStatus::ExecutionFailed => {
                r.data
            }
            _ => None,
        })
        .expect("Cross-domain StorageUpdate must be rejected with ExecutionFailed");
    assert!(
        cross_update_failed
            .to_string()
            .contains("cross-domain write forbidden")
    );

    other_domain.storage_delete(json!({"target_domain": "user", "record_id": "u_1001"}));
    let cross_delete_failed = crate::receipt_fixture::through_terminal(&other_domain, None)
        .into_iter()
        .find_map(|f| match f {
            KernelToDomainFrame::Receipt(r) if r.status == ContractStatus::ExecutionFailed => {
                r.data
            }
            _ => None,
        })
        .expect("Cross-domain StorageDelete must be rejected with ExecutionFailed");
    assert!(
        cross_delete_failed
            .to_string()
            .contains("cross-domain write forbidden")
    );

    // 7. Owner domain (`user`) can delete its own record via `StorageDelete`
    user_domain.storage_delete(json!({"record_id": "u_1001"}));
    let delete_completed = crate::receipt_fixture::through_terminal(&user_domain, None)
        .into_iter()
        .find_map(|f| match f {
            KernelToDomainFrame::Receipt(r)
                if r.message_type == MSG_STORAGE_DELETE
                    && r.status == ContractStatus::Completed =>
            {
                r.data
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(delete_completed["deleted_count"], 1);
}

/// 4. Tests real-time `KernelObserver` and OS child process `Stdio` pipe lifecycle supervision
///    (language-agnostic shell child process registering, handling a message, and crash recovery).
#[test]
fn test_os_process_stdio_supervision_and_observer() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let observer_rx = kernel.observer().subscribe();
    let caller = kernel.attach_domain("caller");

    // Spawn a real external OS process that speaks the Atelier Kernel AK02 protocol over dedicated pipes.
    // It registers handler `echo`, reads one delivered message from stdin, emits Received -> Started -> Completed, and then exits.
    let script = format!(
        r#"
{PY_IPC_PREAMBLE}
print("normal stdout noise from child process")
ipc_out.write(b"".join(_encode_frame({{"frame_type":"send","seq":1,"targets":["kernel.registry"],"message_type":"RegisterHandlers","params":{{"handlers":[fixture_handler("echo", "EchoTest")]}},"data":{{}}}})))
ipc_out.flush()
while True:
    frame = _read_frame(ipc_in)
    if frame.get("frame_type") == "deliver":
        msg_id = frame["message_id"]
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"ext_sh.echo","status":"received","data":None}})))
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"ext_sh.echo","status":"started","data":None}})))
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"ext_sh.echo","status":"completed","data":{{"echoed_by":"os_pipe_sh"}}}})))
        ipc_out.flush()
        break
"#
    );

    let pid = kernel
        .spawn_process_domain(DomainProcessSpec {
            domain_id: "ext_sh".to_string(),
            command: python_cmd().to_string(),
            args: vec!["-c".to_string(), script],
            env: Default::default(),
            ports: Vec::new(),
            auto_restart: false,
            ..Default::default()
        })
        .expect("Failed to spawn external domain process");
    assert!(pid > 0);

    // Wait briefly for `ext_sh` child process to register its `echo` handler over stdout pipe
    let mut active = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline {
        if kernel.router().domain_status("ext_sh") == Some(DomainStatus::Active) {
            active = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(active, "External child process domain should become Active");

    // Caller sends message to `ext_sh.echo`
    let msg_id = caller.send_one(
        vec!["ext_sh.echo".to_string()],
        "EchoTest",
        json!({"mode": "stdio"}),
        json!({"hello": "world"}),
    );

    // Collect all 4 stage receipts (`Sent`, `Received`, `Started`, `Completed`) from the external OS process
    let mut received_statuses = Vec::new();
    let mut completed_payload = None;
    for _ in 0..4 {
        let frame = caller
            .recv_frame_timeout(Duration::from_secs(2))
            .expect("Timed out waiting for 4-stage receipt from OS child process");
        if let KernelToDomainFrame::Receipt(r) = frame {
            assert_eq!(r.message_id, msg_id);
            received_statuses.push(r.status);
            if r.status == ContractStatus::Completed {
                completed_payload = r.data;
            }
        }
    }

    assert_eq!(
        received_statuses,
        vec![
            ContractStatus::Sent,
            ContractStatus::Received,
            ContractStatus::Started,
            ContractStatus::Completed,
        ]
    );
    assert_eq!(completed_payload, Some(json!({"echoed_by": "os_pipe_sh"})));

    // Verify `KernelObserver` captured the entire 4-stage lifecycle of `msg_id`
    let observed_for_msg = kernel.observer().events_for_message(&msg_id);
    let observed_statuses: Vec<ContractStatus> =
        observed_for_msg.iter().map(|e| e.status).collect();
    assert_eq!(
        observed_statuses,
        vec![
            ContractStatus::Sent,
            ContractStatus::Received,
            ContractStatus::Started,
            ContractStatus::Completed,
        ]
    );
    assert!(observer_rx.try_recv().is_ok());
}

#[test]
fn unregister_handlers_withdraws_the_same_routes_from_discovery_and_delivery() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let worker = kernel.attach_domain("worker");
    let caller = kernel.attach_domain("caller");
    let registration = worker.register_handlers(&[
        crate::handler_fixture::handler("first", &["Probe"]),
        crate::handler_fixture::handler("second", &["Probe"]),
    ]);
    crate::receipt_fixture::registered(&worker, &registration);
    let directory = || {
        kernel
            .router()
            .query_handlers(&json!({"domain":"worker"}))
            .unwrap()
    };
    assert_eq!(directory()["count"], 2);

    let id = worker.send_one(
        vec!["kernel.registry".into()],
        "UnregisterHandlers",
        json!({}),
        json!({}),
    );
    let removed = crate::receipt_fixture::through_terminal(&worker, Some(&id))
        .into_iter()
        .find_map(|frame| match frame {
            KernelToDomainFrame::Receipt(receipt)
                if receipt.message_id == id && receipt.status == ContractStatus::Completed =>
            {
                receipt.data
            }
            _ => None,
        })
        .unwrap();
    let mut routes = removed["unregistered_routes"].as_array().unwrap().clone();
    routes.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
    assert_eq!(routes, [json!("worker.first"), json!("worker.second")]);
    assert_eq!(directory()["count"], 0);

    for route in ["worker.first", "worker.second"] {
        let id = caller.send_one(vec![route.into()], "Probe", json!({}), json!({}));
        assert!(caller.drain_frames().into_iter().any(|frame| matches!(
            frame, KernelToDomainFrame::Receipt(receipt)
            if receipt.message_id == id && receipt.status == ContractStatus::TargetInvalid
        )));
    }
    assert!(worker.drain_frames().is_empty());
}

/// 5. Tests that a delayed fault or pipe read from a stale process generation (`instance_id`)
///    cannot revoke routes or inject frames into a newly respawned instance of the same domain.
#[test]
fn test_stale_instance_fault_does_not_revoke_new_domain_instance() {
    let kernel = AtelierKernel::new_in_memory().unwrap();

    // Instance 1 attaches and registers `worker.job_v1`
    let worker_v1 = kernel.attach_domain("worker");
    let inst_1 = kernel
        .router()
        .domain_instance_id("worker")
        .expect("Expected instance_id for worker v1");
    crate::receipt_fixture::registered(&worker_v1, &worker_v1.register_handlers(&[crate::handler_fixture::handler("job_v1", &["Probe"])]));
    assert_eq!(
        kernel.router().domain_status("worker"),
        Some(DomainStatus::Active)
    );

    // Instance 2 attaches (simulating process restart) and registers `worker.job_v2`
    let worker_v2 = kernel.attach_domain("worker");
    let inst_2 = kernel
        .router()
        .domain_instance_id("worker")
        .expect("Expected instance_id for worker v2");
    assert!(inst_2 > inst_1);
    crate::receipt_fixture::registered(&worker_v2, &worker_v2.register_handlers(&[crate::handler_fixture::handler("job_v2", &["Probe"])]));

    // Now simulate delayed reader thread exit from Instance 1 calling `mark_domain_faulted_for_instance`
    let revoked = kernel.router().mark_domain_faulted_for_instance(
        "worker",
        Some(inst_1),
        "delayed EOF from old reader thread",
    );
    assert!(
        !revoked,
        "Stale instance_id fault report must be ignored by KernelRouter"
    );
    assert_eq!(
        kernel.router().domain_status("worker"),
        Some(DomainStatus::Active),
        "New instance must remain Active"
    );
    assert_eq!(
        kernel.router().active_routes(),
        vec!["worker.job_v2".to_string()],
        "New instance routes must remain intact"
    );

    // A retired generation cannot withdraw the current generation's routes.
    assert!(kernel.router().handle_frame_for_instance(
        "worker",
        inst_1,
        serde_json::from_value(json!({"frame_type":"send","seq":99,"targets":["kernel.registry"],
            "message_type":"UnregisterHandlers","params":{},"data":{}})).unwrap(),
    ).is_none());
    let stale_msg_id = worker_v1.register_handlers(&[crate::handler_fixture::handler("zombie_handler", &["Probe"])]);
    assert!(
        stale_msg_id.is_empty(),
        "Stale DomainPipeClient frame submission must be rejected"
    );
    assert_eq!(
        kernel.router().active_routes(),
        vec!["worker.job_v2".to_string()],
        "Stale instance pipe line must not affect current instance"
    );

    // Faulting with the current `inst_2` succeeds as expected
    let revoked_current = kernel.router().mark_domain_faulted_for_instance(
        "worker",
        Some(inst_2),
        "current instance exited",
    );
    assert!(revoked_current);
    assert_eq!(
        kernel.router().domain_status("worker"),
        Some(DomainStatus::Faulted)
    );
    assert!(kernel.router().active_routes().is_empty());
}

/// 6. Tests unified multi-state logging:
///    - Structured lifecycle logs with `phase` ("start" / "finish") persisted to `hub_logs`.
///    - Ephemeral progress logs (`ephemeral: true`) tracked in-memory & fanned out via SSE, NEVER polluting `hub_logs`.
///    - `console_only: true` logs suppressed from both DB and subscribers.
///    - Raw pipe JSON frame ingestion for `frame_type: "log"`.
#[test]
fn test_unified_multi_state_logging_and_hub_logs_persistence() {
    let tmp_dir = std::env::temp_dir().join(format!("atelier_log_test_{}", std::process::id()));
    let db_path = tmp_dir.join("kernel.db");
    let kernel = AtelierKernel::open_with_db(&db_path).unwrap();

    let rx = kernel.logger().subscribe();

    // 1. Log structured lifecycle events with `phase`
    kernel.logger().phase(
        "INFO",
        "ENGINES",
        "model_runner",
        "start",
        "Initializing neural weights",
    );
    kernel.logger().phase(
        "INFO",
        "ENGINES",
        "model_runner",
        "finish",
        "Weights loaded successfully",
    );

    // 2. Log high-frequency heartbeat with `console_only = true`
    kernel.logger().reinject(atelier_kernel::LogRecord {
        causal: None,
        source_domain: None,
        id: None,
        ts: atelier_kernel::core::protocol::now_secs_f64(),
        level: "DEBUG".to_string(),
        layer: "ENGINES".to_string(),
        component: "heartbeat".to_string(),
        message: "tick-heartbeat".to_string(),
        phase: String::new(),
        console_only: true,
        ephemeral: false,
        key: None,
        frac: None,
        waiting: false,
        done: false,
        state: None,
        source_instance: None,
        lifecycle: None,
    });

    // 3. Log ephemeral progress: downloading weights
    kernel.logger().progress(
        "ENGINES",
        "downloader",
        "Downloading model chunk 1/2",
        Some("dl_model_weights".to_string()),
        Some(0.50),
        false,
        false,
    );

    // Verify in-memory active progress map
    let active_prog = kernel.logger().active_progress();
    assert_eq!(active_prog.len(), 1);
    assert_eq!(active_prog[0].key.as_deref(), Some("dl_model_weights"));
    assert_eq!(active_prog[0].frac, Some(0.50));

    // Finish the progress
    kernel.logger().progress(
        "ENGINES",
        "downloader",
        "Download complete",
        Some("dl_model_weights".to_string()),
        Some(1.00),
        false,
        true, // done
    );

    // After done=true, active_progress clears the key
    assert!(kernel.logger().active_progress().is_empty());

    // 4. Test ingestion of structured log frame from child domain pipe
    let domain_pipe = kernel.attach_domain("order");
    kernel.router().handle_frame_for_instance(
        "order",
        domain_pipe.instance_id(),
        serde_json::from_value(json!({"frame_type":"log","record":{"source_domain":"spoofed","level":"INFO",
            "layer":"DOMAIN","component":"order","message":"Order #1001 processed","phase":"finish"}})).unwrap(),
    );

    // Drain real-time subscriber messages
    let mut received_records = Vec::new();
    while let Ok(rec) = rx.try_recv() {
        received_records.push(rec);
    }

    // Subscriber should have received:
    // - 2 phase logs ("start", "finish")
    // - 2 progress logs (0.50, 1.00 done)
    // - 1 pipe log ("Order #1001 processed")
    // NOTE: console_only heartbeat was NOT sent to subscribers!
    assert_eq!(received_records.len(), 5);
    assert_eq!(
        received_records
            .iter()
            .find(|r| r.message == "Order #1001 processed")
            .unwrap()
            .source_domain
            .as_deref(),
        Some("order")
    );
    assert!(
        !received_records
            .iter()
            .any(|r| r.message == "tick-heartbeat")
    );

    // 5. Query persisted `hub_logs`
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let stored_logs = loop {
        let page = kernel.logger().query_logs(100, None, None, None, None, None).unwrap();
        if page.iter().any(|record| record.message == "Order #1001 processed") {
            break page;
        }
        assert!(std::time::Instant::now() < deadline, "log import did not reach the final record");
        std::thread::sleep(Duration::from_millis(10));
    };

    // Verify hub_logs contains only true historical logs, NOT ephemeral progress and NOT console_only!
    assert!(
        !stored_logs
            .iter()
            .any(|l| l.message.contains("Downloading"))
    );
    assert!(!stored_logs.iter().any(|l| l.message == "tick-heartbeat"));

    let start_log = stored_logs
        .iter()
        .find(|l| l.message == "Initializing neural weights")
        .expect("start log persisted");
    assert_eq!(start_log.phase, "start");
    assert_eq!(start_log.source_domain.as_deref(), Some("kernel"));
    assert_eq!(start_log.layer, "ENGINES");

    let finish_log = stored_logs
        .iter()
        .find(|l| l.message == "Weights loaded successfully")
        .expect("finish log persisted");
    assert_eq!(finish_log.phase, "finish");

    let pipe_log = stored_logs
        .iter()
        .find(|l| l.message == "Order #1001 processed")
        .expect("pipe log persisted");
    assert_eq!(pipe_log.component, "order");
    assert_eq!(pipe_log.phase, "finish");
    assert_eq!(pipe_log.source_domain.as_deref(), Some("order"));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

/// 8. Tests that when an external OS process domain exits unexpectedly, the Kernel Supervisor
///    automatically restarts it, assigns a new instance_id, and restores registered routes.
#[test]
fn test_domain_auto_restart_on_unexpected_exit() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let caller = kernel.attach_domain("test_client");

    // Python script that registers `ping`, handles messages, and crashes if told to
    let script = format!(
        r#"
{PY_IPC_PREAMBLE}
ipc_out.write(b"".join(_encode_frame({{"frame_type":"send","seq":1,"targets":["kernel.registry"],"message_type":"RegisterHandlers","params":{{"handlers":[fixture_handler("ping", "PingTest", "CrashTest", "PingTest2")]}},"data":{{}}}})))
ipc_out.flush()
while True:
    frame = _read_frame(ipc_in)
    if frame.get("frame_type") == "deliver":
        msg_id = frame["message_id"]
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"resilient_sh.ping","status":"received","data":None}})))
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"resilient_sh.ping","status":"started","data":None}})))
        if frame.get("data", {{}}).get("crash") == True:
            ipc_out.flush()
            sys.exit(99)
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"resilient_sh.ping","status":"completed","data":{{"reply":"pong"}}}})))
        ipc_out.flush()
"#
    );

    let pid1 = kernel
        .spawn_process_domain(DomainProcessSpec {
            domain_id: "resilient_sh".to_string(),
            command: python_cmd().to_string(),
            args: vec!["-c".to_string(), script],
            env: Default::default(),
            ports: Vec::new(),
            windows_job: true,
            auto_restart: true,
            max_restarts: Some(5),
            restart_delay_ms: 60,
        })
        .expect("Spawn resilient_sh");
    assert!(pid1 > 0);

    // 1. Wait for resilient_sh to become Active
    let mut active = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline {
        if kernel.router().domain_status("resilient_sh") == Some(DomainStatus::Active) {
            active = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(active, "resilient_sh should become Active");

    let inst1 = kernel.router().domain_instance_id("resilient_sh").unwrap();

    // 2. Normal ping check
    let msg1 = caller.send_one(
        vec!["resilient_sh.ping".to_string()],
        "PingTest",
        json!({}),
        json!({"crash": false}),
    );
    let mut completed1 = false;
    let deadline1 = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline1 {
        if let Ok(KernelToDomainFrame::Receipt(r)) =
            caller.recv_frame_timeout(Duration::from_millis(100))
        {
            if r.message_id == msg1 && r.status == ContractStatus::Completed {
                completed1 = true;
                break;
            }
        }
    }
    assert!(completed1, "Initial ping should complete");

    // 3. Send crash message to trigger unexpected exit
    let _msg_crash = caller.send_one(
        vec!["resilient_sh.ping".to_string()],
        "CrashTest",
        json!({}),
        json!({"crash": true}),
    );

    // Drain receipts from crash
    std::thread::sleep(Duration::from_millis(150));
    let _ = caller.drain_frames();

    // 4. Wait for Supervisor to auto-restart resilient_sh
    let mut restarted = false;
    let mut inst2 = inst1;
    let deadline_restart = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline_restart {
        if kernel.router().domain_status("resilient_sh") == Some(DomainStatus::Active) {
            if let Some(id) = kernel.router().domain_instance_id("resilient_sh") {
                if id > inst1 {
                    restarted = true;
                    inst2 = id;
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        restarted,
        "Domain should be automatically restarted and become Active again"
    );
    assert!(
        inst2 > inst1,
        "Restarted instance must have higher generation instance_id"
    );
    assert!(kernel.supervisor().restart_count("resilient_sh") >= 1);

    // 5. Send message to the new instance and verify it handles it cleanly
    let _ = caller.drain_frames();
    let msg2 = caller.send_one(
        vec!["resilient_sh.ping".to_string()],
        "PingTest2",
        json!({}),
        json!({"crash": false}),
    );
    let mut completed2 = false;
    let deadline2 = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline2 {
        if let Ok(KernelToDomainFrame::Receipt(r)) =
            caller.recv_frame_timeout(Duration::from_millis(100))
        {
            if r.message_id == msg2 && r.status == ContractStatus::Completed {
                completed2 = true;
                break;
            }
        }
    }
    assert!(
        completed2,
        "Ping after auto-restart must complete successfully"
    );

    // Clean stop
    assert!(kernel.supervisor().stop_process_domain("resilient_sh"));
}

/// 9. Tests that explicit `stop_process_domain` does NOT trigger an automatic restart.
#[test]
fn test_explicit_stop_does_not_auto_restart() {
    let kernel = AtelierKernel::new_in_memory().unwrap();

    let script = format!(
        r#"
{PY_IPC_PREAMBLE}
ipc_out.write(b"".join(_encode_frame({{"frame_type":"send","seq":1,"targets":["kernel.registry"],"message_type":"RegisterHandlers","params":{{"handlers":[fixture_handler("ping", "PingTest", "CrashTest", "PingTest2")]}},"data":{{}}}})))
ipc_out.flush()
while _read_frame(ipc_in):
    pass
"#
    );

    kernel
        .spawn_process_domain(DomainProcessSpec {
            domain_id: "stop_test".to_string(),
            command: python_cmd().to_string(),
            args: vec!["-c".to_string(), script],
            env: Default::default(),
            ports: Vec::new(),
            windows_job: true,
            auto_restart: true,
            max_restarts: Some(5),
            restart_delay_ms: 50,
        })
        .expect("Spawn stop_test");

    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline {
        if kernel.router().domain_status("stop_test") == Some(DomainStatus::Active) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(
        kernel.router().domain_status("stop_test"),
        Some(DomainStatus::Active)
    );

    // Explicit stop
    assert!(kernel.supervisor().stop_process_domain("stop_test"));
    assert!(kernel.supervisor().is_stopped("stop_test"));

    // Wait longer than restart_delay_ms
    std::thread::sleep(Duration::from_millis(150));

    // Must remain stopped / faulted, NOT auto-restarted
    assert_ne!(
        kernel.router().domain_status("stop_test"),
        Some(DomainStatus::Active)
    );
    assert!(kernel.router().active_routes().is_empty());
}

/// 10. Tests that automatic restart gives up when exceeding `max_restarts`.
#[test]
fn test_auto_restart_respects_max_restarts_limit() {
    let kernel = AtelierKernel::new_in_memory().unwrap();

    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tmp")
        .join(format!("restart-limit-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let starts = dir.join("starts.txt");
    // Deliberately slower than the former 200ms test budget; count actual starts,
    // not merely a scheduler counter (which includes the denied final attempt).
    kernel.spawn_process_domain(DomainProcessSpec {
        domain_id: "doomed_domain".to_string(),
        command: python_cmd().to_string(),
        args: vec!["-c".into(),
            format!("{PY_IPC_HOLD}\nf=open(sys.argv[1],'a'); f.write('start\\n'); f.close(); time.sleep(0.12); sys.exit(1)"),
            starts.to_string_lossy().into_owned()],
        env: Default::default(),
        ports: Vec::new(),
        windows_job: true,
        auto_restart: true,
        max_restarts: Some(2),
        restart_delay_ms: 30,
    }).expect("Spawn doomed_domain");

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while kernel.supervisor().restart_count("doomed_domain") < 3
        || kernel.router().domain_status("doomed_domain") != Some(DomainStatus::Faulted)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "restart exhaustion timed out: count={}, status={:?}, starts={:?}",
            kernel.supervisor().restart_count("doomed_domain"),
            kernel.router().domain_status("doomed_domain"),
            std::fs::read_to_string(&starts)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        std::fs::read_to_string(&starts).unwrap().lines().count(),
        3,
        "must launch the initial process plus exactly two replacements"
    );
    let final_instance = kernel.router().domain_instance_id("doomed_domain");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(kernel.supervisor().restart_count("doomed_domain"), 3);
    assert_eq!(
        kernel.router().domain_instance_id("doomed_domain"),
        final_instance
    );
    assert_eq!(
        kernel.router().domain_status("doomed_domain"),
        Some(DomainStatus::Faulted)
    );
    assert_eq!(std::fs::read_to_string(&starts).unwrap().lines().count(), 3);
}

/// 11. Tests the three built-in delivery persistence message types:
/// `Durable` (SQLite + memory), `Volatile` (memory only), and `Ephemeral` (in-flight memory only, evicted on completion).
#[test]
fn test_delivery_persistence_message_types_durable_volatile_ephemeral() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tmp")
        .join(format!("ledger-policy-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("kernel.db");

    let durable_id;
    let volatile_id;
    let ephemeral_id;

    {
        let kernel = AtelierKernel::open_with_db(&db_path).unwrap();
        let sender = kernel.attach_domain("sender");
        let worker = kernel.attach_domain("worker");
        crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable", "Volatile", "Ephemeral"])]));

        // 1. Durable message: persisted in SQLite `kernel_ledger` and retained in memory
        durable_id = sender.send_one(
            vec!["worker.run".to_string()],
            "Durable",
            json!({}),
            json!({"job": "durable-1"}),
        );
        assert_eq!(
            kernel
                .ledger()
                .get_persisted_record(&durable_id)
                .unwrap()
                .status,
            ContractStatus::Sent
        );
        worker.report_receipt(&durable_id, "worker.run", ContractStatus::Received, None);
        worker.report_receipt(&durable_id, "worker.run", ContractStatus::Started, None);
        worker.report_receipt(
            &durable_id,
            "worker.run",
            ContractStatus::Completed,
            Some(json!({"ok": "durable"})),
        );
        assert_eq!(
            kernel
                .ledger()
                .get_record(&durable_id, "worker.run")
                .unwrap()
                .status,
            ContractStatus::Completed
        );
        assert_eq!(
            kernel
                .ledger()
                .get_persisted_record(&durable_id)
                .unwrap()
                .status,
            ContractStatus::Completed
        );

        // 2. Volatile message: retained in memory, NEVER written to SQLite `kernel_ledger`
        volatile_id = sender.send_with_policy(
            vec!["worker.run".to_string()],
            "Volatile",
            json!({}),
            json!({"job": "volatile-1"}), atelier_client::MessagePolicy::Volatile).remove(0);
        assert!(kernel.ledger().get_persisted_record(&volatile_id).is_none());
        worker.report_receipt(&volatile_id, "worker.run", ContractStatus::Received, None);
        worker.report_receipt(&volatile_id, "worker.run", ContractStatus::Started, None);
        worker.report_receipt(
            &volatile_id,
            "worker.run",
            ContractStatus::Completed,
            Some(json!({"ok": "volatile"})),
        );
        assert!(
            kernel
                .ledger()
                .get_record(&volatile_id, "worker.run")
                .is_none(),
            "Volatile terminal rows are evicted from memory"
        );
        assert!(kernel.ledger().get_persisted_record(&volatile_id).is_none());

        // Internal ephemeral operations retain their independent nonpersistent policy.
        ephemeral_id = sender.send_one(
            vec!["kernel.runtime".into()], "QueryRuntime", json!({}), json!({}),
        );
        let receipt = crate::receipt_fixture::terminal(&sender, Some(&ephemeral_id));
        assert_eq!(receipt.policy, atelier_kernel::DeliveryPolicy::Ephemeral);
        assert_eq!(receipt.status, ContractStatus::Completed);
        assert!(kernel.ledger().get_record(&ephemeral_id, "kernel.runtime").is_none());
        assert!(kernel.ledger().get_persisted_record(&ephemeral_id).is_none());
        assert_eq!(kernel.ledger().persisted_count(), 1);
    }

    // Reopen kernel with the same SQLite database file: Durable 终态跨重启保留于 audit（宪法 C3:54）。
    let reopened = AtelierKernel::open_with_db(&db_path).unwrap();
    assert_eq!(reopened.ledger().persisted_count(), 1);
    assert_eq!(
        reopened
            .ledger()
            .get_record(&durable_id, "worker.run")
            .unwrap()
            .status,
        ContractStatus::Completed,
        "durable terminal result survives restart in audit"
    );
    assert!(
        reopened
            .ledger()
            .get_record(&volatile_id, "worker.run")
            .is_none()
    );
    assert!(
        reopened
            .ledger()
            .get_record(&ephemeral_id, "kernel.runtime")
            .is_none()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 12. Concurrency Stress Test:
/// Multi-threaded senders and workers concurrently dispatching `Durable`, `Volatile`, `Ephemeral`,
/// fan-out, and `kernel.storage` CRUD messages against a file-backed SQLite kernel.
#[test]
fn test_concurrent_multidomain_stress() {
    use std::sync::{Arc, Barrier};

    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tmp")
        .join(format!("stress-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("stress.db");

    let kernel = Arc::new(AtelierKernel::open_with_db(&db_path).unwrap());
    kernel.logger().set_console_enabled(false);

    let num_workers = 4usize;
    let num_senders = 8usize;
    let msgs_per_sender = 60usize; // 480 outbound submissions (20 Durable, 20 Volatile, 20 Ephemeral per sender)

    // Prepare every participant before any business thread starts. The watchdog
    // bounds time without progress; it is not a throughput requirement.
    let no_progress_timeout = Duration::from_secs(15);
    let mut workers = Vec::new();
    for w_idx in 0..num_workers {
        let w_name = format!("worker_{w_idx}");
        let client = kernel.attach_domain(&w_name);
        crate::receipt_fixture::registered(&client, &client.register_handlers(&[crate::handler_fixture::handler("process", &["Durable", "Volatile", "Ephemeral"])]));

        workers.push((w_name, client));
    }

    let mut senders = Vec::new();
    for s_idx in 0..num_senders {
        let s_name = format!("sender_{s_idx}");
        let client = kernel.attach_domain(&s_name);
        crate::receipt_fixture::registered(
            &client,
            &client.register_handlers(&[crate::handler_fixture::handler("noop", &["Probe"])]),
        );
        senders.push((s_idx, s_name, client));
    }

    // All participants enter the same start barrier after registration.
    let barrier = Arc::new(Barrier::new(num_workers + num_senders));
    let mut worker_handles = Vec::new();
    for (w_name, client) in workers {
        let expected_deliveries = (num_senders * msgs_per_sender * 2 / 3) / num_workers;
        let probe = Arc::clone(&kernel);
        let start = Arc::clone(&barrier);
        worker_handles.push(std::thread::spawn(move || {
            start.wait();
            let mut handled = 0usize;
            let mut deadline = std::time::Instant::now() + no_progress_timeout;
            while handled < expected_deliveries && std::time::Instant::now() < deadline {
                if let Ok(KernelToDomainFrame::Deliver(msg)) = client.recv_frame_timeout(
                    deadline.saturating_duration_since(std::time::Instant::now()),
                ) {
                        client.report_receipt(
                            &msg.message_id,
                            &msg.target,
                            ContractStatus::Received,
                            None,
                        );
                        client.report_receipt(
                            &msg.message_id,
                            &msg.target,
                            ContractStatus::Started,
                            None,
                        );
                        client.report_receipt(
                            &msg.message_id,
                            &msg.target,
                            ContractStatus::Completed,
                            Some(json!({"worker": w_name, "seq": handled})),
                        );
                    handled += 1;
                    deadline = std::time::Instant::now() + no_progress_timeout;
                }
            }
            if handled != expected_deliveries {
                let history = probe.observer().snapshot();
                let events: Vec<_> = history
                    .iter()
                    .filter(|e| e.target == format!("{w_name}.process"))
                    .collect();
                let done: std::collections::HashSet<_> = events
                    .iter()
                    .filter(|e| e.status.is_terminal())
                    .map(|e| &e.message_id)
                    .collect();
                eprintln!(
                    "worker timeout: sent={} pending={:?}",
                    events
                        .iter()
                        .filter(|e| e.status == ContractStatus::Sent)
                        .count(),
                    events
                        .iter()
                        .filter(|e| !done.contains(&e.message_id))
                        .collect::<Vec<_>>()
                );
                eprintln!(
                    "failure events: {:?}",
                    history
                        .iter()
                        .filter(|e| e.status == ContractStatus::ExecutionFailed
                            || e.status == ContractStatus::TargetInvalid)
                        .collect::<Vec<_>>()
                );
            }
            assert_eq!(
                handled, expected_deliveries,
                "Worker {w_name} did not receive all expected deliveries"
            );
        }));
    }

    let mut sender_handles = Vec::new();

    for (s_idx, s_name, client) in senders {
        let b = Arc::clone(&barrier);
        sender_handles.push(std::thread::spawn(move || {
            let mut durable_ids = Vec::new();
            let mut volatile_ids = Vec::new();
            let mut ephemeral_ids = Vec::new();

            b.wait();

            for i in 0..msgs_per_sender {
                let target_worker = (s_idx + i) % num_workers;
                let target = if i % 3 == 2 { "kernel.runtime".to_owned() } else { format!("worker_{target_worker}.process") };
                let msg_type = match i % 3 {
                    0 => "Durable",
                    1 => "Volatile",
                    _ => "QueryRuntime",
                };
                let policy = if i % 3 == 1 { atelier_client::MessagePolicy::Volatile } else { atelier_client::MessagePolicy::Durable };
                let params = if i % 3 == 2 { json!({}) } else { json!({"sender": s_idx, "idx": i}) };
                let data = if i % 3 == 2 { json!({}) } else { json!({"payload": i}) };
                let mid = client.send_with_policy(vec![target.clone()], msg_type, params, data, policy).remove(0);
                match i % 3 {
                    0 => durable_ids.push((mid, target)),
                    1 => volatile_ids.push((mid, target)),
                    _ => ephemeral_ids.push((mid, target)),
                }

                // Interleave concurrent domain storage writes every 10 messages
                if i % 10 == 0 {
                    let _ = client.storage_insert(
                        json!({"record_id": format!("rec_{s_idx}_{i}"), "category": "stress_cat", "upsert": true}),
                        json!({"v": i}),
                    );
                }
            }

            // Wait until all 4-stage `Completed` receipts arrive at this sender
            let mut completed_count = 0usize;
            let mut failed = Vec::new();
            // Expect `msgs_per_sender` worker completions + `msgs_per_sender / 10` storage completions
            let expected_completed = msgs_per_sender + (msgs_per_sender / 10);
            let mut deadline = std::time::Instant::now() + no_progress_timeout;
            while completed_count < expected_completed && std::time::Instant::now() < deadline {
                let frames = client.drain_frames();
                if frames.is_empty() {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
                for frame in frames {
                    if let KernelToDomainFrame::Receipt(r) = frame {
                        if r.status == ContractStatus::Completed {
                            completed_count += 1;
                            deadline = std::time::Instant::now() + no_progress_timeout;
                        } else if r.status.is_terminal() {
                            failed.push(r);
                        }
                    }
                }
            }
            assert_eq!(
                completed_count, expected_completed,
                "Sender {s_name} did not receive all Completed receipts: {failed:?}"
            );

            (durable_ids, volatile_ids, ephemeral_ids)
        }));
    }

    for wh in worker_handles {
        wh.join().expect("Worker thread panicked");
    }

    let mut all_durable = Vec::new();
    let mut all_volatile = Vec::new();
    let mut all_ephemeral = Vec::new();
    for sh in sender_handles {
        let (d, v, e) = sh.join().expect("Sender thread panicked");
        all_durable.extend(d);
        all_volatile.extend(v);
        all_ephemeral.extend(e);
    }

    let expected_per_tier = (num_senders * msgs_per_sender) / 3;
    assert_eq!(all_durable.len(), expected_per_tier);
    assert_eq!(all_volatile.len(), expected_per_tier);
    assert_eq!(all_ephemeral.len(), expected_per_tier);

    // Verify SQLite `kernel_ledger` has ONLY the `Durable` messages and all are `Completed`
    assert_eq!(kernel.ledger().persisted_count(), expected_per_tier);
    for (mid, target) in &all_durable {
        let mem_rec = kernel.ledger().get_record(mid, target).unwrap();
        let db_rec = kernel.ledger().get_persisted_record(mid).unwrap();
        assert_eq!(mem_rec.status, ContractStatus::Completed);
        assert_eq!(db_rec.status, ContractStatus::Completed);
    }

    // Verify `Volatile` messages are tracked in memory only while in-flight, then evicted on terminal
    for (mid, target) in &all_volatile {
        assert!(
            kernel.ledger().get_record(mid, target).is_none(),
            "Volatile terminal rows are evicted from memory"
        );
        assert!(kernel.ledger().get_persisted_record(mid).is_none());
    }

    // Verify `Ephemeral` messages were evicted from memory upon terminal status and never in SQLite
    for (mid, target) in &all_ephemeral {
        assert!(kernel.ledger().get_record(mid, target).is_none());
        assert!(kernel.ledger().get_persisted_record(mid).is_none());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// 13. Single-Domain Blocking / Head-of-Line Isolation Test:
/// Verifies that when one OS process domain hangs and stops reading its `stdin` pipe
/// (even when flooded with >512KB of messages exceeding the OS pipe buffer),
/// the Kernel Router and other healthy domains continue routing and completing messages without blocking.
#[test]
fn test_machine_constitution_checker_m1_to_m7() {
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));

    // 1. Repository domain sources must pass the static checks
    let repo_report = check_constitution(repo_root.join("domains"));
    assert!(
        repo_report.is_ok(),
        "Expected 0 constitutional violations in repo, got: {:?}",
        repo_report.violations
    );
    assert!(repo_report.checked_files >= 4);

    // 2. Test M1, M4, M5, M6, M7 violations on synthetic broken variant
    let dir = repo_root
        .join("tmp")
        .join(format!("constitution-test-{}", uuid::Uuid::new_v4()));
    let domains_dir = dir.join("domains");
    std::fs::create_dir_all(&domains_dir).unwrap();

    // M6 violation: unknown field in the process specification
    let unknown_field_cfg = dir.join("unknown_field.json");
    std::fs::write(
        &unknown_field_cfg,
        r#"{"domain_id":"order","command":"python3","unknown_option":123}"#,
    )
    .unwrap();
    let rep_m6 = check_constitution(&unknown_field_cfg);
    assert!(!rep_m6.is_ok());
    assert!(rep_m6.violations.iter().any(|v| v.rule == "M6"));

    // M1 violation: invalid domain_id with hyphen
    let bad_id_cfg = dir.join("bad_id.json");
    std::fs::write(
        &bad_id_cfg,
        r#"{"domain_id":"bad-domain","command":"python3","args":[]}"#,
    )
    .unwrap();
    let rep_m1 = check_constitution(&bad_id_cfg);
    assert!(!rep_m1.is_ok());
    assert!(rep_m1.violations.iter().any(|v| v.rule == "M1"));

    // M4 & M5 violations in Python and JS domain files
    // Note: print() and console.log() are allowed (stdout is isolated from dedicated IPC pipes),
    // while direct manipulation of ATELIER_IPC_READ_FD / ATELIER_IPC_WRITE_FD is an M5 violation.
    let bad_py = domains_dir.join("bad_domain.py");
    std::fs::write(
        &bad_py,
        r#"
from ..other_domain import internal_helper
import sqlite3
import os

def handler(msg):
    print("normal stdout print is safe with dedicated dual anonymous pipes")
    raw_fd = os.environ.get("ATELIER_IPC_WRITE_FD")
"#,
    )
    .unwrap();

    let bad_js = domains_dir.join("bad_domain.js");
    std::fs::write(
        &bad_js,
        r#"
const secret = require('../other_domain/private');
const sqlite3 = require('sqlite3');
console.log("normal stdout console.log is safe");
const rawFd = process.env.ATELIER_IPC_READ_FD;
"#,
    )
    .unwrap();

    let rep_code = check_constitution(&domains_dir);
    assert!(!rep_code.is_ok());
    let rules: Vec<&str> = rep_code
        .violations
        .iter()
        .map(|v| v.rule.as_str())
        .collect();
    assert_eq!(rules.iter().filter(|&&r| r == "M4").count(), 4);
    assert_eq!(rules.iter().filter(|&&r| r == "M5").count(), 2);

    // M7 violation: drifted SQLite table schema
    let drifted_db = dir.join("drifted.db");
    {
        let conn = rusqlite::Connection::open(&drifted_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE store_order (record_id TEXT PRIMARY KEY, wrong_column TEXT);",
        )
        .unwrap();
    }
    let valid_py = domains_dir.join("valid_order.py");
    std::fs::remove_file(&bad_py).unwrap();
    std::fs::remove_file(&bad_js).unwrap();
    std::fs::write(
        &valid_py,
        "from atelier_sdk import AtelierDomain\ndomain = AtelierDomain()\n",
    )
    .unwrap();

    let rep_m7 = atelier_kernel::check_constitution_with_db(&domains_dir, Some(&drifted_db));
    assert!(!rep_m7.is_ok());
    assert!(rep_m7.violations.iter().any(|v| v.rule == "M7"));

    // M7 行级：历史坏行由 --check 负责（启动路径不再遍历全部历史）。
    let rows_db = dir.join("corrupt_rows.db");
    {
        let conn = rusqlite::Connection::open(&rows_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE audit(id INTEGER PRIMARY KEY AUTOINCREMENT,message_id TEXT NOT NULL,\
             logical_id TEXT NOT NULL,seq INTEGER NOT NULL,source_domain TEXT NOT NULL,\
             target TEXT NOT NULL,message_type TEXT NOT NULL,policy TEXT NOT NULL,\
             status TEXT NOT NULL,data TEXT,created_at INTEGER NOT NULL);\
             INSERT INTO audit(message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at) \
             VALUES('bad','bad',1,'d','w.run','Run','durable','NOT_A_STATUS',NULL,0);",
        )
        .unwrap();
    }
    let rep_rows = atelier_kernel::check_constitution_with_db(&domains_dir, Some(&rows_db));
    assert!(!rep_rows.is_ok(), "corrupt audit row must fail --check");
    assert!(
        rep_rows
            .violations
            .iter()
            .any(|v| v.rule == "M7" && v.location.ends_with("::rows")),
        "corrupt audit row must be reported by --check: {:?}",
        rep_rows.violations
    );
    // 同一个库若行是完好的，--check 不应因为遍历历史而报 M7 行级违规。
    {
        let conn = rusqlite::Connection::open(&rows_db).unwrap();
        conn.execute("UPDATE audit SET status='completed' WHERE message_id='bad'", [])
            .unwrap();
    }
    let rep_rows_ok = atelier_kernel::check_constitution_with_db(&domains_dir, Some(&rows_db));
    assert!(
        !rep_rows_ok
            .violations
            .iter()
            .any(|v| v.location.ends_with("::rows")),
        "clean rows must not be flagged: {:?}",
        rep_rows_ok.violations
    );

    // Verify that multi-level nested package intra-domain relative imports are NOT falsely flagged as M4 violations!
    let nested_domain = domains_dir.join("reel_audio");
    let nested_services = nested_domain.join("services");
    let nested_sub = nested_services.join("sub");
    std::fs::create_dir_all(&nested_sub).unwrap();

    let stem_py = nested_sub.join("stem.py");
    std::fs::write(
        &stem_py,
        r#"
# This is a comment: from ..other_domain import leak
"""
Docstring mentioning from ..other_domain import leak
"""
# Valid intra-domain relative imports within reel_audio:
from .. import helpers
from ...utils import calc
from .local import sibling
"#,
    )
    .unwrap();

    let rep_nested = check_constitution(&nested_domain);
    assert!(
        rep_nested.is_ok(),
        "Expected intra-domain relative imports to pass cleanly, but got violations: {:?}",
        rep_nested.violations
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 15. Query Available Handlers & Automatic Comment Description Extraction Test:
/// Python and Node publish explicitly declared purposes and schemas through the registry.
#[test]
fn test_query_available_handlers_and_declared_contracts() {
    use atelier_kernel::{KERNEL_REGISTRY_TARGET, MSG_QUERY_HANDLERS};

    let kernel = AtelierKernel::new_in_memory().unwrap();

    let startup_started = std::time::Instant::now();

    let mut order = DomainProcessSpec::new(
        "order",
        python_cmd(),
        vec![std::path::absolute("./domains/order_domain.py").unwrap().display().to_string()],
    );
    // This tests registration, not recovery. A failed generation must be visible as
    // a failure instead of being silently replaced by automatic restart.
    order.auto_restart = false;
    kernel
        .spawn_process_domain(order)
        .expect("Failed to spawn Python order domain");

    let mut inventory = DomainProcessSpec::new(
        "inventory",
        "node",
        vec![std::path::absolute("./domains/inventory_domain.js").unwrap().display().to_string()],
    );
    inventory.auto_restart = false;
    kernel
        .spawn_process_domain(inventory)
        .expect("Failed to spawn Node.js inventory domain");

    // Registration readiness is a state transition, not a performance SLA.
    // Keep waiting for a live spawning domain; fail only on a terminal startup
    // outcome and report the elapsed time independently of the assertions.
    loop {
        let mut both_active = true;
        for domain in ["order", "inventory"] {
            match kernel.router().domain_status(domain) {
                Some(DomainStatus::Active) => {}
                Some(DomainStatus::Spawning) => both_active = false,
                status => panic!(
                    "{domain} failed to become Active: {status:?} (elapsed {:?})",
                    startup_started.elapsed()
                ),
            }
        }
        if both_active {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    println!(
        "Python and Node domain registration readiness: {:?}",
        startup_started.elapsed()
    );
    assert_eq!(
        kernel.router().domain_status("order"),
        Some(DomainStatus::Active)
    );
    assert_eq!(
        kernel.router().domain_status("inventory"),
        Some(DomainStatus::Active)
    );

    // 1. Check direct KernelRouter API for Python & Node.js handler descriptions
    assert_eq!(
        kernel
            .router()
            .handler_description("order.create")
            .as_deref(),
        Some("接收销售订单示例并确认受理")
    );
    assert_eq!(
        kernel.router().handler_description("order.echo").as_deref(),
        Some("返回路由标识以验证连通性")
    );
    assert_eq!(
        kernel
            .router()
            .handler_description("inventory.deduct")
            .as_deref(),
        Some("确认示例库存扣减请求")
    );
    assert_eq!(
        kernel
            .router()
            .handler_description("inventory.restock")
            .as_deref(),
        Some("确认示例补货请求")
    );
    assert_eq!(
        kernel
            .router()
            .handler_description("inventory.stock_info")
            .as_deref(),
        Some("确认示例库存查询请求")
    );

    // 2. Query available handlers and descriptions from another domain via `kernel.registry` (`QueryHandlers`)
    let caller = kernel.attach_domain("orchestrator");
    let query_all_ids = caller.send(
        vec![KERNEL_REGISTRY_TARGET.to_string()],
        MSG_QUERY_HANDLERS,
        json!({}),
        json!({}),
    );
    let frames = crate::receipt_fixture::through_terminal(&caller, Some(&query_all_ids[0]));
    let completed = frames
        .into_iter()
        .filter_map(|f| match f {
            KernelToDomainFrame::Receipt(r)
                if r.message_id == query_all_ids[0] && r.status == ContractStatus::Completed =>
            {
                r.data
            }
            _ => None,
        })
        .next()
        .expect("Expected Completed receipt for QueryHandlers");

    let routes = completed["routes"].as_array().unwrap();
    assert!(routes.contains(&json!("order.create")));
    assert!(routes.contains(&json!("inventory.deduct")));

    // 3. Query single target description via `params.target`
    let query_one_ids = caller.send(
        vec![KERNEL_REGISTRY_TARGET.to_string()],
        MSG_QUERY_HANDLERS,
        json!({ "target": "inventory.deduct" }),
        json!({}),
    );
    let one_frames = crate::receipt_fixture::through_terminal(&caller, Some(&query_one_ids[0]));
    let one_completed = one_frames
        .into_iter()
        .filter_map(|f| match f {
            KernelToDomainFrame::Receipt(r)
                if r.message_id == query_one_ids[0] && r.status == ContractStatus::Completed =>
            {
                r.data
            }
            _ => None,
        })
        .next()
        .expect("Expected Completed receipt for single-target QueryHandlers");

    assert_eq!(one_completed["count"], json!(1));
    let contract = &one_completed["handlers"][0]["contract"];
    assert_eq!(contract["version"], 1);
    assert_eq!(contract["messages"][0]["message_type"], "DeductStock");
    assert_eq!(contract["messages"][0]["data_schema"]["required"], json!(["sku", "qty"]));
    assert_eq!(
        one_completed["description"],
        json!("确认示例库存扣减请求")
    );

    kernel.supervisor().stop_process_domain("order");
    kernel.supervisor().stop_process_domain("inventory");
}

/// Tests logging, progress, telemetry, and notification processing over standard IPC.
#[test]
fn test_kernel_built_in_processors_logger_telemetry_notify() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    kernel.logger().set_console_enabled(false);

    let client = kernel.attach_domain("worker_domain");

    // 1. Emit some logs and active progress
    kernel
        .logger()
        .info("CORE", "system", "Kernel initial startup completed");
    kernel
        .logger()
        .warning("ORDER", "order_svc", "Order rate approaching soft limit");

    use atelier_kernel::LogRecord;
    kernel.logger().reinject(LogRecord {
        ephemeral: true,
        key: Some("batch_export_99".to_string()),
        frac: Some(0.42),
        message: "Processing export chunk 4/10".to_string(),
        ..Default::default()
    });

    // 2. Query logs via IPC message targeting `kernel.logger` (`QueryLogs`)
    let mut logs = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let log_msg_ids = client.send(
            vec![KERNEL_LOGGER_TARGET.to_string()],
            MSG_QUERY_LOGS,
            json!({ "limit": 20 }),
            json!({}),
        );
        let frames = crate::receipt_fixture::through_terminal(&client, Some(&log_msg_ids[0]));
        let completed_log = frames.into_iter().find_map(|f| match f {
            KernelToDomainFrame::Receipt(r)
                if r.message_id == log_msg_ids[0] && r.status == ContractStatus::Completed =>
            {
                r.data
            }
            _ => None,
        });

        if let Some(data) = completed_log {
            if let Some(arr) = data["logs"].as_array() {
                if arr
                    .iter()
                    .any(|l| l["message"].as_str() == Some("Kernel initial startup completed"))
                {
                    logs = arr.clone();
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    assert!(!logs.is_empty(), "Should return recorded logs");
    assert!(
        logs.iter()
            .any(|l| l["message"].as_str() == Some("Kernel initial startup completed")),
        "Should find the startup log entry"
    );

    // 3. Query active progress via IPC message targeting `kernel.logger` (`QueryProgress`)
    let mut progress_list = Vec::new();
    let prog_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < prog_deadline {
        let prog_msg_ids = client.send(
            vec![KERNEL_LOGGER_TARGET.to_string()],
            MSG_QUERY_PROGRESS,
            json!({}),
            json!({}),
        );
        let prog_frames = crate::receipt_fixture::through_terminal(&client, Some(&prog_msg_ids[0]));
        let completed_prog = prog_frames.into_iter().find_map(|f| match f {
            KernelToDomainFrame::Receipt(r)
                if r.message_id == prog_msg_ids[0] && r.status == ContractStatus::Completed =>
            {
                r.data
            }
            _ => None,
        });

        if let Some(data) = completed_prog {
            if let Some(arr) = data["progress"].as_array() {
                if arr
                    .iter()
                    .any(|p| p["key"].as_str() == Some("batch_export_99"))
                {
                    progress_list = arr.clone();
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    assert!(
        progress_list
            .iter()
            .any(|p| p["key"].as_str() == Some("batch_export_99")),
        "Active progress key should be present in QueryProgress response"
    );

    // 4. Test telemetry ingestion via `kernel.telemetry`
    let telem_msg_ids = client.send(
        vec![KERNEL_TELEMETRY_TARGET.to_string()],
        "StockTelemetry",
        json!({ "warehouse": "WH-01" }),
        json!({ "sku": "ATELIER-01", "stock": 120 }),
    );
    let telem_frames = crate::receipt_fixture::through_terminal(&client, Some(&telem_msg_ids[0]));
    let telem_receipts: Vec<ContractStatus> = telem_frames
        .into_iter()
        .filter_map(|f| match f {
            KernelToDomainFrame::Receipt(r) if r.message_id == telem_msg_ids[0] => Some(r.status),
            _ => None,
        })
        .collect();
    assert_eq!(
        telem_receipts,
        vec![
            ContractStatus::Sent,
            ContractStatus::Received,
            ContractStatus::Started,
            ContractStatus::Completed,
        ],
        "kernel.telemetry must emit full 4-stage lifecycle"
    );

    // 5. Test system notification ingestion via `kernel.notify`
    let notify_msg_ids = client.send(
        vec![KERNEL_NOTIFY_TARGET.to_string()],
        "PushAlert",
        json!({ "severity": "warning" }),
        json!({ "text": "Storage threshold exceeded 90%" }),
    );
    let notify_frames = crate::receipt_fixture::through_terminal(&client, Some(&notify_msg_ids[0]));
    let notify_receipts: Vec<ContractStatus> = notify_frames
        .into_iter()
        .filter_map(|f| match f {
            KernelToDomainFrame::Receipt(r) if r.message_id == notify_msg_ids[0] => Some(r.status),
            _ => None,
        })
        .collect();
    assert_eq!(
        notify_receipts,
        vec![
            ContractStatus::Sent,
            ContractStatus::Received,
            ContractStatus::Started,
            ContractStatus::Completed,
        ],
        "kernel.notify must emit full 4-stage lifecycle"
    );
}

/// 17. Tests kernel native event subscriptions (`kernel.logger`, `kernel.telemetry`, `kernel.notify`),
/// real-time log stream filtering, telemetry and alert broadcast, auto-cleanup on domain fault,
/// and verifies `available_handlers` strictly excludes kernel processors.
#[test]
fn test_kernel_processor_event_subscriptions_and_auto_cleanup() {
    use atelier_kernel::{
        MSG_SUBSCRIBE_LOGS, MSG_SUBSCRIBE_NOTIFY, MSG_SUBSCRIBE_TELEMETRY, MSG_SYSTEM_LOG_EVENT,
        MSG_SYSTEM_NOTIFY_EVENT, MSG_SYSTEM_TELEMETRY_EVENT,
    };

    let kernel = AtelierKernel::new_in_memory().unwrap();
    kernel.logger().set_console_enabled(false);

    let sub_client = kernel.attach_domain("subscriber_domain");

    // 1. Initial subscription counts must be 0
    assert_eq!(kernel.router().log_subscribers_count(), 0);
    assert_eq!(kernel.router().telemetry_subscribers_count(), 0);
    assert_eq!(kernel.router().notify_subscribers_count(), 0);

    // 2. Subscribe to logs with level filter: WARNING
    let sub_log_ids = sub_client.send(
        vec![KERNEL_LOGGER_TARGET.to_string()],
        MSG_SUBSCRIBE_LOGS,
        json!({ "level": "WARNING" }),
        json!({}),
    );
    let sub_log_receipts = crate::receipt_fixture::through_terminal(&sub_client, Some(&sub_log_ids[0]));
    assert!(
        sub_log_receipts.into_iter().any(|f| match f {
            KernelToDomainFrame::Receipt(r) =>
                r.message_id == sub_log_ids[0] && r.status == ContractStatus::Completed,
            _ => false,
        }),
        "SubscribeLogs must complete successfully"
    );
    assert_eq!(kernel.router().log_subscribers_count(), 1);

    // 3. Emit logs: DEBUG, INFO (should be filtered out), WARNING, ERROR (should be received)
    kernel.logger().debug("CORE", "sys", "This is debug text");
    kernel.logger().info("CORE", "sys", "This is info text");
    kernel
        .logger()
        .warning("ORDER", "order_svc", "Low stock warning");
    kernel
        .logger()
        .error("PAYMENT", "pay_svc", "Payment gateway timeout");

    // Poll up to 600ms for log event frames
    let start_wait = std::time::Instant::now();
    let mut received_logs = Vec::new();
    while start_wait.elapsed() < Duration::from_millis(600) {
        let frames = sub_client.drain_frames();
        for f in frames {
            if let KernelToDomainFrame::Deliver(m) = f {
                if m.target == KERNEL_LOGGER_TARGET && m.message_type == MSG_SYSTEM_LOG_EVENT {
                    received_logs.push(m);
                }
            }
        }
        if received_logs.len() >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(
        received_logs.len(),
        2,
        "Must receive exactly 2 logs matching level >= WARNING"
    );
    let messages: Vec<&str> = received_logs
        .iter()
        .filter_map(|m| m.data.get("message").and_then(|v| v.as_str()))
        .collect();
    assert!(messages.contains(&"Low stock warning"));
    assert!(messages.contains(&"Payment gateway timeout"));

    // 4. Subscribe to Telemetry
    let _ = sub_client.send(
        vec![KERNEL_TELEMETRY_TARGET.to_string()],
        MSG_SUBSCRIBE_TELEMETRY,
        json!({}),
        json!({}),
    );
    assert_eq!(crate::receipt_fixture::terminal(&sub_client, None).status, ContractStatus::Completed);
    assert_eq!(kernel.router().telemetry_subscribers_count(), 1);

    // 5. Another domain emits telemetry
    let emitter_client = kernel.attach_domain("sensor_domain");
    let _ = emitter_client.send(
        vec![KERNEL_TELEMETRY_TARGET.to_string()],
        "MetricTick",
        json!({ "sensor_id": "temp_01" }),
        json!({ "value": 24.5 }),
    );
    let _ = emitter_client.drain_frames();

    // Check subscriber received telemetry event
    let start_telem = std::time::Instant::now();
    let mut received_telem = Vec::new();
    while start_telem.elapsed() < Duration::from_millis(600) {
        let frames = sub_client.drain_frames();
        for f in frames {
            if let KernelToDomainFrame::Deliver(m) = f {
                if m.target == KERNEL_TELEMETRY_TARGET
                    && m.message_type == MSG_SYSTEM_TELEMETRY_EVENT
                {
                    received_telem.push(m);
                }
            }
        }
        if !received_telem.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        received_telem.len(),
        1,
        "Subscriber must receive the emitted telemetry event"
    );
    assert_eq!(received_telem[0].source_domain, "sensor_domain");
    assert_eq!(
        received_telem[0].data.get("value").and_then(|v| v.as_f64()),
        Some(24.5)
    );

    // 6. Subscribe to Notify
    let _ = sub_client.send(
        vec![KERNEL_NOTIFY_TARGET.to_string()],
        MSG_SUBSCRIBE_NOTIFY,
        json!({}),
        json!({}),
    );
    assert_eq!(crate::receipt_fixture::terminal(&sub_client, None).status, ContractStatus::Completed);
    assert_eq!(kernel.router().notify_subscribers_count(), 1);

    // Emitter emits alert
    let _ = emitter_client.send(
        vec![KERNEL_NOTIFY_TARGET.to_string()],
        "SystemAlert",
        json!({ "severity": "error" }),
        json!({ "message": "High disk pressure" }),
    );
    let _ = emitter_client.drain_frames();

    // Check subscriber received notify event
    let start_notify = std::time::Instant::now();
    let mut received_notify = Vec::new();
    while start_notify.elapsed() < Duration::from_millis(600) {
        let frames = sub_client.drain_frames();
        for f in frames {
            if let KernelToDomainFrame::Deliver(m) = f {
                if m.target == KERNEL_NOTIFY_TARGET && m.message_type == MSG_SYSTEM_NOTIFY_EVENT {
                    received_notify.push(m);
                }
            }
        }
        if !received_notify.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        received_notify.len(),
        1,
        "Subscriber must receive the notify alert"
    );
    assert_eq!(
        received_notify[0]
            .data
            .get("severity")
            .and_then(|v| v.as_str()),
        Some("error")
    );
    assert_eq!(
        received_notify[0]
            .data
            .get("message")
            .and_then(|v| v.as_str()),
        Some("High disk pressure")
    );

    // 7. Auto-cleanup on domain fault / termination
    kernel
        .router()
        .mark_domain_faulted("subscriber_domain", "process terminated");
    assert_eq!(
        kernel.router().log_subscribers_count(),
        0,
        "Log subscriptions must be wiped when domain faults"
    );
    assert_eq!(
        kernel.router().telemetry_subscribers_count(),
        0,
        "Telemetry subscriptions must be wiped when domain faults"
    );
    assert_eq!(
        kernel.router().notify_subscribers_count(),
        0,
        "Notify subscriptions must be wiped when domain faults"
    );

    // 8. Constitutional guarantee: available_handlers strictly excludes all kernel.* processors
    let all_handlers = kernel.router().available_handlers(None, None, None, true);
    for h in all_handlers {
        assert!(
            !h.target.starts_with("kernel."),
            "available_handlers must never contain kernel processor: {}",
            h.target
        );
        assert!(
            !h.domain.starts_with("kernel"),
            "available_handlers must never contain kernel domain: {}",
            h.domain
        );
    }
}

/// 18. Tests kernel.runtime, kernel.observer, and kernel.supervisor (smooth rolling update & candidate validation rollback).
#[test]
fn test_kernel_runtime_observer_supervisor_smooth_update_and_rollback() {
    use atelier_kernel::{
        KERNEL_OBSERVER_TARGET, KERNEL_RUNTIME_TARGET, KERNEL_SUPERVISOR_TARGET,
        MSG_QUERY_OBSERVER, MSG_QUERY_RUNTIME, MSG_STOP_DOMAIN, MSG_SUBSCRIBE_OBSERVER,
        MSG_SYSTEM_OBSERVER_EVENT, MSG_UNSUBSCRIBE_OBSERVER, MSG_UPDATE_DOMAIN,
    };

    let kernel = AtelierKernel::new_in_memory().unwrap();
    kernel.logger().set_console_enabled(false);

    let client = kernel.attach_domain("control_client");

    // Script for worker v1
    let script_v1 = format!(
        r#"
{PY_IPC_PREAMBLE}
ipc_out.write(b"".join(_encode_frame({{"frame_type":"send","seq":1,"targets":["kernel.registry"],"message_type":"RegisterHandlers","params":{{"handlers":[fixture_handler("compute", "ComputeTask")]}},"data":{{}}}})))
ipc_out.flush()
while True:
    frame = _read_frame(ipc_in)
    if frame.get("frame_type") == "deliver":
        msg_id = frame["message_id"]
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"worker_roll.compute","status":"received","data":None}})))
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"worker_roll.compute","status":"started","data":None}})))
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"worker_roll.compute","status":"completed","data":{{"version":1}}}})))
        ipc_out.flush()
"#
    );

    let spec_v1 = DomainProcessSpec {
        domain_id: "worker_roll".to_string(),
        command: python_cmd().to_string(),
        args: vec!["-c".to_string(), script_v1],
        env: Default::default(),
        ports: Vec::new(),
        windows_job: true,
        auto_restart: true,
        max_restarts: Some(5),
        restart_delay_ms: 100,
    };

    let pid1 = kernel.spawn_process_domain(spec_v1).expect("spawn v1");
    assert!(pid1 > 0);

    // Wait until worker_roll is Active
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut ready = false;
    while std::time::Instant::now() < deadline {
        if kernel.router().domain_status("worker_roll") == Some(DomainStatus::Active) {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ready, "worker_roll v1 should become Active");

    // 1. Test kernel.runtime: query domain assembly
    let q_ids = client.send(
        vec![KERNEL_RUNTIME_TARGET.to_string()],
        MSG_QUERY_RUNTIME,
        json!({ "domain": "worker_roll" }),
        json!({}),
    );
    let q_frames = crate::receipt_fixture::through_terminal(&client, Some(&q_ids[0]));
    let q_completed = q_frames
        .iter()
        .find_map(|f| match f {
            KernelToDomainFrame::Receipt(r)
                if r.message_id == q_ids[0] && r.status == ContractStatus::Completed =>
            {
                r.data.clone()
            }
            _ => None,
        })
        .expect("Query runtime should complete");

    let dom_info = q_completed.get("domain").expect("domain info present");
    assert_eq!(dom_info["domain_id"], "worker_roll");
    assert_eq!(dom_info["status"], "Active");
    let initial_inst_id = dom_info["instance_id"].as_u64().unwrap();
    assert!(initial_inst_id > 0);
    let routes = dom_info["routes"].as_array().expect("routes array");
    assert!(routes.iter().any(|r| r == "worker_roll.compute"));

    // 2. Test kernel.observer: subscribe, observe messages, query snapshots, unsubscribe
    let sub_obs_ids = client.send(
        vec![KERNEL_OBSERVER_TARGET.to_string()],
        MSG_SUBSCRIBE_OBSERVER,
        json!({}),
        json!({}),
    );
    let sub_obs_frames = crate::receipt_fixture::through_terminal(&client, Some(&sub_obs_ids[0]));
    assert!(sub_obs_frames.iter().any(|f| match f {
        KernelToDomainFrame::Receipt(r) =>
            r.message_id == sub_obs_ids[0] && r.status == ContractStatus::Completed,
        _ => false,
    }));
    assert_eq!(kernel.router().observer_subscribers_count(), 1);

    // Send a message from client to worker_roll.compute
    let comp_ids = client.send(
        vec!["worker_roll.compute".to_string()],
        "ComputeTask",
        json!({}),
        json!({ "x": 10 }),
    );

    // Drain until completed receipt received
    let dl_comp = std::time::Instant::now() + Duration::from_secs(5);
    let mut comp_done = false;
    let mut obs_events = Vec::new();
    while std::time::Instant::now() < dl_comp {
        let frames = client.drain_frames();
        for f in frames {
            match f {
                KernelToDomainFrame::Receipt(r)
                    if r.message_id == comp_ids[0] && r.status == ContractStatus::Completed =>
                {
                    assert_eq!(
                        r.data
                            .as_ref()
                            .and_then(|d| d.get("version"))
                            .and_then(|v| v.as_i64()),
                        Some(1)
                    );
                    comp_done = true;
                }
                KernelToDomainFrame::Deliver(m)
                    if m.target == KERNEL_OBSERVER_TARGET
                        && m.message_type == MSG_SYSTEM_OBSERVER_EVENT =>
                {
                    obs_events.push(m);
                }
                _ => {}
            }
        }
        if comp_done && !obs_events.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(comp_done, "worker_roll v1 should have completed compute");
    assert!(
        !obs_events.is_empty(),
        "Observer subscriber should receive observation events"
    );

    // Query observer snapshots
    let q_obs_ids = client.send(
        vec![KERNEL_OBSERVER_TARGET.to_string()],
        MSG_QUERY_OBSERVER,
        json!({ "limit": 10 }),
        json!({}),
    );
    let q_obs_frames = crate::receipt_fixture::through_terminal(&client, Some(&q_obs_ids[0]));
    let q_obs_data = q_obs_frames
        .iter()
        .find_map(|f| match f {
            KernelToDomainFrame::Receipt(r)
                if r.message_id == q_obs_ids[0] && r.status == ContractStatus::Completed =>
            {
                r.data.clone()
            }
            _ => None,
        })
        .expect("Query observer snapshots should succeed");
    assert!(q_obs_data["count"].as_u64().unwrap_or(0) >= 1);

    // Unsubscribe from observer
    let unsub_obs_ids = client.send(
        vec![KERNEL_OBSERVER_TARGET.to_string()],
        MSG_UNSUBSCRIBE_OBSERVER,
        json!({}),
        json!({}),
    );
    let unsub_frames = crate::receipt_fixture::through_terminal(&client, Some(&unsub_obs_ids[0]));
    assert!(unsub_frames.iter().any(|f| match f {
        KernelToDomainFrame::Receipt(r) =>
            r.message_id == unsub_obs_ids[0] && r.status == ContractStatus::Completed,
        _ => false,
    }));
    assert_eq!(kernel.router().observer_subscribers_count(), 0);

    // 3. Test kernel.supervisor: Smooth rolling update to v2
    let script_v2 = format!(
        r#"
{PY_IPC_PREAMBLE}
ipc_out.write(b"".join(_encode_frame({{"frame_type":"send","seq":1,"targets":["kernel.registry"],"message_type":"RegisterHandlers","params":{{"handlers":[fixture_handler("compute", "ComputeTask")]}},"data":{{}}}})))
ipc_out.write(b"".join(_encode_frame({{"frame_type":"ready"}})))
ipc_out.flush()
while True:
    frame = _read_frame(ipc_in)
    if frame.get("frame_type") == "deliver":
        msg_id = frame["message_id"]
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"worker_roll.compute","status":"received","data":None}})))
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"worker_roll.compute","status":"started","data":None}})))
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":msg_id,"target":"worker_roll.compute","status":"completed","data":{{"version":2}}}})))
        ipc_out.flush()
"#
    );

    let spec_v2 = json!({
        "domain_id": "worker_roll",
        "command": python_cmd(),
        "args": ["-c", script_v2],
        "auto_restart": true,
        "max_restarts": 5,
        "restart_delay_ms": 100
    });

    let upd_ids = client.send(
        vec![KERNEL_SUPERVISOR_TARGET.to_string()],
        MSG_UPDATE_DOMAIN,
        json!({
            "domain": "worker_roll",
            "spec": spec_v2,
            "probe_handler": "compute",
            "timeout_ms": 6000
        }),
        json!({}),
    );

    let mut upd_receipt_opt = None;
    let dl_upd = std::time::Instant::now() + Duration::from_secs(8);
    while std::time::Instant::now() < dl_upd {
        let frames = client.drain_frames();
        for f in frames {
            if let KernelToDomainFrame::Receipt(r) = f {
                if r.message_id == upd_ids[0] && r.status == ContractStatus::Completed {
                    upd_receipt_opt = Some(r);
                    break;
                }
            }
        }
        if upd_receipt_opt.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let upd_receipt = upd_receipt_opt.expect("UpdateDomain receipt should be received");
    assert_eq!(upd_receipt.status, ContractStatus::Completed);
    let upd_data = upd_receipt.data.as_ref().expect("upd_data present");
    assert_eq!(
        upd_data.get("status").and_then(|v| v.as_str()),
        Some("updated")
    );
    assert!(
        upd_data
            .get("instance_id")
            .and_then(|v| v.as_u64())
            .unwrap()
            > initial_inst_id
    );
    let new_pid = upd_data.get("new_pid").and_then(|v| v.as_u64()).unwrap();
    assert_ne!(new_pid, pid1 as u64);

    // Verify worker_roll now runs v2
    let comp_v2_ids = client.send(
        vec!["worker_roll.compute".to_string()],
        "ComputeTask",
        json!({}),
        json!({ "x": 20 }),
    );

    let dl_comp_v2 = std::time::Instant::now() + Duration::from_secs(5);
    let mut comp_v2_done = false;
    while std::time::Instant::now() < dl_comp_v2 {
        let frames = client.drain_frames();
        for f in frames {
            if let KernelToDomainFrame::Receipt(r) = f {
                if r.message_id == comp_v2_ids[0] && r.status == ContractStatus::Completed {
                    assert_eq!(
                        r.data
                            .as_ref()
                            .and_then(|d| d.get("version"))
                            .and_then(|v| v.as_i64()),
                        Some(2)
                    );
                    comp_v2_done = true;
                    break;
                }
            }
        }
        if comp_v2_done {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(comp_v2_done, "worker_roll must now be running version 2");

    // 4. Test candidate failure and automatic rollback
    // Script that intentionally fails validation (immediate exit / crash)
    let bad_script = format!("{PY_IPC_HOLD}\nsys.exit(42)");
    let bad_spec = json!({
        "domain_id": "worker_roll",
        "command": python_cmd(),
        "args": ["-c", bad_script],
        "auto_restart": false,
        "max_restarts": 0,
        "restart_delay_ms": 100
    });

    let bad_upd_ids = client.send(
        vec![KERNEL_SUPERVISOR_TARGET.to_string()],
        MSG_UPDATE_DOMAIN,
        json!({
            "domain": "worker_roll",
            "spec": bad_spec,
            "probe_handler": "compute",
            "timeout_ms": 1500
        }),
        json!({}),
    );

    let dl_bad = std::time::Instant::now() + Duration::from_secs(5);
    let mut bad_receipt_opt = None;
    while std::time::Instant::now() < dl_bad {
        let frames = client.drain_frames();
        for f in frames {
            if let KernelToDomainFrame::Receipt(r) = f {
                if r.message_id == bad_upd_ids[0]
                    && (r.status == ContractStatus::ExecutionFailed
                        || r.status == ContractStatus::Completed)
                {
                    bad_receipt_opt = Some(r);
                    break;
                }
            }
        }
        if bad_receipt_opt.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let bad_receipt = bad_receipt_opt.expect("Bad Update receipt received");
    assert_eq!(bad_receipt.status, ContractStatus::ExecutionFailed);
    assert_eq!(
        bad_receipt
            .data
            .as_ref()
            .and_then(|d| d.get("error"))
            .and_then(|v| v.as_str()),
        Some("update_failed")
    );

    // Verify existing v2 worker is STILL healthy and serves traffic without interruption
    let comp_still_v2 = client.send(
        vec!["worker_roll.compute".to_string()],
        "ComputeTask",
        json!({}),
        json!({ "x": 30 }),
    );
    let dl_still = std::time::Instant::now() + Duration::from_secs(5);
    let mut still_ok = false;
    while std::time::Instant::now() < dl_still {
        let frames = client.drain_frames();
        for f in frames {
            if let KernelToDomainFrame::Receipt(r) = f {
                if r.message_id == comp_still_v2[0] && r.status == ContractStatus::Completed {
                    assert_eq!(
                        r.data
                            .as_ref()
                            .and_then(|d| d.get("version"))
                            .and_then(|v| v.as_i64()),
                        Some(2)
                    );
                    still_ok = true;
                    break;
                }
            }
        }
        if still_ok {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(
        still_ok,
        "Existing instance continues serving traffic after candidate rollback"
    );

    // 5. Test stop domain via supervisor
    let stop_ids = client.send(
        vec![KERNEL_SUPERVISOR_TARGET.to_string()],
        MSG_STOP_DOMAIN,
        json!({ "domain": "worker_roll" }),
        json!({}),
    );
    let dl_stop = std::time::Instant::now() + Duration::from_secs(5);
    let mut stop_done = false;
    while std::time::Instant::now() < dl_stop {
        let frames = client.drain_frames();
        for f in frames {
            if let KernelToDomainFrame::Receipt(r) = f {
                if r.message_id == stop_ids[0] && r.status == ContractStatus::Completed {
                    assert_eq!(
                        r.data
                            .as_ref()
                            .and_then(|d| d.get("status"))
                            .and_then(|v| v.as_str()),
                        Some("stopped")
                    );
                    stop_done = true;
                    break;
                }
            }
        }
        if stop_done {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(stop_done, "StopDomain must complete");
}


#[test]
fn issue125_offline_assembly_pending_delivery_and_policy() {
    use atelier_client::MessagePolicy;
    use atelier_kernel::{DeliveryPolicy, DomainToKernelFrame, OutboundMessage};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("kernel.db");
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let source = kernel.attach_domain("pending_source");
    let script = format!(r#"
{PY_IPC_PREAMBLE}
ipc_out.write(b"".join(_encode_frame({{"frame_type":"send","seq":1,"targets":["kernel.registry"],"message_type":"RegisterHandlers","params":{{"handlers":[fixture_handler("run", "Work", "Ephemeral")]}},"data":{{}}}})))
ipc_out.write(b"".join(_encode_frame({{"frame_type":"ready"}})))
ipc_out.flush()
while True:
    frame = _read_frame(ipc_in)
    if frame.get("frame_type") == "deliver":
        for stage in ("received","started"):
            ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":frame["message_id"],"target":frame["target"],"status":stage,"data":None}})))
        mid = frame["message_id"]
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"log","context":{{"event":"handler_enter","message_id":mid}},"record":{{}}}})))
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"log","context":{{"message_id":mid}},"record":{{"level":"info","message":"issue125 dispatched"}}}})))
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"receipt","message_id":mid,"target":frame["target"],"status":"completed","data":frame["data"]}})))
        ipc_out.write(b"".join(_encode_frame({{"frame_type":"log","context":{{"event":"handler_exit","message_id":mid,"status":"completed"}},"record":{{}}}})))
        ipc_out.flush()
"#);
    let spec = DomainProcessSpec {
        domain_id: "park_target".into(), command: python_cmd().into(),
        args: vec!["-c".into(), script], auto_restart: false, ..Default::default()
    };
    let wait_ready = || {
        let started = std::time::Instant::now();
        while kernel.router().domain_status("park_target") != Some(DomainStatus::Active) {
            assert!(kernel.supervisor().get_pid("park_target").is_some(), "target exited before ready");
            assert!(started.elapsed() < Duration::from_secs(60), "no readiness progress");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    kernel.spawn_process_domain(spec.clone()).unwrap();
    wait_ready();
    let durable = source.send_one(vec!["park_target.run".into()], "Work", json!({}), json!({"online":true}));
    let terminal = crate::receipt_fixture::terminal(&source, Some(&durable));
    assert_eq!(terminal.policy, DeliveryPolicy::Durable);
    assert_eq!(terminal.status, ContractStatus::Completed);
    let volatile = source.send_with_policy(vec!["park_target.run".into()], "Work", json!({}), json!({"online":true}), MessagePolicy::Volatile).remove(0);
    let terminal = crate::receipt_fixture::terminal(&source, Some(&volatile));
    assert_eq!(terminal.policy, DeliveryPolicy::Volatile);
    assert_eq!(terminal.status, ContractStatus::Completed);
    assert!(kernel.ledger().get_persisted_record(&volatile).is_none());
    let named = source.send_one(vec!["park_target.run".into()], "Ephemeral", json!({}), json!({}));
    assert_eq!(crate::receipt_fixture::terminal(&source, Some(&named)).policy, DeliveryPolicy::Durable);

    let rejected = kernel.router().handle_frame_for_instance(source.domain_id(), source.instance_id(),
        DomainToKernelFrame::Send(OutboundMessage { context: json!({}), session: None, accepts_stream: false,
            seq: source.next_seq(), targets: vec!["park_target.run".into()], message_type: "Work".into(),
            delivery: Some(DeliveryPolicy::Ephemeral), params: json!({}), data: json!({}) })).unwrap().remove(0);
    assert_eq!(crate::receipt_fixture::terminal(&source, Some(&rejected)).status, ContractStatus::ContractInvalid);

    assert!(kernel.supervisor().stop_process_domain("park_target"));
    let parent_caller = kernel.attach_domain("parent_caller");
    crate::receipt_fixture::registered(&source, &source.register_handlers(&[crate::handler_fixture::handler("root", &["Parent"])]));
    let parent = parent_caller.send_one(vec!["pending_source.root".into()], "Parent", json!({}), json!({}));
    assert!(source.drain_frames().iter().any(|f| matches!(f, KernelToDomainFrame::Deliver(m) if m.message_id == parent)));
    source.report_receipt(&parent, "pending_source.root", ContractStatus::Received, None);
    source.report_receipt(&parent, "pending_source.root", ContractStatus::Started, None);
    let log_context = |context, record| kernel.router().handle_frame_for_instance(source.domain_id(), source.instance_id(),
        serde_json::from_value(json!({"frame_type":"log","context":context,"record":record})).unwrap());
    log_context(json!({"event":"handler_enter","message_id":parent}), json!({}));
    log_context(json!({"message_id":parent}), json!({"level":"info","message":"issue125 parent"}));
    let live_logs = kernel.logger().subscribe();
    let parked = kernel.router().handle_frame_for_instance(source.domain_id(), source.instance_id(),
        DomainToKernelFrame::Send(OutboundMessage { context: json!({"message_id":parent}), session: None, accepts_stream: false,
            seq: source.next_seq(), targets: vec!["park_target.run".into()], message_type: "Work".into(),
            delivery: None, params: json!({}), data: json!({"parked":123}) })).unwrap().remove(0);
    source.report_receipt(&parent, "pending_source.root", ContractStatus::Completed, Some(json!({})));
    log_context(json!({"event":"handler_exit","message_id":parent,"status":"completed"}), json!({}));
    assert_eq!(kernel.ledger().get_persisted_record(&parked).unwrap().status, ContractStatus::Sent);
    let temporary = source.send_with_policy(vec!["park_target.run".into()], "Work", json!({}), json!({}), MessagePolicy::Volatile).remove(0);
    let expired = crate::receipt_fixture::terminal(&source, Some(&temporary));
    assert_eq!(expired.status, ContractStatus::TargetInvalid);
    assert!(kernel.ledger().get_persisted_record(&temporary).is_none());

    let invalid = source.send_one(vec!["park_target.absent".into()], "Work", json!({}), json!({}));
    assert_eq!(kernel.ledger().get_persisted_record(&invalid).unwrap().status, ContractStatus::Sent);
    let independent = parent_caller.send_one(vec!["park_target.run".into()], "Work", json!({}), json!({"independent":true}));
    assert_eq!(kernel.ledger().get_persisted_record(&independent).unwrap().status, ContractStatus::Sent);
    for policy in [MessagePolicy::Durable, MessagePolicy::Volatile] {
        let missing = source.send_with_policy(vec!["unassembled.run".into()], "Work", json!({}), json!({}), policy).remove(0);
        assert_eq!(crate::receipt_fixture::terminal(&source, Some(&missing)).status, ContractStatus::TargetInvalid);
    }
    kernel.supervisor().respawn_domain("park_target").unwrap();
    wait_ready();
    let receipt = kernel.ledger().get_persisted_record(&parked).unwrap();
    let logical = receipt.logical_id;
    let receipts = crate::receipt_fixture::through_terminal(&source, Some(&parked));
    let phases: Vec<_> = receipts.iter().filter_map(|frame| match frame {
        KernelToDomainFrame::Receipt(r) if r.message_id == parked => {
            assert_eq!(r.logical_id, logical);
            Some(r.status)
        }, _ => None
    }).collect();
    assert_eq!(phases, [ContractStatus::Received, ContractStatus::Started, ContractStatus::Completed],
        "Sent was already read while collecting the immediate temporary rejection; do not resend it");
    let independent_receipts = crate::receipt_fixture::through_terminal(&parent_caller, Some(&independent));
    let independent_phases: Vec<_> = independent_receipts.iter().filter_map(|frame| match frame {
        KernelToDomainFrame::Receipt(r) if r.message_id == independent => Some(r.status),
        _ => None,
    }).collect();
    assert_eq!(independent_phases, [ContractStatus::Sent, ContractStatus::Received, ContractStatus::Started, ContractStatus::Completed]);
    assert_eq!(kernel.ledger().get_persisted_record(&independent).unwrap().data, Some(json!({"independent":true})));
    let completed = kernel.ledger().get_persisted_record(&parked).unwrap();
    assert_eq!(completed.status, ContractStatus::Completed);
    assert_eq!(completed.data, Some(json!({"parked":123})));
    let causal = loop {
        let log = live_logs.recv_timeout(Duration::from_secs(10)).expect("target log not emitted");
        if let Some(causal) = log.causal && causal["message_id"] == parked { break causal; }
    };
    assert_eq!(causal["source_message_id"], parent, "original causal parent survives parked dispatch");
    // The invalid handler received a terminal rejection only at publication.
    let started = std::time::Instant::now();
    loop {
        let invalid_receipt = kernel.ledger().get_persisted_record(&invalid).unwrap();
        if invalid_receipt.status.is_terminal() {
            assert_eq!(invalid_receipt.status, ContractStatus::TargetInvalid);
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "invalid handler result made no progress");
        std::thread::sleep(Duration::from_millis(10));
    }

    assert!(kernel.supervisor().stop_process_domain("park_target"));
    let orphan = source.send_one(vec!["park_target.run".into()], "Work", json!({}), json!({}));
    let independent = parent_caller.send_one(vec!["park_target.run".into()], "Work", json!({}), json!({"other_source":true}));
    let replacement = kernel.attach_domain("pending_source");
    assert_eq!(kernel.ledger().get_persisted_record(&orphan).unwrap().status, ContractStatus::ExecutionFailed);
    assert_eq!(kernel.ledger().get_persisted_record(&independent).unwrap().status, ContractStatus::Sent,
        "retiring one source must not retire another source's bucket for the same target");
    let next = replacement.send_one(vec!["park_target.run".into()], "Work", json!({}), json!({}));
    assert_eq!(kernel.ledger().get_persisted_record(&next).unwrap().status, ContractStatus::Sent);
    // Detaching a stopped domain does remove its assembly record, even if the legacy boolean reports no running process.
    kernel.supervisor().detach_process_domain("park_target");
    assert_eq!(crate::receipt_fixture::terminal(&replacement, Some(&next)).status, ContractStatus::ExecutionFailed);
    assert_eq!(crate::receipt_fixture::terminal(&parent_caller, Some(&independent)).status, ContractStatus::ExecutionFailed);
    let missing = replacement.send_one(vec!["park_target.run".into()], "Work", json!({}), json!({}));
    assert_eq!(crate::receipt_fixture::terminal(&replacement, Some(&missing)).status, ContractStatus::TargetInvalid);
    kernel.spawn_process_domain(spec.clone()).unwrap();
    wait_ready();
    assert!(kernel.supervisor().stop_process_domain("park_target"));
    let interrupted = replacement.send_one(vec!["park_target.run".into()], "Work", json!({}), json!({"old":true}));
    assert_eq!(kernel.ledger().get_persisted_record(&interrupted).unwrap().status, ContractStatus::Sent);
    drop(replacement);
    drop(parent_caller);
    drop(source);
    drop(kernel);
    let reopened = AtelierKernel::open_with_db(&path).unwrap();
    assert_eq!(reopened.ledger().get_persisted_record(&interrupted).unwrap().status, ContractStatus::ExecutionFailed);
    reopened.spawn_process_domain(spec).unwrap();
    let started = std::time::Instant::now();
    while reopened.router().domain_status("park_target") != Some(DomainStatus::Active) {
        assert!(reopened.supervisor().get_pid("park_target").is_some());
        assert!(started.elapsed() < Duration::from_secs(60), "no readiness progress");
        std::thread::sleep(Duration::from_millis(10));
    }
    let next = reopened.attach_domain("after_restart");
    let id = next.send_one(vec!["park_target.run".into()], "Work", json!({}), json!({"new":true}));
    assert_eq!(crate::receipt_fixture::terminal(&next, Some(&id)).status, ContractStatus::Completed);
    assert_eq!(reopened.ledger().get_persisted_record(&interrupted).unwrap().status, ContractStatus::ExecutionFailed);
    assert!(reopened.observer().snapshot().iter().all(|event| event.message_id != interrupted));
}


#[test]
fn issue125_source_rolling_cutover_retires_only_undispatched_messages() {
    let directory = tempfile::tempdir().unwrap();
    let kernel = AtelierKernel::open_with_db(directory.path().join("kernel.db")).unwrap();
    let driver = kernel.attach_domain("rolling_driver");
    let peer = kernel.attach_domain("online_peer");
    crate::receipt_fixture::registered(&peer, &peer.register_handlers(&[crate::handler_fixture::handler("run", &["Work"])]));
    let echo = format!(r#"
{PY_IPC_PREAMBLE}
def send(frame):
    ipc_out.write(b"".join(_encode_frame(frame)))
    ipc_out.flush()
send({{"frame_type":"send","seq":1,"targets":["kernel.registry"],"message_type":"RegisterHandlers","params":{{"handlers":[fixture_handler("run","Work")]}},"data":{{}}}})
send({{"frame_type":"ready"}})
while True:
    frame = _read_frame(ipc_in)
    if frame.get("frame_type") == "deliver":
        for status in ("received","started","completed"):
            send({{"frame_type":"receipt","message_id":frame["message_id"],"target":frame["target"],"status":status,"data":frame["data"] if status=="completed" else None}})
"#);
    let source_script = format!(r#"
{PY_IPC_PREAMBLE}
def send(frame):
    ipc_out.write(b"".join(_encode_frame(frame)))
    ipc_out.flush()
send({{"frame_type":"send","seq":1,"targets":["kernel.registry"],"message_type":"RegisterHandlers","params":{{"handlers":[fixture_handler("kick","Kick","Crash")]}},"data":{{}}}})
send({{"frame_type":"ready"}})
seq=1
parent=None
children={{}}
while True:
    frame = _read_frame(ipc_in)
    if frame.get("frame_type") == "deliver" and frame["target"] == "rolling_source.kick":
        if frame["message_type"] == "Crash":
            os._exit(7)
        parent = frame["message_id"]
        for status in ("received","started"):
            send({{"frame_type":"receipt","message_id":parent,"target":frame["target"],"status":status,"data":None}})
        children={{}}
        seq+=1
        send({{"frame_type":"send","seq":seq,"targets":["park_target.run","online_peer.run"],"message_type":"Work","params":{{}},"data":frame["data"]}})
    if frame.get("frame_type") == "receipt" and frame.get("message_type")=="Work" and frame.get("status")=="sent" and parent:
        children[frame["target"]]=frame["message_id"]
        if len(children)==2:
            send({{"frame_type":"receipt","message_id":parent,"target":"rolling_source.kick","status":"completed","data":children}})
            parent=None
"#);
    let make_spec = |name: &str, script: String| DomainProcessSpec {
        domain_id: name.into(), command: python_cmd().into(), args: vec!["-c".into(), script],
        auto_restart: false, ..Default::default()
    };
    let target = make_spec("park_target", echo);
    let origin = make_spec("rolling_source", source_script);
    let wait_ready = |domain: &str| {
        let started = std::time::Instant::now();
        while kernel.router().domain_status(domain) != Some(DomainStatus::Active) {
            assert!(kernel.supervisor().get_pid(domain).is_some(), "process exited before ready");
            assert!(started.elapsed() < Duration::from_secs(60), "no readiness progress");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    kernel.spawn_process_domain(target).unwrap();
    wait_ready("park_target");
    assert!(kernel.supervisor().stop_process_domain("park_target"));
    kernel.spawn_process_domain(origin.clone()).unwrap();
    wait_ready("rolling_source");
    let kick = |mark: &str| {
        let id = driver.send_one(vec!["rolling_source.kick".into()], "Kick", json!({}), json!({"mark":mark}));
        let receipt = crate::receipt_fixture::terminal(&driver, Some(&id));
        assert_eq!(receipt.status, ContractStatus::Completed);
        let data = receipt.data.unwrap();
        (data["park_target.run"].as_str().unwrap().to_owned(), data["online_peer.run"].as_str().unwrap().to_owned())
    };
    let (old_pending, old_dispatched) = kick("old");
    let KernelToDomainFrame::Deliver(old_delivery) = peer.recv_frame_timeout(Duration::from_secs(10)).unwrap() else { panic!("old delivery missing") };
    assert_eq!(old_delivery.message_id, old_dispatched);
    peer.report_receipt(&old_dispatched, "online_peer.run", ContractStatus::Received, None);
    peer.report_receipt(&old_dispatched, "online_peer.run", ContractStatus::Started, None);
    let before = kernel.router().domain_instance_id("rolling_source").unwrap();
    kernel.supervisor().update_process_domain("rolling_source", Some(origin), None, Duration::from_secs(60)).unwrap();
    let after = kernel.router().domain_instance_id("rolling_source").unwrap();
    assert_ne!(before, after);
    let old = kernel.ledger().get_persisted_record(&old_pending).unwrap();
    assert_eq!(old.status, ContractStatus::ExecutionFailed);
    assert_eq!(old.data.unwrap()["execution_outcome"], "not_dispatched");
    assert_eq!(kernel.ledger().get_record(&old_dispatched, "online_peer.run").unwrap().status, ContractStatus::Started);
    peer.report_receipt(&old_dispatched, "online_peer.run", ContractStatus::Completed, Some(json!({"mark":"old"})));
    assert_eq!(kernel.ledger().get_persisted_record(&old_dispatched).unwrap().status, ContractStatus::Completed);

    let (new_pending, new_dispatched) = kick("new");
    assert_ne!(new_pending, old_pending);
    assert_eq!(kernel.ledger().get_persisted_record(&new_pending).unwrap().status, ContractStatus::Sent);
    let KernelToDomainFrame::Deliver(new_delivery) = peer.recv_frame_timeout(Duration::from_secs(10)).unwrap() else { panic!("new delivery missing") };
    assert_eq!(new_delivery.message_id, new_dispatched);
    peer.report_receipt(&new_dispatched, "online_peer.run", ContractStatus::Completed, Some(json!({})));
    kernel.supervisor().respawn_domain("park_target").unwrap();
    wait_ready("park_target");
    let started = std::time::Instant::now();
    loop {
        let record = kernel.ledger().get_persisted_record(&new_pending).unwrap();
        if record.status.is_terminal() {
            assert_eq!(record.status, ContractStatus::Completed);
            assert_eq!(record.data, Some(json!({"mark":"new"})));
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "new pending message made no progress");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(kernel.ledger().get_persisted_record(&old_pending).unwrap().status, ContractStatus::ExecutionFailed);
    assert!(kernel.observer().snapshot().iter().all(|event|
        event.message_id != old_pending || !matches!(event.status, ContractStatus::Received | ContractStatus::Started | ContractStatus::Completed)));
    assert!(kernel.supervisor().stop_process_domain("park_target"));
    let (crashed_pending, crashed_delivered) = kick("crash");
    let KernelToDomainFrame::Deliver(delivered) = peer.recv_frame_timeout(Duration::from_secs(10)).unwrap() else { panic!("crash delivery missing") };
    assert_eq!(delivered.message_id, crashed_delivered);
    peer.report_receipt(&crashed_delivered, "online_peer.run", ContractStatus::Completed, Some(json!({})));
    let crash = driver.send_one(vec!["rolling_source.kick".into()], "Crash", json!({}), json!({}));
    assert_eq!(crate::receipt_fixture::terminal(&driver, Some(&crash)).status, ContractStatus::ExecutionFailed);
    let started = std::time::Instant::now();
    loop {
        let record = kernel.ledger().get_persisted_record(&crashed_pending).unwrap();
        if record.status.is_terminal() {
            assert_eq!(record.status, ContractStatus::ExecutionFailed);
            assert_eq!(record.data.unwrap()["execution_outcome"], "not_dispatched");
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "source exit cleanup did not progress");
        std::thread::sleep(Duration::from_millis(10));
    }

}
