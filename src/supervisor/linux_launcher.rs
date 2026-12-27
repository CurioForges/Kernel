//! Linux parent-death signals follow the thread that called fork, not the
//! whole parent process. Launch every managed domain from one thread that
//! outlives the control, boot and IPC threads that request a spawn.

use super::{job::DomainTree, linux_guard};
use parking_lot::Mutex;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::mpsc;
use std::thread;

type Launch = io::Result<(Child, DomainTree)>;
type Request = (Command, mpsc::SyncSender<Launch>);

#[derive(Default)]
pub(crate) struct DomainLauncher {
    sender: Mutex<Option<mpsc::SyncSender<Request>>>,
}

impl DomainLauncher {
    pub(crate) fn spawn(&self, cmd: Command) -> Launch {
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
                                let _ = tree.terminate();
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
    let parent = unsafe { libc::getpid() };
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
            Ok(())
        });
    }
    linux_guard::spawn(cmd)
}
