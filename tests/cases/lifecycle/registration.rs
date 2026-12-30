use atelier_kernel::{AtelierKernel, ContractStatus, KernelToDomainFrame};
use serde_json::json;
use std::sync::{Arc, Barrier, mpsc};
use std::thread;
use std::time::Duration;

#[test]
fn smoke_only_invokes_the_explicit_probe_and_checks_its_receipts_and_log() {
    let dir = std::env::temp_dir().join(format!("kernel-smoke-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("domain.py"),
        r#"
import asyncio
from pathlib import Path
from atelier_sdk import AtelierDomain

domain = AtelierDomain("fixture")

def contract(*kinds):
    return dict(purpose="Check smoke dispatch", version=1, messages=[
        dict(message_type=kind, params_schema={"const": {}}, data_schema={"const": {"kind": kind}},
             result_schema={"const": {"ok": True}},
             example=dict(params={}, data={"kind": kind}, result={"ok": True}))
        for kind in kinds
    ])

@domain.handler("ordinary", contract("Ordinary"))
def ordinary(msg):
    Path(__file__).with_name("ordinary.called").touch()
    return {"ok": True}

@domain.handler("probe", contract("First", "Selected", "NoLog"))
def probe(msg):
    Path(__file__).with_name(msg.data["kind"] + ".called").touch()
    if msg.message_type == "Selected":
        domain.logger.info("selected smoke probe ran")
    return {"ok": True}

async def start():
    domain.logger.info("fixture started")

asyncio.run(domain.run_async(on_start=start))
"#,
    )
    .unwrap();
    let db = dir.join("kernel.db");
    let root = dir.join("files");
    let fixture = AtelierKernel::open_with_db_and_root(&db, &root).unwrap();
    let mut spec = atelier_kernel::DomainProcessSpec::new("fixture", "python3", vec![dir.join("domain.py").display().to_string()]);
    spec.auto_restart = false;
    spec.env.insert("PYTHONPATH".into(), format!("{}/tests/ffi/python", env!("CARGO_MANIFEST_DIR")));
    fixture.spawn_process_domain(spec).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !fixture.router().active_routes().iter().any(|route| route == "fixture.probe") {
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_millis(15));
    }
    drop(fixture);
    let smoke = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
            .args(["--smoke-test", "--db"]).arg(&db)
            .arg("--root").arg(&root)
            .args(args)
            .env(
                "PYTHONPATH",
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ffi/python"),
            )
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.success(), stdout, stderr)
    };

    let (ok, stdout, stderr) = smoke(&[]);
    assert!(
        ok && stdout.contains("registration verified"),
        "{stdout}\n{stderr}"
    );
    assert!(!dir.join("ordinary.called").exists());
    assert!(!dir.join("First.called").exists());
    assert!(!dir.join("Selected.called").exists());

    let (ok, stdout, stderr) =
        smoke(&["--smoke-probe", "", "Ordinary", "selected smoke probe ran"]);
    assert!(
        !ok && stderr.contains("requires a <domain.handler> target"),
        "{stdout}\n{stderr}"
    );
    assert!(!dir.join("ordinary.called").exists());

    let (ok, stdout, stderr) = smoke(&[
        "--smoke-probe",
        "fixture.probe",
        "Missing",
        "selected smoke probe ran",
    ]);
    assert!(
        !ok && stderr.contains("does not declare message type"),
        "{stdout}\n{stderr}"
    );
    assert!(!dir.join("First.called").exists());

    let (ok, stdout, stderr) = smoke(&[
        "--smoke-probe",
        "fixture.probe",
        "Selected",
        "selected smoke probe ran",
    ]);
    assert!(
        ok && stdout.contains("completed all 4 receipt stages")
            && stdout.contains("Verified hub_logs persistence"),
        "{stdout}\n{stderr}"
    );
    assert!(dir.join("Selected.called").exists());
    assert!(!dir.join("ordinary.called").exists());
    assert!(!dir.join("First.called").exists());

    let (ok, stdout, stderr) = smoke(&[
        "--smoke-probe",
        "fixture.probe",
        "NoLog",
        "selected smoke probe ran",
    ]);
    assert!(
        !ok && stderr.contains("No persisted log")
            && stdout.contains("completed all 4 receipt stages"),
        "{stdout}\n{stderr}"
    );
    assert!(dir.join("NoLog.called").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn legacy_process_receives_registration_error_and_cannot_publish_routes() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let dir = std::env::temp_dir().join(format!("legacy-registration-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let receipt_path = dir.join("receipt.json");
    let script = concat!(include_str!("../../../tests/ffi/raw_frames.py"), r#"
import json, os, socket, sys
from pathlib import Path

def pipe(name, mode):
    path = os.environ[name]
    if sys.platform == "win32":
        return open(path, mode+"b")
    client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    client.connect(path)
    return client.makefile(mode+"b")

with pipe("ATELIER_IPC_IN", "r") as reader, pipe("ATELIER_IPC_OUT", "w") as writer:
    writer.write(b"".join(_encode_frame({
        "frame_type":"send", "seq":1, "targets":["kernel.registry"], "message_type":"RegisterHandlers",
        "params":{"handlers":["ping"]}, "data":{},
    })))
    writer.write(b"".join(_encode_frame({"frame_type": "ready"})))
    writer.flush()
    while True:
        receipt = _read_frame(reader)
        if receipt["status"] not in {"sent", "received", "started"}:
            path = Path(sys.argv[1])
            stage = path.with_suffix(".tmp")
            stage.write_text(json.dumps(receipt), encoding="utf-8")
            stage.replace(path)
            break
"#);
    let mut spec = atelier_kernel::DomainProcessSpec::new(
        "legacy",
        if cfg!(windows) { "python" } else { "python3" },
        vec![
            "-c".into(),
            script.into(),
            receipt_path.to_string_lossy().into_owned(),
        ],
    );
    spec.auto_restart = false;
    kernel.supervisor().spawn_process_domain(spec).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let receipt: serde_json::Value = loop {
        if let Ok(result) = std::fs::read(&receipt_path) {
            break serde_json::from_slice(&result).unwrap();
        }
        assert!(kernel.router().active_routes().is_empty());
        assert!(
            std::time::Instant::now() < deadline,
            "legacy process did not receive a rejection"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(receipt["status"], "contract_invalid");
    assert_eq!(receipt["data"]["error"], "handler_contract_required");
    assert!(kernel.router().active_routes().is_empty());
    drop(kernel);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn runtime_queries_finish_while_handler_registration_writes_the_domain_table() {
    let kernel = Arc::new(AtelierKernel::new_in_memory().unwrap());
    kernel.logger().set_console_enabled(false);
    let _domains: Vec<_> = (0..16)
        .map(|i| kernel.attach_domain(&format!("domain_{i}")))
        .collect();
    let barrier = Arc::new(Barrier::new(2));
    let (done, completed) = mpsc::channel();
    for reader in [true, false] {
        let kernel = kernel.clone();
        let barrier = barrier.clone();
        let done = done.clone();
        thread::spawn(move || {
            let client = kernel.attach_domain(if reader {
                "runtime_reader"
            } else {
                "registry_writer"
            });
            barrier.wait();
            for _ in 0..1000 {
                let id = if reader {
                    client.send_one(
                        vec!["kernel.runtime".into()],
                        "QueryRuntime",
                        json!({}),
                        json!({}),
                    )
                } else {
                    client.register_handlers(&[crate::handler_fixture::handler("ping", &["Ping"])])
                };
                assert!(crate::receipt_fixture::through_terminal(&client, Some(&id)).iter().any(|frame| matches!(frame,
                    KernelToDomainFrame::Receipt(r) if r.message_id == id && r.status == ContractStatus::Completed)));
            }
            done.send(()).unwrap();
        });
    }
    for _ in 0..2 {
        completed
            .recv_timeout(Duration::from_secs(10))
            .expect("runtime/registration lock contention stalled a worker");
    }
}
