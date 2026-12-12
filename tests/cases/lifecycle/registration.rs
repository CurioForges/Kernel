use atelier_kernel::{AtelierKernel, ContractStatus, KernelToDomainFrame};
use serde_json::json;
use std::sync::{Arc, Barrier, mpsc};
use std::thread;
use std::time::Duration;

#[test]
fn legacy_process_receives_registration_error_and_cannot_publish_routes() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let dir = std::env::temp_dir().join(format!("legacy-registration-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let receipt_path = dir.join("receipt.json");
    let script = r#"
import json, os, socket, sys
from pathlib import Path

def pipe(name, mode):
    path = os.environ[name]
    if sys.platform == "win32":
        return open(path, mode)
    client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    client.connect(path)
    return client.makefile(mode, encoding="utf-8")

with pipe("ATELIER_IPC_IN", "r") as reader, pipe("ATELIER_IPC_OUT", "w") as writer:
    writer.write(json.dumps({
        "frame_type":"send", "seq":1, "targets":["kernel.registry"], "message_type":"RegisterHandlers",
        "params":{"handlers":["ping"]}, "data":{},
    }) + "\n")
    writer.write(json.dumps({"frame_type": "ready"}) + "\n")
    writer.flush()
    for line in reader:
        receipt = json.loads(line)
        if receipt["status"] not in {"sent", "received", "started"}:
            path = Path(sys.argv[1])
            stage = path.with_suffix(".tmp")
            stage.write_text(line, encoding="utf-8")
            stage.replace(path)
            break
"#;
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
                assert!(client.drain_frames().iter().any(|frame| matches!(frame,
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
