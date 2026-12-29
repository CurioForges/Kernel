use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use atelier_client::{AtelierDomain, DomainRequestError};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

pub async fn run(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let [prefix, name, mode]: [String; 3] = args.try_into().unwrap();
    let app = AtelierDomain::new(&name);

    let callback_app = app.clone();
    let callback_prefix = prefix.clone();
    let callback_mode = mode.clone();
    app.on_domain_event(move |event| {
        record(&callback_prefix, ".events", &event);
        let app = callback_app.clone();
        let prefix = callback_prefix.clone();
        let hold = callback_mode == "initial" && event["kind"] == "snapshot_complete";
        async move {
            if hold {
                gate(&prefix, ".release").await;
            }
            if event["kind"] == "change" {
                app.request(
                    "kernel.runtime",
                    "QueryRuntime",
                    json!({"domain": app.domain()}),
                    json!({}),
                    None,
                )
                .await
                .unwrap();
            }
            record(&prefix, ".done", &event["sequence"]);
        }
    });

    let handler_app = app.clone();
    let handler_mode = mode.clone();
    app.handler(
        "fixture",
        super::contract(
            "Exercise the SDK in an isolated managed process",
            &["Fixture"],
            super::object(json!({"op":"ping"})),
            super::object(json!({"mode":mode})),
        ),
        move |message| {
            let app = handler_app.clone();
            let mode = handler_mode.clone();
            async move {
                match message.data["op"].as_str() {
                    Some("subscribe") => Ok(app.subscribe_domain_events().await?),
                    Some("unsubscribe") => Ok(app.unsubscribe_domain_events().await?),
                    Some("fault") => std::process::exit(23),
                    _ => Ok(json!({"mode": mode})),
                }
            }
        },
    );

    let startup_app = app.clone();
    app.run_with(
        move || async move {
            for address in startup_app.bindings().as_object().unwrap().values() {
                let host = address["host"].as_str().unwrap();
                let port = address["port"].as_u64().unwrap() as u16;
                let listener = TcpListener::bind((host, port))
                    .await
                    .map_err(startup_error)?;
                tokio::spawn(serve(listener, mode.clone()));
            }
            let one = startup_app.subscribe_domain_events().await?;
            let two = startup_app.subscribe_domain_events().await?;
            if mode == "unsubscribe" {
                startup_app.unsubscribe_domain_events().await?;
            }
            fs::write(format!("{prefix}.ready"), json!([one, two]).to_string())
                .map_err(startup_error)?;
            gate(&prefix, ".go").await;
            if mode == "reject" {
                return Err(startup_error("fixture rejected readiness"));
            }
            Ok(())
        },
        || async { Ok(()) },
    )
    .await?;
    Ok(())
}

fn startup_error(error: impl ToString) -> DomainRequestError {
    DomainRequestError {
        status: "startup_failed".into(),
        data: json!({"reason": error.to_string()}),
        message_id: None,
    }
}

async fn gate(prefix: &str, suffix: &str) {
    let path = format!("{prefix}{suffix}");
    while !Path::new(&path).is_file() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn record(prefix: &str, suffix: &str, data: &Value) {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{prefix}{suffix}"))
        .unwrap();
    file.write_all(format!("{data}\n").as_bytes()).unwrap();
}

async fn serve(listener: TcpListener, mode: String) {
    while let Ok((stream, _)) = listener.accept().await {
        let mode = mode.clone();
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut read = BufReader::new(read);
            let mut line = String::new();
            while let Ok(n) = read.read_line(&mut line).await {
                if n == 0
                    || line == "close\n"
                    || write
                        .write_all(format!("{mode}\n").as_bytes())
                        .await
                        .is_err()
                {
                    break;
                }
                line.clear();
            }
        });
    }
}
