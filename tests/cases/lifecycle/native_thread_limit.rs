//! Exercise the actual control listener's native thread-start failure in a disposable process.
use atelier_kernel::{AtelierKernel, frontend::control};
use serde_json::json;
use std::{
    fs,
    path::Path,
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const CHILD: &str = "ATELIER_TEST_CONTROL_THREAD_LIMIT_CHILD";
const CASE: &str = "native_thread_limit::control_listener_reports_native_thread_limit_and_recovers";

#[test]
fn control_listener_reports_native_thread_limit_and_recovers() {
    let Some(name) = std::env::var_os(CHILD) else {
        let name = format!("ci52-thread-{}", uuid::Uuid::new_v4().simple());
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CASE, "--nocapture"])
            .env(CHILD, &name)
            .env("RUST_MIN_STACK", (8 * 1024 * 1024).to_string())
            .spawn()
            .unwrap();
        let expiry = Instant::now() + Duration::from_secs(15);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= expiry {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(format!("/tmp/{name}.sock"));
                panic!("isolated thread-budget fixture timed out");
            }
            thread::sleep(Duration::from_millis(10));
        };
        let path = format!("/tmp/{name}.sock");
        let leaked = Path::new(&path).exists();
        if leaked {
            let _ = fs::remove_file(&path);
        }
        assert!(status.success(), "isolated fixture: {status}");
        assert!(!leaked);
        return;
    };

    let name = name.to_str().unwrap();
    let path = format!("/tmp/{name}.sock");
    let kernel = Arc::new(AtelierKernel::new_in_memory().unwrap());
    kernel.logger().set_console_enabled(false);
    let mut original = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut original) },
        0
    );
    let pages: libc::rlim_t = fs::read_to_string("/proc/self/statm")
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    assert!(page_size > 0);
    let budget = libc::rlimit {
        rlim_cur: pages
            .checked_mul(page_size as libc::rlim_t)
            .unwrap()
            .checked_add(1024 * 1024)
            .unwrap(),
        rlim_max: original.rlim_max,
    };
    assert!(budget.rlim_cur < original.rlim_cur);
    // Leave space for small allocations and endpoint setup, but not for the new stack.
    // No threads are created in a loop and no host/account limits are modified.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_AS, &budget) }, 0);
    let result = control::spawn(&kernel, name, None);
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_AS, &original) }, 0);

    let error = match result {
        Err(error) => error,
        Ok(channel) => {
            channel.close();
            panic!("worker unexpectedly started within the isolated address-space limit");
        }
    };
    assert!(
        matches!(error.raw_os_error(), Some(libc::EAGAIN | libc::ENOMEM)),
        "expected native thread creation error, got {error:?}"
    );
    assert!(
        !Path::new(&path).exists(),
        "partially bound endpoint leaked"
    );

    let channel = control::spawn(&kernel, name, None).unwrap();
    let response = control::client::request(name, None, json!({"op": "ping"})).unwrap();
    assert_eq!(response["ok"], true);
    assert_eq!(response["data"]["pong"], true);
    channel.close();
    assert!(!Path::new(&path).exists());
}
