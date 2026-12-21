//! Real IPC regression: storage results exceeding the former 2 MiB output budget.
#[cfg(target_os = "linux")]
#[test]
fn large_checkpoint_query_returns_over_real_pipe_without_replacing_domain() {
    use atelier_kernel::{AtelierKernel, DomainProcessSpec};
    use std::time::{Duration, Instant};
    let result = std::env::temp_dir().join(format!(
        "atelier-large-storage-{}.json",
        uuid::Uuid::new_v4()
    ));
    let script = r#"
import os,json,sys,socket
# 响应帧可达 12 MiB：必须用带缓冲的 makefile，否则 readline() 会退化成逐字节
# syscall（实测 buffering=0 读 12 MiB 一行要 15s 以上，缓冲后 0.06s）。
def _o(n,m):
 s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM); s.connect(os.environ[n]); return s.makefile(m,buffering=1<<20)
r=_o('ATELIER_IPC_IN','rb')
w=_o('ATELIER_IPC_OUT','wb')
def call(seq,kind,params,data):
 w.write((json.dumps(dict(frame_type='send',seq=seq,targets=['kernel.storage'],message_type=kind,params=params,data=data))+'\n').encode());w.flush()
 while True:
  f=json.loads(r.readline())
  if f.get('seq')==seq and f.get('status')=='completed':return f
payload='x'*(12*1024*1024)
call(1,'StorageInsert',{'record_id':'checkpoint','category':'checkpoints'},{'payload':payload})
for seq in (2,3):
 f=call(seq,'StorageQuery',{'category':'checkpoints'}, {})
 assert f['data']['items'][0]['data']['payload']==payload
with open(sys.argv[1],'w') as out:json.dump({'queries':2,'bytes':len(payload)},out)
# Remain connected so the host can assert this generation is still alive.
while r.readline():pass
"#;
    let k = AtelierKernel::new_in_memory().unwrap();
    let spec: DomainProcessSpec = serde_json::from_value(serde_json::json!({
        "domain_id":"large_storage", "command":"python3",
        "args":["-c",script,result.to_str().unwrap()], "auto_restart":false
    }))
    .unwrap();
    k.supervisor().spawn_process_domain(spec).unwrap();
    let pid = k.supervisor().get_pid("large_storage").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !result.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let passed = result.exists();
    let same_pid = k.supervisor().get_pid("large_storage") == Some(pid);
    k.supervisor().stop_process_domain("large_storage");
    let _ = std::fs::remove_file(result);
    assert!(passed, "large storage results did not arrive over IPC");
    assert!(same_pid, "large query replaced the domain process");
}

#[test]
fn python_sdk_keeps_large_payload_and_followup_on_same_domain_transport() {
    use atelier_kernel::{AtelierKernel, ContractStatus, DomainProcessSpec, KernelToDomainFrame};
    use serde_json::json;
    use std::time::{Duration, Instant};

    // A public SDK domain, not a replacement transport. A large body travels
    // kernel -> Python on delivery and Python -> kernel on completion.
    const DOMAIN: &str = r#"
import asyncio
from atelier_sdk import AtelierDomain

domain = AtelierDomain("large_roundtrip")
contract = dict(purpose="Native large-frame transport", version=1, messages=[
    dict(message_type="Echo", params_schema={"const": {}}, data_schema=True,
         result_schema=True, example=dict(params={}, data={}, result={}))
])

@domain.handler("echo", contract)
async def echo(message):
    return message.data

asyncio.run(domain.run_async())
"#;

    let sandbox = tempfile::tempdir().unwrap();
    let script = sandbox.path().join("echo.py");
    std::fs::write(&script, DOMAIN).unwrap();
    let k = AtelierKernel::open_with_db_and_root(
        &sandbox.path().join("kernel.db"),
        &sandbox.path().join("objects"),
    )
    .unwrap();
    let mut spec = DomainProcessSpec::new(
        "large_roundtrip",
        if cfg!(windows) { "python" } else { "python3" },
        vec![script.to_str().unwrap().to_owned()],
    );
    spec.env.insert(
        "PYTHONPATH".into(),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("sdk/python")
            .to_str()
            .unwrap()
            .to_owned(),
    );
    spec.auto_restart = false;
    k.supervisor().spawn_process_domain(spec).unwrap();
    struct Stop<'a>(&'a AtelierKernel);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.supervisor().stop_process_domain("large_roundtrip");
        }
    }
    let _stop = Stop(&k);
    let pid = k.supervisor().get_pid("large_roundtrip").unwrap();
    let ready = Instant::now() + Duration::from_secs(15);
    while !k
        .router()
        .active_routes()
        .iter()
        .any(|r| r == "large_roundtrip.echo")
    {
        assert!(Instant::now() < ready, "Python domain did not register");
        std::thread::sleep(Duration::from_millis(10));
    }

    let client = k.attach_domain("transport_fixture");
    for text in ["01aZc89!+/mr=".repeat(240_000), "after-large-frame".into()] {
        let body = json!({"marker": text});
        let ids = client.send(
            vec!["large_roundtrip.echo".into()],
            "Echo",
            json!({}),
            body.clone(),
        );
        assert_eq!(ids.len(), 1);
        let deadline = Instant::now() + Duration::from_secs(45);
        let terminal = loop {
            let frames = client.drain_frames();
            if let Some(receipt) = frames.into_iter().find_map(|frame| match frame {
                KernelToDomainFrame::Receipt(receipt)
                    if receipt.message_id == ids[0] && receipt.status.is_terminal() =>
                {
                    Some(receipt)
                }
                _ => None,
            }) {
                break receipt;
            }
            assert!(Instant::now() < deadline, "no correlated terminal receipt");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(terminal.status, ContractStatus::Completed);
        assert!(
            terminal.data.as_ref() == Some(&body),
            "IPC payload was altered or truncated"
        );
        assert_eq!(k.supervisor().get_pid("large_roundtrip"), Some(pid));
    }
}
