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
    let (state, identity) = process_state(pid)?;
    (!matches!(state, 'Z' | 'X' | 'x')).then_some(identity)
}

fn process_state(pid: u32) -> Option<(char, u64)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, fields) = stat.rsplit_once(") ")?;
    let mut fields = fields.split_whitespace();
    let state = fields.next()?.chars().next()?;
    Some((state, fields.nth(18)?.parse().ok()?)) // /proc stat field 22, process start time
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
fn sigkill_of_running_kernel_reclaims_its_domain_group_without_sdk() {
    assert_group_reclaimed(false);
}

#[test]
fn sigkill_of_running_kernel_reclaims_a_stopped_domain_group() {
    assert_group_reclaimed(true);
}

fn assert_group_reclaimed(stop_group_first: bool) {
    let root = std::env::temp_dir().join(format!("atelier-pdeath-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let pipe = format!("crash-{}", uuid::Uuid::new_v4().simple());
    let spec = json!({
                "domain_id": "crash_probe",
                "command": "python3",
                "args": ["-c", r#"
import os, pathlib, subprocess

def record(name, pid):
    name = str(pathlib.Path(os.environ['PROBE_DIR']) / name)
    temporary = pathlib.Path(name + '.tmp')
    temporary.write_text(str(pid))
    temporary.replace(name + '.pid')

if os.fork() == 0:
    if os.fork() != 0:
        os._exit(0)
    record('reparented', os.getpid())
    os.execl('/bin/sleep', 'sleep', '120')
os.waitpid(-1, 0)
record('same_group', subprocess.Popen(['/bin/sleep', '120']).pid)
record('new_session', subprocess.Popen(['/bin/sleep', '120'], start_new_session=True).pid)
record('domain', os.getpid())
os.execl('/bin/sleep', 'sleep', '120')
"#],
                "env":{"PROBE_DIR":root},
                "auto_restart": false
    });
    let mut host = Host(
        Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
            .args(["--control-pipe", &pipe, "--db", "kernel.db", "--root", "files"])
            .current_dir(&root)
            .env_remove("ATELIER_CONTROL_TOKEN")
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(root.join("control.stdout.log")).unwrap())
            .stderr(std::fs::File::create(root.join("control.stderr.log")).unwrap())
            .spawn()
            .unwrap(),
    );
    let mut control = super::control_detach::ControlClient::for_child(
        &pipe, &mut host.0, vec![root.join("control.stdout.log"), root.join("control.stderr.log")]
    );
    assert_eq!(control.call("attach", json!({"spec":spec}))["ok"], true);
    let unrelated = Host(Command::new("/bin/sleep").arg("120").spawn().unwrap());
    let probes = ["domain", "same_group", "reparented"]
        .map(|name| wait_for_domain(&mut host, &root.join(format!("{name}.pid"))));
    let escaped = wait_for_domain(&mut host, &root.join("new_session.pid"));
    for probe in &probes {
        assert_eq!(
            unsafe { libc::getpgid(probe.0 as libc::pid_t) },
            probes[0].0 as libc::pid_t
        );
    }
    assert_eq!(
        unsafe { libc::getsid(escaped.0 as libc::pid_t) },
        escaped.0 as libc::pid_t
    );
    let unrelated_identity = live_identity(unrelated.0.id()).unwrap();

    if stop_group_first {
        // Only the new, independently launched domain owns this group.
        assert_eq!(live_identity(probes[0].0), Some(probes[0].1));
        assert_eq!(
            unsafe { libc::kill(-(probes[0].0 as libc::pid_t), libc::SIGSTOP) },
            0
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while !probes
            .iter()
            .all(|p| process_state(p.0) == Some(('T', p.1)))
        {
            assert!(Instant::now() < deadline, "domain group never stopped");
            thread::sleep(Duration::from_millis(10));
        }
    }

    host.0.kill().unwrap();
    assert_eq!(host.0.wait().unwrap().signal(), Some(libc::SIGKILL));
    let deadline = Instant::now() + Duration::from_secs(3);
    let survivors = || {
        probes
            .iter()
            .filter(|p| live_identity(p.0) == Some(p.1))
            .map(|p| p.0)
            .collect::<Vec<_>>()
    };
    while !survivors().is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    let _ = fs::remove_dir_all(root);
    let survivors = survivors();
    assert!(
        survivors.is_empty(),
        "processes survived kernel SIGKILL: {survivors:?}"
    );
    assert_eq!(
        live_identity(escaped.0),
        Some(escaped.1),
        "signalled an escaped session"
    );
    assert_eq!(
        live_identity(unrelated.0.id()),
        Some(unrelated_identity),
        "signalled an unrelated process"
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
