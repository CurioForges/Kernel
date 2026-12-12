//! Linux parent-death signals follow the thread that called fork, not the
//! whole parent process. Launch every managed domain from one thread that
//! outlives the control, boot and IPC threads that request a spawn. A guard
//! inside each domain's process group handles the descendants that do not
//! inherit the parent-death signal.

use super::job::DomainTree;
use parking_lot::Mutex;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::mpsc;
use std::thread;

type Launch = io::Result<(Child, DomainTree)>;
type Request = (Command, mpsc::SyncSender<Launch>);

#[derive(Default)]
pub(super) struct DomainLauncher {
    sender: Mutex<Option<mpsc::SyncSender<Request>>>,
}

impl DomainLauncher {
    pub(super) fn spawn(&self, cmd: Command) -> Launch {
        let sender = {
            let mut guard = self.sender.lock();
            if guard.is_none() {
                let (send, receive) = mpsc::sync_channel::<Request>(0);
                thread::Builder::new()
                    .name("kernel-domain-launcher".into())
                    .spawn(move || {
                        while let Ok((cmd, reply)) = receive.recv() {
                            if let Err(mpsc::SendError(Ok((mut child, mut tree)))) =
                                reply.send(spawn_group(cmd))
                            {
                                tree.terminate();
                                let _ = child.wait();
                            }
                        }
                    })?;
                *guard = Some(send);
            }
            guard.as_ref().expect("launcher initialized").clone()
        };
        let (send, receive) = mpsc::sync_channel(1);
        sender
            .send((cmd, send))
            .map_err(|_| io::Error::other("domain launcher stopped"))?;
        receive
            .recv()
            .map_err(|_| io::Error::other("domain launcher dropped the spawn result"))?
    }
}

fn spawn_group(mut cmd: Command) -> Launch {
    // A POSIX record lock belongs to the kernel process, even when a forked
    // process still has a copy of the FD. The guard gets the lock when the
    // kernel exits or releases this generation, including on exec failure.
    let mut fds = [-1; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let read_end = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_end = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    // Command may replace descriptors 0–2 with the domain's stdio.
    let fd = unsafe { libc::fcntl(write_end.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    let lock = unsafe { OwnedFd::from_raw_fd(fd) };
    drop((read_end, write_end));
    let mut region: libc::flock = unsafe { std::mem::zeroed() };
    region.l_type = libc::F_WRLCK as _;
    region.l_whence = libc::SEEK_SET as _;
    if unsafe { libc::fcntl(fd, libc::F_SETLK, &region) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let parent = unsafe { libc::getpid() };
    let mut limit: libc::rlimit = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let max_fd = limit.rlim_max.min(libc::c_int::MAX as _) as RawFd;
    // SAFETY: This hook runs after setsid and uses only allocation-free libc
    // operations and conversions from errno before exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(
                libc::PR_SET_PDEATHSIG,
                libc::SIGKILL as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
            ) == -1
            {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            spawn_guard(fd, max_fd, &mut region)
        });
    }
    let child = cmd.spawn()?;
    let tree = DomainTree::attach(child.id(), lock);
    Ok((child, tree))
}

// Fork without running pthread_atfork handlers inherited from the multithreaded host.
fn fork() -> libc::pid_t {
    unsafe { libc::syscall(libc::SYS_clone, libc::SIGCHLD as libc::c_ulong, 0, 0, 0, 0) as _ }
}

fn spawn_guard(fd: RawFd, max_fd: RawFd, region: &mut libc::flock) -> io::Result<()> {
    let intermediary = fork();
    if intermediary == -1 {
        return Err(io::Error::last_os_error());
    }
    if intermediary == 0 {
        // Have init or the enclosing subreaper adopt the guard. Domain code
        // can use waitpid(-1) and SIGCHLD as before.
        match fork() {
            -1 => unsafe {
                libc::_exit(
                    io::Error::last_os_error()
                        .raw_os_error()
                        .unwrap_or(libc::EIO),
                )
            },
            0 => guard_group(fd, max_fd, region),
            _ => unsafe { libc::_exit(0) },
        }
    }
    let mut status = 0;
    while unsafe { libc::waitpid(intermediary, &mut status, 0) } == -1 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0 {
        Ok(())
    } else {
        let errno = if libc::WIFEXITED(status) {
            libc::WEXITSTATUS(status)
        } else {
            libc::EIO
        };
        Err(io::Error::from_raw_os_error(errno))
    }
}

fn guard_group(fd: RawFd, max_fd: RawFd, region: &libc::flock) -> ! {
    // Retain just the lock FD. In particular, no exec-status socket, domain
    // stdio or kernel transport/ledger can be held open by the guard.
    unsafe {
        libc::dup2(fd, 0);
        if libc::syscall(libc::SYS_close_range, 1_u32, u32::MAX, 0_u32) == -1 {
            for fd in 1..max_fd {
                libc::close(fd);
            }
        }
        while libc::fcntl(0, libc::F_SETLKW, region) == -1 {
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                libc::_exit(1);
            }
        }
        // The guard belongs to this group, so the kernel resolves its exact
        // group instead of looking up a potentially recycled numeric PGID.
        libc::kill(0, libc::SIGKILL);
        libc::_exit(0);
    }
}
