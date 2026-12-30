use super::*;
use crate::receipt_fixture;
use crate::{AtelierKernel, DomainStorageEngine, KernelLedger, KernelLogHub, KernelObserver};
use std::time::{Duration, Instant};

#[test]
fn a_child_message_submitted_by_the_native_endpoint_inherits_its_parent() {
    let ledger = Arc::new(KernelLedger::open_with_db(None).unwrap());
    let root = tempfile::tempdir().unwrap();
    let logger = Arc::new(KernelLogHub::new(Some(&root.path().join("logs.db"))).unwrap());
    let router = Arc::new(KernelRouter::new(
        ledger.clone(),
        Arc::new(KernelObserver::default()),
        Arc::new(DomainStorageEngine::new_in_memory().unwrap()),
        logger.clone(),
        Arc::new(Mutex::new(ObjectHub::new(root.path().to_owned()))),
    ));
    let domain = |name: &str, route| {
        let (tx, rx) = outbox::channel(ledger.db_conn.as_ref().unwrap().clone());
        let generation = match name {
            KERNEL_DOMAIN_ID => router.attach_builtin_pipe(tx),
            _ => router.attach_domain_pipe(name, tx),
        };
        let contracts = handler_contracts::compile(
            name,
            &json!([crate::handler_fixture::handler(route, &["Work"]),]),
            &router.objects,
        )
        .ok()
        .unwrap();
        router
            .register_handlers_for_generation(name, generation, contracts)
            .unwrap();
        DomainPipeClient::new(name.into(), generation, router.clone(), Mutex::new(rx))
    };
    let caller = domain("test_caller", "work");
    let native = domain(KERNEL_DOMAIN_ID, "fixture");
    let receiver = domain("test_receiver", "work");
    let parent = caller.send_one(vec!["kernel.fixture".into()], "Work", json!({}), json!({}));
    let KernelToDomainFrame::Deliver(message) =
        native.recv_frame_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("expected the native invocation");
    };
    assert_eq!(message.message_id, parent);
    for status in [ContractStatus::Received, ContractStatus::Started] {
        assert!(native.report_execution(&parent, &message.target, status, None));
    }
    let mut child = String::new();
    let (status, data) = native.execute_handler(&parent, || {
        child = native.send_one(
            vec!["test_receiver.work".into()],
            "Work",
            json!({}),
            json!({}),
        );
        (ContractStatus::Completed, Some(json!({})))
    });
    assert!(native.report_execution(&parent, &message.target, status, data));
    assert_eq!(
        receipt_fixture::terminal(&caller, Some(&parent)).status,
        ContractStatus::Completed
    );
    let KernelToDomainFrame::Deliver(delivered) =
        receiver.recv_frame_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("expected the child invocation");
    };
    assert_eq!(delivered.message_id, child);
    assert_eq!(delivered.source_domain, KERNEL_DOMAIN_ID);
    receiver.report_receipt(
        &child,
        &delivered.target,
        ContractStatus::Completed,
        Some(json!({})),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let result = logger
            .query_relations(&json!({"message_id":child, "relation":"parent"}))
            .unwrap();
        if result["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["message_id"] == parent)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "child never acquired its authoritative parent: {result}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn failed_kernel_receiver_faults_the_generation_and_settles_inflight_work() {
    let host = AtelierKernel::new_in_memory().unwrap();
    let caller = host.attach_domain("native_fault_fixture");
    let lock = host.object_hub().lock();
    let id = caller.send_one(
        vec![KERNEL_STORAGE_TARGET.into()],
        MSG_STORAGE_OBJECT_LIST,
        json!({}),
        json!({}),
    );
    loop {
        if matches!(caller.recv_frame_timeout(Duration::from_secs(5)).unwrap(), KernelToDomainFrame::Receipt(r)
            if r.message_id == id && r.status == ContractStatus::Started)
        {
            break;
        }
    }
    host.kernel_domain
        .output
        .fail("controlled native outbox fault");
    let fault = receipt_fixture::terminal(&caller, Some(&id));
    drop(lock);
    assert_eq!(fault.status, ContractStatus::ExecutionFailed);
    let data = fault.data.unwrap();
    assert_eq!(data["error"], "target_domain_faulted");
    assert_eq!(data["reason"], "controlled native outbox fault");
    assert_eq!(
        host.router().domain_status(KERNEL_DOMAIN_ID),
        Some(DomainStatus::Faulted)
    );
    let next = caller.send_one(
        vec![KERNEL_RUNTIME_TARGET.into()],
        MSG_QUERY_RUNTIME,
        json!({}),
        json!({}),
    );
    assert_eq!(
        receipt_fixture::terminal(&caller, Some(&next)).status,
        ContractStatus::TargetInvalid
    );
}
