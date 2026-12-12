//! Linux parent-death signals follow the thread that called fork, not the
//! whole parent process. Launch every managed domain from one thread that
//! outlives the control, boot and IPC threads that request a spawn.

use parking_lot::Mutex;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::mpsc;
use std::thread;

type Request = (Command, mpsc::SyncSender<io::Result<Child>>);

#[derive(Default)]
pub(super) struct DomainLauncher {
    sender: Mutex<Option<mpsc::SyncSender<Request>>>,
}

impl DomainLauncher {
    pub(super) fn spawn(&self, cmd: Command) -> io::Result<Child> {
        let sender = {
            let mut guard = self.sender.lock();
            if guard.is_none() {
                let (send, receive) = mpsc::sync_channel::<Request>(0);
                thread::Builder::new()
                    .name("kernel-domain-launcher".into())
                    .spawn(move || {
                        while let Ok((mut cmd, reply)) = receive.recv() {
                            let parent = unsafe { libc::getpid() };
                            // SAFETY: The child hook uses only libc calls and
                            // allocation-free errors before exec.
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
                                    // Parent may already have died between fork
                                    // and prctl. Do not exec an orphan in that case.
                                    if libc::getppid() != parent {
                                        return Err(io::Error::from_raw_os_error(libc::ESRCH));
                                    }
                                    Ok(())
                                });
                            }
                            if let Err(mpsc::SendError(Ok(mut child))) = reply.send(cmd.spawn()) {
                                let _ = child.kill();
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
