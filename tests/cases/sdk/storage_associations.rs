use atelier_kernel::{AtelierKernel, ContractStatus, DomainPipeClient, DomainProcessSpec};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const RUST: &str = "rust_sdk_test";
const PYTHON: &str = "py_peer";
const NODE: &str = "node_peer";

fn request(client: &DomainPipeClient, domain: &str, data: Value) -> Value {
    let receipt = super::call(client, &format!("{domain}.association"), data);
    assert_eq!(
        receipt.status,
        ContractStatus::Completed,
        "{domain}: {:?}",
        receipt.data
    );
    receipt.data.unwrap()
}

fn query(client: &DomainPipeClient, domain: &str, group: &str) -> Value {
    request(client, domain, json!({"op":"query", "group":group}))
}

fn wait_probe(
    client: &DomainPipeClient,
    domain: &str,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let result = request(client, domain, json!({"op":"probe"}));
        if predicate(&result) {
            return result;
        }
        assert!(Instant::now() < deadline, "{domain}: {result}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn event<'a>(probe: &'a Value, kind: &str, group: &str) -> Option<&'a Value> {
    probe["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|frame| frame["event_type"] == kind && frame["object"]["id"] == group)
}

fn wait_route(kernel: &AtelierKernel, domain: &str) {
    let target = format!("{domain}.association");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !kernel.router().active_routes().contains(&target) {
        assert!(Instant::now() < deadline, "{target} not published");
        thread::sleep(Duration::from_millis(10));
    }
}

fn ready(probe: &Value) -> bool {
    probe["ready"]
        .as_array()
        .is_some_and(|frames| frames.len() == 1)
}

fn verify_draining_sdk_write(
    kernel: &AtelierKernel,
    client: &DomainPipeClient,
    path: &Path,
    mut spec: DomainProcessSpec,
) {
    use std::io::{BufRead, BufReader};
    use std::net::{TcpListener, TcpStream};

    let domain = "drain_peer";
    let listen = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    spec.domain_id = domain.into();
    spec.auto_restart = false;
    let port = serde_json::from_value(json!({"name":"drain_fixture","listen":listen})).unwrap();
    spec.ports = vec![port];
    spec.env.insert("ATELIER_FIXTURE_DOMAIN".into(), domain.into());
    spec.env.insert("ATELIER_FIXTURE_ASSOCIATION_RECORD".into(),
        json!({"id":"node","data":{"x":1,"spare":3}}).to_string());
    let gate = path.with_file_name("draining-sdk");
    spec.env.insert("ATELIER_FIXTURE_DRAIN_GATE".into(), gate.to_string_lossy().into());
    declarations_with(&mut spec, json!([{"group_id":"values","record_id":"node","path":"/x"}]));
    let supervisor = kernel.supervisor();
    supervisor.spawn_process_domain(spec.clone()).unwrap();
    wait_route(kernel, domain);
    wait_probe(client, domain, ready);
    let old = kernel.router().domain_instance_id(domain).unwrap();

    let socket = TcpStream::connect(listen).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut held = BufReader::new(socket);
    let mut marker = String::new();
    held.read_line(&mut marker).unwrap();
    assert_eq!(marker, "ready\n");

    let in_flight = kernel.attach_domain("drain_verifier");
    in_flight.send(vec![format!("{domain}.association")], "IntegrationTest", json!({}),
        json!({"op":"wait-update","id":"node","data":{"x":123,"spare":124}}));
    let waiting = gate.with_extension("ready");
    let deadline = Instant::now() + Duration::from_secs(8);
    while !waiting.exists() {
        assert!(Instant::now() < deadline, "old SDK handler did not reach its gate");
        thread::sleep(Duration::from_millis(5));
    }
    declarations_with(&mut spec, json!([{"group_id":"values","record_id":"node","path":"/spare"}]));
    let cutover = supervisor.update_process_domain(domain, Some(spec), None, Duration::from_secs(10)).unwrap();
    assert_ne!(old, cutover.instance_id);
    assert_eq!(wait_probe(client, domain, ready)["ready"][0]["association_status"], "applied");
    let relation = query(client, domain, "values");
    assert!(relation["members"].as_array().unwrap().iter().any(|member| {
        member["domain"] == domain && member["path"] == "/spare"
    }));
    assert!(kernel.router().is_valid_instance_for_domain(domain, old));

    std::fs::write(gate.with_extension("go"), "").unwrap();
    let update = super::terminal(&in_flight);
    assert_eq!(update.status, ContractStatus::Completed, "{update:?}");
    assert_eq!(update.data.unwrap()["updated_count"], 1);
    for (peer, id, expected) in [
        (RUST, "rust", ("/n", 124)),
        (PYTHON, "python", ("/nested/n", 124)),
        (domain, "node", ("/spare", 124)),
        (domain, "node", ("/x", 123)),
    ] {
        let record = super::call(client, &format!("{peer}.storage_page"), json!({"record_id":id}));
        assert_eq!(record.status, ContractStatus::Completed, "{record:?}");
        assert_eq!(record.data.unwrap()["items"][0]["data"].pointer(expected.0), Some(&json!(expected.1)));
    }
    drop(held);
}

fn declarations_with(spec: &mut DomainProcessSpec, groups: Value) {
    spec.env
        .insert("ATELIER_FIXTURE_ASSOCIATIONS".into(), groups.to_string());
}

pub(super) fn declarations(domain: &str) -> Value {
    match domain {
        RUST => json!([
            {"group_id":"values","record_id":"rust","path":"/n"},
            {"group_id":"null","record_id":"rust","path":"/null~1key"}
        ]),
        PYTHON => json!([
            {"group_id":"values","record_id":"python","path":"/nested/n"},
            {"group_id":"null","record_id":"python","path":"/null~1key"}
        ]),
        NODE => json!([
            {"group_id":"values","record_id":"node","path":"/x"},
            {"group_id":"alone","record_id":"node","path":"/alone"}
        ]),
        _ => unreachable!(),
    }
}

pub(super) fn seed(domain: &str) -> Value {
    match domain {
        RUST => json!({"id":"rust","data":{"n":1,"null/key":null,"other":"rust"}}),
        PYTHON => json!({"id":"python","data":{"nested":{"n":1},"null/key":null}}),
        NODE => json!({"id":"node","data":{"x":1,"alone":2,"spare":3}}),
        _ => unreachable!(),
    }
}

pub(super) fn exercise(
    kernel: &Arc<AtelierKernel>,
    client: &DomainPipeClient,
    path: &Path,
    rust_spec: DomainProcessSpec,
    node_spec: DomainProcessSpec,
    python_spec: DomainProcessSpec,
) {
    let db = rusqlite::Connection::open(crate::receipt_fixture::business_path(path)).unwrap();
    let shard = crate::receipt_fixture::history_today(path, "business");
    db.execute("ATTACH DATABASE ?1 AS daily_fixture", [shard.to_str().unwrap()]).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    let snapshot = || -> (i64, i64, i64) {
        db.query_row(
            "SELECT json_extract(r.data,'$.n'), json_extract(p.data,'$.nested.n'), json_extract(n.data,'$.x')
             FROM daily_fixture.store_rust_sdk_test r, daily_fixture.store_py_peer p, daily_fixture.store_node_peer n
             WHERE r.record_id='rust' AND p.record_id='python' AND n.record_id='node'",
            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).unwrap()
    };
    for domain in [RUST, PYTHON, NODE] {
        let probe = wait_probe(client, domain, ready);
        assert_eq!(
            probe["ready"][0]["association_status"], "applied",
            "{probe}"
        );
        assert_eq!(probe["ready"].as_array().unwrap().len(), 1);
    }
    let alone = wait_probe(client, NODE, |probe| {
        event(probe, "AssociationCreated", "alone").is_some()
    });
    let created = event(&alone, "AssociationCreated", "alone").unwrap();
    assert_eq!(created["recipient"]["domain_id"], NODE);
    assert!(
        event(
            &wait_probe(client, PYTHON, ready),
            "AssociationCreated",
            "alone"
        )
        .is_none()
    );
    assert_eq!(snapshot(), (1, 1, 1));
    let group = query(client, RUST, "values");
    assert_eq!(group["members"].as_array().unwrap().len(), 3);
    assert!(
        group["members"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["authorized"] == true)
    );
    for (domain, foreign_group, count) in [(RUST, "alone", 1), (PYTHON, "alone", 1), (NODE, "null", 2)] {
        let discovery = request(client, domain, json!({"op":"query"}));
        let groups = discovery["groups"].as_array().unwrap();
        assert_eq!(groups.iter().map(|g| g["group_id"].as_str().unwrap()).collect::<Vec<_>>(),
                   ["alone", "null", "values"]);
        let foreign = groups.iter().find(|g| g["group_id"] == foreign_group).unwrap();
        let members = foreign["members"].as_array().unwrap();
        assert_eq!(members.len(), count);
        assert!(members.iter().all(|m| m["domain"] != domain && m["authorized"] == true));
        assert_eq!(&query(client, domain, foreign["group_id"].as_str().unwrap()), foreign);
        assert_eq!(query(client, domain, "unknown")["data"]["error"], "association_not_found");
    }
    assert_eq!(query(client, RUST, "values"), group);
    assert_eq!(snapshot(), (1, 1, 1));

    let update = |value: i64, revision: &Value| {
        request(
            client,
            RUST,
            json!({
                "op":"update","id":"rust","data":{"n":value},
                "options":{"expected_revision":{"values":revision}}
            }),
        )
    };
    let result = update(7, &group["revision"]);
    assert_eq!(result["updated_count"], 1, "{result}");
    assert_eq!(snapshot(), (7, 7, 7));
    let revised = query(client, RUST, "values");
    let deliveries: Vec<_> = [RUST, PYTHON, NODE]
        .into_iter()
        .map(|domain| {
            let probe = wait_probe(client, domain, |probe| {
                event(probe, "AssociatedDataChanged", "values").is_some()
            });
            let frame = event(&probe, "AssociatedDataChanged", "values").unwrap();
            assert_eq!(frame["state"]["revision"], revised["revision"]);
            assert_eq!(frame["recipient"]["domain_id"], domain);
            assert!(
                probe["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|marker| marker["kind"] == "snapshot_complete"
                        && marker["sequence"].as_u64() < frame["sequence"].as_u64())
            );
            frame["event_id"].clone()
        })
        .collect();
    assert!(deliveries.windows(2).all(|same| same[0] == same[1]));
    assert_eq!(
        update(99, &group["revision"])["data"]["error"],
        "association_revision_conflict"
    );

    db.execute_batch(
        "CREATE TRIGGER daily_fixture.reject_replica BEFORE UPDATE ON store_py_peer
        BEGIN SELECT RAISE(ABORT, 'replica fixture'); END;",
    )
    .unwrap();
    assert_eq!(
        update(8, &revised["revision"])["data"]["error"],
        "storage_execution_failed"
    );
    assert_eq!(snapshot(), (7, 7, 7));
    assert_eq!(
        query(client, RUST, "values")["revision"],
        revised["revision"]
    );
    let authority: String = db
        .query_row(
            "SELECT authority_json FROM storage_associations WHERE group_id='values'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(authority, "7");
    db.execute_batch("DROP TRIGGER daily_fixture.reject_replica;").unwrap();

    let supervisor = kernel.supervisor();
    let roll_node = |spec: DomainProcessSpec| {
        supervisor
            .update_process_domain(NODE, Some(spec), None, Duration::from_secs(15))
            .unwrap()
    };
    let mut reject = node_spec.clone();
    reject
        .env
        .insert("ATELIER_FIXTURE_STARTUP_WRITE".into(), "1".into());
    declarations_with(
        &mut reject,
        json!([
            declarations(NODE)[0], {"group_id":"new","record_id":"node","path":"/missing"}
        ]),
    );
    let receipt = roll_node(reject);
    assert_eq!(
        receipt.association_warnings[0].reason,
        "association_missing_field"
    );
    let rejected = wait_probe(client, NODE, ready);
    assert_eq!(
        rejected["ready"][0]["association_status"], "rejected",
        "{rejected}"
    );
    assert_eq!(
        rejected["ready"][0]["association_warnings"][0]["record_id"],
        "node"
    );
    assert_eq!(
        rejected["ready"][0]["association_warnings"][0]["path"],
        "/missing"
    );
    assert!(event(&rejected, "AssociationChanged", "alone").is_none());
    assert_eq!(query(client, NODE, "alone")["state"], "active");
    for (domain, mut spec, id) in [
        (RUST, rust_spec, "rust"),
        (PYTHON, python_spec.clone(), "python"),
    ] {
        declarations_with(
            &mut spec,
            json!([{"group_id":"missing","record_id":id,"path":"/does-not-exist"}]),
        );
        supervisor
            .update_process_domain(domain, Some(spec), None, Duration::from_secs(15))
            .unwrap();
        let probe = wait_probe(client, domain, ready);
        assert_eq!(probe["ready"][0]["association_status"], "rejected");
        assert_eq!(
            probe["ready"][0]["association_warnings"][0]["path"],
            "/does-not-exist"
        );
        assert_eq!(query(client, domain, "values")["state"], "active");
    }

    let protected = request(client, NODE, json!({"op":"delete","id":"node"}));
    assert_eq!(protected["data"]["error"], "association_bound_record");
    assert!(supervisor.stop_process_domain(PYTHON));
    assert_eq!(update(9, &revised["revision"])["updated_count"], 1);
    assert_eq!(
        snapshot(),
        (9, 9, 9),
        "stopped persistent members still synchronize"
    );
    supervisor.spawn_process_domain(python_spec).unwrap();
    wait_route(kernel, PYTHON);
    wait_probe(client, PYTHON, ready);
    assert_eq!(snapshot(), (9, 9, 9));

    let mut leave = node_spec.clone();
    declarations_with(&mut leave, json!([declarations(NODE)[0]]));
    roll_node(leave);
    let suspended = wait_probe(client, NODE, |probe| {
        event(probe, "AssociationSuspended", "alone").is_some()
    });
    let changed = event(&suspended, "AssociationChanged", "alone").unwrap();
    let transition = event(&suspended, "AssociationSuspended", "alone").unwrap();
    assert_eq!(transition["state"]["state"], "suspended");
    assert!(changed["sequence"].as_u64() < transition["sequence"].as_u64());
    let alone = query(client, RUST, "alone");
    assert_eq!(alone["state"], "suspended");
    assert_eq!(alone["members"], json!([]));
    assert!(request(client, RUST, json!({"op":"query"}))["groups"]
        .as_array().unwrap().contains(&alone));
    assert_eq!(
        request(
            client,
            NODE,
            json!({"op":"update","id":"node","data":{"alone":100}})
        )["updated_count"],
        1
    );
    roll_node(node_spec.clone());
    let restored = wait_probe(client, NODE, |probe| {
        event(probe, "AssociationRestored", "alone").is_some()
    });
    assert_eq!(
        event(&restored, "AssociationRestored", "alone").unwrap()["state"]["state"],
        "active"
    );
    assert_eq!(
        db.query_row(
            "SELECT json_extract(data,'$.alone') FROM daily_fixture.store_node_peer WHERE record_id='node'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert!(event(&restored, "AssociatedDataChanged", "alone").is_none());

    // The candidate has an acknowledged pending subscription before the gate.
    // Make its actual SQLite snapshot unreadable without changing the cutover.
    let gate = path.with_file_name("candidate-snapshot");
    let ready_file = gate.with_extension("ready");
    let go_file = gate.with_extension("go");
    let mut candidate = node_spec.clone();
    candidate.env.insert(
        "ATELIER_FIXTURE_READY_GATE".into(),
        gate.to_string_lossy().into(),
    );
    thread::scope(|scope| {
        let update = scope.spawn(|| roll_node(candidate));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready_file.exists() {
            assert!(
                Instant::now() < deadline,
                "candidate did not obtain its pending subscription"
            );
            thread::sleep(Duration::from_millis(10));
        }
        db.execute_batch("ALTER TABLE storage_association_members RENAME TO unavailable_members;")
            .unwrap();
        std::fs::write(&go_file, "").unwrap();
        let result = update.join().unwrap();
        assert_eq!(result.status, "updated");
    });
    let failed = wait_probe(client, NODE, |probe| {
        probe["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "snapshot_failed")
    });
    let invalid_subscription = &failed["events"][0];
    assert_eq!(invalid_subscription["kind"], "snapshot_failed");
    assert_eq!(invalid_subscription["sequence"], 1);
    assert!(
        invalid_subscription["reason"]
            .as_str()
            .unwrap()
            .contains("storage_association_members")
    );
    assert_eq!(failed["events"].as_array().unwrap().len(), 1);
    let ordinary_failure = request(client, NODE, json!({"op":"subscribe"}));
    assert_eq!(
        ordinary_failure["data"]["error"],
        "association_snapshot_failed"
    );
    db.execute_batch("ALTER TABLE unavailable_members RENAME TO storage_association_members;")
        .unwrap();
    let rejoined = request(client, NODE, json!({"op":"subscribe"}));
    assert_ne!(
        rejoined["subscription_id"],
        invalid_subscription["subscription_id"]
    );
    wait_probe(client, NODE, |probe| {
        probe["events"].as_array().unwrap().iter().any(|event| {
            event["kind"] == "snapshot_complete"
                && event["subscription_id"] == rejoined["subscription_id"]
        })
    });

    // A single Ready can exceed all the old association-count ceilings.
    let fixture_path = path.with_file_name("scale-association.json");
    let mut positions: Vec<_> = (0..1033)
        .map(|i| {
            json!({
                "group_id":format!("scale{}", if i < 9 { 0 } else { i - 8 }),
                "record_id":"scale", "path":format!("/f{i}")
            })
        })
        .collect();
    positions.extend((0..33).map(|i| {
        json!({
            "group_id":"byte-budget", "record_id":"scale", "path":format!("/big{i}")
        })
    }));
    std::fs::write(&fixture_path, json!(positions).to_string()).unwrap();
    let data: serde_json::Map<_, _> = (0..1033)
        .map(|i| (format!("f{i}"), json!(0)))
        .chain((0..33).map(|i| (format!("big{i}"), json!(""))))
        .collect();
    let mut scale = node_spec.clone();
    scale.domain_id = "scale_peer".into();
    scale
        .env
        .insert("ATELIER_FIXTURE_DOMAIN".into(), scale.domain_id.clone());
    scale.env.insert(
        "ATELIER_FIXTURE_ASSOCIATION_FILE".into(),
        fixture_path.to_string_lossy().into(),
    );
    scale.env.insert(
        "ATELIER_FIXTURE_ASSOCIATION_RECORD".into(),
        json!({"id":"scale","data":data}).to_string(),
    );
    kernel.spawn_process_domain(scale).unwrap();
    wait_route(kernel, "scale_peer");
    let scale = wait_probe(client, "scale_peer", ready);
    assert_eq!(scale["ready"][0]["association_status"], "applied");
    let discovery = request(client, RUST, json!({"op":"query"}));
    let groups = discovery["groups"].as_array().unwrap();
    assert_eq!(
        groups.iter().filter(|group| group["group_id"].as_str().unwrap().starts_with("scale")).count(),
        1025
    );
    let first = groups.iter().find(|group| group["group_id"] == "scale0").unwrap();
    assert_eq!(first["members"].as_array().unwrap().len(), 9);
    assert_eq!(&query(client, RUST, first["group_id"].as_str().unwrap()), first);
    let budget_before = query(client, "scale_peer", "byte-budget");
    let oversized = request(
        client,
        "scale_peer",
        json!({
            "op":"update","id":"scale","data":{"big0":"a".repeat(1024*1024)}
        }),
    );
    assert_eq!(oversized["data"]["error"], "resource_exhausted");
    assert_eq!(
        query(client, "scale_peer", "byte-budget")["revision"],
        budget_before["revision"]
    );
    let indexed: String = db.query_row(
        "EXPLAIN QUERY PLAN SELECT path FROM storage_association_members WHERE domain=?1 AND record_id=?2",
        ["scale_peer","scale"], |row| row.get(3),
    ).unwrap();
    assert!(
        indexed.contains("storage_association_protected_paths"),
        "{indexed}"
    );
    let expected: serde_json::Map<_, _> = (0..33)
        .map(|i| {
            let id = format!("scale{i}");
            let revision = query(client, "scale_peer", &id)["revision"].clone();
            (id, revision)
        })
        .collect();
    assert_eq!(
        request(
            client,
            "scale_peer",
            json!({
                "op":"update","id":"scale","data":{"f0":8,"f1032":12},
                "options":{"expected_revision":expected}
            })
        )["updated_count"],
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT json_extract(data,'$.f8'), json_extract(data,'$.f1032') FROM daily_fixture.store_scale_peer",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        )
        .unwrap(),
        (8, 12)
    );
    assert!(
        scale["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["object"]["id"] != "values")
    );
    verify_draining_sdk_write(kernel, client, path, node_spec);
}
