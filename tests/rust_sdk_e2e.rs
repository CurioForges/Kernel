//! Explicit integration suite: build SDK example before running this test.
#[path = "cases/sdk/strict_contracts.rs"]
mod strict_contracts;
#[path = "cases/sdk/storage_associations.rs"]
mod storage_associations;
#[path = "cases/sdk/domain_events.rs"]
mod domain_events;

use atelier_kernel::{AtelierKernel, ContractStatus, DomainPipeClient, DomainProcessSpec, KernelToDomainFrame as F};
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
    let sdk=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ffi");
    let executable=sdk.join("../../target/debug/examples").join(if cfg!(windows){"domain.exe"}else{"domain"});
    assert!(executable.is_file(),"build client example first: {}",executable.display());
    let tmp=std::env::temp_dir().join(format!("rust-sdk-e2e-{}",uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let db=tmp.join("kernel.db");
    let root=tmp.join("data");
    let kernel=std::sync::Arc::new(AtelierKernel::open_with_db_and_root(&db,&root).unwrap());
    let mut rust=DomainProcessSpec::new("rust_sdk_test",executable.to_string_lossy().to_string(),vec![]);
    let script=tmp.join("peer.py");
    std::fs::write(&script,r#"
import asyncio, json, os
from atelier_sdk import AtelierDomain, DomainRequestError
d=AtelierDomain("py_peer")
ready_results = []
association_events = []
d.on_ready_result(ready_results.append)
d.on_domain_event(association_events.append)

def contract(*types):
    return dict(purpose="Exercise SDK integration", version=1, messages=[
        dict(message_type=kind, params_schema=dict(type="object"), data_schema=True, result_schema=True,
             example=dict(params=dict(), data=dict(), result=dict()))
        for kind in types
    ])

@d.handler("echo", contract("IntegrationTest", "Echo"))
async def echo(msg):
    return msg.data
@d.handler("call_rust", contract("IntegrationTest"))
async def call_rust(msg):
    return (await d.request("rust_sdk_test.echo","Echo",{},msg.data))["data"]
@d.handler("batch_wait", contract("IntegrationTest"))
async def batch_wait(msg):
    targets = ["rust_sdk_test.fail", "rust_sdk_test.echo", "rust_sdk_test.batch_blocked"]
    failure, success, late = await d.fanout(targets, "IntegrationTest", {}, {}, timeout=1)
    assert failure["error"]["status"] == "execution_failed"
    assert failure["error"]["data"] == {"error":{"code":"demo","retryable":False}}
    assert success["ok"]["target"] == targets[1] and success["ok"]["data"] == {}
    assert success["ok"]["status"] == "completed"
    assert late["error"]["status"] == "local_timeout"
    assert d.stats()["results"] == 0
    await d.request("rust_sdk_test.batch_release", "IntegrationTest")
    return [failure["error"]["message_id"], success["ok"]["message_id"], late["error"]["message_id"]]
@d.handler("storage_page", contract("IntegrationTest"))
async def storage_page(msg):
    try:
        return await d.storage_query(**msg.data)
    except DomainRequestError as error:
        return {"status": error.status, "data": error.data}
@d.handler("association", contract("IntegrationTest"))
async def association(msg):
    data = msg.data
    try:
        match data["op"]:
            case "query":
                if "group" in data:
                    return await d.storage_association_query(data["group"])
                return await d.storage_association_query()
            case "probe": return {"ready":ready_results, "events":association_events}
            case "insert": return await d.storage_insert(data["id"], "associations", data["data"], **data.get("options", {}))
            case "update": return await d.storage_update(data["id"], data["data"], data.get("patch", True), **data.get("options", {}))
            case "delete": return await d.storage_delete(data.get("id"), "associations")
    except DomainRequestError as error:
        return {"status": error.status, "data": error.data}
@d.handler("file_read", contract("IntegrationTest"))
async def file_read(msg):
    with open(msg.data["file"]["access_path"],"rb") as f:
        return {"text":f.read().decode("utf-8")}
@d.handler("file_write", contract("IntegrationTest"))
async def file_write(msg):
    with open("python.bin","wb") as f:
        f.write(b"from python")
    return {"file":(await d.request("kernel.storage","StorageObjectPut",dict(virtual_path="out/python.bin",staging_path="python.bin")))["data"]}
async def prepare_associations():
    seed = json.loads(os.environ.get("ATELIER_FIXTURE_ASSOCIATION_RECORD", "null"))
    if seed and not (await d.storage_query(record_id=seed["id"]))["items"]:
        await d.storage_insert(seed["id"], "associations", seed["data"])
    await d.subscribe_domain_events()

asyncio.run(d.run_async(on_start=prepare_associations,
    storage_associations=json.loads(os.environ.get("ATELIER_FIXTURE_ASSOCIATIONS", "[]"))))
"#).unwrap();
    let mut python=DomainProcessSpec::new("py_peer",if cfg!(windows){"python"}else{"python3"},vec![script.to_string_lossy().to_string()]);
    python.env.insert("PYTHONPATH".into(),sdk.join("python").to_string_lossy().to_string());
    python.env.insert("PYTHONIOENCODING".into(),"utf-8".into());
    let script=format!(r#"
const {{ AtelierDomain }} = require({});
const assert = require("node:assert/strict");
const d = new AtelierDomain(process.env.ATELIER_FIXTURE_DOMAIN || "node_peer");
const readyResults = [];
const associationEvents = [];
let drainServer;
d.onReadyResult(result => readyResults.push(result));
d.onDomainEvent(event => associationEvents.push(event));
function contract(...types) {{
  return {{ purpose: "Exercise SDK integration", version: 1, messages: types.map(message_type => ({{
    message_type, params_schema: {{ type: "object" }}, data_schema: true, result_schema: true,
    example: {{ params: {{}}, data: {{}}, result: {{}} }},
  }})) }};
}}
d.handler("echo", msg => msg.data, contract("IntegrationTest", "Echo", "Volatile"));
d.handler("batch_wait", async () => {{
  const targets = ["rust_sdk_test.fail", "rust_sdk_test.echo", "rust_sdk_test.batch_blocked"];
  const [failure, success, late] = await d.fanout(targets, "IntegrationTest", {{}}, {{}}, 1);
  assert.equal(failure.error.status, "execution_failed");
  assert.deepEqual(failure.error.data, {{ error: {{ code: "demo", retryable: false }} }});
  assert.equal(success.ok.target, targets[1]);
  assert.equal(success.ok.status, "completed");
  assert.deepEqual(success.ok.data, {{}});
  assert.equal(late.error.status, "local_timeout");
  assert.equal(d.stats().results, 0);
  await d.request("rust_sdk_test.batch_release", "IntegrationTest");
  return [failure.error.message_id, success.ok.message_id, late.error.message_id];
}}, contract("IntegrationTest"));
d.handler("storage_page", async msg => {{
    try {{
        return await d.storageQuery(msg.data);
    }} catch (error) {{
        return {{status: error.status, data: error.data}};
    }}
}}, contract("IntegrationTest"));
d.handler("association", async msg => {{
  const data = msg.data;
  try {{
    switch (data.op) {{
      case "query": return await d.storageAssociationQuery(data.group);
      case "probe": return {{ ready: readyResults, events: associationEvents }};
      case "subscribe": return await d.subscribeDomainEvents();
      case "delete": return await d.storageDelete(data.id);
      case "insert": return await d.storageInsert(data.id, "associations", data.data, data.options?.upsert, data.options);
      case "wait-update": {{
        const files = require("node:fs/promises");
        const gate = process.env.ATELIER_FIXTURE_DRAIN_GATE;
        await files.writeFile(gate + ".ready", "");
        while (!(await files.stat(gate + ".go").then(() => true, () => false))) {{
          await new Promise(resolve => setTimeout(resolve, 5));
        }}
        return await d.storageUpdate(data.id, data.data);
      }}
      case "update": return await d.storageUpdate(data.id, data.data, data.patch, data.options);
    }}
  }} catch (error) {{
    return {{status: error.status, data: error.data}};
  }}
}}, contract("IntegrationTest"));
d.handler("call_rust", async msg => (await d.request("rust_sdk_test.echo","Echo",{{}},msg.data)).data, contract("IntegrationTest"));
d.handler("file_read",async msg=>({{text:await require("fs/promises").readFile(msg.data.file.access_path,"utf8")}}),contract("IntegrationTest"));
d.handler("file_write",async ()=>{{await require("fs/promises").writeFile("node.bin","from node");return {{file:(await d.request("kernel.storage","StorageObjectPut",{{virtual_path:"out/node.bin",staging_path:"node.bin"}})).data}};}},contract("IntegrationTest"));
d.run({{
  storageAssociations: process.env.ATELIER_FIXTURE_ASSOCIATION_FILE
    ? JSON.parse(require("node:fs").readFileSync(process.env.ATELIER_FIXTURE_ASSOCIATION_FILE, "utf8"))
    : process.env.ATELIER_FIXTURE_ASSOCIATIONS === undefined
    ? undefined : JSON.parse(process.env.ATELIER_FIXTURE_ASSOCIATIONS),
  onStart: async () => {{
    const binding = d.bindings.drain_fixture;
    if (binding) {{
      drainServer = require("node:net").createServer(socket => socket.write("ready\n"));
      await new Promise((resolve, reject) => {{
        drainServer.once("error", reject);
        drainServer.listen(binding.port, binding.host, resolve);
      }});
    }}
    const seed = JSON.parse(process.env.ATELIER_FIXTURE_ASSOCIATION_RECORD || "null");
    if (seed && !(await d.storageQuery({{ record_id: seed.id }})).items.length) {{
      await d.storageInsert(seed.id, "associations", seed.data);
    }}
    await d.subscribeDomainEvents();
    const gate = process.env.ATELIER_FIXTURE_READY_GATE;
    if (gate) {{
      const files = require("node:fs/promises");
      await files.writeFile(gate + ".ready", "");
      while (!(await files.stat(gate + ".go").then(() => true, () => false))) {{
        await new Promise(resolve => setTimeout(resolve, 5));
      }}
      await files.writeFile(gate + ".finishing", "");
    }}
    if (process.env.ATELIER_FIXTURE_STARTUP_WRITE !== "1") return;
    try {{
      await d.storageUpdate("node", {{ x: 1000 }});
    }} catch (error) {{
      if (error.data?.error === "association_not_authorized") return;
      throw error;
    }}
    throw new Error("protected write was accepted during candidate startup");
  }},
  onClose: () => drainServer?.close(),
}});
"#,serde_json::to_string(&sdk.join("nodejs").to_string_lossy()).unwrap());
    let mut node=DomainProcessSpec::new("node_peer","node",vec!["-e".into(),script]);
    for spec in [&mut rust, &mut python, &mut node] {
        spec.env.insert("ATELIER_FIXTURE_ASSOCIATIONS".into(),
            storage_associations::declarations(&spec.domain_id).to_string());
        spec.env.insert("ATELIER_FIXTURE_ASSOCIATION_RECORD".into(),
            storage_associations::seed(&spec.domain_id).to_string());
    }
    let rust_spec = rust.clone();
    let node_spec = node.clone();
    let python_spec = python.clone();
    let mut domains=vec![rust,python,node];for d in &mut domains{d.auto_restart=false;}
    for spec in domains { kernel.spawn_process_domain(spec).unwrap(); }
    let deadline=Instant::now()+Duration::from_secs(20);
    loop{
        let routes=kernel.router().active_routes();
        if ["rust_sdk_test.echo","py_peer.echo","node_peer.echo"].iter().all(|name|routes.iter().any(|r|r==name)){break;}
        assert!(Instant::now()<deadline,"routes unavailable: {:?}",routes);
        std::thread::sleep(Duration::from_millis(50));
    }
    let client=kernel.attach_domain("verifier");
    let audit = rusqlite::Connection::open(&db).unwrap();
    for peer in ["rust_sdk_test", "py_peer", "node_peer"] {
        let batch = call(&client, &format!("{peer}.batch_wait"), json!({}));
        assert_eq!(batch.status, ContractStatus::Completed, "{peer}: {batch:?}");
        let batch = batch.data.unwrap();
        let ids = batch.as_array().unwrap();
        assert_eq!(ids.len(), 3);
        for (id, status) in ids.iter().zip(["execution_failed", "completed", "completed"]) {
            // The local fanout deadline does not cancel the durable child.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let recorded = loop {
                let observed: rusqlite::Result<String> = audit.query_row(
                    "SELECT status FROM audit WHERE message_id=?1", [id.as_str().unwrap()], |row| row.get(0),
                );
                match observed {
                    Ok(value) if value == status || std::time::Instant::now() >= deadline => break value,
                    Ok(_) | Err(rusqlite::Error::QueryReturnedNoRows) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                    other => break other.unwrap(),
                }
            };
            assert_eq!(recorded, status, "{peer}: {id}");
        }

        let storage = |body| {
            let result = call(&client, &format!("{peer}.association"), body);
            assert_eq!(result.status, ContractStatus::Completed, "{peer}: {result:?}");
            result.data.unwrap()
        };
        let row = "insert-default-probe";
        assert_eq!(storage(json!({"op":"insert","id":row,"data":{"value":1}}))["inserted"], true);
        assert_eq!(storage(json!({"op":"insert","id":row,"data":{"value":2}}))["upserted"], true);
        let duplicate = storage(json!({"op":"insert","id":row,"data":{"value":3},"options":{"upsert":false}}));
        assert_eq!(duplicate["status"], "execution_failed");
        assert_eq!(storage(json!({"op":"insert","id":row,"data":{"value":4},"options":{"upsert":true}}))["upserted"], true);
        if peer != "rust_sdk_test" {
            let invalid = storage(json!({"op":"insert","id":row,"data":{"value":5},"options":{"upsert":"true"}}));
            assert_eq!(invalid["status"], "contract_invalid");
        }
        let row_data = call(&client, &format!("{peer}.storage_page"), json!({"record_id":row}));
        assert_eq!(row_data.data.unwrap()["items"][0]["data"], json!({"value":4}));
        assert_eq!(storage(json!({"op":"update","id":"absent","data":{"value":1}}))["updated_count"], 0);
        let missing = storage(json!({"op":"update","id":"absent","data":{"value":1},"options":{"expected_revision":{"values":"stale"}}}));
        assert_eq!(missing["data"]["error"], "association_revision_conflict");
    }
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
    for (id, rank) in [("a", -2), ("b", 10), ("c", 10)] {
        client.storage_insert(json!({"record_id": id, "category": "page"}), json!({"rank": rank}));
        assert_eq!(terminal(&client).status, ContractStatus::Completed);
    }
    // A single cross-domain aggregate must exceed both the row and byte page budgets.
    let padding = "x".repeat(1100);
    for n in 1..=2001 {
        client.storage_insert(
            json!({"record_id":format!("job{n}"),"category":"history"}),
            json!({"n":n,"payload":padding}),
        );
        assert_eq!(terminal(&client).status, ContractStatus::Completed);
    }
    for target in ["py_peer.storage_page", "node_peer.storage_page", "rust_sdk_test.storage_page"] {
        for (mut params, mut expected) in [
            (json!({"aggregate":"count","category":"history"}), json!({"count":2001})),
            (json!({"aggregate":"exists","filter":{"n":2001}}), json!({"exists":true})),
            (json!({"aggregate":"count","category":"page","filter":{"rank":10}}), json!({"count":2})),
            (json!({"aggregate":"exists","record_id":"a"}), json!({"exists":true})),
            (json!({"aggregate":"exists","record_id":"missing"}), json!({"exists":false})),
            (json!({"aggregate":"count","category":"missing"}), json!({"count":0})),
        ] {
            params["domain"] = json!("verifier");
            expected["domain"] = json!("verifier");
            let result = call(&client, target, params);
            assert_eq!(result.status, ContractStatus::Completed);
            assert_eq!(result.data.unwrap(), expected, "{target}");
        }
        for invalid in [
            json!({"aggregate":"count","limit":500}),
            json!({"aggregate":"exists","page":false}),
            json!({"aggregate":"sum"}),
        ] {
            let error = call(&client, target, invalid).data.unwrap();
            assert_eq!(error["status"], "contract_invalid", "{target}: {error}");
            assert_eq!(error["data"]["error"], "invalid_storage_query");
        }
        let mut query = json!({
            "domain": "verifier", "category": "page", "page": true, "limit": 1, "cursor": null,
            "order_by": {"column": "data", "key": "rank", "type": "integer", "direction": "desc"},
        });
        let first = call(&client, target, query.clone()).data.unwrap();
        assert_eq!(first["items"][0]["record_id"], "c", "{target}: {first}");
        assert_eq!(first["has_more"], true);
        query["cursor"] = first["next_cursor"].clone();
        query["limit"] = json!(2);
        let second = call(&client, target, query.clone()).data.unwrap();
        assert_eq!(second["items"][0]["record_id"], "b", "{target}: {second}");
        assert_eq!(second["items"][1]["record_id"], "a");
        assert_eq!(second["has_more"], false);
        assert_eq!(second["next_cursor"], Value::Null);
        query["cursor"] = json!("changed");
        let error = call(&client, target, query).data.unwrap();
        assert_eq!(error["status"], "contract_invalid", "{target}: {error}");
        assert_eq!(error["data"]["error"], "invalid_storage_query");
        let legacy = call(&client, target, json!({"domain":"verifier","record_id":"a"})).data.unwrap();
        assert_eq!(legacy["count"], 1, "{target}: {legacy}");
        assert!(legacy.get("has_more").is_none());
    }
    let r=call(&client,"rust_sdk_test.fail",json!({}));
    assert_eq!(r.status,ContractStatus::ExecutionFailed);
    assert_eq!(r.data.unwrap()["error"]["code"],"demo");
    for text in ["first rust object","overwritten rust object"] {
        let result=call(&client,"rust_sdk_test.file_write",json!({"path":"out/rust.bin","text":text}));
        assert_eq!(result.status,ContractStatus::Completed,"{:?}",result.data);
        let data=result.data.unwrap();
        assert_eq!(data["meta"]["size"],text.len());
        for peer in ["py_peer.file_read","node_peer.file_read","rust_sdk_test.file_read"]{
            let r=call(&client,peer,json!({"file":data["file"]}));
            assert_eq!(r.status,ContractStatus::Completed,"{peer}: {:?}",r.data);
            assert_eq!(r.data.unwrap()["text"],text);
        }
    }
    for (peer,expected) in [("py_peer.file_write","from python"),("node_peer.file_write","from node")]{
        let r=call(&client,peer,json!({}));assert_eq!(r.status,ContractStatus::Completed,"{:?}",r.data);
        let r=call(&client,"rust_sdk_test.file_read",r.data.unwrap());
        assert_eq!(r.status,ContractStatus::Completed,"{:?}",r.data);assert_eq!(r.data.unwrap()["text"],expected);
    }
    let r=call(&client,"rust_sdk_test.file_delete",json!({"path":"out/rust.bin"}));assert_eq!(r.status,ContractStatus::Completed,"{:?}",r.data);
    let r=call(&client,"rust_sdk_test.file_read",json!({"file":{"owner":"rust_sdk_test","virtual_path":"out/rust.bin","access_path":"objects/rust_sdk_test/out/rust.bin"}}));
    assert_eq!(r.status,ContractStatus::ContractInvalid);
    let r=call(&client,"rust_sdk_test.log",json!({}));assert_eq!(r.status,ContractStatus::Completed,"{:?}",r.data);
    assert!(kernel.logger().recent_logs().iter().any(|r|r.source_domain.as_deref()==Some("rust_sdk_test")&&r.message.contains("rust sdk e2e")));
    storage_associations::exercise(&kernel, &client, &db, rust_spec, node_spec, python_spec);
    drop(client);drop(kernel);
    let _=std::fs::remove_dir_all(&tmp);
}

#[test]
#[ignore="requires built SDK example; invoked by Rust SDK CI"]
fn rust_managed_ports_ready_and_failed_update(){
    use std::net::{TcpListener,TcpStream};
    use std::io::{BufRead,BufReader,Write};
    fn query(address:&str,expected:&str)->TcpStream{
        let deadline=Instant::now()+Duration::from_secs(10);
        loop{
            if let Ok(mut s)=TcpStream::connect(address){
                s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut got=String::new();
                if s.write_all(b"ping\n").is_ok()&&BufReader::new(s.try_clone().unwrap()).read_line(&mut got).is_ok()&&got.trim()==expected{return s;}
            }
            assert!(Instant::now()<deadline,"public port never returned {expected}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn line(s:&mut TcpStream)->String{
        s.write_all(b"ping\n").unwrap();let mut got=String::new();BufReader::new(s.try_clone().unwrap()).read_line(&mut got).unwrap();got.trim().into()
    }
    let public=TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    let executable=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/debug/examples").join(if cfg!(windows){"domain.exe"}else{"domain"});
    let make=|mode:&str,delay:&str|->DomainProcessSpec{
        serde_json::from_value(json!({"domain_id":"rust_sdk_test","command":executable.to_string_lossy(),"args":[mode,delay],"auto_restart":false,"ports":[{"name":"http","listen":public}]})).unwrap()
    };
    let k=AtelierKernel::new_in_memory().unwrap();
    k.supervisor().spawn_process_domain(make("old","0")).unwrap();
    let old=k.supervisor().get_pid("rust_sdk_test").unwrap();
    let mut held=query(&public,"old");
    std::thread::scope(|scope|{
        let spec=make("new","500");
        let update=scope.spawn(||k.supervisor().update_process_domain("rust_sdk_test",Some(spec),None,Duration::from_secs(8)).unwrap());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(line(&mut held),"old");
        assert_ne!(update.join().unwrap().new_pid,old);
    });
    let mut fresh=query(&public,"new");
    assert_eq!(line(&mut held),"old");
    let current=k.supervisor().get_pid("rust_sdk_test");
    let err=k.supervisor().update_process_domain("rust_sdk_test",Some(make("bad","0")),None,Duration::from_secs(5));
    assert!(err.as_ref().unwrap_err().to_string().contains("intentional Rust startup failure"),"{err:?}");
    assert_eq!(k.supervisor().get_pid("rust_sdk_test"),current);
    assert_eq!(line(&mut fresh),"new");let _=query(&public,"new");
    drop(held);drop(fresh);
    k.supervisor().stop_process_domain("rust_sdk_test");
    drop(k);
    assert!(TcpListener::bind(&public).is_ok(),"relay port not released");
}

#[path = "cases/sdk/causal.rs"]
mod causal;
