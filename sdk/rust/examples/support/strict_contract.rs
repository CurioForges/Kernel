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
    let stream_step = Arc::new(AtomicUsize::new(0));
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
        let stream_step = stream_step.clone();
        let domain_ref = domain.clone();
        let events = events.clone();
        let reply_gate = format!("{prefix}.reply");
        let name_for_call = name.to_owned();
        domain.handler(name, definition.clone(), move |msg| {
            let count = count.clone();
            let stream_step = stream_step.clone();
            let domain = domain_ref.clone();
            let events = events.clone();
            let reply_gate = reply_gate.clone();
            let name = name_for_call.clone();
            async move {
                match name.as_str() {
                    "stream_values" => {
                        stream_step.store(0, Ordering::Relaxed);
                        if msg.data == "oversize" {
                            domain.emit_stream(&msg.message_id, json!("x".repeat(16 * 1024 * 1024))).await?;
                        }
                        if msg.data != "empty" {
                            for value in [7, 9] {
                                stream_step.fetch_add(1, Ordering::Relaxed);
                                domain.emit_stream(&msg.message_id, json!(value)).await?;
                                if msg.data == "fail" {
                                    return Err(DomainExecutionFailed(json!({"error": "fixture_interrupted"})));
                                }
                            }
                        }
                        Ok(json!(stream_step.load(Ordering::Relaxed)))
                    }
                    "stream_probe" => Ok(json!(stream_step.load(Ordering::Relaxed))),
                    "stream_bridge" => {
                        let values = Arc::new(Mutex::new(Vec::new()));
                        let consumer = values.clone();
                        let caller = domain.clone();
                        let result = domain.request_stream(
                            "fixture.stream_values", "Values", json!({}), msg.data,
                            move |value| {
                                let caller = caller.clone();
                                let consumer = consumer.clone();
                                async move {
                                    let probe = caller.request(
                                        "fixture.stream_probe", "Probe", json!({}), json!({}), None,
                                    ).await.expect("read stream producer step");
                                    consumer.lock().unwrap().push(json!([value, probe.data]));
                                }
                            },
                        ).await;
                        let values = values.lock().unwrap();
                        Ok(match result {
                            Ok(receipt) => json!({"values": *values, "status": receipt.status, "terminal": receipt.data}),
                            Err(error) => json!({"values": *values, "status": error.status, "terminal": error.data}),
                        })
                    }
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
                    "sized_response" => {
                        let failure = msg.data["failure"] == true;
                        let frame = json!({
                            "frame_type": "receipt", "message_id": msg.message_id, "target": msg.target,
                            "status": if failure { "execution_failed" } else { "completed" },
                            "data": {"payload": ""},
                        });
                        let size = msg.data["wire_bytes"].as_u64().unwrap() as usize
                            - serde_json::to_vec(&frame).unwrap().len()
                            - 1;
                        let payload = json!({"payload": "\u{e9}".repeat(size / 2) + &"x".repeat(size % 2)});
                        if failure {
                            Err(DomainExecutionFailed(payload))
                        } else {
                            Ok(payload)
                        }
                    }
                    "sized_bridge" => {
                        let result = domain
                            .request("fixture.sized_response", "SizedResponse", json!({}), msg.data, None)
                            .await;
                        Ok(match result {
                            Ok(receipt) => json!({
                                "status": receipt.status, "payload_bytes": receipt.data["payload"].as_str().unwrap().len(),
                            }),
                            Err(error) => json!({
                                "status": error.status, "data": error.data, "message_id": error.message_id,
                            }),
                        })
                    }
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
