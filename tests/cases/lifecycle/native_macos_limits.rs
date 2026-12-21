//! Disposable macOS process: reserve address space, not physical memory.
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

const CHILD: &str = "ATELIER_TEST_MAC_CONTROL_THREAD_LIMIT";
const CASE: &str =
    "native_macos_limits::reserved_address_space_refuses_a_control_listener_thread_then_recovers";

struct Reservations(Vec<(*mut libc::c_void, usize)>);

impl Drop for Reservations {
    fn drop(&mut self) {
        for (base, size) in self.0.drain(..).rev() {
            unsafe { libc::munmap(base, size) };
        }
    }
}

#[test]
fn reserved_address_space_refuses_a_control_listener_thread_then_recovers() {
    let Some(name) = std::env::var_os(CHILD) else {
        let name = format!("ci52-mac-thread-{}", uuid::Uuid::new_v4().simple());
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CASE, "--nocapture"])
            .env(CHILD, &name)
            .env("RUST_MIN_STACK", (256 * 1024 * 1024).to_string())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(format!("/tmp/{name}.sock"));
                panic!("isolated macOS thread fixture timed out");
            }
            thread::sleep(Duration::from_millis(10));
        };
        let path = format!("/tmp/{name}.sock");
        let leaked = Path::new(&path).exists();
        if leaked {
            let _ = fs::remove_file(&path);
        }
        assert!(status.success(), "isolated macOS fixture: {status}");
        assert!(!leaked);
        return;
    };

    let name = name.to_str().unwrap();
    let path = format!("/tmp/{name}.sock");
    let kernel = Arc::new(AtelierKernel::new_in_memory().unwrap());
    kernel.logger().set_console_enabled(false);
    let mut reservations = Reservations(Vec::with_capacity(512));
    let mut size: usize = 32 << 40;
    // A 64 MiB floor leaves smaller gaps for logging/sockets, but not a 256 MiB
    // thread stack. MAP_FIXED is deliberately not used; no pages are touched.
    while size >= 64 << 20 {
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_NONE,
                libc::MAP_ANON | libc::MAP_PRIVATE,
                -1,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            let err = std::io::Error::last_os_error();
            assert_eq!(
                err.raw_os_error(),
                Some(libc::ENOMEM),
                "mmap refusal: {err}"
            );
            size /= 2;
        } else {
            // Refuse an unbounded fixture even if the map behaves differently.
            if reservations.0.len() == 512 {
                unsafe { libc::munmap(ptr, size) };
                panic!("address-space reservations exceeded the fixture budget");
            }
            reservations.0.push((ptr, size));
        }
    }
    assert!(!reservations.0.is_empty());
    let result = control::spawn(&kernel, name, None);
    drop(reservations);
    let error = match result {
        Err(error) => error,
        Ok(channel) => {
            channel.close();
            panic!("control listener started despite address-space pressure");
        }
    };
    assert!(
        matches!(error.raw_os_error(), Some(libc::EAGAIN | libc::ENOMEM)),
        "expected native thread creation refusal: {error:?}"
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
