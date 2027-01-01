use atelier_kernel::{
    AtelierKernel, ContractStatus, DomainPipeClient, DomainProcessSpec, KernelToDomainFrame,
};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const FIXTURE: &str = r#"
import asyncio
import os
from atelier_sdk import AtelierDomain, encode, lib, take

domain = AtelierDomain(os.environ["PROGRESS_TEST_DOMAIN"])
contract = dict(purpose="Exercise native Logger progress history", version=1, messages=[
    dict(message_type="IntegrationTest", params_schema={"type":"object"},
         data_schema=True, result_schema=True, example=dict(params={}, data={}, result={}))])

@domain.handler("emit", contract)
async def emit(msg):
    domain.logger.info("root card")
    async with domain.period("work"):
        domain.logger.info("first card")
        domain.logger.info("step", ephemeral=True, key="shared", frac=0.1, done=True, state="running")
        for _ in range(2):
            domain.logger.warn("failed", ephemeral=True, key="shared", frac=0.25, state="failed")
        domain.logger.info("cancelled", ephemeral=True, key="other", waiting=True, state="cancelled")
    async with domain.period("work"):
        domain.logger.info("second card")
        domain.logger.info("completed", ephemeral=True, key="shared", frac=0.8, done=True)
        domain.logger.info("still active", ephemeral=True, key="open", frac=0.4)
    async with domain.period("progress_only"):
        domain.logger.info("progress only", ephemeral=True, key="shared", frac=0.6, done=True)
    return {}

@domain.handler("read", contract)
def read(msg):
    return take(lib.atelier_logger(domain.scope.get(), msg.data["operation"].encode(),
                                  encode(dict(params=msg.data.get("params", {})))))

asyncio.run(domain.run_async())
"#;

#[test]
#[ignore = "requires the native client library, Python and the OS C4 mount backend"]
fn terminal_progress_history_recovers_through_native_logger() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("kernel.db");
    let root = temp.path().join("objects");
    let script = temp.path().join("progress.py");
    std::fs::write(&script, FIXTURE).unwrap();
    let sdk = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ffi/python");
    let open = || AtelierKernel::open_with_db_and_root(&db, &root).unwrap();
    let spawn = |host: &AtelierKernel, domain: &str| {
        let mut spec = DomainProcessSpec::new(
            domain,
            if cfg!(windows) { "python" } else { "python3" },
            vec![script.to_string_lossy().into_owned()],
        );
        spec.env
            .insert("PYTHONPATH".into(), sdk.to_string_lossy().into_owned());
        spec.env
            .insert("PROGRESS_TEST_DOMAIN".into(), domain.into());
        spec.auto_restart = false;
        host.spawn_process_domain(spec).unwrap();
        let route = format!("{domain}.read");
        let deadline = Instant::now() + Duration::from_secs(15);
        while !host.router().active_routes().contains(&route) {
            assert!(Instant::now() < deadline, "waiting for {route}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let host = open();
    let caller = host.attach_domain("progress_test_caller");
    let observer = host.attach_domain("progress_test_observer");
    let subscribed = observer.send_one(
        vec!["kernel.logger".into()],
        "SubscribeLogs",
        json!({"level":"ALL"}),
        json!({}),
    );
    super::receipt_fixture::registered(&observer, &subscribed);
    let domains = ["progress_first", "progress_second"];
    for domain in domains {
        spawn(&host, domain);
    }
    spawn(&host, "progress_reader");
    let ids = domains.map(|domain| {
        let result = super::call(&caller, &format!("{domain}.emit"), json!({}));
        assert_eq!(result.status, ContractStatus::Completed, "{result:?}");
        result.message_id
    });
    let read = |caller: &DomainPipeClient, operation: &str, params: Value| {
        let result = super::call(
            caller,
            "progress_reader.read",
            json!({"operation":operation, "params":params}),
        );
        assert_eq!(result.status, ContractStatus::Completed, "{result:?}");
        result.data.unwrap()
    };
    let active = read(&caller, "QueryProgress", json!({}));
    assert_eq!(active["count"], 2, "{active}");
    for domain in domains {
        assert!(active["progress"].as_array().unwrap().iter().any(
            |record| record["source_domain"] == domain
                && record["key"] == "open"
                && record["state"] == "running"
                && record["frac"] == 0.4
        ));
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    for domain in domains {
        let mut step_seen = false;
        loop {
            if let KernelToDomainFrame::Deliver(event) = observer
                .recv_frame_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
                && event.message_type == "LogEvent"
                && event.data["source_domain"] == domain
            {
                if event.data["message"] == "step" {
                    assert_eq!(event.data["state"], "running");
                    assert_eq!(event.data["done"], false);
                    step_seen = true;
                }
                if event.data["message"] == "progress only" {
                    assert!(step_seen);
                    assert_eq!(event.data["state"], "completed");
                    break;
                }
            }
        }
    }
    drop(observer);
    assert!(host.supervisor().stop_process_domain("progress_reader"));
    spawn(&host, "progress_reader");

    let params = domains.map(|domain| json!({"source_domain": domain, "layer": "DOMAIN"}));
    let history = params.each_ref().map(|filter| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let page = read(&caller, "QueryLogs", filter.clone());
            if page["total"].as_u64().unwrap() >= 7 {
                break page;
            }
            assert!(Instant::now() < deadline, "history import: {page}");
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    for ((domain, id), page) in domains.into_iter().zip(&ids).zip(&history) {
        let records = page["logs"].as_array().unwrap();
        assert_eq!(records.len(), 7, "{page}");
        let find = |message| {
            records
                .iter()
                .find(|record| record["message"] == message)
                .unwrap()
        };
        let root = find("root card");
        let first = find("first card");
        let second = find("second card");
        assert_ne!(first["causal"]["period_id"], second["causal"]["period_id"]);
        for card in [root, first, second] {
            assert_eq!(card["ephemeral"], false);
            assert!(card.get("state").is_none());
            assert_eq!(card["causal"]["event"], "log");
        }
        for (message, state, key, frac, card) in [
            ("failed", "failed", "shared", json!(0.25), Some(first)),
            ("cancelled", "cancelled", "other", Value::Null, Some(first)),
            ("completed", "completed", "shared", json!(0.8), Some(second)),
            ("progress only", "completed", "shared", json!(0.6), None),
        ] {
            let terminal = find(message);
            assert_eq!(terminal["ephemeral"], true);
            assert_eq!(terminal["state"], state);
            assert_eq!(terminal["key"], key);
            assert_eq!(terminal["frac"], frac);
            assert_eq!(terminal["done"], true);
            assert_eq!(terminal["waiting"], false);
            assert_eq!(terminal["source_domain"], domain);
            assert!(terminal["id"].as_i64().unwrap() > 0);
            let context = &terminal["causal"];
            assert_eq!(context["event"], "progress_terminal");
            assert_eq!(&context["message_id"], id);
            assert_eq!(context["producer_domain"], domain);
            assert_eq!(
                context["kernel_instance"],
                root["causal"]["kernel_instance"]
            );
            assert_eq!(
                context["producer_generation"],
                root["causal"]["producer_generation"]
            );
            if let Some(card) = card {
                for field in [
                    "period_id",
                    "group_id",
                    "parent_group_id",
                    "parent_period_id",
                ] {
                    assert_eq!(context[field], card["causal"][field], "{field}");
                }
                assert_eq!(context["parent_group_id"], root["causal"]["group_id"]);
            } else {
                assert_eq!(context["period_name"], "progress_only");
                assert!(context.get("group_id").is_none());
            }
        }
    }
    drop(caller);
    drop(host);

    let restarted = open();
    let caller = restarted.attach_domain("progress_test_caller");
    spawn(&restarted, "progress_reader");
    assert_eq!(read(&caller, "QueryProgress", json!({}))["count"], 0);
    for (filter, expected) in params.into_iter().zip(history) {
        assert_eq!(read(&caller, "QueryLogs", filter), expected);
    }
}
