use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_atelier-kernel");

struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "atelier-boot-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(BIN);
        command.current_dir(&self.0);
        command
    }

    fn probe_dirs(&self) -> Vec<PathBuf> {
        crate::preflight_fixture::pending_probe_dirs(&[&self.0, &self.0.join("files")])
    }

    fn assert_no_probe_dirs(&self) {
        let remaining = self.probe_dirs();
        assert!(remaining.is_empty(), "remaining preflight probes: {remaining:?}");
    }

    fn cleanup_rejected_probe_dirs(&self, stderr: &str) {
        // A rejected object root can intentionally be an ordinary file, not
        // a directory. Inspect only directories in this rejected fixture.
        let object_root = self.0.join("files");
        let mut roots: Vec<&Path> = vec![&self.0];
        match fs::metadata(&object_root) {
            Ok(metadata) if metadata.is_dir() => roots.push(&object_root),
            Ok(_) => {},
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(error) => panic!("inspect rejected object root: {error}"),
        }
        let remaining = crate::preflight_fixture::pending_probe_dirs(&roots);
        if !remaining.is_empty() {
            assert!(report(stderr).iter().any(|entry| {
                entry["check_id"] == "E20" && entry["status"] == "unverified"
                    && entry["reason"] == "cleanup_not_confirmed"
            }), "rejected host left scratch without reporting unconfirmed cleanup: {remaining:?}\n{stderr}");
            // Only the already-exited, rejected host's exclusively owned test
            // scratch remains; never delete anything from a running probe.
            for path in remaining { fs::remove_dir_all(path).unwrap(); }
        }
        assert!(crate::preflight_fixture::pending_probe_dirs(&roots).is_empty());
    }

    // Ready is not an E20 cleanup receipt when a documented deadline expires.
    fn wait_probe_cleanup(&self, host: &mut Host) {
        let remaining = self.probe_dirs();
        if !remaining.is_empty() {
            let stderr = fs::read_to_string(self.0.join("stderr")).unwrap();
            assert!(report(&stderr).iter().any(|entry| {
                entry["check_id"] == "E20"
                    && entry["status"] == "unverified"
                    && entry["reason"] == "cleanup_not_confirmed"
            }), "preflight directories remain without pending cleanup: {remaining:?}\n{stderr}");
        }
        crate::preflight_fixture::wait_probe_cleanup(&[&self.0, &self.0.join("files")], || {
            assert!(host.0.try_wait().unwrap().is_none(), "host exited with pending preflight cleanup");
        });
        self.assert_no_probe_dirs();
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn report(stderr: &str) -> Vec<Value> {
    stderr
        .lines()
        .filter_map(|line| line.strip_prefix("[KernelPreflight] "))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn wait_ready(host: &mut Host, stdout: &Path, stderr: &Path, marker: &str) {
    let started = Instant::now();
    let mut last_report = started;
    while !fs::read_to_string(stdout).unwrap_or_default().contains(marker) {
        assert!(
            host.0.try_wait().unwrap().is_none(),
            "host exited before {marker}: {}",
            fs::read_to_string(stderr).unwrap_or_default()
        );
        if last_report.elapsed() >= Duration::from_secs(30) {
            eprintln!("waiting for {marker}; elapsed {:?}", started.elapsed());
            last_report = Instant::now();
        }
        thread::sleep(Duration::from_millis(20));
    }
    println!("observed {marker}: {:?}", started.elapsed());
}

fn start(root: &Root, args: &[&str]) -> Host {
    Host(
        root.command()
            .args(args)
            .stdin(Stdio::null())
            .stdout(File::create(root.0.join("stdout")).unwrap())
            .stderr(File::create(root.0.join("stderr")).unwrap())
            .spawn()
            .unwrap(),
    )
}

fn validate_boot_report(results: &[Value]) -> Result<(), String> {
    // A healthy startup must really initialize every component. Probe
    // observations can report nonblocking warnings; missing observations require
    // the documented deadline and an explicit pending-cleanup report for that phase.
    let expired = |phase: &str| {
        results.iter().any(|entry| entry["phase"] == phase
            && entry["status"] == "unverified" && entry["reason"] == "probe_deadline_exceeded")
            && results.iter().any(|entry| entry["phase"] == phase && entry["check_id"] == "E20"
                && entry["status"] == "unverified" && entry["reason"] == "cleanup_not_confirmed")
    };
    for component in ["ledger", "storage", "logger", "objects", "assembly"] {
        if !results.iter().any(|entry| entry["phase"] == "initialize"
            && entry["check_id"] == component && entry["status"] == "passed") {
            return Err(format!("missing initialization {component}"));
        }
    }
    for (position, entry) in results.iter().enumerate() {
        let phase = entry["phase"].as_str().unwrap();
        let probe_phase = matches!(phase, "prerequisites" | "services");
        let documented_deadline = probe_phase && expired(phase) && entry["status"] == "unverified"
            && matches!(entry["reason"].as_str(), Some("probe_deadline_exceeded" | "cleanup_not_confirmed"));
        // Warning is a nonblocking diagnostic, not evidence that the probed
        // capability passed. Its actual functionality is tested independently.
        let reported_warning = probe_phase && entry["status"] == "warning"
            && entry["reason"].as_str().is_some_and(|reason| !reason.is_empty());
        let resolved_initialization = phase == "initialize" && entry["status"] == "unverified"
            && entry["reason"] == "live_initialization_still_running"
            && results[position+1..].iter().any(|later| later["phase"] == phase
                && later["check_id"] == entry["check_id"] && later["status"] == "passed");
        if entry["status"] != "passed" && !documented_deadline && !reported_warning && !resolved_initialization {
            return Err(format!("unexpected preflight observation: {entry}"));
        }
    }
    for index in 1..=20 {
        let id = format!("E{index:02}");
        let observed = results.iter().any(|entry| entry["check_id"] == id
            && matches!(entry["status"].as_str(), Some("passed" | "warning")));
        let phase_expired = match index {
            10..=14 => expired("services"),
            20 => expired("prerequisites") || expired("services"),
            _ => expired("prerequisites"),
        };
        if !observed && !phase_expired { return Err(format!("missing {id} without documented deadline")); }
    }
    Ok(())
}

#[test]
fn fixture_report_requires_real_initialization_and_documented_deadline() {
    use serde_json::json;
    // Unit-test only the report assertion, not the real runtime observations.
    let mut records: Vec<_> = ["ledger", "storage", "logger", "objects", "assembly"]
        .into_iter().map(|id| json!({"phase":"initialize","check_id":id,"status":"passed"})).collect();
    for index in (1..=9).chain(15..=20) {
        records.push(json!({"phase":"prerequisites","check_id":format!("E{index:02}"),"status":"passed"}));
    }
    // The CI service-open deadline legitimately leaves subsequent E10-E14 unobserved.
    assert!(validate_boot_report(&records).is_err());
    records.push(json!({"phase":"services","check_id":"service_open","status":"unverified","reason":"probe_deadline_exceeded"}));
    assert!(validate_boot_report(&records).is_err());
    records.push(json!({"phase":"services","check_id":"E20","status":"unverified","reason":"cleanup_not_confirmed"}));
    assert!(validate_boot_report(&records).is_ok());
    records.push(json!({"phase":"services","check_id":"E14","status":"warning","reason":"storage_service_failed"}));
    assert!(validate_boot_report(&records).is_ok());
    records.insert(0,json!({"phase":"initialize","check_id":"ledger","status":"unverified","reason":"live_initialization_still_running"}));
    assert!(validate_boot_report(&records).is_ok());
    records.push(json!({"phase":"services","check_id":"E10","status":"failed","reason":"os_operation_failed"}));
    assert!(validate_boot_report(&records).is_err());
    records.pop();
    records[1]["status"] = json!("failed");
    assert!(validate_boot_report(&records).is_err());
}

#[test]
fn fixture_waits_for_probe_owner_without_deleting_other_data() {
    let root = Root::new();
    let scratch = root.0.join(".atelier-preflight-fixture");
    fs::create_dir(&scratch).unwrap();
    let ordinary = root.0.join("ordinary.db");
    fs::write(&ordinary, b"preserved").unwrap();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let worker = thread::spawn(move || {
        let conn = rusqlite::Connection::open(scratch.join("probe.db")).unwrap();
        conn.execute_batch("CREATE TABLE probe (id INTEGER)").unwrap();
        ready_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        drop(conn);
        fs::remove_dir_all(scratch).unwrap();
    });
    ready_rx.recv().unwrap();
    let mut release = Some(release_tx);
    crate::preflight_fixture::wait_probe_cleanup(&[&root.0], || {
        if let Some(tx) = release.take() { tx.send(()).unwrap(); }
    });
    assert!(release.is_none(), "fixture did not observe the pending probe");
    worker.join().unwrap();
    root.assert_no_probe_dirs();
    assert_eq!(fs::read(ordinary).unwrap(), b"preserved");
}

#[test]
fn persistent_zero_domain_boot_checks_paths_and_services_before_readiness() {
    let root = Root::new();
    let pipe = format!(
        "atl-preflight-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..10]
    );
    let token = "test-only-secret-for-redaction";
    let mut host = start(
        &root,
        &[
            "--control-pipe",
            &pipe,
            "--control-token",
            token,
            "--db",
            "./kernel.db",
            "--root",
            "./files",
        ],
    );
    wait_ready(
        &mut host,
        &root.0.join("stdout"),
        &root.0.join("stderr"),
        "Control plane listening",
    );
    let stderr = fs::read_to_string(root.0.join("stderr")).unwrap();
    assert!(!stderr.contains(token));
    let results = report(&stderr);
    if let Err(error) = validate_boot_report(&results) { panic!("{error}\n{stderr}"); }
    root.wait_probe_cleanup(&mut host);

    // The CLI client talks to the already-running host and never opens a second owner.
    let output = root
        .command()
        .args(["control", "list", "--pipe", &pipe])
        .env("ATELIER_CONTROL_TOKEN", token)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(report(&String::from_utf8_lossy(&output.stderr)).is_empty());

    // The normal SQLite reader sees the live database without any probe records.
    let db = rusqlite::Connection::open_with_flags(
        root.0.join("kernel.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    for table in ["messages", "kernel_outbox", "objects"] {
        let count: i64 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    let tables: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name LIKE '%preflight%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0);

    let second = root.command().args(["--smoke-test", "--db", "kernel.db", "--root", "files"]).output().unwrap();
    assert!(!second.status.success());
    let second_stderr = String::from_utf8_lossy(&second.stderr);
    assert!(second_stderr.contains("exclusive kernel database owner"));
    root.cleanup_rejected_probe_dirs(&second_stderr);
}

#[test]
fn invalid_root_gates_boot_and_a_corrected_path_allows_restart() {
    let root = Root::new();
    fs::write(root.0.join("files"), b"occupied").unwrap();
    let result = root.command().args(["--smoke-test", "--db", "kernel.db", "--root", "files"]).output().unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(
        report(&stderr)
            .iter()
            .any(|entry| entry["check_id"] == "E01"
                && entry["status"] == "failed"
                && entry["reason"] == "required_path_is_not_a_directory"),
        "{stderr}"
    );
    assert!(!root.0.join("kernel.db").exists());
    assert_eq!(fs::read(root.0.join("files")).unwrap(), b"occupied");

    // The rejected host has already exited; keep its scratch separate from the restarted host.
    root.cleanup_rejected_probe_dirs(&stderr);

    fs::remove_file(root.0.join("files")).unwrap();
    let mut host = start(&root, &["--headless", "--db", "kernel.db", "--root", "files"]);
    wait_ready(
        &mut host,
        &root.0.join("stdout"),
        &root.0.join("stderr"),
        "Microkernel runtime active",
    );
    root.wait_probe_cleanup(&mut host);
}

#[test]
fn static_and_offline_cli_do_not_run_boot_preflight() {
    let root = Root::new();
    for args in [
        &["--check", "."][..],
        &["--help"],
        &["--version"],
        &["call", "--help"],
    ] {
        let result = root.command().args(args).output().unwrap();
        assert!(report(&String::from_utf8_lossy(&result.stderr)).is_empty());
    }
    assert!(!root.0.join("kernel.db").exists());
    assert!(!root.0.join("files").exists());
}

#[test]
fn live_sqlite_contention_reports_pending_initialization_and_recovers() {
    let root = Root::new();
    let db = rusqlite::Connection::open(root.0.join("kernel.db")).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=DELETE;
         CREATE TABLE fixture (value INTEGER);
         INSERT INTO fixture VALUES (28);
         BEGIN IMMEDIATE;",
    )
    .unwrap();
    let mut host = start(&root, &["--headless", "--db", "kernel.db", "--root", "files"]);
    let stdout = root.0.join("stdout");
    let stderr = root.0.join("stderr");
    wait_ready(
        &mut host,
        &stderr,
        &stderr,
        "live_initialization_still_running",
    );
    let log = fs::read_to_string(&stderr).unwrap();
    assert!(
        report(&log)
            .iter()
            .any(|entry| entry["phase"] == "initialize"
                && entry["check_id"] == "ledger"
                && entry["status"] == "unverified"
                && entry["reason"] == "live_initialization_still_running"),
        "{log}"
    );
    assert!(
        !fs::read_to_string(&stdout)
            .unwrap_or_default()
            .contains("Microkernel runtime active")
    );

    db.execute_batch("ROLLBACK").unwrap();
    wait_ready(&mut host, &stdout, &stderr, "Microkernel runtime active");
    let value: i64 = db
        .query_row("SELECT value FROM fixture", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, 28);
    root.wait_probe_cleanup(&mut host);
}
