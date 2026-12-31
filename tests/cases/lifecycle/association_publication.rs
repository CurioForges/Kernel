use super::*;
use crate::services::outbox::PipeReceiver;
use crate::{AtelierKernel, DomainPipeClient};
use std::{sync::mpsc, time::Duration};

const WAIT: Duration = Duration::from_secs(8);

fn call(
    client: &DomainPipeClient,
    target: &str,
    kind: &str,
    params: Value,
    data: Value,
) -> MessageReceipt {
    let id = client.send_one(vec![target.into()], kind, params, data);
    loop {
        if let KernelToDomainFrame::Receipt(receipt) = client.recv_frame_timeout(WAIT).unwrap()
            && receipt.message_id == id
            && receipt.status.is_terminal()
        {
            return receipt;
        }
    }
}

fn next_event(mut receive: impl FnMut() -> KernelToDomainFrame) -> Value {
    loop {
        if let KernelToDomainFrame::Deliver(message) = receive()
            && message.target == KERNEL_EVENTS_TARGET
        {
            return message.data;
        }
    }
}

fn from_candidate(pipe: &PipeReceiver) -> KernelToDomainFrame {
    let frame = pipe.recv_timeout(WAIT).unwrap();
    pipe.acknowledge().unwrap();
    frame
}

fn setup_member(kernel: &AtelierKernel, name: &str, value: i64) -> DomainPipeClient {
    let client = kernel.attach_domain(name);
    crate::receipt_fixture::registered(&client, &client.register_handlers(&[crate::handler_fixture::handler("echo", &["Echo"])]));
    assert_eq!(
        call(
            &client,
            "kernel.storage",
            "StorageInsert",
            json!({"record_id":"row","category":"fixture"}),
            json!({"value":value})
        )
        .status,
        ContractStatus::Completed
    );
    client
}

fn bind(kernel: &AtelierKernel, client: &DomainPipeClient, name: &str) {
    let request = json!([{"group_id":"group","record_id":"row","path":"/value"}]);
    let generation = client.instance_id();
    let declaration = kernel
        .router()
        .stage_association_declaration(name, generation, Some(&request))
        .unwrap();
    let warnings = kernel
        .router()
        .confirm_association_declaration(name, generation, &declaration);
    assert!(warnings.is_empty(), "{warnings:?}");
}

fn write(client: &DomainPipeClient, value: i64) -> MessageReceipt {
    call(
        client,
        "kernel.storage",
        "StorageUpdate",
        json!({"record_id":"row"}),
        json!({"value":value}),
    )
}

fn candidate(kernel: &AtelierKernel, subscribe: bool) -> (u64, PipeReceiver) {
    let (tx, rx) =
        crate::services::outbox::channel(kernel.ledger().db_conn.as_ref().unwrap().clone());
    let instance = kernel.router().attach_candidate_pipe("worker", tx);
    for (seq, target, kind, params) in [
        (
            1,
            KERNEL_REGISTRY_TARGET,
            MSG_REGISTER_HANDLERS,
            json!({"handlers":[crate::handler_fixture::handler("new", &["Echo"])]}),
        ),
        (
            2,
            KERNEL_EVENTS_TARGET,
            MSG_SUBSCRIBE_DOMAIN_EVENTS,
            json!({}),
        ),
    ] {
        if seq == 2 && !subscribe {
            break;
        }
        let ids = kernel
            .router()
            .handle_frame_for_instance(
                "worker",
                instance,
                DomainToKernelFrame::Send(OutboundMessage {
                    context: serde_json::Value::Null,
                    session: None,
                    accepts_stream: false,
                    seq,
                    targets: vec![target.into()],
                    message_type: kind.into(),
                    delivery: None,
                    params,
                    data: json!({}),
                }),
            )
            .unwrap();
        loop {
            if let KernelToDomainFrame::Receipt(receipt) = from_candidate(&rx)
                && receipt.message_id == ids[0]
                && receipt.status.is_terminal()
            {
                assert_eq!(
                    receipt.status,
                    ContractStatus::Completed,
                    "{:?}",
                    receipt.data
                );
                break;
            }
        }
    }
    (instance, rx)
}

fn lock_sequence(commit_first: bool) {
    let dir = tempfile::tempdir().unwrap();
    let kernel =
        AtelierKernel::open_with_db_and_root(dir.path().join("ordering.db"), dir.path()).unwrap();
    let worker = setup_member(&kernel, "worker", 1);
    let peer = setup_member(&kernel, "peer", 3);
    bind(&kernel, &worker, "worker");
    bind(&kernel, &peer, "peer");
    let (generation, candidate_pipe) = candidate(&kernel, true);
    let group_revision = || {
        call(
            &peer,
            "kernel.storage",
            "StorageAssociationQuery",
            json!({"group_id":"group"}),
            json!({}),
        )
        .data
        .unwrap()["revision"]
            .clone()
    };
    let previous_revision = group_revision();
    let router = kernel.router();
    let (first, first_reached) = mpsc::channel();
    let (second, second_reached) = mpsc::channel();
    let (resume, wait_resume) = mpsc::channel();
    {
        let mut hooks = kernel.storage().association_hooks.lock();
        let wait = Box::new(move || {
            first.send(()).unwrap();
            wait_resume.recv_timeout(WAIT).unwrap();
        });
        let notify = Box::new(move || second.send(()).unwrap());
        if commit_first {
            hooks.committed = Some(wait);
            hooks.reader_waiting = Some(notify);
        } else {
            hooks.snapshot_read = Some(wait);
            hooks.writer_waiting = Some(notify);
        }
    }
    thread::scope(|scope| {
        let writer;
        let cutover;
        if commit_first {
            writer = scope.spawn(|| write(&peer, 7));
            first_reached.recv_timeout(WAIT).unwrap();
            cutover = scope.spawn(|| router.commit_candidate("worker", generation));
        } else {
            cutover = scope.spawn(|| router.commit_candidate("worker", generation));
            first_reached.recv_timeout(WAIT).unwrap();
            writer = scope.spawn(|| write(&peer, 7));
        }
        second_reached.recv_timeout(WAIT).unwrap();
        let registry = router.domains.try_write().is_some();
        let sessions = router.sessions.try_lock().is_some();
        resume.send(()).unwrap();
        assert!(
            registry && sessions,
            "association ordering held a global runtime lock during SQLite I/O"
        );
        assert!(cutover.join().unwrap());
        assert_eq!(writer.join().unwrap().status, ContractStatus::Completed);
    });
    let snapshot = next_event(|| from_candidate(&candidate_pipe));
    assert_eq!(snapshot["kind"], "snapshot_item");
    assert_eq!(snapshot["object"]["id"], "group");
    assert_eq!(
        snapshot["state"]["revision"],
        if commit_first {
            group_revision()
        } else {
            previous_revision
        }
    );
    let marker = next_event(|| from_candidate(&candidate_pipe));
    assert_eq!(marker["kind"], "snapshot_complete");
    if commit_first {
        let later = write(&peer, 8);
        assert_eq!(later.status, ContractStatus::Completed);
    }
    let change = next_event(|| from_candidate(&candidate_pipe));
    assert_eq!(change["event_type"], "AssociatedDataChanged");
    assert_eq!(change["sequence"], marker["sequence"].as_u64().unwrap() + 1);
    assert_eq!(change["subscription_id"], marker["subscription_id"]);
    assert_eq!(change["recipient"]["instance_id"], generation);
    assert_ne!(snapshot["state"]["revision"], change["state"]["revision"]);

    assert!(router.is_valid_instance_for_domain("worker", worker.instance_id()));
    let drained_write = write(&worker, 99);
    assert_eq!(drained_write.status, ContractStatus::Completed, "{drained_write:?}");
    let replica = call(&peer, "kernel.storage", "StorageQuery", json!({"record_id":"row"}), json!({}));
    assert_eq!(replica.data.unwrap()["items"][0]["data"]["value"], 99);
}

#[test]
fn association_snapshot_and_commit_take_both_orders_without_global_locks() {
    lock_sequence(true);
    lock_sequence(false);
}

#[test]
fn draining_association_writes_use_the_confirmed_replacement_group_until_retirement() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let router = kernel.router();
    let worker = setup_member(&kernel, "worker", 1);
    let former = setup_member(&kernel, "former", 1);
    let replacement = setup_member(&kernel, "replacement", 8);
    bind(&kernel, &worker, "worker");
    bind(&kernel, &former, "former");

    let declaration = json!([{"group_id":"replacement-group","record_id":"row","path":"/value"}]);
    let next_member = router.stage_association_declaration("replacement", replacement.instance_id(), Some(&declaration)).unwrap();
    assert!(router.confirm_association_declaration("replacement", replacement.instance_id(), &next_member).is_empty());
    let (new_generation, _pipe) = candidate(&kernel, false);
    assert!(router.stage_association_declaration("worker", new_generation, Some(&declaration)).is_none());
    let committed = router.commit_candidate_declaration("worker", new_generation).unwrap();
    let warnings = router.confirm_association_declaration("worker", new_generation, &committed);
    assert!(warnings.iter().all(|warning| warning.reason == "association_omitted_at_startup"), "{warnings:?}");

    let old_generation = worker.instance_id();
    assert!(router.is_valid_instance_for_domain("worker", old_generation));
    assert!(router.stage_association_declaration("worker", old_generation, Some(&json!([]))).is_none());
    let value = |client| {
        let receipt = call(client, "kernel.storage", "StorageQuery", json!({"record_id":"row"}), json!({}));
        assert_eq!(receipt.status, ContractStatus::Completed, "{receipt:?}");
        receipt.data.unwrap()["items"][0]["data"]["value"].clone()
    };
    assert_eq!(value(&worker), 8);
    assert_eq!(write(&replacement, 10).status, ContractStatus::Completed);
    assert_eq!(value(&worker), 10);
    let stale = call(&worker, "kernel.storage", "StorageUpdate",
        json!({"record_id":"row","expected_revision":{"replacement-group":"stale"}}), json!({"value":11}));
    assert_eq!(stale.status, ContractStatus::ExecutionFailed);
    assert_eq!(stale.data.unwrap()["error"], "association_revision_conflict");
    assert_eq!(value(&replacement), 10);

    let write = write(&worker, 12);
    assert_eq!(write.status, ContractStatus::Completed, "{write:?}");
    assert_eq!(value(&worker), 12);
    assert_eq!(value(&replacement), 12);
    assert_eq!(value(&former), 1);

    router.cleanup_draining_instance("worker", old_generation);
    assert!(!router.is_valid_instance_for_domain("worker", old_generation));
    assert!(worker.send_one(vec!["kernel.storage".into()], "StorageUpdate", json!({"record_id":"row"}),
        json!({"value":13})).is_empty());
    assert_eq!(value(&replacement), 12);
}

#[test]
fn association_discovery_sees_one_committed_binding_view_during_replacement() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let worker = setup_member(&kernel, "worker", 1);
    let observer = kernel.attach_domain("observer");
    let discover = || {
        let result = call(
            &observer,
            "kernel.storage",
            "StorageAssociationQuery",
            json!({}),
            json!({}),
        );
        assert_eq!(
            result.status,
            ContractStatus::Completed,
            "{:?}",
            result.data
        );
        result.data.unwrap()
    };
    bind(&kernel, &worker, "worker");
    let before = discover();
    assert_eq!(before["groups"][0]["group_id"], "group");
    assert_eq!(before["groups"][0]["state"], "active");
    assert_eq!(
        before["groups"][0]["members"],
        json!([
            {"domain":"worker","record_id":"row","path":"/value","authorized":true}
        ])
    );
    let failure = call(
        &observer,
        "kernel.storage",
        "StorageUpdate",
        json!({"domain":"worker","record_id":"row"}),
        json!({"value":99}),
    );
    assert_eq!(failure.status, ContractStatus::ExecutionFailed);
    assert!(
        failure.data.unwrap()["reason"]
            .as_str()
            .unwrap()
            .contains("cross-domain write forbidden")
    );
    assert_eq!(discover(), before);

    let router = kernel.router();
    drop(worker);
    let worker = kernel.attach_domain("worker");
    crate::receipt_fixture::registered(
        &worker,
        &worker.register_handlers(&[crate::handler_fixture::handler("echo", &["Echo"])]),
    );
    let generation = worker.instance_id();
    let declaration = router
        .stage_association_declaration(
            "worker",
            generation,
            Some(&json!([{"group_id":"replacement","record_id":"row","path":"/value"}])),
        )
        .unwrap();
    let (committed, wait_commit) = mpsc::channel();
    let (resume, wait_resume) = mpsc::channel();
    kernel.storage().association_hooks.lock().committed = Some(Box::new(move || {
        committed.send(()).unwrap();
        wait_resume.recv_timeout(WAIT).unwrap();
    }));
    let result = thread::scope(|scope| {
        let writer = scope
            .spawn(|| router.confirm_association_declaration("worker", generation, &declaration));
        wait_commit.recv_timeout(WAIT).unwrap();
        let id = observer.send_one(
            vec!["kernel.storage".into()],
            "StorageAssociationQuery",
            json!({}),
            json!({}),
        );
        loop {
            if let KernelToDomainFrame::Receipt(receipt) =
                observer.recv_frame_timeout(WAIT).unwrap()
                && receipt.message_id == id
                && receipt.status == ContractStatus::Started
            {
                break;
            }
        }
        resume.send(()).unwrap();
        let warnings = writer.join().unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].reason, "association_omitted_at_startup");
        loop {
            if let KernelToDomainFrame::Receipt(receipt) =
                observer.recv_frame_timeout(WAIT).unwrap()
                && receipt.message_id == id
                && receipt.status.is_terminal()
            {
                assert_eq!(
                    receipt.status,
                    ContractStatus::Completed,
                    "{:?}",
                    receipt.data
                );
                break receipt.data.unwrap();
            }
        }
    });
    assert_eq!(result, discover());
    let groups = result["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0]["group_id"], "group");
    assert_eq!(groups[0]["state"], "suspended");
    assert_ne!(groups[0]["revision"], before["groups"][0]["revision"]);
    assert_eq!(groups[0]["members"], json!([]));
    assert_eq!(groups[1]["group_id"], "replacement");
    assert_eq!(groups[1]["state"], "active");
    assert_eq!(groups[1]["members"], before["groups"][0]["members"]);
    let record = call(
        &observer,
        "kernel.storage",
        "StorageQuery",
        json!({"domain":"worker","record_id":"row"}),
        json!({}),
    );
    assert_eq!(record.data.unwrap()["items"][0]["data"], json!({"value":1}));
}

#[test]
fn deferred_commit_failure_has_no_fact_and_expiry_hands_off_a_real_destruction() {
    let dir = tempfile::tempdir().unwrap();
    let kernel =
        AtelierKernel::open_with_db_and_root(dir.path().join("failure.db"), dir.path()).unwrap();
    let client = setup_member(&kernel, "worker", 1);
    bind(&kernel, &client, "worker");
    assert_eq!(
        call(
            &client,
            KERNEL_EVENTS_TARGET,
            MSG_SUBSCRIBE_DOMAIN_EVENTS,
            json!({}),
            json!({})
        )
        .status,
        ContractStatus::Completed
    );

    kernel.storage().association_test_sql(
        "PRAGMA foreign_keys=ON;
         CREATE TABLE fixture_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE fixture_child(id INTEGER REFERENCES fixture_parent(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_association_commit AFTER UPDATE OF authority_json ON storage_associations
           BEGIN INSERT INTO fixture_child VALUES (100); END;"
    ).unwrap();
    let before = call(
        &client,
        "kernel.storage",
        "StorageAssociationQuery",
        json!({"group_id":"group"}),
        json!({}),
    );
    let failure = write(&client, 9);
    assert_eq!(failure.status, ContractStatus::ExecutionFailed);
    assert!(
        failure.data.unwrap()["reason"]
            .as_str()
            .unwrap()
            .contains("FOREIGN KEY")
    );
    let after = call(
        &client,
        "kernel.storage",
        "StorageAssociationQuery",
        json!({"group_id":"group"}),
        json!({}),
    );
    assert_eq!(before.data, after.data);
    let record = call(
        &client,
        "kernel.storage",
        "StorageQuery",
        json!({"record_id":"row"}),
        json!({}),
    );
    assert_eq!(record.data.unwrap()["items"][0]["data"]["value"], 1);

    kernel
        .storage()
        .association_test_sql(
            "DROP TRIGGER reject_association_commit;
         UPDATE storage_associations SET empty_cycle=1, empty_restart_count=4;",
        )
        .unwrap();
    // In production this runs before subscribers exist. Invoke the same producer
    // with a live subscriber here to verify its committed fact and audience.
    kernel.storage().begin_association_cycle().unwrap();
    let destroyed = loop {
        let event = next_event(|| client.recv_frame_timeout(WAIT).unwrap());
        assert_ne!(
            event["event_type"], "AssociatedDataChanged",
            "rolled back commit emitted a fact"
        );
        if event["kind"] == "change" {
            break event;
        }
    };
    assert_eq!(destroyed["event_type"], "AssociationDestroyed");
    assert_eq!(destroyed["state"]["state"], "destroyed");
    assert_eq!(destroyed["recipient"]["instance_id"], client.instance_id());
    let record = call(
        &client,
        "kernel.storage",
        "StorageQuery",
        json!({"record_id":"row"}),
        json!({}),
    );
    assert_eq!(record.data.unwrap()["items"][0]["data"]["value"], 1);
}

#[test]
fn concurrent_valid_declarations_choose_the_first_committed_value() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let left = setup_member(&kernel, "left", 17);
    let right = setup_member(&kernel, "right", 32);
    for client in [&left, &right] {
        assert_eq!(
            call(
                client,
                KERNEL_EVENTS_TARGET,
                MSG_SUBSCRIBE_DOMAIN_EVENTS,
                json!({}),
                json!({})
            )
            .status,
            ContractStatus::Completed
        );
    }
    let start = std::sync::Barrier::new(2);
    thread::scope(|scope| {
        scope.spawn(|| {
            start.wait();
            bind(&kernel, &left, "left");
        });
        scope.spawn(|| {
            start.wait();
            bind(&kernel, &right, "right");
        });
    });
    let created = |client: &DomainPipeClient| {
        let mut created = 0;
        loop {
            let fact = next_event(|| client.recv_frame_timeout(WAIT).unwrap());
            if fact["event_type"] == "AssociationCreated" {
                created += 1;
            }
            if fact["event_type"] == "AssociationChanged" {
                return created;
            }
        }
    };
    let winner = match (created(&left), created(&right)) {
        (1, 0) => 17,
        (0, 1) => 32,
        actual => panic!("unexpected creators: {actual:?}"),
    };
    for client in [&left, &right] {
        let record = call(
            client,
            "kernel.storage",
            "StorageQuery",
            json!({"record_id":"row"}),
            json!({}),
        );
        assert_eq!(record.data.unwrap()["items"][0]["data"]["value"], winner);
    }
}

#[test]
fn a_successful_transient_binding_resets_the_completed_empty_cycle_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rejoin.db");
    let kernel = AtelierKernel::open_with_db_and_root(&path, dir.path()).unwrap();
    let worker = setup_member(&kernel, "worker", 12);
    bind(&kernel, &worker, "worker");
    drop(worker);
    drop(kernel);
    // End two cycles with no Ready confirmation.
    for _ in 0..2 {
        drop(AtelierKernel::open_with_db_and_root(&path, dir.path()).unwrap());
    }
    let kernel = AtelierKernel::open_with_db_and_root(&path, dir.path()).unwrap();
    let db = rusqlite::Connection::open(crate::receipt_fixture::business_path(&path)).unwrap();
    let count = || {
        db.query_row(
            "SELECT empty_restart_count, empty_cycle FROM storage_associations",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)),
        )
        .unwrap()
    };
    assert_eq!(count(), (2, true));
    let worker = kernel.attach_domain("worker");
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("echo", &["Echo"])]));
    bind(&kernel, &worker, "worker");
    assert_eq!(count(), (2, false));
    drop(worker);
    let releasing_generation = kernel.attach_domain("worker");
    crate::receipt_fixture::registered(&releasing_generation, &releasing_generation.register_handlers(&[crate::handler_fixture::handler("echo", &["Echo"])]));
    let declaration = kernel
        .router()
        .stage_association_declaration(
            "worker",
            releasing_generation.instance_id(),
            Some(&json!([])),
        )
        .unwrap();
    kernel.router().confirm_association_declaration(
        "worker",
        releasing_generation.instance_id(),
        &declaration,
    );
    assert_eq!(count(), (2, false));
    drop(releasing_generation);
    drop(kernel);
    let kernel = AtelierKernel::open_with_db_and_root(&path, dir.path()).unwrap();
    assert_eq!(count(), (0, true));
    kernel.restore_domains().unwrap();
    kernel.restore_domains().unwrap();
    assert_eq!(count(), (0, true));
}

#[test]
fn ready_result_stays_on_the_original_pipe_after_a_committed_handoff_race() {
    let dir = tempfile::tempdir().unwrap();
    let kernel =
        AtelierKernel::open_with_db_and_root(dir.path().join("ready-race.db"), dir.path()).unwrap();
    let worker = setup_member(&kernel, "worker", 17);
    let (replacement, replacement_pipe) = candidate(&kernel, false);
    let router = kernel.router();
    let request = json!([{"group_id":"group","record_id":"row","path":"/value"}]);
    let original = worker.instance_id();
    let declaration = router
        .stage_association_declaration("worker", original, Some(&request))
        .unwrap();
    let (committed, wait_commit) = mpsc::channel();
    let (resume, wait_resume) = mpsc::channel();
    kernel.storage().association_hooks.lock().committed = Some(Box::new(move || {
        committed.send(()).unwrap();
        wait_resume.recv_timeout(WAIT).unwrap();
    }));
    thread::scope(|scope| {
        let confirmation = scope
            .spawn(|| router.confirm_association_declaration("worker", original, &declaration));
        wait_commit.recv_timeout(WAIT).unwrap();
        // No pending subscription. This cutover has no Storage snapshot work.
        let cutover = router.commit_candidate("worker", replacement);
        resume.send(()).unwrap();
        assert!(cutover);
        assert!(confirmation.join().unwrap().is_empty());
    });
    loop {
        if let KernelToDomainFrame::ReadyResult {
            association_status,
            association_warnings,
        } = worker.recv_frame_timeout(WAIT).unwrap()
        {
            assert!(matches!(
                association_status,
                crate::core::protocol::ReadyAssociationStatus::Applied
            ));
            assert!(association_warnings.is_empty());
            break;
        }
    }
    assert!(matches!(
        replacement_pipe.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
}
use crate::core::protocol::{KERNEL_EVENTS_TARGET, MSG_SUBSCRIBE_DOMAIN_EVENTS};
