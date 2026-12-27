use atelier_kernel::{AtelierKernel, ContractStatus, DomainPipeClient, DomainProcessSpec};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::Command,
    sync::{Arc, mpsc},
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

fn snapshot(db: &rusqlite::Connection) -> (i64, i64, i64) {
    db.query_row(
        "SELECT json_extract(r.data,'$.n'), json_extract(p.data,'$.nested.n'),
                json_extract(n.data,'$.x')
         FROM store_rust_sdk_test r, store_py_peer p, store_node_peer n
         WHERE r.record_id='rust' AND p.record_id='python' AND n.record_id='node'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

pub(super) fn declarations(domain: &str) -> Value {
    let mut groups = vec![json!({"group_id":"values","members":[
        {"domain":RUST,"record_id":"rust","path":"/n"},
        {"domain":PYTHON,"record_id":"python","path":"/nested/n"},
        {"domain":NODE,"record_id":"node","path":"/x"},
    ]})];
    if domain != NODE {
        groups.push(json!({"group_id":"null","members":[
            {"domain":RUST,"record_id":"rust","path":"/null~1key"},
            {"domain":PYTHON,"record_id":"python","path":"/null~1key"},
        ]}));
    }
    json!(groups)
}

fn wait_for_declarations(client: &DomainPipeClient) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !request(client, RUST, json!({"op":"query","group":"values"}))["members"]
        .as_array()
        .is_some_and(|members| members.iter().all(|member| member["authorized"] == true))
    {
        assert!(
            Instant::now() < deadline,
            "startup did not publish declarations"
        );
    }
}

pub(super) fn exercise(
    kernel: &Arc<AtelierKernel>,
    client: &DomainPipeClient,
    path: &Path,
    mut node_spec: DomainProcessSpec,
    python_spec: DomainProcessSpec,
) {
    let query = json!({"op":"query","group":"values"});
    wait_for_declarations(client);
    assert_eq!(request(client, RUST, query.clone())["state"], "pending");
    assert_eq!(
        request(
            client,
            RUST,
            json!({
                "op":"insert","id":"rust","data":{"n":1,"other":"rust","null/key":null},
                "options":{"initialize_associations":true}
            })
        )["inserted"],
        true
    );
    assert_eq!(
        request(
            client,
            RUST,
            json!({"op":"update","id":"rust","data":{"n":2}})
        )["data"]["error"],
        "association_inactive"
    );
    assert_eq!(
        request(
            client,
            RUST,
            json!({"op":"update","id":"rust","data":{"other":"local"}})
        )["data"]["other"],
        "local"
    );
    assert_eq!(
        request(
            client,
            PYTHON,
            json!({
                "op":"insert","id":"python","data":{"nested":{"n":1,"other":"python"},"null/key":null},
                "options":{"initialize_associations":true}
            })
        )["inserted"],
        true
    );
    assert_eq!(
        request(
            client,
            NODE,
            json!({"op":"insert","id":"node","data":{"x":1}})
        )["data"]["error"],
        "association_inactive"
    );
    let db = rusqlite::Connection::open(path).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    let before_init = request(client, NODE, query.clone());
    db.execute_batch(
        "CREATE TRIGGER fail_initialization BEFORE UPDATE ON storage_associations
         WHEN NEW.group_id='values' AND NEW.state='active'
         BEGIN SELECT RAISE(ABORT, 'fixture initialization failure'); END;",
    )
    .unwrap();
    let failed = request(
        client,
        NODE,
        json!({"op":"insert","id":"node","data":{"x":1,"init_probe":true},
               "options":{"initialize_associations":true}}),
    );
    assert_eq!(failed["data"]["error"], "storage_execution_failed");
    assert!(
        failed["data"]["reason"]
            .as_str()
            .unwrap()
            .contains("fixture initialization failure")
    );
    assert_eq!(request(client, NODE, query.clone()), before_init);
    let staged: (bool, bool) = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM store_node_peer WHERE record_id='node'),
                    EXISTS(SELECT 1 FROM kernel_storage_index_fields
                           WHERE table_name='store_node_peer' AND field_key='init_probe')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(staged, (false, false));
    db.execute_batch("DROP TRIGGER fail_initialization")
        .unwrap();
    assert_eq!(
        request(
            client,
            NODE,
            json!({
                "op":"insert","id":"node","data":{"x":1},"options":{"initialize_associations":true}
            })
        )["inserted"],
        true
    );
    assert_eq!(request(client, NODE, query.clone())["state"], "active");
    assert_eq!(
        request(client, PYTHON, json!({"op":"query","group":"null"}))["state"],
        "active"
    );
    assert_eq!(
        request(client, NODE, json!({"op":"query","group":"null"}))["data"]["error"],
        "association_not_authorized"
    );

    assert_eq!(snapshot(&db), (1, 1, 1));
    let python_msg_id = || {
        db.query_row(
            "SELECT message_id FROM store_py_peer WHERE record_id='python'",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let original_message = python_msg_id();
    let before_write = request(client, RUST, query.clone());
    db.execute_batch(
        "CREATE TRIGGER fail_source_index BEFORE INSERT ON kernel_storage_index_fields
         WHEN NEW.table_name='store_rust_sdk_test' AND NEW.field_key='update_probe'
         BEGIN SELECT RAISE(ABORT, 'fixture source index failure'); END;",
    )
    .unwrap();
    let failed = request(
        client,
        RUST,
        json!({"op":"update","id":"rust","data":{"n":2,"update_probe":true}}),
    );
    assert_eq!(failed["data"]["error"], "storage_execution_failed");
    assert!(
        failed["data"]["reason"]
            .as_str()
            .unwrap()
            .contains("fixture source index failure")
    );
    assert_eq!(snapshot(&db), (1, 1, 1));
    assert_eq!(request(client, RUST, query.clone()), before_write);
    db.execute_batch("DROP TRIGGER fail_source_index").unwrap();
    assert_eq!(
        request(
            client,
            RUST,
            json!({"op":"update","id":"rust","data":{"n":2}})
        )["data"]["n"],
        2
    );
    assert_eq!(snapshot(&db), (2, 2, 2));
    assert_eq!(python_msg_id(), original_message);
    assert_eq!(
        request(
            client,
            NODE,
            json!({"op":"insert","id":"node","data":{"x":3,"extra":true}})
        )["upserted"],
        true
    );
    assert_eq!(snapshot(&db), (3, 3, 3));
    assert_eq!(
        request(
            client,
            PYTHON,
            json!({"op":"update","id":"python","patch":false,"data":{"nested":{"n":4}}})
        )["data"]["error"],
        "association_conflict"
    );
    for command in [json!({"op":"delete","id":"python"}), json!({"op":"delete"})] {
        assert_eq!(
            request(client, PYTHON, command)["data"]["error"],
            "association_bound_record"
        );
    }
    assert_eq!(snapshot(&db), (3, 3, 3));

    let revision = request(client, RUST, query.clone())["revision"].clone();
    let null_revision =
        request(client, RUST, json!({"op":"query","group":"null"}))["revision"].clone();
    let incoming = [
        (
            RUST,
            json!({"op":"update","id":"rust","data":{"n":4},"options":{"expected_revision":{
                "values":revision,"null":null_revision
            }}}),
        ),
        (
            PYTHON,
            json!({"op":"update","id":"python","data":{"nested":{"n":5}},"options":{"expected_revision":{
                "values":revision
            }}}),
        ),
    ];
    let other_client = kernel.attach_domain("association_audit");
    let (left, right) = thread::scope(|scope| {
        let left = scope.spawn(|| request(client, incoming[0].0, incoming[0].1.clone()));
        let right = request(&other_client, incoming[1].0, incoming[1].1.clone());
        (left.join().unwrap(), right)
    });
    let committed = if left.get("status").is_some() {
        assert_eq!(left["data"]["error"], "association_revision_conflict");
        assert_eq!(right["updated_count"], 1);
        5
    } else {
        assert_eq!(right["data"]["error"], "association_revision_conflict");
        assert_eq!(left["updated_count"], 1);
        4
    };
    assert_eq!(snapshot(&db), (committed, committed, committed));
    let before_failure = request(client, RUST, query.clone())["revision"].clone();
    db.execute_batch(
        "CREATE TRIGGER test_replica_failure BEFORE UPDATE OF data ON store_py_peer
         WHEN NEW.record_id='python' BEGIN SELECT RAISE(ABORT, 'fixture replica failure'); END;",
    )
    .unwrap();
    let failure = request(
        client,
        RUST,
        json!({"op":"update","id":"rust","data":{"n":6}}),
    );
    assert_eq!(failure["data"]["error"], "storage_execution_failed");
    assert!(
        failure["data"]["reason"]
            .as_str()
            .unwrap()
            .contains("fixture replica failure")
    );
    assert_eq!(snapshot(&db), (committed, committed, committed));
    assert_eq!(
        request(client, NODE, query.clone())["revision"],
        before_failure
    );
    db.execute_batch("DROP TRIGGER test_replica_failure;")
        .unwrap();
    db.execute_batch(
        "CREATE TRIGGER test_index_failure BEFORE INSERT ON kernel_storage_index_fields
         WHEN NEW.table_name='store_py_peer' AND NEW.field_column='data'
         BEGIN SELECT RAISE(ABORT, 'fixture index failure'); END;",
    )
    .unwrap();
    let failure = request(
        client,
        RUST,
        json!({"op":"update","id":"rust","data":{"n":6}}),
    );
    assert!(
        failure["data"]["reason"]
            .as_str()
            .unwrap()
            .contains("fixture index failure")
    );
    assert_eq!(snapshot(&db), (committed, committed, committed));
    assert_eq!(
        request(client, NODE, query.clone())["revision"],
        before_failure
    );
    db.execute_batch("DROP TRIGGER test_index_failure;")
        .unwrap();

    thread::scope(|scope| {
        let left = scope.spawn(|| {
            for n in 10..16 {
                assert_eq!(
                    request(
                        client,
                        RUST,
                        json!({"op":"update","id":"rust","data":{"n":n}})
                    )["updated_count"],
                    1
                );
            }
        });
        let right = scope.spawn(|| {
            for n in 20..26 {
                assert_eq!(
                    request(
                        &other_client,
                        PYTHON,
                        json!({
                            "op":"update","id":"python","data":{"nested":{"n":n}},
                        })
                    )["updated_count"],
                    1
                );
            }
        });
        while !left.is_finished() || !right.is_finished() {
            let (source, replica_a, replica_b) = snapshot(&db);
            assert_eq!((source, source), (replica_a, replica_b));
            thread::sleep(Duration::from_millis(2));
        }
        left.join().unwrap();
        right.join().unwrap();
    });
    let (source, replica_a, replica_b) = snapshot(&db);
    assert!([15, 25].contains(&source));
    assert_eq!((source, source), (replica_a, replica_b));
    // A SQLite writer with the old binary's function set cannot prepare a
    // mutation of a protected store. Detached and suspended groups stay protected.
    let old_writer = db.execute(
        "UPDATE store_py_peer SET updated_at=updated_at WHERE record_id='python'",
        [],
    );
    assert!(
        old_writer
            .unwrap_err()
            .to_string()
            .contains("atelier_association_writer")
    );

    let revision = request(client, RUST, query.clone())["revision"].clone();
    db.execute_batch(
        "CREATE TRIGGER test_no_binding_write BEFORE UPDATE ON storage_association_members
         WHEN NEW.group_id='values' BEGIN SELECT RAISE(ABORT, 'unexpected no-op write'); END;",
    )
    .unwrap();
    let mut start_checked = node_spec.clone();
    start_checked
        .env
        .insert("ATELIER_FIXTURE_STARTUP_WRITE".into(), "1".into());
    let ok = kernel
        .supervisor()
        .update_process_domain(NODE, Some(start_checked), None, Duration::from_secs(10))
        .unwrap();
    db.execute_batch("DROP TRIGGER test_no_binding_write")
        .unwrap();
    assert!(ok.association_warnings.is_empty());
    assert_eq!(request(client, RUST, query.clone())["revision"], revision);

    let mut failed_candidate = node_spec.clone();
    failed_candidate.args = vec!["-e".into(), "process.exit(1)".into()];
    assert!(
        kernel
            .supervisor()
            .update_process_domain(NODE, Some(failed_candidate), None, Duration::from_secs(5))
            .is_err()
    );
    assert_eq!(request(client, NODE, query.clone())["revision"], revision);

    let update = |domain, spec| {
        kernel
            .supervisor()
            .update_process_domain(domain, Some(spec), None, Duration::from_secs(10))
            .unwrap()
    };
    let mut mismatching_candidate = node_spec.clone();
    let mut mismatching = declarations(NODE);
    mismatching[0]["members"][2]["path"] = json!("/alternate");
    mismatching_candidate.env.insert(
        "ATELIER_FIXTURE_ASSOCIATIONS".into(),
        mismatching.to_string(),
    );
    let mismatch = update(NODE, mismatching_candidate);
    assert_eq!(mismatch.status, "updated");
    assert_eq!(
        mismatch.association_warnings[0].reason,
        "association_conflict"
    );
    assert_eq!(request(client, RUST, query.clone())["revision"], revision);

    let mut empty = node_spec.clone();
    empty
        .env
        .insert("ATELIER_FIXTURE_ASSOCIATIONS".into(), "[]".into());
    let omitted = update(NODE, empty.clone());
    assert_eq!(omitted.status, "updated");
    let warning = &omitted.association_warnings[0];
    assert_eq!(warning.domain, NODE);
    assert_eq!(warning.group_id.as_deref(), Some("values"));
    assert_eq!(warning.reason, "association_omitted_at_startup");
    assert_eq!(warning.state, "active");
    assert_eq!(snapshot(&db), (source, source, source));
    assert_eq!(
        request(
            client,
            RUST,
            json!({"op":"update","id":"rust","data":{"n":50}})
        )["updated_count"],
        1
    );
    assert_eq!(snapshot(&db), (50, 50, source));
    assert_eq!(
        request(
            client,
            NODE,
            json!({"op":"update","id":"node","data":{"x":7}})
        )["updated_count"],
        1
    );

    // Fail after alignment and grants have been staged, before the binding transaction commits.
    db.execute_batch(
        "CREATE TRIGGER test_handoff_failure BEFORE UPDATE OF revision ON storage_associations
         WHEN NEW.group_id='values' BEGIN SELECT RAISE(ABORT, 'fixture handoff failure'); END;",
    )
    .unwrap();
    let before_failure = request(client, RUST, query.clone())["revision"].clone();
    let failed_binding = update(NODE, node_spec.clone());
    assert_eq!(failed_binding.status, "updated");
    assert_eq!(
        failed_binding.association_warnings[0].reason,
        "association_declaration_failed"
    );
    assert_eq!(snapshot(&db), (50, 50, 7));
    let previous = request(client, RUST, query.clone());
    assert_eq!(previous["revision"], before_failure);
    assert!(
        previous["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["domain"] == NODE && !m["authorized"].as_bool().unwrap())
    );
    assert_eq!(
        request(
            client,
            NODE,
            json!({"op":"update","id":"node","data":{"x":9}})
        )["data"]["error"],
        "association_inactive"
    );
    assert_eq!(
        request(
            client,
            NODE,
            json!({"op":"update","id":"node","data":{"extra":"local"}})
        )["updated_count"],
        1
    );
    db.execute_batch("DROP TRIGGER test_handoff_failure")
        .unwrap();

    // The candidate is still preparing while the existing pair advances its value twice.
    let mut joining = node_spec.clone();
    let gate = path.parent().unwrap().join("inherit-latest");
    joining.env.insert(
        "ATELIER_FIXTURE_READY_GATE".into(),
        gate.to_string_lossy().into_owned(),
    );
    let old_instance = kernel.router().domain_instance_id(NODE);
    thread::scope(|scope| {
        let join = scope.spawn(|| update(NODE, joining));
        wait_file(&gate.with_extension("ready"));
        assert_eq!(kernel.router().domain_instance_id(NODE), old_instance);
        for value in [51, 52] {
            assert_eq!(
                request(
                    client,
                    RUST,
                    json!({"op":"update","id":"rust","data":{"n":value}})
                )["updated_count"],
                1
            );
            assert_eq!(snapshot(&db), (value, value, 7));
        }
        std::fs::write(gate.with_extension("go"), "").unwrap();
        assert!(join.join().unwrap().association_warnings.is_empty());
    });
    assert_eq!(snapshot(&db), (52, 52, 52));

    // After a member leaves, one remaining established copy is still authoritative.
    let mut no_null = python_spec.clone();
    no_null.env.insert(
        "ATELIER_FIXTURE_ASSOCIATIONS".into(),
        json!([declarations(PYTHON)[0].clone()]).to_string(),
    );
    let withdrawn = update(PYTHON, no_null);
    assert_eq!(
        withdrawn.association_warnings[0].group_id.as_deref(),
        Some("null")
    );
    assert_eq!(
        request(
            client,
            PYTHON,
            json!({"op":"update","id":"python","data":{"null/key":"later"}})
        )["updated_count"],
        1
    );
    assert!(update(PYTHON, python_spec).association_warnings.is_empty());
    let aligned: String = db
        .query_row(
            "SELECT json_type(data,'$.\"null/key\"') FROM store_py_peer WHERE record_id='python'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(aligned, "null");

    publication_with_database_writer(kernel, &db, path.parent().unwrap(), &node_spec);
    assert_eq!(request(client, NODE, query.clone())["state"], "active");
    assert!(kernel.supervisor().stop_process_domain(NODE));
    assert_eq!(request(client, RUST, query.clone())["state"], "active");
    node_spec.auto_restart = false;
    kernel.spawn_process_domain(node_spec).unwrap();
    assert_eq!(
        request(
            client,
            RUST,
            json!({"op":"update","id":"rust","data":{"n":8}})
        )["updated_count"],
        1
    );
    assert_eq!(snapshot(&db), (8, 8, 8));
}

fn wait_file(file: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !file.is_file() {
        assert!(
            Instant::now() < deadline,
            "missing startup marker at {file:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn publication_with_database_writer(
    kernel: &Arc<AtelierKernel>,
    db: &rusqlite::Connection,
    dir: &Path,
    node: &DomainProcessSpec,
) {
    const PLAIN: &str = "independent_peer";
    let mut plain = node.clone();
    plain.domain_id = PLAIN.into();
    plain.auto_restart = false;
    plain
        .env
        .insert("ATELIER_FIXTURE_DOMAIN".into(), PLAIN.into());
    plain.env.remove("ATELIER_FIXTURE_ASSOCIATIONS");
    let set_gate = |spec: &mut DomainProcessSpec, name| {
        let path = dir.join(name);
        spec.env.insert(
            "ATELIER_FIXTURE_READY_GATE".into(),
            path.to_string_lossy().into_owned(),
        );
        path
    };
    let mut associated = node.clone();
    associated.env.remove("ATELIER_FIXTURE_ASSOCIATIONS");
    let associated_gate = set_gate(&mut associated, "associated");
    let plain_gate = set_gate(&mut plain, "plain");
    // Establish the plain specification before taking the writer. Its later
    // no-spec update can republish the same assembly without a second write.
    std::fs::write(plain_gate.with_extension("go"), "").unwrap();
    kernel.spawn_process_domain(plain.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !kernel.router().active_routes().iter().any(|route| route == &format!("{PLAIN}.echo")) {
        assert!(Instant::now() < deadline, "plain domain did not become ready");
        thread::sleep(Duration::from_millis(5));
    }
    for suffix in ["ready", "go", "finishing"] {
        std::fs::remove_file(plain_gate.with_extension(suffix)).unwrap();
    }
    let wait_file = |file: &Path| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !file.is_file() {
            assert!(
                Instant::now() < deadline,
                "missing startup marker at {file:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    };
    let update = |domain, spec| {
        kernel
            .supervisor()
            .update_process_domain(domain, Some(spec), None, Duration::from_secs(10))
    };
    let old_associated_generation = kernel.router().domain_instance_id(NODE);
    let old_plain_generation = kernel.router().domain_instance_id(PLAIN);
    let observer = kernel.attach_domain("publication_observer");
    thread::scope(|scope| {
        let (done_associated, associated_reply) = mpsc::channel();
        let blocked = scope.spawn(move || {
            done_associated.send(update(NODE, associated)).unwrap();
        });
        let (done, plain_reply) = mpsc::channel();
        let updating_plain = scope.spawn(move || {
            done.send(kernel.supervisor().update_process_domain(
                PLAIN, None, None, Duration::from_secs(10),
            )).unwrap();
        });
        wait_file(&associated_gate.with_extension("ready"));
        wait_file(&plain_gate.with_extension("ready"));
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        std::fs::write(associated_gate.with_extension("go"), "").unwrap();
        wait_file(&associated_gate.with_extension("finishing"));
        std::fs::write(plain_gate.with_extension("go"), "").unwrap();

        let (observed, unrelated) = mpsc::channel();
        let observer = &observer;
        let probing = scope.spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while kernel.router().domain_instance_id(PLAIN) == old_plain_generation {
                if Instant::now() >= deadline {
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
            observer.send(
                vec!["kernel.registry".into()],
                "QueryHandlers",
                json!({"domain":PLAIN}),
                json!({}),
            );
            let listed = super::terminal(observer);
            observer.send(
                vec![format!("{PLAIN}.echo")],
                "Volatile",
                json!({}),
                json!({"ok":true}),
            );
            let receipt = super::terminal(observer);
            observed.send((listed, receipt)).unwrap();
        });
        let probe_result = unrelated.recv_timeout(Duration::from_secs(2));
        let blocked_at_probe = !blocked.is_finished();
        assert_eq!(
            kernel.router().domain_instance_id(NODE),
            old_associated_generation,
            "an explicit new specification cannot publish while its durable write is blocked",
        );
        // With the write transaction still held, the association cannot have committed a release.
        assert_eq!(snapshot(db), (52, 52, 52));
        assert!(db.query_row("SELECT protected FROM storage_association_members WHERE group_id='values' AND domain=?1",
            [NODE], |r| r.get::<_, bool>(0)).unwrap());
        db.execute_batch("ROLLBACK").unwrap();

        assert!(
            plain_reply
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap()
                .association_warnings
                .is_empty()
        );
        let (listed, receipt) =
            probe_result.expect("unrelated route publication or calls waited for the writer");
        assert_eq!(listed.status, ContractStatus::Completed);
        assert!(
            listed.data.unwrap()["routes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|target| target == &format!("{PLAIN}.echo"))
        );
        assert_eq!(receipt.status, ContractStatus::Completed);
        assert_eq!(receipt.data.unwrap(), json!({"ok":true}));
        assert!(blocked_at_probe);
        let result = associated_reply
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        assert_eq!(result.status, "updated");
        assert_eq!(
            result.association_warnings[0].reason,
            "association_omitted_at_startup"
        );
        blocked.join().unwrap();
        updating_plain.join().unwrap();
        probing.join().unwrap();
    });
    let remaining = request(&observer, RUST, json!({"op":"query","group":"values"}));
    assert_eq!(remaining["state"], "active");
    assert!(
        remaining["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| member["domain"] == NODE && member["authorized"] == false)
    );
    assert!(
        update(NODE, node.clone())
            .unwrap()
            .association_warnings
            .is_empty()
    );

    plain.env.remove("ATELIER_FIXTURE_READY_GATE");
    let name = format!("assoc-control-{}", uuid::Uuid::new_v4().simple());
    let token = "association-test";
    let channel =
        atelier_kernel::frontend::control::spawn(kernel, &name, Some(token.into())).unwrap();
    let spec = dir.join("invalid-declaration.json");
    let mut update_declaration = |declaration: Value| {
        plain.env.insert(
            "ATELIER_FIXTURE_ASSOCIATIONS".into(),
            declaration.to_string(),
        );
        std::fs::write(&spec, serde_json::to_vec(&plain).unwrap()).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_atelier-kernel"));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command
            .args(["control", "update", PLAIN, "--pipe", &name, "--spec"])
            .arg(&spec)
            .env("ATELIER_CONTROL_TOKEN", token)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["data"]["status"], "updated");
        response["data"]["association_warnings"].clone()
    };
    let paths = json!([{"domain":PLAIN,"record_id":"plain","path":"/value"}]);
    assert_eq!(
        update_declaration(json!([{"group_id":"new-incomplete","members":paths}])),
        json!([{
            "domain":PLAIN, "group_id":"new-incomplete",
            "reason":"invalid_storage_association", "state":"not_declared",
        }]),
    );
    assert_eq!(
        update_declaration(json!([{"members":paths}])),
        json!([{"domain":PLAIN, "reason":"invalid_storage_association", "state":"unknown"}]),
    );
    let large_declaration = json!(
        (0..16)
            .map(|index| {
                let record = format!("record-{index}-{}", "x".repeat(100));
                let path = format!("/{}", "v".repeat(200));
                json!({"group_id":format!("group-{index}"), "members":[
                    {"domain":PLAIN,"record_id":record,"path":path},
                    {"domain":NODE,"record_id":record,"path":path},
                ]})
            })
            .collect::<Vec<_>>()
    );
    assert!(large_declaration.to_string().len() >= 8192);
    assert!(update_declaration(large_declaration).is_null());
    let pending = request(&observer, PLAIN, json!({"op":"query","group":"group-15"}));
    assert_eq!(pending["state"], "pending");
    channel.close();

    // A newly created group has no old effective source, even if one declaration arrives first.
    assert_eq!(
        request(
            &observer,
            PLAIN,
            json!({"op":"insert","id":"first","data":{"fresh":"left"}})
        )["inserted"],
        true
    );
    assert_eq!(
        request(
            &observer,
            NODE,
            json!({"op":"update","id":"node","data":{"fresh":"right"}})
        )["updated_count"],
        1
    );
    let fresh = json!({"group_id":"first-conflict","members":[
        {"domain":PLAIN,"record_id":"first","path":"/fresh"},
        {"domain":NODE,"record_id":"node","path":"/fresh"},
    ]});
    plain.env.insert(
        "ATELIER_FIXTURE_ASSOCIATIONS".into(),
        json!([fresh]).to_string(),
    );
    update(PLAIN, plain).unwrap();
    let mut node_conflict = node.clone();
    node_conflict.env.insert(
        "ATELIER_FIXTURE_ASSOCIATIONS".into(),
        json!([declarations(NODE)[0].clone(), fresh]).to_string(),
    );
    let result = update(NODE, node_conflict).unwrap();
    assert_eq!(
        result.association_warnings[0].reason,
        "association_initial_values_differ"
    );
    assert_eq!(
        request(
            &observer,
            NODE,
            json!({"op":"query","group":"first-conflict"})
        )["state"],
        "suspended"
    );
    let values = db.query_row("SELECT json_extract(p.data,'$.fresh'), json_extract(n.data,'$.fresh')
        FROM store_independent_peer p, store_node_peer n WHERE p.record_id='first' AND n.record_id='node'",
        [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap();
    assert_eq!(values, ("left".into(), "right".into()));
}
