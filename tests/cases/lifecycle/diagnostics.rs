//! Isolated subprocess probes; never opens a variant/production database.
use serde_json::{Value, json};
use std::{
    fs,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
struct Probe(Child);
impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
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

fn probe(code: &str, stages: &[&str]) -> Value {
    probe_within(code, stages, Duration::from_secs(10))
}

fn probe_within(code: &str, stages: &[&str], timeout: Duration) -> Value {
    let work = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tmp/process-diagnostics")
        .join(uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(&work).unwrap();
    let config = work.join("boot.json");
    let log = work.join("stderr.log");
    fs::write(
        &config,
        json!({"db_path":work.join("probe.db"),"web_ui_enabled":false,"domains":[{
            "domain_id":"diagnostic_probe","command":if cfg!(windows){"python"}else{"python3"},
            "args":["-c",code],"auto_restart":false
        }]})
        .to_string(),
    )
    .unwrap();
    let mut child = Probe(
        Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
            .args(["--headless", "--config", config.to_str().unwrap()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + timeout;
    loop {
        let text = fs::read_to_string(&log).unwrap();
        for line in text.lines() {
            if let Ok(row) = serde_json::from_str::<Value>(line) {
                let event = &row["diagnostic"];
                if stages.iter().any(|s| event["stage"] == *s) {
                    assert_eq!(event["domain_id"], "diagnostic_probe");
                    assert!(event["pid"].as_u64().unwrap() > 0);
                    assert!(event["generation"].as_u64().unwrap() > 0);
                    return row;
                }
            }
        }
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "kernel exited: {text}"
        );
        assert!(Instant::now() < deadline, "missing {stages:?}: {text}");
        thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn natural_child_exit_has_original_code() {
    // 传输改成命名端点后，域的管道 EOF 与进程退出不再同步：内核可能先观测到
    // 断连而进入清理。真正重要的是**原始退出码被保留**，而不是把这次退出
    // 归因为「自然退出」——那条断言编码的是旧传输的时序巧合。
    let row = probe(&format!("{IPC_OPEN}\nr=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb'); sys.exit(23)"), &["child_exit", "child_exit_after_cleanup"]);
    assert_eq!(row["diagnostic"]["details"]["code"], 23);
}
#[cfg(unix)]
#[test]
fn natural_child_signal_is_observed_before_cleanup() {
    let row = probe(
        &format!("{IPC_OPEN}\nimport signal\nr=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb'); os.kill(os.getpid(),signal.SIGTERM)"),
        &["child_exit", "child_exit_after_cleanup"],
    );
    assert_eq!(row["diagnostic"]["details"]["signal"], 15);
    assert!(row["diagnostic"]["details"]["code"].is_null());
}
#[cfg(unix)]
#[test]
fn oversized_rx_records_original_error_before_cleanup() {
    // 必须像真实域一样先连 IN 再连 OUT：只开 OUT 时内核的 tx 线程会永远卡在 accept，
    // 回收路径一旦置 `stop`，`pump_lines` 就不记录 rx 诊断，这条断言会退化成超时。
    // 16 MiB+1 的越界帧要走完整条 socket/管道链路；macOS CI 在并发负载下 10 s 会抖，
    // 给这条用例单独的更宽限期，避免把"慢"误判成"没有诊断"。
    let row = probe_within(
        &format!("{IPC_OPEN}\nimport time\nr=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb'); w.write(b'x'*(16*1024*1024+1)); time.sleep(30)"),
        &["rx_read"],
        Duration::from_secs(60),
    );
    assert_eq!(row["diagnostic"]["details"]["kind"], "InvalidData");
    assert_eq!(
        row["diagnostic"]["details"]["message"],
        "IPC/diagnostic frame exceeds limit"
    );
    assert_eq!(row["first_observed_fault"]["stage"], "rx_read");
}

#[test]
fn lifecycle_receipts_and_snapshot_correlate_faults() {
    use atelier_kernel::AtelierKernel;
    use atelier_kernel::frontend::control;
    use std::sync::Arc;

    let root = tempfile::tempdir().unwrap();
    let host = Arc::new(AtelierKernel::new_in_memory().unwrap());
    host.logger().set_console_enabled(false);
    let name = format!("diag-{}", uuid::Uuid::new_v4().simple());
    let channel = control::spawn(&host, &name, Some("diagnostic-fixture".into())).unwrap();
    let call =
        |request| control::client::request(&name, Some("diagnostic-fixture"), request).unwrap();
    let spec = |domain: &str, code: &str| {
        json!({
            "domain_id":domain, "command":if cfg!(windows) {"python"} else {"python3"},
            "args":["-u","-c",code], "auto_restart":false,
        })
    };
    let attach = |spec: Value| call(json!({"op":"attach","spec":spec}));
    let snapshot = |domain: &str| call(json!({"op":"snapshot","domain":domain}));
    let sample = |label: &str, value: &Value| println!("{label} {value}");
    let failure = |domain: &str, op: &Value| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let data = snapshot(domain);
            if let Some(rows) = data["data"]["diagnostics"]["failures"].as_array() {
                if let Some(row) = rows
                    .iter()
                    .find(|row| &row["operation_id"] == op && !row["exit"].is_null())
                {
                    sample(domain, &data);
                    return row.clone();
                }
            }
            assert!(Instant::now() < deadline, "{domain}: {data}");
            thread::sleep(Duration::from_millis(20));
        }
    };

    let invalid = attach(json!({"domain_id":"invalid_probe","command":""}));
    sample("invalid spec", &invalid);
    assert_eq!(invalid["error"], "invalid_spec");
    assert_eq!(invalid["diagnostics"]["stage"], "validation");
    assert!(invalid["diagnostics"]["pid"].is_null());
    let missing = attach(json!({"domain_id":"missing_probe","command":root.path().join("absent")}));
    sample("missing executable", &missing);
    assert_eq!(missing["error"], "spawn_failed");
    assert_eq!(missing["diagnostics"]["stage"], "process_spawn");
    assert_eq!(
        missing["diagnostics"]["first_fault"]["details"]["error_chain"][0]["kind"],
        "NotFound"
    );
    assert_eq!(missing["diagnostics"]["output_status"], "no_process");

    let (dependency, silent) = thread::scope(|scope| {
        let dependency = scope.spawn(|| {
            let mut input = spec(
                "dep_probe",
                r#"import os, sys, time
for i in range(2000):
    print("flood", file=sys.stderr)
print("long-line:" + ("x" * 1536), file=sys.stderr)
sys.stderr.buffer.write(b"stderr-probe \xff\n")
print("token count: 4", file=sys.stderr)
print(os.environ["FIXTURE_TOKEN"], file=sys.stderr)
print("stdout-probe")
time.sleep(.7)
import missing_kernel42_fixture
"#,
            );
            input["env"] = json!({"FIXTURE_TOKEN":"fixture-value-9123"});
            attach(input)
        });
        let silent = scope.spawn(|| {
            attach(spec(
                "silent_probe",
                "import sys,time; time.sleep(.4); sys.exit(23)",
            ))
        });
        (dependency.join().unwrap(), silent.join().unwrap())
    });
    for reply in [&dependency, &silent] {
        sample("attach receipt", reply);
        assert_eq!(reply["ok"], true);
        assert!(reply["data"]["pid"].as_u64().is_some());
        assert!(reply.get("diagnostics").is_none());
    }
    let dep = failure("dep_probe", &dependency["data"]["operation_id"]);
    let silent = failure("silent_probe", &silent["data"]["operation_id"]);
    assert_eq!(silent["exit"]["code"], 23, "{silent}");
    assert_eq!(silent["output_status"], "not_observed");
    assert_eq!(silent["ipc_connected"], json!({"tx":false,"rx":false}));
    assert_ne!(silent["generation"], dep["generation"]);
    assert_eq!(dep["stderr_omitted"], true);
    let stderr = dep["stderr_tail"].to_string();
    assert!(stderr.contains("missing_kernel42_fixture"), "{dep}");
    assert!(stderr.contains("stderr-probe �"), "{dep}");
    assert!(stderr.contains("truncated subprocess line"), "{dep}");
    assert!(stderr.contains("[redacted]"), "{dep}");
    assert!(!dep.to_string().contains("fixture-value-9123"), "{dep}");
    assert!(!stderr.contains("token count: 4"), "{dep}");
    assert_eq!(dep["stdout_tail"], json!(["stdout-probe"]));

    let expected_long = format!("long-line:{}", "x".repeat(1536));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let public = host
            .logger()
            .query_logs_filtered(16, None, Some("SUBPROCESS"), None, None, None, Some("dep_probe"))
            .unwrap();
        if public.iter().any(|row| row.message == expected_long)
            && public.iter().any(|row| row.message == "token count: 4")
            && public.iter().any(|row| row.message == "stderr-probe �")
        {
            break;
        }
        assert!(Instant::now() < deadline, "Logger did not retain all fixture lines");
        thread::sleep(Duration::from_millis(20));
    }

    let wrong_registration = format!(
        r#"{IPC_OPEN}
import json, time
r=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb')
f={{"frame_type":"send","seq":1,"targets":["kernel.registry"],"message_type":"RegisterHandlers","params":{{"handlers":"invalid"}},"data":{{}}}}
w.write(json.dumps(f).encode() + b"\n")
time.sleep(.5)
sys.exit(31)
"#
    );
    let rejected = attach(spec("registration_probe", &wrong_registration));
    let registration = failure("registration_probe", &rejected["data"]["operation_id"]);
    assert_eq!(
        registration["first_fault"]["stage"], "registration",
        "{registration}"
    );
    assert_eq!(registration["exit"]["code"], 31, "{registration}");

    let ipc_failure = format!(
        r#"{IPC_OPEN}
import time
r=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb')
w.write(b"\xff\n")
time.sleep(60)
"#
    );
    let ipc = attach(spec("ipc_probe", &ipc_failure));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = snapshot("ipc_probe");
        let found = snapshot["data"]["diagnostics"]["failures"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| {
                row["operation_id"] == ipc["data"]["operation_id"] && row["stage"] == "rx_read"
            });
        if let Some(row) = found {
            sample("transport read failure", row);
            assert_eq!(row["first_fault"]["details"]["kind"], "InvalidData");
            assert_eq!(row["ipc_connected"], json!({"tx":true,"rx":true}));
            break;
        }
        assert!(Instant::now() < deadline, "{snapshot}");
        thread::sleep(Duration::from_millis(20));
    }

    let serving = format!(
        "{IPC_OPEN}\nimport time\nr=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb'); print('old-only',file=sys.stderr,flush=True); time.sleep(60)"
    );
    let old = attach(spec("candidate_probe", &serving));
    let startup = format!(
        r#"{IPC_OPEN}
import time
r=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb')
print("candidate-only",file=sys.stderr,flush=True)
time.sleep(.3)
w.write(b'{{"frame_type":"ready","error":"initialization fixture rejected"}}\n')
time.sleep(.4)
"#
    );
    let candidate = call(
        json!({"op":"update","domain":"candidate_probe","spec":spec("candidate_probe",&startup)}),
    );
    sample("update rollback", &candidate);
    assert_eq!(candidate["error"], "update_failed");
    assert_eq!(
        candidate["diagnostics"]["first_fault"]["stage"],
        "application_startup"
    );
    assert_eq!(
        candidate["diagnostics"]["stderr_tail"],
        json!(["candidate-only"])
    );
    assert_ne!(candidate["diagnostics"]["pid"], old["data"]["pid"]);
    assert_eq!(
        snapshot("candidate_probe")["data"]["pid"],
        old["data"]["pid"]
    );
    let timeout = call(
        json!({"op":"update","domain":"candidate_probe","timeout_ms":300,
        "spec":spec("candidate_probe","import time;time.sleep(60)")}),
    );
    sample("registration timeout", &timeout);
    assert_eq!(timeout["diagnostics"]["stage"], "registration_timeout");
    assert_eq!(
        snapshot("candidate_probe")["data"]["pid"],
        old["data"]["pid"]
    );
    let detached = call(json!({"op":"detach","domain":"candidate_probe"}));
    assert_eq!(detached["data"]["was_running"], true);
    assert_eq!(snapshot("candidate_probe")["error"], "unknown_domain");

    let dir = root.path().join("restart");
    fs::create_dir(&dir).unwrap();
    let restart_child = format!(
        "{IPC_OPEN}\nimport time\nr=_ipc('ATELIER_IPC_IN','rb'); w=_ipc('ATELIER_IPC_OUT','wb'); time.sleep(.3);sys.exit(32)"
    );
    let mut restarting = spec("restart_probe", &restart_child);
    restarting["auto_restart"] = json!(true);
    restarting["restart_delay_ms"] = json!(2000);
    restarting["max_restarts"] = json!(1);
    restarting["working_dir"] = json!(dir);
    let started = attach(restarting);
    failure("restart_probe", &started["data"]["operation_id"]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while snapshot("restart_probe")["data"]["pid"].is_number() {
        assert!(Instant::now() < deadline, "restart process was not reaped");
        thread::sleep(Duration::from_millis(10));
    }
    fs::remove_dir(dir).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let data = snapshot("restart_probe");
        let rows = data["data"]["diagnostics"]["failures"].as_array().unwrap();
        if let Some(restart) = rows.iter().find(|row| row["operation"] == "auto_restart") {
            sample("automatic restart", &data);
            assert_eq!(restart["stage"], "process_spawn");
            assert!(restart["pid"].is_null());
            assert_ne!(restart["operation_id"], started["data"]["operation_id"]);
            break;
        }
        assert!(Instant::now() < deadline, "{data}");
        thread::sleep(Duration::from_millis(30));
    }

    let operator = host.attach_domain("diagnostic_operator");
    operator.send(
        vec!["kernel.supervisor".into()],
        "RestartDomain",
        json!({"domain":"restart_probe"}),
        json!({}),
    );
    let restart = loop {
        if let atelier_kernel::KernelToDomainFrame::Receipt(receipt) =
            operator.recv_frame_timeout(Duration::from_secs(5)).unwrap()
        {
            if receipt.status.is_terminal() {
                break receipt;
            }
        }
    };
    assert_eq!(
        restart.status,
        atelier_kernel::ContractStatus::ExecutionFailed
    );
    let data = restart.data.unwrap();
    sample("manual restart", &data);
    assert_eq!(data["error"], "restart_failed");
    assert_eq!(data["diagnostics"]["stage"], "validation");
    assert!(data["diagnostics"].get("stderr_tail").is_none());
    assert!(data["diagnostics"]["operation_id"].is_string());
    assert_eq!(
        control::client::request(&name, None, json!({"op":"snapshot","domain":"dep_probe"}))
            .unwrap()["error"],
        "unauthorized"
    );
    channel.close();
}
