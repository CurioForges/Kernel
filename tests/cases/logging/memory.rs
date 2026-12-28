use super::*;
use crate::services::storage::DomainStorageEngine;
use crate::{AtelierKernel, ContractStatus, KernelLedger, KernelToDomainFrame, ObjectHub};
use serde_json::json;

#[test]
fn logger_memory_pressure_and_journal_fault_leave_business_running() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("logger.db");
    let logger = Arc::new(KernelLogHub::new(Some(&path)).unwrap());
    let headroom = Arc::new(AtomicUsize::new(0));
    let simulated = Arc::clone(&headroom);
    logger.start_causal_worker_with_probe(move || Some(simulated.load(Ordering::Relaxed)));
    let host = AtelierKernel::from_components(
        Arc::new(KernelLedger::open_with_db(None).unwrap()),
        Arc::new(DomainStorageEngine::new_in_memory().unwrap()),
        Arc::clone(&logger),
        Arc::new(Mutex::new(ObjectHub::new(root.path().join("objects")))),
        root.path().to_owned(),
        None,
    ).unwrap();
    let caller = host.attach_domain("logger_memory_probe");
    let submit = |record_id: &str| {
        let id = caller.send_one(
            vec!["kernel.storage".into()],
            "StorageInsert",
            json!({"record_id": record_id, "category": "probe"}),
            json!({"value": 18}),
        );
        assert!(crate::receipt_fixture::through_terminal(&caller, Some(&id)).into_iter().any(|frame| matches!(frame,
            KernelToDomainFrame::Receipt(receipt) if receipt.message_id == id && receipt.status == ContractStatus::Completed
        )));
        id
    };
    let observations = |id: &str| {
        logger
            .query_logs_page(&LogQuery {
                message_id: Some(id),
                ..LogQuery::default()
            })
            .unwrap()
            .logs
    };

    let limited = submit("complete_under_simulated_pressure");
    assert!(logger.missed() > 0);
    assert!(observations(&limited).is_empty());

    headroom.store(1024 * 1024, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(6);
    while logger.memory_limit.load(Ordering::Acquire) <= 1 {
        assert!(
            Instant::now() < deadline,
            "the worker did not refresh the sampled headroom"
        );
        thread::sleep(Duration::from_millis(10));
    }
    logger.flush(Duration::from_secs(6)).unwrap();
    let simulated_misses = logger.missed();
    let accepted = submit("complete_after_resource_recovery");
    logger.flush(Duration::from_secs(6)).unwrap();
    assert!(!observations(&accepted).is_empty());
    assert_eq!(logger.missed(), simulated_misses);

    let spool = Connection::open(root.path().join("logger.db.log-spool.sqlite")).unwrap();
    spool.execute_batch("BEGIN IMMEDIATE").unwrap();
    let (done, wait) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            let _ = done.send(submit("complete_under_journal_lock"));
        });
        let result = wait.recv_timeout(Duration::from_secs(4));
        assert!(
            result.is_ok(),
            "business waited for a locked Logger journal"
        );
        let blocked = result.unwrap();
        let deadline = Instant::now() + Duration::from_secs(9);
        while logger.missed() == simulated_misses {
            assert!(
                Instant::now() < deadline,
                "the real journal write fault was not diagnosed"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert!(logger.persistence_error().is_some());
        assert!(observations(&blocked).is_empty());
    });
    spool.execute_batch("ROLLBACK").unwrap();
    let recovered = submit("complete_after_journal_recovery");
    logger.flush(Duration::from_secs(6)).unwrap();
    assert!(!observations(&recovered).is_empty());
    assert!(logger.persistence_error().is_none());
    assert!(!observations(&accepted).is_empty());
    assert!(observations(&limited).is_empty());
}
