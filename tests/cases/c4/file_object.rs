//! C4 文件对象消息 e2e：生产方写 `vfs://` 并把**文件对象**放进消息，消费方收到原生文件对象。

use atelier_kernel::{AtelierKernel, DomainProcessSpec, KernelToDomainFrame as F};
use serde_json::json;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

fn terminal(client: &atelier_kernel::DomainPipeClient, timeout: Duration) -> atelier_kernel::MessageReceipt {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(r) = client.drain_frames().into_iter().find_map(|f| match f {
            F::Receipt(r) if r.status.is_terminal() => Some(r),
            _ => None,
        }) {
            return r;
        }
        assert!(Instant::now() < deadline, "no terminal receipt");
        std::thread::sleep(Duration::from_millis(20));
    }
}

const PRODUCER: &str = r#"
from atelier_sdk import AtelierDomain
domain = AtelierDomain("c4")


def contract(*types):
    return dict(purpose="Exercise SDK integration", version=1, messages=[
        dict(message_type=kind, params_schema=dict(type="object"), data_schema=True, result_schema=True,
             example=dict(params=dict(), data=dict(), result=dict()))
        for kind in types
    ])

@domain.handler("write", contract("Write"))
async def write(msg):
    domain.enable_file_interception()
    with open("vfs://out/payload.bin", "wb") as f:
        f.write(b"hello-file-object")
    with open("vfs://out/payload.bin", "rb") as f:
        res = await domain.request("consumer.take", "Take", {}, {"report": f})
    return {"content": res["data"]["content"], "is_file": res["data"]["is_file"]}

import asyncio
asyncio.run(domain.run_async())
"#;

const CONSUMER: &str = r#"
from atelier_sdk import AtelierDomain
domain = AtelierDomain("c4")

def contract(*types):
    return dict(purpose="Exercise SDK integration", version=1, messages=[
        dict(message_type=kind, params_schema=dict(type="object"), data_schema=True, result_schema=True,
             example=dict(params=dict(), data=dict(), result=dict()))
        for kind in types
    ])

@domain.handler("take", contract("Take"))
async def take(msg):
    f = msg.data["report"]
    content = f.read().decode()
    # 读写都允许：往同一个文件对象追加/改写，验证不被只读限制
    f.seek(0)
    f.write(b"X" * len(content))
    f.flush()
    return {"content": content, "is_file": hasattr(f, "write")}

import asyncio
asyncio.run(domain.run_async())
"#;

#[test]
fn c4_file_object_round_trip() {
    let sdk = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ffi/python");
    let tmp = std::env::temp_dir().join(format!("c4-file-obj-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let db = tmp.join("kernel.db");
    let project_root = tmp.join("data");
    let k = AtelierKernel::open_with_db_and_root(&db, &project_root).unwrap();

    let spec = |id: &str, script: &str| -> DomainProcessSpec {
        let mut s = DomainProcessSpec::new(id, python(), vec!["-c".into(), script.to_string()]);
        s.env.insert("PYTHONPATH".into(), sdk.to_string_lossy().to_string());
        s.auto_restart = false;
        s
    };
    k.spawn_process_domain(spec("producer", PRODUCER)).unwrap();
    k.spawn_process_domain(spec("consumer", CONSUMER)).unwrap();

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let routes = k.router().active_routes();
        if routes.iter().any(|r| r == "producer.write") && routes.iter().any(|r| r == "consumer.take") {
            break;
        }
        assert!(Instant::now() < deadline, "domains did not register: {routes:?}");
        std::thread::sleep(Duration::from_millis(50));
    }

    let verifier = k.attach_domain("verifier");
    verifier.send(vec!["producer.write".into()], "Write", json!({}), json!({}));
    let produced = terminal(&verifier, Duration::from_secs(15));
    assert_eq!(produced.status, atelier_kernel::ContractStatus::Completed, "{:?}", produced.data);
    let data = produced.data.unwrap();
    assert_eq!(data["content"], "hello-file-object");
    assert_eq!(data["is_file"], true);

    let virtual_path = "out/payload.bin";
    verifier.send(vec!["kernel.storage".into()], "StorageObjectGet",
        json!({"owner":"producer","virtual_path":virtual_path}), json!({}));
    let object = terminal(&verifier, Duration::from_secs(15));
    assert_eq!(object.status, atelier_kernel::ContractStatus::Completed, "{object:?}");
    let physical = PathBuf::from(object.data.unwrap()["physical_path"].as_str().unwrap());
    let saved = physical.with_extension("saved");
    std::fs::rename(&physical, &saved).unwrap();
    std::fs::create_dir(&physical).unwrap();
    let send_reference = || {
        verifier.send(vec!["consumer.take".into()], "Take", json!({}),
            json!({"report":{"__atelier_file__":{"owner":"producer","virtual_path":virtual_path}}}));
        terminal(&verifier, Duration::from_secs(15))
    };
    let failed = send_reference();
    assert_eq!(failed.status, atelier_kernel::ContractStatus::ExecutionFailed, "{failed:?}");
    let error = failed.data.unwrap();
    assert_eq!(error["error"], "handler_exception");
    let reason = error["reason"].as_str().unwrap();
    for detail in ["open object", "owner='producer'", virtual_path, "physical_path=", "'rb+'",
        physical.file_name().unwrap().to_str().unwrap()] {
        assert!(reason.contains(detail), "{reason}");
    }
    assert!(reason.contains("IsADirectoryError") || reason.contains("PermissionError"), "{reason}");
    std::fs::remove_dir(&physical).unwrap();
    std::fs::rename(&saved, &physical).unwrap();
    let readable = send_reference();
    assert_eq!(readable.status, atelier_kernel::ContractStatus::Completed, "{readable:?}");
    assert_eq!(readable.data.unwrap()["content"], "X".repeat("hello-file-object".len()));

    let _ = std::fs::remove_dir_all(&tmp);
}
