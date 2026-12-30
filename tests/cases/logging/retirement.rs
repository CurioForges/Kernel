use crate::{
    AtelierKernel, ContractStatus, DomainPipeClient, DomainToKernelFrame, OutboundMessage,
};
use serde_json::{Value, json};
use std::sync::Arc;

#[test]
fn faulted_handler_releases_its_period_after_the_last_fanout_child() {
    let host = AtelierKernel::new_in_memory().unwrap();
    let caller = host.attach_domain("scope_caller");
    let [parent, left, right] = ["scope_parent", "scope_left", "scope_right"].map(|name| {
        let client = host.attach_domain(name);
        crate::receipt_fixture::registered(
            &client,
            &client.register_handlers(&[crate::handler_fixture::handler("run", &["Work"])]),
        );
        client
    });
    let emit = |worker: &DomainPipeClient, id: &str, mut context: Value| {
        context["message_id"] = json!(id);
        worker.submit_frame(
            serde_json::from_value(json!({"frame_type":"log","context":context,
            "record":{"message":"test","causal":{"period_id":"fake"}}}))
            .unwrap(),
        );
    };
    let enter = |worker: &DomainPipeClient, id: &str| {
        worker.drain_frames();
        for status in [ContractStatus::Received, ContractStatus::Started] {
            worker.report_receipt(id, format!("{}.run", worker.domain_id()), status, None);
        }
        emit(worker, id, json!({"event":"handler_enter"}));
    };
    let id = caller.send_one(
        vec!["scope_parent.run".into()],
        "Work",
        json!({}),
        json!({}),
    );
    enter(&parent, &id);
    let live = host.logger().subscribe();
    emit(&left, &id, json!({}));
    let foreign = live.recv().unwrap().causal.unwrap();
    assert_eq!(foreign["attribution"], "unverified");
    assert!(foreign["period_id"].is_null());
    emit(&parent, &id, json!({}));
    let root = live.recv().unwrap().causal.unwrap();
    assert_eq!(root["period_id"], id);
    emit(
        &parent,
        &id,
        json!({"event":"period_start","period_instance":7,"name":"stage"}),
    );
    emit(&parent, &id, json!({"period_instance":7}));
    let stage = live.recv().unwrap().causal.unwrap();
    assert_eq!(stage["parent_period_id"], id);
    let (weak_node, weak_period) = {
        let scopes = host.ledger().scopes.lock();
        let scope = &scopes[&id];
        (
            Arc::downgrade(&scope.node),
            Arc::downgrade(&scope.periods[&7].1),
        )
    };
    let ids = parent
        .submit_frame(DomainToKernelFrame::Send(OutboundMessage {
            context: json!({"message_id":id,"period_instance":7}),
            session: None,
            accepts_stream: false,
            targets: vec!["scope_left.run".into(), "scope_right.run".into()],
            seq: parent.next_seq(),
            message_type: "Work".into(),
            delivery: None,
            params: json!({}),
            data: json!({}),
        }))
        .unwrap();
    assert!(
        host.router()
            .mark_domain_faulted("scope_parent", "test crash")
    );
    assert_eq!(
        crate::receipt_fixture::terminal(&caller, Some(&id)).status,
        ContractStatus::ExecutionFailed
    );
    assert!(weak_node.upgrade().is_none());
    for (worker, child) in [&left, &right].into_iter().zip(ids) {
        assert!(weak_period.upgrade().is_some());
        enter(worker, &child);
        emit(worker, &child, json!({}));
        let fact = live.try_iter().find_map(|r| r.causal).unwrap();
        assert_eq!(fact["parent_period_id"], stage["period_id"]);
        assert_eq!(fact["source_period_instance"], 7);
        emit(
            worker,
            &child,
            json!({"event":"handler_exit","status":"completed"}),
        );
        worker.report_receipt(
            &child,
            format!("{}.run", worker.domain_id()),
            ContractStatus::Completed,
            Some(json!({})),
        );
    }
    assert!(weak_period.upgrade().is_none());
}
