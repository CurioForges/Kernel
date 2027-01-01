use crate::{control_detach::ProgressWatch, handler_fixture, receipt_fixture};
use atelier_kernel::{
    AtelierKernel, ContractStatus as Status, DeliveryPolicy, DomainPipeClient, DomainProcessSpec,
    DomainStatus, KernelToDomainFrame, MessageDelivery, MessageReceipt,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

struct Fixture {
    root: PathBuf,
    db: PathBuf,
    script: PathBuf,
}

impl Fixture {
    fn new(root: &Path) -> Self {
        let script = root.join("peer.py");
        std::fs::write(
            &script,
            r#"
import asyncio, os
from pathlib import Path
from atelier_sdk import AtelierDomain, DomainRequestError

name = os.environ["ISSUE125_DOMAIN"]
root = Path(os.environ["ISSUE125_ROOT"])
domain = AtelierDomain(name)

def contract(kind, shape):
    return dict(purpose=f"Probe {kind}", version=1, messages=[dict(
        message_type=kind, params_schema={"const":{}},
        data_schema=shape, result_schema={},
        example=dict(params={}, data={"label":"example", "target":"worker.echo"}, result={}))])

if name == "worker":
    @domain.handler("echo", contract("Echo", {"type":"object","required":["label"],
                                             "properties":{"label":{"type":"string"}}}))
    def echo(message):
        label = message.data["label"]
        domain.logger.info("issue125-child-" + label)
        (root / ("handled-" + label)).touch()
        return message.data
else:
    @domain.handler("forward", contract("Forward", {"type":"object","required":["label","target"]}))
    async def forward(message):
        label = message.data["label"]
        domain.logger.info("issue125-parent-" + label)
        try:
            receipt = await domain.request(message.data["target"], "Echo", data={"label": label})
            return receipt["data"]
        except DomainRequestError as error:
            return {"error": error.data["error"], "message_id": error.message_id}

    @domain.handler("crash", contract("Crash", {"type":"object"}))
    def crash(message):
        os._exit(73)

async def start():
    if (root / ("hold-" + name)).exists():
        (root / ("registered-" + name)).touch()
        while (root / ("hold-" + name)).exists():
            await asyncio.sleep(0.01)

asyncio.run(domain.run_async(on_start=start))
"#,
        )
        .unwrap();
        Self {
            root: root.into(),
            db: root.join("kernel.db"),
            script,
        }
    }

    fn open(&self, files: &str) -> AtelierKernel {
        AtelierKernel::open_with_db_and_root(&self.db, self.root.join(files)).unwrap()
    }

    fn spec(&self, name: &str) -> DomainProcessSpec {
        serde_json::from_value(json!({
            "domain_id": name,
            "command": if cfg!(windows) { "python" } else { "python3" },
            "args": [self.script], "auto_restart": false,
            "env": {
                "PYTHONPATH": format!("{}/tests/ffi/python", env!("CARGO_MANIFEST_DIR")),
                "ISSUE125_DOMAIN": name, "ISSUE125_ROOT": self.root,
            }
        }))
        .unwrap()
    }

    fn assemble(&self, kernel: &AtelierKernel, name: &str) {
        kernel
            .supervisor()
            .update_process_domain(name, Some(self.spec(name)), None, Duration::from_secs(60))
            .unwrap();
    }

    fn pending_from(&self, source: &str, target: &str) -> Option<String> {
        let db = rusqlite::Connection::open(&self.db).unwrap();
        use rusqlite::OptionalExtension;
        db.query_row(
            "SELECT message_id FROM messages WHERE source_domain=?1 AND target=?2 AND status='awaiting_target'",
            [source, target], |row| row.get(0),
        ).optional().unwrap()
    }
}

fn wait_for<T>(
    observer: &mut ProgressWatch,
    condition: &str,
    mut read: impl FnMut() -> Option<T>,
) -> T {
    loop {
        if let Some(value) = read() {
            observer.completed(condition);
            return value;
        }
        observer.observe(None, "awaiting fixture observation", condition);
        thread::sleep(Duration::from_millis(15));
    }
}

fn send(caller: &DomainPipeClient, target: &str, delivery: MessageDelivery, data: Value) -> String {
    caller.send_one_with_delivery(vec![target.into()], "Echo", json!({}), data, delivery)
}

fn forward(caller: &DomainPipeClient, target: &str, label: &str) -> String {
    caller.send_one(
        vec!["sender.forward".into()],
        "Forward",
        json!({}),
        json!({
            "target": target, "label": label,
        }),
    )
}

fn terminal(caller: &DomainPipeClient, id: &str) -> MessageReceipt {
    receipt_fixture::terminal(caller, Some(id))
}

fn terminal_receipts(caller: &DomainPipeClient, ids: &[&str]) -> HashMap<String, MessageReceipt> {
    let mut receipts = HashMap::new();
    while receipts.len() < ids.len() {
        let frame = caller
            .recv_frame_timeout(Duration::from_secs(120))
            .expect("fixture caller stopped producing receipts");
        if let KernelToDomainFrame::Receipt(receipt) = frame
            && receipt.status.is_terminal()
            && ids.contains(&receipt.message_id.as_str())
        {
            receipts.insert(receipt.message_id.clone(), receipt);
        }
    }
    receipts
}

fn assert_staged(kernel: &AtelierKernel, id: &str) {
    let record = kernel.ledger().get_persisted_record(id).unwrap();
    assert_eq!(record.status, Status::AwaitingTarget);
    assert_eq!(record.policy, DeliveryPolicy::Durable);
    assert!(kernel.ledger().receipts_for_message(id).is_empty());
    assert!(
        kernel
            .ledger()
            .receipts_for_logical(&record.logical_id)
            .is_empty()
    );
    assert!(kernel.observer().events_for_message(id).is_empty());
}

fn assert_stages(kernel: &AtelierKernel, id: &str) {
    let observed: Vec<_> = kernel
        .observer()
        .events_for_message(id)
        .into_iter()
        .map(|event| event.status)
        .collect();
    assert_eq!(
        observed,
        [
            Status::Sent,
            Status::Received,
            Status::Started,
            Status::Completed
        ]
    );
}

#[test]
fn durable_fanout_keeps_the_offline_child_staged_while_online_children_complete() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(root.path());
    let kernel = fixture.open("files");
    fixture.assemble(&kernel, "worker");
    assert!(kernel.supervisor().stop_process_domain("worker"));
    let caller = kernel.attach_domain("caller");
    let online = kernel.attach_domain("online");
    receipt_fixture::registered(&online, &online.register_handlers(&[
        handler_fixture::handler("first", &["Echo"]),
        handler_fixture::handler("last", &["Echo"]),
    ]));

    let payload = json!({"label": "fanout"});
    let ids = caller.send(
        ["online.first", "worker.echo", "missing.echo", "online.last"]
            .map(str::to_owned).to_vec(),
        "Echo", json!({}), payload.clone(),
    );
    let deliveries = online.drain_frames();
    assert_eq!(deliveries.len(), 2);
    for (frame, index) in deliveries.into_iter().zip([0, 3]) {
        let KernelToDomainFrame::Deliver(message) = frame else { panic!("expected a delivery") };
        assert_eq!(message.message_id, ids[index]);
        assert_eq!(message.data, payload);
        for status in [Status::Received, Status::Started, Status::Completed] {
            let data = (status == Status::Completed).then(|| payload.clone());
            online.report_receipt(&message.message_id, &message.target, status, data);
        }
    }
    let receipts = terminal_receipts(&caller, &[&ids[0], &ids[2], &ids[3]]);
    assert_eq!(receipts[&ids[0]].data.as_ref(), Some(&payload));
    assert_eq!(receipts[&ids[2]].status, Status::TargetInvalid);
    assert_eq!(receipts[&ids[3]].data.as_ref(), Some(&payload));
    let staged = kernel.ledger().get_persisted_record(&ids[1]).unwrap();
    assert_eq!(staged.status, Status::AwaitingTarget);
    assert_eq!(staged.logical_id, receipts[&ids[0]].logical_id);
    assert!(kernel.ledger().receipts_for_message(&ids[1]).is_empty());
    assert!(kernel.observer().events_for_message(&ids[1]).is_empty());
    assert!(!root.path().join("handled-fanout").exists());

    fixture.assemble(&kernel, "worker");
    let completed = terminal(&caller, &ids[1]);
    assert_eq!(completed.status, Status::Completed);
    assert_eq!(completed.data, Some(payload));
    assert_eq!(completed.logical_id, staged.logical_id);
    assert_stages(&kernel, &ids[1]);
}

#[test]
fn issue125_policy_matrix_readiness_deduplication_and_causal_delivery() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(root.path());
    let kernel = fixture.open("files");
    let caller = kernel.attach_domain("caller");
    let mut watch = ProgressWatch::new(vec![]);
    let started = Instant::now();

    for delivery in [MessageDelivery::Durable, MessageDelivery::Volatile] {
        let id = send(
            &caller,
            "worker.echo",
            delivery,
            json!({"label":"unassembled"}),
        );
        assert_eq!(terminal(&caller, &id).status, Status::TargetInvalid);
        assert_eq!(
            kernel.ledger().get_persisted_record(&id).is_some(),
            delivery == MessageDelivery::Durable
        );
    }
    assert!(serde_json::from_value::<MessageDelivery>(json!("ephemeral")).is_err());
    fixture.assemble(&kernel, "worker");
    for delivery in [MessageDelivery::Durable, MessageDelivery::Volatile] {
        let id = send(&caller, "worker.echo", delivery, json!({"label":"online"}));
        assert_eq!(terminal(&caller, &id).data, Some(json!({"label":"online"})));
        assert_stages(&kernel, &id);
        assert_eq!(
            kernel.ledger().get_persisted_record(&id).is_some(),
            delivery == MessageDelivery::Durable
        );
    }

    assert!(kernel.supervisor().stop_process_domain("worker"));
    let transient = send(
        &caller,
        "worker.echo",
        MessageDelivery::Volatile,
        json!({"label":"offline-volatile"}),
    );
    assert_eq!(terminal(&caller, &transient).status, Status::TargetInvalid);
    assert!(kernel.ledger().get_persisted_record(&transient).is_none());

    fixture.assemble(&kernel, "sender");
    let invalid = send(&caller, "worker.echo", MessageDelivery::Durable, json!(17));
    let absent = send(
        &caller,
        "worker.absent",
        MessageDelivery::Durable,
        json!({"label":"no-handler"}),
    );
    let seq = caller.next_seq();
    let replay = || {
        caller.send_one_with_seq(
            seq,
            vec!["worker.echo".into()],
            "Echo",
            json!({}),
            json!({"label":"dedup"}),
        )
    };
    let dedup = replay();
    assert_eq!(dedup, replay());
    let parent = forward(&caller, "worker.echo", "causal");
    let child = wait_for(&mut watch, "nested request staged", || {
        fixture.pending_from("sender", "worker.echo")
    });
    for id in [&invalid, &absent, &dedup, &child] {
        assert_staged(&kernel, id);
    }
    let staged = kernel.ledger().get_persisted_record(&child).unwrap();

    std::fs::write(root.path().join("hold-worker"), "").unwrap();
    kernel.spawn_process_domain(fixture.spec("worker")).unwrap();
    wait_for(&mut watch, "target registered before Ready", || {
        root.path().join("registered-worker").exists().then_some(())
    });
    assert_staged(&kernel, &child);
    assert!(!root.path().join("handled-causal").exists());
    let ready = Instant::now();
    std::fs::remove_file(root.path().join("hold-worker")).unwrap();

    let receipts = terminal_receipts(&caller, &[&invalid, &absent, &dedup, &parent]);
    let invalid_receipt = &receipts[&invalid];
    assert_eq!(invalid_receipt.status, Status::ContractInvalid);
    assert_eq!(
        invalid_receipt.data.as_ref().unwrap()["error"],
        "invalid_handler_input"
    );
    assert_eq!(receipts[&absent].status, Status::TargetInvalid);
    assert_eq!(receipts[&parent].data, Some(json!({"label":"causal"})));
    assert_eq!(receipts[&dedup].status, Status::Completed);
    assert_stages(&kernel, &dedup);
    assert_stages(&kernel, &child);
    let record = kernel.ledger().get_persisted_record(&child).unwrap();
    assert_eq!(record.logical_id, staged.logical_id);
    assert_eq!(record.created_at, staged.created_at);
    assert_eq!(record.status, Status::Completed);
    assert!(!root.path().join("handled-offline-volatile").exists());

    let causal = wait_for(&mut watch, "child causal log committed", || {
        kernel
            .logger()
            .query_logs(100, None, None, None, None, None)
            .unwrap()
            .into_iter()
            .find(|row| row.message == "issue125-child-causal")
            .map(|row| serde_json::to_value(row).unwrap())
    });
    assert_eq!(causal["causal"]["message_id"], child);
    assert_eq!(causal["causal"]["source_message_id"], parent);
    eprintln!(
        "issue125 matrix and causal: {:?}; release to terminal: {:?}",
        started.elapsed(),
        ready.elapsed()
    );
}

#[test]
fn issue125_generation_cutover_crash_and_target_unload() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(root.path());
    let kernel = fixture.open("files");
    let caller = kernel.attach_domain("caller");
    let keeper = kernel.attach_domain("keeper");
    let inflight = kernel.attach_domain("inflight");
    receipt_fixture::registered(
        &inflight,
        &inflight.register_handlers(&[handler_fixture::handler("echo", &["Echo"])]),
    );
    let mut watch = ProgressWatch::new(vec![]);
    let started = Instant::now();
    fixture.assemble(&kernel, "worker");
    fixture.assemble(&kernel, "sender");
    assert!(kernel.supervisor().stop_process_domain("worker"));
    let survivor = send(
        &keeper,
        "worker.echo",
        MessageDelivery::Durable,
        json!({"label":"keeper"}),
    );
    let _parent = forward(&caller, "worker.echo", "retired");
    let retired = wait_for(&mut watch, "old generation staged", || {
        fixture.pending_from("sender", "worker.echo")
    });
    let _delivered = forward(&caller, "inflight.echo", "already-delivered");
    let KernelToDomainFrame::Deliver(delivery) = inflight.recv_frame().unwrap() else {
        panic!("expected delivery");
    };
    assert_eq!(
        kernel
            .ledger()
            .get_persisted_record(&delivery.message_id)
            .unwrap()
            .status,
        Status::Sent
    );

    thread::scope(|scope| {
        let old = kernel.router().domain_instance_id("sender").unwrap();
        let update = scope.spawn(|| fixture.assemble(&kernel, "sender"));
        wait_for(&mut watch, "replacement generation published", || {
            kernel
                .router()
                .domain_instance_id("sender")
                .filter(|id| *id != old)
        });
        for stage in [Status::Received, Status::Started, Status::Completed] {
            inflight.report_receipt(
                &delivery.message_id,
                &delivery.target,
                stage,
                Some(json!({})),
            );
        }
        update.join().unwrap();
    });
    let retired_row = kernel.ledger().get_persisted_record(&retired).unwrap();
    assert_eq!(retired_row.status, Status::ExecutionFailed);
    assert_eq!(
        retired_row.data.unwrap()["error"],
        "source_generation_retired"
    );
    assert_stages(&kernel, &delivery.message_id);
    assert_staged(&kernel, &survivor);

    let _new_parent = forward(&caller, "worker.echo", "faulted");
    let faulted = wait_for(
        &mut watch,
        "replacement has independent waiting message",
        || fixture.pending_from("sender", "worker.echo"),
    );
    assert_ne!(faulted, retired);
    let _crash = caller.send_one(vec!["sender.crash".into()], "Crash", json!({}), json!({}));
    let lost = wait_for(
        &mut watch,
        "actual source exit terminalized waiting message",
        || {
            kernel
                .ledger()
                .get_persisted_record(&faulted)
                .filter(|row| row.status.is_terminal())
        },
    );
    assert_eq!(lost.status, Status::ExecutionFailed);
    assert_eq!(
        lost.data.unwrap()["error"],
        "source_generation_disconnected"
    );
    assert_eq!(
        kernel.router().domain_status("sender"),
        Some(DomainStatus::Faulted)
    );
    assert_staged(&kernel, &survivor);

    fixture.assemble(&kernel, "worker");
    assert_eq!(terminal(&keeper, &survivor).status, Status::Completed);
    for label in ["retired", "faulted"] {
        assert!(!root.path().join(format!("handled-{label}")).exists());
    }
    assert!(kernel.supervisor().stop_process_domain("worker"));
    let unloaded = send(
        &keeper,
        "worker.echo",
        MessageDelivery::Durable,
        json!({"label":"unloaded"}),
    );
    assert_staged(&kernel, &unloaded);
    kernel.supervisor().detach_process_domain("worker");
    assert!(kernel.supervisor().get_spec("worker").is_none());
    let receipt = terminal(&keeper, &unloaded);
    assert_eq!(receipt.status, Status::TargetInvalid);
    assert_eq!(receipt.data.unwrap()["error"], "target_unassembled");
    let after = send(
        &keeper,
        "worker.echo",
        MessageDelivery::Durable,
        json!({"label":"after-unload"}),
    );
    assert_eq!(terminal(&keeper, &after).status, Status::TargetInvalid);
    eprintln!("issue125 roll, crash and unload: {:?}", started.elapsed());
}

struct KernelChild(Child);

impl Drop for KernelChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn issue125_kernel_crash_terminalizes_staged_durable_without_replay() {
    const CHILD_ROOT: &str = "ATELIER_ISSUE125_CRASH_ROOT";
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let fixture = Fixture::new(Path::new(&root));
        let kernel = fixture.open("crash-files");
        fixture.assemble(&kernel, "worker");
        assert!(kernel.supervisor().stop_process_domain("worker"));
        let caller = kernel.attach_domain("caller");
        let id = send(
            &caller,
            "worker.echo",
            MessageDelivery::Durable,
            json!({"label":"do-not-replay"}),
        );
        assert_staged(&kernel, &id);
        std::fs::write(fixture.root.join("staged.tmp"), id).unwrap();
        std::fs::rename(fixture.root.join("staged.tmp"), fixture.root.join("staged")).unwrap();
        loop {
            thread::park();
        }
    }

    let root = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let exact_test = format!(
        "{}::issue125_kernel_crash_terminalizes_staged_durable_without_replay",
        module_path!().split("::").last().unwrap()
    );
    let mut child = KernelChild(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &exact_test, "--nocapture"])
            .env(CHILD_ROOT, root.path())
            .spawn()
            .unwrap(),
    );
    let mut watch = ProgressWatch::new(vec![]);
    let id = loop {
        if let Ok(id) = std::fs::read_to_string(root.path().join("staged")) {
            break id;
        }
        watch.observe(
            Some(&mut child.0),
            "child running",
            "crash fixture staged committed message",
        );
        thread::sleep(Duration::from_millis(15));
    };
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    let fixture = Fixture::new(root.path());
    let restarted = fixture.open("recovery-files");
    let record = restarted.ledger().get_persisted_record(&id).unwrap();
    assert_eq!(record.status, Status::ExecutionFailed);
    assert_eq!(
        record.data.unwrap()["error"],
        "kernel_restarted_with_inflight_delivery"
    );
    wait_for(
        &mut watch,
        "assembled target restored after kernel crash",
        || (restarted.router().domain_status("worker") == Some(DomainStatus::Active)).then_some(()),
    );
    let caller = restarted.attach_domain("caller");
    let fresh = send(
        &caller,
        "worker.echo",
        MessageDelivery::Durable,
        json!({"label":"fresh"}),
    );
    assert_eq!(terminal(&caller, &fresh).status, Status::Completed);
    assert!(!root.path().join("handled-do-not-replay").exists());
    assert!(restarted.observer().events_for_message(&id).is_empty());
    eprintln!(
        "issue125 kernel crash and recovery: {:?}",
        started.elapsed()
    );
}
