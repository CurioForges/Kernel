//! Control-plane `detach` must truly unload a domain (not leave a ghost `stopped` entry).

use atelier_kernel::frontend::control;
use atelier_kernel::AtelierKernel;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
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

struct ControlClient {
    reader: BufReader<PipeConn>,
    writer: PipeConn,
    seq: u64,
}

impl ControlClient {
    fn connect(path: &str) -> Self {
        let deadline = Instant::now() + Duration::from_secs(5);
        let stream = loop {
            match open_pipe(path) {
                Ok(s) => break s,
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
                Err(err) => panic!("failed to connect control pipe {path}: {err}"),
            }
        };
        let writer = stream.try_clone().expect("clone control pipe");
        Self {
            reader: BufReader::new(stream),
            writer,
            seq: 0,
        }
    }

    fn call(&mut self, op: &str, mut body: Value) -> Value {
        self.seq += 1;
        let id = self.seq;
        let obj = body.as_object_mut().expect("body must be JSON object");
        obj.insert("id".into(), json!(id));
        obj.insert("op".into(), json!(op));
        let line = format!("{}\n", serde_json::to_string(&body).unwrap());
        self.writer.write_all(line.as_bytes()).unwrap();
        self.writer.flush().unwrap();
        let mut resp_line = String::new();
        self.reader.read_line(&mut resp_line).unwrap();
        let resp: Value = serde_json::from_str(&resp_line).unwrap();
        assert_eq!(resp["id"], json!(id));
        resp
    }
}

#[cfg(windows)]
fn sleeper_cmd() -> (String, Vec<String>) {
    (
        "powershell".into(),
        vec!["-NoProfile".into(), "-Command".into(), "Start-Sleep 60".into()],
    )
}

#[cfg(unix)]
fn sleeper_cmd() -> (String, Vec<String>) {
    ("sh".into(), vec!["-c".into(), "sleep 60".into()])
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

    // 4. Re-attaching the same domain_id succeeds cleanly.
    let reattached = client.call("attach", json!({ "spec": spec }));
    assert_eq!(reattached["ok"], json!(true), "re-attach failed: {reattached}");
    let detached2 = client.call("detach", json!({ "domain": "ephemeral_probe" }));
    assert_eq!(detached2["ok"], json!(true));

    channel.stop();
}
