use atelier_kernel::{AtelierKernel, ContractStatus, DomainProcessSpec};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires all three native SDK runtimes and the built Rust example"]
fn all_sdk_handlers_emit_verified_periods_and_direct_edges() {
    let sdk = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ffi");
    let rust = sdk
        .join("../../target/debug/examples")
        .join(if cfg!(windows) {
            "domain.exe"
        } else {
            "domain"
        });
    let dir = tempfile::tempdir().unwrap();
    let host = AtelierKernel::open_with_db(&dir.path().join("kernel.db")).unwrap();
    host.logger().set_console_enabled(false);
    let python = r#"
import asyncio
from atelier_sdk import AtelierDomain
d = AtelierDomain("causal_python")
def contract(kind):
    return dict(purpose="Verify causal scope", version=1, messages=[dict(
        message_type=kind, params_schema={"type":"object"}, data_schema=True, result_schema=True,
        example=dict(params={}, data={}, result={}))])
@d.handler("echo", contract("Echo"))
async def echo(msg):
    return msg.data
@d.handler("causal", contract("IntegrationTest"))
async def causal(msg):
    async with d.period("nested"):
        d.logger.info("python causal period")
        child = await d.request(msg.data["target"], "Echo", {}, {})
        return {"child":child["message_id"]}
saved = None
@d.handler("causal_boundaries", contract("IntegrationTest"))
async def causal_boundaries(msg):
    global saved
    op = msg.data["op"]
    if op == "save":
        saved = d.capture_context()
        return {}
    if op == "late":
        async with saved:
            try:
                async with d.period("expired"):
                    raise AssertionError("expired period started")
            except RuntimeError:
                pass
            receipt = await d.request(msg.data["target"], "Echo", {}, {})
            return {"child":receipt["message_id"]}
    if op == "fail":
        async with d.period("failure"):
            raise ValueError("intentional_scope_failure")
    if op == "cancel":
        entered = asyncio.Event()
        async def pending_period():
            async with d.period("cancelled"):
                entered.set()
                await asyncio.Event().wait()
        task = asyncio.create_task(pending_period())
        await entered.wait()
        task.cancel()
        try:
            await task
        except asyncio.CancelledError:
            return {}
    if op == "concurrent":
        async def child(context, branch):
            async with context, d.period("same"):
                try:
                    async with d.period("illegal_nested"):
                        raise AssertionError("nested period started")
                except RuntimeError:
                    pass
                receipt = await d.request(msg.data["target"], "Echo", {}, {
                    "tag":msg.data["tag"], "branch":branch,
                })
                return receipt["message_id"]
        tasks = [asyncio.create_task(child(d.capture_context(), branch)) for branch in range(2)]
        return {"children":await asyncio.gather(*tasks)}
    raise ValueError("invalid fixture operation")
asyncio.run(d.run_async())
"#;
    let node = r#"
const {AtelierDomain} = require(process.env.ATELIER_CAUSAL_SDK);
const d = new AtelierDomain("causal_node");
const contract = kind => ({purpose:"Verify causal scope",version:1,messages:[{
 message_type:kind,params_schema:{type:"object"},data_schema:true,result_schema:true,
 example:{params:{},data:{},result:{}}
}]});
d.handler("echo", msg => msg.data, contract("Echo"));
d.handler("causal", msg => d.period("nested", async () => {
 d.logger.info("node causal period");
 const child = await d.request(msg.data.target, "Echo", {}, {});
 return {child:child.message_id};
}), contract("IntegrationTest"));
let saved;
d.handler("causal_boundaries", async msg => {
 const {op,target,tag} = msg.data;
 if (op === "save") {
   saved = d.captureContext();
   return {};
 }
 if (op === "late") return saved(async () => {
   let rejected = false;
   try { await d.period("expired", () => {}); } catch { rejected = true; }
   if (!rejected) throw new Error("expired period started");
   const receipt = await d.request(target,"Echo",{},{});
   return {child:receipt.message_id};
 });
 if (op === "fail") return d.period("failure", () => { throw new Error("intentional_scope_failure"); });
 if (op === "cancel") {
   const controller = new AbortController();
   let started;
   const entering = new Promise(resolve => { started = resolve; });
   const work = d.period("cancelled", () => new Promise((resolve,reject) => {
     controller.signal.addEventListener("abort", () => reject(controller.signal.reason), {once:true});
     started();
   }));
   await entering;
   controller.abort();
   try { await work; } catch (error) {
     if (error === controller.signal.reason) return {};
     throw error;
   }
 }
 if (op === "concurrent") return {children:await Promise.all([0,1].map(branch => {
   const inherit = d.captureContext();
   return new Promise((resolve,reject) => setImmediate(() => {
     inherit(() => d.period("same", async () => {
       let rejected = false;
       try { await d.period("illegal_nested", () => {}); } catch { rejected = true; }
       if (!rejected) throw new Error("nested period started");
       const receipt = await d.request(target,"Echo",{},{tag,branch});
       return receipt.message_id;
     })).then(resolve,reject);
   }));
 }))};
 throw new Error("invalid fixture operation");
}, contract("IntegrationTest"));
d.run();
"#;
    let py_file = dir.path().join("fixture.py");
    std::fs::write(&py_file, python).unwrap();
    let mut py = DomainProcessSpec::new(
        "causal_python",
        if cfg!(windows) { "python" } else { "python3" },
        vec![py_file.to_string_lossy().into_owned()],
    );
    py.env.insert(
        "PYTHONPATH".into(),
        sdk.join("python").to_string_lossy().into_owned(),
    );
    let mut js = DomainProcessSpec::new("causal_node", "node", vec!["-e".into(), node.into()]);
    js.env.insert(
        "ATELIER_CAUSAL_SDK".into(),
        sdk.join("nodejs").to_string_lossy().into_owned(),
    );
    for mut spec in [
        py,
        js,
        DomainProcessSpec::new("rust_sdk_test", rust.to_string_lossy(), vec![]),
    ] {
        spec.auto_restart = false;
        host.spawn_process_domain(spec).unwrap();
    }
    let routes = [
        "causal_python.causal",
        "causal_node.causal",
        "rust_sdk_test.causal",
    ];
    let deadline = Instant::now() + Duration::from_secs(15);
    while !routes.iter().all(|name| {
        host.router()
            .active_routes()
            .iter()
            .any(|route| route == name)
    }) {
        assert!(
            Instant::now() < deadline,
            "SDK routes: {:?}",
            host.router().active_routes()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let client = host.attach_domain("causal_verifier");
    let query = |params| {
        client.send(vec!["kernel.logger".into()], "QueryLogs", params, json!({}));
        let receipt = super::terminal(&client);
        assert_eq!(receipt.status, ContractStatus::Completed, "{receipt:?}");
        receipt.data.unwrap()
    };
    for (route, target) in [
        (routes[0], "causal_node.echo"),
        (routes[1], "rust_sdk_test.echo"),
        (routes[2], "causal_python.echo"),
    ] {
        client.send(
            vec![route.into()],
            "IntegrationTest",
            json!({}),
            json!({"target":target}),
        );
        let result = super::terminal(&client);
        assert_eq!(result.status, ContractStatus::Completed, "{result:?}");
        let parent = result.message_id;
        let child = result.data.unwrap()["child"].as_str().unwrap().to_owned();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let page = query(json!({"message_id":parent}));
            let entries = page["logs"].as_array().unwrap();
            let observations: Vec<_> = entries.iter().map(|entry| &entry["causal"]).collect();
            if observations
                .iter()
                .any(|entry| entry["event"] == "handler_exit")
            {
                for event in [
                    "handler_enter",
                    "period_start",
                    "log",
                    "period_finish",
                    "handler_exit",
                ] {
                    assert!(
                        observations.iter().any(|entry| entry["event"] == event),
                        "{route} {event}: {entries:?}"
                    );
                }
                let child_page = query(json!({"message_id":child}));
                assert!(child_page["logs"].as_array().unwrap().iter().any(|row| {
                    let fact = &row["causal"];
                    fact["source_message_id"] == parent
                        && fact["source_route"] == route
                        && fact["source_period_instance"].as_u64().is_some()
                }));
                break;
            }
            assert!(Instant::now() < deadline, "{route} {entries:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        let children = query(json!({"message_id":parent,"relation":"children","limit":1}));
        assert_eq!(children["nodes"][0]["message_id"], child);
        let ancestor: Value = query(json!({"message_id":child,"relation":"ancestors","limit":1}));
        assert_eq!(ancestor["nodes"][0]["message_id"], parent);
    }
    verify_scope_boundaries(&host, &query);
}

#[path = "../handler_fixture.rs"]
mod fixture;

fn scope_facts(query: &impl Fn(Value) -> Value, id: &str, event: &str) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let page = query(json!({"message_id":id}));
        let facts: Vec<_> = page["logs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|log| log["causal"].clone())
            .collect();
        if facts.iter().any(|fact| fact["event"] == event) {
            return facts;
        }
        assert!(Instant::now() < deadline, "{id} missing {event}: {facts:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn verify_scope_boundaries(host: &AtelierKernel, query: &impl Fn(Value) -> Value) {
    use atelier_kernel::KernelToDomainFrame;
    use std::collections::{HashMap, HashSet};

    let gate = host.attach_domain("causal_gate");
    let registration = gate.register_handlers(&[fixture::handler("hold", &["Echo"])]);
    let registered = super::terminal(&gate);
    assert_eq!(registered.message_id, registration);
    assert_eq!(registered.status, ContractStatus::Completed);
    let left = host.attach_domain("causal_left");
    let right = host.attach_domain("causal_right");
    for (domain, echo) in [
        ("causal_python", "causal_node.echo"),
        ("causal_node", "rust_sdk_test.echo"),
        ("rust_sdk_test", "causal_python.echo"),
    ] {
        let route = format!("{domain}.causal_boundaries");
        let submit = |client: &atelier_kernel::DomainPipeClient, data| {
            client.send_one(vec![route.clone()], "IntegrationTest", json!({}), data)
        };
        let a = submit(
            &left,
            json!({"op":"concurrent","target":"causal_gate.hold","tag":"left"}),
        );
        let b = submit(
            &right,
            json!({"op":"concurrent","target":"causal_gate.hold","tag":"right"}),
        );
        let mut deliveries = Vec::new();
        // Both requests must enter both same-named periods before either can finish.
        for _ in 0..4 {
            let frame = gate.recv_frame_timeout(Duration::from_secs(12)).unwrap();
            let KernelToDomainFrame::Deliver(message) = frame else {
                panic!("{route}: unexpected gate frame {frame:?}");
            };
            assert_eq!(message.source_domain, domain);
            deliveries.push(message);
        }
        let mut routed: HashMap<&str, Vec<&str>> = HashMap::new();
        for message in &deliveries {
            let tag = message.data["tag"].as_str().unwrap();
            routed.entry(tag).or_default().push(&message.message_id);
            gate.report_receipt(
                &message.message_id,
                &message.target,
                ContractStatus::Completed,
                Some(json!({})),
            );
        }
        for (tag, parent, client) in [("left", a, &left), ("right", b, &right)] {
            let terminal = super::terminal(client);
            assert_eq!(terminal.message_id, parent);
            assert_eq!(
                terminal.status,
                ContractStatus::Completed,
                "{route}: {terminal:?}"
            );
            let result = terminal.data.unwrap();
            let children: HashSet<_> = result["children"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap())
                .collect();
            assert_eq!(children, routed[tag].iter().copied().collect());
            let facts = scope_facts(query, &parent, "handler_exit");
            let starts: HashSet<_> = facts
                .iter()
                .filter(|fact| fact["event"] == "period_start")
                .map(|fact| {
                    assert_eq!(fact["period_name"], "same", "{route}: {fact:?}");
                    fact["period_instance"].as_u64().unwrap()
                })
                .collect();
            let finishes: HashSet<_> = facts
                .iter()
                .filter(|fact| fact["event"] == "period_finish")
                .map(|fact| {
                    assert_eq!(fact["scope_status"], "completed", "{route}: {fact:?}");
                    fact["period_instance"].as_u64().unwrap()
                })
                .collect();
            assert_eq!(starts.len(), 2, "{route}: {facts:?}");
            assert_eq!(starts, finishes);
            let child_periods: HashSet<_> = children
                .into_iter()
                .map(|id| {
                    let facts = scope_facts(query, id, "submission");
                    let fact = facts
                        .iter()
                        .find(|fact| fact["event"] == "submission")
                        .unwrap();
                    assert_eq!(fact["source_message_id"], parent, "{route}: {tag} {fact:?}");
                    assert_eq!(fact["source_route"], route);
                    assert_eq!(fact["attribution"], "verified");
                    fact["source_period_instance"].as_u64().unwrap()
                })
                .collect();
            assert_eq!(child_periods, starts);
        }

        for (op, receipt_status, handler_status, period_status) in [
            ("fail", ContractStatus::ExecutionFailed, "failed", "failed"),
            (
                "cancel",
                ContractStatus::Completed,
                "completed",
                "cancelled",
            ),
        ] {
            let parent = submit(&left, json!({"op":op}));
            let terminal = super::terminal(&left);
            assert_eq!(terminal.message_id, parent);
            assert_eq!(terminal.status, receipt_status, "{route}: {terminal:?}");
            let facts = scope_facts(query, &parent, "handler_exit");
            assert!(
                facts.iter().any(|fact| fact["event"] == "handler_exit"
                    && fact["scope_status"] == handler_status),
                "{route}: {facts:?}"
            );
            assert!(
                facts.iter().any(|fact| fact["event"] == "period_finish"
                    && fact["scope_status"] == period_status),
                "{route}: {facts:?}"
            );
        }

        submit(&left, json!({"op":"save"}));
        assert_eq!(super::terminal(&left).status, ContractStatus::Completed);
        let parent = submit(&left, json!({"op":"late","target":echo}));
        let terminal = super::terminal(&left);
        assert_eq!(
            terminal.status,
            ContractStatus::Completed,
            "{route}: {terminal:?}"
        );
        let result = terminal.data.unwrap();
        let late = scope_facts(query, result["child"].as_str().unwrap(), "submission");
        let submitted = late
            .iter()
            .find(|fact| fact["event"] == "submission")
            .unwrap();
        assert_eq!(submitted["attribution"], "unverified");
        assert!(
            submitted["source_message_id"].is_null(),
            "{route}: {late:?}"
        );
        let current = scope_facts(query, &parent, "handler_exit");
        assert!(!current.iter().any(|fact| fact["event"] == "period_start"));
    }
}
