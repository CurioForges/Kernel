use super::*;

fn cli(dir: &Path, flags: &[&str]) -> (bool, Value) {
    let mut args = flags.to_vec();
    args.extend(["--db", "kernel.db"]);
    super::cli(dir, &args)
}

const SCRIPT: &str = r#"
import asyncio
import pathlib
import sys
from atelier_sdk import AtelierDomain, DomainExecutionFailed, DomainRequestError

name = sys.argv[1]
domain = AtelierDomain(name)
contract = dict(purpose="Exercise association recovery", version=1, messages=[
    dict(message_type="StorageRecovery", params_schema={"const":{}}, data_schema=True,
         result_schema=True, example=dict(params={}, data={}, result={}))
])

@domain.handler("storage", contract)
async def storage(msg):
    req = msg.data
    if req["op"] == "insert":
        return await domain.storage_insert("row", "test", {"value": 1}, initialize_associations=True)
    if req["op"] == "query":
        return await domain.storage_association_query("group")
    if req["op"] == "read":
        return await domain.storage_query(domain=req["domain"], record_id="row")
    if req["op"] == "hold-before":
        pathlib.Path("ready-before").touch()
        while not pathlib.Path("go").exists():
            await asyncio.sleep(0.01)
        pathlib.Path("submitting").touch()
    try:
        result = await domain.storage_update("row", {"value":req["value"]}, expected_revision={"group":req["revision"]})
    except DomainRequestError as error:
        raise DomainExecutionFailed(error.data)
    if req["op"] == "hold-after":
        pathlib.Path("committed").touch()
        await asyncio.Event().wait()
    return result

async def ready():
    pathlib.Path(name + ".ready").touch()
    while name == "replica" and pathlib.Path("delay-replica").exists():
        await asyncio.sleep(0.01)

members = [{"domain": member, "record_id": "row", "path": "/value"} for member in ("origin", "replica")]
asyncio.run(domain.run_async(on_start=ready, storage_associations=[{"group_id":"group", "members":members}]))
"#;

fn command() -> Command {
    let command = Command::new(BIN);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut command = command;
        command.creation_flags(0x0800_0000);
        command
    };
    command
}

fn start(dir: &Path, pipe: Option<&str>) -> Child {
    for domain in ["origin", "replica"] {
        let _ = fs::remove_file(dir.join(format!("{domain}.ready")));
    }
    let mut host = command();
    if let Some(pipe) = pipe { host.args(["--control-pipe", pipe]); }
    host.args(["--db", "kernel.db", "--root", "data"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(fs::File::create(dir.join("kernel.log")).unwrap())
        .stderr(fs::File::create(dir.join("kernel.err")).unwrap())
        .spawn()
        .unwrap()
}

fn wait_start_hooks(host: &mut Host) {
    for name in ["origin.ready", "replica.ready"] {
        wait_file(&host.dir, &mut host.child, name);
    }
}

fn wait_published(host: &mut Host, expected: &[&str]) -> Vec<Value> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let (ok, reply) = cli(
            &host.dir,
            &[
                "call",
                "kernel.registry",
                r#"{"message_type":"QueryHandlers","params":{"scope":"business","view":"directory"}}"#,
                "--envelope",
            ],
        );
        assert!(ok, "{reply}");
        let routes = reply["data"]["routes"].as_array().unwrap();
        if expected.iter().all(|target| routes.contains(&json!(target))) {
            return routes.clone();
        }
        assert!(
            host.child.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "waiting for publication of {expected:?}: {reply}\n{}\n{}",
            fs::read_to_string(host.dir.join("kernel.log")).unwrap_or_default(),
            fs::read_to_string(host.dir.join("kernel.err")).unwrap_or_default(),
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_file(dir: &Path, host: &mut Child, file: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while !dir.join(file).exists() {
        assert!(
            host.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "{file} missing\n{}\n{}",
            fs::read_to_string(dir.join("kernel.log")).unwrap_or_default(),
            fs::read_to_string(dir.join("kernel.err")).unwrap_or_default(),
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn body(data: Value) -> String {
    json!({"message_type":"StorageRecovery", "data":data}).to_string()
}

fn request(dir: &Path, domain: &str, data: Value) -> Value {
    let (ok, result) = cli(
        dir,
        &[
            "call",
            &format!("{domain}.storage"),
            &body(data),
            "--envelope",
        ],
    );
    assert!(ok, "{result}");
    result["data"].clone()
}

fn hold(dir: &Path, data: Value) -> Child {
    command()
        .current_dir(dir)
        .args(["call", "origin.storage", &body(data), "--envelope", "--db", "kernel.db"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn kill_process(child: &mut Child) {
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
    }
    child.wait().unwrap();
}

#[test]
fn boot_associations_recover_across_native_process_exit() {
    let dir = std::env::temp_dir().join(format!("atelier-assoc-recovery-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("recovery.py"), SCRIPT).unwrap();
    let domains: Vec<_> = ["origin", "replica"]
        .into_iter()
        .map(|name| {
            json!({
                "domain_id":name, "command":if cfg!(windows) {"python"} else {"python3"},
                "args":["-u", "recovery.py", name],
                "env":{"PYTHONPATH":Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/python")},
                "auto_restart":false
            })
        })
        .collect();
    let catalog = command()
        .args(["handlers", "--builtin", "--target", "kernel.storage"])
        .output()
        .unwrap();
    let discovery = String::from_utf8(catalog.stdout).unwrap();
    assert!(catalog.status.success());
    assert!(discovery.contains("StorageAssociationQuery"));

    let db = rusqlite::Connection::open(dir.join("kernel.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE store_origin (record_id TEXT PRIMARY KEY, message_id TEXT NOT NULL,
            category TEXT NOT NULL, message_type TEXT NOT NULL, params TEXT NOT NULL,
            data TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);",
    )
    .unwrap();
    let pipe = format!("assoc-recovery-{}", uuid::Uuid::new_v4().simple());
    let mut host = Host {
        child: start(&dir, Some(&pipe)),
        dir,
    };
    let mut control = super::super::control_detach::ControlClient::for_host(&pipe);
    for spec in domains {
        assert_eq!(control.call("attach", json!({"spec":spec}))["ok"], true);
    }
    drop(control);
    wait_start_hooks(&mut host);
    wait_published(&mut host, &["origin.storage", "replica.storage"]);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let (ok, reply) = cli(
            &host.dir,
            &[
                "call",
                "origin.storage",
                &body(json!({"op":"query"})),
                "--envelope",
            ],
        );
        if ok
            && reply["data"]["members"]
                .as_array()
                .is_some_and(|members| members.iter().all(|member| member["authorized"] == true))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "startup declarations pending: {reply}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    for domain in ["origin", "replica"] {
        assert_eq!(
            request(&host.dir, domain, json!({"op":"insert"}))["inserted"],
            true
        );
    }
    let group = request(&host.dir, "origin", json!({"op":"query"}));
    assert_eq!(group["state"], "active");
    let legacy_open = db.execute(
        "UPDATE objects SET updated_at=created_at WHERE updated_at=0",
        [],
    );
    assert!(
        legacy_open
            .unwrap_err()
            .to_string()
            .contains("atelier_association_writer")
    );
    let mut before = hold(
        &host.dir,
        json!({"op":"hold-before","value":2,"revision":group["revision"]}),
    );
    wait_file(&host.dir, &mut host.child, "ready-before");
    db.execute_batch("BEGIN IMMEDIATE;").unwrap();
    fs::write(host.dir.join("go"), "").unwrap();
    wait_file(&host.dir, &mut host.child, "submitting");
    kill_process(&mut host.child);
    kill_process(&mut before);
    db.execute_batch("ROLLBACK;").unwrap();
    fs::write(host.dir.join("delay-replica"), "").unwrap();
    host.child = start(&host.dir, None);
    // The replica has entered on_start, but the gate still holds back its Ready.
    wait_start_hooks(&mut host);
    let routes = wait_published(&mut host, &["origin.storage"]);
    assert!(!routes.contains(&json!("replica.storage")), "{routes:?}");
    let suspended = request(&host.dir, "origin", json!({"op":"query"}));
    assert_ne!(suspended["state"], "active");
    assert!(
        suspended["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["domain"] == "replica" && m["authorized"] == false)
    );
    for domain in ["origin", "replica"] {
        assert_eq!(
            request(&host.dir, "origin", json!({"op":"read","domain":domain}))["items"][0]["data"]
                ["value"],
            1
        );
        let (ok, _) = cli(
            &host.dir,
            &[
                "call",
                &format!("{domain}.storage"),
                &body(json!({
                    "op":"update","value":9,"revision":suspended["revision"],
                })),
                "--envelope",
            ],
        );
        assert!(!ok);
    }
    fs::remove_file(host.dir.join("delay-replica")).unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let active = loop {
        let group = request(&host.dir, "origin", json!({"op":"query"}));
        if group["state"] == "active" {
            break group;
        }
        assert!(Instant::now() < deadline, "replica did not re-declare");
    };
    assert_ne!(active["revision"], group["revision"]);
    let mut after = hold(
        &host.dir,
        json!({"op":"hold-after","value":3,"revision":active["revision"]}),
    );
    wait_file(&host.dir, &mut host.child, "committed");
    kill_process(&mut host.child);
    kill_process(&mut after);
    host.child = start(&host.dir, None);
    wait_start_hooks(&mut host);
    wait_published(&mut host, &["origin.storage", "replica.storage"]);
    let deadline = Instant::now() + TIMEOUT;
    let latest = loop {
        let group = request(&host.dir, "replica", json!({"op":"query"}));
        if group["state"] == "active" {
            break group;
        }
        assert!(
            Instant::now() < deadline,
            "startup declarations were not rebuilt"
        );
    };
    assert_ne!(latest["revision"], group["revision"]);
    for domain in ["origin", "replica"] {
        assert_eq!(
            request(&host.dir, "origin", json!({"op":"read","domain":domain}))["items"][0]["data"]
                ["value"],
            3
        );
    }
    let (ok, response) = cli(
        &host.dir,
        &[
            "call",
            "origin.storage",
            &body(json!({
                "op":"update","value":4,"revision":group["revision"],
            })),
            "--envelope",
        ],
    );
    assert!(!ok);
    assert!(
        response["data"]
            .to_string()
            .contains("association_revision_conflict"),
        "{response}"
    );
    kill_process(&mut host.child);
    db.execute_batch("ALTER TABLE storage_associations RENAME COLUMN state TO drifted;")
        .unwrap();
    for flags in [&["--check"][..], &[][..]] {
        let output = command()
            .current_dir(&host.dir)
            .args(flags)
            .args(["--db", "kernel.db", "--root", "data"])
            .output()
            .unwrap();
        let report = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(!output.status.success(), "{report}");
        assert!(
            (report.contains("schema drift") || report.contains("SchemaDrift"))
                && report.contains("storage_associations"),
            "{report}"
        );
    }
    drop(db);
}
