use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_atelier-kernel");

struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "atelier-boot-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir(&path).unwrap();
        fs::write(
            path.join("kernel_boot.json"),
            json!({
                "db_path": "./kernel.db", "project_root": "./files", "domains": [],
            })
            .to_string(),
        )
        .unwrap();
        Self(path)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(BIN);
        command.current_dir(&self.0);
        command
    }

    fn assert_no_probe_dirs(&self) {
        for dir in [&self.0, &self.0.join("files")] {
            assert!(fs::read_dir(dir).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".atelier-preflight-")
            }));
        }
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
    let until = Instant::now() + Duration::from_secs(15);
    while !fs::read_to_string(stdout)
        .unwrap_or_default()
        .contains(marker)
    {
        assert!(
            host.0.try_wait().unwrap().is_none() && Instant::now() < until,
            "host did not become ready: {}",
            fs::read_to_string(stderr).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(20));
    }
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
    for index in 1..=20 {
        let id = format!("E{index:02}");
        assert!(
            results
                .iter()
                .any(|entry| entry["check_id"] == id && entry["status"] == "passed"),
            "{id}: {stderr}"
        );
    }
    assert!(
        results.iter().all(|entry| entry["status"] == "passed"),
        "{stderr}"
    );
    root.assert_no_probe_dirs();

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
    for table in ["audit", "messages", "kernel_outbox", "objects", "hub_logs"] {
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

    let second = root.command().args(["--smoke-test"]).output().unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("exclusive kernel database owner"));
    root.assert_no_probe_dirs();
}

#[test]
fn invalid_root_gates_boot_and_a_corrected_path_allows_restart() {
    let root = Root::new();
    fs::write(root.0.join("files"), b"occupied").unwrap();
    let result = root.command().args(["--smoke-test"]).output().unwrap();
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

    fs::remove_file(root.0.join("files")).unwrap();
    let mut host = start(&root, &["--headless"]);
    wait_ready(
        &mut host,
        &root.0.join("stdout"),
        &root.0.join("stderr"),
        "Microkernel runtime active",
    );
    root.assert_no_probe_dirs();
}

#[test]
fn static_and_offline_cli_do_not_run_boot_preflight() {
    let root = Root::new();
    for args in [
        &["--check", "kernel_boot.json"][..],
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
        "PRAGMA journal_mode=WAL;
         CREATE TABLE fixture (value INTEGER);
         INSERT INTO fixture VALUES (28);
         BEGIN IMMEDIATE;",
    )
    .unwrap();
    let mut host = start(&root, &["--headless"]);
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
    root.assert_no_probe_dirs();
}
