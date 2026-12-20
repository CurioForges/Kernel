use atelier_sdk::{AtelierDomain, DomainExecutionFailed, DomainRequestError};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

pub async fn run(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let config: Value = serde_json::from_slice(&std::fs::read(&args[0])?)?;
    let prefix = &args[1];
    let domain = AtelierDomain::new("fixture");
    let count = Arc::new(AtomicUsize::new(0));
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let record = |kind| {
        let events = events.clone();
        move |payload| events.lock().unwrap().push(json!([kind, payload]))
    };
    domain.on_log(record("log"));
    domain.on_notify(record("notify"));
    domain.on_observation(record("observation"));
    domain.on_telemetry(record("telemetry"));
    for definition in config["handlers"].as_array().unwrap() {
        let name = definition["name"].as_str().unwrap();
        let count = count.clone();
        let domain_ref = domain.clone();
        let events = events.clone();
        let reply_gate = format!("{prefix}.reply");
        let name_for_call = name.to_owned();
        domain.handler(name, definition.clone(), move |msg| {
            let count = count.clone();
            let domain = domain_ref.clone();
            let events = events.clone();
            let reply_gate = reply_gate.clone();
            let name = name_for_call.clone();
            async move {
                match name.as_str() {
                    "terminal_encoding" => match msg.data["kind"].as_str() {
                        Some("legal") => Err(DomainExecutionFailed(
                            json!({"code": "expected", "details": [null, false, 4]}),
                        )),
                        Some("conversion") => serde_json::to_value(
                            std::collections::BTreeMap::from([(vec![1], 2)]),
                        )
                        .map_err(|error| {
                            DomainExecutionFailed(
                                json!({"error": "conversion", "reason": error.to_string()}),
                            )
                        }),
                        Some("panic") => panic!("fixture handler panic"),
                        Some("exit") => std::process::exit(17),
                        _ => unreachable!(),
                    },
                    "read" => Ok(json!({"calls": count.load(Ordering::Relaxed)})),
                    "scalar" | "collision" => Ok(msg.data),
                    "events" => Ok(json!(*events.lock().unwrap())),
                    "discover" => Ok(match domain.query_handlers(msg.data).await {
                        Ok(result) => result,
                        Err(error) => json!({"status":error.status,"error":error.data["error"]}),
                    }),
                    "bridge" => {
                        let discovery = domain.query_handlers(json!({"target": "fixture.exercise"})).await?;
                        let version = &discovery["handlers"][0]["contract"]["version"];
                        let result = if let Some(scalar) = msg.data.get("scalar") {
                            domain.request("fixture.scalar", "Scalar", json!({}), scalar.clone(), None).await
                        } else {
                            domain.request("fixture.exercise", "Exercise", json!({}), msg.data, None).await
                        };
                        Ok(match result {
                            Ok(receipt) => json!({"status": receipt.status, "result": receipt.data, "version": version}),
                            Err(error) => json!({"status": error.status, "result": error.data, "version": version}),
                        })
                    }
                    _ => {
                        count.fetch_add(1, Ordering::Relaxed);
                        match msg.data["action"].as_str() {
                            Some("bad_result") => return Ok(json!({"secret_result": "fixture secret"})),
                            Some("fail") => return Err(DomainExecutionFailed(json!({"code": "fixture_failed"}))),
                            Some("hold") => {
                                while !Path::new(&reply_gate).exists() {
                                    tokio::time::sleep(Duration::from_millis(5)).await;
                                }
                            }
                            _ => {}
                        }
                        Ok(if let Some(value) = msg.data.get("value") {
                            json!({"value": value})
                        } else {
                            json!({"text": msg.data["text"]})
                        })
                    }
                }
            }
        });
    }
    domain
        .run_with(
            || async {
                if config["handlers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|handler| handler["name"] == "events")
                {
                    domain.subscribe_logs().await?;
                    domain.subscribe_notify().await?;
                    domain.subscribe_observer().await?;
                    domain.subscribe_telemetry().await?;
                }
                std::fs::write(format!("{prefix}.started"), "").map_err(|error| {
                    DomainRequestError {
                        status: "fixture_startup_failed".into(),
                        data: json!({"reason": error.to_string()}),
                        message_id: None,
                    }
                })?;
                if config["gate_start"] == true {
                    while !Path::new(&format!("{prefix}.release")).exists() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
                Ok(())
            },
            || async { Ok(()) },
        )
        .await?;
    Ok(())
}
