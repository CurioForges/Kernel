//! Two real managed processes operate on each other’s published objects.
use atelier_kernel::{AtelierKernel, DomainProcessSpec, KernelToDomainFrame as F};
use serde_json::json;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

fn terminal(
    client: &atelier_kernel::DomainPipeClient,
    timeout: Duration,
) -> atelier_kernel::MessageReceipt {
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

const DOMAIN: &str = r#"
from atelier_sdk import AtelierDomain,DomainRequestError
import asyncio,sys,os,subprocess
domain=AtelierDomain(sys.argv[1])
@domain.handler("work", dict(purpose="Exercise native C4", version=1, messages=[
    dict(message_type="Work",params_schema=dict(type="object"),data_schema=True,result_schema=True,
        example=dict(params={},data={},result={}))]))
async def work(msg):
    name="out/payload.bin"
    path="payload.bin"
    owner=msg.data.get("owner")
    async def publish():
        params=dict(virtual_path=name,staging_path=path)
        if owner: params["owner"]=owner
        return (await domain.request("kernel.storage","StorageObjectPut",params))["data"]
    if not owner:
        assert os.environ["ENV_FIXTURE"]==sys.argv[1]
        assert not {"ATELIER_FILES_ROOT","ATELIER_C4_STAGE","ATELIER_C4_OBJECTS"} & os.environ.keys()
        with open(path,"wb") as f: f.write(sys.argv[1].encode())
        return await publish()
    meta=await domain.get_object(name,owner)
    assert meta==msg.data
    alias=meta["access_path"]
    with open(alias,"rb+") as f:
        assert f.read()==owner.encode()
        f.seek(0)
        f.write(b"X")
    with open(alias,"rb") as old:
        assert old.read(1)==b"X"
        with open(path,"wb") as f: f.write(b"replacement")
        if os.name=="nt":
            # The CRT reader denies FILE_SHARE_DELETE. The old version must
            # remain intact and publication must be retryable after close.
            try: new=await publish()
            except DomainRequestError as e:
                assert "os error 32" in str(e.data),e.data
                assert old.read()==owner.encode()[1:] and os.path.exists(path)
                old.close()
                new=await publish()
        else: new=await publish()
        assert new["owner"]==owner and new["created_at"]==meta["created_at"]
        if not old.closed: assert old.read()==owner.encode()[1:]
        assert subprocess.check_output([sys.executable,"-c","import sys;print(open(sys.argv[1]).read())",new["access_path"]]).strip()==b"replacement"
    assert (await domain.delete_object(name,owner))["deleted"]
    assert not os.path.exists(alias)
    with open(path,"wb") as f:f.write(b"invalid")
    try: await publish()
    except DomainRequestError as e:
        assert "object_not_found" in str(e.data),e.data
        return {"owner":owner}
    raise AssertionError("foreign creation succeeded")
asyncio.run(domain.run_async())
"#;

#[test]
fn c4_multi_process_object_round_trip() {
    let sdk = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ffi/python");
    let tmp = std::env::temp_dir().join(format!("c4-e2e-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let db = tmp.join("kernel.db");
    let project_root = tmp.join("data");
    let k = AtelierKernel::open_with_db_and_root(&db, &project_root).unwrap();

    for id in ["producer", "consumer"] {
        let mut spec =
            DomainProcessSpec::new(id, python(), vec!["-c".into(), DOMAIN.into(), id.into()]);
        spec.env
            .insert("PYTHONPATH".into(), sdk.display().to_string());
        spec.env.insert("ENV_FIXTURE".into(), id.into());
        spec.auto_restart = false;
        k.spawn_process_domain(spec).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while !["producer.work", "consumer.work"]
        .iter()
        .all(|name| k.router().active_routes().iter().any(|r| r == name))
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let verifier = k.attach_domain("verifier");
    let work = |id: &str, data| {
        verifier.send(vec![format!("{id}.work")], "Work", json!({}), data);
        let receipt = terminal(&verifier, Duration::from_secs(15));
        assert_eq!(
            receipt.status,
            atelier_kernel::ContractStatus::Completed,
            "{receipt:?}"
        );
        receipt.data.unwrap()
    };
    for (a, b) in [("producer", "consumer"), ("consumer", "producer")] {
        let obj = work(a, json!({}));
        assert_eq!(obj["owner"], a);
        assert_eq!(work(b, obj)["owner"], a);
    }
    assert_eq!(k.object_hub().lock().len(), 0);
}
