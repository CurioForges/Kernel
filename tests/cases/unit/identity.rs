use atelier_kernel::{
    AtelierKernel, ContractStatus as S, DeliveryPolicy, DomainToKernelFrame,
    KernelToDomainFrame as F, OutboundMessage,
};
use serde_json::json;

#[test]
fn fanout_passes_the_old_target_bound_and_preserves_first_seen_order() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let sender = kernel.attach_domain("sender");
    let worker = kernel.attach_domain("worker");
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Volatile"])]));
    let mut targets = vec!["worker.run".to_string()];
    targets.extend((0..1024).map(|i| format!("missing{i}.run")));
    let mut submitted = targets.clone();
    submitted.push("worker.run".into());
    let ids = sender.send_with_seq(42, submitted, "Volatile", json!({}), json!({"payload":7}));
    assert_eq!(ids.len(), targets.len());
    assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), targets.len());
    let frames = worker.drain_frames();
    assert_eq!(frames.len(), 1);
    let F::Deliver(delivery) = &frames[0] else {
        panic!("expected a single delivery for the duplicate worker target");
    };
    assert_eq!(delivery.targets, targets);
    assert_eq!(delivery.data, json!({"payload":7}));
    assert_eq!(delivery.message_id, ids[0]);
    let receipts = sender.drain_frames();
    assert_eq!(receipts.len(), targets.len());
    for ((frame, target), id) in receipts.into_iter().zip(&targets).zip(&ids) {
        let F::Receipt(receipt) = frame else { panic!("expected receipt") };
        assert_eq!(&receipt.target, target);
        assert_eq!(&receipt.message_id, id);
        assert_eq!(receipt.logical_id, delivery.logical_id);
    }
}

#[test]
fn fanout_has_distinct_ids_shared_logical_identity_and_ordered_replay() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let sender = k.attach_domain("sender");
    let worker = k.attach_domain("worker");
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("a", &["Run"]), crate::handler_fixture::handler("b", &["Run"])]));
    let targets = vec![
        "worker.a".into(),
        "worker.b".into(),
        "missing.x".into(),
        "worker.a".into(),
    ];
    let ids = sender.send_with_seq(42, targets.clone(), "Run", json!({}), json!({"value":7}));
    assert_eq!(ids.len(), 3);
    assert_eq!(
        ids.iter().collect::<std::collections::HashSet<_>>().len(),
        3
    );
    let deliveries: Vec<_> = worker
        .drain_frames()
        .into_iter()
        .map(|f| match f {
            F::Deliver(m) => m,
            _ => panic!(),
        })
        .collect();
    assert_eq!(deliveries.len(), 2);
    let logical = &deliveries[0].logical_id;
    assert_ne!(logical, &ids[0]);
    for (i, m) in deliveries.iter().enumerate() {
        assert_eq!(m.message_id, ids[i]);
        assert_eq!(&m.logical_id, logical);
        assert_eq!(m.source_domain, "sender");
        assert_eq!(m.targets.len(), 3);
        assert_eq!(m.data, json!({"value":7}));
        let wire = serde_json::to_value(m).unwrap();
        assert_eq!(wire["logical_id"], *logical);
    }
    let receipts: Vec<_> = sender
        .drain_frames()
        .into_iter()
        .map(|f| match f {
            F::Receipt(r) => r,
            _ => panic!(),
        })
        .collect();
    assert_eq!(
        receipts
            .iter()
            .map(|r| r.message_id.clone())
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(receipts[2].status, S::TargetInvalid);
    assert!(receipts.iter().all(|r| &r.logical_id == logical));
    worker.report_receipt(
        &ids[1],
        "worker.b",
        S::Completed,
        Some(json!({"second":true})),
    );
    sender.drain_frames();
    let replay = sender.send_with_seq(42, targets, "Run", json!({}), json!({"value":7}));
    assert_eq!(replay, ids);
    assert!(worker.drain_frames().is_empty());
    let replay: Vec<_> = sender
        .drain_frames()
        .into_iter()
        .map(|f| match f {
            F::Receipt(r) => r,
            _ => panic!(),
        })
        .collect();
    assert_eq!(
        replay
            .iter()
            .map(|r| r.message_id.clone())
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(replay[0].status, S::Sent);
    assert_eq!(replay[1].status, S::Completed);
    assert_eq!(replay[2].status, S::TargetInvalid);
    assert!(replay.iter().all(|r| &r.logical_id == logical));
    let events = k.observer().snapshot();
    assert!(
        events
            .iter()
            .filter(|e| ids.contains(&e.message_id))
            .all(|e| &e.logical_id == logical)
    );
}

#[test]
fn child_receipts_cannot_cross_targets_or_overwrite_terminal_results() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let s = k.attach_domain("sender");
    let w = k.attach_domain("worker");
    let rogue = k.attach_domain("rogue");
    crate::receipt_fixture::registered(&w, &w.register_handlers(&[crate::handler_fixture::handler("a", &["Run"]), crate::handler_fixture::handler("b", &["Run"])]));
    let ids = s.send(
        vec!["worker.a".into(), "worker.b".into()],
        "Run",
        json!({}),
        json!({}),
    );
    w.drain_frames();
    s.drain_frames();
    w.report_receipt(
        &ids[0],
        "worker.b",
        S::Completed,
        Some(json!("wrong target")),
    );
    rogue.report_receipt(
        &ids[0],
        "worker.a",
        S::Completed,
        Some(json!("wrong source")),
    );
    assert!(s.drain_frames().is_empty());
    w.report_receipt(&ids[0], "worker.a", S::Received, None);
    w.report_receipt(&ids[0], "worker.a", S::Received, None);
    w.report_receipt(&ids[0], "worker.a", S::Completed, Some(json!("original")));
    w.report_receipt(&ids[0], "worker.a", S::Started, None);
    w.report_receipt(&ids[0], "worker.a", S::Completed, Some(json!("overwrite")));
    let stages: Vec<_> = s
        .drain_frames()
        .into_iter()
        .map(|f| match f {
            F::Receipt(r) => r.status,
            _ => panic!(),
        })
        .collect();
    assert_eq!(stages, vec![S::Received, S::Completed]);
    k.router().mark_domain_faulted("worker", "test crash");
    let failed = s.drain_frames();
    assert_eq!(failed.len(), 1);
    match &failed[0] {
        F::Receipt(r) => {
            assert_eq!(r.message_id, ids[1]);
            assert_eq!(r.status, S::ExecutionFailed);
        }
        _ => panic!(),
    }
    assert_eq!(
        k.ledger().get_record(&ids[0], "worker.a").unwrap().data,
        Some(json!("original"))
    );
}

#[test]
fn issue69_same_sequence_is_session_scoped_and_ids_survive_instance_collision_risk() {
    let mut all = std::collections::HashSet::new();
    for _ in 0..8 {
        let k = AtelierKernel::new_in_memory().unwrap();
        let s = k.attach_domain("sender");
        let ids = s.send_with_seq(9, vec!["missing.a".into()], "Run", json!({}), json!({}));
        assert!(all.insert(ids[0].clone()));
        assert_eq!(
            ids,
            s.send_with_seq(9, vec!["missing.a".into()], "Run", json!({}), json!({}))
        );
        let next = k.attach_domain("sender");
        let new_ids = next.send_with_seq(9, vec!["missing.a".into()], "Run", json!({}), json!({}));
        assert_ne!(ids, new_ids);
        assert!(all.insert(new_ids[0].clone()));
        let zero1 = next.send_with_seq(0, vec!["missing.a".into()], "Run", json!({}), json!({}));
        let zero2 = next.send_with_seq(0, vec!["missing.a".into()], "Run", json!({}), json!({}));
        assert_ne!(zero1, zero2);
    }
}

#[test]
fn malformed_submission_has_two_ids_and_replays_without_new_identity() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let s = k.attach_domain("sender");
    let first = s.send_with_seq(17, vec![], "Run", json!({}), json!({}));
    let frames = s.drain_frames();
    assert_eq!(frames.len(), 1);
    let logical = match &frames[0] {
        F::Receipt(r) => {
            assert_eq!(r.status, S::ContractInvalid);
            assert_ne!(r.logical_id, r.message_id);
            r.logical_id.clone()
        }
        _ => panic!(),
    };
    assert_eq!(
        first,
        s.send_with_seq(17, vec![], "Run", json!({}), json!({}))
    );
    match &s.drain_frames()[0] {
        F::Receipt(r) => assert_eq!(r.logical_id, logical),
        _ => panic!(),
    };
}


#[test]
fn issue69_active_and_completed_identities_outlive_the_old_boundary() {
    // The legacy "Ephemeral" business spelling is now durable by default.
    for kind in ["Ephemeral", "Volatile", "Run"] {
        let k = AtelierKernel::new_in_memory().unwrap();
        let sender = k.attach_domain("sender");
        let worker = k.attach_domain("worker");
        crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &[kind])]));

        let targets = vec!["missing.run".into(), "worker.run".into()];
        let send = |seq| sender.send_with_seq(seq, targets.clone(), kind, json!({}), json!({}));
        let ids = send(1);
        let deliveries = worker.drain_frames();
        let [F::Deliver(original)] = deliveries.as_slice() else {
            panic!("expected one original delivery");
        };
        assert_eq!(original.message_id, ids[1]);
        sender.drain_frames();

        // Keep the original in flight. Later submissions finish at ingress one by one.
        for seq in 3..=2_051 {
            sender.send_with_seq(seq, vec!["missing.run".into()], kind, json!({}), json!({}));
            sender.drain_frames();
        }
        assert_eq!(k.ledger().retention_counts()["submissions"], 1);
        assert_eq!(send(1), ids);
        let replay = sender.drain_frames();
        assert!(
            replay
                .iter()
                .any(|frame| matches!(frame, F::Receipt(receipt)
            if receipt.message_id == ids[1] && receipt.logical_id == original.logical_id
            && receipt.status == S::Sent))
        );
        assert!(worker.drain_frames().is_empty());

        worker.report_receipt(
            &ids[1],
            "worker.run",
            S::Completed,
            Some(json!({"original": true})),
        );
        sender.drain_frames();
        assert_eq!(k.ledger().retention_counts()["submissions"], 0);
        let next_ids = send(1);
        assert_eq!(next_ids, ids);
        assert!(worker.drain_frames().is_empty());
        sender.drain_frames();
        if kind != "Volatile" {
            let receipt = k.ledger().receipts_for_message(&ids[1]).pop().unwrap();
            assert_eq!(receipt.logical_id, original.logical_id);
            assert_eq!(receipt.data, Some(json!({"original": true})));
        } else {
            assert!(k.ledger().get_persisted_record(&ids[1]).is_none());
        }

        let before = k.ledger().counters().0;
        send(2);
        let rejected = sender.drain_frames();
        assert!(
            matches!(rejected.as_slice(), [F::Receipt(first), F::Receipt(second)]
            if [first, second].iter().all(|r| r.status == S::ContractInvalid
                && r.data.as_ref().unwrap()["error"] == "stale_submission"))
        );
        assert_eq!(k.ledger().counters().0, before);
        assert!(worker.drain_frames().is_empty());
    }
}

#[test]
fn issue69_mixed_submission_keeps_ids_in_either_target_order() {
    for targets in [
        vec!["kernel.runtime".into(), "worker.run".into()],
        vec!["worker.run".into(), "kernel.runtime".into()],
    ] {
        let k = AtelierKernel::new_in_memory().unwrap();
        let sender = k.attach_domain("sender");
        let worker = k.attach_domain("worker");
        crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["QueryRuntime"])]));
        let send =
            || sender.send_with_seq(1, targets.clone(), "QueryRuntime", json!({}), json!({}));
        let ids = send();
        let deliveries = worker.drain_frames();
        let [F::Deliver(original)] = deliveries.as_slice() else {
            panic!("expected one durable delivery");
        };
        let native = ids.iter().find(|id| **id != original.message_id).unwrap();
        assert_eq!(crate::receipt_fixture::terminal(&sender, Some(native)).status, S::Completed);
        assert_eq!(k.ledger().retention_counts()["submissions"], 1);
        sender.drain_frames();
        assert_eq!(send(), ids);
        assert!(worker.drain_frames().is_empty());
        worker.report_receipt(
            &original.message_id,
            "worker.run",
            S::Completed,
            Some(json!({})),
        );
        sender.drain_frames();
        assert_eq!(k.ledger().retention_counts()["submissions"], 0);
        assert_eq!(send(), ids);
        assert!(worker.drain_frames().is_empty());
        let persisted = k
            .ledger()
            .get_persisted_record(&original.message_id)
            .unwrap();
        assert_eq!(persisted.logical_id, original.logical_id);
    }
}

/// C3:56：**完成后的** Ephemeral 不保留终态重放，同一序号再次提交是一次新瞬态投递。
///
/// 覆盖两条终态路径：入口即终态（目标不存在）与正常投递后终态。
#[test]
fn issue69_completed_ephemeral_resubmission_allocates_a_fresh_identity() {
    let k = AtelierKernel::new_in_memory().unwrap();
    let sender = k.attach_domain("eph_sender");
    let send = |seq, target: &str| {
        k.router()
            .handle_frame_for_instance(
                sender.domain_id(),
                sender.instance_id(),
                DomainToKernelFrame::Send(OutboundMessage {
                    context: json!({}),
                    session: None,
                    accepts_stream: false,
                    seq,
                    targets: vec![target.into()],
                    message_type: "Ephemeral".into(),
                    delivery: Some(DeliveryPolicy::Ephemeral),
                    params: json!({}),
                    data: json!({}),
                }),
            )
            .unwrap()
    };

    // 内部基础设施仍可选择 Ephemeral；业务字符串入口不再选择该策略。
    // 路径 A：入口即终态（TargetInvalid），不经过 Nucleus::advance
    let first = send(1, "missing.x");
    sender.drain_frames();
    let again = send(1, "missing.x");
    sender.drain_frames();
    assert_ne!(
        first, again,
        "ephemeral that terminated at ingress must not replay its old identity"
    );

    // 路径 B：正常投递后终态（由 Ledger 结算）
    let worker = k.attach_domain("eph_worker");
    crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Ephemeral"])]));
    let a = send(7, "eph_worker.run");
    let F::Deliver(m) = worker.recv_frame_timeout(std::time::Duration::from_secs(5)).unwrap() else {
        panic!("expected delivery")
    };
    worker.report_receipt(&m.message_id, &m.target, S::Completed, Some(json!({"ok": 1})));
    let b = send(7, "eph_worker.run");
    assert_ne!(a, b, "completed ephemeral must allocate a fresh identity");

    // 反向守卫：**在途**期间同 seq 重提仍必须复用原身份（C3:56 的另一半），
    // 否则回收就过度了，会把还在跑的瞬态消息去重能力砍掉。
    let c = send(11, "eph_worker.run");
    let F::Deliver(m2) = worker.recv_frame_timeout(std::time::Duration::from_secs(5)).unwrap() else {
        panic!("expected second delivery")
    };
    let c_again = send(11, "eph_worker.run");
    assert_eq!(c, c_again, "in-flight ephemeral replay must reuse the identity");
    worker.report_receipt(&m2.message_id, &m2.target, S::Completed, Some(json!({"ok": 2})));
}
