use atelier_kernel::{
    AtelierKernel, ContractStatus, DomainPipeClient, DomainProcessSpec, KernelToDomainFrame,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const COMPONENT: &str = "group_query_fixture";
const DOMAINS: [&str; 4] = ["group_root", "group_silent", "group_branch", "group_leaf"];

const FIXTURE: &str = r#"
import asyncio
import os
from atelier_sdk import AtelierDomain, encode, lib, take

name = os.environ["GROUP_QUERY_DOMAIN"]
domain = AtelierDomain(name)
contract = dict(purpose="Exercise retained log group queries", version=1, messages=[
    dict(message_type="IntegrationTest", params_schema={"type":"object"},
         data_schema=True, result_schema=True, example=dict(params={}, data={}, result={}))])
component = "group_query_fixture"
entered = set()
all_entered = asyncio.Event()

@domain.handler("emit", contract)
async def emit(msg):
    data = msg.data
    tag = data["tag"]
    if name == "group_silent":
        await domain.request("group_branch.emit", "IntegrationTest", {}, data)
        return {}
    expired_root = name == "group_root" and tag == "expired"
    earlier = data["expired"] if expired_root else data["yesterday"]
    later = data["expired"] if expired_root else data["today"]
    domain.logger.info(f"{tag} {name} earlier", ts=earlier, component=component)
    domain.logger.warn(f"{tag} {name} later", ts=later, component=component)
    if name == "group_root":
        entered.add(tag)
        if len(entered) == 3:
            all_entered.set()
        await asyncio.wait_for(all_entered.wait(), timeout=30)
        await domain.request("group_silent.emit", "IntegrationTest", {}, data)
        await domain.request("group_leaf.emit", "IntegrationTest", {}, data)
    elif name == "group_branch":
        for _ in range(2):
            await domain.request("group_leaf.emit", "IntegrationTest", {}, data)
    if name in ("group_root", "group_branch"):
        domain.logger.info(f"{tag} {name} terminal", ts=later, component=component,
                           ephemeral=True, key="fixture", frac=0.75, state="failed")
    return {}

@domain.handler("progress_only", contract)
def progress_only(msg):
    domain.logger.info("unscoped terminal", ts=msg.data["yesterday"], component=component,
                       ephemeral=True, key="progress-only", frac=1.0, state="completed")
    return {}

@domain.handler("read", contract)
def read(msg):
    return take(lib.atelier_logger(domain.scope.get(), b"QueryLogs", encode(dict(params=msg.data))))

asyncio.run(domain.run_async())
"#;

#[test]
#[ignore = "requires the native client library, Python and the OS C4 mount backend"]
fn grouped_log_history_matches_four_native_domains() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("group_query.py");
    std::fs::write(&script, FIXTURE).unwrap();
    let host = AtelierKernel::open_with_db_and_root(
        &temp.path().join("kernel.db"),
        &temp.path().join("objects"),
    )
    .unwrap();
    host.logger().set_console_enabled(false);
    let sdk = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ffi/python");
    for domain in DOMAINS {
        let mut spec = DomainProcessSpec::new(
            domain,
            if cfg!(windows) { "python" } else { "python3" },
            vec![script.to_string_lossy().into_owned()],
        );
        spec.env.insert("GROUP_QUERY_DOMAIN".into(), domain.into());
        spec.env
            .insert("PYTHONPATH".into(), sdk.to_string_lossy().into_owned());
        spec.auto_restart = false;
        host.spawn_process_domain(spec).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while !DOMAINS.iter().all(|name| {
        host.router()
            .active_routes()
            .contains(&format!("{name}.emit"))
    }) {
        assert!(
            Instant::now() < deadline,
            "domains did not register: {:?}; root diagnostics: {:?}",
            host.router().active_routes(),
            host.logger().query_logs_page(&atelier_kernel::LogQuery {
                source_domain: Some(DOMAINS[0]),
                limit: 10,
                ..Default::default()
            })
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let reader = host.attach_domain("group_reader");
    let observer = host.attach_domain("group_observer");
    let subscription = observer.send_one(
        vec!["kernel.logger".into()],
        "SubscribeLogs",
        json!({"level":"ALL"}),
        json!({}),
    );
    crate::receipt_fixture::registered(&observer, &subscription);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let today = (now / 86_400.0).floor() * 86_400.0;
    let calls = ["left", "right", "expired"].map(|tag| {
        let client = host.attach_domain(&format!("group_submit_{tag}"));
        let id = client.send_one(
            vec!["group_root.emit".into()],
            "IntegrationTest",
            json!({}),
            json!({"tag":tag, "today":today, "yesterday":today-1.0, "expired":now-73.0*3600.0}),
        );
        (client, id)
    });
    for (client, id) in &calls {
        assert_eq!(
            crate::receipt_fixture::terminal(client, Some(id)).status,
            ContractStatus::Completed,
            "concurrent task {id}"
        );
    }
    host.logger().info("FIXTURE", COMPONENT, "unscoped");
    let id = reader.send_one(vec!["group_silent.progress_only".into()], "IntegrationTest",
                             json!({}), json!({"yesterday":today-1.0}));
    assert_eq!(crate::receipt_fixture::terminal(&reader, Some(&id)).status, ContractStatus::Completed);

    // Real-time subscribers still receive the actual record before history retention.
    let deadline = Instant::now() + Duration::from_secs(15);
    let expired_parent = loop {
        let frame = observer
            .recv_frame_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("expired root was not delivered live");
        if let KernelToDomainFrame::Deliver(event) = frame
            && event.message_type == "LogEvent"
            && event.data["message"] == "expired group_root earlier"
        {
            assert_eq!(event.data["causal"]["message_id"], calls[2].1);
            assert!(event.data["causal"]["parent_group_id"].is_null());
            break event.data["causal"]["group_id"]
                .as_str()
                .unwrap()
                .to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "expired root was not delivered live"
        );
    };
    let mut query_calls = 0;
    let mut elapsed = Duration::ZERO;
    let mut read = |params: Value| {
        let start = Instant::now();
        let page = query(&reader, params);
        elapsed += start.elapsed();
        query_calls += 1;
        page
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    let all = loop {
        let page = read(json!({"component":COMPONENT}));
        if page["total"] == 35 {
            assert_eq!(page["has_more"], false);
            break page["logs"].as_array().unwrap().clone();
        }
        assert!(
            Instant::now() < deadline,
            "history did not import the fixture: {page}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let raw = paginate(&mut read, json!({"component":COMPONENT}), false, 4);
    assert_eq!(raw, all);
    let ungrouped: Vec<_> = all.iter()
        .filter(|r| r["causal"]["group_id"].is_null())
        .cloned().collect();
    assert_eq!(ungrouped.len(), 2);
    assert!(ungrouped.iter().any(|r| r["ephemeral"] == true && r["done"] == true));
    assert!(ungrouped.iter().any(|r| r["ephemeral"] == false));
    assert_eq!(paginate(&mut read, json!({"component": COMPONENT, "ungrouped_only": true}), false, 1), ungrouped);
    assert_eq!(paginate(&mut read, json!({"component": COMPONENT, "ungrouped_only": false}), false, 4), all);
    assert_eq!(paginate(&mut read, json!({"component": COMPONENT, "group_id": null}), false, 4), all);
    let recent_ungrouped = paginate(&mut read, json!({"component": COMPONENT, "ungrouped_only": true, "since_ts":today}), false, 1);
    assert_eq!(recent_ungrouped.len(), 1);
    assert_eq!(recent_ungrouped[0]["message"], "unscoped");
    let mut facts = BTreeMap::<String, Vec<Value>>::new();
    for record in raw {
        if let Some(id) = record["causal"]["group_id"].as_str() {
            facts.entry(id.into()).or_default().push(record);
        }
    }
    assert_eq!(facts.len(), 14);
    assert!(!facts.contains_key(&expired_parent));
    for (id, records) in &facts {
        assert!(records.iter().any(|r| r["ts"] == today));
        assert!(records.iter().any(|r| r["ts"] == today - 1.0));
        assert_eq!(
            paginate(
                &mut read,
                json!({"group_id":id, "component":COMPONENT}),
                false,
                1
            ),
            *records
        );
    }
    assert_eq!(read(json!({"group_id":expired_parent}))["total"], 0);

    let roots = paginate(
        &mut read,
        json!({"parent_group_id":null,"component":COMPONENT}),
        true,
        1,
    );
    assert_eq!(roots.len(), 4);
    assert_eq!(
        roots.iter().filter(|g| g["parent_missing"] == true).count(),
        2
    );
    assert_eq!(
        roots
            .iter()
            .filter(|g| g["parent_group_id"].is_null())
            .count(),
        2
    );
    let orphan_children = paginate(
        &mut read,
        json!({"parent_group_id":expired_parent,"component":COMPONENT}),
        true,
        1,
    );
    assert_eq!(
        orphan_children,
        roots
            .iter()
            .filter(|g| g["parent_missing"] == true)
            .cloned()
            .collect::<Vec<_>>()
    );
    assert_level(&roots, &facts, None);
    for (id, records) in &facts {
        let children = paginate(
            &mut read,
            json!({"parent_group_id":id,"component":COMPONENT}),
            true,
            1,
        );
        assert_level(&children, &facts, Some(id));
        let producer = records[0]["source_domain"].as_str().unwrap();
        match producer {
            "group_root" => assert_eq!(children.len(), 2),
            "group_branch" => {
                assert_eq!(children.len(), 2);
                assert_eq!(records[0]["causal"]["source_route"], "group_silent.emit");
                assert_eq!(records[0]["state"], "failed");
                assert_eq!(records[0]["frac"], 0.75);
            }
            "group_leaf" => assert!(children.is_empty()),
            other => panic!("unexpected producer {other}"),
        }
    }

    // Filtering never promotes a child whose parent exists outside the filter.
    let matching: BTreeMap<_, _> = facts
        .iter()
        .filter_map(|(id, rows)| {
            let rows: Vec<_> = rows
                .iter()
                .filter(|r| r["level"] == "WARN")
                .cloned()
                .collect();
            (!rows.is_empty()).then(|| (id.clone(), rows))
        })
        .collect();
    let filtered = paginate(
        &mut read,
        json!({"parent_group_id":null,"component":COMPONENT,"level":"warning","since_ts":today}),
        true,
        2,
    );
    assert_level(&filtered, &matching, None);
    let branch_without_matching_parent = roots
        .iter()
        .find(|g| g["parent_group_id"].is_null())
        .unwrap();
    let filtered_children = paginate(
        &mut read,
        json!({"parent_group_id":branch_without_matching_parent["group_id"],
            "component":COMPONENT, "source_domain":"group_branch", "until_ts": today-1.0}),
        true,
        1,
    );
    assert_eq!(filtered_children.len(), 1);
    assert_eq!(filtered_children[0]["parent_missing"], false);
    assert_eq!(filtered_children[0]["log_count"], 1);
    assert_eq!(filtered_children[0]["child_group_count"], 0);
    eprintln!(
        "four native domains, {} groups, {} retained records, {} public queries in {:.3}s",
        facts.len(),
        all.len(),
        query_calls,
        elapsed.as_secs_f64()
    );
}

fn query(client: &DomainPipeClient, params: Value) -> Value {
    let receipt = super::call(client, "group_root.read", params);
    assert_eq!(receipt.status, ContractStatus::Completed, "{receipt:?}");
    receipt.data.unwrap()
}

fn paginate(
    read: &mut impl FnMut(Value) -> Value,
    mut params: Value,
    groups: bool,
    limit: usize,
) -> Vec<Value> {
    let (field, next, cursor, key) = if groups {
        (
            "groups",
            "next_before_group_id",
            "before_group_id",
            "group_id",
        )
    } else {
        ("logs", "next_before_id", "before_id", "id")
    };
    params["limit"] = json!(limit);
    let mut result: Vec<Value> = Vec::new();
    loop {
        let page = read(params.clone());
        let rows = page[field].as_array().unwrap();
        assert_eq!(page["total"], rows.len());
        for row in rows {
            if let Some(previous) = result.last() {
                let advances = if groups {
                    previous[key].as_str().unwrap() > row[key].as_str().unwrap()
                } else {
                    previous[key].as_i64().unwrap() > row[key].as_i64().unwrap()
                };
                assert!(advances, "cursor failed to advance: {page}");
            }
            result.push(row.clone());
        }
        if page["has_more"] == false {
            assert!(page[next].is_null(), "{page}");
            return result;
        }
        assert!(!rows.is_empty(), "nonterminal empty page: {page}");
        assert_eq!(page[next], rows.last().unwrap()[key], "{page}");
        params[cursor] = page[next].clone();
    }
}

fn assert_level(groups: &[Value], facts: &BTreeMap<String, Vec<Value>>, parent: Option<&str>) {
    let expected = facts
        .iter()
        .filter(|(_, records)| {
            let actual = records[0]["causal"]["parent_group_id"].as_str();
            match parent {
                Some(parent) => actual == Some(parent),
                None => actual.is_none_or(|id| !facts.contains_key(id)),
            }
        })
        .rev()
        .collect::<Vec<_>>();
    assert_eq!(groups.len(), expected.len());
    for (group, (id, records)) in groups.iter().zip(expected) {
        let summary = &records[0];
        let parent = &summary["causal"]["parent_group_id"];
        let children = facts
            .values()
            .filter(|rows| rows[0]["causal"]["parent_group_id"] == *id)
            .count();
        assert_eq!(group["group_id"], *id);
        assert_eq!(group["parent_group_id"], *parent);
        assert_eq!(
            group["parent_missing"],
            parent.as_str().is_some_and(|p| !facts.contains_key(p))
        );
        assert_eq!(group["summary"], *summary);
        assert_eq!(group["log_count"], records.len());
        assert_eq!(group["child_group_count"], children);
    }
}
