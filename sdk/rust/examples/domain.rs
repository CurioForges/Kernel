use atelier_sdk::AtelierDomain;
use serde_json::json;
#[tokio::main]
async fn main() -> Result<(),Box<dyn std::error::Error>>{
    let domain=AtelierDomain::new("rust_sdk_test");
    domain.handler("echo","Echo opaque JSON",|msg|async move{Ok(msg.data)});
    let d=domain.clone();
    domain.handler("storage","Storage roundtrip",move|msg|{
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
    domain.handler("storage_page", "StorageQuery page and receipt", move |msg| {
        let d = d.clone();
        async move {
            Ok(match d.storage_query(msg.data).await {
                Ok(page) => page,
                Err(error) => json!({"status": error.status, "data": error.data}),
            })
        }
    });
    let d=domain.clone();
    domain.handler("rpc","Nested SDK request",move|msg|{
        let d=d.clone();async move{
            Ok(d.request("rust_sdk_test.echo","Echo",json!({}),msg.data,None).await?.data)
        }
    });
    let d=domain.clone();
    domain.handler("cross_language","Call a peer domain",move|msg|{
        let d=d.clone();
        async move {
            let target=msg.data["target"].as_str().ok_or_else(||atelier_sdk::DomainExecutionFailed(json!({"error":"missing target"})))?;
            Ok(d.request(target,"Echo",json!({}),msg.data["payload"].clone(),None).await?.data)
        }
    });
    domain.handler("fail","Return opaque application error",|_|async{Err(atelier_sdk::DomainExecutionFailed(json!({"error":{"code":"demo","retryable":false}})))});
    let d=domain.clone();
    domain.handler("file_write","C4 write and reference",move|msg|{
        let d=d.clone();async move{
            let path=msg.data["path"].as_str().unwrap_or("out/rust.bin");
            let bytes=msg.data["text"].as_str().unwrap_or("").as_bytes();
            let meta=d.write_vfs(path,bytes).await?;
            Ok(json!({"meta":meta,"file":d.file_reference(path,None)}))
        }
    });
    let d=domain.clone();
    domain.handler("file_read","C4 explicit file resolution",move|msg|{
        let d=d.clone();async move{
            use tokio::io::AsyncReadExt;
            let mut f=d.open_file_reference(&msg.data["file"]).await?;
            let mut text=String::new();
            f.read_to_string(&mut text).await.map_err(|e|atelier_sdk::DomainExecutionFailed(json!({"error":e.to_string()})))?;
            Ok(json!({"text":text}))
        }
    });
    let d=domain.clone();
    domain.handler("file_delete","C4 delete",move|msg|{
        let d=d.clone();async move{Ok(d.delete_object(msg.data["path"].as_str().unwrap(),None).await?)}
    });
    let d=domain.clone();
    domain.handler("log","Log frame",move|_|{let d=d.clone();async move{d.log("info","rust sdk e2e",json!({})).await?;Ok(json!({"ok":true}))}});
    let d=domain.clone();
    let mode=std::env::args().nth(1).unwrap_or_default();
    let delay=std::env::args().nth(2).and_then(|v|v.parse::<u64>().ok()).unwrap_or(0);
    domain.run_with(move||async move{
        use tokio::io::{AsyncBufReadExt,AsyncWriteExt,BufReader};
        use atelier_sdk::DomainRequestError;
        let error=|reason:String|DomainRequestError{status:"startup_failed".into(),data:json!({"reason":reason}),message_id:None};
        if mode=="bad"{return Err(error("intentional Rust startup failure".into()));}
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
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
