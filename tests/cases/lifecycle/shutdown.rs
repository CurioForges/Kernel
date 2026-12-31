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
    let pipe = format!("shutdown-{}", uuid::Uuid::new_v4().simple());
    let mut host = Host(Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
        .args(["--control-pipe", &pipe, "--db", "kernel.db", "--root", "files"])
        .current_dir(&root).stdin(Stdio::null())
        .stdout(std::fs::File::create(root.join("control.stdout.log")).unwrap())
        .stderr(std::fs::File::create(root.join("control.stderr.log")).unwrap())
        .spawn().unwrap());
    let mut control = super::control_detach::ControlClient::for_child(
        &pipe, &mut host.0, vec![root.join("control.stdout.log"), root.join("control.stderr.log")]
    );
    let attached = control.call("attach", json!({"spec":{"domain_id":"probe","command":"python","args":["-c",code],"auto_restart":false}}));
    assert_eq!(attached["ok"], true);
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
    use windows_sys::Win32::{Foundation::{HANDLE, WAIT_TIMEOUT}, System::Threading::{PROCESS_TERMINATE, TerminateProcess}};
    struct Witness(HANDLE);
    impl Drop for Witness {
        fn drop(&mut self) {
            unsafe {
                if WaitForSingleObject(self.0, 0) == WAIT_TIMEOUT {
                    TerminateProcess(self.0, 1);
                    WaitForSingleObject(self.0, u32::MAX);
                }
                CloseHandle(self.0);
            }
        }
    }
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("job.pids");
    let code = format!(r#"import os,pathlib,subprocess,sys,time
r=open(os.environ['ATELIER_IPC_IN'],'rb',buffering=0)
w=open(os.environ['ATELIER_IPC_OUT'],'wb',buffering=0)
child=subprocess.Popen([sys.executable,'-c','import threading;threading.Event().wait()'],creationflags=subprocess.CREATE_NO_WINDOW)
p=pathlib.Path({})
temporary=p.with_suffix('.tmp')
temporary.write_text(f'{{os.getpid()}} {{child.pid}}')
temporary.replace(p)
import threading;threading.Event().wait()
"#,serde_json::to_string(&marker.to_string_lossy()).unwrap());
    let pipe=format!("native-job-{}",uuid::Uuid::new_v4().simple());
    let mut host=Host(Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
        .args(["--control-pipe",&pipe,"--db","kernel.db","--root","files"]).current_dir(root.path())
        .stdin(Stdio::null()).stdout(fs::File::create(root.path().join("stdout.log")).unwrap())
        .stderr(fs::File::create(root.path().join("stderr.log")).unwrap()).spawn().unwrap());
    let mut control=super::control_detach::ControlClient::for_child(&pipe,&mut host.0,vec![root.path().join("stdout.log"),root.path().join("stderr.log")]);
    let attached=control.call("attach",json!({"spec":{"domain_id":"job_probe","command":"python","args":["-c",code],"auto_restart":false,"windows_job":true}}));
    assert_eq!(attached["ok"],true,"{attached}");
    let pids=loop {
        if let Ok(text)=fs::read_to_string(&marker) { break text.split_whitespace().map(|x|x.parse::<u32>().unwrap()).collect::<Vec<_>>(); }
        assert!(host.0.try_wait().unwrap().is_none(),"host exited before fixture created child");
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(pids.len(),2);
    let witnesses=pids.iter().map(|pid|{
        let handle=unsafe{OpenProcess(PROCESS_SYNCHRONIZE|PROCESS_TERMINATE,0,*pid)};
        assert!(!handle.is_null());
        assert_eq!(unsafe{WaitForSingleObject(handle,0)},WAIT_TIMEOUT);
        Witness(handle)
    }).collect::<Vec<_>>();
    let unrelated=Host(Command::new("python").args(["-c","import threading;threading.Event().wait()"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    assert_ne!(unsafe{TerminateProcess(host.0.as_raw_handle() as HANDLE,73)},0);
    assert_eq!(host.0.wait().unwrap().code(),Some(73));
    for process in &witnesses {
        assert_eq!(unsafe{WaitForSingleObject(process.0,u32::MAX)},WAIT_OBJECT_0);
    }
    assert_eq!(unsafe{WaitForSingleObject(unrelated.0.as_raw_handle() as HANDLE,0)},WAIT_TIMEOUT);
}
