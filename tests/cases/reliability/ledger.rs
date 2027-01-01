//! Whole-core reliability acceptance. These regressions reproduce the old implementation's
//! crash windows and resource ownership defects, using the real ledger, queues and processes.
use atelier_kernel::{
    AtelierKernel, ContractStatus, KernelToDomainFrame as Frame,
};
#[cfg(unix)]
use atelier_kernel::{DomainProcessSpec, DomainStatus};
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
fn database(label: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tmp/core-reliability");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(format!("{label}-{}.db", uuid::Uuid::new_v4()))
}
#[test]
#[ignore = "isolated child crash fixture invoked by recovery test"]
fn crash_after_physical_write_fixture() {
    let path = std::env::var("ATELIER_CORE_CRASH_DB").unwrap();
    let k = AtelierKernel::open_with_db(&path).unwrap();
    k.logger().set_console_enabled(false);
    let sender = k.attach_domain("sender");
    let worker = k.attach_domain("worker");
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
    let mut ids = Vec::new();
    for status in [
        ContractStatus::Sent,
        ContractStatus::Started,
        ContractStatus::Completed,
    ] {
        let id = sender.send_one(
            vec!["worker.run".into()],
            "Durable",
            json!({"required":"input"}),
            json!({"private_payload":"accepted"}),
        );
        assert!(
            worker
                .drain_frames()
                .iter()
                .any(|f| matches!(f, Frame::Deliver(_)))
        );
        if status != ContractStatus::Sent {
            worker.report_receipt(
                &id,
                "worker.run",
                status,
                Some(json!({"result":"must survive"})),
            );
        }
        ids.push(id);
    }
    let pending = sender.send_one(
        vec!["worker.run".into()], "Durable", json!({}), json!("x".repeat(17 * 1024 * 1024)),
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    let length: i64 = db.query_row(
        "SELECT length(CAST(frame AS BLOB)) FROM kernel_outbox WHERE delivery_id=? AND priority=1",
        [&pending], |row| row.get(0),
    ).unwrap();
    assert!(length > 16 * 1024 * 1024);
    eprintln!("RECOVERY88 committed pending bytes={length}");
    ids.push(pending);
    let retained: i64 = db
        .query_row(
            "SELECT count(*) FROM kernel_outbox WHERE delivery_id IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        retained, 3,
        "physical acknowledgement must not delete unconfirmed business envelopes"
    );
    // Block only SQLite writes so this exit deterministically cuts off the
    // intermediate projection, even if the periodic writer wakes before exit.
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let id = &ids[0];
    worker.report_receipt(id, "worker.run", ContractStatus::Received, None);
    worker.report_receipt(id, "worker.run", ContractStatus::Started, None);
    let stages: Vec<_> = sender
        .drain_frames()
        .into_iter()
        .filter_map(|frame| match frame {
            Frame::Receipt(receipt) if receipt.message_id == *id => Some(receipt.status),
            _ => None,
        })
        .collect();
    assert_eq!(
        stages,
        [ContractStatus::Sent, ContractStatus::Received, ContractStatus::Started]
    );
    assert_eq!(
        k.ledger().receipts_for_message(id)[0].status,
        ContractStatus::Started
    );
    let disk: String = db
        .query_row("SELECT status FROM messages WHERE message_id=?1", [id], |r| r.get(0))
        .unwrap();
    assert_eq!(disk, "sent");
    std::fs::write(format!("{path}.ids"), serde_json::to_vec(&ids).unwrap()).unwrap();
    std::process::exit(0);
}
#[test]
fn process_recovery_closes_every_old_nonterminal_and_clears_old_terminal_rows() {
    let path = database("written");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "ledger::crash_after_physical_write_fixture",
            "--ignored",
            "--nocapture",
        ])
        .env("ATELIER_CORE_CRASH_DB", &path)
        .status()
        .unwrap();
    assert!(status.success());
    let ids: Vec<String> =
        serde_json::from_slice(&std::fs::read(format!("{}.ids", path.display())).unwrap()).unwrap();
    let k = AtelierKernel::open_with_db(&path).unwrap();
    for id in [&ids[0], &ids[1], &ids[3]] {
        let r = k.ledger().get_persisted_record(id).unwrap();
        assert_eq!(r.status, ContractStatus::ExecutionFailed);
        assert_eq!(r.data.unwrap()["execution_outcome"], "unknown");
    }
    // Durable 终态结果跨重启保留于 audit（宪法 C3:54），不再清理。
    assert_eq!(
        k.ledger().get_persisted_record(&ids[2]).unwrap().status,
        ContractStatus::Completed
    );
    let worker = k.attach_domain("worker");
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
    assert!(
        !worker
            .drain_frames()
            .iter()
            .any(|f| matches!(f, Frame::Deliver(_)))
    );
    assert_eq!(k.ledger().retention_counts()["durable_records"], 0);
    let db = rusqlite::Connection::open(&path).unwrap();
    let rows: i64 = db.query_row("SELECT count(*) FROM kernel_outbox WHERE delivery_id=?",
        [&ids[3]], |row| row.get(0)).unwrap();
    assert_eq!(rows, 0);
    eprintln!("RECOVERY88 execution_failed outcome=unknown remaining={rows} no_redelivery");
}
#[test]
fn outbox_and_ledger_admission_are_one_transaction_and_failure_replay_does_not_execute() {
    let path = database("atomic");
    let k = AtelierKernel::open_with_db(&path).unwrap();
    let sender = k.attach_domain("sender");
    let worker = k.attach_domain("worker");
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER reject_frame BEFORE INSERT ON kernel_outbox BEGIN SELECT RAISE(FAIL,'injected envelope write failure'); END;").unwrap();
    let ids = sender.send_with_seq(
        50,
        vec!["worker.run".into()],
        "Durable",
        json!({}),
        json!({"work":1}),
    );
    assert!(worker.drain_frames().is_empty());
    assert!(sender.drain_frames().iter().any(|f|matches!(f,Frame::Receipt(r) if r.message_id==ids[0] && r.status==ContractStatus::ExecutionFailed && r.data.as_ref().unwrap()["persisted"]==false)));
    let persisted: i64 = db
        .query_row(
            "SELECT count(*) FROM messages WHERE message_id=?1",
            [&ids[0]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(persisted, 0);
    db.execute_batch("DROP TRIGGER reject_frame;").unwrap();
    assert_eq!(
        sender.send_with_seq(
            50,
            vec!["worker.run".into()],
            "Durable",
            json!({}),
            json!({"work":1})
        ),
        ids
    );
    assert!(worker.drain_frames().is_empty());
    assert!(
        sender
            .drain_frames()
            .iter()
            .all(|f| matches!(f,Frame::Receipt(r) if r.status==ContractStatus::ExecutionFailed))
    );
}

#[test]
fn durable_fanout_isolates_a_failed_envelope_and_replays_each_original_outcome() {
    let path = database("fanout-admission");
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let sender = kernel.attach_domain("sender");
    let a = kernel.attach_domain("a");
    let b = kernel.attach_domain("b");
    for (worker, handlers) in [(&a, vec!["first", "fail"]), (&b, vec!["last"])] {
        let handlers: Vec<_> = handlers.into_iter()
            .map(|name| crate::handler_fixture::handler(name, &["Run"]))
            .collect();
        crate::receipt_fixture::registered(worker, &worker.register_handlers(&handlers));
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_child BEFORE INSERT ON kernel_outbox
         WHEN EXISTS (SELECT 1 FROM messages
                      WHERE message_id = NEW.delivery_id AND target = 'a.fail')
         BEGIN SELECT RAISE(FAIL, 'injected fanout envelope failure'); END;",
    ).unwrap();

    let targets = ["b.last", "a.fail", "missing.run", "a.first"];
    let send = |seq| sender.send_with_seq(
        seq, targets.map(str::to_owned).to_vec(), "Run", json!({}), json!({"work": 1}),
    );
    let ids = send(50);
    let check_receipts = || {
        let receipts = sender.drain_frames();
        let statuses = [
            ContractStatus::Sent, ContractStatus::ExecutionFailed,
            ContractStatus::TargetInvalid, ContractStatus::Sent,
        ];
        assert_eq!(receipts.len(), ids.len());
        let Frame::Receipt(first) = &receipts[0] else { panic!("expected first receipt") };
        for (i, frame) in receipts.iter().enumerate() {
            let Frame::Receipt(receipt) = frame else { panic!("expected a receipt") };
            assert_eq!(receipt.message_id, ids[i]);
            assert_eq!(receipt.target, targets[i]);
            assert_eq!(receipt.status, statuses[i]);
            assert_eq!(receipt.logical_id, first.logical_id);
            if i == 1 {
                assert_eq!(receipt.data.as_ref().unwrap()["persisted"], false);
            }
        }
    };
    check_receipts();

    let rows: Vec<String> = db.prepare(
        "SELECT m.message_id FROM messages AS m
         JOIN kernel_outbox AS o ON o.delivery_id = m.message_id
         WHERE m.source_domain = 'sender' AND m.status = 'sent' ORDER BY o.id",
    ).unwrap().query_map([], |row| row.get(0)).unwrap()
        .collect::<rusqlite::Result<_>>().unwrap();
    assert_eq!(rows, [ids[0].clone(), ids[3].clone()]);
    assert!(kernel.ledger().get_persisted_record(&ids[1]).is_none());
    for (worker, index) in [(&a, 3), (&b, 0)] {
        let frames = worker.drain_frames();
        let [Frame::Deliver(message)] = frames.as_slice() else { panic!("expected one delivery") };
        assert_eq!(message.message_id, ids[index]);
        assert_eq!(message.data, json!({"work": 1}));
    }
    db.execute_batch("DROP TRIGGER reject_child").unwrap();
    assert_eq!(send(50), ids);
    check_receipts();
    assert!(a.drain_frames().is_empty());
    assert!(b.drain_frames().is_empty());

    // A SQLite rollback of the outer transaction must reach every admissible
    // sibling, including the one preceding the error in the submitted order.
    db.execute_batch(
        "CREATE TRIGGER reject_transaction BEFORE INSERT ON kernel_outbox
         WHEN EXISTS (SELECT 1 FROM messages
                      WHERE message_id = NEW.delivery_id AND target = 'a.fail')
         BEGIN SELECT RAISE(ROLLBACK, 'injected group transaction rollback'); END;",
    ).unwrap();
    let rolled_back = send(51);
    let receipts = sender.drain_frames();
    assert_eq!(receipts.len(), rolled_back.len());
    for (i, frame) in receipts.iter().enumerate() {
        let Frame::Receipt(receipt) = frame else { panic!("expected a receipt") };
        assert_eq!(receipt.message_id, rolled_back[i]);
        if i == 2 {
            assert_eq!(receipt.status, ContractStatus::TargetInvalid);
        } else {
            assert_eq!(receipt.status, ContractStatus::ExecutionFailed);
            assert_eq!(receipt.data.as_ref().unwrap()["persisted"], false);
            assert!(kernel.ledger().get_persisted_record(&rolled_back[i]).is_none());
        }
    }
    assert!(a.drain_frames().is_empty());
    assert!(b.drain_frames().is_empty());
}

#[test]
fn locked_durable_writer_does_not_hold_unrelated_runtime_query_or_routes() {
    let path = database("lock");
    let k = Arc::new(AtelierKernel::open_with_db(&path).unwrap());
    let sender = k.attach_domain("sender");
    let worker = k.attach_domain("worker");
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
    let query = k.attach_domain("query");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE;").unwrap();
    let (ready_tx, ready_rx) = mpsc::channel();
    let job = std::thread::spawn(move || {
        ready_tx.send(()).unwrap();
        sender.send(vec!["worker.run".into()], "Durable", json!({}), json!({}));
    });
    ready_rx.recv().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let at = Instant::now();
    let ids = query.send(
        vec!["kernel.runtime".into()],
        "QueryRuntime",
        json!({}),
        json!({}),
    );
    let frames = crate::receipt_fixture::through_terminal(&query, Some(&ids[0]));
    let elapsed = at.elapsed();
    let completed=frames.iter().any(|f|matches!(f,Frame::Receipt(r) if r.message_id==ids[0] && r.status==ContractStatus::Completed));
    db.execute_batch("ROLLBACK;").unwrap();
    job.join().unwrap();
    eprintln!("unrelated QueryRuntime: {elapsed:?}");
    assert!(completed);
    assert!(
        elapsed < Duration::from_millis(500),
        "global state blocked behind unrelated SQLite writer: {elapsed:?}"
    );
}
#[test]
fn completed_durable_history_keeps_results_on_disk_without_live_identity_growth() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let sender = k.attach_domain("sender");
    let worker = k.attach_domain("worker");
    // Registration publishes Completed before its live binding is retired.
    // Take the idle baseline before submitting that registration, not between those events.
    let before = k.ledger().retention_counts();
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
    let payload = json!({"result":"x".repeat(65536)});
    let mut last = String::new();
    for _ in 0..256 {
        last = sender.send_one(vec!["worker.run".into()], "Durable", json!({}), json!({}));
        worker.drain_frames();
        worker.report_receipt(
            &last,
            "worker.run",
            ContractStatus::Completed,
            Some(payload.clone()),
        );
        sender.drain_frames();
    }
    let after = k.ledger().retention_counts();
    assert_eq!(after["durable_records"], 0);
    assert_eq!(after["child_links"], before["child_links"]);
    // Durable/Volatile 已结束的提交身份转入代际临时历史。
    assert_eq!(after["submissions"].as_u64().unwrap(), 0);
    assert_eq!(after["resident_records"], before["resident_records"]);
    assert_eq!(
        k.ledger().get_persisted_record(&last).unwrap().data,
        Some(payload)
    );
}
#[test]
fn late_target_result_is_not_delivered_to_replacement_source_process() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let old = k.attach_domain("sender");
    let worker = k.attach_domain("worker");
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
    let id = old.send_one(vec!["worker.run".into()], "Durable", json!({}), json!({}));
    worker.drain_frames();
    old.drain_frames();
    let replacement = k.attach_domain("sender");
    worker.report_receipt(
        &id,
        "worker.run",
        ContractStatus::Completed,
        Some(json!({"secret":"old process only"})),
    );
    assert!(replacement.drain_frames().is_empty());
    assert_eq!(
        k.ledger().get_persisted_record(&id).unwrap().status,
        ContractStatus::Completed
    );
}
#[cfg(unix)]
#[test]
fn eof_with_live_process_is_reaped_without_waiting_for_natural_exit() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let spec:DomainProcessSpec=serde_json::from_value(json!({"domain_id":"eof_probe","command":"python3","args":["-c","import os,socket,time; s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM); s.connect(os.environ['ATELIER_IPC_OUT']); s.close(); time.sleep(5)"],"auto_restart":false})).unwrap();
    let pid = k.spawn_process_domain(spec).unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while k.router().domain_status("eof_probe") != Some(DomainStatus::Faulted)
        && Instant::now() < until
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        k.router().domain_status("eof_probe"),
        Some(DomainStatus::Faulted)
    );
    let at = Instant::now();
    k.supervisor().stop_process_domain("eof_probe");
    assert!(at.elapsed() < Duration::from_millis(500));
    assert_eq!(k.supervisor().get_pid("eof_probe"), None);
    assert!(
        !PathBuf::from(format!("/proc/{pid}")).exists(),
        "child still exists after owner shutdown"
    );
}
#[test]
fn dropping_host_releases_monitor_and_router_instead_of_self_retaining() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let weak = Arc::downgrade(k.router());
    drop(k);
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        weak.upgrade().is_none(),
        "supervisor/router ownership cycle survived host release"
    );
}
#[test]
fn corrupt_persisted_transport_is_rejected_before_startup_cleanup() {
    let path = database("badframe");
    {
        let k = AtelierKernel::open_with_db(&path).unwrap();
        drop(k);
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("INSERT INTO kernel_outbox(channel,delivery_id,priority,frame) VALUES('old','delivery',1,'{broken-json')",[]).unwrap();
    drop(db);
    assert!(AtelierKernel::open_with_db(&path).is_err());
    let db = rusqlite::Connection::open(&path).unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM kernel_outbox", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        count, 1,
        "corrupt persistent payload was silently discarded"
    );
}
#[cfg(unix)]
#[test]
fn malformed_frame_terminates_only_its_owner() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let query = k.attach_domain("query");
    let spec:DomainProcessSpec=serde_json::from_value(json!({"domain_id":"malformed","command":"python3","args":["-c","import os,socket,time; s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM); s.connect(os.environ['ATELIER_IPC_OUT']); s.sendall(b'AK01'); time.sleep(5)"],"auto_restart":false})).unwrap();
    let pid = k.spawn_process_domain(spec).unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    while k.supervisor().get_pid("malformed").is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(k.supervisor().get_pid("malformed"), None);
    assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
    let ids = query.send(
        vec!["kernel.runtime".into()],
        "QueryRuntime",
        json!({}),
        json!({}),
    );
    assert_eq!(crate::receipt_fixture::terminal(&query, Some(&ids[0])).status, ContractStatus::Completed);
}
#[cfg(unix)]
#[test]
fn concurrent_stop_and_failed_update_reclaim_both_children_without_global_query_lock() {
    let k = Arc::new(AtelierKernel::new_in_memory().unwrap());
    let old_spec:DomainProcessSpec=serde_json::from_value(json!({"domain_id":"managed","command":"python3","args":["-c",concat!(include_str!("../../../tests/ffi/raw_frames.py"), "import os,json,time,socket; s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM); s.connect(os.environ['ATELIER_IPC_OUT']); s.sendall(b''.join(_encode_frame({'frame_type':'send','seq':1,'targets':['kernel.registry'],'message_type':'RegisterHandlers','params':{'handlers':[dict(name='run',purpose='Test process transport',version=1,messages=[dict(message_type='Durable',params_schema=dict(type='object'),data_schema=True,result_schema=True,example=dict(params=dict(),data=dict(),result=dict()))])]},'data':{}}))); time.sleep(30)")],"auto_restart":false})).unwrap();
    let old_pid = k.spawn_process_domain(old_spec).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while k.router().domain_status("managed") != Some(DomainStatus::Active)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        k.router().domain_status("managed"),
        Some(DomainStatus::Active)
    );
    let marker = database("candidate-pid");
    let candidate_spec:DomainProcessSpec=serde_json::from_value(json!({"domain_id":"managed","command":"python3","args":["-c","import os,time,sys; from pathlib import Path; p=Path(sys.argv[1]); temp=p.with_suffix('.ready'); temp.write_text(str(os.getpid())); temp.replace(p)\nwhile not p.with_suffix('.release').exists(): time.sleep(.005)",marker],"auto_restart":false})).unwrap();
    let updater = Arc::clone(&k);
    let update = std::thread::spawn(move || {
        updater.supervisor().update_process_domain(
            "managed",
            Some(candidate_spec),
            None,
            Duration::from_secs(5),
        )
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while !marker.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let candidate_pid = std::fs::read_to_string(&marker)
        .unwrap()
        .parse::<u32>()
        .unwrap();
    let stopper = Arc::clone(&k);
    let stop = std::thread::spawn(move || stopper.supervisor().stop_process_domain("managed"));
    let client = k.attach_domain("query");
    let at = Instant::now();
    let ids = client.send(
        vec!["kernel.runtime".into()],
        "QueryRuntime",
        json!({}),
        json!({}),
    );
    assert!(at.elapsed() < Duration::from_millis(300));
    assert_eq!(crate::receipt_fixture::terminal(&client, Some(&ids[0])).status, ContractStatus::Completed);
    std::fs::write(marker.with_extension("release"), b"finish candidate").unwrap();
    assert!(update.join().unwrap().is_err());
    assert!(stop.join().unwrap());
    assert!(k.supervisor().is_stopped("managed"));
    assert_eq!(k.supervisor().get_pid("managed"), None);
    for pid in [old_pid, candidate_pid] {
        assert!(
            !PathBuf::from(format!("/proc/{pid}")).exists(),
            "child {pid} leaked after concurrent lifecycle operations"
        );
    }
}
