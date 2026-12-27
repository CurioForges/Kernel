use atelier_kernel::{AtelierKernel, ContractStatus, DomainProcessSpec};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires all three native SDK runtimes and the built Rust example"]
fn all_sdk_handlers_emit_verified_periods_and_direct_edges() {
    let sdk = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("sdk");
    let rust = sdk
        .join("rust/target/debug/examples")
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
    with d.period("nested"):
        d.logger.info("python causal period")
        child = await d.request(msg.data["target"], "Echo", {}, {})
        return {"child":child["message_id"]}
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
}
