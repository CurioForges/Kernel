//! The host stop request must finish the kernel's own domain cleanup.
use std::{fs, process::{Child, Command, Stdio}, thread, time::{Duration, Instant}};
use serde_json::json;
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::Threading::{EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent, WaitForSingleObject},
};

struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
}

pub(super) fn signal_headless_stop(pid: u32) {
    let name: Vec<u16> = format!("Local\\AtelierKernelShutdown-{pid}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    unsafe {
        let event = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
        assert!(!event.is_null(), "kernel stop event was not created");
        assert_ne!(SetEvent(event), 0);
        CloseHandle(event);
    }
}

#[test]
fn headless_stop_signal_reclaims_domain_before_host_exits() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tmp/shutdown").join(uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(&root).unwrap();
    let pid_file = root.join("domain.pid");
    let code = format!(r#"import os,time
r=open(os.environ['ATELIER_IPC_IN'],'rb',buffering=0)
w=open(os.environ['ATELIER_IPC_OUT'],'wb',buffering=0)
open({},'w').write(str(os.getpid()))
time.sleep(120)
"#, serde_json::to_string(&pid_file.to_string_lossy()).unwrap());
    let config = root.join("boot.json");
    fs::write(&config, json!({"db_path":root.join("kernel.db"),"web_ui_enabled":false,"domains":[{"domain_id":"probe","command":"python","args":["-c",code],"auto_restart":false}]}).to_string()).unwrap();
    let mut host = Host(Command::new(env!("CARGO_BIN_EXE_atelier-kernel")).args(["--headless", "--config"]).arg(&config).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(15);
    while !pid_file.exists() {
        assert!(host.0.try_wait().unwrap().is_none(), "kernel exited before domain start");
        assert!(Instant::now() < deadline, "domain did not start");
        thread::sleep(Duration::from_millis(20));
    }
    let pid: u32 = fs::read_to_string(&pid_file).unwrap().parse().unwrap();
    unsafe {
        let domain = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        assert!(!domain.is_null(), "cannot observe the domain process");
        signal_headless_stop(host.0.id());
        let deadline = Instant::now() + Duration::from_secs(15);
        let status = loop {
            if let Some(status) = host.0.try_wait().unwrap() { break status; }
            assert!(Instant::now() < deadline, "kernel did not exit");
            thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success());
        assert_eq!(WaitForSingleObject(domain, 0), WAIT_OBJECT_0, "domain still alive after host exit");
        CloseHandle(domain);
    }
}

#[test]
fn forced_host_exit_reclaims_windows_job_tree() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::{HANDLE, WAIT_TIMEOUT},
        System::Threading::{PROCESS_TERMINATE, TerminateProcess},
    };

    // Every observation and fallback cleanup operates on a held handle to a
    // process started by this fixture, never a later owner of the same PID.
    struct Witness(HANDLE);
    impl Drop for Witness {
        fn drop(&mut self) {
            unsafe {
                if WaitForSingleObject(self.0, 0) == WAIT_TIMEOUT {
                    TerminateProcess(self.0, 1);
                    WaitForSingleObject(self.0, 5000);
                }
                CloseHandle(self.0);
            }
        }
    }

    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("boot.json");
    fs::write(&config, json!({
        "db_path": root.path().join("kernel.db"),
        "web_ui_enabled": false,
        "domains": [{
            "domain_id": "job_probe", "command": "python", "auto_restart": false,
            "working_dir": root.path(), "windows_job": true,
            "args": ["-c", r#"
import os, pathlib, subprocess, sys, time
r = open(os.environ['ATELIER_IPC_IN'], 'rb', buffering=0)
w = open(os.environ['ATELIER_IPC_OUT'], 'wb', buffering=0)
descendant = subprocess.Popen(
    [sys.executable, '-c', 'import time; time.sleep(90)'],
    creationflags=subprocess.CREATE_NO_WINDOW,
)
pathlib.Path('job.tmp').write_text(f'{os.getpid()} {descendant.pid}')
pathlib.Path('job.tmp').replace('job.pids')
time.sleep(90)
"#]
        }]
    }).to_string()).unwrap();
    let mut host = Host(Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
        .args(["--headless", "--config"]).arg(&config)
        .current_dir(root.path()).env_remove("ATELIER_CONTROL_TOKEN")
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().unwrap());
    let unrelated = Host(Command::new("python")
        .args(["-c", "import time; time.sleep(90)"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(15);
    let pids = loop {
        if let Ok(text) = fs::read_to_string(root.path().join("job.pids")) {
            break text.split_whitespace().map(|pid| pid.parse::<u32>().unwrap()).collect::<Vec<_>>();
        }
        assert!(host.0.try_wait().unwrap().is_none(), "kernel exited before publishing fixture PIDs");
        assert!(Instant::now() < deadline, "Windows Job fixture never started");
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1]);
    let witnesses = pids.iter().map(|pid| {
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, *pid) };
        assert!(!handle.is_null(), "cannot observe fixture PID {pid}: {}", std::io::Error::last_os_error());
        assert_eq!(unsafe { WaitForSingleObject(handle, 0) }, WAIT_TIMEOUT);
        Witness(handle)
    }).collect::<Vec<_>>();
    let unrelated_handle = unrelated.0.as_raw_handle() as HANDLE;
    assert_eq!(unsafe { WaitForSingleObject(unrelated_handle, 0) }, WAIT_TIMEOUT);

    const FORCED_EXIT: u32 = 73;
    assert_ne!(unsafe { TerminateProcess(host.0.as_raw_handle() as HANDLE, FORCED_EXIT) }, 0);
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = host.0.try_wait().unwrap() { break status; }
        assert!(Instant::now() < deadline, "forced host termination did not complete");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(FORCED_EXIT as i32));
    for (pid, process) in pids.iter().zip(&witnesses) {
        assert_eq!(unsafe { WaitForSingleObject(process.0, 5000) }, WAIT_OBJECT_0,
                   "fixture PID {pid} survived forced host exit");
    }
    assert_eq!(unsafe { WaitForSingleObject(unrelated_handle, 0) }, WAIT_TIMEOUT,
               "a process outside the kernel's Job was affected");
}
