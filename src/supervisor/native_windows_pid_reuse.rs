use super::*;
use std::{
    collections::HashMap,
    io::{BufRead, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

#[test]
#[ignore = "launched only as a disposable child of the PID reuse test"]
fn pid_fixture_child() {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).unwrap();
    if line.trim_end() == "identity" {
        println!("replacement-group-alive");
    }
}

#[test]
fn stale_windows_job_cannot_signal_a_reused_pid() {
    let exe = std::env::current_exe().unwrap();
    let mut retired = HashMap::<u32, DomainTree>::new();
    let deadline = Instant::now() + Duration::from_secs(120);
    // Only one live fixture child. Keep old Job handles, but release old
    // process handles so Windows can recycle the numeric identities.
    for attempt in 1..=192 {
        assert!(
            Instant::now() < deadline,
            "no PID recycle within fixture budget"
        );
        let mut child = Command::new(&exe)
            .args([
                "--exact",
                "supervisor::job::imp::native_pid_reuse::pid_fixture_child",
                "--ignored",
                "--nocapture",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let pid = child.id();
        if let Some(old_job) = retired.remove(&pid) {
            old_job.terminate();
            drop(old_job);
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"identity\n")
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success());
            assert!(String::from_utf8_lossy(&output.stdout).contains("replacement-group-alive"));
            eprintln!(
                "P06: Windows recycled PID {pid} at attempt {attempt}; the replacement answered after terminating and closing the old Job"
            );
            return;
        }
        let job = DomainTree::attach(&child, true);
        assert!(
            job.has_job(),
            "the fixture requires the real Windows Job path"
        );
        child.stdin.take().unwrap().write_all(b"exit\n").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        retired.insert(pid, job);
    }
    panic!("Windows did not recycle any of the bounded fixture PIDs; P06 was not exercised");
}
