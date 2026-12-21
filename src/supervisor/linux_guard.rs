//! The domain leader creates a session whose SID equals its PGID. A guard in
//! a separate group in that session keeps the SID allocated even after the
//! leader is reaped, and can signal the original group after a group stop.

use super::job::DomainTree;
use crate::diag::process_diagnostics::io_error;
use serde_json::{Value, json};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const READY: [i32; 2] = [0, 0];
const SET_GROUP: i32 = 1;
const KEEP_DESCRIPTOR: i32 = 2;
const PROBE_LOCK: i32 = 3;
const WAIT_LOCK: i32 = 4;
const FORK_GUARD: i32 = 5;
const WAIT_READY: i32 = 6;
const GUARD_START_TIMEOUT: Duration = Duration::from_secs(5);

fn operation(stage: i32) -> &'static str {
    match stage {
        SET_GROUP => "setpgid",
        KEEP_DESCRIPTOR => "dup2",
        PROBE_LOCK => "fcntl(F_SETLKW) setup",
        WAIT_LOCK => "fcntl(F_SETLKW) wait",
        FORK_GUARD => "fork",
        WAIT_READY => "readiness handshake",
        _ => "status channel",
    }
}

pub(super) fn spawn(mut cmd: Command) -> io::Result<(Child, DomainTree)> {
    // POSIX record locks belong to the kernel process, even when a forked
    // child still has a copy of the descriptor. Drop both original pipe
    // ends before locking, since closing either would release the lock.
    let mut fds = [-1; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let [read_end, write_end] = unsafe { fds.map(|fd| OwnedFd::from_raw_fd(fd)) };
    let lock = preserve_across_stdio(write_end)?;
    drop(read_end);
    lock_region(lock.as_raw_fd(), libc::F_SETLK, 0)?;

    if unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
            fds.as_mut_ptr(),
        )
    } == -1
    {
        return Err(io::Error::last_os_error());
    }
    let [reader, writer] = unsafe { fds.map(|fd| OwnedFd::from_raw_fd(fd)) };
    let reader = preserve_across_stdio(reader)?;
    let writer = preserve_across_stdio(writer)?;
    let mut limit: libc::rlimit = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let max_fd = limit.rlim_max.min(libc::c_int::MAX as _) as RawFd;
    let lock_fd = lock.as_raw_fd();
    let read_fd = reader.as_raw_fd();
    let write_fd = writer.as_raw_fd();
    // SAFETY: runs after setsid and PDEATHSIG setup. The hook uses
    // allocation-free OS operations and raw errno conversions before exec.
    unsafe {
        cmd.pre_exec(move || start_guard(lock_fd, read_fd, write_fd, max_fd));
    }
    let launched = cmd.spawn();
    drop(writer);
    let startup = receive(read_fd, 0);
    let child = match launched {
        Ok(child) => child,
        Err(error) => {
            return match startup {
                Ok(Some(report)) if report != READY => Err(startup_error(report)),
                _ => Err(error),
            };
        }
    };
    let pid = child.id();
    let mut tree = DomainTree::attach(pid, lock, reader);
    let failure = match startup {
        Ok(Some(READY)) => None,
        Ok(Some(report)) => Some(startup_error(report)),
        Err(error) => Some(io::Error::other(format!(
            "Linux process group guard startup: {error}"
        ))),
        Ok(None) => Some(io::Error::other(
            "Linux process group guard did not report readiness",
        )),
    };
    if let Some(error) = failure {
        // A child signalled before exec can close Rust's exec-status socket
        // without sending an errno. Never publish a hangup as guard readiness.
        let mut child = child;
        tree.terminate();
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok((child, tree))
}

fn preserve_across_stdio(fd: OwnedFd) -> io::Result<OwnedFd> {
    if fd.as_raw_fd() >= 3 {
        return Ok(fd);
    }
    let dup = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if dup == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(dup) })
}

// Fork without running atfork handlers inherited from the multithreaded host.
fn fork() -> libc::pid_t {
    unsafe { libc::syscall(libc::SYS_clone, libc::SIGCHLD as libc::c_ulong, 0, 0, 0, 0) as _ }
}

fn start_guard(lock: RawFd, reader: RawFd, writer: RawFd, max_fd: RawFd) -> io::Result<()> {
    let session = unsafe { libc::getpid() }; // setsid() made this child the session leader.
    match fork() {
        -1 => {
            let error = io::Error::last_os_error();
            send(
                writer,
                [FORK_GUARD, error.raw_os_error().unwrap_or(libc::EIO)],
            );
            return Err(error);
        }
        0 => start_in_guard_group(session, lock, reader, writer, max_fd),
        intermediary => {
            let status = reap(intermediary, 0)?.unwrap_or_default();
            let errno = if libc::WIFEXITED(status) {
                libc::WEXITSTATUS(status)
            } else {
                libc::EIO
            };
            if errno != 0 {
                return Err(io::Error::from_raw_os_error(errno));
            }
        }
    }
    Ok(())
}

fn start_in_guard_group(
    session: libc::pid_t,
    lock: RawFd,
    reader: RawFd,
    writer: RawFd,
    max_fd: RawFd,
) -> ! {
    if unsafe { libc::setpgid(0, 0) } == -1 {
        report_failure(writer, SET_GROUP, io::Error::last_os_error());
    }
    // The final guard is born outside the business group, and is adopted by
    // init or a subreaper after this intermediary acknowledges its startup.
    match fork() {
        -1 => report_failure(writer, FORK_GUARD, io::Error::last_os_error()),
        0 => guard_group(session, lock, writer, max_fd),
        guard => {
            let errno = await_ready(guard, reader);
            if errno != 0 && !matches!(receive(reader, libc::MSG_PEEK), Ok(Some(_))) {
                send(writer, [WAIT_READY, errno]);
            }
            unsafe { libc::_exit(errno) }
        }
    }
}

fn await_ready(guard: libc::pid_t, reader: RawFd) -> i32 {
    let deadline = Instant::now() + GUARD_START_TIMEOUT;
    let mut poll_fd = libc::pollfd {
        fd: reader,
        events: libc::POLLIN,
        revents: 0,
    };
    let error = loop {
        // Leave the report queued so the launcher can use its operation and
        // errno after std's exec-status handshake. Only this process reads
        // here before Command::spawn returns to the launcher.
        match receive(reader, libc::MSG_PEEK) {
            Ok(Some(READY)) => return 0,
            Ok(Some([_, errno])) => break errno,
            Err(error) => break error.raw_os_error().unwrap_or(libc::EPIPE),
            Ok(None) => {}
        }
        // The launcher still holds a writer during pre-exec, so detect a
        // guard killed before sending a report by waiting on our own child.
        match reap(guard, libc::WNOHANG) {
            Ok(None) => {}
            Ok(Some(_)) => return libc::EPIPE,
            Err(error) => return error.raw_os_error().unwrap_or(libc::EIO),
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break libc::ETIMEDOUT;
        }
        if unsafe { libc::poll(&mut poll_fd, 1, remaining.as_millis().clamp(1, 50) as i32) } == -1 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                break error.raw_os_error().unwrap_or(libc::EIO);
            }
        }
    };
    // The failed guard is still our child and has not been reaped.
    unsafe { libc::kill(guard, libc::SIGKILL) };
    let _ = reap(guard, 0);
    error
}

fn reap(pid: libc::pid_t, flags: i32) -> io::Result<Option<i32>> {
    let mut status = 0;
    loop {
        match unsafe { libc::waitpid(pid, &mut status, flags) } {
            0 => return Ok(None),
            -1 => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
            _ => return Ok(Some(status)),
        }
    }
}

fn guard_group(session: libc::pid_t, lock: RawFd, writer: RawFd, max_fd: RawFd) -> ! {
    // Keep only the lock and status channel. In particular, the guard must
    // never retain the exec-status socket or the domain's stdio.
    unsafe {
        if libc::dup2(lock, 0) == -1 || libc::dup2(writer, 1) == -1 {
            report_failure(writer, KEEP_DESCRIPTOR, io::Error::last_os_error());
        }
        if libc::syscall(libc::SYS_close_range, 2_u32, u32::MAX, 0_u32) == -1 {
            for fd in 2..max_fd {
                libc::close(fd);
            }
        }
    }
    // Test the actual blocking-lock operation on a separate, uncontended
    // byte. Byte 0 remains held by the launcher until generation release.
    if let Err(error) = lock_region(0, libc::F_SETLKW, 1) {
        report_failure(1, PROBE_LOCK, error);
    }
    send(1, READY);
    if let Err(error) = lock_region(0, libc::F_SETLKW, 0) {
        report_failure(1, WAIT_LOCK, error);
    }
    // Membership in the same session pins the original PGID's number even
    // if its leader has been reaped or the group itself is already empty.
    unsafe {
        libc::kill(-session, libc::SIGKILL);
        libc::_exit(0);
    }
}

fn lock_region(fd: RawFd, command: i32, byte: libc::off_t) -> io::Result<()> {
    let mut region: libc::flock = unsafe { std::mem::zeroed() };
    region.l_type = libc::F_WRLCK as _;
    region.l_whence = libc::SEEK_SET as _;
    region.l_start = byte;
    region.l_len = 1;
    while unsafe { libc::fcntl(fd, command, &region) } == -1 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(())
}

fn receive(fd: RawFd, flags: i32) -> io::Result<Option<[i32; 2]>> {
    let mut report = [0_i32; 2];
    let size = std::mem::size_of_val(&report);
    loop {
        let len = unsafe {
            libc::recv(
                fd,
                report.as_mut_ptr().cast(),
                size,
                flags | libc::MSG_TRUNC,
            )
        };
        if len == size as isize {
            return Ok(Some(report));
        }
        if len == 0 {
            return Err(io::Error::from_raw_os_error(libc::EPIPE));
        }
        if len > 0 {
            return Err(io::Error::from_raw_os_error(libc::EPROTO));
        }
        let error = io::Error::last_os_error();
        match error.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => return Ok(None),
            _ => return Err(error),
        }
    }
}

fn send(fd: RawFd, report: [i32; 2]) {
    while unsafe {
        libc::send(
            fd,
            report.as_ptr().cast(),
            std::mem::size_of_val(&report),
            libc::MSG_NOSIGNAL,
        )
    } == -1
        && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
    {}
}

fn report_failure(fd: RawFd, stage: i32, error: io::Error) -> ! {
    send(fd, [stage, error.raw_os_error().unwrap_or(libc::EIO)]);
    exit_error(error)
}

fn exit_error(error: io::Error) -> ! {
    unsafe { libc::_exit(error.raw_os_error().unwrap_or(libc::EIO)) }
}

fn startup_error([stage, errno]: [i32; 2]) -> io::Error {
    let error = io::Error::from_raw_os_error(errno);
    io::Error::new(
        error.kind(),
        format!("Linux process group guard {}: {error}", operation(stage)),
    )
}

pub(super) fn failure(status: &OwnedFd) -> Option<Value> {
    match receive(status.as_raw_fd(), 0) {
        Ok(None) => None,
        Ok(Some([WAIT_LOCK, errno])) => Some(json!({
            "operation": operation(WAIT_LOCK), "error": io_error(&io::Error::from_raw_os_error(errno)),
        })),
        Ok(Some(_)) => Some(json!({"message": "unexpected Linux process group guard report"})),
        Err(error) => Some(json!({"operation": "status channel", "error": io_error(&error)})),
    }
}

#[cfg(all(test, target_endian = "little", target_pointer_width = "64"))]
mod tests {
    use super::*;

    #[test]
    fn blocking_lock_setup_error_is_reported_before_domain_exec() {
        // Inject ENOLCK for F_SETLKW only in the forked test process. The
        // launcher's own F_SETLK and all other syscalls continue to work.
        let filter = [
            libc::sock_filter {
                code: (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16,
                jt: 0,
                jf: 0,
                k: 0,
            },
            libc::sock_filter {
                code: (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16,
                jt: 0,
                jf: 3,
                k: libc::SYS_fcntl as u32,
            },
            libc::sock_filter {
                code: (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16,
                jt: 0,
                jf: 0,
                k: (std::mem::offset_of!(libc::seccomp_data, args) + std::mem::size_of::<u64>())
                    as u32,
            },
            libc::sock_filter {
                code: (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16,
                jt: 0,
                jf: 1,
                k: libc::F_SETLKW as u32,
            },
            libc::sock_filter {
                code: (libc::BPF_RET | libc::BPF_K) as u16,
                jt: 0,
                jf: 0,
                k: libc::SECCOMP_RET_ERRNO | libc::ENOLCK as u32,
            },
            libc::sock_filter {
                code: (libc::BPF_RET | libc::BPF_K) as u16,
                jt: 0,
                jf: 0,
                k: libc::SECCOMP_RET_ALLOW,
            },
        ];
        let mut command = Command::new("/atelier-test-executable-does-not-exist");
        unsafe {
            command.pre_exec(move || {
                let filter = libc::sock_fprog {
                    len: filter.len() as u16,
                    filter: filter.as_ptr().cast_mut(),
                };
                if libc::setsid() == -1
                    || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == -1
                    || libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &filter) == -1
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let Err(error) = spawn(command) else {
            panic!("domain launched despite guard setup failure")
        };
        assert!(
            error
                .to_string()
                .contains("Linux process group guard fcntl(F_SETLKW) setup"),
            "{error}"
        );
        assert!(
            error
                .to_string()
                .contains(&io::Error::from_raw_os_error(libc::ENOLCK).to_string()),
            "{error}"
        );
    }
}

#[cfg(test)]
mod native_pid_reuse_tests {
    use super::*;
    use std::{env, fs, io::Write, process::Stdio, thread};

    #[test]
    #[ignore = "requires the dedicated native Linux PID namespace fixture"]
    fn released_domain_guard_cannot_signal_a_reused_process_group() {
        // The runner makes this binary PID 1 inside a new PID namespace and
        // mounts its procfs there. Never set a PID cursor on the ordinary host.
        assert_eq!(std::process::id(), 1);
        let namespace = fs::read_link("/proc/self/ns/pid").unwrap();
        assert_eq!(namespace, fs::read_link("/proc/1/ns/pid").unwrap());
        assert_ne!(
            namespace,
            std::path::PathBuf::from(env::var_os("ATELIER_TEST_PARENT_PID_NAMESPACE").unwrap())
        );

        let mut cmd = Command::new("/bin/true");
        unsafe { cmd.pre_exec(new_session) };
        let (mut leader, mut tree) = spawn(cmd).unwrap();
        let old_pid = leader.id();
        assert!(leader.wait().unwrap().success());
        assert!(!std::path::Path::new(&format!("/proc/{old_pid}")).exists());

        let reset_cursor = || {
            assert!(old_pid > 1);
            fs::write("/proc/sys/kernel/ns_last_pid", (old_pid - 1).to_string()).unwrap();
        };
        reset_cursor();
        let mut while_pinned = Command::new("/bin/true").spawn().unwrap();
        let allocated = while_pinned.id();
        assert!(while_pinned.wait().unwrap().success());
        assert_ne!(
            allocated, old_pid,
            "live guard must reserve the original group ID"
        );

        tree.release();
        // The final guard is reparented to this private namespace's PID 1.
        // Its exit must actually be reaped before the number can be reused.
        let deadline = Instant::now() + Duration::from_secs(5);
        while reap(-1, libc::WNOHANG).unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "guard did not exit after release"
            );
            thread::sleep(Duration::from_millis(5));
        }
        reset_cursor();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "read -r challenge && printf '%s' \"$challenge\""])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        unsafe { cmd.pre_exec(new_session) };
        let mut unrelated = cmd.spawn().unwrap();
        assert_eq!(
            unrelated.id(),
            old_pid,
            "the OS must recycle the actual numeric PID"
        );
        assert_eq!(unsafe { libc::getpgid(old_pid as i32) }, old_pid as i32);
        assert_eq!(unsafe { libc::getsid(old_pid as i32) }, old_pid as i32);

        // Keep the stale tree and Child objects alive across actual numeric
        // reuse; repeated cleanup must not signal the new session.
        tree.terminate();
        tree.release();
        assert!(leader.wait().unwrap().success());
        unrelated
            .stdin
            .take()
            .unwrap()
            .write_all(b"still alive\n")
            .unwrap();
        let output = unrelated.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "old cleanup killed the unrelated group"
        );
        assert_eq!(output.stdout, b"still alive");
        eprintln!(
            "P06: old PID/PGID {old_pid}, while pinned {allocated}, recycled PID/PGID {old_pid}; new group survived"
        );
    }

    fn new_session() -> io::Result<()> {
        if unsafe { libc::setsid() } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
