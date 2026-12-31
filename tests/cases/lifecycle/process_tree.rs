//! 停域必须拆掉整棵进程树，而且不能被孙进程继承的管道拖住。
//! 回归的是域拉起继承 stdout/stderr 的孙进程后，停止域和管道 worker 均能结束。

use atelier_kernel::AtelierKernel;
use atelier_kernel::supervisor::config::DomainProcessSpec;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn work_dir(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("atelier-process-tree-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Observe the original process, not merely the current occupant of a PID.
#[cfg(windows)]
struct ProcessIdentity(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl ProcessIdentity {
    fn capture(pid: u32) -> Option<Self> {
        use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                return None;
            }
            panic!("cannot observe process {pid}: {error}");
        }
        Some(Self(handle))
    }

    fn alive(&self) -> bool {
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        match unsafe { WaitForSingleObject(self.0, 0) } {
            WAIT_OBJECT_0 => false,
            WAIT_TIMEOUT => true,
            _ => panic!("process wait failed: {}", std::io::Error::last_os_error()),
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessIdentity {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(target_os = "linux")]
fn snapshot(pid: u32) -> Option<((u64, u64), bool)> {
    let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => panic!("cannot observe process {pid}: {error}"),
    };
    let mut fields = stat.rsplit_once(')').unwrap().1.split_whitespace();
    let state = fields.next().unwrap();
    let start = fields.nth(18).unwrap().parse().unwrap();
    // Linux keeps a zombie's PID until its parent reaps it; it has exited.
    Some(((start, 0), !matches!(state, "Z" | "X" | "x")))
}

#[cfg(target_os = "macos")]
fn snapshot(pid: u32) -> Option<((u64, u64), bool)> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&info) as libc::c_int;
    let read = unsafe {
        libc::proc_pidinfo(
            pid as _,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    if read != size {
        let error = std::io::Error::last_os_error();
        if unsafe { libc::kill(pid as _, 0) } == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            return None;
        }
        panic!("cannot observe process {pid}: {error}");
    }
    Some((
        (info.pbi_start_tvsec, info.pbi_start_tvusec),
        info.pbi_status != libc::SZOMB,
    ))
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn snapshot(pid: u32) -> Option<((u64, u64), bool)> {
    // Legacy fallback for targets outside native acceptance.
    (unsafe { libc::kill(pid as _, 0) } == 0).then_some(((0, 0), true))
}

#[cfg(unix)]
struct ProcessIdentity {
    pid: u32,
    birth: (u64, u64),
}

#[cfg(unix)]
impl ProcessIdentity {
    fn capture(pid: u32) -> Option<Self> {
        snapshot(pid).map(|(birth, _)| Self { pid, birth })
    }

    fn alive(&self) -> bool {
        snapshot(self.pid).is_some_and(|(birth, running)| birth == self.birth && running)
    }
}

pub(super) fn alive(pid: u32) -> bool {
    ProcessIdentity::capture(pid).is_some_and(|process| process.alive())
}

#[cfg(target_os = "linux")]
#[test]
fn unreaped_child_is_not_alive() {
    let mut child = std::process::Command::new("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    let pid = child.id();
    let start = Instant::now();
    let original = ProcessIdentity::capture(pid).unwrap();
    while original.alive() {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        unsafe { libc::kill(pid as i32, 0) },
        0,
        "unreaped PID still exists"
    );
    assert!(!alive(pid), "an exited process is not alive");
    assert!(child.wait().unwrap().success());
    println!("observed and reaped child exit in {:?}", start.elapsed());
}

/// Wait on an actual fixture PID or an actual startup error/exit; don't treat
/// a slow launch as a failed stop test. Periodic output is diagnostic only.
fn wait_for_grandchild(dir: &PathBuf, kernel: &AtelierKernel, parent: &ProcessIdentity) -> u32 {
    let path = dir.join("pid.txt");
    let mut report_at = Instant::now();
    loop {
        let error = fs::read_to_string(dir.join("fixture-error.txt")).unwrap_or_default();
        if !parent.alive() || !error.is_empty() {
            panic!(
                "fixture exited or failed before readiness: {error:?}; logs={:?}",
                kernel.logger().recent_logs()
            );
        }
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                return pid;
            }
        }
        if report_at.elapsed() >= Duration::from_secs(60) {
            eprintln!(
                "waiting for fixture PID {}; logs={:?}",
                path.display(),
                kernel.logger().recent_logs()
            );
            report_at = Instant::now();
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn stopping_a_domain_takes_the_whole_tree_and_does_not_hang() {
    check_tree_stop("tree", DomainProcessSpec::default());
}

#[test]
fn windows_job_is_enabled_unless_the_domain_opts_out() {
    let parse = |json: &str| serde_json::from_str::<DomainProcessSpec>(json).unwrap();
    assert!(DomainProcessSpec::default().windows_job);
    assert!(DomainProcessSpec::new("demo", "node", vec![]).windows_job);
    assert!(parse(r#"{"domain_id":"demo","command":"node"}"#).windows_job);
    assert!(parse(r#"{"domain_id":"demo","command":"node","windows_job":true}"#).windows_job);
    let spec = parse(r#"{"domain_id":"demo","command":"node","windows_job":false}"#);
    assert!(!spec.windows_job);
    assert!(!parse(&serde_json::to_string(&spec).unwrap()).windows_job);
}

#[cfg(windows)]
#[test]
fn stopping_a_domain_without_a_job_reclaims_its_child_by_snapshot() {
    check_tree_stop(
        "snapshot",
        DomainProcessSpec {
            windows_job: false,
            ..DomainProcessSpec::default()
        },
    );
}

fn check_tree_stop(tag: &str, spec: DomainProcessSpec) {
    let dir = work_dir(tag);
    let dir_text = dir.to_string_lossy().to_string();

    #[cfg(windows)]
    let (command, args) = (
        "powershell".to_string(),
        vec![
            "-NoProfile".to_string(),
            "-Command".to_string(),
            // Same inherited-stdio process fixture. Do not create a child
            // that expires in 60s and could hide a stuck stop.
            r#"$ErrorActionPreference = 'Stop'; try {
                $p = Start-Process -FilePath ping -ArgumentList '-t','127.0.0.1' -PassThru -NoNewWindow;
                Set-Content -LiteralPath '{fixture_dir}/pid.txt' -Value $p.Id;
                $p.WaitForExit();
                throw "Fixture child exited unexpectedly: $($p.ExitCode)";
            } catch { Set-Content -LiteralPath '{fixture_dir}/fixture-error.txt' -Value ($_.ToString()); Write-Error $_; exit 1 }"#.replace("{fixture_dir}", &dir_text.replace('\'', "''")),
        ],
    );
    #[cfg(unix)]
    let (command, args) = (
        "sh".to_string(),
        vec![
            "-c".to_string(),
            "set -eu; sleep 2147483647 & child=$!; echo \"$child\" > \"$1/pid.txt\"; wait \"$child\" || true; echo 'Fixture child exited unexpectedly' > \"$1/fixture-error.txt\"; exit 1".to_string(),
            "fixture".to_string(),
            dir_text.clone(),
        ],
    );

    let kernel = std::sync::Arc::new(AtelierKernel::new_in_memory().unwrap());
    kernel.logger().set_console_enabled(false);
    let start = Instant::now();
    let parent_pid = kernel
        .spawn_process_domain(DomainProcessSpec {
            domain_id: "tree_domain".into(),
            command,
            args,
            auto_restart: false,
            ..spec
        })
        .expect("domain fixture must launch");
    let parent = ProcessIdentity::capture(parent_pid).expect("domain fixture exited at launch");
    let grandchild_pid = wait_for_grandchild(&dir, &kernel, &parent);
    let grandchild = ProcessIdentity::capture(grandchild_pid).expect("child exited before stop");
    assert!(grandchild.alive(), "child must be running before stop");
    println!("fixture ready in {:?}", start.elapsed());

    // Actual stop acknowledgement and actual original-process exit are the
    // functional criterion. Time is reported separately; the surrounding
    // runner guards against uncompleted tests.
    let stop_start = Instant::now();
    let (done, stopped) = mpsc::channel();
    let stopping = kernel.clone();
    thread::spawn(move || {
        let _ = done.send(stopping.supervisor().stop_process_domain("tree_domain"));
    });
    loop {
        match stopped.recv_timeout(Duration::from_secs(60)) {
            Ok(result) => {
                assert!(result, "stop_process_domain returned false");
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => eprintln!(
                "stop still waiting; parent alive={}, child alive={}",
                parent.alive(),
                grandchild.alive()
            ),
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("stop worker returned no result"),
        }
    }
    println!("stop_process_domain returned in {:?}", stop_start.elapsed());
    let mut report_at = Instant::now();
    while parent.alive() || grandchild.alive() {
        if report_at.elapsed() >= Duration::from_secs(60) {
            eprintln!(
                "waiting for exit; parent {parent_pid} alive={}, child {grandchild_pid} alive={}",
                parent.alive(),
                grandchild.alive()
            );
            report_at = Instant::now();
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(!grandchild.alive(), "original child must exit");
    assert!(!parent.alive(), "original parent must exit");
    println!("observed whole tree exit in {:?}", stop_start.elapsed());

    let _ = fs::remove_dir_all(&dir);
}
