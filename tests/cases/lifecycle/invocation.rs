use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_atelier-kernel");
use super::control_detach::{ControlClient, ProgressWatch};
#[path = "storage_association_recovery.rs"]
mod storage_association_recovery;
const FIXTURE: &str = r#"
import asyncio, contextvars, json, pathlib, sys
from atelier_sdk import AtelierDomain, DomainExecutionFailed, DomainRequestError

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

if "stream" in sys.argv:
    @domain.handler("stream", dict(purpose="Exercise native streaming", version=1, messages=[
        dict(message_type="stream", result_mode="stream", params_schema={"const": {}},
             data_schema={"type": "object"}, chunk_schema={"type": "integer"},
             result_schema={"const": 2}, example=dict(params={}, data={}, chunk=7, result=2))
    ]))
    async def values(msg):
        name = msg.data.get("name")
        try:
            if name == "cli":
                pathlib.Path(__file__).with_name("cli.started").touch()
                details = await msg.wait_cancelled()
                pathlib.Path(__file__).with_name("cli.cancelled").write_text(details["cause"])
                raise DomainExecutionFailed(details)
            for value in (7, 9):
                await domain.emit_stream(msg.message_id, value)
            return 2
        finally:
            if name:
                pathlib.Path(__file__).with_name(name + ".released").touch()

async def run_probe():
    while not pathlib.Path(__file__).with_name("invoke.ready").exists():
        await asyncio.sleep(0.01)
    receipts = asyncio.Queue()
    domain.on_receipt(receipts.put_nowait)
    results = []
    for target, data in (
        ("probe.echo", {"key": "值"}),
        ("probe.echo", {"fail": True}),
        ("probe.missing", {}),
    ):
        try:
            message_id = (await domain.request(target, "Probe", {"origin": 42}, data))["message_id"]
        except DomainRequestError as error:
            message_id = error.message_id
        while True:
            receipt = await receipts.get()
            assert receipt["message_id"] == message_id
            if receipt["status"] not in ("sent", "received", "started"):
                results.append(receipt)
                break
    result = pathlib.Path(__file__).with_name(sys.argv[1])
    temporary = result.with_suffix(".tmp")
    temporary.write_text(json.dumps(results), encoding="utf-8")
    temporary.replace(result)

async def ready():
    # This independent caller outlives the borrowed startup scope.
    asyncio.create_task(run_probe(), context=contextvars.Context())

asyncio.run(domain.run_async(on_start=ready))
"#;

struct Host {
    child: Child,
    dir: PathBuf,
}

impl Host {
    fn start(streaming: bool) -> Self {
        let dir = std::env::temp_dir().join(format!("atelier-invoke-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("probe.py"), FIXTURE).unwrap();
        let mut args=vec!["-u".to_owned(),dir.join("probe.py").display().to_string(),"ipc.json".to_owned()];
        if streaming {args.push("stream".to_owned());}
        let spec = json!({
            "domain_id": "probe",
                "command": if cfg!(windows) { "python" } else { "python3" },
                "args": args,
                "auto_restart": false,
                "env": {
                    "PYTHONPATH": Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ffi/python")
                }
        });
        let pipe = format!("invoke-{}", uuid::Uuid::new_v4().simple());
        let child = Command::new(BIN)
            .args(["--control-pipe", &pipe, "--db", "./data/atelier_kernel.db", "--root", "./data"])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(fs::File::create(dir.join("stdout.log")).unwrap())
            .stderr(fs::File::create(dir.join("stderr.log")).unwrap())
            .spawn()
            .unwrap();
        // Establish process cleanup before awaiting any startup event.
        let mut host = Self { child, dir };
        let logs = host.log_paths();
        let mut control = ControlClient::for_child(&pipe, &mut host.child, logs);
        let attached = control.call("attach", json!({"spec":spec}));
        assert_eq!(attached["ok"], true, "{attached}");
        let mut watch = ProgressWatch::new(host.log_paths());
        loop {
            let snapshot = control.call("snapshot", json!({"domain":"probe"}));
            assert_eq!(snapshot["ok"], true, "{snapshot}");
            let status = &snapshot["data"]["status"];
            if status == "active" {
                watch.completed("probe Active");
                break;
            }
            assert!(
                status != "faulted" && status != "stopped",
                "probe terminated during startup: {snapshot}{}", watch.diagnostics()
            );
            watch.observe(Some(&mut host.child), status.to_string(), "probe Active");
            thread::sleep(Duration::from_millis(10));
        }
        fs::write(host.dir.join("invoke.ready"), "").unwrap();
        host.wait_for_ipc_fixture();
        host
    }

    fn wait_for_ipc_fixture(&mut self) {
        self.wait_for_marker("ipc.json");
    }

    fn log_paths(&self) -> Vec<PathBuf> {
        ["stdout.log", "stderr.log", "kernel.log", "kernel.err"]
            .iter().map(|name| self.dir.join(name)).filter(|path| path.exists()).collect()
    }

    fn wait_for_marker(&mut self, name: &str) {
        let mut watch = ProgressWatch::new(self.log_paths());
        while !self.dir.join(name).exists() {
            watch.observe(Some(&mut self.child), "marker absent", name);
            thread::sleep(Duration::from_millis(20));
        }
        watch.completed(name);
    }
}

#[test]
fn native_cli_flushes_stream_results_and_cancels_disconnected_calls() {
    let mut host = Host::start(true);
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

    let (ok, missing_consumer) = cli(&host.dir, &["call", "probe.stream", "{}"]);
    assert!(!ok);
    assert_eq!(missing_consumer["data"]["error"], "stream_consumer_required");

    let mut disconnected = Command::new(BIN).current_dir(&host.dir)
        .args(["call", "probe.stream", r#"{"name":"cli"}"#, "--stream"])
        .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    host.wait_for_marker("cli.started");
    disconnected.kill().unwrap();
    disconnected.wait().unwrap();
    host.wait_for_marker("cli.released");
    host.wait_for_marker("cli.cancelled");

    assert_eq!(fs::read_to_string(host.dir.join("cli.cancelled")).unwrap(), "invocation_cancelled");

    let (ok, receipt) = cli(&host.dir, &["call", "probe.echo", "{}"]);
    assert!(ok);
    assert_eq!(receipt["status"], "completed");
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if thread::panicking() {
            // CI captures these logs even if the temporary fixture is cleaned.
            eprintln!("failed host fixture {}{}", self.dir.display(),
                ProgressWatch::new(self.log_paths()).diagnostics());
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn envelope(data: Value) -> Value {
    json!({"message_type": "Probe", "params": {"origin": 42}, "data": data})
}

fn cli_output(dir: &Path, args: &[&str]) -> Output {
    let started = Instant::now();
    let output = Command::new(BIN)
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    eprintln!("[fixture timing] CLI {args:?}: {:?}", started.elapsed());
    output
}

fn cli(dir: &Path, args: &[&str]) -> (bool, Value) {
    let output = cli_output(dir, args);
    let body = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "CLI receipt: {e}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.success(), body)
}

#[test]
fn cli_and_domain_ipc_return_the_same_kernel_receipt_fields() {
    let host = Host::start(false);
    let ipc: Vec<Value> =
        serde_json::from_slice(&fs::read(host.dir.join("ipc.json")).unwrap()).unwrap();
    let cases = [
        ("echo", json!({"key": "值"}), "completed"),
        ("echo", json!({"fail": true}), "execution_failed"),
        ("missing", json!({}), "target_invalid"),
    ];
    for ((handler, payload, terminal), ipc) in cases.into_iter().zip(ipc) {
        let body = envelope(payload).to_string();
        let (success, cli) = cli(
            &host.dir,
            &[&format!("probe.{handler}"), &body, "--envelope"],
        );
        assert_eq!(success, terminal == "completed");
        assert_eq!(ipc["status"], terminal);
        for field in ["target", "message_type", "policy", "status", "data"] {
            assert_eq!(cli[field], ipc[field], "CLI {handler} {field}");
        }
        assert!(cli["message_id"].as_str().unwrap().starts_with("msg_"));
        assert!(cli["logical_id"].is_string());
        assert!(cli["seq"].is_u64());
        assert!(cli["timestamp"].is_i64());
        assert_ne!(cli["message_id"], ipc["message_id"]);
    }
    let (success, receipt) = cli(&host.dir, &["call", "probe.回显", "[7,8]"]);
    assert!(success);
    assert_eq!(
        receipt["data"],
        json!({"type":"回显","params":{},"data":[7,8]})
    );
}

#[test]
fn concurrent_cli_calls_keep_receipts_associated_with_each_request() {
    let host = Host::start(false);
    thread::scope(|scope| {
        for request_id in 0..16 {
            let dir = &host.dir;
            scope.spawn(move || {
                let data = json!({"id": request_id, "delay": f64::from(15 - request_id) / 100.0});
                let body = data.to_string();
                let (success, receipt) = cli(dir, &["probe.echo", &body, "--db", "data/atelier_kernel.db"]);
                assert!(success);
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
fn removed_http_option_is_rejected_before_either_host_opens_its_database() {
    let dir = tempfile::tempdir().unwrap();
    let help = cli_output(dir.path(), &["--help"]);
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(!help.contains("--http-listen"));
    assert!(!help.contains("--headless"));

    let pipe = format!("invoke-reject-{}", uuid::Uuid::new_v4().simple());
    for (mut args, db) in [
        (vec!["--db", "ordinary.db", "--root", "data"], "ordinary.db"),
        (
            vec![
                "--control-pipe",
                pipe.as_str(),
                "--db",
                "control.db",
                "--root",
                "data",
            ],
            "control.db",
        ),
    ] {
        args.extend(["--http-listen", "127.0.0.1:0"]);
        let output = cli_output(dir.path(), &args);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("--http-listen has been removed"));
        assert!(!dir.path().join(db).exists());
    }
}

#[test]
fn removed_config_is_rejected_by_host_and_invocation() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = format!("removed-config-{}", uuid::Uuid::new_v4().simple());
    for args in [
        vec!["--config", "former.json"],
        vec!["--config", "former.json", "--control-pipe", &pipe, "--db", "new.db", "--root", "files"],
        vec!["call", "probe.echo", "{}", "--config", "former.json", "--db", "new.db"],
    ] {
        let output = cli_output(dir.path(), &args);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("--config has been removed"));
        assert!(!dir.path().join("new.db").exists());
        assert!(!dir.path().join("data").exists());
    }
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
fn local_call_routes_builtins_and_rejects_unregistered_targets() {
    let host = Host::start(false);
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
        &["call", "kernel.telemetry", metric, "--envelope"],
    );
    assert!(ok);
    assert_eq!(telemetry["status"], "completed");
    assert_eq!(telemetry["target"], "kernel.telemetry");
    assert_eq!(telemetry["data"]["status"], "recorded");
    assert_eq!(telemetry["data"]["telemetry_type"], "MetricTick");

    let bare_address = cli_output(&host.dir, &["call", "web_ui", metric, "--envelope"]);
    assert!(!bare_address.status.success());
    assert!(
        String::from_utf8_lossy(&bare_address.stderr)
            .contains("expected a <domain>.<handler> address")
    );

    for target in [
        "web_ui.metric_tick",
        "web_ui.push_alert",
        "web_ui.unregistered",
        "web_ui_extra.unregistered",
    ] {
        let (ok, reply) = cli(&host.dir, &["call", target, metric, "--envelope"]);
        assert!(!ok, "{target}: {reply}");
        assert_eq!(reply["status"], "target_invalid", "{target}: {reply}");
        assert_eq!(reply["target"], target);
        assert_eq!(reply["data"]["error"], "target_not_found_or_inactive");
    }
}
