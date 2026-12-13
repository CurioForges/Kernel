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
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("CLI timed out: {args:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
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
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Cleanup(dir);
    std::fs::write(
        dir.0.join("worker.py"),
        r#"
import asyncio, os, sys
from pathlib import Path
from atelier_sdk import AtelierDomain
domain = AtelierDomain("worker")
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
    marker = Path(mode + ".pid")
    temporary = marker.with_suffix(".tmp")
    temporary.write_text(str(os.getpid()))
    temporary.replace(marker)
    if mode == "error":
        raise RuntimeError("candidate startup rejected")
    if mode == "exit":
        os._exit(23)
    while not Path(mode + ".release").exists():
        await asyncio.sleep(0.01)

asyncio.run(domain.run_async(on_start=start))
"#,
    )
    .unwrap();
    let spec = dir.0.join("worker.json");
    std::fs::write(&spec, json!({
        "domain_id":"worker", "command": if cfg!(windows) { "python" } else { "python3" },
        "args":["-u", "worker.py"], "working_dir": &dir.0, "auto_restart":false,
        "env":{"PYTHONPATH": std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/python")}
    }).to_string()).unwrap();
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
    let discover = ["handlers", "--target", "worker.ping"];
    assert_eq!(cli(&discover, Some("incorrect"))["error"], "unauthorized");
    let discovery = cli(&discover, Some(&token));
    assert_eq!(discovery["data"]["routes"], json!(["worker.ping"]));
    let live = &discovery["data"]["handlers"][0];
    assert_eq!(live["instance_id"], updated["data"]["instance_id"]);
    assert_eq!(live["contract"]["messages"][0]["example"]["result"], json!({"pid": 1}));

    let db = dir.0.join("kernel.db");
    std::fs::File::create(&db).unwrap();
    let _invocation = atelier_kernel::frontend::invocation::InvocationHost::start(&kernel, &db, None)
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
        candidate["args"] = json!(["-u", "worker.py", mode]);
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
    start_candidate("gate");
    let active_pid = thread::scope(|scope| {
        let pending = scope.spawn(|| update("7000"));
        let pid = candidate_pid("gate");
        assert_ne!(pid, old);
        assert_eq!(call_pid(), old, "registered candidate handled a call before startup completed");
        std::fs::write(dir.0.join("gate.release"), "").unwrap();
        let reply = pending.join().unwrap();
        assert_eq!(reply["data"]["new_pid"], pid, "{reply}");
        assert_eq!(call_pid(), pid);
        assert!(!super::process_tree::alive(old), "old generation was not reaped");
        pid
    });
    for mode in ["error", "exit", "timeout"] {
        start_candidate(mode);
        let reply = update(if mode == "timeout" { "1200" } else { "7000" });
        assert_eq!(reply["error"], "update_failed", "{mode}: {reply}");
        if mode == "error" {
            assert!(reply.to_string().contains("candidate startup rejected"), "{reply}");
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
            "command": dir.0.join("nonexistent-candidate"),
            "working_dir": &dir.0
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
    channel.stop();
}
