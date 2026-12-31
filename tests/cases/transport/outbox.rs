use atelier_kernel::{
    AtelierKernel, ContractStatus, DomainProcessSpec, DomainStatus, KernelToDomainFrame as Frame,
};
use serde_json::json;
use std::time::{Duration, Instant};

#[test]
fn invalid_target_is_terminal_and_never_becomes_pending_work() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let sender = k.attach_domain("sender");
    let ids = sender.send(
        vec!["absent.run".into()],
        "Durable",
        json!({}),
        json!({"must_not_wait":true}),
    );
    assert!(sender.drain_frames().iter().any(|f|matches!(f,Frame::Receipt(r) if r.message_id==ids[0] && r.status==ContractStatus::TargetInvalid)));
    let new = k.attach_domain("absent");
    crate::receipt_fixture::registered(&new, &new.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
    assert!(
        !new.drain_frames()
            .iter()
            .any(|f| matches!(f, Frame::Deliver(_)))
    );
}

fn connect_fixture_endpoint(path: &str) -> impl std::io::Read + std::io::Write + use<> {
    #[cfg(windows)]
    return std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    #[cfg(unix)]
    std::os::unix::net::UnixStream::connect(path).unwrap()
}

#[test]
#[ignore = "subprocess fixture invoked explicitly by the business read fault test"]
fn business_read_fault_endpoint_fixture() {
    use std::io::Write;

    let mut output = connect_fixture_endpoint(&std::env::var("ATELIER_IPC_OUT").unwrap());
    // The parent opens the receive endpoint only after enqueuing and injecting the fault.
    std::fs::write(
        std::env::var_os("ATELIER_OUTBOX_READ_FIXTURE").unwrap(),
        std::env::var("ATELIER_IPC_IN").unwrap(),
    )
    .unwrap();
    atelier_client::wire::Parts::encode(json!({"frame_type":"send","seq":1,"targets":["kernel.registry"],
            "message_type":"RegisterHandlers","params":{
                "handlers":[crate::handler_fixture::handler("run", &["Durable", "Volatile"])]
            },"data":{}})
    ).unwrap().write(&mut output).unwrap();
    atelier_client::wire::Parts::encode(json!({"frame_type":"ready"})).unwrap().write(&mut output).unwrap();
    output.flush().unwrap();
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn business_read_fault_ends_only_the_affected_real_transport() {

    let root = tempfile::tempdir().unwrap();
    let db_path = root.path().join("kernel.db");
    let endpoint_path = root.path().join("endpoint");
    let k = AtelierKernel::open_with_db(&db_path).unwrap();
    let spec: DomainProcessSpec = serde_json::from_value(json!({
        "domain_id":"broken", "command":std::env::current_exe().unwrap(),
        "args":["--exact", "outbox::business_read_fault_endpoint_fixture", "--ignored"],
        "env":{"ATELIER_OUTBOX_READ_FIXTURE":endpoint_path}, "auto_restart":false,
    }))
    .unwrap();
    k.spawn_process_domain(spec).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while k.router().domain_status("broken") != Some(DomainStatus::Active) {
        assert!(Instant::now() < deadline, "fixture failed to register");
        std::thread::sleep(Duration::from_millis(10));
    }
    let generation = k.router().domain_instance_id("broken").unwrap();
    let sender = k.attach_domain("sender");
    let healthy = k.attach_domain("healthy");
    crate::receipt_fixture::registered(&healthy, &healthy.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));

    let durable = sender.send_one(vec!["broken.run".into()], "Durable", json!({}), json!({}));
    let fallback = sender.send_with_policy(vec!["broken.run".into()], "Volatile", json!({}), json!({}), atelier_client::MessagePolicy::Volatile).remove(0);
    assert!(sender.drain_frames().iter().any(|frame| {
        matches!(frame, Frame::Receipt(r) if r.message_id == fallback && r.status == ContractStatus::Sent)
    }));
    let db = rusqlite::Connection::open(&db_path).unwrap();
    // Only this row fails query_row's String conversion. The shared database is still usable.
    assert_eq!(
        db.execute(
            "UPDATE kernel_outbox SET frame=X'00' WHERE delivery_id=?1",
            [&durable]
        )
        .unwrap(),
        1
    );
    let input = connect_fixture_endpoint(&std::fs::read_to_string(endpoint_path).unwrap());

    let healthy_id = sender.send_one(vec!["healthy.run".into()], "Durable", json!({}), json!({}));
    let delivered = healthy.recv_frame_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(delivered, Frame::Deliver(m) if m.message_id == healthy_id));
    for status in [
        ContractStatus::Received,
        ContractStatus::Started,
        ContractStatus::Completed,
    ] {
        healthy.report_receipt(&healthy_id, "healthy.run", status, None);
    }
    assert_eq!(
        k.router().domain_status("healthy"),
        Some(DomainStatus::Active)
    );
    assert_eq!(
        k.ledger().get_persisted_record(&healthy_id).unwrap().status,
        ContractStatus::Completed
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let frame = sender
            .recv_frame_timeout(remaining)
            .expect("missing failure receipt");
        if matches!(frame, Frame::Receipt(r) if r.message_id == durable && r.status == ContractStatus::ExecutionFailed)
        {
            break;
        }
        assert!(Instant::now() < deadline, "missing failure receipt");
    }
    assert_eq!(
        k.router().domain_status("broken"),
        Some(DomainStatus::Faulted)
    );
    assert!(k.logger().recent_logs().iter().any(|log| {
        log.lifecycle
            .as_ref()
            .is_some_and(|life| life.stage == "outbox" && life.generation == Some(generation))
            && log
                .message
                .contains("outbox read failed: Invalid column type Blob")
    }));
    let mut input = input;
    loop {
        match atelier_client::wire::read(&mut input) {
            Ok(Some(parts)) => assert!(!matches!(
                serde_json::from_value::<Frame>(parts.decode().unwrap()).unwrap(), Frame::Deliver(_)
            )),
            Ok(None) => break,
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => break,
            Err(error) => panic!("fixture receive failed: {error}"),
        }
    }
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM kernel_outbox WHERE delivery_id=?1",
            [&durable],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[cfg(target_os = "linux")]
fn slow_domain(k: &AtelierKernel, id: &str, message_type: &str, endpoint_file: Option<&std::path::Path>) {
    let register = serde_json::to_string(
        &json!({"frame_type":"send","seq":1,"targets":["kernel.registry"],
        "message_type":"RegisterHandlers","params":{"handlers":[crate::handler_fixture::handler("run", &[message_type])]},"data":{}}),
    )
    .unwrap();
    let script = concat!(include_str!("../../../tests/ffi/raw_frames.py"), r#"
import os,sys,socket,time
from pathlib import Path
s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM); s.connect(os.environ['ATELIER_IPC_OUT'])
s.sendall(b''.join(_encode_frame(json.loads(sys.argv[1]))))
s.sendall(b''.join(_encode_frame(dict(frame_type='ready'))))
if endpoint := os.environ.get("ATELIER_OUTBOX_RECEIVE_ENDPOINT"):
    path=Path(endpoint)
    temporary=path.with_suffix(".pending")
    temporary.write_text(os.environ["ATELIER_IPC_IN"])
    temporary.replace(path)
time.sleep(60)
"#);
    let mut spec: DomainProcessSpec = serde_json::from_value(
        json!({"domain_id":id,"command":"python3","args":["-c",script,register],"auto_restart":false}),
    )
    .unwrap();
    if let Some(path) = endpoint_file {
        spec.env.insert("ATELIER_OUTBOX_RECEIVE_ENDPOINT".into(), path.to_string_lossy().into_owned());
    }
    k.supervisor().spawn_process_domain(spec).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while k.router().domain_status(id) != Some(DomainStatus::Active) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(k.router().domain_status(id), Some(DomainStatus::Active));
}

#[cfg(target_os = "linux")]
#[test]
fn unread_real_process_spools_durable_work_without_blocking_other_domains() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tmp/outbox-acceptance");
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join(format!("{}.db", uuid::Uuid::new_v4()));
    let k = AtelierKernel::open_with_db(&path).unwrap();
    slow_domain(&k, "slow", "Durable", None);
    struct Stop<'a>(&'a AtelierKernel);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.supervisor().stop_process_domain("slow");
        }
    }
    let _stop = Stop(&k);
    let sender = k.attach_domain("sender");
    let fast = k.attach_domain("fast");
    crate::receipt_fixture::registered(&fast, &fast.register_handlers(&[crate::handler_fixture::handler("run", &["Ephemeral"])]));
    let before = std::fs::read_to_string("/proc/self/status").unwrap();
    let start = Instant::now();
    let mut ids = Vec::new();
    for i in 0..512 {
        ids.extend(sender.send(
            vec!["slow.run".into()],
            "Durable",
            json!({"i":i}),
            json!({"payload":"x".repeat(65536)}),
        ));
        sender.drain_frames();
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    let bytes:i64=db.query_row("SELECT coalesce(sum(length(frame)),0) FROM kernel_outbox WHERE delivery_id IS NOT NULL",[],|r|r.get(0)).unwrap();
    assert!(bytes > 30 * 1024 * 1024, "payload not spooled: {bytes}");
    sender.send_with_policy(
        vec!["fast.run".into()],
        "Ephemeral",
        json!({}),
        json!({"responsive":true}), atelier_client::MessagePolicy::Volatile);
    assert!(
        fast.drain_frames()
            .iter()
            .any(|f| matches!(f,Frame::Deliver(m) if m.data["responsive"]==true))
    );
    let after = std::fs::read_to_string("/proc/self/status").unwrap();
    eprintln!(
        "spooled_bytes={bytes} elapsed={:?} RSS before={:?} after={:?}",
        start.elapsed(),
        before.lines().find(|l| l.starts_with("VmRSS")),
        after.lines().find(|l| l.starts_with("VmRSS"))
    );
    assert!(k.supervisor().stop_process_domain("slow"));
    for id in ids {
        assert_eq!(
            k.ledger().get_persisted_record(&id).unwrap().status,
            ContractStatus::ExecutionFailed
        );
    }
    let pending: i64 = db
        .query_row(
            "SELECT count(*) FROM kernel_outbox WHERE delivery_id IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, 0);
    sender.drain_frames();
    // A stopped, still assembled domain now parks durable work, without
    // resurrecting its old-generation outbox. Temporary work still fails.
    let parked = sender.send_one(vec!["slow.run".into()], "Durable", json!({}), json!({}));
    assert_eq!(k.ledger().get_persisted_record(&parked).unwrap().status, ContractStatus::Sent);
    assert_eq!(db.query_row("SELECT count(*) FROM kernel_outbox WHERE delivery_id=?1", [&parked], |r| r.get::<_,i64>(0)).unwrap(), 0);
    let temporary = sender.send_with_policy(vec!["slow.run".into()], "Durable", json!({}), json!({}),
        atelier_client::MessagePolicy::Volatile).remove(0);
    assert_eq!(crate::receipt_fixture::terminal(&sender, Some(&temporary)).status, ContractStatus::TargetInvalid);
    assert!(k.ledger().get_persisted_record(&temporary).is_none());
    k.supervisor().detach_process_domain("slow");
    assert_eq!(crate::receipt_fixture::terminal(&sender, Some(&parked)).status, ContractStatus::ExecutionFailed);
    assert_eq!(k.ledger().get_persisted_record(&parked).unwrap().status, ContractStatus::ExecutionFailed);
}

#[test]
fn transient_backlog_preserves_delivery_without_persistent_ledger_upgrade() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let sender = k.attach_domain("sender");
    let slow = k.attach_domain("slow");
    crate::receipt_fixture::registered(&slow, &slow.register_handlers(&[crate::handler_fixture::handler("run", &["Volatile"])]));
    let mut ids = Vec::new();
    for _ in 0..100 {
        ids.extend(sender.send_with_policy(
            vec!["slow.run".into()],
            "Volatile",
            json!({}),
            json!({"payload":"x".repeat(65536)}), atelier_client::MessagePolicy::Volatile));
        sender.drain_frames();
    }
    assert_eq!(k.router().domain_status("slow"), Some(DomainStatus::Active));
    let delivered: Vec<_> = slow
        .drain_frames()
        .into_iter()
        .filter_map(|f| match f {
            Frame::Deliver(m) => Some(m.message_id),
            _ => None,
        })
        .collect();
    assert_eq!(delivered, ids);
    for id in ids {
        assert!(k.ledger().get_persisted_record(&id).is_none());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn real_transient_backlog_keeps_generation_alive() {
    let k = AtelierKernel::new_in_memory().unwrap();
    slow_domain(&k, "slow_budget", "Volatile", None);
    struct Stop<'a>(&'a AtelierKernel);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.supervisor().stop_process_domain("slow_budget");
        }
    }
    let _stop = Stop(&k);
    let pid = k.supervisor().get_pid("slow_budget").unwrap();
    let sender = k.attach_domain("sender");
    for _ in 0..128 {
        sender.send_with_policy(
            vec!["slow_budget.run".into()],
            "Volatile",
            json!({}),
            json!({"payload":"x".repeat(65536)}), atelier_client::MessagePolicy::Volatile);
        sender.drain_frames();
    }
    assert_eq!(k.supervisor().get_pid("slow_budget"), Some(pid));
    assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(
        k.router().domain_status("slow_budget"),
        Some(DomainStatus::Active)
    );
    let fast = k.attach_domain("fast");
    crate::receipt_fixture::registered(&fast, &fast.register_handlers(&[crate::handler_fixture::handler("run", &["Ephemeral"])]));
    sender.send_with_policy(vec!["fast.run".into()], "Ephemeral", json!({}), json!({}), atelier_client::MessagePolicy::Volatile);
    assert!(
        fast.drain_frames()
            .iter()
            .any(|f| matches!(f, Frame::Deliver(_)))
    );
}

#[test]
#[ignore = "subprocess fixture invoked explicitly by restart test"]
fn abrupt_exit_fixture() {
    let path = std::env::var("ATELIER_OUTBOX_CRASH_FIXTURE").unwrap();
    let k = AtelierKernel::open_with_db(&path).unwrap();
    #[cfg(target_os = "linux")]
    slow_domain(&k, "worker", "Durable", Some(&std::path::PathBuf::from(&path).with_extension("endpoint")));
    #[cfg(not(target_os = "linux"))]
    let _worker = {
        let worker = k.attach_domain("worker");
        crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
        worker
    };

    let sender = k.attach_domain("sender");
    let send = || {
        sender.send(
            vec!["worker.run".into()],
            "Durable",
            json!({}),
            json!({"payload":"must not silently replay"}),
        )[0]
        .clone()
    };
    let ids = [send(), send()];
    let db = rusqlite::Connection::open(&path).unwrap();

    for id in &ids {
        k.ledger()
            .advance_status("worker", id, "worker.run", ContractStatus::Received, None);
        k.ledger()
            .advance_status("worker", id, "worker.run", ContractStatus::Started, None);
        assert_eq!(
            k.ledger().get_record(id, "worker.run").unwrap().status,
            ContractStatus::Started
        );
    }
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM kernel_outbox WHERE priority=1",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    std::fs::write(format!("{path}.id"), ids.join("\n")).unwrap();
    // Intentionally skip destructors, as when the host exits with committed deliveries.
    std::process::exit(0);
}

#[test]
fn actual_host_restart_preserves_failure_record_without_replaying_old_generation() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tmp/outbox-acceptance");
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join(format!("restart-{}.db", uuid::Uuid::new_v4()));
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "outbox::abrupt_exit_fixture",
            "--ignored",
            "--nocapture",
        ])
        .env("ATELIER_OUTBOX_CRASH_FIXTURE", &path)
        .status()
        .unwrap();
    assert!(status.success());
    let ids = std::fs::read_to_string(format!("{}.id", path.display())).unwrap();
    let mut ids = ids.lines();
    let (id, orphan) = (ids.next().unwrap(), ids.next().unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    let count = |sql: &str| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count("SELECT count(*) FROM kernel_outbox WHERE priority=1"),
        2
    );

    // Model a historical orphan left by an earlier version's restart recovery.
    crate::receipt_fixture::attach_audit(&db, &path);
    db.execute(
        "INSERT INTO audit(message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at,settled_at)
         SELECT message_id,logical_id,seq,source_domain,target,message_type,policy,'execution_failed',?2,created_at,?3
         FROM messages WHERE message_id=?1",
        rusqlite::params![orphan, "{}", atelier_kernel::core::protocol::now_millis()],
    ).unwrap();
    assert_eq!(
        db.execute("DELETE FROM messages WHERE message_id=?1", [orphan])
            .unwrap(),
        1
    );

    // A failed cleanup must preserve whichever projection survived the exit.
    let persisted_status = || {
        db.query_row("SELECT status FROM messages WHERE message_id=?1", [id], |row| {
            row.get::<_, String>(0)
        })
        .unwrap()
    };
    let before_cleanup = persisted_status();
    db.execute_batch(
        "CREATE TRIGGER refuse_outbox_delete BEFORE DELETE ON kernel_outbox
         WHEN OLD.priority = 1 BEGIN SELECT RAISE(ABORT, 'outbox cleanup fault'); END;",
    )
    .unwrap();
    let Err(error) = AtelierKernel::open_with_db(&path) else {
        panic!("recovery unexpectedly committed without reclaiming the outbox");
    };
    assert!(
        error.to_string().contains("outbox cleanup fault"),
        "{error}"
    );
    assert_eq!(persisted_status(), before_cleanup);
    assert_eq!(
        count("SELECT count(*) FROM audit WHERE status='execution_failed'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM kernel_outbox WHERE priority=1"),
        2
    );
    db.execute_batch("DROP TRIGGER refuse_outbox_delete;")
        .unwrap();

    #[cfg(target_os = "linux")]
    let endpoint = path.with_extension("endpoint");
    #[cfg(target_os = "linux")]
    if endpoint.exists() {
        std::fs::remove_file(&endpoint).unwrap();
    }
    let k = AtelierKernel::open_with_db(&path).unwrap();
    let record = k.ledger().get_persisted_record(id).unwrap();
    assert_eq!(record.status, ContractStatus::ExecutionFailed);
    let data = record.data.unwrap();
    assert_eq!(data["error"], "kernel_restarted_with_inflight_delivery");
    assert_eq!(data["execution_outcome"], "unknown");
    for recovered in [id, orphan] {
        let page = k.logger().query_logs_page(&atelier_kernel::LogQuery {
            message_id: Some(recovered), ..Default::default()
        }).unwrap();
        assert!(page.logs.is_empty(), "recovery must not manufacture log entries");
    }
    let count_old = || db.query_row(
        "SELECT count(*) FROM kernel_outbox WHERE delivery_id IN (?1, ?2)",
        rusqlite::params![id, orphan],
        |r| r.get::<_, i64>(0)
    ).unwrap();
    let after_first = count_old();
    assert_eq!(
        count("SELECT count(*) FROM audit WHERE status='execution_failed'"),
        2
    );
    let sender = k.attach_domain("sender");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::net::UnixStream;
        let deadline = Instant::now() + Duration::from_secs(10);
        while k.router().domain_status("worker") != Some(DomainStatus::Active) || !endpoint.exists() {
            assert!(Instant::now() < deadline, "worker did not restore its route");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(count("SELECT count(*) FROM messages"), 0);
        let receive = UnixStream::connect(std::fs::read_to_string(endpoint).unwrap()).unwrap();
        receive.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let fresh = sender.send_one(vec!["worker.run".into()], "Durable", json!({}), json!({}));
        let mut receive = receive;
        let first = loop {
            let parts = atelier_client::wire::read(&mut receive).unwrap().unwrap();
            if let Frame::Deliver(delivery) = serde_json::from_value(parts.decode().unwrap()).unwrap() {
                break delivery.message_id;
            }
        };
        assert_eq!(first, fresh);
    }
    #[cfg(not(target_os = "linux"))]
    {
        assert_eq!(count("SELECT count(*) FROM messages"), 0);
        let worker = k.attach_domain("worker");
        crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
        assert!(!worker.drain_frames().iter().any(|f| matches!(f, Frame::Deliver(_))));
        let fresh = sender.send_one(vec!["worker.run".into()], "Durable", json!({}), json!({}));
        assert!(worker.drain_frames().iter().any(|f| matches!(f, Frame::Deliver(m) if m.message_id == fresh)));
    }
    drop(sender);
    drop(k);
    let _again = AtelierKernel::open_with_db(&path).unwrap();
    let after_second = count_old();
    eprintln!("old durable outbox: 2 -> {after_first} -> {after_second}; old durable terminal audit preserved");
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM audit WHERE message_id=?1 AND status='execution_failed'",
            [orphan],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!((after_first, after_second), (0, 0), "stale durable outbox survived restart");
}
