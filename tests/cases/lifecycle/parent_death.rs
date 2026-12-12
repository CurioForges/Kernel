//! Crash cleanup must work without Rust destructors or SDK IPC cooperation.

use atelier_kernel::{AtelierKernel, supervisor::DomainProcessSpec};
use serde_json::json;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::{
    fs, thread,
    time::{Duration, Instant},
};

struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// A zombie is already dead, even if the system's init hasn't reaped its PID.
fn live_identity(pid: u32) -> Option<u64> {
    let contents = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, fields) = contents.rsplit_once(") ")?;
    let mut fields = fields.split_whitespace();
    if matches!(fields.next()?, "Z" | "X" | "x") {
        return None;
    }
    fields.nth(18)?.parse().ok() // /proc stat field 22, process start time
}

struct DomainProbe(u32, u64);
impl Drop for DomainProbe {
    fn drop(&mut self) {
        if live_identity(self.0) == Some(self.1) {
            unsafe { libc::kill(self.0 as libc::pid_t, libc::SIGKILL) };
        }
    }
}

fn wait_for_domain(host: &mut Host, path: &Path) -> DomainProbe {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(pid) = fs::read_to_string(path)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            if let Some(identity) = live_identity(pid) {
                return DomainProbe(pid, identity);
            }
        }
        assert!(
            host.0.try_wait().unwrap().is_none(),
            "kernel exited before launching its domain"
        );
        assert!(Instant::now() < deadline, "domain never became live");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sigkill_of_running_kernel_kills_direct_domain_without_sdk() {
    let root = std::env::temp_dir().join(format!("atelier-pdeath-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let config = root.join("boot.json");
    fs::write(
        &config,
        json!({
            "db_path": root.join("kernel.db"),
            "web_ui_enabled": false,
            "domains": [{
                "domain_id": "crash_probe",
                "command": "/bin/sh",
                "args": ["-c", "echo $$ > domain.pid; exec /bin/sleep 120"],
                "working_dir": root,
                "auto_restart": false
            }]
        })
        .to_string(),
    )
    .unwrap();
    let mut host = Host(
        Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
            .args(["--headless", "--config"])
            .arg(config)
            .current_dir(&root)
            .env_remove("ATELIER_CONTROL_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let probe = wait_for_domain(&mut host, &root.join("domain.pid"));

    host.0.kill().unwrap();
    assert_eq!(host.0.wait().unwrap().signal(), Some(libc::SIGKILL));
    let deadline = Instant::now() + Duration::from_secs(3);
    while live_identity(probe.0) == Some(probe.1) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    let still_live = live_identity(probe.0) == Some(probe.1);
    drop(probe);
    let _ = fs::remove_dir_all(root);
    assert!(
        !still_live,
        "a direct domain survived a real kernel SIGKILL"
    );
}

#[test]
fn domain_survives_end_of_transient_spawn_caller() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let pid = thread::scope(|scope| {
        scope
            .spawn(|| {
                kernel
                    .spawn_process_domain(DomainProcessSpec::new(
                        "transient_launch_probe",
                        "/bin/sleep",
                        vec!["120".into()],
                    ))
                    .unwrap()
            })
            .join()
            .unwrap()
    });
    let identity = live_identity(pid).expect("domain died when its spawn caller ended");
    thread::sleep(Duration::from_millis(150));
    assert_eq!(live_identity(pid), Some(identity));
    assert!(
        kernel
            .supervisor()
            .stop_process_domain("transient_launch_probe")
    );
    assert_ne!(live_identity(pid), Some(identity));
}
