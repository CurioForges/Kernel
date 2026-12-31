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
    time::Duration,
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
        assert!(child.wait().unwrap().success(), "isolated Job fixture failed");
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
    while !root.join("marker").is_file() {
        assert_eq!(kernel.supervisor().get_pid("jobcap"), Some(pid), "retry process exited before marker");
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


