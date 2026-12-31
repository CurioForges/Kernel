use atelier_client::{AtelierDomain, CausalContext, DomainExecutionFailed, HandlerResult};
use serde_json::{json, Value};
use std::{
    future::pending,
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;

pub(super) fn register(domain: &AtelierDomain, contract: Value) {
    let saved: Arc<Mutex<Option<CausalContext>>> = Default::default();
    let sdk = domain.clone();
    domain.handler("causal_boundaries", contract, move |msg| {
        let sdk = sdk.clone();
        let saved = saved.clone();
        async move {
            let target = msg.data["target"].as_str().unwrap_or("rust_sdk_test.echo");
            match msg.data["op"].as_str() {
                Some("save") => {
                    *saved.lock().unwrap() = sdk.capture_context();
                    Ok(json!({}))
                }
                Some("late") => {
                    let old = saved.lock().unwrap().clone().unwrap();
                    old.run(async {
                        assert!(sdk
                            .period("expired", async { Ok(json!(null)) })
                            .await
                            .is_err());
                        let receipt = sdk
                            .request(target, "Echo", json!({}), json!({}), None)
                            .await?;
                        Ok(json!({"child":receipt.message_id}))
                    })
                    .await
                }
                Some("fail") => {
                    sdk.period("failure", async {
                        Err(DomainExecutionFailed(
                            json!({"error":"intentional_scope_failure"}),
                        ))
                    })
                    .await
                }
                Some("cancel") => {
                    let context = sdk.capture_context().unwrap();
                    let d = sdk.clone();
                    let (entered, waiting) = oneshot::channel();
                    let task = tokio::spawn(async move {
                        context
                            .run(async {
                                d.period("cancelled", async {
                                    d.log("info", "period is running", json!({})).await?;
                                    let _ = entered.send(());
                                    pending::<HandlerResult>().await
                                })
                                .await
                            })
                            .await
                    });
                    waiting.await.unwrap();
                    task.abort();
                    assert!(task.await.unwrap_err().is_cancelled());
                    Ok(json!({}))
                }
                Some("concurrent") => {
                    let mut tasks = Vec::new();
                    for branch in 0..2 {
                        let context = sdk.capture_context().unwrap();
                        let d = sdk.clone();
                        let target = target.to_owned();
                        let data = json!({"tag":msg.data["tag"], "branch":branch});
                        tasks.push(tokio::spawn(async move {
                            assert!(d.capture_context().is_none());
                            context
                                .run(async {
                                    d.period("same", async {
                                        assert!(d
                                            .period("illegal_nested", async { Ok(json!(null)) })
                                            .await
                                            .is_err());
                                        let receipt = d
                                            .request(&target, "Echo", json!({}), data, None)
                                            .await?;
                                        Ok(json!(receipt.message_id))
                                    })
                                    .await
                                })
                                .await
                        }));
                    }
                    let mut children = Vec::new();
                    for task in tasks {
                        children.push(task.await.unwrap()?);
                    }
                    Ok(json!({"children":children}))
                }
                _ => Err(DomainExecutionFailed(
                    json!({"error":"invalid_fixture_operation"}),
                )),
            }
        }
    });
}
