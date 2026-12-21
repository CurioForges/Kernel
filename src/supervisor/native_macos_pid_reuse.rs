//! Real macOS PID wrap. Only one short-lived fixture child exists at a time.
use super::*;
use std::{io::Write, os::fd::AsRawFd, os::unix::process::CommandExt, time::Duration};

#[test]
#[ignore = "bounded PID recycling; run only in the disposable release lane"]
fn reaped_macos_domain_cleanup_does_not_signal_reused_group() {
    let k = crate::AtelierKernel::new_in_memory().unwrap();
    let mut command = Command::new("/usr/bin/true");
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let child = command.spawn().unwrap();
    let pid = child.id();
    assert!(
        pid >= 100,
        "unexpected PID below Darwin's wrap range: {pid}"
    );
    let (output, _inbox) = outbox::channel(k.ledger().db_conn.as_ref().unwrap().clone());
    let mut process = ManagedProcess {
        instance_id: 1,
        pid,
        tree: DomainTree::attach(&child, false),
        child: Some(child),
        diagnostics: Arc::new(ProcessDiagnostics::new("pid-reuse", pid, 1)),
        exit_status: None,
        stop: Arc::new(AtomicBool::new(false)),
        drain: Arc::new(AtomicBool::new(false)),
        output,
        workers: Vec::new(),
        app_ready: Arc::new(AtomicBool::new(false)),
        bindings: Vec::new(),
        ingress_active: false,
    };
    let limit = Instant::now() + Duration::from_secs(5);
    while !process.observe_exit() {
        assert!(Instant::now() < limit);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(process.exit_status.unwrap().success());

    let (reader, mut writer) = std::io::pipe().unwrap();
    let read_fd = reader.as_raw_fd();
    let write_fd = writer.as_raw_fd();
    let limit = Instant::now() + Duration::from_secs(300);
    for attempt in 1..=300_000 {
        assert!(
            Instant::now() < limit,
            "no actual PID reuse before deadline"
        );
        // In the child use only fork-safe system calls and then _exit.
        let candidate = unsafe { libc::fork() };
        assert!(candidate >= 0, "fork: {}", std::io::Error::last_os_error());
        if candidate == 0 {
            unsafe {
                if libc::getpid() as u32 != pid {
                    libc::_exit(0);
                }
                libc::close(write_fd);
                if libc::setsid() < 0 {
                    libc::_exit(90);
                }
                let mut poll = libc::pollfd {
                    fd: read_fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let mut byte = 0_u8;
                if libc::poll(&mut poll, 1, 10_000) != 1
                    || libc::read(read_fd, (&mut byte as *mut u8).cast(), 1) != 1
                    || byte != 42
                {
                    libc::_exit(91);
                }
                libc::_exit(42);
            }
        }
        if candidate as u32 == pid {
            let ready = Instant::now() + Duration::from_secs(3);
            while unsafe { libc::getpgid(candidate) } != candidate {
                assert!(
                    Instant::now() < ready,
                    "replacement did not form its own group"
                );
                thread::sleep(Duration::from_millis(1));
            }
            // Actual production teardown with the old exit already observed.
            process.terminate();
            let sent = writer.write_all(&[42]);
            let status = reap(candidate);
            sent.unwrap();
            assert!(libc::WIFEXITED(status));
            assert_eq!(libc::WEXITSTATUS(status), 42);
            println!("macOS reused PID and PGID {pid} after {attempt} fixture children");
            return;
        }
        let status = reap(candidate);
        assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0);
    }
    panic!("no actual macOS PID reuse within the allocation budget");
}

fn reap(child: libc::pid_t) -> libc::c_int {
    let mut status = 0;
    loop {
        let result = unsafe { libc::waitpid(child, &mut status, 0) };
        if result == child {
            return status;
        }
        assert_eq!(
            std::io::Error::last_os_error().kind(),
            std::io::ErrorKind::Interrupted
        );
    }
}
