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
    let d=domain.clone();
    domain.handler("rpc","Nested SDK request",move|msg|{
        let d=d.clone();async move{
            Ok(d.request("rust_sdk_test.echo","Echo",json!({}),msg.data,None).await?.data)
        }
    });
    domain.run().await?;
    Ok(())
}
