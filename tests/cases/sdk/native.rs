use atelier_kernel::{AtelierKernel, ContractStatus, DomainProcessSpec, KernelToDomainFrame};
use serde_json::json;
use std::{
    env,
    path::PathBuf,
    time::{Duration, Instant},
};

#[test]
#[ignore = "build the three standalone programs with tests/ffi/build.py"]
fn native_clients() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let lib =
        std::path::absolute(env::var_os("PROBE_LIB").expect("directory containing native client"))
            .unwrap();
    let demos = if lib.join("domains").is_dir() {
        &lib
    } else {
        &root
    };
    let loader = if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let path = env::join_paths(
        std::iter::once(lib.clone())
            .chain(env::split_paths(&env::var_os(loader).unwrap_or_default())),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let k = AtelierKernel::open_with_db_and_root(dir.path().join("db"), dir.path().join("objects"))
        .unwrap();
    let caller = k.attach_domain("tester");
    let ready = |route: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !k.router().active_routes().iter().any(|s| s == route) {
            assert!(Instant::now() < deadline, "route {route} unavailable");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    for (domain, cmd, script, route) in [
        (
            "order",
            if cfg!(windows) { "python" } else { "python3" },
            "order_domain.py",
            "order.echo",
        ),
        (
            "inventory",
            "node",
            "inventory_domain.js",
            "inventory.stock_info",
        ),
        ("risk", "node", "risk_domain.js", "risk.audit"),
        (
            "sensor_hub",
            if cfg!(windows) { "python" } else { "python3" },
            "sensor_domain.py",
            "sensor_hub.read",
        ),
    ] {
        let mut spec = DomainProcessSpec::new(
            domain,
            cmd,
            vec![demos.join("domains").join(script).display().to_string()],
        );
        spec.env.insert(
            "ATELIER_CLIENT".into(),
            lib.join(format!(
                "{}atelier_client{}",
                env::consts::DLL_PREFIX,
                env::consts::DLL_SUFFIX
            ))
            .display()
            .to_string(),
        );
        k.spawn_process_domain(spec).unwrap();
        ready(route);
    }
    let peer = DomainProcessSpec::new(
        "peer",
        if cfg!(windows) { "python" } else { "python3" },
        vec![
            root.join("tests/ffi/python/session.py")
                .display()
                .to_string(),
        ],
    );
    k.spawn_process_domain(peer).unwrap();
    ready("peer.values");
    for lang in ["c", "go", "rust"] {
        let domain = format!("probe_{lang}");
        let target = format!("{domain}.run");
        let mut spec = DomainProcessSpec::new(
            &domain,
            root.join("target/ffi")
                .join(format!("{domain}{}", env::consts::EXE_SUFFIX))
                .display()
                .to_string(),
            vec![],
        );
        spec.auto_restart = false;
        spec.env
            .insert(loader.into(), path.to_string_lossy().into_owned());
        spec.env.insert(
            "PROBE_OPEN".into(),
            json!({"abi":1,"domain":domain,"handlers":[{
                "name":"run","purpose":"Exercise reentrant external calls","version":1,"messages":[{
                    "message_type":"Probe","params_schema":{"const":{}},"data_schema":{"const":{}},
                    "result_schema":{"type":"object"},"example":{"params":{},"data":{},"result":{}}
                }]
            }]})
            .to_string(),
        );
        let requests = [
            ("order.echo", "echo"),
            ("inventory.stock_info", "CheckRecoveredStock"),
            ("risk.audit", "audit"),
            ("sensor_hub.read", "read"),
        ]
        .map(|(target, kind)| json!({"op":"request","target":target,"message_type":kind}));
        let facilities = [
            json!({"op":"query_handlers","params":{"target":"order.echo"}}),
            json!({"op":"storage_insert","record_id":"native","category":"probe","data":{"value":42}}),
            json!({"op":"storage_query","params":{"record_id":"native"}}),
            json!({"op":"subscribe_domain_events"}),
            json!({"op":"open_session","target":"peer.values","message_type":"Open"}),
            json!({"op":"list_objects"}),
            json!({"op":"log","level":"info","message":"native probe"}),
            json!({"op":"wait_result","message_id":"unknown"}),
        ];
        for (index, command) in requests.into_iter().chain(facilities).enumerate() {
            let op = command["op"].as_str().unwrap();
            let destination = command["target"].as_str().unwrap_or(op);
            let count = if op == "request" { 16 } else { 1 };
            spec.env.insert("PROBE_CALL".into(), command.to_string());
            if index == 0 {
                k.spawn_process_domain(spec.clone()).unwrap();
                ready(&target);
            } else {
                k.supervisor()
                    .update_process_domain(
                        &domain,
                        Some(spec.clone()),
                        None,
                        Duration::from_secs(10),
                    )
                    .unwrap();
            }
            let mut ids = std::collections::HashMap::new();
            for _ in 0..count {
                let id = caller.send_one(vec![target.clone()], "Probe", json!({}), json!({}));
                ids.insert(id, 0);
            }
            while !ids.is_empty() {
                let KernelToDomainFrame::Receipt(r) =
                    caller.recv_frame_timeout(Duration::from_secs(15)).unwrap()
                else {
                    continue;
                };
                let step = ids.get_mut(&r.message_id).unwrap();
                assert_eq!(
                    r.status,
                    [
                        ContractStatus::Sent,
                        ContractStatus::Received,
                        ContractStatus::Started,
                        ContractStatus::Completed
                    ][*step],
                    "{r:?}"
                );
                *step += 1;
                if r.status == ContractStatus::Completed {
                    let body = r.data.unwrap();
                    let result = &body["ok"];
                    if op == "wait_result" {
                        assert_eq!(body["error"]["status"], "unknown_message", "{body}");
                    } else {
                        assert!(body.get("ok").is_some(), "{body}");
                        match op {
                            "request" => {
                                assert_eq!(result["target"], destination, "{body}");
                                assert_eq!(result["status"], "completed");
                                match index {
                                    0 => assert_eq!(result["data"]["echo_from"], "order.echo"),
                                    1 => assert_eq!(result["data"]["ok"], true),
                                    2 => assert_eq!(result["data"]["audited"], true),
                                    _ => assert_eq!(result["data"]["status"], "nominal"),
                                }
                            }
                            "open_session" => assert_eq!(result["data"]["closed"], true, "{body}"),
                            "query_handlers" => assert_eq!(
                                *result,
                                k.router().query_handlers(&command["params"]).unwrap()
                            ),
                            "storage_query" => {
                                assert_eq!(result["items"][0]["data"]["value"], 42, "{body}")
                            }
                            "subscribe_domain_events" => {
                                assert!(result["subscription_id"].is_string(), "{body}")
                            }
                            _ => (),
                        }
                    }
                    ids.remove(&r.message_id);
                }
            }
            eprintln!(
                "{lang} -> {destination}: {count}/{count} four-stage receipts, nested assertion passed"
            );
        }
    }
}
