use super::KernelLedger;
use crate::{AtelierKernel, ContractStatus, DomainPipeClient, KernelToDomainFrame, MessageReceipt};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn call(source: &DomainPipeClient, sku: &str) -> String {
    source.send_one(
        vec!["stock.reserve".into()],
        "Reserve",
        json!({}),
        json!({"sku": sku}),
    )
}

fn reserve(
    worker: &DomainPipeClient,
    id: &str,
    reservations: &mut Vec<String>,
) -> (ContractStatus, Option<Value>) {
    let KernelToDomainFrame::Deliver(message) =
        worker.recv_frame_timeout(Duration::from_secs(10)).unwrap()
    else {
        panic!("expected a business delivery");
    };
    assert_eq!(message.message_id, id);
    assert!(worker.report_execution(id, "stock.reserve", ContractStatus::Received, None));
    assert!(worker.report_execution(id, "stock.reserve", ContractStatus::Started, None));
    worker.execute_handler(id, || {
        let sku = message.data["sku"].as_str().unwrap();
        reservations.push(sku.to_owned());
        (ContractStatus::Completed, Some(json!({"reserved": sku})))
    })
}

fn receipts(source: &DomainPipeClient, id: &str) -> Vec<MessageReceipt> {
    source
        .drain_frames()
        .into_iter()
        .filter_map(|frame| match frame {
            KernelToDomainFrame::Receipt(receipt) if receipt.message_id == id => Some(receipt),
            _ => None,
        })
        .collect()
}

fn assert_completed(frames: &[MessageReceipt], sku: &str) {
    assert_eq!(
        frames
            .iter()
            .map(|receipt| receipt.status)
            .collect::<Vec<_>>(),
        [
            ContractStatus::Sent,
            ContractStatus::Received,
            ContractStatus::Started,
            ContractStatus::Completed
        ],
    );
    assert_eq!(frames.last().unwrap().data, Some(json!({"reserved": sku})));
}

fn assert_persisted(ledger: &KernelLedger, id: &str, sku: &str) {
    let result = ledger.get_persisted_record(id).unwrap();
    assert_eq!(result.status, ContractStatus::Completed);
    assert_eq!(result.data, Some(json!({"reserved": sku})));
    assert_eq!(ledger.receipts_for_message(id).len(), 1);
}

#[test]
fn receipt_generation_during_rolling_drain_and_retirement() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("kernel.db");
    let data = root.path().join("data");
    let kernel = AtelierKernel::open_with_db_and_root(&db, &data).unwrap();
    let router = kernel.router();
    let ledger = kernel.ledger();
    let old = kernel.attach_domain("shop");
    let worker = kernel.attach_domain("stock");
    crate::receipt_fixture::registered(
        &worker,
        &worker.register_handlers(&[crate::handler_fixture::handler("reserve", &["Reserve"])]),
    );
    let mut reservations = Vec::new();

    let ordinary = call(&old, "ordinary");
    let (status, result) = reserve(&worker, &ordinary, &mut reservations);
    assert!(worker.report_execution(&ordinary, "stock.reserve", status, result));
    assert_completed(&receipts(&old, &ordinary), "ordinary");

    let draining = call(&old, "draining");
    let (tx, rx) = crate::services::outbox::hosted_channel(ledger);
    let candidate = router.attach_candidate_pipe("shop", tx);
    let current = DomainPipeClient::new("shop".into(), candidate, router.clone(), Mutex::new(rx));
    crate::receipt_fixture::registered(
        &current,
        &current.register_handlers(&[crate::handler_fixture::handler("run", &["Reserve"])]),
    );
    assert!(router.commit_candidate("shop", candidate));
    let (status, result) = reserve(&worker, &draining, &mut reservations);
    assert!(worker.report_execution(&draining, "stock.reserve", status, result));
    assert_completed(&receipts(&old, &draining), "draining");
    assert!(receipts(&current, &draining).is_empty());

    let racing = call(&old, "retiring");
    let (status, result) = reserve(&worker, &racing, &mut reservations);
    assert_eq!(
        receipts(&old, &racing)
            .into_iter()
            .map(|receipt| receipt.status)
            .collect::<Vec<_>>(),
        [
            ContractStatus::Sent,
            ContractStatus::Received,
            ContractStatus::Started
        ],
    );
    std::thread::scope(|scope| {
        let mut completion = None;
        kernel.observer().with_history_locked(|| {
            // The existing observer lock pauses publication after the real terminal commit.
            let (worker, racing) = (&worker, &racing);
            completion =
                Some(scope.spawn(move || {
                    worker.report_execution(racing, "stock.reserve", status, result)
                }));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !ledger
                .bindings
                .lock()
                .get(racing)
                .is_some_and(|binding| binding.terminal)
            {
                assert!(
                    Instant::now() < deadline,
                    "terminal commit did not reach publication"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_persisted(ledger, racing, "retiring");
            router.cleanup_draining_instance("shop", old.instance_id());
            assert!(ledger.source_instance(racing).is_none());
        });
        assert!(completion.unwrap().join().unwrap());
    });
    let replacement_receipts = receipts(&current, &racing);
    assert!(receipts(&old, &racing).is_empty());

    let next = call(&current, "replacement");
    let (status, result) = reserve(&worker, &next, &mut reservations);
    assert!(worker.report_execution(&next, "stock.reserve", status, result));
    assert_completed(&receipts(&current, &next), "replacement");
    assert_eq!(
        reservations,
        ["ordinary", "draining", "retiring", "replacement"]
    );
    assert!(worker.drain_frames().is_empty());

    drop((old, current, worker));
    drop(kernel);
    let reopened = AtelierKernel::open_with_db_and_root(&db, &data).unwrap();
    for (id, sku) in [
        (&ordinary, "ordinary"),
        (&draining, "draining"),
        (&racing, "retiring"),
        (&next, "replacement"),
    ] {
        assert_persisted(reopened.ledger(), id, sku);
    }
    assert!(
        replacement_receipts.is_empty(),
        "replacement received a retired caller's result: {replacement_receipts:?}"
    );
}
