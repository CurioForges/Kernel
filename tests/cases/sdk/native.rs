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
    let mut messages = vec![];
    for (kind, interaction, result_mode) in [
        ("Catalog", "ordinary", "single"),
        ("Finish", "ordinary", "single"),
        ("Plain", "ordinary", "single"),
        ("Flow", "ordinary", "stream"),
        ("Open", "session", "single"),
        ("SessionFlow", "session", "stream"),
    ] {
        let mut message = json!({"message_type":kind,"interaction_mode":interaction,"result_mode":result_mode,
            "params_schema":{"const":{}},"data_schema":{"const":{}},"result_schema":{"type":"object"},
            "example":{"params":{},"data":{},"result":{}}});
        if result_mode == "stream" {
            message["chunk_schema"] = json!({"const":7});
            message["example"]["chunk"] = json!(7);
        }
        messages.push(message);
    }
    let contract = json!({"name":"exercise","purpose":"Test callback dispatch","version":1,"messages":messages});
    let check = json!({"name":"check","purpose":"Assert discovery and callbacks","version":1,"messages":[{
        "message_type":"Check","params_schema":{"const":{}},"data_schema":{"type":"object"},
        "result_schema":{"const":{"verified":true}},
        "example":{"params":{},"data":{"target":"direct_python.exercise"},"result":{"verified":true}}
    }]});
    for lang in ["python", "node", "c", "go", "rust"] {
        let name = format!("direct_{lang}");
        let mut spec = match lang {
            "python" | "node" => DomainProcessSpec::new(
                &name,
                if lang == "node" {
                    "node"
                } else if cfg!(windows) {
                    "python"
                } else {
                    "python3"
                },
                vec![
                    root.join(if lang == "node" {
                        "tests/ffi/direct.js"
                    } else {
                        "tests/ffi/direct.py"
                    })
                    .display()
                    .to_string(),
                ],
            ),
            _ => DomainProcessSpec::new(
                &name,
                root.join("target/ffi")
                    .join(format!("{name}{}", env::consts::EXE_SUFFIX))
                    .display()
                    .to_string(),
                vec![],
            ),
        };
        spec.auto_restart = false;
        spec.env
            .insert(loader.into(), path.to_string_lossy().into_owned());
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
        spec.env.insert(
            "DIRECT_OPEN".into(),
            json!({"abi":1,"domain":name}).to_string(),
        );
        spec.env
            .insert("DIRECT_HANDLER".into(), contract.to_string());
        spec.env.insert("DIRECT_CHECK".into(), check.to_string());
        spec.env.insert(
            "DIRECT_FINISHED".into(),
            dir.path().join(lang).display().to_string(),
        );
        k.spawn_process_domain(spec).unwrap();
        let route = format!("{name}.exercise");
        ready(&route);
        let id = caller.send_one(
            vec!["direct_python.check".into()],
            "Check",
            json!({}),
            json!({"target":route}),
        );
        loop {
            if let KernelToDomainFrame::Receipt(r) =
                caller.recv_frame_timeout(Duration::from_secs(25)).unwrap()
            {
                assert_eq!(r.message_id, id);
                if r.status.is_terminal() {
                    assert_eq!(r.status, ContractStatus::Completed, "{lang}: {r:?}");
                    assert_eq!(r.data, Some(json!({"verified":true})));
                    break;
                }
            }
        }
        eprintln!(
            "DIRECT {lang}: nine methods, live catalog equality, event, four modes, nested causality passed"
        );
    }
    // The shutdown request can lose its receipt when the endpoint closes.
    // Observe the foreign process after run, its close hook and handle release.
    let finisher = k.attach_domain("finisher");
    for lang in ["node", "c", "go", "rust", "python"] {
        finisher.send_one(
            vec![format!("direct_{lang}.exercise")],
            "Finish",
            json!({}),
            json!({}),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !dir.path().join(lang).exists() {
            assert!(Instant::now() < deadline, "{lang} did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        eprintln!("DIRECT {lang}: cooperative shutdown, close hook and release passed");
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
