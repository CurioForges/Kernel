//! Isolated lifecycle probes using the Logger's public history path.
use atelier_kernel::core::protocol::LogRecord;
use atelier_kernel::frontend::control;
use atelier_kernel::services::logs::logging::LogQuery;
use atelier_kernel::{AtelierKernel, ContractStatus, DomainPipeClient, KernelToDomainFrame};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const IPC_OPEN: &str = concat!(include_str!("../../../tests/ffi/raw_frames.py"), r#"import os, socket, sys
def _ipc(name, mode):
    path = os.environ[name]
    if sys.platform == "win32":
        return open(path, mode, buffering=0)
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.connect(path)
    return sock.makefile(mode, buffering=0)
r = _ipc('ATELIER_IPC_IN', 'rb')
w = _ipc('ATELIER_IPC_OUT', 'wb')
"#);

fn spec(domain: &str, code: &str) -> Value {
    json!({
        "domain_id":domain, "command":if cfg!(windows) {"python"} else {"python3"},
        "args":["-u","-c",code], "auto_restart":false,
    })
}

fn wait_logs(
    host: &AtelierKernel,
    query: LogQuery<'_>,
    ready: impl Fn(&[LogRecord]) -> bool,
) -> Vec<LogRecord> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let rows = host.logger().query_logs_page(&query).unwrap().logs;
        if ready(&rows) {
            return rows;
        }
        assert!(Instant::now() < deadline, "missing logs for {query:?}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn stage(row: &LogRecord) -> &str {
    row.lifecycle.as_ref().unwrap().stage.as_str()
}

fn operation_row(host: &AtelierKernel, operation: &Value, stage_name: &str) -> LogRecord {
    let rows = wait_logs(
        host,
        LogQuery {
            operation_id: Some(operation.as_str().unwrap()),
            ..LogQuery::default()
        },
        |rows| rows.iter().any(|row| stage(row) == stage_name),
    );
    let row = rows
        .into_iter()
        .find(|row| stage(row) == stage_name)
        .unwrap();
    println!(
        "operation evidence {}",
        serde_json::to_string(&row).unwrap()
    );
    row
}

fn message(row: &LogRecord) -> Value {
    serde_json::from_str(&row.message).unwrap()
}

fn send(
    client: &DomainPipeClient,
    target: &str,
    kind: &str,
    params: Value,
) -> (ContractStatus, Value) {
    let id = client.send_one(vec![target.into()], kind, params, json!({}));
    loop {
        if let KernelToDomainFrame::Receipt(receipt) =
            client.recv_frame_timeout(Duration::from_secs(5)).unwrap()
            && receipt.message_id == id
            && receipt.status.is_terminal()
        {
            return (receipt.status, receipt.data.unwrap());
        }
    }
}

fn connect(host: &Arc<AtelierKernel>) -> (String, control::ControlChannel) {
    let name = format!("diag-{}", uuid::Uuid::new_v4().simple());
    let channel = control::spawn(host, &name, Some("diagnostic-fixture".into())).unwrap();
    (name, channel)
}

fn probe(code: &str, expected_stages: &[&str]) -> LogRecord {
    let host = Arc::new(AtelierKernel::new_in_memory().unwrap());
    host.logger().set_console_enabled(false);
    let (name, channel) = connect(&host);
    let receipt = control::client::request(
        &name,
        Some("diagnostic-fixture"),
        json!({"op":"attach","spec":spec("probe",code)}),
    )
    .unwrap();
    assert_eq!(receipt["ok"], true);
    let rows = wait_logs(
        &host,
        LogQuery {
            operation_id: receipt["data"]["operation_id"].as_str(),
            ..LogQuery::default()
        },
        |rows| rows.iter().any(|row| expected_stages.contains(&stage(row))),
    );
    let row = rows
        .into_iter()
        .find(|row| expected_stages.contains(&stage(row)))
        .unwrap();
    println!(
        "operation evidence {}",
        serde_json::to_string(&row).unwrap()
    );
    channel.close();
    row
}

#[test]
fn natural_child_exit_has_original_code() {
    let row = probe(
        &format!("{IPC_OPEN}\nos._exit(23)"),
        &["child_exit", "child_exit_after_cleanup"],
    );
    assert_eq!(message(&row)["code"], 23);
}

#[cfg(unix)]
#[test]
fn natural_child_signal_is_observed_before_cleanup() {
    let row = probe(
        &format!("{IPC_OPEN}\nimport signal\nos.kill(os.getpid(),signal.SIGTERM)"),
        &["child_exit", "child_exit_after_cleanup"],
    );
    assert_eq!(message(&row)["signal"], 15);
    assert!(message(&row)["code"].is_null());
}

#[cfg(unix)]
#[test]
fn malformed_rx_records_original_error_before_cleanup() {
    let row = probe(
        &format!("{IPC_OPEN}\nimport time\nw.write(b'AK01'); time.sleep(30)"),
        &["rx_read"],
    );
    assert_eq!(message(&row)["kind"], "InvalidData");
    assert!(message(&row)["message"].as_str().unwrap().contains("version mismatch"));
}

#[test]
fn lifecycle_receipts_and_logger_correlate_faults_after_detach() {
    const READY: &str = r#"
import json
contract = dict(name="ping",purpose="Exercise managed readiness",version=1,messages=[
    dict(message_type="ping",params_schema=True,data_schema=True,result_schema=True,
         example=dict(params={},data={},result={}))])
w.write(b"".join(_encode_frame(dict(frame_type="send",seq=1,targets=["kernel.registry"],
                          message_type="RegisterHandlers",params=dict(handlers=[contract]),data={}))))
w.write(b"".join(_encode_frame(dict(frame_type="ready"))))
"#;
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("kernel.db");
    let objects = root.path().join("objects");
    let host = Arc::new(AtelierKernel::open_with_db_and_root(&db, &objects).unwrap());
    host.logger().set_console_enabled(false);
    let (name, channel) = connect(&host);
    let call =
        |request| control::client::request(&name, Some("diagnostic-fixture"), request).unwrap();
    let attach = |spec| call(json!({"op":"attach","spec":spec}));
    let detach = |domain| call(json!({"op":"detach","domain":domain}));
    let snapshot = |domain| call(json!({"op":"snapshot","domain":domain}));

    let missing_command = root.path().join("absent");
    let mut operations = Vec::new();
    for _ in 0..10 {
        let receipt = attach(json!({"domain_id":"missing_probe","command":missing_command}));
        println!("failed attach {receipt}");
        assert_eq!(receipt["error"], "spawn_failed");
        assert!(receipt["diagnostics"]["pid"].is_null());
        assert!(receipt["diagnostics"]["generation"].is_null());
        let id = receipt["diagnostics"]["operation_id"].clone();
        assert!(!operations.contains(&id));
        operations.push(id);
        assert_eq!(receipt["diagnostics"]["stage"], "process_spawn");
    }
    let invalid = attach(json!({"domain_id":"invalid_probe","command":""}));
    let row = operation_row(&host, &invalid["diagnostics"]["operation_id"], "validation");
    assert!(message(&row)["message"].as_str().unwrap().contains("[M6]"));
    assert!(row.lifecycle.unwrap().pid.is_none());
    // This attempt remains queryable after subsequent failures exceed the former history ring.
    let row = operation_row(&host, &operations[0], "process_spawn");
    assert_eq!(message(&row)["error_chain"][0]["kind"], "NotFound");
    assert!(message(&row)["error_chain"][0]["raw_os_error"].is_number());

    let (dependency, silent) = thread::scope(|scope| {
        let dependency = scope.spawn(|| {
            attach(spec(
                "dep_probe",
                r#"import os, sys, traceback
for i in range(12):
    os.write(1, ("stdout-%d\n" % i).encode())
    os.write(2, ("stderr-%d\n" % i).encode())
os.write(2, ("token count: 4 " + "x" * 1536 + "\n").encode())
os.write(2, b"stderr-probe \xff\n")
try:
    import missing_kernel42_fixture
except ModuleNotFoundError:
    traceback.print_exc()
    os._exit(43)
"#,
            ))
        });
        let silent = scope.spawn(|| attach(spec("silent_probe", "import os;os._exit(23)")));
        (dependency.join().unwrap(), silent.join().unwrap())
    });
    let dep_id = &dependency["data"]["operation_id"];
    let silent_id = &silent["data"]["operation_id"];
    for receipt in [&dependency, &silent] {
        println!("accepted attach {receipt}");
        assert_eq!(receipt["ok"], true);
        assert!(receipt["data"]["pid"].is_number());
        assert!(receipt.get("diagnostics").is_none());
    }
    let silent = operation_row(&host, silent_id, "child_exit");
    assert_eq!(message(&silent)["code"], 23);
    let dep = operation_row(&host, dep_id, "child_exit");
    assert_eq!(message(&dep)["code"], 43);
    assert_ne!(
        dep.lifecycle.unwrap().generation,
        silent.lifecycle.unwrap().generation
    );
    assert_eq!(detach("dep_probe")["ok"], true);
    let dep_query = LogQuery {
        operation_id: dep_id.as_str(),
        ..LogQuery::default()
    };
    let rows = wait_logs(&host, dep_query, |rows| {
        rows.iter().any(|row| {
            row.message
                .contains("No module named 'missing_kernel42_fixture'")
        })
    });
    for i in 0..12 {
        for stream in ["stdout", "stderr"] {
            let expected = format!("{stream}-{i}");
            assert_eq!(
                rows.iter()
                    .filter(|r| stage(r) == stream && r.message == expected)
                    .count(),
                1,
                "{expected}"
            );
        }
    }
    assert!(
        rows.iter()
            .all(|r| r.source_domain.as_deref() == Some("dep_probe"))
    );
    assert!(
        rows.iter()
            .any(|r| r.message == format!("token count: 4 {}", "x".repeat(1536)))
    );
    assert!(rows.iter().any(|r| r.message == "stderr-probe �"));
    assert!(
        rows.iter()
            .any(|r| r.message == "Traceback (most recent call last):")
    );

    let rejected = attach(spec(
        "registration_probe",
        &format!(
            r#"{IPC_OPEN}
import json, time
f={{"frame_type":"send","seq":1,"targets":["kernel.registry"],"message_type":"RegisterHandlers","params":{{"handlers":"invalid"}},"data":{{}}}}
w.write(b"".join(_encode_frame(f)))
time.sleep(.4)
sys.exit(31)
"#
        ),
    ));
    assert!(
        message(&operation_row(
            &host,
            &rejected["data"]["operation_id"],
            "registration"
        ))["code"]
            .is_string()
    );

    let bad_ipc = attach(spec(
        "ipc_probe",
        &format!("{IPC_OPEN}\nimport time\nw.write(b'AK01');time.sleep(60)"),
    ));
    assert_eq!(
        message(&operation_row(
            &host,
            &bad_ipc["data"]["operation_id"],
            "rx_read"
        ))["kind"],
        "InvalidData"
    );

    let old = attach(spec(
        "candidate_probe",
        &format!("{IPC_OPEN}{READY}\nimport time\nprint('old-only',file=sys.stderr);time.sleep(60)"),
    ));
    operation_row(&host, &old["data"]["operation_id"], "assembly_committed");
    let startup_error = format!("fixture startup error {}", "x".repeat(1700));
    let startup_frame = json!({"frame_type":"ready","error":startup_error}).to_string();
    let candidate_code = format!(
        "{IPC_OPEN}\nimport time\nprint('candidate-only',file=sys.stderr)\nw.write(b''.join(_encode_frame(json.loads({:?}))));time.sleep(.3)",
        startup_frame
    );
    let candidate = call(
        json!({"op":"update","domain":"candidate_probe","spec":spec("candidate_probe",&candidate_code)}),
    );
    assert_eq!(candidate["error"], "update_failed");
    let candidate_id = &candidate["diagnostics"]["operation_id"];
    let row = operation_row(&host, candidate_id, "application_startup");
    assert_eq!(message(&row)["message"], startup_error);
    let old_row = operation_row(&host, &old["data"]["operation_id"], "stderr");
    let new_row = operation_row(&host, candidate_id, "stderr");
    assert_eq!(old_row.message, "old-only");
    assert_eq!(new_row.message, "candidate-only");
    assert_ne!(
        old_row.lifecycle.unwrap().generation,
        new_row.lifecycle.unwrap().generation
    );
    assert_eq!(
        snapshot("candidate_probe")["data"]["pid"],
        old["data"]["pid"]
    );
    let timeout = call(
        json!({"op":"update","domain":"candidate_probe","timeout_ms":300,
        "spec":spec("candidate_probe","import time;time.sleep(60)")}),
    );
    println!("registration timeout {timeout}");
    assert_eq!(timeout["diagnostics"]["stage"], "registration_timeout");
    operation_row(
        &host,
        &timeout["diagnostics"]["operation_id"],
        "registration_timeout",
    );
    assert_eq!(detach("candidate_probe")["ok"], true);

    let dir = root.path().join("restart");
    fs::create_dir(&dir).unwrap();
    let mut restarting = spec(
        "restart_probe",
        &format!("{IPC_OPEN}{READY}\nimport time,pathlib\nwhile not (pathlib.Path(__import__('os').environ['PROBE_DIR'])/'exit').exists(): time.sleep(.01)\nsys.exit(32)"),
    );
    restarting["auto_restart"] = json!(true);
    restarting["restart_delay_ms"] = json!(2500);
    restarting["max_restarts"] = json!(1);
    restarting["env"]["PROBE_DIR"] = json!(&dir);
    // Remove the interpreter alias to reproduce a spawn failure on restart.
    let output=std::process::Command::new(restarting["command"].as_str().unwrap())
        .args(["-c","import sys;print(sys.executable)"]).output().unwrap();
    let python=String::from_utf8(output.stdout).unwrap();
    let python=Path::new(python.trim());
    let bin=dir.join("bin");
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(python.parent().unwrap(),&bin).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(python.parent().unwrap(),&bin).unwrap();
    restarting["command"]=json!(bin.join(python.file_name().unwrap()));
    let started = attach(restarting);
    operation_row(&host, &started["data"]["operation_id"], "assembly_committed");
    fs::write(dir.join("exit"), "").unwrap();
    operation_row(&host, &started["data"]["operation_id"], "child_exit");
    let deadline = Instant::now() + Duration::from_secs(5);
    while snapshot("restart_probe")["data"]["pid"].is_number() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(20));
    }
    fs::remove_file(dir.join("exit")).unwrap();
    #[cfg(windows)]
    fs::remove_dir(bin).unwrap();
    #[cfg(unix)]
    fs::remove_file(bin).unwrap();
    fs::remove_dir(dir).unwrap();
    let is_restart_error = |row: &LogRecord| {
        row.lifecycle
            .as_ref()
            .is_some_and(|log| log.operation == "auto_restart" && log.stage == "process_spawn")
    };
    let rows = wait_logs(
        &host,
        LogQuery {
            source_domain: Some("restart_probe"),
            ..LogQuery::default()
        },
        |rows| rows.iter().any(is_restart_error),
    );
    let restart = rows.iter().find(|row| is_restart_error(row)).unwrap();
    assert!(restart.lifecycle.as_ref().unwrap().pid.is_none());
    println!(
        "automatic restart {}",
        serde_json::to_string(restart).unwrap()
    );

    let operator = host.attach_domain("diagnostic_operator");
    let imported = "ordinary domain output with a caller-supplied operation field";
    host.router().handle_frame_for_instance(
        operator.domain_id(),
        operator.instance_id(),
        serde_json::from_value(json!({
            "frame_type":"log",
            "record":{"message":imported,"lifecycle":{"operation_id":dep_id,"operation":"attach",
                "pid":null,"generation":null,"stage":"stderr"}}
        })).unwrap(),
    );
    let imported_rows = wait_logs(
        &host,
        LogQuery {
            source_domain: Some("diagnostic_operator"),
            ..LogQuery::default()
        },
        |rows| rows.iter().any(|row| row.message == imported),
    );
    assert!(
        imported_rows
            .iter()
            .find(|row| row.message == imported)
            .unwrap()
            .lifecycle
            .is_none()
    );
    let (status, data) = send(
        &operator,
        "kernel.supervisor",
        "RestartDomain",
        json!({"domain":"restart_probe"}),
    );
    assert_eq!(status, ContractStatus::ExecutionFailed);
    assert_eq!(data["diagnostics"]["stage"], "process_spawn");
    operation_row(&host, &data["diagnostics"]["operation_id"], "process_spawn");
    let (status, page) = send(
        &operator,
        "kernel.logger",
        "QueryLogs",
        json!({"operation_id":dep_id,"limit":3}),
    );
    assert_eq!(status, ContractStatus::Completed);
    assert_eq!(page["total"], 3);
    assert_eq!(page["has_more"], true);
    let (_, older) = send(
        &operator,
        "kernel.logger",
        "QueryLogs",
        json!({"operation_id":dep_id,"limit":3,"before_id":page["next_before_id"]}),
    );
    for row in older["logs"].as_array().unwrap() {
        assert_eq!(&row["lifecycle"]["operation_id"], dep_id);
        assert!(row["id"].as_i64() < page["next_before_id"].as_i64());
    }
    assert_eq!(
        control::client::request(&name, None, json!({"op":"snapshot","domain":"dep_probe"}))
            .unwrap()["error"],
        "unauthorized"
    );
    drop(operator);
    channel.close();
    drop(host);

    let reopened = AtelierKernel::open_with_db_and_root(db, objects).unwrap();
    let row = operation_row(&reopened, &operations[0], "process_spawn");
    assert_eq!(message(&row)["error_chain"][0]["kind"], "NotFound");
    operation_row(&reopened, dep_id, "child_exit");
}

#[test]
fn lifecycle_logger_write_failure_does_not_reject_attach_or_detach() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("host.db");
    let host =
        Arc::new(AtelierKernel::open_with_db_and_root(&db, root.path().join("objects")).unwrap());
    host.logger().set_console_enabled(false);
    let journal =
        rusqlite::Connection::open(crate::receipt_fixture::service_path(&db,"logs/history.sqlite.log-spool.sqlite"))
            .unwrap();
    journal
        .execute_batch(
            "CREATE TRIGGER reject_fixture BEFORE INSERT ON pending_logs
        BEGIN SELECT RAISE(FAIL,'injected Logger journal rejection'); END;",
        )
        .unwrap();
    let (name, channel) = connect(&host);
    let call =
        |request| control::client::request(&name, Some("diagnostic-fixture"), request).unwrap();
    let receipt =
        call(json!({"op":"attach","spec":spec("log_failure_probe","import time;time.sleep(30)")}));
    assert_eq!(receipt["ok"], true);
    assert!(
        host.logger()
            .persistence_error()
            .unwrap()
            .contains("injected Logger journal rejection")
    );
    assert_eq!(
        call(json!({"op":"detach","domain":"log_failure_probe"}))["ok"],
        true
    );
    channel.close();
}
