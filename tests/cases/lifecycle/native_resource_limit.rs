//! Resource admission under a bounded, private process budget.
use atelier_kernel::{AtelierKernel, DomainProcessSpec, DomainStatus, SupervisorError};
use std::{
    fs::{self, File},
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const CHILD: &str = "ATELIER_TEST_SUPERVISOR_FD_LIMIT_CHILD";
const CASE: &str = "native_resource_limit::descriptor_limit_preserves_spawn_fault_and_allows_retry";

#[test]
fn descriptor_limit_preserves_spawn_fault_and_allows_retry() {
    let Some(root) = std::env::var_os(CHILD) else {
        let fixture = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CASE, "--nocapture"])
            .env(CHILD, fixture.path())
            .spawn()
            .unwrap();
        let expiry = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "isolated fixture: {status}");
                break;
            }
            if Instant::now() >= expiry {
                let _ = child.kill();
                let _ = child.wait();
                panic!("isolated fixture timed out");
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read(fixture.path().join("result")).unwrap(),
            b"fault/retry/cleanup"
        );
        return;
    };
    let root = Path::new(&root);
    let id = format!("fd{}", &uuid::Uuid::new_v4().simple().to_string()[..9]);
    let mut spec = DomainProcessSpec::new(
        &id,
        "/bin/sh",
        vec![
            "-c".into(),
            "printf launched > marker; exec sleep 10".into(),
        ],
    );
    spec.working_dir = Some(root.to_str().unwrap().to_owned());
    spec.auto_restart = false;
    let kernel = AtelierKernel::new_in_memory().unwrap();
    kernel.logger().set_console_enabled(false);
    let mut original = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut original) },
        0
    );
    let budget = libc::rlimit {
        rlim_cur: original.rlim_cur.min(48),
        rlim_max: original.rlim_max,
    };
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &budget) }, 0);
    let mut reserved = Vec::with_capacity(48);
    let mut hit_limit = false;
    for _ in 0..=budget.rlim_cur {
        match File::open("/dev/null") {
            Ok(file) => reserved.push(file),
            Err(error) => {
                assert_eq!(error.raw_os_error(), Some(libc::EMFILE));
                hit_limit = true;
                break;
            }
        }
    }
    assert!(
        hit_limit && reserved.len() > 2,
        "fixture needs a small bounded descriptor pool"
    );
    // Leave one slot. The first actual domain endpoint can bind; the second cannot.
    drop(reserved.pop().unwrap());
    let refused = kernel.spawn_process_domain(spec.clone());
    drop(reserved);
    assert_eq!(
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &original) },
        0
    );
    match refused {
        Err(SupervisorError::SpawnFailed { domain, source }) => {
            assert_eq!(domain, id);
            assert_eq!(source.raw_os_error(), Some(libc::EMFILE));
        }
        other => panic!("wanted the real OS spawn error, got {other:?}"),
    }
    assert_eq!(
        kernel.router().domain_status(&id),
        Some(DomainStatus::Faulted)
    );
    assert!(kernel.supervisor().get_pid(&id).is_none());
    assert!(!root.join("marker").exists());
    assert_eq!(
        endpoints(&id),
        0,
        "partially prepared endpoint was not rolled back"
    );

    let pid = kernel.spawn_process_domain(spec).unwrap();
    assert_eq!(kernel.supervisor().get_pid(&id), Some(pid));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if fs::read(root.join("marker"))
            .as_deref()
            .is_ok_and(|s| s == b"launched")
        {
            break;
        }
        assert!(Instant::now() < deadline, "retry child did not execute");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(kernel.supervisor().detach_process_domain(&id));
    assert_eq!(endpoints(&id), 0);
    fs::write(root.join("result"), b"fault/retry/cleanup").unwrap();
}

fn endpoints(domain: &str) -> usize {
    let prefix = format!("atl-{domain}-");
    fs::read_dir("/tmp")
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .count()
}
