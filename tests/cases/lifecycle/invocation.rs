use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_atelier-kernel");
const ENVELOPE: &str = "application/vnd.atelier.invoke+json";
const TIMEOUT: Duration = Duration::from_secs(15);
#[path = "storage_association_recovery.rs"]
mod storage_association_recovery;
const FIXTURE: &str = r#"
import asyncio, json, pathlib, sys
from atelier_sdk import AtelierDomain, DomainExecutionFailed

domain = AtelierDomain("probe")


def contract(*types):
    return dict(purpose="Exercise SDK integration", version=1, messages=[
        dict(message_type=kind, params_schema=dict(type="object"), data_schema=True, result_schema=True,
             example=dict(params=dict(), data=dict(), result=dict()))
        for kind in types
    ])

@domain.handler("echo", contract("echo", "Probe"))
async def echo(msg):
    if isinstance(msg.data, dict):
        if msg.data.get("fail"):
            raise DomainExecutionFailed({"error": "probe_failed"})
        await asyncio.sleep(msg.data.get("delay", 0))
    return {"type": msg.message_type, "params": msg.params, "data": msg.data}

@domain.handler("回显", contract("回显"))
def echo_unicode(msg):
    return {"type": msg.message_type, "params": msg.params, "data": msg.data}

active_streams = {}
if "stream" in sys.argv:
    @domain.handler("stream", dict(purpose="Exercise native streaming", version=1, messages=[
        dict(message_type="stream", result_mode="stream", params_schema={"const": {}},
             data_schema={"type": "object"}, chunk_schema={"type": "integer"},
             result_schema={"const": 2}, example=dict(params={}, data={}, chunk=7, result=2))
    ]))
    async def values(msg):
        name = msg.data.get("name")
        cancelled = asyncio.Event()
        active_streams[msg.message_id] = (cancelled, name)
        try:
            if name == "cli":
                pathlib.Path("cli.started").touch()
                await cancelled.wait()
                raise DomainExecutionFailed({"error": "cancelled"})
            if name == "http":
                pathlib.Path("http.started").touch()
                while not pathlib.Path("http.release").exists() and not cancelled.is_set():
                    await asyncio.sleep(0.01)
            for value in (7, 9):
                await domain.emit_stream(msg.message_id, value)
            return 2
        finally:
            if name:
                pathlib.Path(name + ".released").touch()
            active_streams.pop(msg.message_id)

def cancel_stream(event):
    if event.get("event_type") == "MessageCancelled":
        cancelled = active_streams.get(event["object"]["id"])
        if cancelled is not None:
            signal, name = cancelled
            if name:
                pathlib.Path(name + ".cancelled").touch()
            signal.set()

async def ready():
    if "stream" in sys.argv:
        domain.on_domain_event(cancel_stream)
        await domain.subscribe_domain_events()
    receipts = {}
    domain.on_receipt(lambda frame: receipts.update({frame["message_id"]: frame}))
    results = []
    for target, data in (
        ("probe.echo", {"key": "值"}),
        ("probe.echo", {"fail": True}),
        ("probe.missing", {}),
    ):
        message_id = await domain.send(target, "Probe", {"origin": 42}, data, timeout=5)
        try:
            await domain.wait_result(message_id, timeout=5)
        except Exception:
            if message_id not in receipts:
                raise
        results.append(receipts[message_id])
    result = pathlib.Path(sys.argv[1])
    temporary = result.with_suffix(".tmp")
    temporary.write_text(json.dumps(results), encoding="utf-8")
    temporary.replace(result)

asyncio.run(domain.run_async(on_start=ready))
"#;

struct Host {
    child: Child,
    dir: PathBuf,
}

impl Host {
    fn start(http: bool) -> Self {
        Self::start_with_streams(http, false)
    }

    fn start_with_streams(http: bool, streaming: bool) -> Self {
        let dir = std::env::temp_dir().join(format!("atelier-invoke-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("probe.py"), FIXTURE).unwrap();
        let args = if streaming { vec!["-u", "probe.py", "ipc.json", "stream"] }
            else { vec!["-u", "probe.py", "ipc.json"] };
        let config = json!({
            "db_path": "./kernel.db",
            "project_root": "./data",
            "domains": [{
                "domain_id": "probe",
                "command": if cfg!(windows) { "python" } else { "python3" },
                "args": args,
                "auto_restart": false,
                "env": {
                    "PYTHONPATH": Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/python")
                }
            }]
        });
        fs::write(dir.join("kernel_boot.json"), config.to_string()).unwrap();
        let mut command = Command::new(BIN);
        command
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(fs::File::create(dir.join("stdout.log")).unwrap())
            .stderr(fs::File::create(dir.join("stderr.log")).unwrap());
        if http {
            command.args(["--http-listen", "127.0.0.1:0"]);
        }
        let child = command.spawn().unwrap();
        let mut host = Self { child, dir };
        host.wait_for_ipc_fixture();
        host
    }

    fn wait_for_ipc_fixture(&mut self) {
        let deadline = Instant::now() + TIMEOUT;
        while !self.dir.join("ipc.json").exists() {
            assert!(
                self.child.try_wait().unwrap().is_none() && Instant::now() < deadline,
                "IPC fixture failed to start\n{}\n{}",
                self.stdout(),
                fs::read_to_string(self.dir.join("stderr.log")).unwrap_or_default()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn stdout(&self) -> String {
        fs::read_to_string(self.dir.join("stdout.log")).unwrap()
    }

    fn address(&self) -> SocketAddr {
        self.stdout()
            .lines()
            .find_map(|line| line.strip_prefix("[AtelierKernel] HTTP invocation listening on "))
            .expect("expected an HTTP listener")
            .parse()
            .unwrap()
    }
}

#[test]
fn streaming_frontends_flush_results_and_cancel_disconnected_calls() {
    let host = Host::start_with_streams(true, true);
    let output = Command::new(BIN).current_dir(&host.dir)
        .args(["call", "probe.stream", "{}", "--stream"])
        .output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let frames: Vec<Value> = std::str::from_utf8(&output.stdout).unwrap()
        .lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    fn verify(frames: &[Value]) {
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0]["data"], 7);
        assert_eq!(frames[1]["data"], 9);
        assert_eq!(frames[0]["index"], 0);
        assert_eq!(frames[1]["index"], 1);
        assert_eq!(frames[2]["status"], "completed");
        assert_eq!(frames[2]["data"], 2);
        assert!(frames.iter().all(|frame| frame["message_id"] == frames[2]["message_id"]));
    }
    verify(&frames);

    let address = host.address();
    let mut socket = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    write!(socket, "POST /atelier/probe/stream HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nAccept: application/x-ndjson\r\nContent-Length: 2\r\n\r\n{{}}").unwrap();
    let mut response = BufReader::new(socket);
    let mut line = String::new();
    response.read_line(&mut line).unwrap();
    assert!(line.starts_with("HTTP/1.1 200"));
    loop {
        line.clear();
        assert_ne!(response.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" { break; }
    }
    let mut frames = Vec::new();
    loop {
        line.clear();
        assert_ne!(response.read_line(&mut line).unwrap(), 0);
        let length = usize::from_str_radix(line.trim(), 16).unwrap();
        if length == 0 { break; }
        let mut bytes = vec![0; length];
        response.read_exact(&mut bytes).unwrap();
        frames.push(serde_json::from_slice::<Value>(&bytes).unwrap());
        line.clear();
        response.read_line(&mut line).unwrap();
        assert_eq!(line, "\r\n");
    }
    verify(&frames);

    let wait_file = |name: &str| {
        let deadline = Instant::now() + TIMEOUT;
        while !host.dir.join(name).exists() {
            assert!(Instant::now() < deadline, "missing {name}\n{}", host.stdout());
            thread::sleep(Duration::from_millis(5));
        }
    };
    let mut disconnected = Command::new(BIN).current_dir(&host.dir)
        .args(["call", "probe.stream", r#"{"name":"cli"}"#, "--stream"])
        .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    wait_file("cli.started");
    disconnected.kill().unwrap();
    disconnected.wait().unwrap();
    wait_file("cli.released");
    wait_file("cli.cancelled");

    let reset = r#"
import socket, struct, sys
with socket.create_connection(('127.0.0.1', int(sys.argv[1])), timeout=10) as connection:
    body = b'{"name":"http"}'
    connection.sendall(b'POST /atelier/probe/stream HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAccept: application/x-ndjson\r\nContent-Length: '
                       + str(len(body)).encode() + b'\r\n\r\n' + body)
    reply = b''
    while b'\r\n\r\n' not in reply:
        incoming = connection.recv(8192)
        if not incoming:
            raise RuntimeError('HTTP stream headers missing')
        reply += incoming
    connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER,
                          struct.pack('HH' if sys.platform == 'win32' else 'ii', 1, 0))
"#;
    let closed = Command::new(if cfg!(windows) { "python" } else { "python3" })
        .args(["-c", reset, &address.port().to_string()]).status().unwrap();
    assert!(closed.success());
    wait_file("http.started");
    fs::write(host.dir.join("http.release"), b"").unwrap();
    wait_file("http.released");
    wait_file("http.cancelled");

    let (ok, receipt) = cli(&host.dir, &["call", "probe.echo", "{}"]);
    assert!(ok);
    assert_eq!(receipt["status"], "completed");
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn envelope(data: Value) -> Value {
    json!({"message_type": "Probe", "params": {"origin": 42}, "data": data})
}

fn cli(dir: &Path, args: &[&str]) -> (bool, Value) {
    let mut child = Command::new(BIN)
        .current_dir(dir)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("CLI invocation timed out: {args:?}");
        }
        thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().unwrap();
    let body = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "CLI receipt: {e}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.success(), body)
}

fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    content_type: &str,
    body: &str,
) -> (u16, Value) {
    let mut socket = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    write!(
        socket,
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap())
}

#[test]
fn all_entry_points_return_the_same_kernel_receipts() {
    let host = Host::start(true);
    let ipc: Vec<Value> =
        serde_json::from_slice(&fs::read(host.dir.join("ipc.json")).unwrap()).unwrap();
    let cases = [
        ("echo", json!({"key": "值"}), "completed"),
        ("echo", json!({"fail": true}), "execution_failed"),
        ("missing", json!({}), "target_invalid"),
    ];
    for ((handler, payload, terminal), ipc) in cases.into_iter().zip(ipc) {
        let body = envelope(payload).to_string();
        let (status, http) = http(
            host.address(),
            "POST",
            &format!("/atelier/probe/{handler}"),
            ENVELOPE,
            &body,
        );
        let (success, cli) = cli(
            &host.dir,
            &[&format!("probe.{handler}"), &body, "--envelope"],
        );
        assert_eq!(status, 200);
        assert_eq!(success, terminal == "completed");
        assert_eq!(ipc["status"], terminal);
        for field in ["target", "message_type", "policy", "status", "data"] {
            assert_eq!(http[field], ipc[field], "HTTP {handler} {field}");
            assert_eq!(cli[field], ipc[field], "CLI {handler} {field}");
        }
        for receipt in [&http, &cli] {
            assert!(receipt["message_id"].as_str().unwrap().starts_with("msg_"));
            assert!(receipt["logical_id"].is_string());
            assert!(receipt["seq"].is_u64());
            assert!(receipt["timestamp"].is_i64());
            assert_ne!(receipt["message_id"], ipc["message_id"]);
        }
        assert_ne!(http["message_id"], cli["message_id"]);
    }
    let addr = host.address();
    let (status, receipt) = http(
        addr,
        "POST",
        "/atelier/probe/%E5%9B%9E%E6%98%BE",
        "application/json",
        "[7,8]",
    );
    assert_eq!(status, 200);
    assert_eq!(
        receipt["data"],
        json!({"type":"回显","params":{},"data":[7,8]})
    );
    assert_eq!(
        http(addr, "POST", "/atelier/probe/echo", "application/json", "{").0,
        400
    );
    assert_eq!(
        http(addr, "GET", "/atelier/probe/echo", "application/json", "").0,
        405
    );
    assert_eq!(
        http(addr, "POST", "/atelier/probe", "application/json", "{}").0,
        404
    );
}

#[test]
fn concurrent_http_and_cli_calls_keep_receipts_associated_with_each_request() {
    let host = Host::start(true);
    let addr = host.address();
    thread::scope(|scope| {
        for request_id in 0..16 {
            let dir = &host.dir;
            scope.spawn(move || {
                let data = json!({"id": request_id, "delay": f64::from(15 - request_id) / 100.0});
                let body = data.to_string();
                let receipt = if request_id % 2 == 0 {
                    let (status, receipt) = http(
                        addr,
                        "POST",
                        "/atelier/probe/echo",
                        "application/json",
                        &body,
                    );
                    assert_eq!(status, 200);
                    receipt
                } else {
                    let (success, receipt) = cli(dir, &["probe.echo", &body, "--db", "kernel.db"]);
                    assert!(success);
                    receipt
                };
                assert_eq!(receipt["status"], "completed");
                assert_eq!(
                    receipt["data"],
                    json!({"type":"echo","params":{},"data":data})
                );
            });
        }
    });
}

#[test]
fn cli_works_when_http_is_disabled_by_default() {
    let host = Host::start(false);
    assert!(!host.stdout().contains("HTTP invocation listening"));
    let (success, receipt) = cli(&host.dir, &["probe.echo", "{}"]);
    assert!(success);
    assert_eq!(
        receipt["data"],
        json!({"type":"echo","params":{},"data":{}})
    );
}

#[test]
fn explicit_call_and_legacy_cli_return_equivalent_receipts() {
    let host = Host::start(false);
    let (legacy_ok, legacy) = cli(&host.dir, &["probe.echo", r#"{"n":17}"#]);
    let (call_ok, call) = cli(&host.dir, &["call", "probe.echo", r#"{"n":17}"#]);
    assert!(legacy_ok && call_ok);
    for field in ["status", "target", "data"] {
        assert_eq!(call[field], legacy[field]);
    }
}

#[test]
fn documented_envelope_example_and_defaults_match_the_running_kernel() {
    let host = Host::start(false);
    let help = Command::new(BIN).args(["call", "--help"]).output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("message_type is a required string"));
    assert!(help.contains("each default to an empty JSON object ({})"));
    let example = help.lines().find_map(|line| {
        line.trim().strip_prefix("atelier-kernel call probe.echo '")
            .and_then(|args| args.split_once("' --envelope --db "))
            .map(|(body, _)| body)
    }).expect("call help shows an envelope example");
    let (ok, reply) = cli(&host.dir, &["call", "probe.echo", example, "--envelope"]);
    assert!(ok);
    assert_eq!(reply["data"], json!({"type":"Probe","params":{"origin":42},"data":{"value":17}}));

    let (ok, reply) = cli(&host.dir, &["call", "probe.echo", r#"{"message_type":"Probe"}"#, "--envelope"]);
    assert!(ok);
    assert_eq!(reply["data"], json!({"type":"Probe","params":{},"data":{}}));

    let missing_type = Command::new(BIN).current_dir(&host.dir)
        .args(["call", "probe.echo", "{}", "--envelope"]).output().unwrap();
    assert!(!missing_type.status.success());
    assert!(String::from_utf8_lossy(&missing_type.stderr).contains("missing field"));
}


#[test]
fn builtin_handler_catalog_is_available_offline() {
    let catalog = Command::new(BIN)
        .args(["handlers", "--builtin"])
        .env_remove("ATELIER_CONTROL_TOKEN")
        .output()
        .unwrap();
    assert!(catalog.status.success());
    let catalog = String::from_utf8(catalog.stdout).unwrap();
    for (target, message) in [
        ("kernel.registry", "QueryHandlers"),
        ("kernel.storage", "StorageObjectList"),
        ("kernel.logger", "QueryProgress"),
        ("kernel.telemetry", "SubscribeTelemetry"),
        ("kernel.notify", "SubscribeNotify"),
        ("kernel.runtime", "QueryDomainAssembly"),
        ("kernel.observer", "SubscribeObserver"),
        ("kernel.supervisor", "UpdateDomain"),
    ] {
        let (_, rest) = catalog.split_once(&format!("{target} [builtin]")).unwrap();
        let section = rest.split("\nkernel.").next().unwrap();
        assert!(section.contains(message), "{section}");
    }
    assert!(!catalog.contains("StorageObjectCommit"));
    let help = Command::new(BIN).args(["handlers", "--help"]).output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("without a kernel instance or token"));
}

#[test]
fn local_call_and_http_route_builtins_and_legacy_targets() {
    let host = Host::start(true);
    let query = r#"{"message_type":"QueryHandlers","params":{"target":"probe.echo"}}"#;
    let (ok, discovery) = cli(&host.dir, &["call", "kernel.registry", query, "--envelope"]);
    assert!(ok);
    assert_eq!(discovery["status"], "completed");
    assert_eq!(discovery["target"], "kernel.registry");
    assert_eq!(discovery["data"]["routes"], json!(["probe.echo"]));

    let invalid_query = r#"{"message_type":"QueryHandlers","params":{"scope":"unknown"}}"#;
    let (ok, invalid) = cli(
        &host.dir,
        &["call", "kernel.registry", invalid_query, "--envelope"],
    );
    assert!(!ok);
    assert_eq!(invalid["status"], "contract_invalid");
    assert_eq!(invalid["data"]["error"], "invalid_handler_scope");

    let metric = r#"{"message_type":"MetricTick","data":{"value":7}}"#;
    let (ok, telemetry) = cli(
        &host.dir,
        &["call", "web_ui.metric_tick", metric, "--envelope"],
    );
    assert!(ok);
    assert_eq!(telemetry["status"], "completed");
    assert_eq!(telemetry["target"], "web_ui.metric_tick");
    assert_eq!(telemetry["data"]["status"], "recorded");
    assert_eq!(telemetry["data"]["telemetry_type"], "MetricTick");

    for (path, body, local) in [
        ("/atelier/kernel/registry", query, discovery),
        ("/atelier/kernel/registry", invalid_query, invalid),
        ("/atelier/web_ui/metric_tick", metric, telemetry),
    ] {
        let (status, reply) = http(host.address(), "POST", path, ENVELOPE, body);
        assert_eq!(status, 200);
        for field in ["target", "message_type", "policy", "status", "data"] {
            assert_eq!(reply[field], local[field], "{path} {field}");
        }
    }
}
