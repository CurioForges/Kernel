//! Kernel-owned byte forwarding. Public listeners outlive domain generations.
use crate::transactions::{Prepare, Publisher, Reader, Transaction, Version};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
#[path = "ports/relay_control.rs"]
pub(crate) mod relay_control;

#[cfg(target_os = "linux")]
type ControlInput = std::os::fd::OwnedFd;
#[cfg(not(target_os = "linux"))]
type ControlInput = std::process::ChildStdin;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PortBinding {
    pub name: String,
    pub listen: SocketAddr,
}
struct Control {
    input: ControlInput,
    replies: mpsc::Receiver<serde_json::Value>,
    request_id: u64,
}

#[derive(Deserialize, Serialize)]
enum RelayCommand {
    Switch(Option<SocketAddr>),
    Join {
        current: Version,
        backend: Option<SocketAddr>,
    },
    Prepare {
        current: Version,
        candidate: Version,
        backend: SocketAddr,
    },
    Abort(Version),
    Count(SocketAddr),
}

#[derive(Deserialize, Serialize)]
struct Request {
    id: u64,
    command: RelayCommand,
}
pub(crate) struct Forwarder {
    child: Mutex<Child>,
    control: Mutex<Control>,
    listen: SocketAddr,
    backend: Mutex<Option<SocketAddr>>,
    recovery: Mutex<()>,
}
/// The running kernel is the relay executable in production. Integration tests
/// run from Cargo's internal build directory; locate the profile's public binary
/// without assuming a fixed depth (Cargo may change its internal layout).
fn relay_executable(current: &Path) -> io::Result<PathBuf> {
    if current.file_stem().and_then(|s| s.to_str()) == Some("atelier-kernel") {
        return Ok(current.to_path_buf());
    }
    let name = if cfg!(windows) {
        "atelier-kernel.exe"
    } else {
        "atelier-kernel"
    };
    current
        .ancestors()
        .skip(1)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "cannot locate {name} in ancestor directories of {}",
                    current.display()
                ),
            )
        })
}

impl Forwarder {
    pub fn spawn(listen: SocketAddr) -> io::Result<Arc<Self>> {
        let exe = relay_executable(&std::env::current_exe()?)?;
        let mut command = Command::new(exe);
        command
            .args(["--port-relay", &listen.to_string()])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        #[cfg(target_os = "linux")]
        let input = {
            let (parent, child) = relay_control::pair()?;
            command.stdin(Stdio::from(child));
            parent
        };
        #[cfg(not(target_os = "linux"))]
        command.stdin(Stdio::piped());
        let mut child = command.spawn()?;
        // Command owns a copy of the child's endpoint until it is dropped.
        drop(command);
        #[cfg(not(target_os = "linux"))]
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (tx, replies) = mpsc::channel();
        thread::spawn(move || {
            for line in io::BufReader::new(output).lines() {
                match line.ok().and_then(|s| serde_json::from_str(&s).ok()) {
                    Some(v) => {
                        if tx.send(v).is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
        });
        let relay = Arc::new(Self {
            child: Mutex::new(child),
            control: Mutex::new(Control {
                input,
                replies,
                request_id: 0,
            }),
            listen,
            backend: Mutex::new(None),
            recovery: Mutex::new(()),
        });
        let first = relay
            .control
            .lock()
            .replies
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| io::Error::other(e.to_string()))?;
        if first.get("ready") != Some(&serde_json::Value::Bool(true)) {
            return Err(io::Error::other(first.to_string()));
        }
        Ok(relay)
    }
    fn request(&self, command: RelayCommand) -> io::Result<serde_json::Value> {
        self.request_with_publication(command, None)
    }

    fn request_with_publication(
        &self,
        command: RelayCommand,
        publication: Option<&Publisher>,
    ) -> io::Result<serde_json::Value> {
        let mut c = self.control.lock();
        c.request_id = c
            .request_id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("relay request IDs exhausted"))?;
        let id = c.request_id;
        let request = Request { id, command };
        #[cfg(target_os = "linux")]
        relay_control::send(
            &c.input,
            &serde_json::to_vec(&request)?,
            publication.and_then(Publisher::descriptor),
        )?;
        #[cfg(not(target_os = "linux"))]
        {
            let _ = publication;
            serde_json::to_writer(&mut c.input, &request)?;
            writeln!(c.input)?;
            c.input.flush()?;
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let reply = c
                .replies
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(io::Error::other)?;
            if reply["id"].as_u64() == Some(id) {
                if let Some(error) = reply["error"].as_str() {
                    return Err(io::Error::other(error.to_owned()));
                }
                return Ok(reply);
            }
        }
    }
    pub fn switch(&self, backend: Option<SocketAddr>) -> io::Result<()> {
        self.request(RelayCommand::Switch(backend))?;
        *self.backend.lock() = backend;
        Ok(())
    }
    pub fn ensure_alive(
        &self,
        publication: Option<(Version, &Publisher)>,
        backend: Option<SocketAddr>,
    ) -> io::Result<()> {
        let _guard = self.recovery.lock();
        if self.child.lock().try_wait()?.is_none() {
            return Ok(());
        }
        let replacement = Self::spawn(self.listen)?;
        match publication {
            Some((current, owner)) => {
                replacement.request_with_publication(
                    RelayCommand::Join { current, backend },
                    Some(owner),
                )?;
            }
            None => replacement.switch(backend)?,
        }
        std::mem::swap(&mut *self.child.lock(), &mut *replacement.child.lock());
        std::mem::swap(&mut *self.control.lock(), &mut *replacement.control.lock());
        Ok(())
    }
    pub(crate) fn forwards_to(&self, backend: SocketAddr) -> bool {
        self.configured_backend() == Some(backend)
    }

    pub(crate) fn configured_backend(&self) -> Option<SocketAddr> {
        *self.backend.lock()
    }

    pub(crate) fn close(&self) -> io::Result<()> {
        let mut child = self.child.lock();
        if child.try_wait()?.is_none() {
            if let Err(error) = child.kill() {
                if child.try_wait()?.is_none() {
                    return Err(error);
                }
            }
            child.wait()?;
        }
        Ok(())
    }

    pub fn connections(&self, backend: SocketAddr) -> io::Result<u64> {
        let v = self.request(RelayCommand::Count(backend))?;
        v["count"]
            .as_u64()
            .ok_or_else(|| io::Error::other("missing relay count"))
    }

    #[cfg(test)]
    pub(crate) fn terminate_for_test(&self) {
        let mut child = self.child.lock();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[cfg(test)]
    pub(crate) fn listen_address(&self) -> SocketAddr {
        self.listen
    }
}

pub(crate) struct PrepareRelay<'a> {
    pub(crate) relay: &'a Forwarder,
    pub(crate) current: Version,
    pub(crate) backend: SocketAddr,
    #[cfg(test)]
    pub(crate) terminate_before_prepare: bool,
}

impl Prepare for PrepareRelay<'_> {
    type Error = io::Error;

    fn prepare(&mut self, tx: Transaction, publisher: &Publisher) -> io::Result<()> {
        #[cfg(test)]
        if self.terminate_before_prepare {
            self.relay.terminate_for_test();
        }
        self.relay.request_with_publication(
            RelayCommand::Prepare {
                current: self.current,
                candidate: tx.version,
                backend: self.backend,
            },
            Some(publisher),
        )?;
        Ok(())
    }

    fn abort(&mut self, tx: Transaction) {
        // A lost reply may leave an unreachable slot. The next Prepare discards
        // it and its version cannot be published by another attempt.
        let _ = self.relay.request(RelayCommand::Abort(tx.version));
    }
}
impl Drop for Forwarder {
    fn drop(&mut self) {
        let c = self.child.get_mut();
        let _ = c.kill();
        let _ = c.wait();
    }
}
struct Routes {
    selection: Selection,
    connections: HashMap<SocketAddr, u64>,
}

enum Selection {
    Direct(Option<SocketAddr>),
    Published {
        reader: Reader,
        backends: HashMap<Version, SocketAddr>,
    },
}

impl Selection {
    fn backend(&self) -> Option<SocketAddr> {
        match self {
            Self::Direct(backend) => *backend,
            Self::Published { reader, backends } => backends.get(&reader.view().pin()?).copied(),
        }
    }

    fn join(&mut self, reader: Reader, current: Version, backend: Option<SocketAddr>) {
        let backends = backend
            .into_iter()
            .map(|address| (current, address))
            .collect();
        *self = Self::Published { reader, backends };
    }

    fn switch(&mut self, backend: Option<SocketAddr>) {
        match self {
            Self::Direct(selected) => *selected = backend,
            Self::Published { reader, backends } => {
                if let Some(current) = reader.view().pin() {
                    backends.remove(&current);
                    backends.extend(backend.into_iter().map(|address| (current, address)));
                }
            }
        }
    }

    fn prepare(
        &mut self,
        reader: Option<Reader>,
        current: Version,
        candidate: Version,
        backend: SocketAddr,
    ) {
        if let (Self::Direct(address), Some(reader)) = (&*self, reader) {
            let address = *address;
            self.join(reader, current, address);
        }
        let Self::Published { backends, .. } = self else {
            unreachable!()
        };
        backends.retain(|version, _| *version == current);
        backends.insert(candidate, backend);
    }
}
fn forward(mut client: TcpStream, backend: SocketAddr) {
    if let Ok(mut upstream) = TcpStream::connect_timeout(&backend, Duration::from_secs(5)) {
        if let (Ok(mut client_read), Ok(mut upstream_write)) =
            (client.try_clone(), upstream.try_clone())
        {
            thread::scope(|s| {
                s.spawn(move || {
                    let _ = io::copy(&mut client_read, &mut upstream_write);
                    let _ = upstream_write.shutdown(Shutdown::Write);
                });
                let _ = io::copy(&mut upstream, &mut client);
                let _ = client.shutdown(Shutdown::Write);
            });
        }
    }
}
/// Executed only as a thin child of the kernel. EOF on its private control pipe ends it.
pub fn run(listen: SocketAddr) -> io::Result<()> {
    let listener = TcpListener::bind(listen)?;
    let routes = Arc::new(Mutex::new(Routes {
        selection: Selection::Direct(None),
        connections: HashMap::new(),
    }));
    let shared = routes.clone();
    thread::spawn(move || {
        for client in listener.incoming() {
            let Ok(client) = client else { break };
            let target = {
                let mut s = shared.lock();
                s.selection
                    .backend()
                    .inspect(|b| *s.connections.entry(*b).or_default() += 1)
            };
            if let Some(backend) = target {
                let r = shared.clone();
                thread::spawn(move || {
                    forward(client, backend);
                    let mut s = r.lock();
                    if let Some(n) = s.connections.get_mut(&backend) {
                        *n -= 1;
                        if *n == 0 {
                            s.connections.remove(&backend);
                        }
                    }
                });
            }
        }
    });
    println!("{{\"ready\":true}}");
    io::stdout().flush()?;
    #[cfg(target_os = "linux")]
    let requests = {
        let input = io::stdin();
        let mut packet = [0; relay_control::REQUEST_CAPACITY];
        std::iter::from_fn(move || {
            relay_control::receive(&input, &mut packet)
                .transpose()
                .map(|packet| {
                    let (bytes, fd) = packet?;
                    Ok::<_, io::Error>((serde_json::from_slice::<Request>(bytes)?, fd))
                })
        })
    };
    #[cfg(not(target_os = "linux"))]
    let requests = io::stdin()
        .lock()
        .lines()
        .map(|line| Ok::<_, io::Error>((serde_json::from_str::<Request>(&line?)?, ())));
    for request in requests {
        let (Request { id, command }, descriptor) = request?;
        let mut response = serde_json::json!({"id": id});
        let open = match &command {
            RelayCommand::Join { current, .. } => Some(*current),
            RelayCommand::Prepare { current, .. }
                if matches!(routes.lock().selection, Selection::Direct(_)) =>
            {
                Some(*current)
            }
            _ => None,
        };
        // Only the control loop changes the selection representation. Opening
        // the mapping can therefore happen before taking the accept/count lock.
        let result = open
            .map(|version| {
                #[cfg(target_os = "linux")]
                {
                    let fd = descriptor.ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "missing relay descriptor")
                    })?;
                    Reader::from_descriptor(version.session(), fd)
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let () = descriptor;
                    Reader::open(version.session())
                }
            })
            .transpose()
            .map(|reader| {
                let mut s = routes.lock();
                match command {
                    RelayCommand::Switch(backend) => {
                        s.selection.switch(backend);
                    }
                    RelayCommand::Join { current, backend } => {
                        s.selection.join(reader.unwrap(), current, backend)
                    }
                    RelayCommand::Prepare {
                        current,
                        candidate,
                        backend,
                    } => s.selection.prepare(reader, current, candidate, backend),
                    RelayCommand::Abort(version) => {
                        if let Selection::Published { backends, .. } = &mut s.selection {
                            backends.remove(&version);
                        }
                    }
                    RelayCommand::Count(backend) => {
                        response["count"] =
                            serde_json::json!(s.connections.get(&backend).copied().unwrap_or(0));
                    }
                }
            });
        if let Err(error) = result {
            response["error"] = serde_json::json!(error.to_string());
        }
        println!("{response}");
        io::stdout().flush()?;
    }
    // Exit the relay process, including forwarding threads, when its kernel dies.
    std::process::exit(0)
}

#[cfg(test)]
mod executable_tests {
    use super::*;

    #[test]
    fn relay_location_does_not_depend_on_cargo_internal_depth() {
        let root =
            std::env::temp_dir().join(format!("atelier-relay-location-{}", uuid::Uuid::new_v4()));
        let profile = root.join("target/debug");
        let name = if cfg!(windows) {
            "atelier-kernel.exe"
        } else {
            "atelier-kernel"
        };
        std::fs::create_dir_all(&profile).unwrap();
        let binary = profile.join(name);
        std::fs::write(&binary, b"fixture").unwrap();
        assert_eq!(relay_executable(&binary).unwrap(), binary);
        for relative in [
            "deps/lifecycle-123",
            "build/atelier_kernel/hash/out/lifecycle-456",
        ] {
            assert_eq!(relay_executable(&profile.join(relative)).unwrap(), binary);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
