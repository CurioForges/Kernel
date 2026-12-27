use std::fs::File;
use std::io::{self, Read, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::Duration;

use rusqlite::Connection;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::edge::endpoint;
use crate::supervisor::{configure_process_group, job::DomainTree};

use super::{Outcome, PAYLOAD, Probe, Probes, expect};

pub(super) const LOCK_FILE: &str = "probe.lock";
pub(super) const SQLITE_FILE: &str = "probe.db";

pub(super) struct Fixture {
    child: Child,
    stdout: ChildStdout,
    tree: DomainTree,
    #[cfg(target_os = "linux")]
    _launcher: crate::supervisor::linux_launcher::DomainLauncher,
}

impl Fixture {
    pub(super) fn start(program: &Path, dir: &Path, mode: &str) -> io::Result<Self> {
        let mut command = Command::new(program);
        command
            .args(["--kernel-preflight-fixture", mode])
            .env("ATELIER_PREFLIGHT_FIXTURE", "ready")
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        configure_process_group(&mut command);
        #[cfg(target_os = "linux")]
        let (child, tree, launcher) = {
            let launcher = crate::supervisor::linux_launcher::DomainLauncher::default();
            let (child, tree) = launcher.spawn(command)?;
            (child, tree, launcher)
        };
        #[cfg(not(target_os = "linux"))]
        let (child, tree) = {
            let child = command.spawn()?;
            let tree = DomainTree::attach(&child, true);
            (child, tree)
        };
        let mut child = child;
        let stdout = child.stdout.take().expect("piped fixture stdout");
        let mut fixture = Self {
            child,
            stdout,
            tree,
            #[cfg(target_os = "linux")]
            _launcher: launcher,
        };
        if mode == "tree" {
            fixture
                .child
                .stdin
                .as_mut()
                .expect("piped fixture stdin")
                .write_all(b"G")?;
        }
        let mut ready = [0];
        fixture.stdout.read_exact(&mut ready)?;
        if ready != [b'R'] {
            return Err(io::Error::other("fixture startup protocol error"));
        }
        Ok(fixture)
    }

    pub(super) fn finish(mut self) -> Probe {
        self.child.stdin.take();
        let status = self.child.wait()?;
        #[cfg(target_os = "linux")]
        self.tree.release();
        expect(status.success(), "fixture_exit_failed")
    }

    fn terminate(mut self) -> Probe {
        expect(
            self.child.try_wait()?.is_none(),
            "fixture_exited_before_termination",
        )?;
        #[cfg(windows)]
        let protected = self.tree.has_job();
        #[cfg(target_os = "linux")]
        let protected = self.tree.guard_failure().is_none();
        #[cfg(all(unix, not(target_os = "linux")))]
        let protected = true;
        let _ = self.tree.terminate();
        let status = self.child.wait()?;
        expect(!status.success(), "fixture_did_not_terminate")?;
        // The leaf inherited stdout and signalled readiness through it. EOF
        // establishes that neither process still holds the fixture pipe open.
        expect(
            self.stdout.read(&mut [0])? == 0,
            "fixture_tree_pipe_still_open",
        )?;
        expect(protected, "process_tree_protection_degraded")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.child.stdin.take();
        match self.child.try_wait() {
            Ok(Some(_)) => {
                #[cfg(target_os = "linux")]
                self.tree.release();
            }
            _ => {
                let _ = self.tree.terminate();
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}

pub(crate) fn fixture(mode: &str) -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("ATELIER_PREFLIGHT_FIXTURE").as_deref() != Ok("ready") {
        return Err("missing fixture environment".into());
    }
    match mode {
        "process" => hold_fixture()?,
        "tree" => {
            let mut start = [0];
            io::stdin().read_exact(&mut start)?;
            if start != [b'G'] {
                return Err("invalid tree fixture start".into());
            }
            let mut leaf = Command::new(std::env::current_exe()?);
            leaf.args(["--kernel-preflight-fixture", "process"]);
            #[cfg(windows)]
            leaf.creation_flags(CREATE_NO_WINDOW);
            let status = leaf.status()?;
            if !status.success() {
                return Err("tree fixture leaf failed".into());
            }
        }
        "file" | "sqlite" => {
            let dir = std::env::current_dir()?;
            let scratch_id = dir
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|name| name.strip_prefix(".atelier-preflight-"));
            if !scratch_id.is_some_and(|id| id.len() == 32 && uuid::Uuid::parse_str(id).is_ok()) {
                return Err("fixture requires a preflight scratch directory".into());
            }
            if mode == "file" {
                let file = File::options().read(true).write(true).open(LOCK_FILE)?;
                file.lock()?;
                hold_fixture()?;
            } else {
                let conn = Connection::open_with_flags(
                    SQLITE_FILE,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
                )?;
                conn.busy_timeout(Duration::from_millis(100))?;
                conn.execute_batch("BEGIN IMMEDIATE")?;
                hold_fixture()?;
                conn.execute_batch("ROLLBACK")?;
            }
        }
        _ => return Err("unknown preflight fixture".into()),
    }
    Ok(())
}

fn hold_fixture() -> io::Result<()> {
    io::stdout().write_all(b"R")?;
    io::stdout().flush()?;
    io::stdin().read(&mut [0])?;
    Ok(())
}

pub(super) fn run(p: &Probes, program: Option<&Path>) {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let path = endpoint::endpoint_path("preflight", &nonce[..12]);
    let label = Path::new(&path);
    let mut listener = None;
    let mut connection = None;
    p.check("E15", label, || {
        listener = Some(endpoint::bind(&path)?);
        let mut client = endpoint::connect(&path)?;
        let mut server = listener.as_mut().unwrap().accept()?;
        // Transport-only payload. The endpoint never registers with a router.
        let mut bytes = [0; PAYLOAD.len()];
        client.write_all(PAYLOAD)?;
        server.read_exact(&mut bytes)?;
        expect(bytes == PAYLOAD, "ipc_request_mismatch")?;
        server.write_all(PAYLOAD)?;
        client.read_exact(&mut bytes)?;
        expect(bytes == PAYLOAD, "ipc_response_mismatch")?;
        connection = Some((client, server));
        Ok(())
    });
    p.check("E16", label, || {
        let (client, _) = connection
            .as_ref()
            .ok_or(Outcome::unverified("endpoint_unavailable"))?;
        #[cfg(unix)]
        {
            let _ = client;
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            let metadata = std::fs::symlink_metadata(label)?;
            expect(
                metadata.file_type().is_socket()
                    && metadata.mode() & 0o777 == 0o600
                    && metadata.uid() == unsafe { libc::geteuid() },
                "socket_ownership_or_mode_mismatch",
            )
        }
        #[cfg(windows)]
        {
            expect(
                endpoint::server_process_id(client)? == std::process::id(),
                "pipe_owner_mismatch",
            )?;
            // This pipe is configured for one server instance. Check the name
            // while the serving handle is still open.
            match endpoint::bind(&path) {
                Err(error)
                    if error.kind() == io::ErrorKind::PermissionDenied
                        || error.raw_os_error() == Some(231) =>
                {
                    Ok(())
                }
                Err(error) => Err(error.into()),
                Ok(_) => Err(Outcome::warning("pipe_instance_limit_not_enforced")),
            }
        }
    });
    let existed = listener.is_some();
    drop(connection);
    drop(listener);
    p.check("E20", label, || {
        if !existed {
            return Err(Outcome::unverified("endpoint_bind_not_confirmed"));
        }
        #[cfg(unix)]
        return expect(!label.try_exists()?, "probe_socket_remained");
        #[cfg(windows)]
        match endpoint::connect(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
            Ok(_) => Err(Outcome::warning("probe_pipe_remained")),
        }
    });

    let Some(program) = program else {
        p.unavailable(
            &["E17", "E18", "E19"],
            label,
            "embedded_host_has_no_fixture_executable",
        );
        return;
    };
    let mut process = None;
    p.check("E17", program, || {
        process = Some(Fixture::start(program, Path::new("."), "process")?);
        Ok(())
    });
    p.check("E18", program, || {
        process
            .take()
            .ok_or(Outcome::unverified("fixture_not_started"))?
            .finish()
    });
    p.check("E19", program, || {
        Fixture::start(program, Path::new("."), "tree")?.terminate()
    });
}
