//! Control-plane `detach` must truly unload a domain (not leave a ghost `stopped` entry).

use atelier_kernel::frontend::control;
use atelier_kernel::AtelierKernel;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::Child;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
type PipeConn = std::fs::File;
#[cfg(unix)]
type PipeConn = std::os::unix::net::UnixStream;

#[cfg(windows)]
fn open_pipe(path: &str) -> std::io::Result<PipeConn> {
    std::fs::OpenOptions::new().read(true).write(true).open(path)
}

#[cfg(unix)]
fn open_pipe(path: &str) -> std::io::Result<PipeConn> {
    std::os::unix::net::UnixStream::connect(path)
}

struct Cleanup(std::path::PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Observe actual fixture-child exit and report elapsed time separately from
/// successful completion. Periodic diagnostics never determine test success.
pub(super) struct ProgressWatch {
    started: Instant,
    last_report: Instant,
    logs: Vec<PathBuf>,
}

impl ProgressWatch {
    pub(super) fn new(logs: Vec<PathBuf>) -> Self {
        let now = Instant::now();
        Self { started: now, last_report: now, logs }
    }

    pub(super) fn diagnostics(&self) -> String {
        self.logs.iter().map(|path| format!(
            "\n{}:\n{}",
            path.display(),
            std::fs::read_to_string(path).unwrap_or_else(|error| format!("log unavailable: {error}"))
        )).collect::<Vec<_>>().join("")
    }

    pub(super) fn observe(
        &mut self,
        child: Option<&mut Child>,
        state: impl Into<String>,
        waiting_for: &str,
    ) {
        if let Some(child) = child {
            if let Some(status) = child.try_wait().expect("inspect fixture child") {
                panic!(
                    "fixture child exited ({status}) while waiting for {waiting_for} after {:?}{}",
                    self.started.elapsed(), self.diagnostics()
                );
            }
        }
        if self.last_report.elapsed() >= Duration::from_secs(30) {
            self.last_report = Instant::now();
            eprintln!(
                "[fixture waiting] {waiting_for}; last observed state: {}; elapsed {:?}",
                state.into(), self.started.elapsed()
            );
        }
    }

    pub(super) fn completed(&self, what: &str) {
        eprintln!("[fixture timing] {what}: {:?}", self.started.elapsed());
    }
}

fn transient_connect_error(error: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    if matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::ConnectionRefused | ErrorKind::WouldBlock | ErrorKind::Interrupted
    ) {
        return true;
    }
    // A named-pipe server may be installing the next listening instance.
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(231 | 232 | 233)) {
        return true;
    }
    false
}

pub(super) struct ControlClient {
    reader: BufReader<PipeConn>,
    writer: PipeConn,
    seq: u64,
}

impl ControlClient {
    fn host_path(name: &str) -> String {
        if cfg!(windows) {
            format!(r"\\.\pipe\{name}")
        } else {
            format!("/tmp/{name}.sock")
        }
    }

    pub(super) fn for_host(name: &str) -> Self {
        let mut client = Self::connect(&Self::host_path(name));
        assert_eq!(client.call("hello", json!({}))["ok"], true);
        client
    }

    pub(super) fn for_child(name: &str, child: &mut Child, logs: Vec<PathBuf>) -> Self {
        let ready = Instant::now();
        let path = Self::host_path(name);
        let mut client = Self::connect_child(&path, child, logs);
        let hello = client.call("hello", json!({}));
        assert_eq!(hello["ok"], true, "control handshake rejected: {hello}");
        assert_eq!(hello["data"]["pid"], json!(child.id()), "wrong fixture host");
        eprintln!("[fixture timing] control handshake with {path}: {:?}", ready.elapsed());
        client
    }

    fn connect_child(path: &str, child: &mut Child, logs: Vec<PathBuf>) -> Self {
        Self::connect_with(path, Some(child), logs)
    }

    fn connect(path: &str) -> Self {
        Self::connect_with(path, None, Vec::new())
    }

    fn connect_with(path: &str, mut child: Option<&mut Child>, logs: Vec<PathBuf>) -> Self {
        let mut watch = ProgressWatch::new(logs);
        let stream = loop {
            match open_pipe(path) {
                Ok(stream) => {
                    watch.completed(&format!("control endpoint {path}"));
                    break stream;
                }
                Err(error) if transient_connect_error(&error) => {
                    watch.observe(child.as_deref_mut(), error.to_string(), &format!("control pipe {path}"));
                    thread::sleep(Duration::from_millis(25));
                }
                Err(error) => panic!("control pipe {path} rejected connection: {error}{}", watch.diagnostics()),
            }
        };
        let writer = stream.try_clone().expect("clone control pipe");
        Self {
            reader: BufReader::new(stream),
            writer,
            seq: 0,
        }
    }

    pub(super) fn call(&mut self, op: &str, body: Value) -> Value {
        self.send(op, body);
        self.receive()
    }

    fn send(&mut self, op: &str, mut body: Value) {
        self.seq += 1;
        let id = self.seq;
        let obj = body.as_object_mut().expect("body must be JSON object");
        obj.insert("id".into(), json!(id));
        obj.insert("op".into(), json!(op));
        let line = format!("{}\n", serde_json::to_string(&body).unwrap());
        self.writer.write_all(line.as_bytes()).unwrap();
        self.writer.flush().unwrap();
    }

    fn receive(&mut self) -> Value {
        let mut resp_line = String::new();
        self.reader.read_line(&mut resp_line).unwrap();
        let resp: Value = serde_json::from_str(&resp_line).unwrap();
        assert_eq!(resp["id"], json!(self.seq));
        resp
    }
}

#[test]
fn persistent_assembly_waits_for_ready_and_preserves_the_last_commit_on_errors() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let db_path = root.join("kernel.db");
    let script = root.join("domain.py");
    std::fs::write(&script, r#"
import asyncio, os
from pathlib import Path
from atelier_sdk import AtelierDomain
d = AtelierDomain("assembly")
@d.handler("read", {
    "purpose":"Report which spec was started", "version":1,
    "messages":[{"message_type":"read","params_schema":{"const":{}},
                 "data_schema":{"const":{}}, "result_schema":{"type":"string"},
                 "example":{"params":{},"data":{},"result":"old"}}]
})
def read(msg):
    return os.environ["ASSEMBLY_PROBE_VERSION"]
async def start():
    Path(__file__).with_name("entered").touch()
    while not Path(__file__).with_name("ready").exists():
        await asyncio.sleep(0.01)
    if os.environ.get("ASSEMBLY_STARTUP_ERROR"):
        raise RuntimeError("fixture startup failed")
asyncio.run(d.run_async(on_start=start))
"#).unwrap();

    let open = || Arc::new(AtelierKernel::open_with_db_and_root(&db_path, root.join("files")).unwrap());
    let kernel = open();
    let db = rusqlite::Connection::open(&db_path).unwrap();
    let stored = || {
        db.query_row(
            "SELECT json_extract(spec_json, '$.env.ASSEMBLY_PROBE_VERSION')
             FROM kernel_domain_assembly WHERE domain_id = 'assembly'",
            [],
            |row| row.get::<_, String>(0),
        ).ok()
    };
    let spec = |v: &str| json!({
        "domain_id":"assembly", "command":"python3", "args":[script],
        "auto_restart":false,
        "env":{"PYTHONPATH":format!("{}/tests/ffi/python", env!("CARGO_MANIFEST_DIR")),
               "ASSEMBLY_PROBE_VERSION":v, "PRIVATE_ENV_FIXTURE":"unpublished-fixture-secret"}
    });
    let until = |predicate: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !predicate() {
            assert!(Instant::now() < deadline, "fixture did not converge");
            thread::sleep(Duration::from_millis(15));
        }
    };
    let pipe = format!("assembly-{}", uuid::Uuid::new_v4().simple());
    let channel = control::spawn(&kernel, &pipe, None).unwrap();
    let mut client = ControlClient::for_host(&pipe);
    let mut other = ControlClient::for_host(&pipe);
    let response = client.call("attach", json!({"spec":spec("cancelled")}));
    assert_eq!(response["data"]["assembly_status"], "pending");
    until(&|| root.join("entered").exists());
    thread::sleep(Duration::from_millis(5200));
    assert_eq!(other.call("snapshot", json!({"domain":"assembly"}))["data"]["pid"], response["data"]["pid"]);
    assert_eq!(stored(), None);
    assert!(kernel.router().active_routes().is_empty());
    assert_eq!(other.call("detach", json!({"domain":"assembly"}))["ok"], true);
    assert_eq!(stored(), None);

    std::fs::write(root.join("ready"), "").unwrap();
    let mut fails = spec("failed");
    fails["env"]["ASSEMBLY_STARTUP_ERROR"] = json!("1");
    assert_eq!(client.call("attach", json!({"spec":fails}))["ok"], true);
    until(&|| kernel.supervisor().get_pid("assembly").is_none());
    assert_eq!(stored(), None);

    db.execute_batch(
        "CREATE TRIGGER assembly_insert_failure BEFORE INSERT ON kernel_domain_assembly
         BEGIN SELECT RAISE(ABORT, 'fixture'); END;"
    ).unwrap();
    assert_eq!(client.call("attach", json!({"spec":spec("not-committed")}))["ok"], true);
    until(&|| kernel.supervisor().get_pid("assembly").is_none());
    assert_eq!(stored(), None);
    db.execute_batch("DROP TRIGGER assembly_insert_failure").unwrap();
    assert_eq!(client.call("attach", json!({"spec":spec("old")}))["ok"], true);
    until(&|| kernel.router().active_routes().iter().any(|r| r == "assembly.read"));
    assert_eq!(stored().as_deref(), Some("old"));
    let old_pid = kernel.supervisor().get_pid("assembly").unwrap();
    assert_eq!(other.call("attach", json!({"spec":spec("duplicate")}))["error"], "already_attached");
    let malformed = client.call("attach", json!({
        "spec":{"domain_id":"invalid","command":"python3","env":"unpublished-fixture-secret"}
    }));
    assert_eq!(malformed["error"], "invalid_spec");
    assert!(!malformed.to_string().contains("unpublished-fixture-secret"));

    let peer_db = root.join("peer.db");
    let peer = AtelierKernel::open_with_db_and_root(&peer_db, root.join("peer-files")).unwrap();
    assert!(peer.supervisor().list_specs().is_empty());
    peer.spawn_process_domain(serde_json::from_value(spec("isolated")).unwrap()).unwrap();
    until(&|| peer.router().active_routes().iter().any(|r| r == "assembly.read"));
    assert_eq!(peer.supervisor().get_spec("assembly").unwrap().env["ASSEMBLY_PROBE_VERSION"], "isolated");
    assert_eq!(stored().as_deref(), Some("old"));
    drop(peer);

    db.execute_batch(
        "CREATE TRIGGER assembly_write_failure BEFORE UPDATE ON kernel_domain_assembly
         BEGIN SELECT RAISE(ABORT, 'fixture'); END;"
    ).unwrap();
    let failed = client.call("update", json!({"domain":"assembly","spec":spec("new")}));
    assert_eq!(failed["error"], "assembly_persistence_failed", "{failed}");
    assert_eq!(kernel.supervisor().get_pid("assembly"), Some(old_pid));
    assert_eq!(stored().as_deref(), Some("old"));
    db.execute_batch("DROP TRIGGER assembly_write_failure").unwrap();

    let updated = client.call("update", json!({"domain":"assembly","spec":spec("new")}));
    assert_eq!(updated["ok"], true, "{updated}");
    assert_eq!(stored().as_deref(), Some("new"));
    assert!(!other.call("snapshot", json!({"domain":"assembly"})).to_string().contains("unpublished-fixture-secret"));
    db.execute_batch(
        "CREATE TRIGGER assembly_delete_failure BEFORE DELETE ON kernel_domain_assembly
         BEGIN SELECT RAISE(ABORT, 'fixture'); END;"
    ).unwrap();
    let failed = client.call("detach", json!({"domain":"assembly"}));
    assert_eq!(failed["error"], "assembly_persistence_failed", "{failed}");
    assert_eq!(kernel.supervisor().get_pid("assembly"), None);
    assert_eq!(stored().as_deref(), Some("new"));
    db.execute_batch("DROP TRIGGER assembly_delete_failure").unwrap();
    let retried = client.call("detach", json!({"domain":"assembly"}));
    assert_eq!(retried["ok"], true, "{retried}");
    assert_eq!(retried["data"]["was_running"], false);
    assert_eq!(stored(), None);
    let from_stopped = client.call("update", json!({"domain":"assembly","spec":spec("new")}));
    assert_eq!(from_stopped["ok"], true, "{from_stopped}");
    assert_eq!(from_stopped["data"]["status"], "started");
    assert_eq!(stored().as_deref(), Some("new"));
    drop(other);
    drop(client);
    channel.close();
    drop(kernel);

    let saved_script = root.join("domain.saved");
    std::fs::rename(&script, &saved_script).unwrap();
    let failed_recovery = open();
    until(&|| failed_recovery.supervisor().get_pid("assembly").is_none());
    assert_eq!(stored().as_deref(), Some("new"));
    assert!(failed_recovery.router().active_routes().is_empty());
    drop(failed_recovery);
    std::fs::rename(&saved_script, &script).unwrap();

    let restored = open();
    until(&|| restored.router().active_routes().iter().any(|r| r == "assembly.read"));
    assert_eq!(restored.supervisor().get_spec("assembly").unwrap().env["ASSEMBLY_PROBE_VERSION"], "new");
    assert!(restored.supervisor().detach_process_domain("assembly"));
    assert_eq!(stored(), None);
    drop(restored);
    assert!(open().supervisor().list_specs().is_empty());
}

#[test]
fn control_serves_more_than_sixteen_concurrent_sessions_and_closes_them() {
    let kernel = Arc::new(AtelierKernel::new_in_memory().unwrap());
    let id = uuid::Uuid::new_v4().simple();
    let channel = control::spawn(
        &kernel,
        &format!("control-capacity-{id}"),
        Some("fixture".into()),
    )
    .unwrap();
    let path = channel.path().to_owned();
    let connect = |path: &str| {
        let mut client = ControlClient::connect(path);
        assert_eq!(
            client.call("hello", json!({"token": "fixture"}))["ok"],
            true
        );
        client
    };
    let mut sessions: Vec<_> = (0..16).map(|_| connect(&path)).collect();
    assert_eq!(sessions[0].call("ping", json!({}))["data"]["pong"], true);

    let (tx, rx) = std::sync::mpsc::channel();
    let challenger_path = path.clone();
    let waiting = thread::spawn(move || {
        let mut client = ControlClient::connect(&challenger_path);
        let response = client.call("hello", json!({"token": "fixture"}));
        let _ = tx.send(response);
        client
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap()["ok"], true);
    sessions.push(waiting.join().unwrap());
    for _ in 0..24 {
        let mut client = connect(&path);
        assert_eq!(client.call("ping", json!({}))["data"]["pong"], true);
    }

    // The host can shut down with both an idle listener and live sessions.
    drop(kernel);
    channel.close();
    assert_control_closed(&path, sessions);
}

fn assert_control_closed(path: &str, sessions: Vec<ControlClient>) {
    for mut client in sessions {
        let read = client.reader.read_line(&mut String::new());
        assert!(
            matches!(read, Ok(0))
                || read.is_err_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
        );
    }
    assert!(open_pipe(path).is_err());
    #[cfg(unix)]
    assert!(!std::path::Path::new(path).exists());
}

#[cfg(windows)]
fn sleeper_cmd() -> (String, Vec<String>) {
    (
        "powershell".into(),
        vec![
            "-NoProfile".into(),
            "-Command".into(),
            "Start-Sleep 60".into(),
        ],
    )
}

#[cfg(unix)]
fn sleeper_cmd() -> (String, Vec<String>) {
    ("sh".into(), vec!["-c".into(), "sleep 60".into()])
}

#[test]
fn control_host_stop_closes_sessions_and_reaps_attached_domain() {
    use std::process::{Child, Command, Stdio};

    struct Host(Child);
    impl Drop for Host {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let name = format!("control-exit-{}", uuid::Uuid::new_v4().simple());
    let dir = Cleanup(std::env::temp_dir().join(&name));
    std::fs::create_dir(&dir.0).unwrap();
    #[cfg(unix)]
    let path = format!("/tmp/{name}.sock");
    #[cfg(windows)]
    let path = format!(r"\\.\pipe\{name}");
    let mut host = Host(
        Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
            .current_dir(&dir.0)
            .args([
                "--control-pipe",
                &name,
                "--control-token",
                "fixture",
                "--db",
                "kernel.db",
                "--root",
                "data",
            ])
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(dir.0.join("stdout.log")).unwrap())
            .stderr(std::fs::File::create(dir.0.join("stderr.log")).unwrap())
            .spawn()
            .unwrap(),
    );
    let mut client = ControlClient::connect_child(
        &path, &mut host.0, vec![dir.0.join("stdout.log"), dir.0.join("stderr.log")]
    );
    assert_eq!(
        client.call("hello", json!({"token": "fixture"}))["ok"],
        true
    );
    let mut second = ControlClient::connect(&path);
    assert_eq!(
        second.call("hello", json!({"token": "fixture"}))["ok"],
        true
    );
    let (command, args) = sleeper_cmd();
    let spec = json!({"spec": {
        "domain_id": "fixture", "command": command, "args": args, "auto_restart": false,
    }});
    client.send("attach", spec.clone());
    second.send("attach", spec);
    let first = client.receive();
    let second_reply = second.receive();
    let (attached, duplicate) = if first["ok"] == true {
        (first, second_reply)
    } else {
        (second_reply, first)
    };
    assert_eq!(duplicate["error"], "already_attached");
    let pid = attached["data"]["pid"].as_u64().expect("fixture attached") as u32;
    assert!(super::process_tree::alive(pid));
    assert_eq!(
        client.call("list", json!({}))["data"]["domains"][0]["pid"],
        pid
    );

    second.send(
        "update",
        json!({
            "domain": "fixture", "timeout_ms": 60000, "spec": {
                "domain_id": "fixture", "command": if cfg!(windows) { "python" } else { "python3" },
                "args": ["-c", "import os,time; from pathlib import Path; p=Path(os.environ['PROBE_DIR'])/'candidate.tmp'; p.write_text(str(os.getpid())); p.replace(p.with_suffix('.pid')); time.sleep(60)"],
                "env":{"PROBE_DIR": &dir.0}, "auto_restart": false,
            },
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let candidate_pid = loop {
        if let Ok(pid) = std::fs::read_to_string(dir.0.join("candidate.pid")) {
            break pid.parse::<u32>().unwrap();
        }
        assert!(Instant::now() < deadline, "update candidate did not start");
        thread::sleep(Duration::from_millis(20));
    };
    assert!(super::process_tree::alive(candidate_pid));

    #[cfg(windows)]
    super::shutdown::signal_headless_stop(host.0.id());
    #[cfg(unix)]
    assert_eq!(
        unsafe { libc::kill(host.0.id() as libc::pid_t, libc::SIGTERM) },
        0
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = host.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "control host did not exit");
        thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "{status}");
    assert!(!super::process_tree::alive(pid));
    assert!(!super::process_tree::alive(candidate_pid));
    assert_control_closed(&path, vec![client, second]);
}

#[test]
fn control_detach_unloads_domain_from_supervisor_router_and_observer() {
    let kernel = Arc::new(AtelierKernel::new_in_memory().unwrap());
    kernel.logger().set_console_enabled(false);

    let pipe_name = format!(
        "atelier-detach-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let channel = control::spawn(&kernel, &pipe_name, None).unwrap();

    let mut client = ControlClient::connect(channel.path());
    assert_eq!(client.call("hello", json!({}))["ok"], json!(true));

    let (cmd, args) = sleeper_cmd();
    let spec = json!({
        "domain_id": "ephemeral_probe",
        "command": cmd,
        "args": args,
        "auto_restart": false,
    });

    // 1. Attach domain and verify it is visible across supervisor, router, and observer snapshot.
    let attached = client.call("attach", json!({ "spec": spec }));
    assert_eq!(attached["ok"], json!(true), "attach failed: {attached}");
    assert!(kernel.supervisor().get_spec("ephemeral_probe").is_some());
    assert!(kernel
        .router()
        .all_domains()
        .iter()
        .any(|(id, _, _)| id == "ephemeral_probe"));

    let list_before = client.call("list", json!({}));
    assert!(list_before["data"]["domains"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["domain_id"] == "ephemeral_probe"));

    let obs_before = kernel.observer().domain_state_snapshot();
    let rev_before = obs_before.details.as_ref().unwrap()["revision"].as_u64().unwrap();
    assert!(obs_before.details.as_ref().unwrap()["domains"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["domain_id"] == "ephemeral_probe"));

    // 2. Detach domain and verify it is completely unloaded (no ghost `stopped` entry).
    let detached = client.call("detach", json!({ "domain": "ephemeral_probe" }));
    assert_eq!(detached["ok"], json!(true), "detach failed: {detached}");
    assert_eq!(detached["data"]["was_running"], json!(true));

    assert!(kernel.supervisor().get_spec("ephemeral_probe").is_none());
    assert!(kernel.supervisor().list_specs().is_empty());
    assert!(!kernel
        .router()
        .all_domains()
        .iter()
        .any(|(id, _, _)| id == "ephemeral_probe"));

    let list_after = client.call("list", json!({}));
    assert!(list_after["data"]["domains"].as_array().unwrap().is_empty());

    let snap_after = client.call("snapshot", json!({}));
    assert!(snap_after["data"]["domains"].as_array().unwrap().is_empty());

    let obs_after = kernel.observer().domain_state_snapshot();
    let rev_after = obs_after.details.as_ref().unwrap()["revision"].as_u64().unwrap();
    assert!(rev_after > rev_before, "observer revision must advance on unload");
    assert!(!obs_after.details.as_ref().unwrap()["domains"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["domain_id"] == "ephemeral_probe"));

    // 3. Second detach reports unknown_domain (fully gone).
    let detach_again = client.call("detach", json!({ "domain": "ephemeral_probe" }));
    assert_eq!(detach_again["ok"], json!(false));
    assert_eq!(detach_again["error"], json!("unknown_domain"));

    // 4. Re-attach, explicitly stop, then unload the stopped domain.
    let reattached = client.call("attach", json!({ "spec": spec }));
    assert_eq!(reattached["ok"], json!(true), "re-attach failed: {reattached}");
    assert!(kernel.supervisor().stop_process_domain("ephemeral_probe"));
    let detached2 = client.call("detach", json!({ "domain": "ephemeral_probe" }));
    assert_eq!(detached2["ok"], json!(true));
    assert_eq!(detached2["data"]["domain"], "ephemeral_probe");
    assert_eq!(detached2["data"]["was_running"], false);
    uuid::Uuid::parse_str(detached2["data"]["operation_id"].as_str().unwrap()).unwrap();
    assert!(kernel.supervisor().get_spec("ephemeral_probe").is_none());

    channel.stop();
}

fn run_binary(args: &[&str], token: Option<&str>) -> std::process::Output {
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_atelier-kernel"));
    child.env_remove("ATELIER_CONTROL_TOKEN");
    if let Some(token) = token {
        child.env("ATELIER_CONTROL_TOKEN", token);
    }
    let mut child = child
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Read;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    thread::scope(|scope| {
        let stdout = scope.spawn(move || {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).unwrap();
            bytes
        });
        let stderr = scope.spawn(move || {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes).unwrap();
            bytes
        });
        let deadline = Instant::now() + Duration::from_secs(15);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("CLI timed out: {args:?}");
            }
            thread::sleep(Duration::from_millis(10));
        };
        std::process::Output {
            status,
            stdout: stdout.join().unwrap(),
            stderr: stderr.join().unwrap(),
        }
    })
}

#[test]
fn control_cli_help_requires_no_runtime_or_token() {
    for (path, expected) in [
        (vec!["--help"], "control <OP>"),
        (vec!["control", "--help"], "snapshot"),
        (vec!["control", "hello", "--help"], "kernel_version"),
        (vec!["control", "ping", "--help"], "uptime_ms"),
        (vec!["control", "attach", "--help"], "--spec"),
        (vec!["control", "detach", "--help"], "was_running"),
        (vec!["control", "update", "worker", "-help"], "--timeout-ms"),
        (vec!["control", "list", "--help"], "domain_id"),
        (vec!["control", "snapshot", "--help"], "emitted/dropped"),
        (vec!["call", "--help"], "terminal receipt"),
    ] {
        let output = run_binary(&path, None);
        assert!(output.status.success(), "{path:?}: {output:?}");
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains(expected) && !help.contains(r"\n"), "{help}");
    }
}

#[test]
fn control_cli_help_prints_valid_process_spec_and_current_defaults() {
    for op in ["attach", "update"] {
        let output = run_binary(&["control", op, "--help"], None);
        assert!(output.status.success());
        let help = String::from_utf8(output.stdout).unwrap().replace("\r\n", "\n");
        let example = help.split("\n{\n").nth(1).unwrap().split("\n}").next().unwrap();
        let spec: atelier_kernel::DomainProcessSpec =
            serde_json::from_str(&format!("{{{example}}}")).unwrap();
        assert_eq!(spec.domain_id, "worker");
        assert_eq!(spec.command, "python3");
        let max = spec.max_restarts.map_or_else(|| "null".into(), |n| n.to_string());
        assert!(help.contains(&format!("(default: {}).", spec.auto_restart)));
        assert!(help.contains(&format!("(default: {max};")));
        assert!(help.contains(&format!("(default: {}).", spec.restart_delay_ms)));
        let ports = help.lines().map(str::trim).find(|line| line.starts_with("[{")).unwrap();
        let with_ports: atelier_kernel::DomainProcessSpec = serde_json::from_value(json!({
            "domain_id": spec.domain_id, "command":spec.command,
            "ports": serde_json::from_str::<Value>(ports).unwrap()
        })).unwrap();
        assert_eq!(with_ports.ports[0].name, "http");
        assert_eq!(with_ports.ports[0].listen, "127.0.0.1:8080".parse().unwrap());
    }
}

#[test]
fn control_cli_attach_parameters_persist_and_override_file() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("kernel.db");
    let files = dir.path().join("files");
    let script = dir.path().join("worker.py");
    std::fs::write(&script, r#"
import asyncio, os, sys
from pathlib import Path
from atelier_sdk import AtelierDomain
d = AtelierDomain(os.environ["FIXTURE_DOMAIN"])
Path(__file__).with_name(os.environ["FIXTURE_DOMAIN"] + ".observed").write_text(
    sys.argv[1] + ":" + os.environ["FIXTURE_VALUE"])
@d.handler("probe", {
    "purpose":"Verify the submitted process arguments",
    "version":1,
    "messages":[{"message_type":"probe","params_schema":{"const":{}},
        "data_schema":{"const":{}},"result_schema":{"type":"string"},
        "example":{"params":{},"data":{},"result":"ok"}}]
})
def probe(msg):
    return sys.argv[1] + ":" + os.environ["FIXTURE_VALUE"]
asyncio.run(d.run_async())
"#).unwrap();
    let pipe = format!("cli-attach-{}", uuid::Uuid::new_v4().simple());
    let open = || Arc::new(AtelierKernel::open_with_db_and_root(&db, &files).unwrap());
    let cli = |args: &[&str]| {
        let output = run_binary(&[&["control"][..], args, &["--pipe", &pipe][..]].concat(), None);
        let reply: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{args:?}: {error}: {output:?}"));
        assert_eq!(reply["ok"], json!(output.status.success()));
        reply
    };
    let root = format!("PYTHONPATH={}/tests/ffi/python", env!("CARGO_MANIFEST_DIR"));
    let kernel = open();
    let channel = control::spawn(&kernel, &pipe, None).unwrap();
    let script = script.to_str().unwrap();
    let direct = cli(&["attach", "--domain-id", "direct", "--command", "python3",
        "--arg", "-u", "--arg", script, "--arg", "--help",
        "--env", &root, "--env", "FIXTURE_DOMAIN=direct", "--env", "FIXTURE_VALUE=direct",
        "--auto-restart", "false", "--max-restarts", "null", "--restart-delay-ms", "17"]);
    assert_eq!(direct["ok"], true, "{direct}");
    let spec_file = dir.path().join("one-time.json");
    std::fs::write(&spec_file, json!({
        "domain_id":"wrong", "command":"not-an-executable", "args":["wrong"],
        "env":{"FIXTURE_DOMAIN":"wrong","FIXTURE_VALUE":"wrong"},
        "auto_restart": false, "restart_delay_ms":31
    }).to_string()).unwrap();
    let mixed = cli(&["attach", "--spec", spec_file.to_str().unwrap(),
        "--domain-id", "mixed", "--command", "python3", "--arg", "-u",
        "--arg", script, "--arg", "override", "--env", &root,
        "--env", "FIXTURE_DOMAIN=mixed", "--env", "FIXTURE_VALUE=override"]);
    assert_eq!(mixed["ok"], true, "{mixed}");
    let invalid = cli(&["attach", "--domain-id", "bad", "--command", "python3",
        "--env", "ATELIER_IPC_BAD=1"]);
    assert_eq!(invalid["error"], "invalid_spec", "{invalid}");
    let until_active = |host: &AtelierKernel| {
        let mut watch = ProgressWatch::new(Vec::new());
        loop {
            let routes = host.router().active_routes();
            if routes.iter().any(|r| r == "direct.probe") && routes.iter().any(|r| r == "mixed.probe") {
                break;
            }
            watch.observe(None, format!("{routes:?}"), "direct and mixed assembly commit");
            assert!(watch.started.elapsed() < Duration::from_secs(120), "fixture stalled: {routes:?}");
            thread::sleep(Duration::from_millis(15));
        }
    };
    let check = |host: &AtelierKernel| {
        let direct = host.supervisor().get_spec("direct").unwrap();
        let mixed = host.supervisor().get_spec("mixed").unwrap();
        assert_eq!(direct.args, ["-u", script, "--help"]);
        assert_eq!(mixed.args, ["-u", script, "override"]);
        assert_eq!(mixed.env["FIXTURE_VALUE"], "override");
        assert_eq!(direct.env["FIXTURE_VALUE"], "direct");
        assert!(!direct.auto_restart && !mixed.auto_restart);
        assert_eq!(direct.max_restarts, None);
        assert_eq!(direct.restart_delay_ms, 17);
        assert_eq!(mixed.restart_delay_ms, 31);
        assert_eq!(std::fs::read_to_string(dir.path().join("direct.observed")).unwrap(), "--help:direct");
        assert_eq!(std::fs::read_to_string(dir.path().join("mixed.observed")).unwrap(), "override:override");
        assert!(host.supervisor().get_spec("wrong").is_none());
        assert!(host.supervisor().get_spec("bad").is_none());
    };
    until_active(&kernel);
    check(&kernel);
    // Delete the one-time input before update and restart: only the committed
    // database spec can now provide the effective process parameters.
    std::fs::remove_file(&spec_file).unwrap();
    let updated = cli(&["update", "mixed"]);
    assert_eq!(updated["ok"], true, "{updated}");
    check(&kernel);
    channel.close();
    drop(kernel);
    std::fs::remove_file(dir.path().join("direct.observed")).unwrap();
    std::fs::remove_file(dir.path().join("mixed.observed")).unwrap();
    let restored = open();
    until_active(&restored);
    check(&restored);
    assert!(!spec_file.exists());
    assert!(restored.supervisor().detach_process_domain("direct"));
    assert!(restored.supervisor().detach_process_domain("mixed"));
}

#[test]
fn control_accepts_a_large_valid_hello_through_the_local_client() {
    let kernel = Arc::new(AtelierKernel::new_in_memory().unwrap());
    let name = format!("atelier-control-large-{}", uuid::Uuid::new_v4().simple());
    let token = "x".repeat((4 << 20) + 1);
    let _channel = control::spawn(&kernel, &name, Some(token.clone())).unwrap();

    let reply = control::client::request(&name, Some(&token), json!({"op":"ping"})).unwrap();
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["data"]["pong"], true);
}

#[test]
fn control_cli_translates_authenticated_domain_lifecycle() {
    let kernel = Arc::new(AtelierKernel::new_in_memory().unwrap());
    kernel.logger().set_console_enabled(false);
    let id = uuid::Uuid::new_v4().simple().to_string();
    let name = format!("atelier-control-cli-{id}");
    let token = format!("test-{id}");
    let channel = control::spawn(&kernel, &name, Some(token.clone())).unwrap();

    let cli = |args: &[&str], token: Option<&str>| {
        let prefix = ["control"];
        let suffix = ["--pipe", name.as_str()];
        let args = [prefix.as_slice(), args, suffix.as_slice()].concat();
        let output = run_binary(&args, token);
        let reply: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|err| panic!("{args:?}: {err}: {output:?}"));
        assert_eq!(reply["ok"], json!(output.status.success()), "{reply}");
        reply
    };

    let help = run_binary(&["control", "--help"], None);
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("$env:ATELIER_CONTROL_TOKEN = '<your-control-token>'"));
    assert!(help.contains("export ATELIER_CONTROL_TOKEN='<your-control-token>'"));
    let documented: Vec<Value> = help.lines()
        .filter(|line| line.trim_start().starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(documented, vec![
        cli(&["list"], Some(&token)),
        cli(&["list"], Some("incorrect")),
    ]);

    assert_eq!(cli(&["hello"], Some(&token))["data"]["protocol"], 1);
    assert_eq!(cli(&["ping"], Some(&token))["data"]["pong"], true);
    assert_eq!(cli(&["list"], None)["error"], "unauthorized");
    assert_eq!(
        cli(&["detach", "worker"], Some("incorrect"))["error"],
        "unauthorized"
    );
    assert_eq!(
        cli(&["detach", "worker"], Some(&token))["error"],
        "unknown_domain"
    );

    let dir = std::env::temp_dir().join(format!("atelier-control-spec-{id}"));
    std::fs::create_dir(&dir).unwrap();
    let dir = Cleanup(dir);
    std::fs::write(
        dir.0.join("worker.py"),
        r#"
import asyncio, os, sys
from pathlib import Path
from atelier_sdk import AtelierDomain
domain = AtelierDomain(os.environ.get("FIXTURE_DOMAIN", "worker"))
@domain.handler("ping", {
    "purpose": "Report the serving process ID",
    "version": 1,
    "messages": [{
        "message_type": "ping",
        "params_schema": {"const": {}},
        "data_schema": {"const": {}},
        "result_schema": {"type": "object", "properties": {"pid": {"type": "integer"}}, "required": ["pid"]},
        "example": {"params": {}, "data": {}, "result": {"pid": 1}},
    }],
})
async def ping(msg):
    return {"pid": os.getpid()}

async def start():
    if len(sys.argv) == 1:
        return
    mode = sys.argv[1]
    await domain.query_handlers()  # Its receipt follows candidate handler registration.
    marker = Path(__file__).with_name(mode + ".pid")
    temporary = marker.with_suffix(".tmp")
    temporary.write_text(str(os.getpid()))
    temporary.replace(marker)
    if mode == "error":
        raise RuntimeError("candidate startup rejected")
    if mode == "exit":
        os._exit(23)
    while not Path(__file__).with_name(mode + ".release").exists():
        await asyncio.sleep(0.01)

asyncio.run(domain.run_async(on_start=start))
"#,
    )
    .unwrap();
    let spec = dir.0.join("worker.json");
    let initial_spec = json!({
        "domain_id":"worker", "command": if cfg!(windows) { "python" } else { "python3" },
        "args":["-u", dir.0.join("worker.py")], "auto_restart":false,
        "env":{"PYTHONPATH": std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ffi/python")}
    });
    let padded = initial_spec.to_string() + &" ".repeat(4 << 20);
    std::fs::write(&spec, padded).unwrap();
    let attach = ["attach", "--spec", spec.to_str().unwrap()];
    let attached = cli(&attach, Some(&token));
    assert_eq!(attached["ok"], true, "{attached}");
    let old_pid = attached["data"]["pid"].as_u64().unwrap();
    // A wrong token must not run the requested mutation against a live domain.
    assert_eq!(
        cli(&["detach", "worker"], Some("incorrect"))["error"],
        "unauthorized"
    );
    assert_eq!(
        cli(&["list"], Some(&token))["data"]["domains"][0]["pid"],
        old_pid
    );
    assert_eq!(cli(&attach, Some(&token))["error"], "already_attached");

    let updated = cli(&["update", "worker", "--timeout-ms", "10000"], Some(&token));
    assert_eq!(updated["data"]["status"], "updated", "{updated}");
    assert_eq!(updated["data"]["old_pid"], old_pid);
    assert_ne!(updated["data"]["new_pid"], old_pid);
    let snapshot = cli(&["snapshot"], Some(&token));
    assert_eq!(
        snapshot["data"]["domains"][0]["pid"],
        updated["data"]["new_pid"]
    );
    assert_eq!(snapshot["data"]["routes"], json!(["worker.ping"]));
    let discover = ["handlers", "--target", "worker.ping", "--view", "full", "--json", "--scope", "business"];
    assert_eq!(cli(&discover, Some("incorrect"))["error"], "unauthorized");
    let discovery = cli(&discover, Some(&token));
    assert_eq!(discovery["data"]["routes"], json!(["worker.ping"]));
    let live = &discovery["data"]["handlers"][0];
    assert_eq!(live["instance_id"], updated["data"]["instance_id"]);
    assert_eq!(live["contract"]["messages"][0]["example"]["result"], json!({"pid": 1}));

    let db = dir.0.join("kernel.db");
    std::fs::File::create(&db).unwrap();
    let _invocation = atelier_kernel::frontend::invocation::InvocationHost::start(&kernel, &db)
        .unwrap();
    let call_pid = || {
        let result = run_binary(&["worker.ping", "{}", "--db", db.to_str().unwrap()], None);
        assert!(result.status.success(), "{result:?}");
        let receipt: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(receipt["status"], "completed");
        receipt["data"]["pid"].as_u64().unwrap() as u32
    };
    let start_candidate = |mode: &str| {
        let mut candidate: Value = serde_json::from_slice(&std::fs::read(&spec).unwrap()).unwrap();
        candidate["args"] = json!(["-u", dir.0.join("worker.py"), mode]);
        std::fs::write(&spec, candidate.to_string()).unwrap();
    };
    let candidate_pid = |mode: &str| {
        let marker = dir.0.join(format!("{mode}.pid"));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(contents) = std::fs::read_to_string(&marker) {
                break contents.parse::<u32>().unwrap();
            }
            assert!(Instant::now() < deadline, "candidate {mode} never registered");
            thread::sleep(Duration::from_millis(10));
        }
    };
    let update = |timeout| {
        cli(
            &["update", "worker", "--spec", spec.to_str().unwrap(), "--timeout-ms", timeout],
            Some(&token),
        )
    };
    let old = call_pid();
    let mut other = initial_spec.clone();
    other["domain_id"] = json!("other_worker");
    other["env"]["FIXTURE_DOMAIN"] = json!("other_worker");
    let other_spec = dir.0.join("other_worker.json");
    std::fs::write(&other_spec, other.to_string()).unwrap();
    let other_spec = other_spec.to_str().unwrap();
    let other = cli(&["attach", "--spec", other_spec], Some(&token));
    assert_eq!(other["ok"], true, "{other}");

    start_candidate("gate");
    let active_pid = thread::scope(|scope| {
        let pending = scope.spawn(|| update("15000"));
        let pid = candidate_pid("gate");
        assert_ne!(pid, old);
        let mut same_domain = ControlClient::connect(channel.path());
        assert_eq!(
            same_domain.call("hello", json!({"token": &token}))["ok"],
            true
        );
        same_domain.send("update", json!({"domain": "worker", "spec": &initial_spec}));
        let (tx, rx) = std::sync::mpsc::channel();
        let ordered = scope.spawn(move || tx.send(same_domain.receive()).unwrap());

        let list = cli(&["list"], Some(&token));
        assert!(
            list["data"]["domains"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["domain_id"] == "worker" && row["pid"] == old)
        );
        let concurrent = cli(
            &[
                "update",
                "other_worker",
                "--spec",
                other_spec,
                "--timeout-ms",
                "7000",
            ],
            Some(&token),
        );
        assert_eq!(concurrent["data"]["status"], "updated", "{concurrent}");
        assert_eq!(concurrent["data"]["old_pid"], other["data"]["pid"]);
        assert_eq!(
            call_pid(),
            old,
            "registered candidate handled a call before startup completed"
        );
        assert_eq!(
            rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty),
            "same-domain update must wait"
        );
        std::fs::write(dir.0.join("gate.release"), "").unwrap();
        let reply = pending.join().unwrap();
        assert_eq!(reply["data"]["new_pid"], pid, "{reply}");
        let same = rx.recv_timeout(Duration::from_secs(8)).unwrap();
        ordered.join().unwrap();
        assert_eq!(same["data"]["status"], "updated", "{same}");
        assert_eq!(same["data"]["old_pid"], pid);
        let latest = same["data"]["new_pid"].as_u64().unwrap() as u32;
        assert_eq!(call_pid(), latest);
        assert!(
            !super::process_tree::alive(old),
            "old generation was not reaped"
        );
        assert!(
            !super::process_tree::alive(pid),
            "first candidate was not reaped by second update"
        );
        latest
    });
    assert_eq!(cli(&["detach", "other_worker"], Some(&token))["ok"], true);
    for mode in ["error", "exit", "timeout"] {
        start_candidate(mode);
        let reply = update(if mode == "timeout" { "1200" } else { "7000" });
        assert_eq!(reply["error"], "update_failed", "{mode}: {reply}");
        if mode == "error" {
            assert!(reply.to_string().contains("candidate startup rejected"), "{reply}");
        }
        if mode == "timeout" {
            assert_eq!(reply["diagnostics"]["stage"], "application_readiness_timeout", "{reply}");
        }
        assert_eq!(call_pid(), active_pid, "{mode} replaced the serving generation");
        let pid = candidate_pid(mode);
        assert!(!super::process_tree::alive(pid), "failed candidate {pid} ({mode}) survived");
    }

    // Invalid spec returns the real protocol error and doesn't replace the candidate.
    std::fs::write(&spec, r#"{"domain_id":"other","command":"unused"}"#).unwrap();
    let invalid = cli(
        &["update", "worker", "--spec", spec.to_str().unwrap()],
        Some(&token),
    );
    assert_eq!(invalid["error"], "invalid_spec");
    std::fs::write(
        &spec,
        json!({
            "domain_id": "worker",
            "command": dir.0.join("nonexistent-candidate")
        })
        .to_string(),
    )
    .unwrap();
    let failed = cli(
        &["update", "worker", "--spec", spec.to_str().unwrap()],
        Some(&token),
    );
    assert_eq!(failed["error"], "update_failed");

    assert_eq!(
        cli(&["list"], Some(&token))["data"]["domains"][0]["pid"],
        active_pid
    );
    assert_eq!(
        cli(&["detach", "worker"], Some(&token))["data"]["was_running"],
        true
    );
    assert_eq!(cli(&["list"], Some(&token))["data"]["domains"], json!([]));

    std::fs::write(&spec, initial_spec.to_string()).unwrap();
    let reattached = cli(&attach, Some(&token));
    assert_eq!(reattached["ok"], true, "{reattached}");
    let restarted = cli(&["update", "worker", "--timeout-ms", "10000"], Some(&token));
    assert_eq!(
        restarted["data"]["old_pid"], reattached["data"]["pid"],
        "{restarted}"
    );
    assert_eq!(
        cli(&["snapshot"], Some(&token))["data"]["routes"],
        json!(["worker.ping"])
    );
    assert_eq!(
        cli(&["detach", "worker"], Some(&token))["data"]["was_running"],
        true
    );
    channel.stop();
}


#[test]
fn discovery_cli_projects_the_same_contracts_offline_and_through_control() {
    let k = Arc::new(AtelierKernel::new_in_memory().unwrap());
    k.logger().set_console_enabled(false);
    let token = "fixture-token";
    let name = format!("atelier-help-{}", uuid::Uuid::new_v4().simple());
    let channel = control::spawn(&k, &name, Some(token.into())).unwrap();

    let cli = |args: &[&str], auth| {
        let mut complete = vec!["control", "handlers", "--pipe", &name];
        complete.extend_from_slice(args);
        run_binary(&complete, auth)
    };
    let json_reply = |output: std::process::Output| {
        assert!(output.stderr.is_empty(), "{output:?}");
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["ok"], output.status.success());
        reply
    };

    let offline = run_binary(&["handlers","--builtin","--target","kernel.storage","--message-type","StorageQuery","--json"],None);
    let offline = json_reply(offline);
    let live = json_reply(cli(&["--scope","all","--target","kernel.storage","--message-type","StorageQuery","--json"],Some(token)));
    assert_eq!(live["id"], 2);
    assert_eq!(live["data"], offline["data"]);
    assert_eq!(live["data"]["handlers"][0]["kind"], "builtin");
    let row = &live["data"]["handlers"][0];
    let messages = row["contract"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["message_type"], "StorageQuery");
    assert!(row.get("instance_id").is_none());
    assert!(row.get("message_types").is_none());

    for (command, auth, id) in [
        (vec!["handlers", "--builtin"], None, Value::Null),
        (
            vec![
                "control",
                "handlers",
                "--pipe",
                name.as_str(),
                "--scope",
                "builtin",
            ],
            Some(token),
            json!(2),
        ),
    ] {
        let run = |args: &[&str]| {
            let mut full_args = command.clone();
            full_args.extend_from_slice(args);
            run_binary(&full_args, auth)
        };
        let full = json_reply(run(&["--target", "kernel.storage", "--json"]));
        assert_eq!(
            full["data"]["handlers"][0]["contract"]["messages"]
                .as_array()
                .unwrap()
                .len(),
            9
        );
        let text = run(&[
            "--target",
            "kernel.storage",
            "--message-type",
            "StorageQuery",
        ]);
        assert!(text.status.success());
        let text = String::from_utf8(text.stdout).unwrap();
        assert!(text.contains("  StorageQuery\n"), "{text}");
        assert!(!text.contains("  StorageInsert\n"), "{text}");
        assert!(!text.contains("--envelope"), "{text}");

        let mismatch = [
            "--target",
            "kernel.storage",
            "--message-type",
            "storagequery",
        ];
        let none = run(&mismatch);
        assert!(none.status.success());
        assert_eq!(
            String::from_utf8(none.stdout).unwrap().trim(),
            "No matching handlers."
        );
        let mut mismatch_json = mismatch.to_vec();
        mismatch_json.push("--json");
        let none = json_reply(run(&mismatch_json));
        assert_eq!(none["data"]["count"], 0);
        assert_eq!(none["data"]["handlers"], json!([]));

        let directory = json_reply(run(&[
            "--target",
            "kernel.notify",
            "--view",
            "directory",
            "--message-type",
            "SubscribeNotify",
            "--json",
        ]));
        let row = &directory["data"]["handlers"][0];
        assert_eq!(row["message_types"], json!(["SubscribeNotify"]));
        assert_eq!(row["caller_defined_message_types"], true);
        assert!(row.get("contract").is_none());
        let fallback = json_reply(run(&[
            "--target",
            "kernel.observer",
            "--view",
            "directory",
            "--message-type",
            "SubscribeObserver",
            "--json",
        ]));
        assert_eq!(
            fallback["data"]["handlers"][0]["accepts_other_message_types"],
            true
        );
        assert_eq!(none["id"], id);
    }
    assert!(k.router().active_routes().is_empty());

    let directory = cli(&["--scope","all"], Some(token));
    assert!(directory.status.success());
    let directory = String::from_utf8(directory.stdout).unwrap();
    assert!(directory.contains("kernel.supervisor") && !directory.contains("Result schema"));
    for (target, line) in [
        ("kernel.logger", "Frame types log"),
        ("kernel.notify", "Caller-defined message types"),
        ("kernel.telemetry", "Caller-defined message types"),
        ("kernel.observer", "Dispatcher fallback for other message types"),
    ] {
        let section = directory.split_once(target).unwrap().1.split("\nkernel.").next().unwrap();
        assert!(section.contains(line), "{target}: {section}");
    }

    let offline = json_reply(run_binary(&["handlers", "--builtin", "--json"], None));
    let online = json_reply(cli(&["--scope", "all", "--json"], Some(token)));
    assert_eq!(online["data"], offline["data"]);
    let row = |target| offline["data"]["handlers"].as_array().unwrap().iter()
        .find(|row| row["target"] == target).unwrap();
    assert_eq!(row("kernel.logger")["frame_types"], json!(["log"]));
    assert_eq!(row("kernel.notify")["caller_defined_message_types"], true);
    assert_eq!(row("kernel.telemetry")["caller_defined_message_types"], true);
    assert_eq!(row("kernel.observer")["accepts_other_message_types"], true);
    assert!(row("kernel.logger").get("contract").is_none());

    for literal in ["log", "BuildMetric", "Caller-defined message types"] {
        let result = json_reply(cli(&["--scope", "builtin", "--message-type", literal, "--json"], Some(token)));
        assert_eq!(result["data"]["count"], 0, "{literal}");
    }
    let literal = json_reply(cli(&["--scope", "builtin", "--message-type", "LogEvent", "--json"], Some(token)));
    assert_eq!(literal["data"]["routes"], json!(["kernel.logger"]));

    let text = cli(&["--scope","builtin","--target","kernel.storage"], Some(token));
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    for section in ["StorageQuery","Params schema","Data  any JSON value","Result schema","Example","\"dependentRequired\"","\"then\""] {
        assert!(text.contains(section), "{section}");
    }

    for (args, auth, id, code) in [
        (&["--json"][..],None,1,"unauthorized"),
        (&["--json","--view","other"],Some(token),2,"invalid_handler_view"),
        (&["--json","--scope","other"],Some(token),2,"invalid_handler_scope"),
    ] {
        let failure = json_reply(cli(args,auth));
        assert_eq!(failure["id"], id);
        assert_eq!(failure["error"], code);
    }

    let snapshot = control::client::request(&name, Some(token), json!({"op":"snapshot"})).unwrap();
    assert_eq!(snapshot["data"]["routes"], json!([]));
    let empty = json_reply(cli(&["--json","--scope","all","--target","kernel.missing"],Some(token)));
    assert_eq!(empty["data"],json!({"count":0,"routes":[],"handlers":[],"description":null}));
    let worker = k.attach_domain("schema_fixture");
    let mut contract = crate::handler_fixture::handler("read", &["Read"]);
    contract["messages"][0]["params_schema"] = json!({
        "type":"object","required":["limit"],"additionalProperties":false,
        "properties":{"limit":{"type":"integer","minimum":1,"maximum":20},"prefix":{"type":"string","minLength":1}},
    });
    contract["messages"][0]["data_schema"] = json!({
        "$defs":{"integer":{"type":"integer"}},
        "oneOf":[{"$ref":"#/$defs/integer"},{"type":"string"}],
        "if":{"type":"string"},"then":{"minLength":1},
    });
    contract["messages"][0]["example"]["params"] = json!({"limit":5});
    contract["messages"][0]["example"]["data"] = json!("fixture");
    let registration = worker.register_handlers(std::slice::from_ref(&contract));
    loop {
        if let atelier_kernel::KernelToDomainFrame::Receipt(receipt) =
            worker.recv_frame_timeout(Duration::from_secs(5)).unwrap()
            && receipt.message_id == registration && receipt.status.is_terminal()
        {
            assert_eq!(receipt.status, atelier_kernel::ContractStatus::Completed);
            break;
        }
    }

    let text = cli(&["--target", "schema_fixture.read"], Some(token));
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    for line in [
        "Params  object", "additionalProperties=false",
        "\"limit\" [required]", "minimum=1", "maximum=20",
        "\"prefix\" [optional]", "minLength=1",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }
    assert!(!text.contains("Params schema"), "{text}");
    let (schema, _) = text.split_once("    Data schema\n").unwrap().1
        .split_once("\n    Result  ").unwrap();
    assert_eq!(serde_json::from_str::<Value>(schema).unwrap(), contract["messages"][0]["data_schema"]);
    let full = json_reply(cli(&["--target", "schema_fixture.read", "--json"], Some(token)));
    assert_eq!(full["data"]["handlers"][0]["contract"], contract);
    assert!(!k.observer().snapshot().iter().any(|event| event.target == "schema_fixture.read"));

    channel.stop();
}


#[test]
fn raw_discovery_is_read_only_and_builtin_write_contracts_match_the_dispatchers() {
    use atelier_kernel::{ContractStatus, DeliveryPolicy, KernelMessage, KernelToDomainFrame};

    let scratch = Cleanup(std::env::temp_dir().join(format!("atelier-storage-help-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let root = scratch.0.join("objects");
    let k = AtelierKernel::open_with_db_and_root(scratch.0.join("test.db"), &root).unwrap();
    k.logger().set_console_enabled(false);
    let client = k.attach_domain("catalog_check");
    let mut seq = 0;
    let mut call = |target: &str, message: &str, params: Value, data: Value| {
        seq += 1;
        client.send_one_with_seq(seq, vec![target.into()], message, params, data);
        loop {
            if let KernelToDomainFrame::Receipt(receipt) =
                client.recv_frame_timeout(Duration::from_secs(5)).unwrap()
                && receipt.seq == seq && receipt.status.is_terminal()
            {
                return receipt;
            }
        }
    };
    let mut business = crate::handler_fixture::handler("read", &["Read"]);
    business["purpose"] = json!("Returns fixture data");
    assert_eq!(call("kernel.registry","RegisterHandlers",json!({"handlers":[business.clone()]}),json!({})).status,
        ContractStatus::Completed);
    let legacy = call("kernel.registry","QueryHandlers",json!({}),json!({})).data.unwrap();
    let instance = k.router().domain_instance_id("catalog_check").unwrap();
    assert_eq!(legacy, json!({"count":1,"routes":["catalog_check.read"],"description":"Returns fixture data",
        "handlers":[{"target":"catalog_check.read","domain":"catalog_check","handler":"read",
        "description":"Returns fixture data","contract":business,"instance_id":instance,"status":"active"}]}));

    for (params, error) in [
        (json!({"target":3}),"invalid_handler_filter"),
        (json!({"scope":null}),"invalid_handler_scope"),
        (json!({"view":"other"}),"invalid_handler_view"),
    ] {
        let invalid = call("kernel.registry","QueryHandlers",params,json!({}));
        assert_eq!(invalid.status, ContractStatus::ContractInvalid);
        assert_eq!(invalid.data.unwrap()["error"], error);
    }

    let query = |target| json!({"scope":"all","target":target});
    let storage = call("kernel.registry","QueryHandlers",query("kernel.storage"),json!({})).data.unwrap();
    let supervisor = call("kernel.registry","QueryHandlers",query("kernel.supervisor"),json!({})).data.unwrap();
    assert_eq!(k.router().active_routes(), vec!["catalog_check.read"]);
    assert!(k.supervisor().get_spec("worker").is_none());
    let before = call("kernel.storage","StorageQuery",json!({}),json!({}));
    assert_eq!(before.data.unwrap()["count"], 0);
    assert!(!k.observer().snapshot().iter().any(|event| event.target == "catalog_check.read"));

    let schema = |discovery: &Value, name: &str, field: &str, value: &Value| {
        let contract = &discovery["handlers"][0]["contract"];
        let message = contract["messages"].as_array().unwrap().iter()
            .find(|message| message["message_type"] == name).unwrap();
        jsonschema::draft202012::options().offline().build(&message[field]).unwrap().is_valid(value)
    };
    let result = |receipt: atelier_kernel::MessageReceipt| {
        assert_eq!(receipt.status, ContractStatus::Completed, "{receipt:?}");
        receipt.data.unwrap()
    };

    let item = json!({"record_id":"fixture-001","category":"integration"});
    let inserted = call("kernel.storage", "StorageInsert", item.clone(), json!({"marker":7}));
    let original_message_id = inserted.message_id.clone();
    // Submit the original kernel envelope to the storage service. A raw resubmission
    // with a reused sequence would stop at the router's separate receipt deduplication.
    let replay = k.storage().execute_message(&KernelMessage {
        session: None,
        result_mode: Default::default(),
        logical_id: inserted.logical_id.clone(),
        message_id: original_message_id.clone(),
        source_domain: "catalog_check".into(),
        target: "kernel.storage".into(),
        targets: vec!["kernel.storage".into()],
        message_type: "StorageInsert".into(),
        delivery: DeliveryPolicy::Durable,
        params: item.clone(),
        timestamp: inserted.timestamp,
        data: json!({"marker":7}),
    }).unwrap();
    assert_eq!(replay, json!({"domain":"catalog_check","record_id":"fixture-001",
        "inserted":false,"idempotent_replay":true}));
    assert!(schema(&storage, "StorageInsert", "result_schema", &replay));

    let output = result(inserted);
    assert_eq!(output["inserted"], true);
    assert!(schema(&storage,"StorageInsert","params_schema",&item));
    assert!(schema(&storage,"StorageInsert","result_schema",&output));
    let mut insert_only = item.clone();
    insert_only["upsert"] = json!(false);
    let duplicate = call("kernel.storage", "StorageInsert", insert_only, json!({"marker":8}));
    assert_ne!(duplicate.message_id, original_message_id);
    assert_eq!(duplicate.status, ContractStatus::ExecutionFailed);
    assert_eq!(duplicate.data.unwrap(), json!({"error":"storage_execution_failed",
        "reason":"record 'fixture-001' already exists in domain 'catalog_check'"}));
    let mut invalid = item.clone();
    invalid["upsert"] = json!("true");
    assert!(!schema(&storage, "StorageInsert", "params_schema", &invalid));
    assert_eq!(call("kernel.storage", "StorageInsert", invalid, json!({"marker":8})).status,
        ContractStatus::ContractInvalid);
    let page = json!({"page":true,"category":"integration","limit":1,"order_by":{"column":"created_at"}});
    let output = result(call("kernel.storage","StorageQuery",page.clone(),json!({})));
    assert!(schema(&storage,"StorageQuery","params_schema",&page));
    assert!(schema(&storage,"StorageQuery","result_schema",&output));
    assert_eq!(output["items"][0]["data"],json!({"marker":7}));
    assert_eq!(output["items"][0]["message_id"], original_message_id);

    for mode in ["count", "exists"] {
        let mut params = json!({"aggregate":mode,"filter":{"marker":7}});
        let data = result(call(
            "kernel.storage",
            "StorageQuery",
            params.clone(),
            json!({}),
        ));
        assert!(schema(&storage, "StorageQuery", "params_schema", &params));
        assert!(schema(&storage, "StorageQuery", "result_schema", &data));
        params["limit"] = json!(500);
        assert!(!schema(&storage, "StorageQuery", "params_schema", &params));
    }

    let default_upsert = call("kernel.storage", "StorageInsert", item.clone(), json!({"marker":8}));
    assert_ne!(default_upsert.message_id, original_message_id);
    assert_eq!(result(default_upsert)["upserted"], true);
    let mut replace = item.clone();
    replace["upsert"] = json!(true);
    let upsert = call("kernel.storage", "StorageInsert", replace, json!({"replacement":9}));
    let replacement_id = upsert.message_id.clone();
    assert_ne!(replacement_id, original_message_id);
    let upsert = result(upsert);
    assert_eq!(upsert, json!({"domain":"catalog_check","record_id":"fixture-001",
        "inserted":false,"upserted":true}));
    assert!(schema(&storage, "StorageInsert", "result_schema", &upsert));
    let row = result(call("kernel.storage", "StorageQuery", json!({"record_id":"fixture-001"}), json!({})));
    assert_eq!(row["items"][0]["data"], json!({"replacement":9}));
    assert_eq!(row["items"][0]["message_id"], replacement_id);
    let patch = result(call("kernel.storage", "StorageUpdate", json!({"record_id":"fixture-001"}),
        json!({"added":10})));
    assert!(schema(&storage, "StorageUpdate", "result_schema", &patch));
    assert_eq!(patch["data"], json!({"replacement":9,"added":10}));

    let invalid_page = json!({"page":true,"order_by":{"column":"params"}});
    assert!(!schema(&storage,"StorageQuery","params_schema",&invalid_page));
    let denied = call("kernel.storage","StorageQuery",invalid_page,json!({}));
    assert_eq!(denied.status, ContractStatus::ContractInvalid);
    assert_eq!(denied.data.unwrap()["error"], "invalid_storage_query");
    let denied = call("kernel.storage","StorageDelete",json!({"record_id":"fixture-001","domain":"another"}),json!({}));
    assert_eq!(denied.status, ContractStatus::ExecutionFailed);
    let deleted = result(call("kernel.storage","StorageDelete",item,json!({})));
    assert!(schema(&storage,"StorageDelete","result_schema",&deleted));
    assert_eq!(deleted["deleted_count"], 1);

    let staging = root.join(".staging").join("catalog_check");
    std::fs::create_dir_all(&staging).unwrap();
    let staging_file = staging.join("native-fixture.bin");
    std::fs::write(&staging_file, b"discovery-review").unwrap();
    let path = json!({"virtual_path": "out/native-fixture.bin"});
    let missing = call("kernel.storage", "StorageObjectPut", path.clone(), json!({}));
    assert_eq!(missing.status, ContractStatus::ContractInvalid);
    assert_eq!(missing.data.unwrap()["error"], "missing_staging_path");
    let mut put = path.clone();
    put["staging_path"] = json!(staging_file);
    assert!(schema(&storage, "StorageObjectPut", "params_schema", &put));
    let file = result(call("kernel.storage", "StorageObjectPut", put, json!({})));
    assert!(schema(&storage, "StorageObjectPut", "result_schema", &file));
    assert_eq!(file["file_type"], "application/octet-stream");
    assert_eq!(file["access_path"],"objects/catalog_check/out/native-fixture.bin");
    assert!(file.get("physical_path").is_none());
    let got = result(call("kernel.storage", "StorageObjectGet", path.clone(), json!({})));
    assert!(schema(&storage, "StorageObjectGet", "result_schema", &got));
    assert_eq!(got, file);
    let listed = result(call("kernel.storage", "StorageObjectList", json!({}), json!({})));
    assert!(schema(&storage, "StorageObjectList", "result_schema", &listed));
    assert_eq!(listed, json!({"objects":[file]}));
    for expected in [json!({"deleted":true}), json!({"deleted":false,"reason":"object_not_found"})] {
        let deleted = result(call("kernel.storage", "StorageObjectDelete", path.clone(), json!({})));
        assert!(schema(&storage, "StorageObjectDelete", "result_schema", &deleted));
        assert_eq!(deleted, expected);
    }
    assert_eq!(std::fs::read_dir(root.join("catalog_check")).unwrap().count(),0);

    let (command,args) = sleeper_cmd();
    let params = json!({"domain_id":"sandbox_worker","spec":{"domain_id":"sandbox_worker","command":command,
        "args":args,"auto_restart":false}});
    let started = result(call("kernel.supervisor","StartDomain",params.clone(),json!({})));
    assert!(schema(&supervisor,"StartDomain","params_schema",&params));
    assert!(schema(&supervisor,"StartDomain","result_schema",&started));
    let pid = started["pid"].as_u64().unwrap() as u32;
    assert_eq!(k.supervisor().get_pid("sandbox_worker"), Some(pid));
    let denied = call("kernel.supervisor","StartDomain",json!({"domain":"unmade","spec":{"command":command}}),json!({}));
    assert_eq!(denied.status, ContractStatus::ExecutionFailed);
    assert_eq!(denied.data.unwrap()["error"], "invalid_spec");
    assert!(k.supervisor().get_pid("unmade").is_none());
    let stopped = result(call("kernel.supervisor","StopDomain",json!({}),json!({"domain":"sandbox_worker"})));
    assert!(schema(&supervisor,"StopDomain","result_schema",&stopped));
    assert_eq!(stopped["was_running"], true);
    assert!(k.supervisor().get_pid("sandbox_worker").is_none());
}
