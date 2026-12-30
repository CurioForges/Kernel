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
    native_clients_impl(false);
}

#[test]
#[ignore = "build the generated clients with tests/bindings/build.py"]
fn generated_clients() {
    native_clients_impl(true);
}

fn native_clients_impl(generated: bool) {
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
    if generated {
        for kind in ["Large", "Fault", "Ops"] {
            messages.push(json!({"message_type":kind,"interaction_mode":"ordinary","result_mode":"single",
                "params_schema":{"const":{}},"data_schema":{"type":"object"},"result_schema":{"type":"object"},
                "example":{"params":{},"data":{},"result":{}}}));
        }
    }
    let contract = json!({"name":"exercise","purpose":"Test callback dispatch","version":1,"messages":messages});
    let check = json!({"name":"check","purpose":"Assert discovery and callbacks","version":1,"messages":[{
        "message_type":"Check","params_schema":{"const":{}},"data_schema":{"type":"object"},
        "result_schema":{"const":{"verified":true}},
        "example":{"params":{},"data":{"target":"direct_python.exercise"},"result":{"verified":true}}
    }]});
    let peers = if generated {
        vec![
            ("python", false),
            ("python", true),
            ("node", true),
            ("go", true),
            ("rust", true),
        ]
    } else {
        vec![
            ("python", false),
            ("node", false),
            ("c", false),
            ("go", false),
            ("rust", false),
        ]
    };
    for &(lang, binding) in &peers {
        let name = format!("{}_{lang}", if binding { "binding" } else { "direct" });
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
                vec![root
                    .join(if binding && lang == "node" {
                        "tests/bindings/node.cjs"
                    } else if binding {
                        "tests/bindings/python.py"
                    } else if lang == "node" {
                        "tests/ffi/direct.js"
                    } else {
                        "tests/ffi/direct.py"
                    })
                    .display()
                    .to_string()],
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
            json!({"abi":2,"domain":name}).to_string(),
        );
        spec.env
            .insert("DIRECT_HANDLER".into(), contract.to_string());
        spec.env.insert("DIRECT_CHECK".into(), check.to_string());
        spec.env.insert(
            "DIRECT_FINISHED".into(),
            dir.path().join(&name).display().to_string(),
        );
        k.spawn_process_domain(spec.clone()).unwrap();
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
        if binding {
            for (kind, data, expected, expected_data) in [
                (
                    "Large",
                    json!({"id":u64::MAX,"other":9007199254740993u64}),
                    ContractStatus::Completed,
                    Some(json!({"id":u64::MAX,"other":9007199254740993u64})),
                ),
                ("Fault", json!({}), ContractStatus::ExecutionFailed, None),
                (
                    "Ops",
                    json!({}),
                    ContractStatus::Completed,
                    Some(json!({"verified":true})),
                ),
                (
                    "Large",
                    json!({"id":u64::MAX}),
                    ContractStatus::Completed,
                    Some(json!({"id":u64::MAX})),
                ),
            ] {
                let id = caller.send_one(vec![route.clone()], kind, json!({}), data);
                loop {
                    if let KernelToDomainFrame::Receipt(r) =
                        caller.recv_frame_timeout(Duration::from_secs(25)).unwrap()
                    {
                        assert_eq!(r.message_id, id);
                        if r.status.is_terminal() {
                            assert_eq!(r.status, expected, "{name} {kind}: {r:?}");
                            if let Some(v) = expected_data {
                                assert_eq!(r.data, Some(v), "{name} {kind}");
                            }
                            break;
                        }
                    }
                }
            }
            eprintln!("DIRECT {name}: exact u64, exception boundary, C4 relative object access, period/begin/cancel, continued operation passed");
        }
        if binding || matches!(lang, "c" | "go" | "rust") {
            for round in 0..4 {
                if round != 0 {
                    k.supervisor()
                        .update_process_domain(
                            &name,
                            Some(spec.clone()),
                            None,
                            Duration::from_secs(10),
                        )
                        .unwrap();
                    ready(&route);
                }
                let mut ids = std::collections::HashMap::new();
                for _ in 0..16 {
                    ids.insert(
                        caller.send_one(vec![route.clone()], "Plain", json!({}), json!({})),
                        0,
                    );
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
                        assert_eq!(r.data.unwrap()["data"]["echo_from"], "order.echo");
                        ids.remove(&r.message_id);
                    }
                }
            }
            eprintln!("DIRECT {name}: 64 four-stage nested calls over four generations passed");
        }
        eprintln!(
            "DIRECT {name}: nine methods, live catalog equality, event, four modes, nested causality passed"
        );
    }
    // The shutdown request can lose its receipt when the endpoint closes.
    // Observe the foreign process after run, its close hook and handle release.
    let finisher = k.attach_domain("finisher");
    for &(lang, binding) in peers.iter().rev() {
        let name = format!("{}_{lang}", if binding { "binding" } else { "direct" });
        finisher.send_one(
            vec![format!("{name}.exercise")],
            "Finish",
            json!({}),
            json!({}),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !dir.path().join(&name).exists() {
            assert!(Instant::now() < deadline, "{lang} did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        eprintln!("DIRECT {name}: cooperative shutdown, close hook and release passed");
    }
}
