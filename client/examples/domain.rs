use atelier_client::{AtelierDomain, DomainExecutionFailed, StorageAssociationDeclaration, StorageAssociationWriteOptions};
use serde_json::{Value, json};

#[path = "support/strict_contract.rs"]
mod strict_contract;
#[path = "support/domain_events.rs"]
mod domain_events;
#[path = "support/causal.rs"]
mod causal;

fn contract(purpose: &str, types: &[&str], data: (Value, Value), result: (Value, Value)) -> Value {
    let messages: Vec<_> = types.iter().map(|message_type| json!({
        "message_type": message_type,
        "params_schema": {"const": {}},
        "data_schema": data.0,
        "result_schema": result.0,
        "example": {"params": {}, "data": data.1, "result": result.1},
    })).collect();
    json!({"purpose": purpose, "version": 1, "messages": messages})
}

fn opaque_json() -> (Value, Value) { (json!(true), json!({"text": "hello"})) }
fn empty() -> (Value, Value) { (json!({"const": {}}), json!({})) }
fn object(example: Value) -> (Value, Value) { (json!({"type": "object"}), example) }


#[tokio::main]
async fn main() -> Result<(),Box<dyn std::error::Error>>{
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--strict-contract-fixture") => return strict_contract::run(args.collect()).await,
        Some("--domain-events-fixture") => return domain_events::run(args.collect()).await,
        _ => {}
    }
    let domain=AtelierDomain::new("rust_sdk_test");
    causal::register(&domain, contract("Exercise handler scope boundaries", &["IntegrationTest"], opaque_json(), opaque_json()));
    let d = domain.clone();
    domain.handler("causal", contract("Observe a nested call", &["IntegrationTest"], opaque_json(), opaque_json()), move |msg| {
        let d = d.clone();
        async move {
            d.period("nested", async {
                d.log("info", "rust causal period", json!({})).await?;
                let target = msg.data["target"].as_str().unwrap_or("rust_sdk_test.echo");
                let result = d.request(target, "Echo", json!({}), json!({"value":"rust"}), None).await?;
                Ok(json!({"child":result.message_id}))
            }).await
        }
    });
    domain.handler("echo", contract("Echo opaque JSON", &["echo", "Echo", "IntegrationTest"], opaque_json(), opaque_json()),|msg|async move{Ok(msg.data)});
    let d=domain.clone();
    domain.handler("storage", contract("Storage roundtrip", &["IntegrationTest"], empty(), object(json!({"items": [{"data": {"value": 2}}], "count": 1}))),move|msg|{
        let d=d.clone();
        async move{
            let id=msg.message_id;
            d.storage_insert(&id,"test",json!({"value":1}),true).await?;
            d.storage_update(&id,json!({"value":2}),true).await?;
            let rows=d.storage_query(json!({"record_id":id})).await?;
            d.storage_delete(json!({"record_id":id})).await?;
            Ok(rows)
        }
    });
    let d = domain.clone();
    domain.handler("storage_page", contract("StorageQuery page and receipt", &["IntegrationTest"], object(json!({"limit": 1, "page": true})), object(json!({"items": [], "count": 0, "has_more": false}))), move |msg| {
        let d = d.clone();
        async move {
            Ok(match d.storage_query(msg.data).await {
                Ok(page) => page,
                Err(error) => json!({"status": error.status, "data": error.data}),
            })
        }
    });
    let d = domain.clone();
    let association_observations = std::sync::Arc::new(std::sync::Mutex::new((Vec::new(), Vec::new())));
    let observe_ready = association_observations.clone();
    domain.on_ready_result(move |result| observe_ready.lock().unwrap().0.push(result));
    let observe_event = association_observations.clone();
    domain.on_domain_event(move |event| {
        let observe_event = observe_event.clone();
        async move { observe_event.lock().unwrap().1.push(event); }
    });
    domain.handler(
        "association",
        contract("Exercise storage association methods", &["IntegrationTest"], opaque_json(), opaque_json()),
        move |msg| {
            let d = d.clone();
            let association_observations = association_observations.clone();
            async move {
                let input = msg.data;
                let group_id = input["group"].as_str();
                let record_id = input["id"].as_str().unwrap_or_default();
                let options = || -> Result<StorageAssociationWriteOptions, DomainExecutionFailed> {
                    serde_json::from_value(input["options"].clone()).or_else(|error| {
                        if input["options"].is_null() { Ok(Default::default()) } else { Err(error) }
                    }).map_err(|error| DomainExecutionFailed(json!({"reason":error.to_string()})))
                };
                let result = match input["op"].as_str() {
                    Some("query") => d.storage_association_query(group_id).await,
                    Some("probe") => {
                        let state = association_observations.lock().unwrap();
                        return Ok(json!({"ready":state.0,"events":state.1}));
                    }
                    Some("delete") => d.storage_delete(json!({"record_id":record_id})).await,
                    Some("insert") => d.storage_insert_with_associations(
                        record_id, "associations", input["data"].clone(), input["options"]["upsert"].as_bool().unwrap_or(true), options()?,
                    ).await,
                    Some("update") => d.storage_update_with_associations(
                        record_id, input["data"].clone(), input["patch"] != false, options()?,
                    ).await,
                    _ => return Err(DomainExecutionFailed(json!({"error":"unknown test operation"}))),
                };
                Ok(result.unwrap_or_else(|error| json!({"status":error.status,"data":error.data})))
            }
        },
    );
    let d=domain.clone();
    domain.handler("rpc", contract("Nested SDK request", &["IntegrationTest"], opaque_json(), opaque_json()),move|msg|{
        let d=d.clone();async move{
            Ok(d.request("rust_sdk_test.echo","Echo",json!({}),msg.data,None).await?.data)
        }
    });
    let d=domain.clone();
    domain.handler("cross_language", contract("Call a peer domain", &["IntegrationTest"], (json!({"type": "object", "required": ["target", "payload"], "properties": {"target": {"type": "string"}}}), json!({"target": "rust_sdk_test.echo", "payload": {"text": "hello"}})), opaque_json()),move|msg|{
        let d=d.clone();
        async move {
            let target=msg.data["target"].as_str().ok_or_else(||atelier_client::DomainExecutionFailed(json!({"error":"missing target"})))?;
            Ok(d.request(target,"Echo",json!({}),msg.data["payload"].clone(),None).await?.data)
        }
    });
    domain.handler("fail", contract("Return opaque application error", &["IntegrationTest"], empty(), (json!({"const": {"ok": true}}), json!({"ok": true}))),|_|async{Err(atelier_client::DomainExecutionFailed(json!({"error":{"code":"demo","retryable":false}})))});
    let batch_gate = std::sync::Arc::new(tokio::sync::Notify::new());
    let wait_for_release = batch_gate.clone();
    domain.handler("batch_blocked", contract("Hold a batch item", &["IntegrationTest"], empty(), empty()), move |_| {
        let gate = wait_for_release.clone();
        async move { gate.notified().await; Ok(json!({})) }
    });
    domain.handler("batch_release", contract("Release a batch item", &["IntegrationTest"], empty(), empty()), move |_| {
        batch_gate.notify_one();
        async { Ok(json!({})) }
    });
    let d = domain.clone();
    domain.handler("batch_wait", contract("Check ordered waits for a real batch", &["IntegrationTest"], empty(), opaque_json()), move |_| {
        let d = d.clone();
        async move {
            let targets = ["rust_sdk_test.fail", "rust_sdk_test.echo", "rust_sdk_test.batch_blocked"];
            let ids = d.send_many(&targets, "IntegrationTest", json!({}), json!({}), None).await?;
            let batch = d.wait_results(&ids, Some(std::time::Duration::from_secs(1))).await;
            let failed = batch[0].as_ref().unwrap_err();
            assert_eq!(failed.message_id.as_deref(), Some(ids[0].as_str()));
            assert_eq!(failed.status, "execution_failed");
            assert_eq!(failed.data, json!({"error":{"code":"demo","retryable":false}}));
            let success = batch[1].as_ref().unwrap();
            assert_eq!(success.message_id, ids[1]);
            assert_eq!(success.target, targets[1]);
            assert_eq!(success.data, json!({}));
            assert_eq!(batch[2].as_ref().unwrap_err().status, "local_timeout");
            assert_eq!(d.stats().results, 1);
            assert!(!d.forget_result(&ids[0])? && !d.forget_result(&ids[1])?);
            d.request("rust_sdk_test.batch_release", "IntegrationTest", json!({}), json!({}), None).await?;
            assert_eq!(d.wait_result(&ids[2], None).await?.message_id, ids[2]);
            assert_eq!(d.stats().results, 0);
            Ok(json!(ids))
        }
    });
    let d=domain.clone();
    domain.handler("file_write", contract("C4 write and reference", &["IntegrationTest"], object(json!({"path": "out/rust.bin", "text": "hello"})), object(json!({"meta": {"size": 5}, "file": {"owner":"rust_sdk_test","virtual_path":"out/rust.bin","access_path":"objects/rust_sdk_test/out/rust.bin"}}))),move|msg|{
        let d=d.clone();async move{
            let path=msg.data["path"].as_str().unwrap_or("out/rust.bin");
            let bytes=msg.data["text"].as_str().unwrap_or("").as_bytes();
            let meta=d.write_vfs(path,bytes).await?;
            Ok(json!({"meta":meta,"file":meta}))
        }
    });
    domain.handler("file_read", contract("C4 explicit file resolution", &["IntegrationTest"], (json!({"type": "object", "required": ["file"], "properties": {"file": {"x-atelier-c4":true}}}), json!({"file": {"owner":"rust_sdk_test","virtual_path":"out/rust.bin","access_path":"objects/rust_sdk_test/out/rust.bin"}})), object(json!({"text": "hello"}))),move|msg|{
        async move{
            use tokio::io::AsyncReadExt;
            let mut f=tokio::fs::File::open(msg.data["file"]["access_path"].as_str().unwrap()).await.map_err(|e|atelier_client::DomainExecutionFailed(json!({"error":e.to_string()})))?;
            let mut text=String::new();
            f.read_to_string(&mut text).await.map_err(|e|atelier_client::DomainExecutionFailed(json!({"error":e.to_string()})))?;
            Ok(json!({"text":text}))
        }
    });
    let d=domain.clone();
    domain.handler("file_delete", contract("C4 delete", &["IntegrationTest"], (json!({"type": "object", "required": ["path"], "properties": {"path": {"type": "string"}}}), json!({"path": "out/rust.bin"})), object(json!({"deleted": true}))),move|msg|{
        let d=d.clone();async move{Ok(d.delete_object(msg.data["path"].as_str().unwrap(),None).await?)}
    });
    let d=domain.clone();
    domain.handler("log", contract("Log frame", &["IntegrationTest"], empty(), (json!({"const": {"ok": true}}), json!({"ok": true}))),move|_|{let d=d.clone();async move{d.log("info","rust sdk e2e",json!({})).await?;Ok(json!({"ok":true}))}});
    let d=domain.clone();
    let mode=std::env::args().nth(1).unwrap_or_default();
    let delay=std::env::args().nth(2).and_then(|v|v.parse::<u64>().ok()).unwrap_or(0);
    let associations: Vec<StorageAssociationDeclaration> = match std::env::var("ATELIER_FIXTURE_ASSOCIATIONS") {
        Ok(raw) => serde_json::from_str(&raw)?,
        Err(_) => Vec::new(),
    };
    domain.run_with_associations(&associations, move||async move{
        use tokio::io::{AsyncBufReadExt,AsyncWriteExt,BufReader};
        use atelier_client::DomainRequestError;
        let error=|reason:String|DomainRequestError{status:"startup_failed".into(),data:json!({"reason":reason}),message_id:None};
        if mode=="bad"{return Err(error("intentional Rust startup failure".into()));}
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        if let Ok(raw) = std::env::var("ATELIER_FIXTURE_ASSOCIATION_RECORD") {
            let seed: Value = serde_json::from_str(&raw).map_err(|e|error(e.to_string()))?;
            let id = seed["id"].as_str().unwrap();
            if d.storage_query(json!({"record_id":id})).await?["items"].as_array().unwrap().is_empty() {
                d.storage_insert(id, "associations", seed["data"].clone(), true).await?;
            }
            d.subscribe_domain_events().await?;
        }
        if let Some(bindings)=d.bindings().as_object(){
            for ep in bindings.values(){
                let host=ep["host"].as_str().unwrap();
                let port=ep["port"].as_u64().unwrap() as u16;
                let listener=tokio::net::TcpListener::bind((host,port)).await.map_err(|e|error(e.to_string()))?;
                let mode=mode.clone();
                tokio::spawn(async move{
                    while let Ok((stream,_))=listener.accept().await{
                        let mode=mode.clone();
                        tokio::spawn(async move{
                            let (r,mut w)=stream.into_split();let mut r=BufReader::new(r);let mut line=String::new();
                            while let Ok(n)=r.read_line(&mut line).await{
                                if n==0{break;}if w.write_all(format!("{mode}\n").as_bytes()).await.is_err(){break;}line.clear();
                            }
                        });
                    }
                });
            }
        }
        Ok(())
    },||async{Ok(())}).await?;
    Ok(())
}
