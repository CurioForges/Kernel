//! Native Windows Job resource admission; no host-wide limits or process churn.
use atelier_kernel::{AtelierKernel, DomainProcessSpec, DomainStatus, SupervisorError};
use std::{
    fs, io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    process::Command,
    ptr::null,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, ERROR_NOT_ENOUGH_QUOTA},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::GetCurrentProcess,
    },
};

const CHILD: &str = "ATELIER_TEST_WINDOWS_JOB_BUDGET_CHILD";
const CASE: &str =
    "native_windows_limits::job_process_limit_preserves_domain_fault_and_allows_retry";

fn limit(job: &OwnedHandle, active: u32) -> io::Result<()> {
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    info.BasicLimitInformation.ActiveProcessLimit = active;
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[test]
fn job_process_limit_preserves_domain_fault_and_allows_retry() {
    let Some(root) = std::env::var_os(CHILD) else {
        let scratch = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CASE, "--nocapture"])
            .env(CHILD, scratch.path())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "isolated job fixture failed: {status}");
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("isolated job fixture timed out");
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            fs::read(scratch.path().join("result")).unwrap(),
            b"fault/retry/cleanup"
        );
        return;
    };

    let root = Path::new(&root);
    let handle = unsafe { CreateJobObjectW(null(), null()) };
    assert!(!handle.is_null(), "{}", io::Error::last_os_error());
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    limit(&job, 1).unwrap();
    assert_ne!(
        unsafe { AssignProcessToJobObject(job.as_raw_handle(), GetCurrentProcess()) },
        0,
        "cannot assign the disposable fixture to its private Job: {}",
        io::Error::last_os_error()
    );

    let exe = std::env::current_exe().unwrap();
    let probe = || {
        Command::new(&exe)
            .args(["--list", "--exact", CASE])
            .status()
    };
    let denied = probe().expect_err("Windows let a second process enter a one-process Job");
    let code = denied.raw_os_error().unwrap();
    assert!(
        code == ERROR_ACCESS_DENIED as i32 || code == ERROR_NOT_ENOUGH_QUOTA as i32,
        "unexpected Windows process refusal {denied}"
    );

    let kernel = AtelierKernel::new_in_memory().unwrap();
    kernel.logger().set_console_enabled(false);
    let mut spec = DomainProcessSpec::new(
        "jobcap",
        exe.to_str().unwrap(),
        vec![
            "--exact".into(),
            "native_windows_limits::windows_job_fixture_domain".into(),
            "--ignored".into(),
            "--nocapture".into(),
        ],
    );
    spec.env.insert(
        "ATELIER_TEST_WINDOWS_JOB_MARKER".into(),
        root.join("marker").to_str().unwrap().into(),
    );
    spec.working_dir = Some(root.to_str().unwrap().to_owned());
    spec.auto_restart = false;
    match kernel.spawn_process_domain(spec.clone()) {
        Err(SupervisorError::SpawnFailed { domain, source }) => {
            assert_eq!(domain, "jobcap");
            assert_eq!(source.raw_os_error(), Some(code), "{source}");
        }
        result => panic!("expected actual process creation refusal, got {result:?}"),
    }
    assert_eq!(
        kernel.router().domain_status("jobcap"),
        Some(DomainStatus::Faulted)
    );
    assert!(kernel.supervisor().get_pid("jobcap").is_none());
    assert!(!root.join("marker").exists());

    limit(&job, 6).unwrap();
    assert!(
        probe().unwrap().success(),
        "native control did not recover after raising quota"
    );
    let pid = kernel.spawn_process_domain(spec).unwrap();
    assert_eq!(kernel.supervisor().get_pid("jobcap"), Some(pid));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !root.join("marker").is_file() {
        assert!(Instant::now() < deadline, "retried domain did not execute");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(kernel.supervisor().detach_process_domain("jobcap"));
    assert!(kernel.supervisor().get_pid("jobcap").is_none());
    eprintln!(
        "R04: one-process Windows Job refused a domain with native code {code}; quota restored, PID {pid} started and was detached"
    );
    fs::write(root.join("result"), b"fault/retry/cleanup").unwrap();
}

#[test]
#[ignore = "only spawned as a disposable test domain by the Windows Job test"]
fn windows_job_fixture_domain() {
    let marker = std::env::var_os("ATELIER_TEST_WINDOWS_JOB_MARKER").unwrap();
    fs::write(marker, b"launched").unwrap();
    thread::sleep(Duration::from_secs(20));
}

#[cfg(target_pointer_width = "64")]
#[test]
fn reserved_address_space_refuses_a_control_listener_thread_then_recovers() {
    use atelier_kernel::frontend::control;
    use std::{ffi::c_void, sync::Arc};
    use windows_sys::Win32::{
        Foundation::{ERROR_NOT_ENOUGH_MEMORY, ERROR_OUTOFMEMORY},
        System::Memory::{
            MEM_FREE, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS,
            VirtualAlloc, VirtualFree, VirtualQuery,
        },
    };
    const THREAD_CHILD: &str = "ATELIER_TEST_WINDOWS_THREAD_VA_CHILD";
    const THREAD_CASE: &str = "native_windows_limits::reserved_address_space_refuses_a_control_listener_thread_then_recovers";
    const STACK: usize = 256 * 1024 * 1024;
    const HOLE: usize = 64 * 1024 * 1024;
    const ALIGN: usize = 64 * 1024;
    let Some(name) = std::env::var_os(THREAD_CHILD) else {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", THREAD_CASE, "--nocapture"])
            .env(
                THREAD_CHILD,
                format!("ci52-va-{}", uuid::Uuid::new_v4().simple()),
            )
            .env("RUST_MIN_STACK", STACK.to_string())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "isolated address-space fixture: {status}");
                return;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("Windows thread-budget fixture timed out");
            }
            thread::sleep(Duration::from_millis(15));
        }
    };

    // Reserve only virtual address ranges (not commit). Never allocate
    // hundreds of live threads or consume system-wide memory.
    struct Reservations(Vec<*mut c_void>);
    impl Drop for Reservations {
        fn drop(&mut self) {
            for addr in self.0.drain(..) {
                unsafe { VirtualFree(addr, 0, MEM_RELEASE) };
            }
        }
    }
    let name = name.to_str().unwrap();
    let kernel = Arc::new(AtelierKernel::new_in_memory().unwrap());
    kernel.logger().set_console_enabled(false);
    let mut allocations = Reservations(Vec::with_capacity(128));
    let mut position = 0usize;
    let mut kept_hole = false;
    loop {
        let mut region = MEMORY_BASIC_INFORMATION::default();
        if unsafe {
            VirtualQuery(
                position as *const c_void,
                &mut region,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        } == 0
        {
            break;
        }
        let base = region.BaseAddress as usize;
        let end = base.checked_add(region.RegionSize).unwrap();
        assert!(end > position);
        position = end;
        if region.State != MEM_FREE || region.RegionSize < STACK / 2 {
            continue;
        }
        let gap = if kept_hole { 0 } else { HOLE };
        let mut start = (base + gap).next_multiple_of(ALIGN);
        while end - start >= STACK / 2 {
            assert!(
                allocations.0.len() < 128,
                "too many VA ranges in isolated fixture"
            );
            let mut size = end - start;
            let address = loop {
                let addr = unsafe {
                    VirtualAlloc(start as *const c_void, size, MEM_RESERVE, PAGE_NOACCESS)
                };
                if !addr.is_null() {
                    break addr;
                }
                size = (size / 2) & !(ALIGN - 1);
                assert!(
                    size >= STACK / 2,
                    "cannot reserve the isolated range: {}",
                    io::Error::last_os_error()
                );
            };
            allocations.0.push(address);
            kept_hole = true;
            start += size;
        }
    }
    assert!(!allocations.0.is_empty() && kept_hole);

    let result = control::spawn(&kernel, name, None);
    drop(allocations);
    let error = match result {
        Err(error) => error,
        Ok(listener) => {
            listener.close();
            panic!(
                "the 256 MiB native thread stack unexpectedly fit a fragmented virtual address space"
            );
        }
    };
    let code = error.raw_os_error().unwrap();
    assert!(
        code == ERROR_NOT_ENOUGH_MEMORY as i32 || code == ERROR_OUTOFMEMORY as i32,
        "{error}"
    );
    let listener = control::spawn(&kernel, name, None).unwrap();
    let pong = control::client::request(name, None, serde_json::json!({"op":"ping"})).unwrap();
    assert_eq!(pong["ok"], true);
    assert_eq!(pong["data"]["pong"], true);
    listener.close();
    eprintln!(
        "C01: Windows failed native thread creation with {code}, then reopened the same control endpoint and replied to ping"
    );
}
