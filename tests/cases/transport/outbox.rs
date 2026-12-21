use atelier_kernel::{
    AtelierKernel, ContractStatus, DomainStatus, KernelToDomainFrame as Frame,
};
#[cfg(target_os = "linux")]
use atelier_kernel::DomainProcessSpec;
use serde_json::json;
#[cfg(target_os = "linux")]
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
    new.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]);
    assert!(
        !new.drain_frames()
            .iter()
            .any(|f| matches!(f, Frame::Deliver(_)))
    );
}

#[cfg(target_os = "linux")]
fn slow_domain(k: &AtelierKernel, id: &str, message_type: &str) {
    let register = serde_json::to_string(
        &json!({"frame_type":"send","seq":1,"targets":["kernel.registry"],
        "message_type":"RegisterHandlers","params":{"handlers":[crate::handler_fixture::handler("run", &[message_type])]},"data":{}}),
    )
    .unwrap();
    let script = r#"
import os,sys,socket,time
s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM); s.connect(os.environ['ATELIER_IPC_OUT'])
s.sendall((sys.argv[1]+'\n').encode())
time.sleep(60)
"#;
    let spec: DomainProcessSpec = serde_json::from_value(
        json!({"domain_id":id,"command":"python3","args":["-c",script,register],"auto_restart":false}),
    )
    .unwrap();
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
    slow_domain(&k, "slow", "Durable");
    struct Stop<'a>(&'a AtelierKernel);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.supervisor().stop_process_domain("slow");
        }
    }
    let _stop = Stop(&k);
    let sender = k.attach_domain("sender");
    let fast = k.attach_domain("fast");
    fast.register_handlers(&[crate::handler_fixture::handler("run", &["Ephemeral"])]);
    fast.drain_frames();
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
    sender.send(
        vec!["fast.run".into()],
        "Ephemeral",
        json!({}),
        json!({"responsive":true}),
    );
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
    sender.send(vec!["slow.run".into()], "Durable", json!({}), json!({}));
    assert!(
        sender
            .drain_frames()
            .iter()
            .any(|f| matches!(f,Frame::Receipt(r) if r.status==ContractStatus::TargetInvalid))
    );
}

#[test]
fn transient_backlog_preserves_delivery_without_persistent_ledger_upgrade() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let sender = k.attach_domain("sender");
    let slow = k.attach_domain("slow");
    slow.register_handlers(&[crate::handler_fixture::handler("run", &["Volatile"])]);
    slow.drain_frames();
    let mut ids = Vec::new();
    for _ in 0..100 {
        ids.extend(sender.send(
            vec!["slow.run".into()],
            "Volatile",
            json!({}),
            json!({"payload":"x".repeat(65536)}),
        ));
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
    slow_domain(&k, "slow_budget", "Volatile");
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
        sender.send(
            vec!["slow_budget.run".into()],
            "Volatile",
            json!({}),
            json!({"payload":"x".repeat(65536)}),
        );
        sender.drain_frames();
    }
    assert_eq!(k.supervisor().get_pid("slow_budget"), Some(pid));
    assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(
        k.router().domain_status("slow_budget"),
        Some(DomainStatus::Active)
    );
    let fast = k.attach_domain("fast");
    fast.register_handlers(&[crate::handler_fixture::handler("run", &["Ephemeral"])]);
    fast.drain_frames();
    sender.send(vec!["fast.run".into()], "Ephemeral", json!({}), json!({}));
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
    slow_domain(&k, "worker", "Durable");
    #[cfg(not(target_os = "linux"))]
    let _worker = {
        let worker = k.attach_domain("worker");
        worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]);
        worker.drain_frames();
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
            k.ledger().get_persisted_record(id).unwrap().status,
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
    db.execute(
        "INSERT INTO audit(message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at)
         SELECT message_id,logical_id,seq,source_domain,target,message_type,policy,'execution_failed',?2,created_at
         FROM messages WHERE message_id=?1",
        rusqlite::params![orphan, "{}"],
    ).unwrap();
    assert_eq!(
        db.execute("DELETE FROM messages WHERE message_id=?1", [orphan])
            .unwrap(),
        1
    );

    // A failed cleanup must roll back terminalization as well.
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
    assert_eq!(
        count("SELECT count(*) FROM messages WHERE status='started'"),
        1
    );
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

    let k = AtelierKernel::open_with_db(&path).unwrap();
    let record = k.ledger().get_persisted_record(id).unwrap();
    assert_eq!(record.status, ContractStatus::ExecutionFailed);
    let data = record.data.unwrap();
    assert_eq!(data["error"], "kernel_restarted_with_inflight_delivery");
    assert_eq!(data["execution_outcome"], "unknown");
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
    assert_eq!(count("SELECT count(*) FROM messages"), 0);
    let worker = k.attach_domain("worker");
    worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]);
    assert!(
        !worker
            .drain_frames()
            .iter()
            .any(|f| matches!(f, Frame::Deliver(_)))
    );
    let sender = k.attach_domain("sender");
    let fresh = sender.send_one(vec!["worker.run".into()], "Durable", json!({}), json!({}));
    assert!(
        worker
            .drain_frames()
            .iter()
            .any(|f| matches!(f, Frame::Deliver(m) if m.message_id == fresh))
    );
    drop(sender);
    drop(worker);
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
