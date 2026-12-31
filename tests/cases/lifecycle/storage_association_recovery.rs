use super::*;
use atelier_kernel::AtelierKernel;

fn cli(dir: &Path, flags: &[&str]) -> (bool, Value) {
    let mut args = flags.to_vec();
    args.extend(["--db", "kernel.db"]);
    super::cli(dir, &args)
}

const SCRIPT: &str = r#"
import asyncio
import json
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
        return await domain.storage_insert("row", "test", {"value": 1})
    if req["op"] == "query":
        return await domain.storage_association_query("group")
    if req["op"] == "discover":
        return await domain.storage_association_query()
    if req["op"] == "read":
        return await domain.storage_query(domain=req["domain"], record_id="row")
    if req["op"] == "hold-before":
        pathlib.Path(__file__).with_name("ready-before").touch()
        while not pathlib.Path(__file__).with_name("go").exists():
            await asyncio.sleep(0.01)
        pathlib.Path(__file__).with_name("submitting").touch()
    try:
        result = await domain.storage_update("row", {"value":req["value"]}, expected_revision={"group":req["revision"]})
    except DomainRequestError as error:
        raise DomainExecutionFailed(error.data)
    if req["op"] == "hold-after":
        pathlib.Path(__file__).with_name("committed").touch()
        await asyncio.Event().wait()
    return result

def bound(result):
    binding = pathlib.Path(__file__).with_name(name + ".binding")
    pending = binding.with_suffix(".binding.tmp")
    pending.write_text(json.dumps(result))
    pending.replace(binding)

domain.on_ready_result(bound)

async def ready():
    if name == "observer":
        return
    if not (await domain.storage_query(record_id="row"))["items"]:
        await domain.storage_insert("row", "test", {"value": 1})
    pathlib.Path(__file__).with_name(name + ".ready").touch()
    while name == "replica" and pathlib.Path(__file__).with_name("delay-replica").exists():
        await asyncio.sleep(0.01)

bindings = [] if name == "observer" else [{"group_id":"group","record_id":"row","path":"/value"}]
asyncio.run(domain.run_async(on_start=ready, storage_associations=bindings))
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
        let _ = fs::remove_file(dir.join(format!("{domain}.binding")));
    }
    let mut host = command();
    if let Some(pipe) = pipe {
        host.args(["--control-pipe", pipe]);
    }
    host.args(["--db", "kernel.db", "--root", "data"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(fs::File::create(dir.join("kernel.log")).unwrap())
        .stderr(fs::File::create(dir.join("kernel.err")).unwrap())
        .spawn()
        .unwrap()
}

fn wait_empty_host(host: &mut Host) {
    let mut watch = ProgressWatch::new(host.log_paths());
    loop {
        let log = fs::read_to_string(host.dir.join("kernel.log")).unwrap_or_default();
        if log.contains("Microkernel runtime active (0 domain(s) supervised)") {
            watch.completed("empty host ready");
            return;
        }
        watch.observe(Some(&mut host.child), "empty host not ready", "empty host ready");
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_start_hooks(host: &mut Host) {
    for name in ["origin.ready", "replica.ready"] {
        wait_file(&host.dir, &mut host.child, name);
    }
}

fn wait_published(host: &mut Host, expected: &[&str]) -> Vec<Value> {
    let mut watch = ProgressWatch::new(host.log_paths());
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
        if expected
            .iter()
            .all(|target| routes.contains(&json!(target)))
        {
            watch.completed(&format!("publication of {expected:?}"));
            return routes.clone();
        }
        watch.observe(
            Some(&mut host.child),
            json!(routes).to_string(),
            &format!("publication of {expected:?}")
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_file(dir: &Path, host: &mut Child, file: &str) {
    let mut watch = ProgressWatch::new(vec![dir.join("kernel.log"), dir.join("kernel.err")]);
    while !dir.join(file).exists() {
        watch.observe(Some(&mut *host), "marker absent", file);
        thread::sleep(Duration::from_millis(20));
    }
    watch.completed(file);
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
        .args([
            "call",
            "origin.storage",
            &body(data),
            "--envelope",
            "--db",
            "kernel.db",
        ])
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
    let domains = ["observer", "origin", "replica"].map(|name| {
        json!({
            "domain_id":name, "command":if cfg!(windows) {"python"} else {"python3"},
            "args":["-u", dir.join("recovery.py"), name],
            "env":{"PYTHONPATH":Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ffi/python")},
            "auto_restart":false
        })
    });
    let catalog = command()
        .args(["handlers", "--builtin", "--target", "kernel.storage"])
        .output()
        .unwrap();
    let discovery = String::from_utf8(catalog.stdout).unwrap();
    assert!(catalog.status.success());
    assert!(discovery.contains("StorageAssociationQuery"));

    let host_path = dir.join("kernel.db");
    let db = rusqlite::Connection::open(&host_path).unwrap();
    let business = crate::receipt_fixture::business_path(&host_path);
    db.execute("ATTACH DATABASE ?1 AS business_fixture", [business.to_str().unwrap()]).unwrap();
    db.execute_batch(
        "CREATE TABLE business_fixture.store_origin (record_id TEXT PRIMARY KEY, message_id TEXT NOT NULL,
            category TEXT NOT NULL, message_type TEXT NOT NULL, params TEXT NOT NULL,
            data TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);",
    )
    .unwrap();
    let pipe = format!("assoc-recovery-{}", uuid::Uuid::new_v4().simple());
    let mut host = Host {
        child: start(&dir, Some(&pipe)),
        dir,
    };
    let logs = host.log_paths();
    let mut control = ControlClient::for_child(&pipe, &mut host.child, logs);
    assert_eq!(control.call("attach", json!({"spec":domains[0]}))["ok"], true);
    wait_published(&mut host, &["observer.storage"]);
    assert_eq!(request(&host.dir, "observer", json!({"op":"discover"})), json!({"groups":[]}));
    for spec in &domains[1..] {
        assert_eq!(control.call("attach", json!({"spec":spec}))["ok"], true);
    }
    drop(control);
    wait_start_hooks(&mut host);
    wait_published(&mut host, &["origin.storage", "replica.storage"]);
    for domain in ["origin", "replica"] {
        wait_file(&host.dir, &mut host.child, &format!("{domain}.binding"));
        let result: Value =
            serde_json::from_slice(&fs::read(host.dir.join(format!("{domain}.binding"))).unwrap())
                .unwrap();
        assert_eq!(result["association_status"], "applied", "{result}");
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
    let business_db = rusqlite::Connection::open(&business).unwrap();
    business_db.execute_batch("BEGIN IMMEDIATE;").unwrap();
    fs::write(host.dir.join("go"), "").unwrap();
    wait_file(&host.dir, &mut host.child, "submitting");
    kill_process(&mut host.child);
    kill_process(&mut before);
    business_db.execute_batch("ROLLBACK;").unwrap();
    fs::write(host.dir.join("delay-replica"), "").unwrap();
    host.child = start(&host.dir, None);
    // The replica has entered on_start, but the gate still holds back its Ready.
    wait_start_hooks(&mut host);
    let routes = wait_published(&mut host, &["origin.storage", "observer.storage"]);
    assert!(!routes.contains(&json!("replica.storage")), "{routes:?}");
    wait_file(&host.dir, &mut host.child, "origin.binding");
    let partial = request(&host.dir, "origin", json!({"op":"query"}));
    assert_eq!(partial["state"], "active");
    assert_eq!(
        request(&host.dir, "observer", json!({"op":"discover"})),
        json!({"groups":[partial]})
    );
    assert!(
        partial["members"]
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
    }
    assert_eq!(
        request(
            &host.dir,
            "origin",
            json!({
                "op":"update","value":9,"revision":partial["revision"],
            })
        )["updated_count"],
        1
    );
    assert_eq!(
        request(&host.dir, "origin", json!({"op":"read","domain":"replica"}))["items"][0]["data"]["value"],
        9
    );
    fs::remove_file(host.dir.join("delay-replica")).unwrap();
    wait_file(&host.dir, &mut host.child, "replica.binding");
    let mut watch = ProgressWatch::new(host.log_paths());
    let active = loop {
        let group = request(&host.dir, "origin", json!({"op":"query"}));
        if group["state"] == "active" {
            watch.completed("replica re-declared");
            break group;
        }
        watch.observe(Some(&mut host.child), json!([group["state"], group["revision"]]).to_string(), "replica re-declaration");
        thread::sleep(Duration::from_millis(20));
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
    wait_file(&host.dir, &mut host.child, "replica.binding");
    let mut watch = ProgressWatch::new(host.log_paths());
    let latest = loop {
        let group = request(&host.dir, "replica", json!({"op":"query"}));
        if group["state"] == "active" {
            watch.completed("startup declarations rebuilt");
            break group;
        }
        watch.observe(Some(&mut host.child), json!([group["state"], group["revision"]]).to_string(), "startup declarations rebuilt");
        thread::sleep(Duration::from_millis(20));
    };
    assert_ne!(latest["revision"], group["revision"]);
    assert_eq!(
        request(&host.dir, "observer", json!({"op":"discover"})),
        json!({"groups":[latest]})
    );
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

#[test]
fn incompatible_association_schema_rejects_before_recovery_or_ddl() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kernel.db");
    drop(AtelierKernel::open_with_db_and_root(&path, dir.path()).unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    let business = crate::receipt_fixture::business_path(&path);
    db.execute("ATTACH DATABASE ?1 AS business_fixture", [business.to_str().unwrap()]).unwrap();
    crate::receipt_fixture::attach_audit(&db, &path);
    db.execute_batch(
        "INSERT INTO messages VALUES ('live','logical',7,'origin','replica.echo','Echo','durable','sent',NULL,11,12);
         INSERT INTO audit(message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at,settled_at)
           VALUES ('historical','history',1,'origin','replica.echo','Echo','durable','completed','{}',9,unixepoch()*1000);
         DROP INDEX idx_messages_logical;
         ALTER TABLE storage_associations RENAME COLUMN authority_json TO legacy_value;"
    ).unwrap();
    let message = json!({
        "frame_type":"deliver","message_id":"live","logical_id":"logical","source_domain":"origin",
        "target":"replica.echo","targets":["replica.echo"],"message_type":"Echo",
        "delivery":"durable","params":{},"data":{},"timestamp":11
    });
    db.execute(
        "INSERT INTO kernel_outbox(channel,delivery_id,priority,seq,frame)
        VALUES ('replica-channel','live',1,7,?1)",
        [message.to_string()],
    )
    .unwrap();

    let snapshot = || -> Vec<String> {
        [
            "SELECT json_group_array(json_array(type,name,sql)) FROM (SELECT * FROM sqlite_schema UNION ALL SELECT * FROM business_fixture.sqlite_schema ORDER BY name)",
            "SELECT json_group_array(json_array(message_id,updated_at,status)) FROM (SELECT * FROM messages ORDER BY message_id)",
            "SELECT json_group_array(json_array(id,message_id,created_at,status,data)) FROM (SELECT * FROM audit ORDER BY id)",
            "SELECT json_group_array(json_array(id,channel,delivery_id,priority,seq,frame)) FROM (SELECT * FROM kernel_outbox ORDER BY id)",
        ].into_iter().map(|sql| db.query_row(sql, [], |row| row.get(0)).unwrap()).collect()
    };

    let before = snapshot();
    let refused = command()
        .current_dir(dir.path())
        .args(["--db", "kernel.db", "--root", "data"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("storage_associations"));
    assert_eq!(
        snapshot(),
        before,
        "a refused startup changed schema or persisted work"
    );

    db.execute_batch(
        "ALTER TABLE storage_associations RENAME COLUMN legacy_value TO authority_json;",
    )
    .unwrap();
    drop(AtelierKernel::open_with_db_and_root(&path, dir.path()).unwrap());
    assert_eq!(
        db.query_row("SELECT count(*) FROM messages", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM kernel_outbox", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT status FROM audit WHERE message_id='live'",
            [],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        "execution_failed"
    );
    assert!(
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='idx_messages_logical')",
            [],
            |row| row.get::<_, bool>(0)
        )
        .unwrap()
    );
}

#[test]
fn five_completed_empty_host_cycles_destroy_only_association_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kernel.db");
    let kernel = AtelierKernel::open_with_db_and_root(&path, dir.path()).unwrap();
    kernel.storage().ensure_domain_table("origin").unwrap();
    drop(kernel);
    let db = rusqlite::Connection::open(crate::receipt_fixture::business_path(&path)).unwrap();
    db.execute_batch(
        r#"INSERT INTO store_origin VALUES ('row','seed','fixture','Insert','{}','{"value":7}',1,1);
         INSERT INTO storage_associations VALUES ('group','active','revision','7',0,0);
         INSERT INTO storage_association_members VALUES ('group','origin','row','/value');"#,
    )
    .unwrap();
    let count = || {
        db.query_row(
            "SELECT empty_restart_count FROM storage_associations WHERE group_id='group'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    let mut host = Host {
        child: start(dir.path(), None),
        dir: dir.path().to_owned(),
    };
    wait_empty_host(&mut host);
    assert_eq!(count().unwrap(), 0);
    kill_process(&mut host.child);

    for expected in 1..=4 {
        host.child = start(&host.dir, None);
        wait_empty_host(&mut host);
        assert_eq!(count().unwrap(), expected);
        kill_process(&mut host.child);
    }

    db.execute_batch(
        "CREATE TRIGGER reject_expiry BEFORE DELETE ON storage_associations
         BEGIN SELECT RAISE(ABORT, 'cycle fixture'); END;",
    )
    .unwrap();
    let rejected = command()
        .current_dir(&host.dir)
        .args(["--db", "kernel.db", "--root", "data"])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert_eq!(count().unwrap(), 4);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM storage_association_members",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    db.execute_batch("DROP TRIGGER reject_expiry;").unwrap();

    host.child = start(&host.dir, None);
    wait_empty_host(&mut host);
    assert!(matches!(count(), Err(rusqlite::Error::QueryReturnedNoRows)));
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM storage_association_members",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT json_extract(data,'$.value') FROM store_origin WHERE record_id='row'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        7
    );
}
