//! Final-review contract regressions. No production service or database is used.
use atelier_kernel::{
    AtelierKernel, ContractStatus as S, DeliveryPolicy, DomainProcessSpec, GetOutcome,
    KERNEL_STORAGE_TARGET, KernelMessage, KernelToDomainFrame as F, MSG_STORAGE_INSERT,
    MSG_STORAGE_QUERY,
};
use serde_json::json;
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

/// Windows 命名管道可用文件 API 打开；Unix domain socket 不是文件，必须 connect()。
const IPC_OPEN: &str = r#"import os, socket, sys
def _ipc(name, mode):
    path = os.environ[name]
    if sys.platform == "win32":
        return open(path, mode, buffering=0)
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.connect(path)
    return sock.makefile(mode, buffering=0)
"#;
fn dir() -> PathBuf {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tmp/final-fix-tests")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&p).unwrap();
    p
}
fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}
fn spec(id: &str, script: &str) -> DomainProcessSpec {
    let mut s = DomainProcessSpec::new(id, python(), vec!["-c".into(), script.into()]);
    s.auto_restart = false;
    s
}
#[test]
#[ignore = "isolated owner process, invoked by exclusive_database_owner"]
fn owner_process_fixture() {
    let path = std::env::var("ATELIER_OWNER_DB").unwrap();
    let k = AtelierKernel::open_with_db(path);
    if std::env::var_os("ATELIER_OWNER_CRASH").is_some() {
        let _k = k.unwrap();
        std::process::exit(0);
    }
    assert!(k.is_err(), "second OS host must refuse the live database");
}
#[test]
fn exclusive_database_owner_releases_after_exit_and_clears_old_terminal_rows() {
    let path = dir().join("kernel.db");
    let k = AtelierKernel::open_with_db(&path).unwrap();
    let s = k.attach_domain("sender");
    let w = k.attach_domain("worker");
    w.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]);
    w.drain_frames();
    let id = s.send_one(vec!["worker.run".into()], "Durable", json!({}), json!({}));
    w.drain_frames();
    s.drain_frames();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "regressions::owner_process_fixture", "--ignored"])
        .env("ATELIER_OWNER_DB", &path)
        .status()
        .unwrap();
    assert!(result.success());
    assert!(AtelierKernel::open_with_db(&path).is_err());
    assert_eq!(
        k.ledger().get_persisted_record(&id).unwrap().status,
        S::Sent
    );
    w.report_receipt(&id, "worker.run", S::Completed, Some(json!({"kept":true})));
    assert!(
        s.drain_frames()
            .iter()
            .any(|f| matches!(f,F::Receipt(r) if r.status==S::Completed))
    );
    drop(w);
    drop(s);
    drop(k);
    let reopened = AtelierKernel::open_with_db(&path).unwrap();
    // Durable 终态跨重启保留于 audit（宪法 C3:54），不再清理。
    assert_eq!(
        reopened.ledger().get_persisted_record(&id).unwrap().status,
        S::Completed
    );
    drop(reopened);
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "regressions::owner_process_fixture", "--ignored"])
        .env("ATELIER_OWNER_DB", &path)
        .env("ATELIER_OWNER_CRASH", "1")
        .status()
        .unwrap();
    assert!(result.success());
    assert!(
        AtelierKernel::open_with_db(&path).is_ok(),
        "OS must release guard after abrupt exit"
    );
}
#[test]
fn native_config_path_is_not_replaced_with_lossy_unicode() {
    use atelier_kernel::{KernelBootConfig, SupervisorError};
    use std::{ffi::OsString, io::ErrorKind};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = |database: &str| {
        serde_json::to_vec(&json!({"db_path": database, "project_root": "./files", "domains": []}))
            .unwrap()
    };
    let invalid = root.join("invalid-payload.json");
    std::fs::write(&invalid, b"{\"db_path\":\"\xff\"}").unwrap();
    assert!(matches!(
        KernelBootConfig::load_from_file(&invalid),
        Err(SupervisorError::ConfigReadFailed { source, .. })
            if source.kind() == ErrorKind::InvalidData
    ));

    // This is the native Rust path entry point, not the CLI's Unicode argument parser.
    #[cfg(unix)]
    let native_name = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(b"kernel-\xff.json".to_vec())
    };
    #[cfg(windows)]
    let native_name = {
        use std::os::windows::ffi::OsStringExt;
        let mut units: Vec<_> = "kernel-".encode_utf16().collect();
        units.push(0xD800);
        units.extend(".json".encode_utf16());
        OsString::from_wide(&units)
    };
    assert!(native_name.to_str().is_none());
    let path = root.join(&native_name);
    let lossy = root.join(native_name.to_string_lossy().as_ref());
    std::fs::write(&lossy, config("./different.db")).unwrap();
    let payload = config("./exact.db");
    if let Err(error) = std::fs::write(&path, &payload) {
        // Some macOS volumes reject invalid UTF-8 directory entries at creation.
        #[cfg(target_os = "macos")]
        if matches!(error.raw_os_error(), Some(libc::EINVAL | libc::EILSEQ)) {
            println!("native-non-unicode-name: not-applicable ({error}); UTF-8 payload check passed");
            return;
        }
        panic!("native non-Unicode fixture could not be created: {error}");
    }
    assert_eq!(std::fs::read(&path).unwrap(), payload);
    assert_eq!(std::fs::read(&lossy).unwrap(), config("./different.db"));
    let loaded = KernelBootConfig::load_from_file(&path).unwrap();
    assert_eq!(PathBuf::from(loaded.db_path), root.join("exact.db"));
    println!("native-non-unicode-name: exact path opened");
}

#[cfg(any(unix, windows))]
#[test]
fn database_symlink_uses_same_owner_and_log_spool_path() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let path = base.join("kernel.db");
    let alias = base.join("alias.db");
    let k = AtelierKernel::open_with_db(&path).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&path, &alias)
        .expect("Windows runner must allow creation of a file symlink for this fixture");
    assert!(std::fs::symlink_metadata(&alias).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::canonicalize(&path).unwrap(), std::fs::canonicalize(&alias).unwrap());
    let assert_owner_conflict = |candidate: &std::path::Path| {
        let error = AtelierKernel::open_with_db(candidate).err().expect("second owner opened");
        assert!(error.to_string().contains("cannot acquire exclusive kernel database owner"), "{error}");
    };
    assert_owner_conflict(&alias);
    drop(k);
    let k = AtelierKernel::open_with_db(&alias).unwrap();
    assert_owner_conflict(&path);
    drop(k);
    for suffix in ["-wal", "-shm", ".kernel-owner.lock", ".log-spool.sqlite"] {
        assert!(!base.join(format!("alias.db{suffix}")).exists(), "{suffix}");
    }
}
#[cfg(target_os = "linux")]
#[test]
fn database_owner_reopens_while_forked_child_holds_inherited_descriptor() {
    use std::{io::Write, os::{fd::AsRawFd, unix::net::UnixStream}};

    let path = dir().join("kernel.db");
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let (mut parent_socket, child_socket) = UnixStream::pair().unwrap();
    let parent_fd = parent_socket.as_raw_fd();
    let child_fd = child_socket.as_raw_fd();

    // Hold a forked child before exec, as can happen during another test's
    // domain launch. The child only calls async-signal-safe functions.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "{}", std::io::Error::last_os_error());
    if pid == 0 {
        unsafe {
            libc::close(parent_fd);
            let mut byte = 0_u8;
            let read = libc::read(child_fd, (&mut byte as *mut u8).cast(), 1);
            libc::_exit(i32::from(read != 1));
        }
    }
    drop(child_socket);

    let contention = AtelierKernel::open_with_db(&path).err();
    drop(kernel);

    // Inspect only the direct fixture child. Reopening alone would also
    // succeed if the child had never inherited the owner's lock descriptor.
    let owner_path = path.with_file_name("kernel.db.kernel-owner.lock").canonicalize();
    let child_owner_fd = owner_path.and_then(|owner_path| {
        for entry in std::fs::read_dir(format!("/proc/{pid}/fd"))? {
            let fd = entry?.path();
            if std::fs::read_link(&fd)? == owner_path {
                return Ok(Some(fd));
            }
        }
        Ok(None)
    });
    let reopened = AtelierKernel::open_with_db(&path);
    // Release the child and reap it before asserting.
    parent_socket.write_all(&[0]).unwrap();
    let mut status = 0;
    assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
    assert_eq!(status, 0);
    let inherited = child_owner_fd
        .expect("inspect the isolated child's descriptors")
        .expect("child still holds the original owner descriptor after parent drop");
    println!("fork fixture retained database owner descriptor: {}", inherited.display());
    assert!(
        contention
            .unwrap()
            .to_string()
            .contains("exclusive kernel database owner")
    );
    reopened.unwrap();
}

#[test]
fn database_owner_remains_exclusive_until_log_writer_finishes() {
    let path = dir().join("kernel.db");
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let logger = Arc::clone(kernel.logger());
    drop(kernel);

    let contention = AtelierKernel::open_with_db(&path)
        .err()
        .expect("the live log writer must retain the database owner");
    assert!(contention.to_string().contains("exclusive kernel database owner"));
    logger.info("test", "owner", "final log");
    drop(logger);

    // Read before reopening the kernel so spool recovery cannot satisfy this assertion.
    let reader = rusqlite::Connection::open(&path).unwrap();
    let message: String = reader
        .query_row(
            "SELECT message FROM hub_logs WHERE component = 'owner'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(message, "final log");
    drop(reader);
    AtelierKernel::open_with_db(&path).unwrap();
}

#[test]
fn database_owner_remains_exclusive_while_storage_is_retained() {
    let path = dir().join("kernel.db");
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let storage = Arc::clone(kernel.storage());
    drop(kernel);

    let mut message = KernelMessage {
        logical_id: "retained-write".into(),
        message_id: "retained-write".into(),
        source_domain: "owner".into(),
        target: KERNEL_STORAGE_TARGET.into(),
        targets: vec![KERNEL_STORAGE_TARGET.into()],
        message_type: MSG_STORAGE_INSERT.into(),
        delivery: DeliveryPolicy::Durable,
        params: json!({"record_id": "retained"}),
        timestamp: 0,
        data: json!({"value": "after shutdown"}),
    };
    assert_eq!(storage.execute_message(&message).unwrap()["inserted"], true);
    let contention = AtelierKernel::open_with_db(&path)
        .err()
        .expect("the retained storage engine must own the database");
    assert!(contention.to_string().contains("exclusive kernel database owner"));
    drop(storage);

    let reopened = AtelierKernel::open_with_db(&path).unwrap();
    message.message_type = MSG_STORAGE_QUERY.into();
    let result = reopened.storage().execute_message(&message).unwrap();
    assert_eq!(result["items"][0]["data"], message.data);
}

#[test]
fn database_owner_remains_exclusive_while_object_hub_is_retained() {
    let root = dir();
    let path = root.join("kernel.db");
    let kernel = AtelierKernel::open_with_db_and_root(&path, &root).unwrap();
    let hub = Arc::clone(kernel.object_hub());
    drop(kernel);

    let staging = root.join(".staging").join("owner").join("upload");
    std::fs::create_dir_all(staging.parent().unwrap()).unwrap();
    std::fs::write(&staging, b"after shutdown").unwrap();
    let object = hub
        .lock()
        .put("owner", "retained.txt", staging.to_str().unwrap())
        .unwrap();
    let contention = AtelierKernel::open_with_db_and_root(&path, &root)
        .err()
        .expect("the retained object hub must own the database");
    assert!(contention.to_string().contains("exclusive kernel database owner"));
    drop(hub);

    let reopened = AtelierKernel::open_with_db_and_root(&path, &root).unwrap();
    assert_eq!(
        reopened.object_hub().lock().get("owner", "retained.txt"),
        GetOutcome::Found(object)
    );
}

fn terminal(frames: Vec<F>) -> atelier_kernel::MessageReceipt {
    frames
        .into_iter()
        .find_map(|f| match f {
            F::Receipt(r) if r.status.is_terminal() => Some(r),
            _ => None,
        })
        .unwrap()
}
#[test]
fn storage_outer_conditions_preserve_filter_order_limit_and_domain() {
    let path = dir().join("kernel.db");
    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let owner = kernel.attach_domain("storage_owner");
    let reader = kernel.attach_domain("storage_reader");
    for (id, category, status) in [
        ("z", "work", "ready"),
        ("early", "work", "waiting"),
        ("wrong-category", "archive", "ready"),
        ("b'", "work", "ready"),
        ("a", "work", "ready"),
    ] {
        owner.storage_insert(
            json!({"record_id": id, "category": category}),
            json!({"status": status}),
        );
        assert_eq!(terminal(owner.drain_frames()).status, S::Completed);
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "UPDATE store_storage_owner SET created_at = CASE record_id
             WHEN 'early' THEN 0 WHEN 'wrong-category' THEN 1 WHEN 'z' THEN 3 ELSE 2 END;",
    )
    .unwrap();

    let query = |params| {
        reader.storage_query(params);
        let receipt = terminal(reader.drain_frames());
        assert_eq!(receipt.status, S::Completed);
        let result = receipt.data.unwrap();
        let ids = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["record_id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(result["count"], ids.len());
        ids
    };
    assert!(query(json!({"record_id":"b'"})).is_empty());
    assert_eq!(
        query(json!({"domain":"storage_owner","record_id":"b'"})),
        ["b'"]
    );
    assert!(
        query(json!({"domain":"storage_owner","record_id":"b'","category":"archive"})).is_empty()
    );
    assert_eq!(
        query(json!({"domain":"storage_owner","record_id":"b'","category":"work"})),
        ["b'"]
    );
    assert_eq!(
        query(
            json!({"domain":"storage_owner","category":"work","filter":{"status":"ready"},"limit":2})
        ),
        ["a", "b'"]
    );
    assert_eq!(
        query(
            json!({"domain":"storage_owner","category":"work","filter":{"status":"ready"},"limit":0})
        ),
        ["a"]
    );
    assert_eq!(
        query(json!({"domain":"storage_owner"})),
        ["early", "wrong-category", "a", "b'", "z"]
    );
}

#[test]
fn storage_outer_conditions_decode_only_candidates_after_reopen() {
    let path = dir().join("kernel.db");
    {
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let owner = kernel.attach_domain("storage_owner");
        for (id, category) in [("bad", "broken"), ("good", "live")] {
            owner.storage_insert(
                json!({"record_id":id,"category":category}),
                json!({"ok":true}),
            );
            assert_eq!(terminal(owner.drain_frames()).status, S::Completed);
        }
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "UPDATE store_storage_owner SET created_at=0, data='{' WHERE record_id='bad';
         UPDATE store_storage_owner SET created_at=1 WHERE record_id='good';",
    )
    .unwrap();
    drop(db);

    let kernel = AtelierKernel::open_with_db(&path).unwrap();
    let owner = kernel.attach_domain("storage_owner");
    for params in [json!({"record_id":"good"}), json!({"category":"live"})] {
        owner.storage_query(params);
        let receipt = terminal(owner.drain_frames());
        assert_eq!(receipt.status, S::Completed);
        assert_eq!(receipt.data.unwrap()["items"][0]["record_id"], "good");
    }
    owner.storage_query(json!({"record_id":"bad"}));
    assert_eq!(terminal(owner.drain_frames()).status, S::ExecutionFailed);
    owner.storage_query(json!({}));
    assert_eq!(terminal(owner.drain_frames()).status, S::ExecutionFailed);
}

#[test]
fn corrupt_storage_fails_without_patch_overwrite_but_explicit_replace_remains_valid() {
    let path = dir().join("kernel.db");
    let k = AtelierKernel::open_with_db(&path).unwrap();
    let s = k.attach_domain("source");
    s.storage_insert(json!({"record_id":"r"}), json!({"kept":1}));
    s.drain_frames();
    let db = rusqlite::Connection::open(&path).unwrap();
    for column in ["params", "data"] {
        db.execute(
            &format!("UPDATE store_source SET {column}='{{broken' WHERE record_id='r'"),
            [],
        )
        .unwrap();
        s.storage_query(json!({"record_id":"r"}));
        assert_eq!(terminal(s.drain_frames()).status, S::ExecutionFailed);
        for mode in ["count", "exists"] {
            s.storage_query(json!({"aggregate":mode}));
            let failed = terminal(s.drain_frames());
            assert_eq!(failed.status, S::ExecutionFailed);
            let error = failed.data.unwrap();
            assert_eq!(error["error"], "storage_execution_failed");
            let reason = error["reason"].as_str().unwrap();
            assert!(
                reason.contains("store_source") && reason.contains(column),
                "{reason}"
            );
        }
        if column == "data" {
            s.storage_update(json!({"record_id":"r","patch":true}), json!({"new":1}));
            assert_eq!(terminal(s.drain_frames()).status, S::ExecutionFailed);
            let raw: String = db
                .query_row(
                    "SELECT data FROM store_source WHERE record_id='r'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(raw, "{broken");
        }
        db.execute(
            &format!("UPDATE store_source SET {column}='null' WHERE record_id='r'"),
            [],
        )
        .unwrap();
    }
    s.storage_query(json!({"record_id":"r"}));
    let r = terminal(s.drain_frames());
    assert_eq!(r.status, S::Completed);
    assert_eq!(r.data.unwrap()["items"][0]["data"], serde_json::Value::Null);
    db.execute(
        "UPDATE store_source SET data='{broken' WHERE record_id='r'",
        [],
    )
    .unwrap();
    s.storage_update(
        json!({"record_id":"r","patch":false}),
        json!({"replacement":true}),
    );
    assert_eq!(terminal(s.drain_frames()).status, S::Completed);
}
#[test]
fn revoked_source_cannot_submit_register_or_mutate_storage() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let old = k.attach_domain("source");
    let w = k.attach_domain("worker");
    w.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]);
    w.drain_frames();
    k.router().mark_domain_faulted("source", "revoked");
    assert!(
        !k.router()
            .is_valid_instance_for_domain("source", old.instance_id())
    );
    assert!(
        old.send(vec!["worker.run".into()], "Durable", json!({}), json!({}))
            .is_empty()
    );
    old.register_handlers(&[crate::handler_fixture::handler("ghost", &["Durable"])]);
    old.storage_insert(json!({"record_id":"bad"}), json!({}));
    assert!(w.drain_frames().is_empty());
    assert!(!k.router().active_routes().contains(&"source.ghost".into()));
    let replacement = k.attach_domain("source");
    replacement.register_handlers(&[crate::handler_fixture::handler("valid", &["Durable"])]);
    assert!(k.router().active_routes().contains(&"source.valid".into()));
}
#[test]
fn user_failure_shaped_payloads_do_not_control_terminal_retention() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let s = k.attach_domain("source");
    let w = k.attach_domain("worker");
    w.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]);
    w.drain_frames();
    let baseline = k.ledger().retention_counts();
    for status in [S::Completed, S::ExecutionFailed] {
        for _ in 0..50 {
            let id = s.send_one(vec!["worker.run".into()], "Durable", json!({}), json!({}));
            w.drain_frames();
            s.drain_frames();
            let data = json!({"persisted":false,"error":"kernel_persistence_failed","business":"unchanged"});
            w.report_receipt(&id, "worker.run", status, Some(data.clone()));
            assert_eq!(terminal(s.drain_frames()).data, Some(data.clone()));
            assert_eq!(
                k.ledger().get_persisted_record(&id).unwrap().data,
                Some(data)
            );
        }
    }
    // A failure-shaped business result exceeding the RAM receipt window must still spool.
    let id = s.send_one(vec!["worker.run".into()], "Durable", json!({}), json!({}));
    w.drain_frames();
    s.drain_frames();
    let data = json!({"persisted":false,"error":"kernel_persistence_failed","body":"x".repeat(2*1024*1024+1024)});
    w.report_receipt(&id, "worker.run", S::ExecutionFailed, Some(data.clone()));
    assert_eq!(terminal(s.drain_frames()).data, Some(data));
    let after = k.ledger().retention_counts();
    assert_eq!(after["child_links"], baseline["child_links"]);
    // Durable/Volatile 保留有界去重窗口（宪法 C3:56），不无限增长即可。
    assert!(after["submissions"].as_u64().unwrap() <= 2_048);
}
#[test]
fn dropped_host_cancels_long_update_and_closes_retained_supervisor() {
    let base = dir();
    let marker = base.join("candidate");
    let k = AtelierKernel::new_in_memory().unwrap();
    k.spawn_process_domain(spec("worker", &format!("{IPC_OPEN}\nr=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb'); time.sleep(30)")))
        .unwrap();
    let source = k.attach_domain("controller");
    let candidate = spec(
        "worker",
        &format!(
            "{IPC_OPEN}\nimport pathlib\nr=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb'); pathlib.Path({:?}).write_text('started'); time.sleep(30)",
            marker.to_string_lossy()
        ),
    );
    source.send_one(
        vec!["kernel.supervisor".into()],
        "UpdateDomain",
        json!({"domain":"worker","spec":candidate,"timeout_ms":60000}),
        json!({}),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(marker.exists());
    let weak = Arc::downgrade(k.router());
    let supervisor = k.supervisor().clone();
    drop(source);
    let start = Instant::now();
    drop(k);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "shutdown waited for the update timeout"
    );
    assert!(supervisor.get_pid("worker").is_none());
    assert!(
        supervisor
            .spawn_process_domain(spec("late", "pass"))
            .is_err()
    );
    drop(supervisor);
    assert!(
        weak.upgrade().is_none(),
        "background control retained the dropped host"
    );
}
#[test]
fn invalid_dynamic_candidate_is_rejected_before_touching_old_process() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let pid = k
        .spawn_process_domain(spec("worker", &format!("{IPC_OPEN}\nr=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb'); time.sleep(30)")))
        .unwrap();
    for bad in ["bad.domain", "", " padded "] {
        assert!(k.spawn_process_domain(spec(bad, "pass")).is_err());
        assert!(k.supervisor().get_spec(bad).is_none());
    }
    let mut bad = spec("worker", "pass");
    bad.command.clear();
    assert!(k.spawn_process_domain(bad.clone()).is_err());
    assert!(
        k.supervisor()
            .update_process_domain("worker", Some(bad), None, Duration::from_secs(1))
            .is_err()
    );
    assert_eq!(k.supervisor().get_pid("worker"), Some(pid));
    let mut bad = spec("worker", "pass");
    bad.working_dir = Some(dir().join("missing").to_string_lossy().to_string());
    assert!(k.spawn_process_domain(bad).is_err());
    assert_eq!(k.supervisor().get_pid("worker"), Some(pid));
}

#[test]
fn revoke_serializes_with_existing_source_frame_without_resurrecting_binding() {
    use std::sync::mpsc;
    let path = dir().join("kernel.db");
    let k = AtelierKernel::open_with_db(&path).unwrap();
    let source = Arc::new(k.attach_domain("source"));
    source.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]);
    source.drain_frames();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE;").unwrap();
    let writer = source.clone();
    let sending = std::thread::spawn(move || {
        writer.storage_insert(json!({"record_id":"inflight"}), json!({"kept":true}))
    });
    loop {
        match source.recv_frame_timeout(Duration::from_secs(3)).unwrap() {
            F::Receipt(r) if r.status == S::Started => break,
            _ => {}
        }
    }
    let router = k.router().clone();
    let (entered, started) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let revoking = std::thread::spawn(move || {
        entered.send(()).unwrap();
        let result = router.mark_domain_faulted("source", "concurrent revoke");
        done.send(result).unwrap();
    });
    started.recv().unwrap();
    let early = finished.recv_timeout(Duration::from_millis(50));
    // Release before asserting, so the old implementation also exits cleanly on failure.
    db.execute_batch("ROLLBACK;").unwrap();
    sending.join().unwrap();
    revoking.join().unwrap();
    assert!(
        early.is_err(),
        "binding was revoked while its admitted frame was still executing"
    );
    assert!(finished.recv().unwrap());
    source.register_handlers(&[crate::handler_fixture::handler("ghost", &["Durable"])]);
    assert!(!k.router().active_routes().contains(&"source.ghost".into()));
}

#[cfg(any(unix, windows))]
#[test]
fn hard_linked_database_is_rejected_before_recovery_even_without_live_owner() {
    let base = tempfile::tempdir().unwrap();
    let path = base.path().join("kernel.db");
    let alias = base.path().join("alias.db");
    let k = AtelierKernel::open_with_db(&path).unwrap();
    std::fs::hard_link(&path, &alias).unwrap();
    let assert_hard_link_diagnostic = |candidate: &std::path::Path| {
        let error = AtelierKernel::open_with_db(candidate)
            .err()
            .expect("hard-linked database unexpectedly opened");
        assert!(
            error.to_string().contains("hard-linked SQLite database"),
            "{candidate:?}: {error}"
        );
    };
    assert_hard_link_diagnostic(&alias);
    drop(k);

    let before = std::fs::read(&path).unwrap();
    let names = || {
        let mut names: Vec<_> = std::fs::read_dir(base.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let before_names = names();
    for candidate in [&path, &alias] {
        assert_hard_link_diagnostic(candidate);
        assert_eq!(std::fs::read(candidate).unwrap(), before);
        assert_eq!(names(), before_names, "refused open created a sidecar");
    }

    std::fs::remove_file(alias).unwrap();
    assert!(AtelierKernel::open_with_db(&path).is_ok());
}
