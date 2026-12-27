use atelier_sdk::{AtelierDomain, DomainExecutionFailed, DomainRequestError};
use atelier_sdk::RequestOptions;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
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
    let session_resources = Arc::new(Mutex::new(HashSet::<String>::new()));
    let session_destroyed = Arc::new(tokio::sync::Notify::new());
    let session_released = Arc::new(tokio::sync::Notify::new());
    domain.on_domain_event({
        let resources = session_resources.clone();
        let destroyed = session_destroyed.clone();
        move |event| {
            let resources = resources.clone();
            let destroyed = destroyed.clone();
            async move {
                if event["event_type"] == "SessionDestroyed" {
                    if let Some(id) = event["object"]["id"].as_str() {
                        resources.lock().unwrap().remove(id);
                        destroyed.notify_one();
                    }
                }
            }
        }
    });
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
        let session_resources = session_resources.clone();
        let session_destroyed = session_destroyed.clone();
        let session_released = session_released.clone();
        let reply_gate = format!("{prefix}.reply");
        let name_for_call = name.to_owned();
        domain.handler(name, definition.clone(), move |msg| {
            let count = count.clone();
            let stream_step = stream_step.clone();
            let domain = domain_ref.clone();
            let events = events.clone();
            let session_resources = session_resources.clone();
            let session_destroyed = session_destroyed.clone();
            let session_released = session_released.clone();
            let reply_gate = reply_gate.clone();
            let name = name_for_call.clone();
            async move {
                match name.as_str() {
                    "session_work" => {
                        let session = msg.session.as_ref().unwrap();
                        let id = session.session_id.as_str();
                        if session.opening {
                            session_resources.lock().unwrap().insert(id.to_owned());
                        }
                        if !session_resources.lock().unwrap().contains(id) {
                            return Err(DomainExecutionFailed(json!({"error": "fixture_resource_missing"})));
                        }
                        if msg.data["exit"] == true {
                            std::process::exit(17);
                        }
                        if msg.message_type == "SessionValues" {
                            for value in [7, 9] {
                                let sent = domain.emit_stream(&msg.message_id, json!(value)).await;
                                if sent.is_err() && matches!(msg.data.as_str(), Some("cancel" | "abandon")) {
                                    session_released.notify_one();
                                }
                                sent?;
                            }
                        }
                        Ok(json!(7))
                    }
                    "session_bridge" => {
                        let target = "fixture.session_work";
                        let first = domain.open_session(target, "SessionWork", json!({}), json!({})).await?
                            .data["session_id"].as_str().unwrap().to_owned();
                        let second = domain.open_session(target, "SessionWork", json!({}), json!({})).await?
                            .data["session_id"].as_str().unwrap().to_owned();
                        let values = Arc::new(Mutex::new(Vec::new()));
                        let samples = values.clone();
                        domain.request(
                            target, "SessionValues", json!({}), json!("keep"),
                            RequestOptions::default().in_session(&second).on_chunk(move |value| {
                                samples.lock().unwrap().push(value);
                                std::future::ready(())
                            }),
                        ).await?;
                        let close = Arc::new(Mutex::new(None));
                        let closes = close.clone();
                        let closer = domain.clone();
                        let owned_id = first.clone();
                        let failure = domain.request(
                            target, "SessionValues", json!({}), json!("cancel"),
                            RequestOptions::default().in_session(&first).on_chunk(move |_| {
                                let closer = closer.clone();
                                let id = owned_id.clone();
                                *closes.lock().unwrap() = Some(tokio::spawn(async move {
                                    closer.close_session(target, &id).await
                                }));
                                std::future::pending::<()>()
                            }),
                        ).await.expect_err("closing the session cancels its stream");
                        let close = close.lock().unwrap().take().unwrap();
                        close.await.unwrap()?;
                        session_released.notified().await;
                        session_destroyed.notified().await;
                        let observed = Arc::new(tokio::sync::Notify::new());
                        let entered = observed.clone();
                        let consumer = domain.clone();
                        let active = second.clone();
                        let task = tokio::spawn(async move {
                            consumer.request(
                                target, "SessionValues", json!({}), json!("abandon"),
                                RequestOptions::default().in_session(&active).on_chunk(move |_| {
                                    entered.notify_one();
                                    std::future::pending::<()>()
                                }),
                            ).await
                        });
                        observed.notified().await;
                        task.abort();
                        let abandoned = task.await.is_err_and(|error| error.is_cancelled());
                        session_released.notified().await;
                        let other = domain.request(target, "SessionWork", json!({}), json!({}), RequestOptions::default().in_session(&second)).await?;
                        let again = domain.close_session(target, &first).await?;
                        domain.close_session(target, &second).await?;
                        domain.unsubscribe_domain_events().await?;
                        Ok(json!({
                            "cancelled": failure.data["error"], "values": *values.lock().unwrap(),
                            "other": other.data, "distinct": first != second,
                            "released": !session_resources.lock().unwrap().contains(&first),
                            "idempotent": again.data["closed"] == false,
                            "abandoned": abandoned,
                        }))
                    }
                    "stream_values" => {
                        stream_step.store(0, Ordering::Relaxed);
                        if msg.data == "oversize" {
                            domain.emit_stream(&msg.message_id, json!("x".repeat(16 * 1024 * 1024))).await?;
                        }
                        if msg.data != "empty" {
                            for value in [7, 9] {
                                stream_step.fetch_add(1, Ordering::Relaxed);
                                let result = domain.emit_stream(&msg.message_id, json!(value)).await;
                                if result.is_err() && msg.data == "abort" {
                                    session_released.notify_one();
                                }
                                result?;
                                if msg.data == "fail" {
                                    return Err(DomainExecutionFailed(json!({"error": "fixture_interrupted"})));
                                }
                            }
                        }
                        Ok(json!(stream_step.load(Ordering::Relaxed)))
                    }
                    "stream_probe" => Ok(json!(stream_step.load(Ordering::Relaxed))),
                    "stream_bridge" => {
                        if msg.data == "abort" {
                            let entered = Arc::new(tokio::sync::Notify::new());
                            let callback = entered.clone();
                            let caller = domain.clone();
                            let task = tokio::spawn(async move {
                                let options = RequestOptions::default().on_chunk(move |_| {
                                    callback.notify_one();
                                    std::future::pending::<()>()
                                });
                                caller.request("fixture.stream_values", "Values", json!({}), json!("abort"), options).await
                            });
                            entered.notified().await;
                            task.abort();
                            assert!(task.await.is_err_and(|error| error.is_cancelled()));
                            session_released.notified().await;
                            return Ok(json!({"status": "abandoned"}));
                        }
                        let values = Arc::new(Mutex::new(Vec::new()));
                        let consumer = values.clone();
                        let caller = domain.clone();
                        let result = domain.request(
                            "fixture.stream_values", "Values", json!({}), msg.data,
                            RequestOptions::default().on_chunk(move |value| {
                                let caller = caller.clone();
                                let consumer = consumer.clone();
                                async move {
                                    let probe = caller.request(
                                        "fixture.stream_probe", "Probe", json!({}), json!({}), None,
                                    ).await.expect("read stream producer step");
                                    consumer.lock().unwrap().push(json!([value, probe.data]));
                                }
                            }),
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
                if config["handlers"].as_array().unwrap().iter().any(|handler| handler["name"] == "session_bridge") {
                    domain.subscribe_domain_events().await?;
                }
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
