//! Explicit integration suite: build SDK example before running this test.
use atelier_kernel::{AtelierKernel, ContractStatus, DomainPipeClient, DomainProcessSpec, KernelBootConfig, KernelToDomainFrame as F};
use serde_json::{json,Value};
use std::{path::PathBuf,time::{Duration,Instant}};
fn terminal(client:&DomainPipeClient)->atelier_kernel::MessageReceipt{
    let deadline=Instant::now()+Duration::from_secs(15);
    loop{
        if let Some(r)=client.drain_frames().into_iter().find_map(|f|match f{F::Receipt(r) if r.status.is_terminal()=>Some(r),_=>None}){
            return r;
        }
        assert!(Instant::now()<deadline,"no terminal receipt");
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn call(client:&DomainPipeClient,target:&str,data:Value)->atelier_kernel::MessageReceipt{
    client.send(vec![target.into()],"IntegrationTest",json!({}),data);
    terminal(client)
}
#[test]
#[ignore="requires built Rust SDK example and Python/Node runtimes; invoked by Rust SDK CI"]
fn rust_python_node_roundtrip(){
    let sdk=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("sdk");
    let executable=sdk.join("rust/target/debug/examples").join(if cfg!(windows){"domain.exe"}else{"domain"});
    assert!(executable.is_file(),"build sdk/rust example first: {}",executable.display());
    let tmp=std::env::temp_dir().join(format!("rust-sdk-e2e-{}",uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let db=tmp.join("kernel.db");
    let root=tmp.join("data");
    let kernel=AtelierKernel::open_with_db_and_root(&db,&root).unwrap();
    let rust=DomainProcessSpec::new("rust_sdk_test",executable.to_string_lossy().to_string(),vec![]);
    let script=tmp.join("peer.py");
    std::fs::write(&script,r#"
import asyncio
from atelier_sdk import AtelierDomain
d=AtelierDomain("py_peer")
@d.handler("echo")
async def echo(msg):
    return msg.data
@d.handler("call_rust")
async def call_rust(msg):
    return (await d.request("rust_sdk_test.echo","Echo",{},msg.data))["data"]
asyncio.run(d.run_async())
"#).unwrap();
    let mut python=DomainProcessSpec::new("py_peer",if cfg!(windows){"python"}else{"python3"},vec![script.to_string_lossy().to_string()]);
    python.env.insert("PYTHONPATH".into(),sdk.join("python").to_string_lossy().to_string());
    python.env.insert("PYTHONIOENCODING".into(),"utf-8".into());
    let script=format!(r#"
const {{ AtelierDomain }} = require({});
const d = new AtelierDomain("node_peer");
d.handler("echo", msg => msg.data);
d.handler("call_rust", async msg => (await d.request("rust_sdk_test.echo","Echo",{{}},msg.data)).data);
d.run();
"#,serde_json::to_string(&sdk.join("nodejs").to_string_lossy()).unwrap());
    let node=DomainProcessSpec::new("node_peer","node",vec!["-e".into(),script]);
    let mut domains=vec![rust,python,node];for d in &mut domains{d.auto_restart=false;}
    kernel.supervisor().boot_from_config(&KernelBootConfig{
        source_path:None,db_path:db.to_string_lossy().to_string(),project_root:root.to_string_lossy().to_string(),
        web_ui_bind:"127.0.0.1:0".into(),web_ui_enabled:false,domains,
    });
    let deadline=Instant::now()+Duration::from_secs(20);
    loop{
        let routes=kernel.router().active_routes();
        if ["rust_sdk_test.echo","py_peer.echo","node_peer.echo"].iter().all(|name|routes.iter().any(|r|r==name)){break;}
        assert!(Instant::now()<deadline,"routes unavailable: {:?}",routes);
        std::thread::sleep(Duration::from_millis(50));
    }
    let client=kernel.attach_domain("verifier");
    let payload=json!({"text":"跨语言 🦀","n":42,"nested":{"bool":true}});
    for target in ["rust_sdk_test.echo","rust_sdk_test.rpc","py_peer.call_rust","node_peer.call_rust"]{
        let r=call(&client,target,payload.clone());assert_eq!(r.status,ContractStatus::Completed,"{:?}",r.data);assert_eq!(r.data.unwrap(),payload);
    }
    for target in ["py_peer.echo","node_peer.echo"]{
        let r=call(&client,"rust_sdk_test.cross_language",json!({"target":target,"payload":payload}));
        assert_eq!(r.status,ContractStatus::Completed,"{:?}",r.data);assert_eq!(r.data.unwrap(),payload);
    }
    let r=call(&client,"rust_sdk_test.storage",json!({}));
    assert_eq!(r.status,ContractStatus::Completed,"{:?}",r.data);
    assert_eq!(r.data.unwrap()["items"][0]["data"]["value"],2);
    let r=call(&client,"rust_sdk_test.fail",json!({}));
    assert_eq!(r.status,ContractStatus::ExecutionFailed);
    assert_eq!(r.data.unwrap()["error"]["code"],"demo");
    drop(client);drop(kernel);
    let _=std::fs::remove_dir_all(&tmp);
}
